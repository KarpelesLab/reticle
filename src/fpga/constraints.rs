//! Placement, IO and timing constraints as a checked language.
//!
//! Constraints say where a design touches the outside world (which package
//! pin a port uses, at which IO standard), where parts of it may be placed
//! (regions, relative placement, kept hierarchy) and what its clocks are
//! (period, domains, paths that do not need to meet them). Reticle treats
//! them as a first-class input: they are parsed with spans, merged from two
//! sources with a defined precedence, and *checked against the device
//! database* before anything downstream uses them.
//!
//! # Three front doors
//!
//! 1. A native `.rcf` file, parsed by [`Constraints::parse`]:
//!
//!    ```text
//!    # pins
//!    set_io -io_standard LVCMOS33 -drive 8 -pullup yes clk 21
//!    set_io led[0] 99
//!    set_io -pulldown yes sense A4
//!    set_io -ddr clk -delay 12 dq[0] A3
//!
//!    # placement
//!    region core 0 0 7 7
//!    assign u_cpu/* region core
//!    rloc adder_bit* 0 1 group adder
//!    keep_hierarchy u_cpu
//!
//!    # timing
//!    create_clock -name sys -period 83.3 clk
//!    clock_domain sys clk
//!    set_false_path -from rst -to *
//!    set_multicycle_path 2 -setup -from mul_a -to mul_q
//!    set_input_delay -clock sys 12.4 bus_rd bus_addr*
//!    set_output_delay -clock sys 5.0 phy_stp phy_data*
//!    set_max_delay 15 -from bus_addr_q*
//!    set_false_path -from_clock u_pll.u_pll.out1 -to_clock u_pll.u_pll.out2
//!    set_multicycle_path 2 -from_clock *.out3 -to_clock *.out4
//!    ```
//!
//!    The last two are exceptions between clocks ([`ClockException`]), each
//!    end a glob over the names the flow's timing reports give the clocks.
//!
//! 2. Attributes on the IR, read by [`Constraints::merge_attrs`]: `(* PIN
//!    = "A3" *)` (also `LOC`), `io_standard`, `drive`, `slew`, `pullup`,
//!    `pulldown`,
//!    `ddr` (the clock of a double-data-rate register at the pin) and
//!    `io_delay` on a port's net, `clock_period` or `clock_mhz` on any
//!    net, and `keep_hierarchy`, `rloc` and `region` on an
//!    instance, a cell or a module. Attribute names are matched
//!    case-insensitively, so `(* PIN *)` and `(* pin *)` are the same
//!    constraint.
//!
//! 3. Vivado's XDC, read by `Constraints::parse_xdc` in [`super::xdc`], which
//!    needs the design to resolve its queries against.
//!
//! **Precedence: the file wins.** A constraints file is written against a
//! specific board and is the later, more specific statement; an attribute
//! in the HDL is the design's own default. When both name the same port,
//! the file's pin, standard, drive, slew and pull-up are used and a note
//! says so. Attributes that the file says nothing about are kept, key by
//! key, so an HDL `io_standard` survives a file that only assigns a pin.
//!
//! # Checking
//!
//! [`Constraints::check`] verifies everything that can be verified without
//! placing anything: every port named exists and is wide enough, every pin
//! exists on the device and is usable for IO, no pin is used twice, IO
//! standards are known and agree on a bank supply voltage within each
//! bank, drive strengths and slew rates are offered by the standard,
//! regions lie inside the tile grid, instance patterns match something,
//! and clock nets exist and actually clock something. Every problem is a
//! [`Diagnostic`] with a span into the `.rcf` file or into the HDL the
//! attribute came from.
//!
//! # Vendor output
//!
//! The writers render the subset each vendor format can express, so an
//! externally placed flow works today: [`Constraints::write_pcf`] for
//! nextpnr-ice40, [`Constraints::write_lpf`] for nextpnr-ecp5,
//! [`Constraints::write_xdc`] for Vivado and [`Constraints::write_sdc`]
//! for Quartus and other SDC consumers. Each one documents what it drops,
//! and says so in a comment in its own output rather than silently losing
//! a constraint.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use super::device::{BelKind, BelRole, Device, PinName};
use super::text::{Line, Token, tokenize};
use crate::diag::{Diagnostic, Diagnostics, Severity};
use crate::ir::expr::operands;
use crate::ir::{
    AttrValue, Attrs, CellKind, Design, ExprId, Module, ModuleId, ModuleRef, NetId, PortDir,
    ProcessKind, StmtKind,
};
use crate::source::{SourceId, Span};

/// Diagnostic code for a malformed line in a `.rcf` file.
pub const RCF_SYNTAX: &str = "F0110";
/// Diagnostic code for a `.rcf` construct that is well formed but unknown.
pub const RCF_UNKNOWN: &str = "F0111";
/// Diagnostic code for a constraint naming a port the design lacks.
pub const NO_SUCH_PORT: &str = "F0201";
/// Diagnostic code for a constraint naming a pin the device lacks.
pub const NO_SUCH_PIN: &str = "F0202";
/// Diagnostic code for a pin that cannot carry a design signal.
pub const PIN_NOT_IO: &str = "F0203";
/// Diagnostic code for a pin or a port constrained twice.
pub const DUPLICATE_ASSIGNMENT: &str = "F0204";
/// Diagnostic code for an IO standard the device does not offer.
pub const NO_SUCH_IO_STANDARD: &str = "F0205";
/// Diagnostic code for IO standards that cannot share a bank.
pub const BANK_CONFLICT: &str = "F0206";
/// Diagnostic code for a drive strength or slew rate the standard lacks.
pub const BAD_IO_OPTION: &str = "F0207";
/// Diagnostic code for a region outside the device grid.
pub const BAD_REGION: &str = "F0209";
/// Diagnostic code for a reference to an undeclared region.
pub const NO_SUCH_REGION: &str = "F0210";
/// Diagnostic code for a pattern that matches nothing in the design.
pub const NO_MATCH: &str = "F0211";
/// Diagnostic code for a clock constraint on a net that is not a clock.
pub const BAD_CLOCK: &str = "F0212";

/// Where a constraint came from, which decides precedence.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Origin {
    /// A constraints file.
    File,
    /// An attribute on an IR object.
    Attribute,
}

impl Origin {
    /// A word for diagnostics.
    pub fn describe(self) -> &'static str {
        match self {
            Origin::File => "the constraints file",
            Origin::Attribute => "a source attribute",
        }
    }
}

/// The electrical options of one IO.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IoAttrs {
    /// The IO standard's name (`LVCMOS33`).
    pub io_standard: Option<String>,
    /// Drive strength in milliamperes.
    pub drive: Option<u32>,
    /// Slew rate (`slow`, `fast`), lower-cased on the way in.
    pub slew: Option<String>,
    /// `Some(true)` enables the pull-up, `Some(false)` disables it
    /// explicitly, `None` leaves it to the tool's default.
    pub pullup: Option<bool>,
    /// `Some(true)` enables the pull-down. A pad has one pull, so a pin
    /// asking for both is the constraint's mistake; the backend that
    /// configures the pad says so.
    pub pulldown: Option<bool>,
    /// The clock of a double-data-rate register at the pin, when the port
    /// is one. A DDR port carries twice as many bits as it has pins: bit
    /// `i` and bit `i + N` of an `2N`-bit port share pin `i`, the low
    /// half on the rising edge of this clock and the high half on the
    /// falling one.
    pub ddr: Option<String>,
    /// A delay between the pin and the fabric, in the device's own delay
    /// steps, on a family that has a programmable one.
    pub delay: Option<u32>,
    /// `Some(true)` holds the pad's last value (`PULLTYPE KEEPER`).
    pub keeper: Option<bool>,
    /// `IN_TERM`, upper case: `UNTUNED_SPLIT_50`.
    pub in_term: Option<String>,
    /// `DIFF_TERM`.
    pub diff_term: Option<bool>,
    /// `IBUF_LOW_PWR`. `Some(false)` is a receiver's higher performance.
    pub ibuf_low_pwr: Option<bool>,
}

impl IoAttrs {
    /// True when nothing is set.
    pub fn is_empty(&self) -> bool {
        *self == IoAttrs::default()
    }

    /// Fills in every option `self` does not set from `other`.
    ///
    /// This is the key-by-key half of the precedence rule: the receiver is
    /// the winning source, `other` the losing one.
    pub fn fill_from(&mut self, other: &IoAttrs) {
        if self.io_standard.is_none() {
            self.io_standard = other.io_standard.clone();
        }
        if self.drive.is_none() {
            self.drive = other.drive;
        }
        if self.slew.is_none() {
            self.slew = other.slew.clone();
        }
        if self.pullup.is_none() {
            self.pullup = other.pullup;
        }
        if self.pulldown.is_none() {
            self.pulldown = other.pulldown;
        }
        if self.ddr.is_none() {
            self.ddr = other.ddr.clone();
        }
        if self.delay.is_none() {
            self.delay = other.delay;
        }
        if self.keeper.is_none() {
            self.keeper = other.keeper;
        }
        if self.in_term.is_none() {
            self.in_term = other.in_term.clone();
        }
        if self.diff_term.is_none() {
            self.diff_term = other.diff_term;
        }
        if self.ibuf_low_pwr.is_none() {
            self.ibuf_low_pwr = other.ibuf_low_pwr;
        }
    }
}

/// One port (or one bit of one port) tied to one package pin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PinAssignment {
    /// The top-level port name.
    pub port: String,
    /// The bit of the port, for a vector constrained bit by bit.
    pub bit: Option<u32>,
    /// The package pin.
    pub pin: PinName,
    /// The electrical options.
    pub io: IoAttrs,
    /// Where the constraint was written.
    pub span: Span,
    /// Which front door it came through.
    pub origin: Origin,
}

impl PinAssignment {
    /// The name a vendor file uses for the constrained signal: `d` for a
    /// whole port, `d[3]` for one bit.
    pub fn signal(&self) -> String {
        match self.bit {
            Some(bit) => format!("{}[{bit}]", self.port),
            None => self.port.clone(),
        }
    }
}

/// A rectangle of the device the tools must place something inside.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Region {
    /// The region name, referred to by a [`RegionAssignment`].
    pub name: String,
    /// Left edge, inclusive.
    pub x0: u32,
    /// Bottom edge, inclusive.
    pub y0: u32,
    /// Right edge, inclusive.
    pub x1: u32,
    /// Top edge, inclusive.
    pub y1: u32,
    /// Where the constraint was written.
    pub span: Span,
}

/// A placement region stated in `SLICE_X..Y..` coordinates, as a Vivado pblock
/// is, which only a device's fabric database can turn into tiles: see
/// [`Constraints::resolve_site_regions`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SiteRegion {
    /// The region's name, referred to by a [`RegionAssignment`].
    pub name: String,
    /// The lowest slice column.
    pub x0: u32,
    /// The lowest slice row.
    pub y0: u32,
    /// The highest slice column.
    pub x1: u32,
    /// The highest slice row.
    pub y1: u32,
    /// Where the constraint was written.
    pub span: Span,
}

/// Instances matching a pattern, confined to a [`Region`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegionAssignment {
    /// A glob over instance and cell names (`u_cpu/*`).
    pub pattern: String,
    /// The region's name.
    pub region: String,
    /// Where the constraint was written.
    pub span: Span,
    /// Which front door it came through.
    pub origin: Origin,
}

/// A relative placement macro: instances placed at a fixed offset from
/// each other, so a datapath keeps its shape.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rloc {
    /// A glob over instance and cell names.
    pub pattern: String,
    /// Column offset from the group's anchor.
    pub dx: i32,
    /// Row offset from the group's anchor.
    pub dy: i32,
    /// The macro this offset belongs to; instances in one group are placed
    /// together.
    pub group: Option<String>,
    /// Where the constraint was written.
    pub span: Span,
    /// Which front door it came through.
    pub origin: Origin,
}

/// One clock: a name, the net that carries it and its period.
#[derive(Clone, Debug, PartialEq)]
pub struct ClockDef {
    /// The clock's name, used by the path constraints.
    pub name: String,
    /// The net or port carrying the clock.
    pub net: String,
    /// The period in nanoseconds.
    pub period_ns: f64,
    /// How long after its rising edge the clock falls, in nanoseconds: what a
    /// path from a register on its rising edge to one on its falling edge
    /// has, the rest of the period being what the path back has. `None` is
    /// half the period. A `create_clock -waveform`'s second edge less its
    /// first.
    pub high_ns: Option<f64>,
    /// Where the constraint was written.
    pub span: Span,
    /// Which front door it came through.
    pub origin: Origin,
}

impl ClockDef {
    /// The frequency in MHz implied by the period.
    pub fn frequency_mhz(&self) -> f64 {
        if self.period_ns > 0.0 {
            1000.0 / self.period_ns
        } else {
            0.0
        }
    }
}

/// A set of paths, named by where they start and end.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PathSpec {
    /// A glob over start points, or `None` for "anywhere".
    pub from: Option<String>,
    /// A glob over end points, or `None` for "anywhere".
    pub to: Option<String>,
    /// Where the constraint was written.
    pub span: Span,
}

/// Paths allowed to take more than one clock period.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MulticyclePath {
    /// How many periods the path may take.
    pub cycles: u32,
    /// True when the constraint applies to the hold check rather than the
    /// setup check.
    pub hold: bool,
    /// Which paths.
    pub path: PathSpec,
}

/// Paths allowed a delay of their own instead of their clock's period:
/// SDC's `set_max_delay`. The timing-driven 7-series flow applies one
/// with one end, `-from` or `-to`, to the paths from or to the instances
/// that end names, and one with both to the paths between the two.
#[derive(Clone, Debug, PartialEq)]
pub struct MaxDelay {
    /// The delay the paths may take, ns.
    pub delay_ns: f64,
    /// Which paths.
    pub path: PathSpec,
}

/// A clock, as an exception between clocks names it: see [`ClockException`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClockName {
    /// A glob over the names the timing gives its clocks: a `create_clock`'s
    /// name, or what the flow's reports call a clock manager's output
    /// (`u_pll.u_pll.out1`).
    Named(String),
    /// An output of a clock manager: the manager's cell as the netlist names
    /// it (`u_top.u_mmcm`), and the output's pin (`CLKOUT3`, `CLKOUT0B`). What
    /// an XDC's clock on such a pin is, whether the file made it or Vivado
    /// would have derived it.
    ManagerOutput {
        /// The manager's cell.
        cell: String,
        /// The output pin.
        pin: String,
    },
}

/// What a [`ClockException`] does to the paths it names.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ClockExceptionKind {
    /// They are not timed: `set_false_path`, `set_clock_groups`.
    FalsePath,
    /// Their capturing edge is `cycles - 1` periods later than the first
    /// after the launching edge, periods of the capturing clock, or of the
    /// launching one with `start`: `set_multicycle_path -setup`.
    Multicycle {
        /// How many cycles the paths may take.
        cycles: u32,
        /// `-start`: the cycles are the launching clock's.
        start: bool,
    },
    /// They are given this many ns in place of the time between their
    /// clocks' edges: `set_max_delay`.
    MaxDelay(f64),
}

/// An exception for every path from a register on one clock to a register on
/// another, where the timing times such paths at all: the 7-series flow does
/// between two outputs of one clock manager
/// (`fpga::place::PlaceTiming::related`), and applies this to the relation
/// between the two clocks, so the placement, the route and the reports all
/// see it. Between two clocks whose paths are not timed it changes nothing.
#[derive(Clone, Debug, PartialEq)]
pub struct ClockException {
    /// The launching clocks.
    pub from: Vec<ClockName>,
    /// The capturing clocks.
    pub to: Vec<ClockName>,
    /// What the paths are given.
    pub kind: ClockExceptionKind,
    /// Where the constraint was written.
    pub span: Span,
}

/// When an input port's data arrives, after an edge of the clock that
/// launched it: SDC's `set_input_delay -max`.
///
/// As in SDC, the data is captured on the clock's next edge after the one
/// that launched it. A bus whose data its sender launches on the very edge
/// the design must capture it on says so with a delay one period past the
/// sender's own clock to output.
#[derive(Clone, Debug, PartialEq)]
pub struct InputDelay {
    /// The clock, by its `create_clock` name.
    pub clock: String,
    /// The delay in nanoseconds.
    pub delay_ns: f64,
    /// Globs over the input ports it applies to.
    pub ports: Vec<String>,
    /// Where the constraint was written.
    pub span: Span,
}

/// How long before an edge of its clock an output port's data must be
/// settled at the pad: SDC's `set_output_delay -max`, the setup the device
/// outside asks for and the board's delay to it.
///
/// As in SDC, the data is launched on one edge of the clock and has to be
/// there this long before the clock's next edge: the next rising one, or
/// with [`OutputDelay::falling`] the next falling one. The delay may be
/// negative, for a device that takes its data after the edge.
#[derive(Clone, Debug, PartialEq)]
pub struct OutputDelay {
    /// The clock, by its `create_clock` name.
    pub clock: String,
    /// The delay in nanoseconds.
    pub delay_ns: f64,
    /// Whether the delay is before the clock's falling edge
    /// (`-clock_fall`) and not its rising one.
    pub falling: bool,
    /// Globs over the output ports it applies to.
    pub ports: Vec<String>,
    /// Where the constraint was written.
    pub span: Span,
}

/// A named group of nets that belong to one clock domain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClockDomain {
    /// The domain's name.
    pub name: String,
    /// The nets in it.
    pub nets: Vec<String>,
    /// Where the constraint was written.
    pub span: Span,
}

/// Everything constraining one design on one device.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Constraints {
    /// Pin assignments, in the order they were stated.
    pub pins: Vec<PinAssignment>,
    /// A bank's `INTERNAL_VREF`: its number as a word, the value in
    /// millivolts, and where it was said.
    pub internal_vref: Vec<(String, u32, Span)>,
    /// Declared placement regions.
    pub regions: Vec<Region>,
    /// Placement regions in slice coordinates, not yet in tiles.
    pub site_regions: Vec<SiteRegion>,
    /// Instances confined to a region.
    pub region_assignments: Vec<RegionAssignment>,
    /// Relative placement macros.
    pub rlocs: Vec<Rloc>,
    /// Globs over instances whose hierarchy must survive optimisation.
    pub keep_hierarchy: Vec<(String, Span, Origin)>,
    /// Clock definitions.
    pub clocks: Vec<ClockDef>,
    /// Paths excluded from timing analysis.
    pub false_paths: Vec<PathSpec>,
    /// Paths given more than one period.
    pub multicycle_paths: Vec<MulticyclePath>,
    /// Paths given a delay of their own.
    pub max_delays: Vec<MaxDelay>,
    /// When input ports' data arrives, against their clocks.
    pub input_delays: Vec<InputDelay>,
    /// How long before their clocks' edges output ports' data must be
    /// settled, in the order they were stated: of two that name one port,
    /// the later stands.
    pub output_delays: Vec<OutputDelay>,
    /// Declared clock domains.
    pub clock_domains: Vec<ClockDomain>,
    /// Exceptions between clocks, in the order they were stated: a later one
    /// of a pair of clocks is applied after an earlier one.
    pub clock_exceptions: Vec<ClockException>,
    /// `write_bitstream` options an XDC sets, `set_property <name> <value>
    /// [current_design]` with a name `xc7::options::option_table` knows: the
    /// name and value as written, and where. The 7-series bitstream takes
    /// them before any `--bitstream-option`, which overrides one of the same
    /// name.
    pub bitstream_options: Vec<(String, String, Span)>,
}

impl Constraints {
    /// An empty set.
    pub fn new() -> Self {
        Self::default()
    }

    /// True when nothing is constrained.
    pub fn is_empty(&self) -> bool {
        self.pins.is_empty()
            && self.regions.is_empty()
            && self.site_regions.is_empty()
            && self.region_assignments.is_empty()
            && self.rlocs.is_empty()
            && self.keep_hierarchy.is_empty()
            && self.internal_vref.is_empty()
            && self.clocks.is_empty()
            && self.false_paths.is_empty()
            && self.multicycle_paths.is_empty()
            && self.max_delays.is_empty()
            && self.clock_domains.is_empty()
            && self.clock_exceptions.is_empty()
    }

    /// The assignment constraining `port`, or one of its bits.
    pub fn pin_of(&self, port: &str, bit: Option<u32>) -> Option<&PinAssignment> {
        self.pins
            .iter()
            .find(|p| p.port == port && p.bit == bit)
            .or_else(|| self.pins.iter().find(|p| p.port == port && p.bit.is_none()))
    }

    /// The clock carried by `net`, if one is declared.
    pub fn clock_of_net(&self, net: &str) -> Option<&ClockDef> {
        self.clocks.iter().find(|c| c.net == net)
    }

    /// True when `name` matches a `keep_hierarchy` pattern.
    pub fn keeps_hierarchy(&self, name: &str) -> bool {
        self.keep_hierarchy
            .iter()
            .any(|(pattern, _, _)| matches_glob(pattern, name))
    }

    /// Turns each [`SiteRegion`] into a [`Region`] of the tiles its corner
    /// sites are in, `tile_of` being the fabric database's answer for a site.
    /// A Reticle region is a rectangle of tiles, so one that names half of a
    /// tile's two slices gets the whole tile, which is also what Vivado does
    /// to such a range (`Place 30-8517`), and any column between that holds no
    /// slice is inside it too. A corner no tile has is reported, and the region
    /// and what was assigned to it dropped: Vivado reports it too (`Place
    /// 30-8519`) and carries on without it.
    pub fn resolve_site_regions(
        &mut self,
        tile_of: impl Fn(&str) -> Option<(u32, u32)>,
        diags: &mut Diagnostics,
    ) {
        for site in std::mem::take(&mut self.site_regions) {
            let corners: Vec<(u32, u32)> = [(site.x0, site.y0), (site.x1, site.y1)]
                .iter()
                .filter_map(|(x, y)| tile_of(&format!("SLICE_X{x}Y{y}")))
                .collect();
            let &[a, b] = corners.as_slice() else {
                diags.push(
                    Diagnostic::warning(format!(
                        "pblock `{}` reaches SLICE_X{}Y{}:SLICE_X{}Y{}, outside this device: it \
                         confines nothing",
                        site.name, site.x0, site.y0, site.x1, site.y1
                    ))
                    .with_code(super::xdc::XDC_NOT_HONOURED)
                    .with_span(site.span),
                );
                self.region_assignments.retain(|r| r.region != site.name);
                continue;
            };
            self.regions.push(Region {
                name: site.name,
                x0: a.0.min(b.0),
                y0: a.1.min(b.1),
                x1: a.0.max(b.0),
                y1: a.1.max(b.1),
                span: site.span,
            });
        }
    }

    /// Parses a `.rcf` file.
    ///
    /// Malformed lines are reported through `diags` and skipped, so one
    /// bad constraint does not lose the file.
    pub fn parse(text: &str, file: SourceId, diags: &mut Diagnostics) -> Constraints {
        let lines = tokenize(text, file);
        let mut out = Constraints::new();
        for line in &lines {
            let mut parser = LineParser {
                line,
                diags,
                failed: false,
            };
            parser.directive(&mut out);
        }
        out
    }

    /// Adds every constraint of `other` that `self` does not already
    /// state, following the precedence rule: `self` wins.
    ///
    /// A pin assignment of `other` for a port `self` already constrains is
    /// dropped, but its IO options fill in the ones `self` leaves open.
    /// Everything else is appended when an equal constraint is not already
    /// present.
    pub fn merge(&mut self, other: Constraints, diags: &mut Diagnostics) {
        for pin in other.pins {
            match self
                .pins
                .iter_mut()
                .find(|p| p.port == pin.port && p.bit == pin.bit)
            {
                Some(existing) => {
                    // An assignment with no pin name is not a pin
                    // assignment at all: `from_attrs` makes one to carry
                    // the electrical options of a port whose attributes
                    // name no pin — `(* ddr = "clk_x5" *)`, say — and
                    // those options are merged below rather than
                    // overridden. Calling that an override printed
                    // "overriding pin  from a source attribute", with a
                    // hole where the pin should be, for every such port.
                    if existing.pin != pin.pin && !existing.pin.is_empty() && !pin.pin.is_empty() {
                        diags.push(
                            Diagnostic::new(
                                Severity::Note,
                                format!(
                                    "port `{}` is assigned pin {} by {}, overriding pin {} from {}",
                                    existing.signal(),
                                    existing.pin,
                                    existing.origin.describe(),
                                    pin.pin,
                                    pin.origin.describe()
                                ),
                            )
                            .with_label(existing.span, "this assignment is used")
                            .with_secondary(pin.span, "this one is ignored"),
                        );
                    }
                    existing.io.fill_from(&pin.io);
                }
                None => self.pins.push(pin),
            }
        }
        for option in other.bitstream_options {
            if !self
                .bitstream_options
                .iter()
                .any(|(name, _, _)| name.eq_ignore_ascii_case(&option.0))
            {
                self.bitstream_options.push(option);
            }
        }
        for region in other.regions {
            if !self.regions.iter().any(|r| r.name == region.name) {
                self.regions.push(region);
            }
        }
        for region in other.site_regions {
            if !self.site_regions.iter().any(|r| r.name == region.name) {
                self.site_regions.push(region);
            }
        }
        for assignment in other.region_assignments {
            if !self
                .region_assignments
                .iter()
                .any(|a| a.pattern == assignment.pattern)
            {
                self.region_assignments.push(assignment);
            }
        }
        for rloc in other.rlocs {
            if !self.rlocs.iter().any(|r| r.pattern == rloc.pattern) {
                self.rlocs.push(rloc);
            }
        }
        for vref in other.internal_vref {
            if !self
                .internal_vref
                .iter()
                .any(|(bank, _, _)| *bank == vref.0)
            {
                self.internal_vref.push(vref);
            }
        }
        for keep in other.keep_hierarchy {
            if !self.keep_hierarchy.iter().any(|(p, _, _)| *p == keep.0) {
                self.keep_hierarchy.push(keep);
            }
        }
        for clock in other.clocks {
            if !self.clocks.iter().any(|c| c.net == clock.net) {
                self.clocks.push(clock);
            }
        }
        self.false_paths.extend(other.false_paths);
        self.multicycle_paths.extend(other.multicycle_paths);
        self.max_delays.extend(other.max_delays);
        self.clock_exceptions.extend(other.clock_exceptions);
        // Missing here until 2026-10-29, which nothing noticed while the
        // only constraints merged were a source's attributes, where no
        // input delay can be written. Once several files were merged
        // (`--constraints` given twice), the Husky Plus's bus lost its
        // 13.4 ns input delays and every bus pad was timed in every domain
        // from its buffer alone.
        for delay in other.input_delays {
            if !self
                .input_delays
                .iter()
                .any(|d| d.clock == delay.clock && d.ports == delay.ports)
            {
                self.input_delays.push(delay);
            }
        }
        // Of two that name one port the later stands, and what is merged in
        // gives way to what is here already, as everything else of it does:
        // so its delays go before these.
        let mut delays: Vec<OutputDelay> = other
            .output_delays
            .into_iter()
            .filter(|delay| {
                !self.output_delays.iter().any(|d| {
                    d.clock == delay.clock && d.falling == delay.falling && d.ports == delay.ports
                })
            })
            .collect();
        delays.append(&mut self.output_delays);
        self.output_delays = delays;
        for domain in other.clock_domains {
            if !self.clock_domains.iter().any(|d| d.name == domain.name) {
                self.clock_domains.push(domain);
            }
        }
    }

    /// Reads the constraints written as attributes in `module` and merges
    /// them in behind what is already here.
    ///
    /// See the module documentation for the attribute names and for the
    /// precedence rule.
    pub fn merge_attrs(&mut self, design: &Design, module: ModuleId, diags: &mut Diagnostics) {
        let from_attrs = Constraints::from_attrs(design, module);
        self.merge(from_attrs, diags);
    }

    /// The constraints written as attributes in `module`, on their own.
    pub fn from_attrs(design: &Design, module: ModuleId) -> Constraints {
        let mut out = Constraints::new();
        let Some(module) = design.modules.get(module) else {
            return out;
        };
        for port in &module.ports {
            let Some(net) = module.nets.get(port.net) else {
                continue;
            };
            let attrs = &net.attrs;
            let io = io_attrs_of(attrs);
            if let Some(pin) = attr_str(attrs, &["pin", "loc", "package_pin"]) {
                out.pins.push(PinAssignment {
                    port: port.name.as_str().to_owned(),
                    bit: None,
                    pin,
                    io,
                    span: net.span,
                    origin: Origin::Attribute,
                });
            } else if !io.is_empty() {
                // Electrical options without a pin still travel to the IO
                // buffer, so keep them as an assignment to no pin.
                out.pins.push(PinAssignment {
                    port: port.name.as_str().to_owned(),
                    bit: None,
                    pin: String::new(),
                    io,
                    span: net.span,
                    origin: Origin::Attribute,
                });
            }
            if let Some(period) = attr_f64(attrs, &["clock_period", "period"]).or_else(|| {
                attr_f64(attrs, &["clock_mhz"])
                    .filter(|mhz| *mhz > 0.0)
                    .map(|mhz| 1000.0 / mhz)
            }) {
                out.clocks.push(ClockDef {
                    name: port.name.as_str().to_owned(),
                    net: net.name.as_str().to_owned(),
                    period_ns: period,
                    high_ns: None,
                    span: net.span,
                    origin: Origin::Attribute,
                });
            }
        }
        // An internal net may carry a clock too, which is how a design
        // asks for a generated one in its source:
        // `(* clock_mhz = 48 *) wire sys;` with nothing driving `sys` is
        // a request for a PLL, and `fpga::primitives` answers it.
        for (id, net) in module.nets.iter() {
            if module.ports.iter().any(|p| p.net == id) {
                continue;
            }
            let attrs = &net.attrs;
            let Some(period) = attr_f64(attrs, &["clock_period"]).or_else(|| {
                attr_f64(attrs, &["clock_mhz"])
                    .filter(|mhz| *mhz > 0.0)
                    .map(|mhz| 1000.0 / mhz)
            }) else {
                continue;
            };
            out.clocks.push(ClockDef {
                name: net.name.as_str().to_owned(),
                net: net.name.as_str().to_owned(),
                period_ns: period,
                high_ns: None,
                span: net.span,
                origin: Origin::Attribute,
            });
        }
        let objects = module
            .instances
            .iter()
            .map(|(_, i)| (i.name.as_str(), &i.attrs, i.span))
            .chain(
                module
                    .cells
                    .iter()
                    .map(|(_, c)| (c.name.as_str(), &c.attrs, c.span)),
            );
        for (name, attrs, span) in objects {
            if attrs.is_set("keep_hierarchy") || attrs.is_set("KEEP_HIERARCHY") {
                out.keep_hierarchy
                    .push((name.to_owned(), span, Origin::Attribute));
            }
            if let Some(value) = attr_str(attrs, &["rloc"])
                && let Some((dx, dy)) = parse_rloc(&value)
            {
                out.rlocs.push(Rloc {
                    pattern: name.to_owned(),
                    dx,
                    dy,
                    group: attr_str(attrs, &["rloc_group", "u_set", "hu_set"]),
                    span,
                    origin: Origin::Attribute,
                });
            }
            if let Some(region) = attr_str(attrs, &["region", "pblock"]) {
                out.region_assignments.push(RegionAssignment {
                    pattern: name.to_owned(),
                    region,
                    span,
                    origin: Origin::Attribute,
                });
            }
        }
        if module.attrs.is_set("keep_hierarchy") {
            out.keep_hierarchy.push((
                module.name.as_str().to_owned(),
                module.span,
                Origin::Attribute,
            ));
        }
        out
    }

    /// Checks every constraint against the design's top module and the
    /// device; see the module documentation for the list.
    pub fn check(&self, design: &Design, device: &Device, diags: &mut Diagnostics) {
        match design.top {
            Some(top) => self.check_module(design, top, device, diags),
            None => diags.push(Diagnostic::error(
                "the design has no top module, so constraints cannot be checked",
            )),
        }
    }

    /// Checks every constraint against `module` and the device.
    pub fn check_module(
        &self,
        design: &Design,
        module: ModuleId,
        device: &Device,
        diags: &mut Diagnostics,
    ) {
        let Some(module) = design.modules.get(module) else {
            diags.push(Diagnostic::error("the module to check does not exist"));
            return;
        };
        self.check_pins(module, device, diags);
        self.check_placement(design, module, device, diags);
        self.check_timing(design, module, device, diags);
    }

    fn check_pins(&self, module: &Module, device: &Device, diags: &mut Diagnostics) {
        // Which pin and which port bit has been claimed, and by whom.
        let mut pin_used: Vec<(&str, Span)> = Vec::new();
        let mut port_used: Vec<(String, Span)> = Vec::new();
        // Bank name to the (vccio, standard, span) that fixed it.
        let mut bank_vccio: BTreeMap<String, (String, String, Span)> = BTreeMap::new();

        for assignment in &self.pins {
            let signal = assignment.signal();
            match module.port(&assignment.port) {
                Some(port) => {
                    let width = module.nets.get(port.net).and_then(|n| n.ty.width());
                    if let (Some(bit), Some(width)) = (assignment.bit, width)
                        && bit >= width
                    {
                        diags.push(
                            Diagnostic::error(format!(
                                "port `{}` has {width} bits, so there is no bit {bit}",
                                assignment.port
                            ))
                            .with_code(NO_SUCH_PORT)
                            .with_span(assignment.span),
                        );
                    }
                }
                None => diags.push(
                    Diagnostic::error(format!(
                        "no port named `{}` in module `{}`",
                        assignment.port, module.name
                    ))
                    .with_code(NO_SUCH_PORT)
                    .with_span(assignment.span),
                ),
            }

            if let Some((_, first)) = port_used.iter().find(|(name, _)| *name == signal) {
                diags.push(
                    Diagnostic::error(format!("port `{signal}` is assigned a pin twice"))
                        .with_code(DUPLICATE_ASSIGNMENT)
                        .with_label(assignment.span, "assigned again here")
                        .with_secondary(*first, "first assigned here"),
                );
            } else {
                port_used.push((signal.clone(), assignment.span));
            }

            let pin = if assignment.pin.is_empty() {
                None
            } else {
                match device.pin(&assignment.pin) {
                    Some(pin) => {
                        if !pin.kind.is_io() {
                            diags.push(
                                Diagnostic::error(format!(
                                    "pin {} of `{}` is a {} pin and cannot carry `{signal}`",
                                    pin.name, device.name, pin.kind
                                ))
                                .with_code(PIN_NOT_IO)
                                .with_span(assignment.span),
                            );
                        }
                        if let Some((_, first)) =
                            pin_used.iter().find(|(name, _)| *name == pin.name)
                        {
                            diags.push(
                                Diagnostic::error(format!(
                                    "pin {} is assigned to two signals",
                                    pin.name
                                ))
                                .with_code(DUPLICATE_ASSIGNMENT)
                                .with_label(assignment.span, "assigned again here")
                                .with_secondary(*first, "first assigned here"),
                            );
                        } else {
                            pin_used.push((pin.name.as_str(), assignment.span));
                        }
                        Some(pin)
                    }
                    None if device.pins_partial => {
                        // The database knows its list is incomplete, so
                        // an unlisted pin may well exist: say that it is
                        // unchecked, and leave the verdict to the tool
                        // that has the package.
                        diags.push(
                            Diagnostic::warning(format!(
                                "pin {} is not in Reticle's partial pin list for `{}`, so it \
                                 is not checked here",
                                assignment.pin, device.name
                            ))
                            .with_code(NO_SUCH_PIN)
                            .with_span(assignment.span)
                            .with_note(
                                "the place-and-route tool checks it against the real package \
                                 and refuses it if the package has no such IO pin",
                            ),
                        );
                        if let Some((_, first)) = pin_used
                            .iter()
                            .find(|(name, _)| *name == assignment.pin.as_str())
                        {
                            diags.push(
                                Diagnostic::error(format!(
                                    "pin {} is assigned to two signals",
                                    assignment.pin
                                ))
                                .with_code(DUPLICATE_ASSIGNMENT)
                                .with_label(assignment.span, "assigned again here")
                                .with_secondary(*first, "first assigned here"),
                            );
                        } else {
                            pin_used.push((assignment.pin.as_str(), assignment.span));
                        }
                        None
                    }
                    None => {
                        let mut diag = Diagnostic::error(format!(
                            "`{}` has no pin named {}",
                            device.name, assignment.pin
                        ))
                        .with_code(NO_SUCH_PIN)
                        .with_span(assignment.span);
                        if device.pins.is_empty() {
                            diag = diag.with_note(format!(
                                "the database records no package pins for `{}`",
                                device.name
                            ));
                        }
                        diags.push(diag);
                        None
                    }
                }
            };

            // A port's direction, for a receiver that needs no bank supply.
            let input = module
                .ports
                .iter()
                .find(|p| module.nets[p.net].name.as_str() == assignment.port)
                .is_some_and(|p| p.dir == crate::ir::PortDir::In);
            self.check_io_attrs(assignment, pin, input, device, &mut bank_vccio, diags);
        }
    }

    fn check_io_attrs(
        &self,
        assignment: &PinAssignment,
        pin: Option<&super::device::Pin>,
        input: bool,
        device: &Device,
        bank_vccio: &mut BTreeMap<String, (String, String, Span)>,
        diags: &mut Diagnostics,
    ) {
        let Some(name) = &assignment.io.io_standard else {
            return;
        };
        let Some(standard) = device.io_standard(name) else {
            diags.push(
                Diagnostic::error(format!(
                    "`{}` does not offer the IO standard `{name}`",
                    device.name
                ))
                .with_code(NO_SUCH_IO_STANDARD)
                .with_span(assignment.span)
                .with_note(format!(
                    "known standards: {}",
                    device
                        .io_standards
                        .iter()
                        .map(|s| s.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                )),
            );
            return;
        };
        if let Some(drive) = assignment.io.drive
            && !standard.drive_strengths.is_empty()
            && !standard.drive_strengths.contains(&drive)
        {
            diags.push(
                Diagnostic::error(format!(
                    "`{}` does not offer a drive strength of {drive} mA",
                    standard.name
                ))
                .with_code(BAD_IO_OPTION)
                .with_span(assignment.span)
                .with_note(format!(
                    "available: {}",
                    standard
                        .drive_strengths
                        .iter()
                        .map(u32::to_string)
                        .collect::<Vec<_>>()
                        .join(", ")
                )),
            );
        }
        if let Some(slew) = &assignment.io.slew
            && !standard.slew_rates.is_empty()
            && !standard.slew_rates.iter().any(|s| s == slew)
        {
            diags.push(
                Diagnostic::error(format!(
                    "`{}` does not offer the slew rate `{slew}`",
                    standard.name
                ))
                .with_code(BAD_IO_OPTION)
                .with_span(assignment.span)
                .with_note(format!("available: {}", standard.slew_rates.join(", "))),
            );
        }
        // A drive or slew on a standard with no choice of them, which Vivado
        // warns of and ignores (`Vivado 12-4708`, `12-4709`).
        if assignment.io.drive.is_some() && standard.drive_strengths.is_empty() {
            diags.push(
                Diagnostic::warning(format!(
                    "`{}` has no choice of drive, so the one asked for has no effect",
                    standard.name
                ))
                .with_code(BAD_IO_OPTION)
                .with_span(assignment.span),
            );
        }
        if assignment.io.slew.is_some() && standard.slew_rates.is_empty() {
            diags.push(
                Diagnostic::warning(format!(
                    "`{}` has no choice of slew rate, so the one asked for has no effect",
                    standard.name
                ))
                .with_code(BAD_IO_OPTION)
                .with_span(assignment.span),
            );
        }
        // Bank rules: the standard's supply must be one the bank offers,
        // and one bank cannot run at two voltages at once. A receiver that
        // compares with a reference or its other ball asks nothing of the
        // supply, unless it is terminated; `xc7::pads` has what was measured.
        if input
            && standard.input_free
            && assignment.io.in_term.as_deref().is_none_or(|t| t == "NONE")
            && assignment.io.diff_term != Some(true)
        {
            return;
        }
        let (Some(pin), Some(vccio)) = (pin, standard.vccio.as_ref()) else {
            return;
        };
        let Some(bank_name) = pin.bank.as_deref() else {
            return;
        };
        let Some(bank) = device.io_bank(bank_name) else {
            return;
        };
        if !bank.vccio_options.is_empty() && !bank.vccio_options.contains(vccio) {
            diags.push(
                Diagnostic::error(format!(
                    "bank {bank_name} cannot supply {vccio} V, which `{}` needs",
                    standard.name
                ))
                .with_code(BANK_CONFLICT)
                .with_span(assignment.span)
                .with_note(format!(
                    "bank {bank_name} offers {}",
                    bank.vccio_options.join(", ")
                )),
            );
            return;
        }
        match bank_vccio.get(bank_name) {
            Some((first_vccio, first_std, first_span)) if first_vccio != vccio => {
                diags.push(
                    Diagnostic::error(format!(
                        "bank {bank_name} would need {vccio} V for `{}` and {first_vccio} V for `{first_std}`",
                        standard.name
                    ))
                    .with_code(BANK_CONFLICT)
                    .with_label(assignment.span, "this IO standard")
                    .with_secondary(*first_span, "conflicts with this one")
                    .with_note("every pin of a bank shares one supply voltage"),
                );
            }
            Some(_) => {}
            None => {
                bank_vccio.insert(
                    bank.name.clone(),
                    (vccio.clone(), standard.name.clone(), assignment.span),
                );
            }
        }
    }

    fn check_placement(
        &self,
        design: &Design,
        module: &Module,
        device: &Device,
        diags: &mut Diagnostics,
    ) {
        // Below the top as well, as the placer matches them: see
        // `placement_names`.
        let names = placement_names(design, module);
        for region in &self.regions {
            if region.x0 > region.x1 || region.y0 > region.y1 {
                diags.push(
                    Diagnostic::error(format!(
                        "region `{}` is empty: ({}, {}) is not below-left of ({}, {})",
                        region.name, region.x0, region.y0, region.x1, region.y1
                    ))
                    .with_code(BAD_REGION)
                    .with_span(region.span),
                );
                continue;
            }
            match device.tile_grid {
                Some(grid) => {
                    if !grid.contains(region.x1, region.y1) {
                        diags.push(
                            Diagnostic::error(format!(
                                "region `{}` reaches ({}, {}), outside the {}x{} grid of `{}`",
                                region.name,
                                region.x1,
                                region.y1,
                                grid.width,
                                grid.height,
                                device.name
                            ))
                            .with_code(BAD_REGION)
                            .with_span(region.span),
                        );
                    }
                }
                None => diags.push(
                    Diagnostic::warning(format!(
                        "`{}` records no tile grid, so region `{}` cannot be checked",
                        device.name, region.name
                    ))
                    .with_code(BAD_REGION)
                    .with_span(region.span),
                ),
            }
        }
        let mut seen: Vec<&str> = Vec::new();
        for region in &self.regions {
            if seen.contains(&region.name.as_str()) {
                diags.push(
                    Diagnostic::error(format!("region `{}` is declared twice", region.name))
                        .with_code(DUPLICATE_ASSIGNMENT)
                        .with_span(region.span),
                );
            }
            seen.push(&region.name);
        }
        for assignment in &self.region_assignments {
            if !self.regions.iter().any(|r| r.name == assignment.region)
                && !self
                    .site_regions
                    .iter()
                    .any(|r| r.name == assignment.region)
            {
                diags.push(
                    Diagnostic::error(format!("no region named `{}`", assignment.region))
                        .with_code(NO_SUCH_REGION)
                        .with_span(assignment.span),
                );
            }
            check_pattern(
                &assignment.pattern,
                &names,
                "instance",
                assignment.span,
                diags,
            );
        }
        for rloc in &self.rlocs {
            check_pattern(&rloc.pattern, &names, "instance", rloc.span, diags);
        }
        for (pattern, span, _) in &self.keep_hierarchy {
            let mut all = names.clone();
            all.push(module.name.as_str().to_owned());
            check_pattern(pattern, &all, "instance", *span, diags);
        }
    }

    fn check_timing(
        &self,
        design: &Design,
        module: &Module,
        device: &Device,
        diags: &mut Diagnostics,
    ) {
        let clock_nets = clock_driven_nets(design, module, device);
        // A clock constrained on a net nothing drives is one the design
        // asks a PLL for, and the PLL is fed from a clock constrained on
        // an input port — which then clocks no flip-flop directly and
        // must not be called useless for it.
        //
        // "Nothing drives" has to mean "nothing writes", which is why
        // this is `written_nets` and not `driven_nets`: the latter counts
        // every net an instance touches, and the net a design asks a PLL
        // for is touched by every block that uses it. Checked before
        // flattening — which is when a board file is checked — that hid
        // every PLL request in a hierarchical design behind a warning
        // saying its reference clock clocked nothing.
        let written = written_nets(design, module);
        // And a *request* is a net nothing writes that something still
        // reads: an unwritten net nothing reads either is a constraint on
        // nothing, which is worth the warning.
        let read = read_nets(module);
        let generated = |net: &str| -> bool {
            module.net_by_name(net).is_some_and(|id| {
                !written.get(id.index()).copied().unwrap_or(true)
                    && read.get(id.index()).copied().unwrap_or(false)
            })
        };
        let feeds_a_pll = self.clocks.iter().any(|clock| generated(&clock.net));
        // Names inside instances, as the flattened design will have them:
        // a clock may be a net of a submodule, `reg_la.observer_clk_prebuf`,
        // which no net of the top is named.
        let names = timing_point_names(design, module);
        let mut seen: Vec<&str> = Vec::new();
        for clock in &self.clocks {
            if seen.contains(&clock.name.as_str()) {
                diags.push(
                    Diagnostic::error(format!("clock `{}` is defined twice", clock.name))
                        .with_code(DUPLICATE_ASSIGNMENT)
                        .with_span(clock.span),
                );
            }
            seen.push(&clock.name);
            if clock.period_ns <= 0.0 {
                diags.push(
                    Diagnostic::error(format!(
                        "clock `{}` has a period of {} ns",
                        clock.name, clock.period_ns
                    ))
                    .with_code(BAD_CLOCK)
                    .with_span(clock.span),
                );
            }
            let inside = module.net_by_name(&clock.net).is_none()
                && clock.net.contains('.')
                && names.contains(&clock.net);
            if module.net_by_name(&clock.net).is_none() && !inside {
                diags.push(
                    Diagnostic::error(format!(
                        "no net named `{}` in module `{}`",
                        clock.net, module.name
                    ))
                    .with_code(BAD_CLOCK)
                    .with_span(clock.span),
                );
            } else if !inside
                && !matches!(
                    trace_clock(design, module, device, &clock.net, &clock_nets, 0),
                    ClockReach::Sink
                )
                && !self
                    .pins
                    .iter()
                    .any(|p| p.io.ddr.as_deref() == Some(clock.net.as_str()))
                && !generated(&clock.net)
                && !(feeds_a_pll && reaches_input_port(module, &clock.net))
            {
                diags.push(
                    Diagnostic::warning(format!(
                        "net `{}` does not clock anything in `{}`",
                        clock.net, module.name
                    ))
                    .with_code(BAD_CLOCK)
                    .with_span(clock.span)
                    .with_note(
                        "a clock constraint on a net that reaches no flip-flop clock pin has no effect",
                    ),
                );
            }
        }
        let mut checked = PathChecks::default();
        for path in &self.false_paths {
            check_path(path, &names, &mut checked, diags);
        }
        for path in &self.multicycle_paths {
            if path.cycles == 0 {
                diags.push(
                    Diagnostic::error("a multicycle path must span at least one cycle")
                        .with_code(BAD_CLOCK)
                        .with_span(path.path.span),
                );
            }
            check_path(&path.path, &names, &mut checked, diags);
        }
        for delay in &self.max_delays {
            if delay.delay_ns.is_nan() || delay.delay_ns <= 0.0 {
                diags.push(
                    Diagnostic::error("a maximum delay must be a positive number of ns")
                        .with_code(BAD_CLOCK)
                        .with_span(delay.path.span),
                );
            }
            if delay.path.from.is_none() && delay.path.to.is_none() {
                diags.push(
                    Diagnostic::error("`set_max_delay` needs `-from` or `-to`")
                        .with_code(BAD_CLOCK)
                        .with_span(delay.path.span),
                );
            }
            check_path(&delay.path, &names, &mut checked, diags);
        }
        let mut inputs: Vec<String> = Vec::new();
        for port in module.ports.iter().filter(|p| p.dir != PortDir::Out) {
            inputs.push(port.name.as_str().to_owned());
            // One bit of a bus goes by its pad's buffer.
            let width = module.nets.get(port.net).and_then(|n| n.ty.width());
            for bit in 0..width.unwrap_or(1) {
                inputs.push(format!("{}$io{bit}", port.name));
            }
        }
        for delay in &self.input_delays {
            if !self.clocks.iter().any(|c| c.name == delay.clock) {
                diags.push(
                    Diagnostic::error(format!("no clock named `{}`", delay.clock))
                        .with_code(BAD_CLOCK)
                        .with_span(delay.span),
                );
            }
            for port in &delay.ports {
                check_pattern(port, &inputs, "input port", delay.span, diags);
            }
        }
        let mut outputs: Vec<String> = Vec::new();
        for port in module.ports.iter().filter(|p| p.dir != PortDir::In) {
            outputs.push(port.name.as_str().to_owned());
            let width = module.nets.get(port.net).and_then(|n| n.ty.width());
            for bit in 0..width.unwrap_or(1) {
                outputs.push(format!("{}$io{bit}", port.name));
            }
        }
        for delay in &self.output_delays {
            if !self.clocks.iter().any(|c| c.name == delay.clock) {
                diags.push(
                    Diagnostic::error(format!("no clock named `{}`", delay.clock))
                        .with_code(BAD_CLOCK)
                        .with_span(delay.span),
                );
            }
            for port in &delay.ports {
                check_pattern(port, &outputs, "output port", delay.span, diags);
            }
        }
        for domain in &self.clock_domains {
            for net in &domain.nets {
                if module.net_by_name(net).is_none() {
                    diags.push(
                        Diagnostic::error(format!(
                            "no net named `{net}` in module `{}`",
                            module.name
                        ))
                        .with_code(BAD_CLOCK)
                        .with_span(domain.span),
                    );
                }
            }
        }
    }

    /// Renders the constraints as a nextpnr-ice40 `.pcf` file.
    ///
    /// PCF expresses pin assignment (`set_io`), the pull-up (`-pullup`)
    /// and a clock frequency (`set_frequency`). IO standards, drive
    /// strengths, slew rates, placement regions, relative placement,
    /// kept hierarchy and path exceptions have no PCF syntax; they are
    /// listed in a comment at the end instead of being dropped silently.
    pub fn write_pcf(&self, device: &Device) -> String {
        let mut out = String::new();
        let _ = writeln!(
            out,
            "# nextpnr PCF written by reticle for {} ({})",
            device.name, device.family
        );
        for pin in &self.pins {
            if pin.pin.is_empty() {
                continue;
            }
            let pullup = match pin.io.pullup {
                Some(true) => " -pullup yes",
                Some(false) => " -pullup no",
                None => "",
            };
            let _ = writeln!(out, "set_io{pullup} {} {}", pin.signal(), pin.pin);
        }
        for clock in &self.clocks {
            let _ = writeln!(
                out,
                "set_frequency {} {:.3}",
                clock.net,
                clock.frequency_mhz()
            );
        }
        self.write_dropped(&mut out, "#", &["io standards", "drive", "slew"]);
        out
    }

    /// Renders the constraints as a nextpnr-ecp5 `.lpf` file.
    ///
    /// LPF expresses pin assignment (`LOCATE COMP`), the IO standard,
    /// drive strength, slew rate and pull mode (`IOBUF PORT`) and a clock
    /// frequency (`FREQUENCY PORT`). Placement regions, relative
    /// placement, kept hierarchy and path exceptions are listed in a
    /// comment instead: Reticle does not emit `REGION`/`UGROUP` or
    /// `BLOCK PATH` statements it cannot verify.
    pub fn write_lpf(&self, device: &Device) -> String {
        let mut out = String::new();
        let _ = writeln!(
            out,
            "# nextpnr LPF written by reticle for {} ({})",
            device.name, device.family
        );
        for pin in &self.pins {
            if !pin.pin.is_empty() {
                let _ = writeln!(
                    out,
                    "LOCATE COMP \"{}\" SITE \"{}\";",
                    pin.signal(),
                    pin.pin
                );
            }
            let mut options = String::new();
            if let Some(standard) = &pin.io.io_standard {
                let _ = write!(options, " IO_TYPE={}", standard.to_ascii_uppercase());
            }
            if let Some(drive) = pin.io.drive {
                let _ = write!(options, " DRIVE={drive}");
            }
            if let Some(slew) = &pin.io.slew {
                let _ = write!(options, " SLEWRATE={}", slew.to_ascii_uppercase());
            }
            match (pin.io.pullup, pin.io.pulldown) {
                (Some(true), _) => options.push_str(" PULLMODE=UP"),
                (_, Some(true)) => options.push_str(" PULLMODE=DOWN"),
                (Some(false), _) | (_, Some(false)) => options.push_str(" PULLMODE=NONE"),
                (None, None) => {}
            }
            if !options.is_empty() {
                let _ = writeln!(out, "IOBUF PORT \"{}\"{options};", pin.signal());
            }
        }
        for clock in &self.clocks {
            let is_port = self.pins.iter().any(|p| p.port == clock.net);
            let object = if is_port { "PORT" } else { "NET" };
            let _ = writeln!(
                out,
                "FREQUENCY {object} \"{}\" {:.3} MHZ;",
                clock.net,
                clock.frequency_mhz()
            );
        }
        self.write_dropped(&mut out, "#", &[]);
        out
    }

    /// Renders the constraints as a Vivado `.xdc` file.
    ///
    /// XDC expresses everything Reticle models: pin assignment, IO
    /// standard, drive, slew and pull-up, pblocks for regions, `RLOC`
    /// properties, `KEEP_HIERARCHY`, clocks and path exceptions. The
    /// pblock rectangles are written as `SLICE_X..Y..` ranges, which is
    /// the usual Xilinx site naming; a device whose sites are named
    /// otherwise needs the ranges rewritten by hand.
    pub fn write_xdc(&self, device: &Device) -> String {
        let mut out = String::new();
        let _ = writeln!(
            out,
            "# Vivado XDC written by reticle for {} ({})",
            device.name, device.family
        );
        for pin in &self.pins {
            let ports = format!("[get_ports {{{}}}]", pin.signal());
            if !pin.pin.is_empty() {
                let _ = writeln!(out, "set_property PACKAGE_PIN {} {ports}", pin.pin);
            }
            if let Some(standard) = &pin.io.io_standard {
                let _ = writeln!(
                    out,
                    "set_property IOSTANDARD {} {ports}",
                    standard.to_ascii_uppercase()
                );
            }
            if let Some(drive) = pin.io.drive {
                let _ = writeln!(out, "set_property DRIVE {drive} {ports}");
            }
            if let Some(slew) = &pin.io.slew {
                let _ = writeln!(
                    out,
                    "set_property SLEW {} {ports}",
                    slew.to_ascii_uppercase()
                );
            }
            if let Some(pullup) = pin.io.pullup {
                let value = if pullup { "TRUE" } else { "FALSE" };
                let _ = writeln!(out, "set_property PULLUP {value} {ports}");
            }
            if let Some(pulldown) = pin.io.pulldown {
                let value = if pulldown { "TRUE" } else { "FALSE" };
                let _ = writeln!(out, "set_property PULLDOWN {value} {ports}");
            }
            if let Some(keeper) = pin.io.keeper {
                let value = if keeper { "TRUE" } else { "FALSE" };
                let _ = writeln!(out, "set_property KEEPER {value} {ports}");
            }
            if let Some(term) = &pin.io.in_term {
                let _ = writeln!(out, "set_property IN_TERM {term} {ports}");
            }
            if let Some(term) = pin.io.diff_term {
                let value = if term { "TRUE" } else { "FALSE" };
                let _ = writeln!(out, "set_property DIFF_TERM {value} {ports}");
            }
            if let Some(low) = pin.io.ibuf_low_pwr {
                let value = if low { "TRUE" } else { "FALSE" };
                let _ = writeln!(out, "set_property IBUF_LOW_PWR {value} {ports}");
            }
        }
        for (bank, millivolts, _) in &self.internal_vref {
            let _ = writeln!(
                out,
                "set_property INTERNAL_VREF {:.3} [get_iobanks {bank}]",
                f64::from(*millivolts) / 1000.0
            );
        }
        for region in &self.regions {
            let _ = writeln!(out, "create_pblock {}", region.name);
            let _ = writeln!(
                out,
                "resize_pblock [get_pblocks {}] -add {{SLICE_X{}Y{}:SLICE_X{}Y{}}}",
                region.name, region.x0, region.y0, region.x1, region.y1
            );
        }
        for region in &self.site_regions {
            let _ = writeln!(out, "create_pblock {}", region.name);
            let _ = writeln!(
                out,
                "resize_pblock [get_pblocks {}] -add {{SLICE_X{}Y{}:SLICE_X{}Y{}}}",
                region.name, region.x0, region.y0, region.x1, region.y1
            );
        }
        for assignment in &self.region_assignments {
            let _ = writeln!(
                out,
                "add_cells_to_pblock [get_pblocks {}] [get_cells {{{}}}]",
                assignment.region, assignment.pattern
            );
        }
        for rloc in &self.rlocs {
            let _ = writeln!(
                out,
                "set_property RLOC X{}Y{} [get_cells {{{}}}]",
                rloc.dx, rloc.dy, rloc.pattern
            );
            if let Some(group) = &rloc.group {
                let _ = writeln!(
                    out,
                    "set_property U_SET {group} [get_cells {{{}}}]",
                    rloc.pattern
                );
            }
        }
        for (pattern, _, _) in &self.keep_hierarchy {
            let _ = writeln!(
                out,
                "set_property KEEP_HIERARCHY TRUE [get_cells {{{pattern}}}]"
            );
        }
        // The `write_bitstream` options, so that Vivado's bitstream of the
        // export is configured as Reticle's is.
        for (name, value, _) in &self.bitstream_options {
            let _ = writeln!(out, "set_property {name} {{{value}}} [current_design]");
        }
        out.push_str(&self.timing_sdc());
        out
    }

    /// Renders the timing constraints as an `.sdc` file for Quartus and
    /// other SDC consumers.
    ///
    /// SDC is a timing language: clocks, false paths and multicycle paths
    /// are expressed, and pin assignment, IO standards and placement are
    /// not, because they belong in a vendor-specific file (a Quartus
    /// `.qsf`, a Vivado `.xdc`). They are listed in a comment.
    pub fn write_sdc(&self, device: &Device) -> String {
        let mut out = String::new();
        let _ = writeln!(
            out,
            "# SDC timing constraints written by reticle for {} ({})",
            device.name, device.family
        );
        out.push_str(&self.timing_sdc());
        self.write_dropped(
            &mut out,
            "#",
            &["pin assignments", "io standards", "placement"],
        );
        out
    }

    /// The SDC subset shared by [`Constraints::write_xdc`] and
    /// [`Constraints::write_sdc`].
    fn timing_sdc(&self) -> String {
        let mut out = String::new();
        for clock in &self.clocks {
            let waveform = clock
                .high_ns
                .map(|high| format!(" -waveform {{0.000 {high:.3}}}"))
                .unwrap_or_default();
            let _ = writeln!(
                out,
                "create_clock -name {} -period {:.3}{waveform} [get_ports {{{}}}]",
                clock.name, clock.period_ns, clock.net
            );
        }
        for path in &self.false_paths {
            let _ = writeln!(out, "set_false_path{}", self.path_options(path));
        }
        for path in &self.multicycle_paths {
            let when = if path.hold { " -hold" } else { " -setup" };
            let _ = writeln!(
                out,
                "set_multicycle_path {}{when}{}",
                path.cycles,
                self.path_options(&path.path)
            );
        }
        for delay in &self.max_delays {
            let _ = writeln!(
                out,
                "set_max_delay {:.3}{}",
                delay.delay_ns,
                self.path_options(&delay.path)
            );
        }
        for exception in &self.clock_exceptions {
            // A manager's output by its pin, as Vivado finds the clock it
            // derives there; several clocks as a list, `concat` being one of
            // the commands Vivado refuses in a constraints file.
            let clocks = |list: &[ClockName]| -> String {
                let each: Vec<String> = list
                    .iter()
                    .map(|clock| match clock {
                        ClockName::Named(glob) => format!("[get_clocks {{{glob}}}]"),
                        ClockName::ManagerOutput { cell, pin } => format!(
                            "[get_clocks -of_objects [get_pins {{{}/{pin}}}]]",
                            cell.replace('.', "/")
                        ),
                    })
                    .collect();
                match each.as_slice() {
                    [one] => one.clone(),
                    _ => format!("[list {}]", each.join(" ")),
                }
            };
            let ends = format!(
                "-from {} -to {}",
                clocks(&exception.from),
                clocks(&exception.to)
            );
            let _ = match exception.kind {
                ClockExceptionKind::FalsePath => writeln!(out, "set_false_path {ends}"),
                ClockExceptionKind::Multicycle { cycles, start } => writeln!(
                    out,
                    "set_multicycle_path {cycles} -setup{} {ends}",
                    if start { " -start" } else { "" }
                ),
                ClockExceptionKind::MaxDelay(ns) => {
                    writeln!(out, "set_max_delay {ns:.3} {ends}")
                }
            };
        }
        for delay in &self.input_delays {
            let _ = writeln!(
                out,
                "set_input_delay -clock {} -max {:.3} [get_ports {{{}}}]",
                delay.clock,
                delay.delay_ns,
                delay.ports.join(" ")
            );
        }
        for delay in &self.output_delays {
            let _ = writeln!(
                out,
                "set_output_delay -clock {}{} -max {:.3} [get_ports {{{}}}]",
                delay.clock,
                if delay.falling { " -clock_fall" } else { "" },
                delay.delay_ns,
                delay.ports.join(" ")
            );
        }
        out
    }

    /// The `-from` and `-to` of a path exception.
    ///
    /// A pattern that names a constrained port is written as `get_ports`,
    /// anything else as `get_cells`, which is the best guess available
    /// without the design in hand.
    fn path_options(&self, path: &PathSpec) -> String {
        let mut out = String::new();
        for (option, pattern) in [("from", &path.from), ("to", &path.to)] {
            let Some(pattern) = pattern else {
                continue;
            };
            let kind = if self.pins.iter().any(|p| p.port == *pattern) {
                "get_ports"
            } else {
                "get_cells"
            };
            let _ = write!(out, " -{option} [{kind} {{{pattern}}}]");
        }
        out
    }

    /// Appends a comment listing the constraints this format cannot say.
    fn write_dropped(&self, out: &mut String, comment: &str, extra: &[&str]) {
        let mut dropped: Vec<String> = Vec::new();
        let regions = self.regions.len() + self.site_regions.len();
        if regions > 0 {
            dropped.push(format!("{regions} placement region(s)"));
        }
        if !self.rlocs.is_empty() {
            dropped.push(format!("{} relative placement(s)", self.rlocs.len()));
        }
        if !self.keep_hierarchy.is_empty() {
            dropped.push(format!(
                "{} keep_hierarchy constraint(s)",
                self.keep_hierarchy.len()
            ));
        }
        let paths = self.false_paths.len() + self.multicycle_paths.len() + self.max_delays.len();
        if paths > 0 {
            dropped.push(format!("{paths} path exception(s)"));
        }
        if !self.clock_exceptions.is_empty() {
            dropped.push(format!(
                "{} exception(s) between clocks",
                self.clock_exceptions.len()
            ));
        }
        for item in extra {
            if !self.pins.is_empty() {
                dropped.push((*item).to_owned());
            }
        }
        if dropped.is_empty() {
            return;
        }
        let _ = writeln!(
            out,
            "{comment} not expressible in this format: {}",
            dropped.join(", ")
        );
    }
}

/// The names a placement constraint may match: instances, cells, and the
/// nets a process assigns.
///
/// The last are there because a register written in an `always` block is
/// not a cell yet when constraints are checked; it becomes one, the
/// flip-flop named after it (`capture_count$ff`), only when the design is
/// mapped, and that name is what the placer matches. Without them the
/// Husky Plus's `assign reg_la.capture* region la_capture` went on being
/// reported as matching nothing, while every one of the analyser's
/// registers was placed inside the region. A net a combinational process
/// assigns is counted too, so a pattern naming only one is not warned
/// about although nothing may take its name.
///
/// A register's own names are here as well, as mapping will spell them
/// (`r$ff`, `r$ff$ff3`), which is what an XDC cell turns into: see
/// [`super::xdc`].
fn placeable_names(module: &Module) -> Vec<String> {
    let mut written = Vec::new();
    module.for_each_stmt(|stmt| {
        if let StmtKind::Assign { target, .. } = &stmt.kind {
            written.extend(target.nets());
        }
    });
    written.sort_unstable();
    written.dedup();
    let mut registers = Vec::new();
    for net in written.iter().filter_map(|net| module.nets.get(*net)) {
        registers.push(format!("{}$ff", net.name));
        for bit in 0..net.ty.width().unwrap_or(1) {
            registers.push(format!("{}$ff$ff{bit}", net.name));
        }
    }
    module
        .instances
        .iter()
        .map(|(_, i)| i.name.as_str().to_owned())
        .chain(module.cells.iter().map(|(_, c)| c.name.as_str().to_owned()))
        .chain(
            written
                .into_iter()
                .filter_map(|net| module.nets.get(net))
                .map(|net| net.name.as_str().to_owned()),
        )
        .chain(registers)
        .collect()
}

/// The names a timing exception may match: instances, cells, nets and
/// ports, and those of every module instantiated below, under the dotted
/// path a flattened design gives them (`U_trace_top.U_reg_trace.O_swo_enable`).
/// Exceptions are applied after flattening, so a register deep in the
/// hierarchy is what one names; checked against the top module's own names
/// alone, every such name was reported as matching nothing.
fn timing_point_names(design: &Design, module: &Module) -> Vec<String> {
    let mut names = Vec::new();
    hierarchical_names(design, module, "", &mut names, 0, true);
    names
}

/// The names a region assignment, an `rloc` or a `keep_hierarchy` may
/// match: instances and cells, and those of every module instantiated
/// below, under their flattened paths. The placer matches the flattened
/// design's names; checked against the top module's own alone, the Husky
/// Plus's `assign reg_la.capture* region la_capture` was reported as
/// matching nothing while the placer applied it.
fn placement_names(design: &Design, module: &Module) -> Vec<String> {
    let mut names = Vec::new();
    hierarchical_names(design, module, "", &mut names, 0, false);
    names
}

/// The names [`timing_point_names`] collects for `module`, each under
/// `prefix`: with `nets`, its nets and ports as well as what it places
/// ([`placement_names`] leaves them out).
fn hierarchical_names(
    design: &Design,
    module: &Module,
    prefix: &str,
    out: &mut Vec<String>,
    depth: usize,
    nets: bool,
) {
    let mut local = placeable_names(module);
    if nets {
        local.extend(module.nets.iter().map(|(_, n)| n.name.as_str().to_owned()));
        local.extend(module.ports.iter().map(|p| p.name.as_str().to_owned()));
        // And a pad's buffer, which is what names one bit of a bus.
        for port in &module.ports {
            let width = module.nets.get(port.net).and_then(|n| n.ty.width());
            for bit in 0..width.unwrap_or(1) {
                local.push(format!("{}$io{bit}", port.name));
            }
        }
    }
    out.extend(local.into_iter().map(|name| format!("{prefix}{name}")));
    // A recursive instantiation is an elaboration error; the depth limit
    // only keeps a malformed design from running this forever.
    if depth >= 64 {
        return;
    }
    for (_, instance) in module.instances.iter() {
        if let crate::ir::ModuleRef::Resolved(id) = instance.module
            && let Some(child) = design.modules.get(id)
        {
            let prefix = format!("{prefix}{}.", instance.name.as_str());
            hierarchical_names(design, child, &prefix, out, depth + 1, nets);
        }
    }
}

/// The nets that reach a flip-flop clock pin, by name.
/// For every net of `module`, whether something may drive it: an input
/// or inout port, a continuous assignment, a cell output, an assignment
/// in a process, or an instance connection.
///
/// It errs towards "driven", since [`super::primitives`] uses the answer
/// to decide whether a PLL may be wired onto a net: an instance
/// connection counts whatever its direction, since which connections are
/// outputs is the other module's business.
pub(crate) fn driven_nets(module: &Module) -> Vec<bool> {
    let mut driven = driven_without_instances(module);
    let mut touched = Vec::new();
    for (_, instance) in module.instances.iter() {
        for (_, expr) in &instance.connections {
            collect_net_ids(module, *expr, &mut touched);
        }
    }
    for net in touched {
        mark_net(net, &mut driven);
    }
    driven
}

/// For every net of `module`, whether something in it *writes* the net,
/// with each instance connection resolved by the direction of the port it
/// reaches.
///
/// This is [`driven_nets`] without its deliberate conservatism about
/// instances, and the difference matters in exactly one place: telling a
/// request for a generated clock — a net the design uses and nothing
/// writes, which is how `docs/fpga.md` says a design asks for a PLL —
/// apart from a clock a block produces. A black box keeps the
/// conservative answer, since nothing here knows which way its ports go.
pub(super) fn written_nets(design: &Design, module: &Module) -> Vec<bool> {
    let mut driven = driven_without_instances(module);
    let mut touched = Vec::new();
    for (_, instance) in module.instances.iter() {
        let target = instance.module.id().and_then(|id| design.modules.get(id));
        for (name, expr) in &instance.connections {
            let writes = match target {
                Some(target) => target
                    .port(name.as_str())
                    .is_none_or(|port| port.dir != PortDir::In),
                None => true,
            };
            if writes {
                collect_net_ids(module, *expr, &mut touched);
            }
        }
    }
    for net in touched {
        mark_net(net, &mut driven);
    }
    driven
}

/// For every net of `module`, whether something reads it: an output or
/// inout port, the value of a continuous assignment, a cell input or an
/// instance connection.
///
/// Together with [`written_nets`] this is what says a net is a *request*
/// for a generated clock — used, and written by nothing — rather than a
/// constraint on a net nobody touches, which is still worth a warning.
/// A net read only from inside a process is not counted, which is the
/// same limit `clock_driven_nets` already has.
fn read_nets(module: &Module) -> Vec<bool> {
    let mut read = vec![false; module.nets.len()];
    let mut nets = Vec::new();
    for port in &module.ports {
        if port.dir != PortDir::In {
            nets.push(port.net);
        }
    }
    for assign in &module.assigns {
        collect_net_ids(module, assign.value, &mut nets);
    }
    for (_, cell) in module.cells.iter() {
        for (_, expr) in &cell.inputs {
            collect_net_ids(module, *expr, &mut nets);
        }
    }
    for (_, instance) in module.instances.iter() {
        for (_, expr) in &instance.connections {
            collect_net_ids(module, *expr, &mut nets);
        }
    }
    for net in nets {
        mark_net(net, &mut read);
    }
    read
}

/// Marks one net, ignoring an id from another module.
fn mark_net(net: crate::ir::NetId, driven: &mut [bool]) {
    if let Some(slot) = driven.get_mut(net.index()) {
        *slot = true;
    }
}

/// The part of [`driven_nets`] that does not look at instances.
fn driven_without_instances(module: &Module) -> Vec<bool> {
    let mut driven = vec![false; module.nets.len()];
    for port in &module.ports {
        if port.dir != PortDir::Out {
            mark_net(port.net, &mut driven);
        }
    }
    for assign in &module.assigns {
        for net in assign.target.nets() {
            mark_net(net, &mut driven);
        }
    }
    for (_, cell) in module.cells.iter() {
        for (_, net) in &cell.outputs {
            mark_net(*net, &mut driven);
        }
    }
    let mut written = Vec::new();
    module.for_each_stmt(|stmt| {
        if let StmtKind::Assign { target, .. } = &stmt.kind {
            written.extend(target.nets());
        }
    });
    for net in written {
        mark_net(net, &mut driven);
    }
    driven
}

/// Every net `id` reads, into `out`.
fn collect_net_ids(module: &Module, id: ExprId, out: &mut Vec<crate::ir::NetId>) {
    let mut seen = vec![false; module.exprs.len()];
    let mut stack = vec![id];
    while let Some(id) = stack.pop() {
        let Some(node) = module.exprs.get(id) else {
            continue;
        };
        if std::mem::replace(&mut seen[id.index()], true) {
            continue;
        }
        if let Some(net) = node.as_net() {
            out.push(net);
            continue;
        }
        stack.extend(operands(&node.kind));
    }
}

/// Whether `name` names an input port, or a net an input port exposes.
///
/// A clock constraint names either a net or a port, and in reticle's `$pad`
/// IO model a port and its net carry different names (`port clk in
/// %clk$pad`): a reference clock written on the port's net cannot be found by
/// [`Module::port`], and one written on the port name cannot be found by
/// [`Module::net_by_name`]. Resolving through both is what lets a PLL's
/// reference clock be recognised as the input it is.
fn reaches_input_port(module: &Module, name: &str) -> bool {
    module
        .port(name)
        .or_else(|| module.net_by_name(name).and_then(|n| module.port_of_net(n)))
        .is_some_and(|p| p.dir == PortDir::In)
}

/// A device primitive can be a black box or a library module specialised
/// to `<primitive>$<params>` during elaboration.
fn primitive_name<'a>(design: &'a Design, target: &'a ModuleRef) -> Option<&'a str> {
    let name = match target {
        ModuleRef::Resolved(id) => design.modules.get(*id)?.name.as_str(),
        ModuleRef::Unresolved(name) => name.as_str(),
    };
    Some(name.split('$').next().unwrap_or(name))
}

fn clock_buffer<'a>(
    design: &Design,
    device: &'a Device,
    target: &ModuleRef,
) -> Option<&'a BelKind> {
    let bel = device.bel_named(primitive_name(design, target)?)?;
    matches!(
        bel.role,
        BelRole::GlobalBuffer
            | BelRole::HorizontalBuffer
            | BelRole::RegionalBuffer
            | BelRole::IoClockBuffer
            | BelRole::MultiRegionBuffer
    )
    .then_some(bel)
}

/// Clock buffers forward their clock inputs to the output. Their enable
/// and select pins are controls, and the buffer itself is no clock sink.
fn clock_buffer_edges(design: &Design, module: &Module, device: &Device) -> Vec<(NetId, NetId)> {
    let mut edges = Vec::new();
    for (_, instance) in module.instances.iter() {
        let Some(bel) = clock_buffer(design, device, &instance.module) else {
            continue;
        };
        let connection = |role| bel.port(role).and_then(|port| instance.connection(port));
        let Some(output) = connection("o") else {
            continue;
        };
        let mut outputs = Vec::new();
        collect_net_ids(module, output, &mut outputs);
        let mut inputs = Vec::new();
        for input in ["i", "i1"].into_iter().filter_map(connection) {
            collect_net_ids(module, input, &mut inputs);
        }
        for src in inputs {
            edges.extend(outputs.iter().map(|&dst| (src, dst)));
        }
    }
    edges
}

/// A clock reaches a sink here or below, or it can still emerge at
/// these output ports and reach a sink in the parent.
enum ClockReach<'a> {
    Sink,
    Outputs(Vec<&'a str>),
}

/// Trace the clock through assignments, device clock buffers and hierarchy.
///
/// The check runs on the elaborated design, before anything merges an alias
/// into the net it copies or flattens the hierarchy, so a clock constrained
/// on its pin and used as `assign sys_clk = clk; always @(posedge sys_clk)`
/// clocks nothing *by name*: `clk` is no flip-flop's clock, `sys_clk` is.
/// Comparing names alone told `examples/rv32_mcu` on the Basys 3 (built
/// with `SYS_DIV = 1`) that its 100 MHz clock clocked nothing, while the
/// timing analysis applied it to the whole processor. An assignment
/// carries the clock whatever else its value reads — a gated clock still
/// clocks what it reaches — and a submodule's port carries it into that
/// module, where the same question is asked of the port's net.
///
/// `depth` bounds the descent: elaboration refuses recursive instantiation,
/// and this only keeps a malformed design from recursing without end.
fn trace_clock<'a>(
    design: &Design,
    module: &'a Module,
    device: &Device,
    name: &str,
    sinks: &[String],
    depth: usize,
) -> ClockReach<'a> {
    let Some(start) = module.net_by_name(name) else {
        return ClockReach::Outputs(Vec::new());
    };
    let mut reached = vec![false; module.nets.len()];
    mark_net(start, &mut reached);
    let buffers = clock_buffer_edges(design, module, device);
    // An output may feed a sibling or loop back to the same instance.
    // Each reached input of each instance needs tracing just once.
    let mut visited = std::collections::BTreeSet::new();
    // Both kinds of edge can occur on either side of the other.
    loop {
        let mut grew = false;
        for &(src, dst) in &buffers {
            if reached.get(src.index()) == Some(&true)
                && let Some(dst) = reached.get_mut(dst.index())
                && !*dst
            {
                *dst = true;
                grew = true;
            }
        }
        for assign in &module.assigns {
            let mut read = Vec::new();
            collect_net_ids(module, assign.value, &mut read);
            if !read
                .iter()
                .any(|n| reached.get(n.index()).copied().unwrap_or(false))
            {
                continue;
            }
            for net in assign.target.nets() {
                if let Some(slot) = reached.get_mut(net.index())
                    && !*slot
                {
                    *slot = true;
                    grew = true;
                }
            }
        }
        if grew {
            continue;
        }
        let is_reached = |id: NetId| reached.get(id.index()) == Some(&true);
        if module
            .nets
            .iter()
            .any(|(id, net)| is_reached(id) && sinks.iter().any(|s| s == net.name.as_str()))
        {
            return ClockReach::Sink;
        }
        if depth >= 64 {
            break;
        }
        let mut returned = Vec::new();
        for (id, instance) in module.instances.iter() {
            let Some(child) = instance.module.id().and_then(|id| design.modules.get(id)) else {
                continue;
            };
            // For a library model, follow only the clock pins above.
            if clock_buffer(design, device, &instance.module).is_some() {
                continue;
            }
            let mut child_sinks = None;
            for (port, expr) in &instance.connections {
                let Some(port) = child.port(port.as_str()).filter(|p| p.dir != PortDir::Out) else {
                    continue;
                };
                let mut read = Vec::new();
                collect_net_ids(module, *expr, &mut read);
                if !read.into_iter().any(is_reached) || !visited.insert((id, port.net)) {
                    continue;
                }
                let Some(net) = child.nets.get(port.net) else {
                    continue;
                };
                let sinks =
                    child_sinks.get_or_insert_with(|| clock_driven_nets(design, child, device));
                let ClockReach::Outputs(outputs) =
                    trace_clock(design, child, device, net.name.as_str(), sinks, depth + 1)
                else {
                    return ClockReach::Sink;
                };
                for output in outputs {
                    if let Some(expr) = instance.connection(output) {
                        collect_net_ids(module, expr, &mut returned);
                    }
                }
            }
        }
        if returned.iter().all(|&net| is_reached(net)) {
            break;
        }
        for net in returned {
            mark_net(net, &mut reached);
        }
    }
    ClockReach::Outputs(
        module
            .ports
            .iter()
            .filter(|port| port.dir != PortDir::In && reached.get(port.net.index()) == Some(&true))
            .map(|port| port.name.as_str())
            .collect(),
    )
}

fn clock_driven_nets(design: &Design, module: &Module, device: &Device) -> Vec<String> {
    let mut nets = Vec::new();
    for (_, cell) in module.cells.iter() {
        let port = match &cell.kind {
            CellKind::Dff { .. } => "clk",
            CellKind::MemRdPort { clocked: true, .. }
            | CellKind::MemWrPort { clocked: true, .. } => "clk",
            _ => continue,
        };
        if let Some(expr) = cell.input(port) {
            collect_net_names(module, expr, &mut nets);
        }
    }
    // A module that has not been through synthesis still carries its
    // clocks on the processes, so look there too.
    for (_, process) in module.processes.iter() {
        if let ProcessKind::Sequential { clocks, .. } = &process.kind {
            for edge in clocks {
                if let Some(net) = module.nets.get(edge.net) {
                    nets.push(net.name.as_str().to_owned());
                }
            }
        }
    }
    // A clock manager's reference input is a clock sink too: the net
    // feeding a `CLKIN1`/`CLKIN2`/`CLKFBIN` of an `MMCME2_*` or a
    // `PLLE2_*` clocks that manager, which the flow then buffers onto the
    // global network like a flip-flop's clock (issue #16). Without this a
    // design whose only clocked thing is an MMCM — the pin drives no
    // flip-flop of its own — was told its reference clock clocked nothing.
    // The manager primitives and their clock-input ports come from the
    // device, so this stays family-agnostic. Checked before flattening,
    // so a manager is still an instance of its primitive (or of a library
    // wrapper the device also names, `MMCME2_BASE`).
    let manager_clock_ports = device.manager_clock_input_ports();
    for (_, instance) in module.instances.iter() {
        let Some(base) = primitive_name(design, &instance.module) else {
            continue;
        };
        for (port, expr) in &instance.connections {
            if manager_clock_ports
                .iter()
                .any(|(m, p)| m == base && p == port.as_str())
            {
                collect_net_names(module, *expr, &mut nets);
            }
        }
    }
    nets
}

/// Adds the name of every net `expr` reads to `out`.
fn collect_net_names(module: &Module, expr: ExprId, out: &mut Vec<String>) {
    let Some(node) = module.exprs.get(expr) else {
        return;
    };
    if let Some(net) = node.as_net()
        && let Some(net) = module.nets.get(net)
    {
        out.push(net.name.as_str().to_owned());
        return;
    }
    for operand in operands(&node.kind) {
        collect_net_names(module, operand, out);
    }
}

fn check_pattern(pattern: &str, names: &[String], what: &str, span: Span, diags: &mut Diagnostics) {
    if names.iter().any(|name| matches_glob(pattern, name)) {
        return;
    }
    diags.push(
        Diagnostic::warning(format!("no {what} matches `{pattern}`"))
            .with_code(NO_MATCH)
            .with_span(span),
    );
}

/// [`check_pattern`] for each end of `path`, an end checked once a line.
///
/// `checked` is what has been looked for already: each end's pattern with
/// whether a name answered, and where it has been said that none did. One
/// line of an XDC naming sixty-four cells at each end is 4,096 paths, every
/// one with the same span and one of the same 128 ends, and looking each
/// end of each path up among a large design's names (every one, for an end
/// nothing answers to) was minutes of a build that printed nothing.
fn check_path(
    path: &PathSpec,
    names: &[String],
    checked: &mut PathChecks,
    diags: &mut Diagnostics,
) {
    for end in [&path.from, &path.to].into_iter().flatten() {
        let found = *checked
            .found
            .entry(end.clone())
            .or_insert_with(|| names.iter().any(|name| matches_glob(end, name)));
        if !found && checked.said.insert((end.clone(), path.span.start)) {
            diags.push(
                Diagnostic::warning(format!("no object matches `{end}`"))
                    .with_code(NO_MATCH)
                    .with_span(path.span),
            );
        }
    }
}

/// What [`check_path`] has looked for: see there.
#[derive(Default)]
struct PathChecks {
    found: BTreeMap<String, bool>,
    said: std::collections::BTreeSet<(String, u32)>,
}

/// Matches a glob with `*` (any run) and `?` (one character).
///
/// Anything else, `/` included, is matched literally, so `u_cpu/*` means
/// "everything under `u_cpu`" once hierarchical names exist.
pub fn matches_glob(pattern: &str, text: &str) -> bool {
    // Names are ASCII but for the odd escaped identifier, and a byte of
    // ASCII is a character: matched in place, where collecting both into
    // characters first was two allocations a comparison, of which a large
    // design's constraints make hundreds of millions.
    if pattern.is_ascii() && text.is_ascii() {
        return glob(pattern.as_bytes(), text.as_bytes(), b'?', b'*');
    }
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    glob(&p, &t, '?', '*')
}

/// [`matches_glob`] over bytes or characters, `one` being `?` and `any` `*`.
fn glob<T: Copy + PartialEq>(p: &[T], t: &[T], one: T, any: T) -> bool {
    // Iterative backtracking: linear in the common case, and no
    // recursion depth to worry about on long names.
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star, mut mark) = (None, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == one || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == any {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == any {
        pi += 1;
    }
    pi == p.len()
}

/// Splits `d[3]` into the port name and the bit index.
fn split_port_bit(text: &str) -> (String, Option<u32>) {
    if let Some(open) = text.rfind('[')
        && text.ends_with(']')
        && let Ok(bit) = text[open + 1..text.len() - 1].parse::<u32>()
    {
        return (text[..open].to_owned(), Some(bit));
    }
    (text.to_owned(), None)
}

/// The first attribute present under any of `keys`, case-insensitively.
fn attr_lookup<'a>(attrs: &'a Attrs, keys: &[&str]) -> Option<&'a AttrValue> {
    attrs.iter().find_map(|(name, value)| {
        keys.iter()
            .any(|key| name.as_str().eq_ignore_ascii_case(key))
            .then_some(value)
    })
}

fn attr_str(attrs: &Attrs, keys: &[&str]) -> Option<String> {
    attr_lookup(attrs, keys).map(|v| match v {
        AttrValue::String(s) => s.clone(),
        other => other.to_string(),
    })
}

fn attr_u32(attrs: &Attrs, keys: &[&str]) -> Option<u32> {
    let value = attr_lookup(attrs, keys)?;
    match value {
        AttrValue::String(s) => s.parse().ok(),
        other => other.as_int().and_then(|v| u32::try_from(v).ok()),
    }
}

fn attr_f64(attrs: &Attrs, keys: &[&str]) -> Option<f64> {
    let value = attr_lookup(attrs, keys)?;
    match value {
        AttrValue::String(s) => s.parse().ok(),
        #[allow(clippy::cast_precision_loss)]
        other => other.as_int().map(|v| v as f64),
    }
}

fn attr_bool(attrs: &Attrs, keys: &[&str]) -> Option<bool> {
    let value = attr_lookup(attrs, keys)?;
    match value {
        AttrValue::String(s) => match s.to_ascii_lowercase().as_str() {
            "yes" | "true" | "on" | "up" | "1" => Some(true),
            "no" | "false" | "off" | "none" | "0" => Some(false),
            _ => None,
        },
        other => Some(other.is_truthy()),
    }
}

/// A number of volts as millivolts, to the millivolt: `0.675`.
pub(super) fn millivolts(text: &str) -> Option<u32> {
    // By digits, so that `0.675` is 675 and nothing is rounded.
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    if fraction.len() > 3 || !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let whole: u32 = whole.parse().ok()?;
    let fraction: u32 = format!("{fraction:0<3}").parse().ok()?;
    let value = whole.checked_mul(1000)?.checked_add(fraction)?;
    (value > 0).then_some(value)
}

/// The IO options written as attributes on a port's net.
fn io_attrs_of(attrs: &Attrs) -> IoAttrs {
    IoAttrs {
        io_standard: attr_str(attrs, &["io_standard", "iostandard"]),
        drive: attr_u32(attrs, &["drive"]),
        slew: attr_str(attrs, &["slew", "slewrate"]).map(|s| s.to_ascii_lowercase()),
        pullup: attr_bool(attrs, &["pullup", "pullmode"]),
        pulldown: attr_bool(attrs, &["pulldown"]),
        ddr: attr_str(attrs, &["ddr", "ddr_clock"]),
        delay: attr_u32(attrs, &["io_delay", "delay_value"]),
        keeper: attr_bool(attrs, &["keeper"]),
        in_term: attr_str(attrs, &["in_term"]).map(|s| s.to_ascii_uppercase()),
        diff_term: attr_bool(attrs, &["diff_term"]),
        ibuf_low_pwr: attr_bool(attrs, &["ibuf_low_pwr"]),
    }
}

/// Parses an `rloc` attribute: `X1Y2` or `1,2`.
fn parse_rloc(text: &str) -> Option<(i32, i32)> {
    if let Some((x, y)) = text.split_once(',') {
        return Some((x.trim().parse().ok()?, y.trim().parse().ok()?));
    }
    let rest = text.strip_prefix('X').or_else(|| text.strip_prefix('x'))?;
    let (x, y) = rest.split_once(['Y', 'y'])?;
    Some((x.parse().ok()?, y.parse().ok()?))
}

/// Parses one `.rcf` line.
struct LineParser<'a> {
    line: &'a Line,
    diags: &'a mut Diagnostics,
    failed: bool,
}

impl<'a> LineParser<'a> {
    fn error(&mut self, span: Span, message: impl Into<String>) {
        self.failed = true;
        self.diags.push(
            Diagnostic::error(message)
                .with_code(RCF_SYNTAX)
                .with_span(span),
        );
    }

    fn unknown(&mut self, span: Span, message: impl Into<String>) {
        self.failed = true;
        self.diags.push(
            Diagnostic::error(message)
                .with_code(RCF_UNKNOWN)
                .with_span(span),
        );
    }

    /// The options (`-key value`) and the positional words of the line.
    fn split(&mut self, known: &[&str], flags: &[&str]) -> (Vec<(String, Token)>, Vec<Token>) {
        let mut options = Vec::new();
        let mut positional = Vec::new();
        let mut index = 1;
        while let Some(token) = self.line.get(index) {
            index += 1;
            // `-2` is a negative number, not an option: an option's name
            // starts with a letter.
            let name = token
                .as_str()
                .strip_prefix('-')
                .filter(|rest| rest.starts_with(|c: char| c.is_ascii_alphabetic()));
            let Some(name) = name else {
                positional.push(token.clone());
                continue;
            };
            if flags.contains(&name) {
                options.push((name.to_owned(), token.clone()));
                continue;
            }
            if !known.contains(&name) {
                let span = token.span;
                self.unknown(span, format!("unknown option `-{name}`"));
                continue;
            }
            match self.line.get(index) {
                Some(value) => {
                    index += 1;
                    options.push((name.to_owned(), value.clone()));
                }
                None => {
                    let span = token.span;
                    self.error(span, format!("`-{name}` needs a value"));
                }
            }
        }
        (options, positional)
    }

    fn number(&mut self, token: &Token) -> Option<u32> {
        match token.as_str().parse::<u32>() {
            Ok(v) => Some(v),
            Err(_) => {
                let span = token.span;
                let text = token.as_str().to_owned();
                self.error(span, format!("expected a number, found `{text}`"));
                None
            }
        }
    }

    fn signed(&mut self, token: &Token) -> Option<i32> {
        match token.as_str().parse::<i32>() {
            Ok(v) => Some(v),
            Err(_) => {
                let span = token.span;
                let text = token.as_str().to_owned();
                self.error(span, format!("expected an offset, found `{text}`"));
                None
            }
        }
    }

    fn float(&mut self, token: &Token) -> Option<f64> {
        match token.as_str().parse::<f64>() {
            Ok(v) if v.is_finite() => Some(v),
            _ => {
                let span = token.span;
                let text = token.as_str().to_owned();
                self.error(span, format!("expected a number, found `{text}`"));
                None
            }
        }
    }

    fn expect_count(&mut self, words: &[Token], want: usize, what: &str) -> bool {
        if words.len() == want {
            return true;
        }
        let span = self.line.span;
        self.error(span, format!("expected {what}"));
        false
    }

    fn directive(&mut self, out: &mut Constraints) {
        match self.line.keyword() {
            "set_io" => self.set_io(out),
            "set_internal_vref" => self.set_internal_vref(out),
            "region" => self.region(out),
            "assign" => self.assign(out),
            "rloc" => self.rloc(out),
            "keep_hierarchy" => self.keep_hierarchy(out),
            "create_clock" => self.create_clock(out),
            "set_false_path" => {
                let (options, words) = self.split(&["from", "to", "from_clock", "to_clock"], &[]);
                if self.expect_count(&words, 0, "no arguments besides `-from` and `-to`") {
                    let span = self.line.span;
                    match self.between_clocks(&options) {
                        Some(Some((from, to))) => out.clock_exceptions.push(ClockException {
                            from,
                            to,
                            kind: ClockExceptionKind::FalsePath,
                            span,
                        }),
                        Some(None) => {}
                        None => out.false_paths.push(path_spec(&options, span)),
                    }
                }
            }
            "set_multicycle_path" => self.set_multicycle_path(out),
            "set_max_delay" => self.set_max_delay(out),
            "set_input_delay" => self.set_input_delay(out),
            "set_output_delay" => self.set_output_delay(out),
            "clock_domain" => self.clock_domain(out),
            other => {
                let span = self.line.tokens[0].span;
                self.unknown(span, format!("unknown constraint `{other}`"));
            }
        }
    }

    fn set_io(&mut self, out: &mut Constraints) {
        let (options, words) = self.split(
            &[
                "io_standard",
                "drive",
                "slew",
                "pullup",
                "pulldown",
                "keeper",
                "in_term",
                "diff_term",
                "ibuf_low_pwr",
                "ddr",
                "delay",
            ],
            &["nowarn"],
        );
        if !self.expect_count(&words, 2, "a port and a pin: `set_io <port> <pin>`") {
            return;
        }
        let mut io = IoAttrs::default();
        for (name, value) in &options {
            match name.as_str() {
                "io_standard" => io.io_standard = Some(value.as_str().to_owned()),
                "drive" => io.drive = self.number(value),
                "slew" => io.slew = Some(value.as_str().to_ascii_lowercase()),
                "ddr" => io.ddr = Some(value.as_str().to_owned()),
                "delay" => io.delay = self.number(value),
                "in_term" => io.in_term = Some(value.as_str().to_ascii_uppercase()),
                "pullup" | "pulldown" | "keeper" | "diff_term" | "ibuf_low_pwr" => {
                    let wanted = match value.as_str() {
                        "yes" | "true" | "1" => Some(true),
                        "no" | "false" | "0" => Some(false),
                        other => {
                            let span = value.span;
                            self.error(span, format!("expected `yes` or `no`, found `{other}`"));
                            None
                        }
                    };
                    match name.as_str() {
                        "pullup" => io.pullup = wanted,
                        "pulldown" => io.pulldown = wanted,
                        "keeper" => io.keeper = wanted,
                        "diff_term" => io.diff_term = wanted,
                        _ => io.ibuf_low_pwr = wanted,
                    }
                }
                _ => {}
            }
        }
        let (port, bit) = split_port_bit(words[0].as_str());
        out.pins.push(PinAssignment {
            port,
            bit,
            pin: words[1].as_str().to_owned(),
            io,
            span: self.line.span,
            origin: Origin::File,
        });
    }

    /// `set_internal_vref <bank> <volts>`: a bank's `INTERNAL_VREF`.
    fn set_internal_vref(&mut self, out: &mut Constraints) {
        let (_, words) = self.split(&[], &[]);
        if !self.expect_count(
            &words,
            2,
            "a bank and a voltage: `set_internal_vref 35 0.75`",
        ) {
            return;
        }
        let Some(millivolts) = millivolts(words[1].as_str()) else {
            let span = words[1].span;
            let text = words[1].as_str().to_owned();
            self.error(span, format!("expected a voltage, found `{text}`"));
            return;
        };
        out.internal_vref
            .push((words[0].as_str().to_owned(), millivolts, self.line.span));
    }

    fn region(&mut self, out: &mut Constraints) {
        let (_, words) = self.split(&[], &[]);
        if !self.expect_count(&words, 5, "`region <name> <x0> <y0> <x1> <y1>`") {
            return;
        }
        let name = words[0].as_str().to_owned();
        let (Some(x0), Some(y0), Some(x1), Some(y1)) = (
            self.number(&words[1]),
            self.number(&words[2]),
            self.number(&words[3]),
            self.number(&words[4]),
        ) else {
            return;
        };
        out.regions.push(Region {
            name,
            x0,
            y0,
            x1,
            y1,
            span: self.line.span,
        });
    }

    fn assign(&mut self, out: &mut Constraints) {
        let (_, words) = self.split(&[], &[]);
        if !self.expect_count(&words, 3, "`assign <pattern> region <name>`") {
            return;
        }
        if !words[1].is("region") {
            let span = words[1].span;
            self.error(span, "expected `region`");
            return;
        }
        out.region_assignments.push(RegionAssignment {
            pattern: words[0].as_str().to_owned(),
            region: words[2].as_str().to_owned(),
            span: self.line.span,
            origin: Origin::File,
        });
    }

    fn rloc(&mut self, out: &mut Constraints) {
        let (_, words) = self.split(&[], &[]);
        if words.len() != 3 && words.len() != 5 {
            let span = self.line.span;
            self.error(span, "expected `rloc <pattern> <dx> <dy> [group <name>]`");
            return;
        }
        let (Some(dx), Some(dy)) = (self.signed(&words[1]), self.signed(&words[2])) else {
            return;
        };
        let mut group = None;
        if words.len() == 5 {
            if !words[3].is("group") {
                let span = words[3].span;
                self.error(span, "expected `group`");
                return;
            }
            group = Some(words[4].as_str().to_owned());
        }
        out.rlocs.push(Rloc {
            pattern: words[0].as_str().to_owned(),
            dx,
            dy,
            group,
            span: self.line.span,
            origin: Origin::File,
        });
    }

    fn keep_hierarchy(&mut self, out: &mut Constraints) {
        let (_, words) = self.split(&[], &[]);
        if !self.expect_count(&words, 1, "`keep_hierarchy <pattern>`") {
            return;
        }
        out.keep_hierarchy
            .push((words[0].as_str().to_owned(), self.line.span, Origin::File));
    }

    fn create_clock(&mut self, out: &mut Constraints) {
        let (options, words) = self.split(&["name", "period", "waveform"], &[]);
        if !self.expect_count(&words, 1, "`create_clock -period <ns> <net>`") {
            return;
        }
        let net = words[0].as_str().to_owned();
        let mut name = None;
        let mut period = None;
        let mut high_ns = None;
        for (option, value) in &options {
            match option.as_str() {
                "name" => name = Some(value.as_str().to_owned()),
                "period" => period = self.float(value),
                // `<rise>,<fall>`: what is kept is how long the clock is
                // high (`ClockDef::high_ns`). Until 2026-12-12 the option was
                // taken and nothing read it.
                _ => {
                    let edges: Vec<Option<f64>> = value
                        .as_str()
                        .split(',')
                        .map(|e| e.trim().parse::<f64>().ok())
                        .collect();
                    match edges.as_slice() {
                        [Some(rise), Some(fall)] if fall > rise => high_ns = Some(fall - rise),
                        _ => {
                            let span = self.line.span;
                            self.error(
                                span,
                                "`create_clock -waveform` takes `<rise>,<fall>` in ns, the \
                                 second after the first",
                            );
                            return;
                        }
                    }
                }
            }
        }
        let Some(period_ns) = period else {
            if !self.failed {
                let span = self.line.span;
                self.error(span, "`create_clock` needs `-period <ns>`");
            }
            return;
        };
        if high_ns.is_some_and(|high| high >= period_ns) {
            let span = self.line.span;
            self.error(
                span,
                "`create_clock -waveform`: the clock is high for its whole period or longer",
            );
            return;
        }
        out.clocks.push(ClockDef {
            name: name.unwrap_or_else(|| net.clone()),
            net,
            period_ns,
            high_ns,
            span: self.line.span,
            origin: Origin::File,
        });
    }

    /// The two ends of an exception between clocks, `-from_clock <glob>
    /// -to_clock <glob>`: `None` when the line has neither option and names
    /// cells, `Some(None)` when it has them wrongly, which is said.
    #[allow(clippy::option_option, reason = "absent, wrong, or the two ends")]
    fn between_clocks(
        &mut self,
        options: &[(String, Token)],
    ) -> Option<Option<(Vec<ClockName>, Vec<ClockName>)>> {
        let find = |key: &str| {
            options
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value.as_str().to_owned())
        };
        let (from, to) = (find("from_clock"), find("to_clock"));
        if from.is_none() && to.is_none() {
            return None;
        }
        let span = self.line.span;
        if find("from").is_some() || find("to").is_some() {
            self.error(
                span,
                "an exception names clocks (`-from_clock`, `-to_clock`) or cells (`-from`, \
                 `-to`), not both",
            );
            return Some(None);
        }
        let (Some(from), Some(to)) = (from, to) else {
            self.error(
                span,
                "an exception between clocks needs both `-from_clock` and `-to_clock`",
            );
            return Some(None);
        };
        Some(Some((
            vec![ClockName::Named(from)],
            vec![ClockName::Named(to)],
        )))
    }

    fn set_multicycle_path(&mut self, out: &mut Constraints) {
        let (options, words) = self.split(
            &["from", "to", "from_clock", "to_clock"],
            &["setup", "hold", "start"],
        );
        if !self.expect_count(&words, 1, "`set_multicycle_path <cycles> [options]`") {
            return;
        }
        let Some(cycles) = self.number(&words[0]) else {
            return;
        };
        let hold = options.iter().any(|(name, _)| name == "hold");
        let start = options.iter().any(|(name, _)| name == "start");
        let span = self.line.span;
        match self.between_clocks(&options) {
            Some(Some((from, to))) => {
                if hold {
                    self.error(
                        span,
                        "`set_multicycle_path -hold` between clocks: no hold check is made \
                         between clocks, so there is nothing for it to move",
                    );
                } else if cycles == 0 {
                    self.error(span, "a multicycle path must span at least one cycle");
                } else {
                    out.clock_exceptions.push(ClockException {
                        from,
                        to,
                        kind: ClockExceptionKind::Multicycle { cycles, start },
                        span,
                    });
                }
                return;
            }
            Some(None) => return,
            None => {}
        }
        if start {
            self.error(
                span,
                "`-start` is for a path between clocks, `-from_clock` and `-to_clock`",
            );
            return;
        }
        out.multicycle_paths.push(MulticyclePath {
            cycles,
            hold,
            path: path_spec(&options, span),
        });
    }

    fn set_max_delay(&mut self, out: &mut Constraints) {
        let (options, words) = self.split(&["from", "to", "from_clock", "to_clock"], &[]);
        if !self.expect_count(&words, 1, "`set_max_delay <ns> -from <glob> | -to <glob>`") {
            return;
        }
        let Some(delay_ns) = self.float(&words[0]) else {
            return;
        };
        let span = self.line.span;
        match self.between_clocks(&options) {
            Some(Some((from, to))) => {
                if delay_ns.is_nan() || delay_ns <= 0.0 {
                    self.error(span, "a maximum delay must be a positive number of ns");
                } else {
                    out.clock_exceptions.push(ClockException {
                        from,
                        to,
                        kind: ClockExceptionKind::MaxDelay(delay_ns),
                        span,
                    });
                }
                return;
            }
            Some(None) => return,
            None => {}
        }
        out.max_delays.push(MaxDelay {
            delay_ns,
            path: path_spec(&options, span),
        });
    }

    fn set_input_delay(&mut self, out: &mut Constraints) {
        let usage = "`set_input_delay -clock <clock> [-max] <ns> <port>...`";
        let (options, words) = self.split(&["clock"], &["max"]);
        if words.len() < 2 {
            let span = self.line.span;
            self.error(span, format!("expected {usage}"));
            return;
        }
        let Some(clock) = options
            .iter()
            .find(|(name, _)| name == "clock")
            .map(|(_, value)| value.as_str().to_owned())
        else {
            let span = self.line.span;
            self.error(span, format!("`set_input_delay` needs `-clock`: {usage}"));
            return;
        };
        let Some(delay_ns) = self.float(&words[0]) else {
            return;
        };
        out.input_delays.push(InputDelay {
            clock,
            delay_ns,
            ports: words[1..].iter().map(|t| t.as_str().to_owned()).collect(),
            span: self.line.span,
        });
    }

    fn set_output_delay(&mut self, out: &mut Constraints) {
        let usage = "`set_output_delay -clock <clock> [-clock_fall] [-max] <ns> <port>...`";
        let (options, words) = self.split(&["clock"], &["max", "clock_fall"]);
        if words.len() < 2 {
            let span = self.line.span;
            self.error(span, format!("expected {usage}"));
            return;
        }
        let Some(clock) = options
            .iter()
            .find(|(name, _)| name == "clock")
            .map(|(_, value)| value.as_str().to_owned())
        else {
            let span = self.line.span;
            self.error(span, format!("`set_output_delay` needs `-clock`: {usage}"));
            return;
        };
        let Some(delay_ns) = self.float(&words[0]) else {
            return;
        };
        out.output_delays.push(OutputDelay {
            clock,
            delay_ns,
            falling: options.iter().any(|(name, _)| name == "clock_fall"),
            ports: words[1..].iter().map(|t| t.as_str().to_owned()).collect(),
            span: self.line.span,
        });
    }

    fn clock_domain(&mut self, out: &mut Constraints) {
        let (_, words) = self.split(&[], &[]);
        if words.len() < 2 {
            let span = self.line.span;
            self.error(span, "expected `clock_domain <name> <net>...`");
            return;
        }
        out.clock_domains.push(ClockDomain {
            name: words[0].as_str().to_owned(),
            nets: words[1..].iter().map(|t| t.as_str().to_owned()).collect(),
            span: self.line.span,
        });
    }
}

fn path_spec(options: &[(String, Token)], span: Span) -> PathSpec {
    let find = |key: &str| {
        options
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.as_str().to_owned())
    };
    PathSpec {
        from: find("from"),
        to: find("to"),
        span,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fpga::target;
    use crate::ir::builder::ModuleBuilder;
    use crate::ir::{CellKind, Design, ModuleRef, Name, Type};
    use crate::source::SourceMap;

    fn parse(text: &str) -> (Constraints, Diagnostics, SourceMap) {
        let mut map = SourceMap::new();
        let file = map.add("top.rcf", text).unwrap();
        let mut diags = Diagnostics::new();
        let constraints = Constraints::parse(text, file, &mut diags);
        (constraints, diags, map)
    }

    /// A design with a clock, a reset, an 8-bit output and one flip-flop.
    fn design() -> Design {
        let mut map = SourceMap::new();
        let file = map.add("top.v", "").unwrap();
        let span = Span::new(file, 0, 0);
        let mut b = ModuleBuilder::new("top", span);
        let clk = b.input("clk", Type::bit());
        let d = b.input("d", Type::bits(8));
        let q = b.output("q", Type::bits(8));
        let unclocked = b.add_net("spare", Type::bit());
        let (clk_e, d_e) = (b.net(clk), b.net(d));
        b.cell(
            "ff",
            CellKind::Dff {
                clk_pos: true,
                has_enable: false,
                reset: None,
            },
            vec![(Name::new("clk"), clk_e), (Name::new("d"), d_e)],
            vec![(Name::new("q"), q)],
        );
        let _ = unclocked;
        let mut design = Design::new();
        let top = design.add_module(b.finish());
        design.top = Some(top);
        design
    }

    fn check(text: &str, device_name: &str) -> String {
        let (constraints, mut diags, map) = parse(text);
        let device = target(device_name).unwrap();
        constraints.check(&design(), device, &mut diags);
        diags.render(&map)
    }

    /// **An input delay is parsed, checked and written.** It needs a
    /// clock, names a defined one, and matches input ports: `d` is one,
    /// `q` is an output and `nowhere` is nothing, and each of those says
    /// so. Would catch the delay lost on the way to `input_delays` or to
    /// the SDC, a missing `-clock` let through, or an output accepted as
    /// an input; would not catch what the timing model makes of it, which
    /// `xray::timing`'s own test is for.
    #[test]
    fn an_input_delay_is_parsed_checked_and_written() {
        let (c, diags, map) = parse(
            "create_clock -name sys -period 10 clk\nset_input_delay -clock sys -max 12.4 d\n",
        );
        assert_eq!(diags.render(&map), "");
        assert_eq!(c.input_delays.len(), 1);
        assert_eq!(c.input_delays[0].clock, "sys");
        assert!((c.input_delays[0].delay_ns - 12.4).abs() < 1e-9);
        assert_eq!(c.input_delays[0].ports, vec!["d".to_owned()]);
        let device = target("generic").unwrap();
        assert!(
            c.write_sdc(device)
                .contains("set_input_delay -clock sys -max 12.400 [get_ports {d}]")
        );
        assert_eq!(
            check(
                "create_clock -name sys -period 10 clk\nset_input_delay -clock sys 12 d\n",
                "generic"
            ),
            ""
        );

        let (_, diags, map) = parse("set_input_delay 12 d\n");
        assert!(diags.render(&map).contains("needs `-clock`"));
        let text = check(
            "create_clock -name sys -period 10 clk\nset_input_delay -clock other 12 d\n",
            "generic",
        );
        assert!(text.contains("no clock named `other`"), "{text}");
        let text = check(
            "create_clock -name sys -period 10 clk\nset_input_delay -clock sys 12 q nowhere\n",
            "generic",
        );
        assert!(text.contains("no input port matches `q`"), "{text}");
        assert!(text.contains("no input port matches `nowhere`"), "{text}");
    }

    /// **An output delay is parsed, checked, written and merged.** It needs
    /// a clock, names a defined one, and matches output ports: `q` is one,
    /// `d` is an input and `nowhere` is nothing, and each of those says so.
    /// `-clock_fall` is the falling edge's and a delay may be negative.
    /// Merged, a file's own delay stays after the one merged in behind it,
    /// which is the order that makes it the one that stands.
    ///
    /// Would catch the delay lost on the way to `output_delays`, to the
    /// SDC or through `merge` (as the input delays once were), a missing
    /// `-clock` let through, the edge dropped, an input accepted as an
    /// output, and a merged delay standing over the file's. Would not catch
    /// what the timing makes of it, which `xray::timing`'s own test is for.
    #[test]
    fn an_output_delay_is_parsed_checked_written_and_merged() {
        let (c, diags, map) = parse(
            "create_clock -name sys -period 10 clk\n\
             set_output_delay -clock sys -max 5.0 q\n\
             set_output_delay -clock sys -clock_fall -1.5 q[3]\n",
        );
        assert_eq!(diags.render(&map), "");
        assert_eq!(c.output_delays.len(), 2);
        assert_eq!(c.output_delays[0].clock, "sys");
        assert!((c.output_delays[0].delay_ns - 5.0).abs() < 1e-9);
        assert!(!c.output_delays[0].falling);
        assert_eq!(c.output_delays[0].ports, vec!["q".to_owned()]);
        assert!((c.output_delays[1].delay_ns + 1.5).abs() < 1e-9);
        assert!(c.output_delays[1].falling);
        let device = target("generic").unwrap();
        let sdc = c.write_sdc(device);
        assert!(
            sdc.contains("set_output_delay -clock sys -max 5.000 [get_ports {q}]"),
            "{sdc}"
        );
        assert!(
            sdc.contains("set_output_delay -clock sys -clock_fall -max -1.500 [get_ports {q[3]}]"),
            "{sdc}"
        );
        assert_eq!(
            check(
                "create_clock -name sys -period 10 clk\nset_output_delay -clock sys 5 q\n",
                "generic"
            ),
            ""
        );

        let (_, diags, map) = parse("set_output_delay 5 q\n");
        assert!(diags.render(&map).contains("needs `-clock`"));
        let text = check(
            "create_clock -name sys -period 10 clk\nset_output_delay -clock other 5 q\n",
            "generic",
        );
        assert!(text.contains("no clock named `other`"), "{text}");
        let text = check(
            "create_clock -name sys -period 10 clk\nset_output_delay -clock sys 5 d nowhere\n",
            "generic",
        );
        assert!(text.contains("no output port matches `d`"), "{text}");
        assert!(text.contains("no output port matches `nowhere`"), "{text}");

        let (mut file, _, _) =
            parse("create_clock -name sys -period 10 clk\nset_output_delay -clock sys 5 q\n");
        let (behind, _, _) = parse(
            "set_output_delay -clock sys 9 q*\nset_output_delay -clock sys 5 q\n\
             set_input_delay -clock sys 1 d\n",
        );
        let mut diags = Diagnostics::new();
        file.merge(behind, &mut diags);
        let order: Vec<(f64, &str)> = file
            .output_delays
            .iter()
            .map(|d| (d.delay_ns, d.ports[0].as_str()))
            .collect();
        assert_eq!(order, vec![(9.0, "q*"), (5.0, "q")]);
        assert_eq!(file.input_delays.len(), 1);
    }

    /// **A timing exception may name what lies below the top module.**
    /// `top` instantiates `child` as `u_sub`, which holds a net `count`:
    /// `u_sub.count*` names it as a flattened design does and draws no
    /// warning; `u_sub.nothing` and the bare `count` (not the top's) do.
    /// Would catch the hierarchy left out of the names, which reported
    /// every register a design's exceptions named below the top (24 of
    /// NewAE's false paths on the ChipWhisperer-Husky); would not catch a
    /// name the check accepts and the flattened design spells otherwise,
    /// which is the flattener's.
    #[test]
    fn a_timing_exception_may_name_what_lies_below_the_top() {
        let mut map = SourceMap::new();
        let file = map.add("top.v", "").unwrap();
        let span = Span::new(file, 0, 0);
        let mut child = ModuleBuilder::new("child", span);
        let _ = child.add_net("count", Type::bits(4));
        let mut design = Design::new();
        let child = design.add_module(child.finish());
        let mut top = ModuleBuilder::new("top", span);
        top.instance("u_sub", ModuleRef::Resolved(child), Vec::new());
        let top = design.add_module(top.finish());
        design.top = Some(top);
        let device = target("generic").unwrap();
        for (text, warns) in [
            ("set_false_path -from u_sub.count*\n", false),
            ("set_multicycle_path 2 -to u_sub.count\n", false),
            ("set_false_path -from u_sub.nothing\n", true),
            ("set_false_path -to count\n", true),
        ] {
            let (constraints, mut diags, map) = parse(text);
            constraints.check(&design, device, &mut diags);
            let rendered = diags.render(&map);
            assert_eq!(
                rendered.contains("no object matches"),
                warns,
                "{text}: {rendered}"
            );
        }
    }

    /// **A clock may be a net below the top module.** `u_sub.count`, a net
    /// of `child` instantiated as `u_sub`, is a clock the check accepts, as
    /// the flattened design names it; `u_sub.nothing` and a bare `count`
    /// are no net it knows. Would catch a clock inside an instance refused,
    /// which kept the Husky Plus's logic analyser timed at its clock
    /// manager's power-up rate (`reg_la.observer_clk_prebuf`); would not
    /// catch the flattened design spelling the name otherwise, which is the
    /// flattener's, nor say whether the net clocks anything, which the
    /// check asks of the top module's own nets only.
    #[test]
    fn a_clock_may_be_a_net_below_the_top() {
        let mut map = SourceMap::new();
        let file = map.add("top.v", "").unwrap();
        let span = Span::new(file, 0, 0);
        let mut child = ModuleBuilder::new("child", span);
        let _ = child.add_net("count", Type::bits(4));
        let mut design = Design::new();
        let child = design.add_module(child.finish());
        let mut top = ModuleBuilder::new("top", span);
        top.instance("u_sub", ModuleRef::Resolved(child), Vec::new());
        let top = design.add_module(top.finish());
        design.top = Some(top);
        let device = target("generic").unwrap();
        for (text, refused) in [
            ("create_clock -period 2.5 u_sub.count\n", false),
            ("create_clock -period 2.5 u_sub.nothing\n", true),
            ("create_clock -period 2.5 count\n", true),
        ] {
            let (constraints, mut diags, map) = parse(text);
            constraints.check(&design, device, &mut diags);
            let rendered = diags.render(&map);
            assert_eq!(
                rendered.contains("no net named"),
                refused,
                "{text}: {rendered}"
            );
        }
    }

    /// **A region may be assigned what lies below the top module.**
    /// `u_sub.capture0_reg`, an instance inside `child` instantiated as
    /// `u_sub`, is matched by `u_sub.capture*` as the flattened design
    /// names it; `u_sub.nothing*` and a bare `capture*` match nothing and
    /// are warned about. The placer matches flattened names, and checked
    /// against the top module's own the Husky Plus's
    /// `assign reg_la.capture* region la_capture` was reported as matching
    /// nothing while it was applied. Would catch the check back on the top
    /// module's names; would not catch the placer and the check spelling a
    /// flattened name differently, which the flattener decides.
    /// **A register below the top may be assigned a region.** `child`'s
    /// `capture_count` is written by a process and so is a register, which
    /// mapping turns into a flip-flop named after it; `idle` is a net
    /// nothing assigns. `u_sub.capture*` draws no warning, `u_sub.idle*`
    /// still does.
    ///
    /// Would catch the nets a process writes left out of the names, which
    /// warned on every Husky Plus build about a region the placer was
    /// applying. Would not catch the placer itself failing to match the
    /// mapped flip-flop: what it places, the board builds show.
    #[test]
    fn a_region_may_be_assigned_a_register_below_the_top() {
        let mut map = SourceMap::new();
        let file = map.add("top.v", "").unwrap();
        let span = Span::new(file, 0, 0);
        let mut design = Design::new();
        let mut child = ModuleBuilder::new("child", span);
        let d = child.input("d", Type::bits(4));
        let count = child.add_net("capture_count", Type::bits(4));
        let _ = child.add_net("idle", Type::bit());
        let value = child.net(d);
        let mut process = child.process(None, crate::ir::ProcessKind::Comb);
        process.blocking(count, value);
        child.end_process(process);
        let child = design.add_module(child.finish());
        let mut top = ModuleBuilder::new("top", span);
        top.instance("u_sub", ModuleRef::Resolved(child), Vec::new());
        let top = design.add_module(top.finish());
        design.top = Some(top);
        let device = target("ice40-hx1k-tq144").unwrap();
        for (pattern, warned) in [("u_sub.capture*", false), ("u_sub.idle*", true)] {
            let text = format!("region r 0 0 1 1\nassign {pattern} region r\n");
            let (constraints, mut diags, map) = parse(&text);
            constraints.check(&design, device, &mut diags);
            let rendered = diags.render(&map);
            assert_eq!(
                rendered.contains("no instance matches"),
                warned,
                "{text}: {rendered}"
            );
        }
    }

    #[test]
    fn a_region_may_be_assigned_what_lies_below_the_top() {
        let mut map = SourceMap::new();
        let file = map.add("top.v", "").unwrap();
        let span = Span::new(file, 0, 0);
        let mut design = Design::new();
        let leaf = design.add_module(ModuleBuilder::new("leaf", span).finish());
        let mut child = ModuleBuilder::new("child", span);
        child.instance("capture0_reg", ModuleRef::Resolved(leaf), Vec::new());
        let child = design.add_module(child.finish());
        let mut top = ModuleBuilder::new("top", span);
        top.instance("u_sub", ModuleRef::Resolved(child), Vec::new());
        let top = design.add_module(top.finish());
        design.top = Some(top);
        let device = target("ice40-hx1k-tq144").unwrap();
        for (pattern, warned) in [
            ("u_sub.capture*", false),
            ("u_sub.nothing*", true),
            ("capture*", true),
        ] {
            let text = format!("region r 0 0 1 1\nassign {pattern} region r\n");
            let (constraints, mut diags, map) = parse(&text);
            constraints.check(&design, device, &mut diags);
            let rendered = diags.render(&map);
            assert_eq!(
                rendered.contains("no instance matches"),
                warned,
                "{text}: {rendered}"
            );
        }
    }

    /// **Merging a file into nothing keeps all of it.** Every kind of
    /// constraint, parsed and merged into an empty set, gives back what
    /// was parsed. `merge` once left the input delays behind, which nothing
    /// saw until `--constraints` could be given twice and every file went
    /// through it: the Husky Plus's bus lost its 13.4 ns. Would catch any
    /// kind of constraint `merge` drops, including one added later and
    /// forgotten there; would not catch precedence between two files that
    /// disagree, which `fpga_reads_several_constraint_files_the_first_winning`
    /// (in `tests/cli.rs`) is for.
    #[test]
    fn merging_a_file_into_nothing_keeps_all_of_it() {
        let (parsed, diags, map) = parse(
            "\
set_io -io_standard LVCMOS33 -drive 8 clk 21
region core 0 0 7 7
assign ff region core
rloc ff 1 -2 group adder
keep_hierarchy ff
create_clock -name sys -period 83.3 clk
clock_domain sys clk
set_false_path -from d
set_multicycle_path 2 -setup -to q
set_max_delay 15 -from d
set_input_delay -clock sys 12.4 d
set_output_delay -clock sys 5.0 q
",
        );
        assert_eq!(diags.render(&map), "");
        let mut merged = Constraints::new();
        let mut diags = Diagnostics::new();
        merged.merge(parsed.clone(), &mut diags);
        assert_eq!(merged, parsed);
        assert_eq!(merged.input_delays.len(), 1);
        assert_eq!(merged.output_delays.len(), 1);
    }

    #[test]
    fn parses_every_directive() {
        let (c, diags, map) = parse(
            "\
# a comment
set_io -io_standard LVCMOS33 -drive 8 -slew FAST -pullup yes clk 21
set_io -pulldown yes q[0] 99
region core 0 0 7 7
assign ff region core
rloc ff 1 -2 group adder
keep_hierarchy ff
create_clock -name sys -period 83.3 clk
clock_domain sys clk
set_false_path -from d -to q
set_multicycle_path 2 -hold -from d -to q
",
        );
        assert_eq!(diags.render(&map), "");
        assert_eq!(c.pins.len(), 2);
        let clk = &c.pins[0];
        assert_eq!(clk.port, "clk");
        assert_eq!(clk.pin, "21");
        assert_eq!(clk.io.io_standard.as_deref(), Some("LVCMOS33"));
        assert_eq!(clk.io.drive, Some(8));
        assert_eq!(clk.io.slew.as_deref(), Some("fast"));
        assert_eq!(clk.io.pullup, Some(true));
        assert_eq!(clk.io.pulldown, None);
        assert_eq!(clk.signal(), "clk");
        assert_eq!(c.pins[1].bit, Some(0));
        assert_eq!(c.pins[1].io.pulldown, Some(true));
        assert_eq!(c.pins[1].io.pullup, None);
        assert_eq!(c.pins[1].signal(), "q[0]");
        assert_eq!(c.regions[0].x1, 7);
        assert_eq!(c.region_assignments[0].region, "core");
        assert_eq!((c.rlocs[0].dx, c.rlocs[0].dy), (1, -2));
        assert_eq!(c.rlocs[0].group.as_deref(), Some("adder"));
        assert!(c.keeps_hierarchy("ff"));
        assert!(!c.keeps_hierarchy("other"));
        assert_eq!(c.clocks[0].name, "sys");
        assert!((c.clocks[0].period_ns - 83.3).abs() < 1e-9);
        assert!((c.clocks[0].frequency_mhz() - 12.004801).abs() < 1e-5);
        assert_eq!(c.clock_domains[0].nets, vec!["clk"]);
        assert_eq!(c.false_paths[0].from.as_deref(), Some("d"));
        assert!(c.multicycle_paths[0].hold);
        assert_eq!(c.multicycle_paths[0].cycles, 2);
        assert!(!c.is_empty());
        assert_eq!(c.pin_of("clk", None).map(|p| p.pin.as_str()), Some("21"));
        assert_eq!(c.pin_of("q", Some(0)).map(|p| p.pin.as_str()), Some("99"));
        assert!(c.pin_of("nope", None).is_none());
        assert!(c.clock_of_net("clk").is_some());
    }

    #[test]
    fn reports_malformed_constraints() {
        let (_, diags, map) = parse(
            "\
set_io clk
set_io -nonsense x clk 21
set_io -drive two clk 21
set_io -pullup maybe clk 21
region core 0 0 7
assign ff pblock core
rloc ff 1
rloc ff 1 2 grp adder
create_clock clk
create_clock -period nope clk
set_multicycle_path -setup
clock_domain sys
frobnicate
",
        );
        let text = diags.render(&map);
        assert!(text.contains("expected a port and a pin"), "{text}");
        assert!(text.contains("unknown option `-nonsense`"), "{text}");
        assert!(text.contains("expected a number, found `two`"), "{text}");
        assert!(text.contains("expected `yes` or `no`"), "{text}");
        assert!(
            text.contains("`region <name> <x0> <y0> <x1> <y1>`"),
            "{text}"
        );
        assert!(text.contains("expected `region`"), "{text}");
        assert!(text.contains("expected `rloc <pattern>"), "{text}");
        assert!(text.contains("expected `group`"), "{text}");
        assert!(text.contains("needs `-period <ns>`"), "{text}");
        assert!(text.contains("expected a number, found `nope`"), "{text}");
        assert!(text.contains("expected `set_multicycle_path"), "{text}");
        assert!(text.contains("expected `clock_domain"), "{text}");
        assert!(text.contains("unknown constraint `frobnicate`"), "{text}");
    }

    #[test]
    fn checks_ports_and_pins() {
        let text = check("set_io nope 99\nset_io q[9] 99\n", "ice40-hx1k-tq144");
        assert!(text.contains("no port named `nope`"), "{text}");
        assert!(
            text.contains("port `q` has 8 bits, so there is no bit 9"),
            "{text}"
        );

        let text = check("set_io clk 4242\n", "ice40-hx1k-tq144");
        assert!(text.contains("has no pin named 4242"), "{text}");

        // A partial pin list cannot say a pin is missing, only unchecked;
        // a pin it does not know is still caught when used twice. (This
        // was the HX8K's CT256 until its list became the whole package;
        // the ECP5's CABGA256 list is still ten balls of 256.)
        let text = check("set_io clk T16\n", "ecp5-12f-CABGA256");
        assert!(
            text.contains("warning[F0202]: pin T16 is not in Reticle's partial pin list"),
            "{text}"
        );
        assert!(!text.contains("error"), "{text}");
        let text = check("set_io clk T16\nset_io d[0] T16\n", "ecp5-12f-CABGA256");
        assert!(
            text.contains("pin T16 is assigned to two signals"),
            "{text}"
        );
        // And the CT256's whole list knows T16 and says nothing of it, and
        // refuses a ball the package does not have.
        let text = check("set_io clk T16\n", "ice40-hx8k-ct256");
        assert_eq!(text, "", "{text}");
        let text = check("set_io clk T17\n", "ice40-hx8k-ct256");
        assert!(text.contains("has no pin named T17"), "{text}");

        let text = check("set_io clk 99\nset_io d[0] 99\n", "ice40-hx1k-tq144");
        assert!(text.contains("pin 99 is assigned to two signals"), "{text}");

        let text = check("set_io clk 21\nset_io clk 99\n", "ice40-hx1k-tq144");
        assert!(
            text.contains("port `clk` is assigned a pin twice"),
            "{text}"
        );

        let text = check("set_io q[0] 99\n", "generic");
        assert!(
            text.contains("the database records no package pins"),
            "{text}"
        );
    }

    #[test]
    fn checks_io_standards_and_banks() {
        let text = check("set_io -io_standard LVCMOS99 clk 21\n", "ice40-hx1k-tq144");
        assert!(
            text.contains("does not offer the IO standard `LVCMOS99`"),
            "{text}"
        );
        assert!(text.contains("known standards: LVCMOS33"), "{text}");

        let text = check(
            "set_io -io_standard LVCMOS33 -drive 9 clk 21\n",
            "ecp5-25f-CABGA381",
        );
        assert!(text.contains("drive strength of 9 mA"), "{text}");
        assert!(text.contains("available: 4, 8, 12, 16, 20"), "{text}");

        let text = check(
            "set_io -io_standard LVCMOS33 -slew medium clk 21\n",
            "ecp5-25f-CABGA381",
        );
        assert!(text.contains("slew rate `medium`"), "{text}");

        // Two standards needing different bank voltages on one bank.
        let text = check(
            "set_io -io_standard LVCMOS33 clk 21\nset_io -io_standard LVCMOS18 q[0] 99\n",
            "ice40-hx1k-tq144",
        );
        assert!(text.contains("would need 1.8 V"), "{text}");
        assert!(text.contains("shares one supply voltage"), "{text}");

        // The same standard twice is fine.
        let text = check(
            "set_io -io_standard LVCMOS33 clk 21\nset_io -io_standard LVCMOS33 q[0] 99\n",
            "ice40-hx1k-tq144",
        );
        assert_eq!(text, "");
    }

    #[test]
    fn checks_placement_and_timing() {
        let text = check(
            "region r 0 0 99 99\nassign ff region r\n",
            "ice40-hx1k-tq144",
        );
        assert!(text.contains("outside the 14x18 grid"), "{text}");

        let text = check("region r 4 4 1 1\n", "ice40-hx1k-tq144");
        assert!(text.contains("region `r` is empty"), "{text}");

        let text = check("region r 0 0 1 1\nregion r 0 0 2 2\n", "ice40-hx1k-tq144");
        assert!(text.contains("region `r` is declared twice"), "{text}");

        let text = check("assign ff region nope\n", "ice40-hx1k-tq144");
        assert!(text.contains("no region named `nope`"), "{text}");

        let text = check(
            "region r 0 0 1 1\nassign nothing* region r\n",
            "ice40-hx1k-tq144",
        );
        assert!(text.contains("no instance matches `nothing*`"), "{text}");

        let text = check("region r 0 0 1 1\n", "ecp5-25f-CABGA381");
        assert!(text.contains("records no tile grid"), "{text}");

        let text = check("create_clock -period 10 nope\n", "generic");
        assert!(text.contains("no net named `nope`"), "{text}");

        let text = check("create_clock -period 10 spare\n", "generic");
        assert!(text.contains("does not clock anything"), "{text}");

        let text = check("create_clock -period 0 clk\n", "generic");
        assert!(text.contains("has a period of 0 ns"), "{text}");

        let text = check(
            "create_clock -name a -period 10 clk\ncreate_clock -name a -period 10 clk\n",
            "generic",
        );
        assert!(text.contains("clock `a` is defined twice"), "{text}");

        let text = check("set_multicycle_path 0 -from d -to q\n", "generic");
        assert!(text.contains("must span at least one cycle"), "{text}");

        let text = check("set_false_path -from nowhere\n", "generic");
        assert!(text.contains("no object matches `nowhere`"), "{text}");

        let text = check("clock_domain sys nope\n", "generic");
        assert!(text.contains("no net named `nope`"), "{text}");

        let text = check("keep_hierarchy nope*\n", "generic");
        assert!(text.contains("no instance matches `nope*`"), "{text}");

        // A well formed set passes silently.
        let text = check(
            "set_io clk 21\nregion r 0 0 3 3\nassign ff region r\ncreate_clock -period 10 clk\n",
            "ice40-hx1k-tq144",
        );
        assert_eq!(text, "");
    }

    #[test]
    fn checks_need_a_top_module() {
        let mut design = Design::new();
        design.add_module(crate::ir::Module::new(
            "m",
            Span::new(SourceMap::new().add("x", "").unwrap(), 0, 0),
        ));
        let mut diags = Diagnostics::new();
        Constraints::new().check(&design, target("generic").unwrap(), &mut diags);
        assert_eq!(diags.error_count(), 1);
    }

    #[test]
    fn attributes_merge_behind_the_file() {
        let mut map = SourceMap::new();
        let file = map.add("top.v", "").unwrap();
        let span = Span::new(file, 0, 0);
        let mut b = ModuleBuilder::new("top", span);
        let clk = b.input("clk", Type::bit());
        b.net_attr(clk, "PIN", "21");
        b.net_attr(clk, "io_standard", "LVCMOS33");
        b.net_attr(clk, "clock_period", "20.0");
        let q = b.output("q", Type::bits(1));
        b.net_attr(q, "pin", "99");
        b.net_attr(q, "drive", 8);
        b.net_attr(q, "pullup", "yes");
        let e = b.net(clk);
        let cell = b.cell(
            "ff",
            CellKind::Dff {
                clk_pos: true,
                has_enable: false,
                reset: None,
            },
            vec![(Name::new("clk"), e), (Name::new("d"), e)],
            vec![(Name::new("q"), q)],
        );
        b.module_mut().cells[cell].attrs.set("keep_hierarchy", 1);
        b.module_mut().cells[cell].attrs.set("rloc", "X1Y2");
        b.module_mut().cells[cell].attrs.set("region", "core");
        let mut design = Design::new();
        let top = design.add_module(b.finish());
        design.top = Some(top);

        // The file assigns `clk` elsewhere and says nothing about `q`.
        let rcf = "set_io clk 98\n";
        let rcf_file = map.add("top.rcf", rcf).unwrap();
        let mut diags = Diagnostics::new();
        let mut constraints = Constraints::parse(rcf, rcf_file, &mut diags);
        constraints.merge_attrs(&design, top, &mut diags);

        let clk_pin = constraints.pin_of("clk", None).unwrap();
        assert_eq!(clk_pin.pin, "98", "the file wins");
        assert_eq!(
            clk_pin.io.io_standard.as_deref(),
            Some("LVCMOS33"),
            "options the file leaves open come from the attributes"
        );
        let q_pin = constraints.pin_of("q", None).unwrap();
        assert_eq!(q_pin.pin, "99");
        assert_eq!(q_pin.io.drive, Some(8));
        assert_eq!(q_pin.io.pullup, Some(true));
        assert_eq!(q_pin.origin, Origin::Attribute);
        assert!(constraints.keeps_hierarchy("ff"));
        assert_eq!((constraints.rlocs[0].dx, constraints.rlocs[0].dy), (1, 2));
        assert_eq!(constraints.region_assignments[0].region, "core");
        assert!((constraints.clocks[0].period_ns - 20.0).abs() < 1e-9);
        // The override is reported, as a note rather than an error.
        let text = diags.render(&map);
        assert!(text.contains("overriding pin 21"), "{text}");
        assert_eq!(diags.error_count(), 0);
    }

    /// **An exception between clocks is parsed, kept apart from the ones
    /// naming cells, and written for Vivado.** `-from_clock` and `-to_clock`
    /// on the three path exceptions make a [`ClockException`] each and no
    /// `PathSpec`; one alone, both kinds of end at once, a hold multicycle
    /// and a delay of nothing are errors. The SDC has each by `get_clocks`,
    /// a manager's output by its pin.
    ///
    /// Would catch an end lost or swapped, `-start` dropped, the exception
    /// also filed as a path between cells (which the placement would warn it
    /// cannot apply), and a malformed one accepted. Would not catch the
    /// timing ignoring it: `xray::timing`'s tests are for that.
    #[test]
    fn an_exception_between_clocks_names_both() {
        let (mut c, diags, _) = parse(
            "set_false_path -from_clock a -to_clock b*\n\
             set_multicycle_path 2 -start -from_clock a -to_clock b\n\
             set_multicycle_path 3 -setup -from_clock a -to_clock b\n\
             set_max_delay 4.5 -from_clock b -to_clock a\n",
        );
        assert!(!diags.has_errors());
        assert!(c.false_paths.is_empty() && c.multicycle_paths.is_empty());
        assert!(c.max_delays.is_empty());
        let named = |name: &str| vec![ClockName::Named(name.to_owned())];
        let got: Vec<_> = c
            .clock_exceptions
            .iter()
            .map(|e| (e.from.clone(), e.to.clone(), e.kind))
            .collect();
        let multicycle = |cycles, start| ClockExceptionKind::Multicycle { cycles, start };
        assert_eq!(
            got,
            vec![
                (named("a"), named("b*"), ClockExceptionKind::FalsePath),
                (named("a"), named("b"), multicycle(2, true)),
                (named("a"), named("b"), multicycle(3, false)),
                (named("b"), named("a"), ClockExceptionKind::MaxDelay(4.5)),
            ]
        );
        assert!(!c.is_empty());
        let span = c.clock_exceptions[0].span;
        c.clock_exceptions.push(ClockException {
            from: vec![
                ClockName::ManagerOutput {
                    cell: "u_top.u_mmcm".into(),
                    pin: "CLKOUT2".into(),
                },
                ClockName::Named("a".into()),
            ],
            to: named("b"),
            kind: ClockExceptionKind::FalsePath,
            span,
        });
        let sdc = c.write_sdc(target("xc7a35t-cpg236").unwrap());
        for line in [
            "set_false_path -from [get_clocks {a}] -to [get_clocks {b*}]",
            "set_multicycle_path 2 -setup -start -from [get_clocks {a}] -to [get_clocks {b}]",
            "set_multicycle_path 3 -setup -from [get_clocks {a}] -to [get_clocks {b}]",
            "set_max_delay 4.500 -from [get_clocks {b}] -to [get_clocks {a}]",
            "set_false_path -from [list [get_clocks -of_objects [get_pins {u_top/u_mmcm/CLKOUT2}]] \
             [get_clocks {a}]] -to [get_clocks {b}]",
        ] {
            assert!(sdc.lines().any(|l| l == line), "no `{line}` in:\n{sdc}");
        }
        for bad in [
            "set_false_path -from_clock a\n",
            "set_false_path -from_clock a -to_clock b -to q\n",
            "set_multicycle_path 2 -hold -from_clock a -to_clock b\n",
            "set_multicycle_path 0 -from_clock a -to_clock b\n",
            "set_max_delay 0 -from_clock a -to_clock b\n",
            "set_multicycle_path 2 -start -to q\n",
        ] {
            let (c, diags, _) = parse(bad);
            assert!(diags.has_errors(), "{bad}");
            assert!(c.clock_exceptions.is_empty(), "{bad}");
        }
    }

    /// **`set_max_delay` takes a delay and one end.** Both forms parse to
    /// the delay and the glob, a line with neither end is an error, and
    /// the SDC written carries it. Would catch the command unknown (as it
    /// was), the delay or the end lost, or a constraint with no end
    /// accepted; would not catch it misapplied, which `xray::timing`'s
    /// input-delay test checks.
    #[test]
    fn set_max_delay_takes_a_delay_and_one_end() {
        let (c, diags, _) = parse("set_max_delay 15 -from d\nset_max_delay 12.5 -to q\n");
        assert_eq!(diags.error_count(), 0);
        assert_eq!(c.max_delays.len(), 2);
        assert!((c.max_delays[0].delay_ns - 15.0).abs() < 1e-12);
        assert_eq!(c.max_delays[0].path.from.as_deref(), Some("d"));
        assert_eq!(c.max_delays[1].path.to.as_deref(), Some("q"));
        let sdc = c.write_sdc(target("xc7a35t-cpg236").unwrap());
        assert!(sdc.contains("set_max_delay 15.000 -from"), "{sdc}");
        let text = check("set_max_delay 15\n", "generic");
        assert!(text.contains("needs `-from` or `-to`"), "{text}");
    }

    #[test]
    fn writes_vendor_formats() {
        let text = "\
set_io -io_standard LVCMOS33 -drive 8 -slew fast -pullup yes clk 21
set_io q[0] 99
region core 0 0 7 7
assign ff region core
rloc ff 1 2 group adder
keep_hierarchy ff
create_clock -name sys -period 40.0 clk
set_false_path -from d -to q
set_multicycle_path 2 -from d -to q
";
        let (c, _, _) = parse(text);
        let device = target("ice40-hx1k-tq144").unwrap();
        let pcf = c.write_pcf(device);
        assert!(pcf.contains("set_io -pullup yes clk 21\n"), "{pcf}");
        assert!(pcf.contains("set_io q[0] 99\n"), "{pcf}");
        assert!(pcf.contains("set_frequency clk 25.000\n"), "{pcf}");
        assert!(pcf.contains("not expressible"), "{pcf}");

        let lpf = c.write_lpf(target("ecp5-25f-CABGA381").unwrap());
        assert!(lpf.contains("LOCATE COMP \"clk\" SITE \"21\";"), "{lpf}");
        assert!(
            lpf.contains("IOBUF PORT \"clk\" IO_TYPE=LVCMOS33 DRIVE=8 SLEWRATE=FAST PULLMODE=UP;"),
            "{lpf}"
        );
        assert!(lpf.contains("FREQUENCY PORT \"clk\" 25.000 MHZ;"), "{lpf}");

        let xdc = c.write_xdc(device);
        assert!(
            xdc.contains("set_property PACKAGE_PIN 21 [get_ports {clk}]"),
            "{xdc}"
        );
        assert!(xdc.contains("set_property IOSTANDARD LVCMOS33 [get_ports {clk}]"));
        assert!(xdc.contains("set_property DRIVE 8 [get_ports {clk}]"));
        assert!(xdc.contains("set_property SLEW FAST [get_ports {clk}]"));
        assert!(xdc.contains("set_property PULLUP TRUE [get_ports {clk}]"));
        assert!(xdc.contains("create_pblock core"));
        assert!(xdc.contains("-add {SLICE_X0Y0:SLICE_X7Y7}"));
        assert!(xdc.contains("add_cells_to_pblock [get_pblocks core] [get_cells {ff}]"));
        assert!(xdc.contains("set_property RLOC X1Y2 [get_cells {ff}]"));
        assert!(xdc.contains("set_property U_SET adder [get_cells {ff}]"));
        assert!(xdc.contains("set_property KEEP_HIERARCHY TRUE [get_cells {ff}]"));
        assert!(xdc.contains("create_clock -name sys -period 40.000 [get_ports {clk}]"));
        assert!(xdc.contains("set_false_path -from [get_cells {d}] -to [get_ports {q}]"));
        assert!(xdc.contains("set_multicycle_path 2 -setup -from [get_cells {d}]"));

        let sdc = c.write_sdc(device);
        assert!(
            sdc.contains("create_clock -name sys -period 40.000"),
            "{sdc}"
        );
        assert!(!sdc.contains("PACKAGE_PIN"), "{sdc}");
        assert!(
            sdc.contains("not expressible in this format: 1 placement region(s)"),
            "{sdc}"
        );
    }

    #[test]
    fn empty_constraints_write_only_a_header() {
        let device = target("generic").unwrap();
        let c = Constraints::new();
        assert!(c.is_empty());
        assert_eq!(c.write_pcf(device).lines().count(), 1);
        assert_eq!(c.write_lpf(device).lines().count(), 1);
        assert_eq!(c.write_xdc(device).lines().count(), 1);
        assert_eq!(c.write_sdc(device).lines().count(), 1);
    }

    #[test]
    fn globs_match_like_shells() {
        assert!(matches_glob("*", "anything"));
        assert!(matches_glob("u_*", "u_cpu"));
        assert!(matches_glob("u_cpu/*", "u_cpu/alu"));
        assert!(matches_glob("*_reg", "count_reg"));
        assert!(matches_glob("a?c", "abc"));
        assert!(matches_glob("a*b*c", "axxbyyc"));
        assert!(matches_glob("exact", "exact"));
        assert!(!matches_glob("exact", "exac"));
        assert!(!matches_glob("a?c", "ac"));
        assert!(!matches_glob("u_*", "v_cpu"));
        assert!(!matches_glob("a*b", "axxc"));
        assert!(matches_glob("**", "x"));
    }

    #[test]
    fn helpers_parse_their_shapes() {
        assert_eq!(split_port_bit("d[3]"), ("d".to_owned(), Some(3)));
        assert_eq!(split_port_bit("d"), ("d".to_owned(), None));
        assert_eq!(split_port_bit("d[x]"), ("d[x]".to_owned(), None));
        assert_eq!(parse_rloc("X1Y2"), Some((1, 2)));
        assert_eq!(parse_rloc("x1y2"), Some((1, 2)));
        assert_eq!(parse_rloc("3,-4"), Some((3, -4)));
        assert_eq!(parse_rloc("nonsense"), None);
        assert_eq!(Origin::File.describe(), "the constraints file");
        let mut io = IoAttrs::default();
        assert!(io.is_empty());
        io.fill_from(&IoAttrs {
            io_standard: Some("LVCMOS33".into()),
            drive: Some(4),
            slew: Some("fast".into()),
            pullup: Some(false),
            pulldown: None,
            ddr: Some("clk".into()),
            delay: Some(12),
            ..IoAttrs::default()
        });
        assert_eq!(io.ddr.as_deref(), Some("clk"));
        assert_eq!(io.delay, Some(12));
        assert_eq!(io.drive, Some(4));
        assert!(!io.is_empty());
    }

    /// A port whose attributes carry electrical options but no pin has no
    /// pin to override, and saying it does printed a message with a hole
    /// where the pin name should be.
    ///
    /// `(* ddr = "clk_x5" *) output wire [1:0] tmds_d0` is the shape that
    /// found it: `from_attrs` makes an assignment to no pin so the DDR
    /// option reaches the IO buffer, and merging a board file that does
    /// name a pin then reported "overriding pin  from a source
    /// attribute", once per lane. See `examples/apple2`.
    #[test]
    fn options_without_a_pin_do_not_override_a_pin() {
        let mut map = SourceMap::new();
        let file = map.add("top.v", "").unwrap();
        let span = Span::new(file, 0, 0);
        let mut b = ModuleBuilder::new("top", span);
        let lane = b.output("lane", Type::bits(2));
        b.module_mut().nets[lane].attrs.set("ddr", "clk");
        let mut design = Design::new();
        let top = design.add_module(b.finish());
        design.top = Some(top);

        let rcf = "set_io lane B2\n";
        let rcf_file = map.add("top.rcf", rcf).unwrap();
        let mut diags = Diagnostics::new();
        let mut constraints = Constraints::parse(rcf, rcf_file, &mut diags);
        constraints.merge_attrs(&design, top, &mut diags);
        assert!(diags.is_empty(), "{}", diags.render(&map));
        // The pin is the file's and the option is the attribute's, which
        // is the merge rule working; the note was the only thing wrong.
        let pin = constraints.pin_of("lane", None).unwrap();
        assert_eq!(pin.pin, "B2");
        assert_eq!(pin.io.ddr.as_deref(), Some("clk"));
    }

    /// The reference clock of a PLL request clocks nothing *directly*,
    /// and must not be called useless for it — including when the design
    /// is still hierarchical, which is when a board file is checked.
    ///
    /// The net the design wants the PLL to make is used by the blocks it
    /// feeds, so `driven_nets`, which counts a net an instance touches
    /// whichever way its port goes, called it driven and the request went
    /// unrecognised. `written_nets` resolves the direction, and a
    /// request is now a net nothing writes and something reads — which
    /// also clears the second half of the same false positive, the
    /// warning about the generated net itself. A constrained net that is
    /// neither written nor read is still a constraint on nothing and
    /// still warns; `checks_placement_and_timing` holds that. See
    /// `examples/apple2`, whose top is a PLL, a `dvi_tx` and a machine.
    #[test]
    fn a_pll_reference_clock_is_recognised_through_an_instance() {
        let mut map = SourceMap::new();
        let file = map.add("top.v", "").unwrap();
        let span = Span::new(file, 0, 0);

        // The leaf: something with a clock input, so the generated clock
        // has a reader and no writer.
        let mut leaf = ModuleBuilder::new("leaf", span);
        let leaf_clk = leaf.input("clk", Type::bit());
        let leaf_q = leaf.output("q", Type::bit());
        let clk_e = leaf.net(leaf_clk);
        leaf.cell(
            "ff",
            CellKind::Dff {
                clk_pos: true,
                has_enable: false,
                reset: None,
            },
            vec![(Name::new("clk"), clk_e), (Name::new("d"), clk_e)],
            vec![(Name::new("q"), leaf_q)],
        );

        let mut top = ModuleBuilder::new("top", span);
        let clk_ref = top.input("clk_ref", Type::bit());
        let q = top.output("q", Type::bit());
        let fast = top.add_net("fast", Type::bit());
        top.module_mut().nets[fast].attrs.set("clock_mhz", 126);
        let fast_e = top.net(fast);
        let q_e = top.net(q);
        top.instance(
            "u_leaf",
            ModuleRef::Unresolved(Name::new("leaf")),
            vec![(Name::new("clk"), fast_e), (Name::new("q"), q_e)],
        );
        let _ = clk_ref;

        let mut design = Design::new();
        design.add_module(leaf.finish());
        let top_id = design.add_module(top.finish());
        assert_eq!(design.resolve_instances(), 1);
        design.top = Some(top_id);

        let rcf = "set_io clk_ref G2\nset_io q B2\ncreate_clock -name ref -period 40.0 clk_ref\n";
        let rcf_file = map.add("top.rcf", rcf).unwrap();
        let mut diags = Diagnostics::new();
        let mut constraints = Constraints::parse(rcf, rcf_file, &mut diags);
        constraints.merge_attrs(&design, top_id, &mut diags);
        constraints.check(&design, target("ecp5-45f-CABGA381").unwrap(), &mut diags);
        let said: Vec<&str> = diags.iter().map(|d| d.message.as_str()).collect();
        assert!(said.is_empty(), "{said:?}");
    }
}
