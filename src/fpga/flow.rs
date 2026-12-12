//! The whole target-specific flow, and the files and command line a
//! place-and-route tool needs.
//!
//! Reticle does not run other programs. [`synthesize_for`] takes a design
//! all the way to a netlist of one device's primitives, and the export
//! functions return the exact bytes a tool expects and the argument list
//! it should be run with; the CLI, a build script or a person does the
//! running. That keeps the library sans-I/O and makes the hand-off
//! testable: a golden test compares the JSON and the constraints file
//! without a tool installed, and [`check_nextpnr_json`] says whether the
//! result is one the tool will accept.
//!
//! | Function | What it does |
//! |----------|--------------|
//! | [`synthesize_for`] | source-level IR to a netlist of `device`'s primitives |
//! | [`check_nextpnr_json`] | validates that netlist against the device database |
//! | [`place_and_route`] | that netlist onto a device's own fabric, and its bitstream |
//! | [`implement`] | both of the above in one call, source to bitstream |
//! | [`export_nextpnr`] | a Yosys-style JSON netlist and a `.pcf` / `.lpf`, for `nextpnr-ice40` / `nextpnr-ecp5` |
//! | [`export_vendor`] | structural Verilog and an `.xdc` / `.sdc`, for Vivado, Quartus or Diamond |
//!
//! There are therefore two ways out of a synthesised design: hand it to
//! nextpnr or a vendor tool, or take it the rest of the way here. The
//! second needs a routing architecture for the part ([`super::arch`]),
//! which exists for iCE40 and is *synthetic*: read
//! [`super::arch::synthetic`] before believing a bitstream it produced.
//!
//! # The order of the flow, and why it is that order
//!
//! [`synthesize_for`] runs five steps, and the order is the whole point.
//! Before them it checks that the design is whole
//! ([`Design::check_instance_targets`]) and flattens the module
//! ([`Design::flatten`]), since a place-and-route tool wants one netlist
//! and every step below works on one module; `keep_hierarchy` instances
//! and black boxes stay.
//!
//! The check comes first because it is about the *source*, not about the
//! mapping: an instance of a module neither the design nor the device
//! declares leaves a hole whose outputs drive nothing, and every later
//! step would report the readers of those outputs instead of the one line
//! that is wrong. A primitive the device declares is a black box on
//! purpose and passes; a name nothing declares is a file left off the
//! build.
//!
//! 1. **Generic synthesis** ([`synth::run`]): processes become cells,
//!    flip-flops, latches, memories and state machines are inferred, and
//!    the result is optimised. Everything later needs the cell form.
//! 2. **Primitive mapping** ([`map`](super::map)): block RAMs, DSP
//!    blocks, carry chains, IO buffers and global clock buffers.
//! 3. **LUT mapping** ([`techmap::map_module`]) with the device's LUT
//!    size, over whatever combinational logic is left.
//! 4. **Clean-up** ([`opt::Dce`]): the logic the mapper absorbed leaves
//!    dead cells, assignments and nets behind, and the netlist formats
//!    should not carry them.
//! 5. **Device cells** ([`map_cells`](super::techcells::map_cells)): the
//!    generic LUTs and flip-flops become the family's primitives with
//!    their parameters.
//!
//! Inference has to come before LUT mapping because it works on *shapes*:
//! a memory is recognised from its ports, a multiplier from a `mul` cell,
//! a carry chain from a wide `add`. Once step 3 has shredded an adder
//! into a pile of four-input truth tables there is no adder left to
//! recognise, and a block RAM inferred from LUTs is not a thing anyone
//! knows how to do. So primitives first, LUTs last, with the clean-up and
//! the rename to the family's own cell names after them.
//!
//! The steps are separately callable, so a caller who wants something
//! else — its own optimisation between two of them, or no IO buffers —
//! runs them itself; [`synthesize_for`] is the common path, not the only
//! one.
//!
//! # What the netlist contains
//!
//! The JSON is [`emit_json`] over the design, with the exported module
//! marked as the top. Every cell in it is a black box named exactly as
//! the family's database spells it (`SB_LUT4`, `SB_CARRY`, `SB_DFFESR`,
//! `SB_IO`, `SB_GB`, `SB_RAM40_4K`; `LUT4`, `CCU2C`, `TRELLIS_FF`,
//! `TRELLIS_IO`, `DCCA`, `DP16KD`), carrying the parameters that
//! primitive takes, which is what nextpnr looks for. A design that still
//! holds a generic cell (`$add`, `$dff`, `$mux`) is one the flow could
//! not finish; [`check_nextpnr_json`] finds those before the tool does
//! and says which cell and why.
//!
//! [`emit_json`]: crate::ir::emit::emit_json
//! [`synth::run`]: crate::synth::run
//! [`techmap::map_module`]: crate::synth::techmap::map_module
//! [`opt::Dce`]: crate::synth::opt::Dce

#[cfg(feature = "synth")]
use std::collections::BTreeMap;
use std::error::Error;
use std::fmt;

use std::sync::Arc;

use super::arch::{Arch, RoutingGraph};
use super::bitstream::Bitstream;
use super::constraints::Constraints;
use super::device::Device;
use super::place::{Netlist, PlaceOptions, Placement, PlacementReport};
use super::route::{RouteOptions, Routing, RoutingReport};
use super::techcells::CellMapReport;
#[cfg(feature = "synth")]
use crate::diag::{Diagnostic, Diagnostics};
use crate::ir::emit::{
    BitView, EmitError, SigBit, VerilogOptions, emit_json_with, emit_verilog_with,
};
use crate::ir::{Bit, CellKind, Design, ModuleId, PortDir};

/// Why an export could not be produced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FlowError {
    /// The module id does not belong to the design.
    NoSuchModule,
    /// A construct the netlist format cannot express, from the emitter.
    Emit(EmitError),
    /// The family has no known place-and-route command line.
    UnknownFamily {
        /// The family as the device database spells it.
        family: String,
        /// The device that named it.
        device: String,
    },
    /// The family's route to a bitstream is a vendor tool, not nextpnr,
    /// so [`export_nextpnr`] has nothing to produce for it. This is not
    /// a missing feature of the device: [`export_vendor`] takes the same
    /// design the rest of the way.
    VendorOnly {
        /// The family as the device database spells it.
        family: String,
        /// The device that named it.
        device: String,
        /// The tool that does read this family's export.
        tool: &'static str,
    },
    /// Generic synthesis reported errors, so nothing was mapped. The
    /// errors themselves are in the diagnostics the caller passed in.
    Synthesis,
    /// An instance names a module nothing declares — neither the design
    /// nor the device — so the design has a hole in it and nothing below
    /// this point would be about the real problem. The instances are named,
    /// with their spans, in the diagnostics the caller passed in.
    UndefinedModule,
    /// A device primitive is instantiated by name in a way the flow cannot
    /// build: one whose port directions the device does not record, or an
    /// output wired to something that is not a net. Each instance is
    /// named in the diagnostics the caller passed in.
    Instantiation,
    /// The hierarchy under the module could not be flattened (a
    /// recursive hierarchy, a connection that cannot be inlined), so
    /// nothing was mapped. The reasons are in the diagnostics the caller
    /// passed in.
    Hierarchy,
    /// No routing architecture is known for the device, so the design
    /// cannot be placed and routed in Reticle. It can still be exported.
    NoArchitecture {
        /// The device that has none.
        device: String,
    },
    /// Placement failed.
    Placement(super::place::PlaceError),
    /// Routing failed.
    Routing(super::route::RouteError),
    /// The bitstream could not be built from the placed and routed
    /// design, which means the architecture contradicts itself.
    Bitstream(super::bitstream::BitstreamError),
}

impl fmt::Display for FlowError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FlowError::NoSuchModule => f.write_str("the module is not part of the design"),
            FlowError::Emit(err) => write!(f, "{err}"),
            FlowError::UnknownFamily { family, device } => write!(
                f,
                "no place-and-route flow is known for family `{family}` (device `{device}`)"
            ),
            FlowError::VendorOnly {
                family,
                device,
                tool,
            } => write!(
                f,
                "family `{family}` (device `{device}`) has no nextpnr back end in Reticle: \
                 export it for {tool} with `fpga::export_vendor`, which writes the structural \
                 Verilog, the XDC and the script that runs it"
            ),
            FlowError::Synthesis => {
                f.write_str("the design could not be synthesised; see the reported errors")
            }
            FlowError::Hierarchy => {
                f.write_str("the design could not be flattened; see the reported errors")
            }
            FlowError::Instantiation => f.write_str(
                "a device primitive is instantiated in a way this flow cannot build; see the \
                 reported errors",
            ),
            FlowError::UndefinedModule => f.write_str(
                "the design instantiates a module nothing defines; see the reported errors",
            ),
            FlowError::NoArchitecture { device } => write!(
                f,
                "no routing architecture is known for `{device}`, so Reticle cannot place \
                 and route it; export it to nextpnr or a vendor tool instead"
            ),
            FlowError::Placement(err) => write!(f, "placement failed: {err}"),
            FlowError::Routing(err) => write!(f, "routing failed: {err}"),
            FlowError::Bitstream(err) => write!(f, "the bitstream could not be built: {err}"),
        }
    }
}

impl Error for FlowError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            FlowError::Emit(err) => Some(err),
            FlowError::Placement(err) => Some(err),
            FlowError::Routing(err) => Some(err),
            FlowError::Bitstream(err) => Some(err),
            _ => None,
        }
    }
}

impl From<super::place::PlaceError> for FlowError {
    fn from(err: super::place::PlaceError) -> Self {
        FlowError::Placement(err)
    }
}

impl From<super::route::RouteError> for FlowError {
    fn from(err: super::route::RouteError) -> Self {
        FlowError::Routing(err)
    }
}

impl From<super::bitstream::BitstreamError> for FlowError {
    fn from(err: super::bitstream::BitstreamError) -> Self {
        FlowError::Bitstream(err)
    }
}

impl From<EmitError> for FlowError {
    fn from(err: EmitError) -> Self {
        FlowError::Emit(err)
    }
}

/// Everything nextpnr needs for one run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NextpnrInputs {
    /// The netlist, in the Yosys JSON format nextpnr reads.
    pub json: String,
    /// The constraints, in the family's format: `.pcf` for iCE40, `.lpf`
    /// for ECP5.
    pub pcf_or_lpf: String,
    /// The file name the constraints should be written to, which is what
    /// [`NextpnrInputs::args`] refers to.
    pub constraints_name: String,
    /// The command line, program first. File names are the plain
    /// `<top>.json`, `<top>.pcf` / `<top>.lpf` and the family's output
    /// (`<top>.asc` for iCE40, `<top>.config` for ECP5); write the files
    /// under those names next to each other and run it.
    pub args: Vec<String>,
}

/// Everything a vendor tool needs for one run.
///
/// The file names the script refers to are the plain `<top>.v`,
/// `<top>.xdc` and `<top>.tcl`; write the three next to each other and
/// run [`VendorInputs::args`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VendorInputs {
    /// The netlist as structural Verilog.
    pub verilog: String,
    /// The constraints as XDC.
    pub xdc: String,
    /// The constraints as SDC, for a flow that wants timing separately.
    pub sdc: String,
    /// A script that reads the two files above, implements the design
    /// for this part and writes its bitstream; empty for a family whose
    /// vendor tool Reticle cannot name.
    pub script: String,
    /// The command line that runs that script, program first; empty
    /// likewise.
    pub args: Vec<String>,
    /// What to call the three files, without an extension.
    ///
    /// This is the top module's name with anything awkward in a file
    /// name replaced, which matters once a parameter is overridden:
    /// specialising `soc_top` with `CLK_DIV=868` names the module
    /// `soc_top$CLK_DIV_868`, and a `$` in a file name is a variable to
    /// every shell that meets it. The module keeps its real name inside
    /// the netlist; only the file is renamed.
    pub stem: String,
}

/// A module name made safe to use as a file name.
///
/// Everything outside letters, digits, `_`, `-` and `.` becomes `_`.
fn file_stem(top: &str) -> String {
    top.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Knobs for [`synthesize_for`].
///
/// The defaults are the ones a board design wants: full generic
/// synthesis, every primitive-mapping step on, LUTs of the device's own
/// size, and the device's cell names in the result.
#[cfg(feature = "synth")]
#[derive(Clone, Debug)]
pub struct FpgaOptions {
    /// How the technology-independent front half behaves.
    pub synth: crate::synth::SynthOptions,
    /// Which primitive-mapping steps run; see [`super::MapOptions`].
    pub map: super::primitives::MapOptions,
    /// Number of LUT inputs to map onto, or `None` for the device's own
    /// [`Device::lut_size`].
    pub lut_size: Option<u32>,
    /// Area recovery passes after the depth-oriented mapping pass.
    pub area_passes: u32,
    /// Rewrite the mapped LUTs and flip-flops into the device's
    /// primitives. Turning this off leaves a generic netlist, which is
    /// useful for comparing mappers but is not something nextpnr reads.
    pub device_cells: bool,
    /// Inline the module's whole hierarchy into it first, with
    /// [`Design::flatten`] and its default options: an instance marked
    /// `keep_hierarchy` and an instance of a black box stay instances.
    /// A place-and-route tool wants one flat netlist, so this is on by
    /// default; a caller that has flattened already loses nothing.
    pub flatten: bool,
    /// Prove the LUT mapping equivalent to the logic it was mapped from,
    /// with [`crate::synth::techmap::verify`], and report the verdict in
    /// [`FlowReport::mapping`].
    ///
    /// Off by default because it is a second pass over the whole design and
    /// most runs do not ask for it. It is worth asking for: this is the step
    /// `SynthOptions::verify_equivalence` does not reach, because primitive
    /// inference and LUT covering both happen after generic synthesis is
    /// over. A mapper that covered one cone wrongly reached a board through
    /// that gap.
    pub verify_mapping: Option<crate::synth::techmap::MapVerifyOptions>,
    /// Map two-to-one choices between lookup tables onto the wide
    /// multiplexers the device declares ([`super::BelRole::Mux7`]), where
    /// that leaves fewer tables. A design that saves none maps exactly as it
    /// does with this off. See `synth::techmap`.
    pub wide_muxes: bool,
    /// How many flip-flops in a chain make a shift register
    /// ([`super::srl::extract`]); 0 for none, and for the netlist from before
    /// that existed. Only a device that declares one does anything with it.
    pub srl_min_length: u32,
    /// Synthesise arithmetic and logic as Vivado 2026.1's synthesis does on
    /// a 7-series part, over what [`Self::map`] asks:
    /// subtractions on the carry chain from [`VIVADO_MIN_SUBTRACT_CARRY_WIDTH`]
    /// bits, orderings between two signals from
    /// [`VIVADO_MIN_ORDERING_CARRY_WIDTH`] and equalities between two from
    /// [`VIVADO_MIN_EQUALITY_CARRY_WIDTH`], each chain's carry in and out
    /// on the `CARRY4`'s own pins, and a sum of three terms on one chain
    /// (`primitives::MapOptions::ternary_adders`); a flip-flop read by more
    /// tables than Vivado leaves on one copied (`xray::replicate_wide_fanout`);
    /// a register's hold lifted through the net
    /// it is behind, and what it loads with its enable low read as a
    /// don't-care (`synth::SynthOptions::register_loads`); a `case` as a tree
    /// of multiplexers over what it compares
    /// (`synth::techmap::MapOptions::case_trees`). Off by default,
    /// which is the netlist every build before had; `reticle fpga` turns it
    /// on for the 7 series unless `--synthesis legacy` asks for that netlist.
    pub vivado_synthesis: bool,
}

/// The narrowest subtraction [`FpgaOptions::vivado_synthesis`] puts on the
/// carry chain. Vivado 2026.1's synthesis, asked of a registered `a - b` at
/// each width (`synth_design -mode out_of_context`, `xc7a100tftg256-3`):
/// tables at 3 to 5 bits, a chain at 6 and above. Measured;
/// docs/fpga-vivado-parity.md, "Synthesis against Vivado's".
pub const VIVADO_MIN_SUBTRACT_CARRY_WIDTH: u32 = 6;

/// The narrowest ordering (`a < b` and the rest, neither operand a constant)
/// [`FpgaOptions::vivado_synthesis`] puts on the carry chain. Vivado, asked
/// the same way: tables at 3 to 6 bits, a chain of two-bit lanes at 7 and
/// above, and against a constant tables at every width. Measured, as above.
pub const VIVADO_MIN_ORDERING_CARRY_WIDTH: u32 = 7;

/// The narrowest equality between two signals (`a == b`, `a != b`)
/// [`FpgaOptions::vivado_synthesis`] compares on the carry chain, three bits a
/// lane. Vivado, asked the same way: tables at 3 to 8 bits, a chain at 9 to
/// 12, 16, 24 and 32, and against a constant tables at every width.
/// Measured, as above.
pub const VIVADO_MIN_EQUALITY_CARRY_WIDTH: u32 = 9;

/// The bit pairs a lane of an equality on the chain takes under
/// [`FpgaOptions::vivado_synthesis`]: three, a table's six inputs, as Vivado's
/// lanes take, with the chain's constant generate tied to the slice's bypass
/// input as Vivado ties it (`xray::CarryOptions::generates_on_the_bypass`).
///
/// It was two while this flow took a constant generate from a table's `O5`,
/// which a lane of six inputs leaves no room for: a lane of three was then its
/// table and a buffer table in front of the `CARRY4`, and two left the lane's
/// table four inputs and the generate on its own `O5`
/// (`xray::CarryOptions::generates_on_their_tables`), Vivado's depth for a
/// third more lanes and `CARRY4`s (`docs/fpga-vivado-parity.md`, "A ground on
/// the bypass input"). A caller's narrower lanes are kept.
pub const VIVADO_COMPARE_LANE_BITS: u32 = 3;

#[cfg(feature = "synth")]
impl Default for FpgaOptions {
    fn default() -> Self {
        FpgaOptions {
            synth: crate::synth::SynthOptions::default(),
            map: super::primitives::MapOptions::default(),
            lut_size: None,
            area_passes: 2,
            device_cells: true,
            flatten: true,
            verify_mapping: None,
            wide_muxes: true,
            srl_min_length: super::srl::DEFAULT_MIN_LENGTH,
            vivado_synthesis: false,
        }
    }
}

/// What [`synthesize_for`] did, from the primitives it inferred down to
/// the cell counts of the finished netlist.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FlowReport {
    /// The device the design was mapped for.
    pub device: String,
    /// How many instances flattening inlined into the module; zero for a
    /// module that was flat already.
    pub inlined: usize,
    /// What primitive mapping did (block RAM, DSP, carry, IO, clocks).
    pub primitives: super::primitives::MapReport,
    /// What the rewrite to device cells did.
    pub device_cells: CellMapReport,
    /// How many LUTs the technology mapper produced.
    pub luts: usize,
    /// The depth of the mapped logic, in LUTs.
    pub lut_depth: u32,
    /// The `MUXF7`s and `MUXF8`s the mapper chose, and the tables they
    /// saved over the same logic mapped without them.
    pub wide_muxes: (usize, usize, usize),
    /// Every cell type in the finished module with how many there are,
    /// sorted by type. A type starting with `$` is a generic cell the
    /// flow could not map, which is what [`check_nextpnr_json`] reports.
    pub netlist: Vec<(String, usize)>,
    /// The verdict of the mapping equivalence check, when
    /// [`FpgaOptions::verify_mapping`] asked for one.
    pub mapping: Option<crate::synth::techmap::MapEquivalence>,
    /// What [`super::srl::extract`] made of the flip-flops.
    pub shift_registers: super::srl::SrlReport,
    /// The flip-flops copied for their fanout, as Vivado's synthesis copies
    /// them ([`super::xray::replicate_wide_fanout`]), under
    /// [`FpgaOptions::vivado_synthesis`] on the 7 series.
    pub replicated: super::xray::Replication,
}

impl FlowReport {
    /// The number of cells of type `name` in the finished netlist.
    pub fn count(&self, name: &str) -> usize {
        self.netlist
            .iter()
            .find(|(cell, _)| cell == name)
            .map_or(0, |(_, n)| *n)
    }

    /// The total number of cells in the finished netlist.
    pub fn cells(&self) -> usize {
        self.netlist.iter().map(|(_, n)| *n).sum()
    }

    /// Renders the report as plain text: the primitive-mapping report,
    /// then the logic, then the netlist by cell type.
    pub fn to_text(&self) -> String {
        use std::fmt::Write as _;
        let mut out = String::new();
        if self.inlined > 0 {
            let _ = writeln!(out, "hierarchy:\n  {} instance(s) inlined", self.inlined);
        }
        out.push_str(&self.primitives.to_text());
        let _ = writeln!(
            out,
            "logic:\n  {} LUTs, depth {}",
            self.luts, self.lut_depth
        );
        let (f7, f8, saved) = self.wide_muxes;
        if f7 + f8 > 0 {
            let _ = writeln!(
                out,
                "  {f7} MUXF7 and {f8} MUXF8 saved {saved} LUT(s), wide multiplexers"
            );
        }
        if !self.netlist.is_empty() {
            out.push_str("netlist:\n");
            for (name, count) in &self.netlist {
                let _ = writeln!(out, "  {count} x {name}");
            }
        }
        let shift = &self.shift_registers;
        if shift.unread > 0 || shift.merged > 0 || shift.chains > 0 {
            let _ = writeln!(
                out,
                "shift registers:\n  {} from {} flip-flop(s) in {} chain(s), {} flip-flop(s) \
                 nothing read and {} that were copies gone",
                shift.shift_registers, shift.flip_flops, shift.chains, shift.unread, shift.merged
            );
        }
        let copied = &self.replicated;
        if copied.registers > 0 {
            let _ = writeln!(
                out,
                "fanout:\n  {} flip-flop(s) copied {} time(s), {} reader pin(s) moved to a copy",
                copied.registers, copied.copies, copied.moved
            );
        }
        if !self.device_cells.inverted.is_empty() {
            out.push_str("inverted:\n");
            for (net, pin) in &self.device_cells.inverted {
                let _ = writeln!(out, "  {net} -> the {pin} polarity the device has");
            }
        }
        if !self.device_cells.declined.is_empty() {
            out.push_str("unmapped:\n");
            for (cell, why) in &self.device_cells.declined {
                let _ = writeln!(out, "  {cell} ({why})");
            }
        }
        out
    }
}

/// Takes `module` from the IR all the way to a netlist of `device`'s
/// primitives, in place.
///
/// The five steps and the reason for their order are in the module docs.
/// Problems the user can do something about are reported through
/// `diags`; the returned [`FlowReport`] says what was mapped and what the
/// netlist ended up holding. Run [`check_nextpnr_json`] afterwards to
/// find out whether a place-and-route tool will take the result.
///
/// Only `module` is mapped, and first its whole hierarchy is inlined into
/// it ([`Design::flatten`], unless [`FpgaOptions::flatten`] is off), since
/// a place-and-route tool wants one flat netlist. Instances marked
/// `keep_hierarchy` and instances of black boxes stay instances. The
/// modules below are left in the design, unmapped, so every [`ModuleId`]
/// the caller holds stays valid; [`export_nextpnr`] writes only what
/// `module` still reaches.
///
/// # Errors
///
/// [`FlowError::NoSuchModule`] when the id does not belong to the design,
/// [`FlowError::UndefinedModule`] when an instance names a module neither
/// the design nor `device` declares, in which case the design is
/// untouched, [`FlowError::Hierarchy`] when the hierarchy cannot be flattened, in
/// which case the design is untouched, and [`FlowError::Synthesis`] when
/// generic synthesis rejected the design (an invalid IR, for instance),
/// in which case the design is left as synthesis left it. The errors are
/// in `diags`.
#[cfg(feature = "synth")]
pub fn synthesize_for(
    design: &mut Design,
    module: ModuleId,
    device: &Device,
    constraints: &Constraints,
    options: &FpgaOptions,
    diags: &mut Diagnostics,
) -> Result<FlowReport, FlowError> {
    use crate::synth::opt::Dce;
    use crate::synth::techmap::MapOptions as TechMapOptions;
    use crate::synth::{Pass, run as synth_run};

    if design.modules.get(module).is_none() {
        return Err(FlowError::NoSuchModule);
    }
    let mut report = FlowReport {
        device: device.name.clone(),
        ..FlowReport::default()
    };

    // Is the design whole? An instance of a module neither the design nor
    // the device declares is a hole: its outputs drive nothing, so every
    // reader of them would be reported further down, by the hundred, and
    // not one of those reports would name the cause. Refuse here, at the
    // instantiation, before anything is mapped.
    let mut primitives = device.primitive_names();
    primitives.extend(
        unresolved_names(design)
            .into_iter()
            .filter(|name| super::retarget(&device.family, name).is_some()),
    );
    let primitives: Vec<&str> = primitives;
    let supplier = format!("the device `{}`", device.name);
    if design.check_instance_targets(module, &primitives, &supplier, diags) > 0 {
        return Err(FlowError::UndefinedModule);
    }

    // 0. One flat netlist. Flattening replaces the module in place, so
    // its id, and every other id the caller holds, stays valid.
    if options.flatten {
        match design.flatten(module, &crate::ir::hier::FlattenOptions::default()) {
            Ok(flat) => report.inlined = flat.inlined_total,
            Err(mut problems) => {
                diags.append(&mut problems);
                return Err(FlowError::Hierarchy);
            }
        }
    }

    // 0b. A primitive the design instantiates by name — a `BUFGMUX`, an
    // `IBUFG` — is a black box until here; every later step wants a cell.
    if primitive_instances(design, module, device, diags) > 0 {
        return Err(FlowError::Instantiation);
    }

    // 1. Generic synthesis. Its own diagnostics decide whether the rest
    // of the flow is worth running at all, so they are collected apart
    // from whatever the caller already had.
    // Only what `module` still reaches is synthesised: after flattening,
    // the modules it inlined are dead copies, and synthesising them too
    // would cost time and report every one of their warnings twice.
    // Synthesis skips a black box, so the others are marked as one for
    // the duration and given back their flag afterwards.
    let skipped = unreachable_modules(design, module);
    for id in &skipped {
        design.modules[*id].blackbox = true;
    }
    let mut synth_diags = Diagnostics::new();
    // Vivado's reading of what a register loads (`opt::RegisterLoads`) is part
    // of synthesising as it does.
    let mut synth_options = options.synth.clone();
    if options.vivado_synthesis {
        synth_options.register_loads = true;
    }
    let _ = synth_run(design, &synth_options, &mut synth_diags);
    for id in &skipped {
        design.modules[*id].blackbox = false;
    }
    let refused = synth_diags.has_errors();
    diags.append(&mut synth_diags);
    if refused {
        return Err(FlowError::Synthesis);
    }

    // 2. What the device does in hard logic, while the shapes that say so
    // are still recognisable.
    super::techcells::shape_latches(&mut design.modules[module], device);
    // A register clocked by the complement of a net is one on that net's
    // other edge, before anything reads its clock: see `fold_clock_inverters`.
    if super::techcells::fold_clock_inverters(&mut design.modules[module], device) > 0 {
        let mut clean = Diagnostics::new();
        let _ = Dce.run(&mut design.modules[module], &mut clean);
        diags.append(&mut clean);
    }
    let mut map = options.map.clone();
    if options.vivado_synthesis {
        map.min_subtract_carry_width = map
            .min_subtract_carry_width
            .min(VIVADO_MIN_SUBTRACT_CARRY_WIDTH);
        map.min_magnitude_carry_width = map
            .min_magnitude_carry_width
            .min(VIVADO_MIN_ORDERING_CARRY_WIDTH);
        map.min_compare_carry_width = map
            .min_compare_carry_width
            .min(VIVADO_MIN_EQUALITY_CARRY_WIDTH);
        map.compare_any_on_the_chain = true;
        map.min_constant_ordering_lane_width = map
            .min_constant_ordering_lane_width
            .min(VIVADO_MIN_ORDERING_CARRY_WIDTH);
        map.carry_ends = true;
        map.compare_lane_bits = map.compare_lane_bits.min(VIVADO_COMPARE_LANE_BITS);
        map.vivado_adder_widths = true;
        map.ternary_adders = true;
    }
    report.primitives = super::primitives::map(design, module, device, constraints, &map, diags);
    // A reset the device's flip-flops have only the other way round is
    // inverted before the mapping, which takes the inverter into a table.
    if options.vivado_synthesis {
        super::techcells::flip_reset_polarities(&mut design.modules[module], device);
    }

    // 3. Everything else onto LUTs.
    let k = options.lut_size.unwrap_or(device.lut_size).clamp(2, 8);
    let mut techmap = TechMapOptions::lut(k);
    techmap.area_passes = options.area_passes;
    techmap.cuts.depth_priority = options.vivado_synthesis;
    techmap.cuts.duplicate_complements = options.vivado_synthesis;
    techmap.xor_balance = options.vivado_synthesis;
    techmap.late_hard_outputs = options.vivado_synthesis;
    techmap.case_trees = options.vivado_synthesis;
    techmap.wide_muxes = options.wide_muxes
        && options.device_cells
        && device.bel(super::device::BelRole::Mux7).is_some()
        && device.bel(super::device::BelRole::Mux8).is_some();
    let (stats, equivalence) = crate::synth::techmap::map_module_checked(
        &mut design.modules[module],
        &techmap,
        options.verify_mapping.as_ref(),
    );
    report.luts = stats.cells;
    report.lut_depth = stats.depth;
    report.wide_muxes = (stats.muxf7, stats.muxf8, stats.wide_saved);
    report.mapping = equivalence;

    // 4. Clean-up: the logic the mapper absorbed leaves dead cells and
    // nets behind.
    let mut clean = Diagnostics::new();
    let _ = Dce.run(&mut design.modules[module], &mut clean);
    diags.append(&mut clean);

    // 5. The family's own cell names and parameters.
    if options.device_cells {
        report.device_cells = super::techcells::map_cells(design, module, device, diags);
        // A configuration primitive nothing reads and that does nothing else,
        // which Vivado removes: before the flip-flops nothing reads go, so that
        // those it read go too. See `xray::sweep_unread_config`.
        if device.family == "xc7" {
            super::xray::sweep_unread_config(&mut design.modules[module]).map_err(|e| {
                diags.push(Diagnostic::error(e));
                FlowError::Synthesis
            })?;
        }
        // And a chain of them, while they are all primitives.
        report.shift_registers =
            super::srl::extract(design, module, device, constraints, options.srl_min_length)
                .map_err(|e| {
                    diags.push(Diagnostic::error(e));
                    FlowError::Synthesis
                })?;
        // A flip-flop read by more tables than Vivado's synthesis leaves on
        // one, copied as it copies it. See `xray::replicate_wide_fanout`.
        if options.vivado_synthesis && device.family == "xc7" {
            report.replicated = super::xray::replicate_wide_fanout(&mut design.modules[module])
                .map_err(|e| {
                    diags.push(Diagnostic::error(e));
                    FlowError::Synthesis
                })?;
        }
    }

    report.netlist = cell_types(design, module);

    // 5b. What the part's own rules refuse of its pads, before any time goes on
    // placing them, as Vivado's checks come before its placer.
    if device.family == "xc7" && xc7_pad_rules(design, module, device, constraints, diags) > 0 {
        return Err(FlowError::Instantiation);
    }

    // 6. Does it fit the *part number*? The fabric a backend loads later
    // describes a die, and a die may serve several part numbers with the
    // vendor covering less of it than is there — the LFE5U-12F is half an
    // LFE5U-25F and the two share one Project Trellis database — so the
    // placer finding a site is not the same question as the data sheet
    // having one. Here is the only place that asks the second question,
    // and it asks it of the mapped netlist because that is what a
    // utilisation figure is counted from.
    //
    // A warning and not an error: the sites are real, the build will use
    // them and it will very likely work. What nothing can do is place
    // inside the covered region, because no database says which region
    // that is. See `Device::over_specification`.
    let span = design.modules[module].span;
    for over in device.over_specification(&report.netlist) {
        diags.push(
            Diagnostic::warning(over.message())
                .with_code(super::device::OVER_SPECIFICATION)
                .with_span(span)
                .with_note(over.why_it_is_not_an_error()),
        );
    }
    Ok(report)
}

/// Every module name an instance of the design leaves unresolved.
#[cfg(feature = "synth")]
fn unresolved_names(design: &Design) -> Vec<&str> {
    let mut out = Vec::new();
    for (_, module) in design.modules.iter() {
        for (_, inst) in module.instances.iter() {
            if let crate::ir::ModuleRef::Unresolved(name) = &inst.module {
                out.push(name.as_str());
            }
        }
    }
    out
}

/// A latch or a shift register a design names, as what Vivado makes of it
/// ([`super::retarget`]): the primitive, its open pins tied, and its gate's or
/// clock's inversion and its power-up value as parameters.
///
/// A slice has no inverter on a latch's clear (`IS_CLR_INVERTED`) and one
/// bit for a whole slice on its gate, so the clear costs a lookup table and
/// is left to the design: it is refused here rather than ignored. So is a
/// latch whose enable is tied low or whose clear is tied high, or a shift
/// register whose enable is tied low, which holds a value forever: nothing in a
/// slice's bits says that, and nothing here would build it. An unused `GE` or
/// `CE` reads one and an unused `CLR` zero, which are the only constants that
/// cost nothing.
#[cfg(feature = "synth")]
fn retarget_cell(
    m: &mut crate::ir::Module,
    inst: &mut crate::ir::Instance,
    device: &Device,
    diags: &mut Diagnostics,
) -> bool {
    use crate::ir::{AttrValue, ModuleRef, Name};
    let ModuleRef::Unresolved(primitive) = &inst.module else {
        return true;
    };
    let primitive = primitive.as_str().to_owned();
    let Some(to) = super::retarget(&device.family, &primitive) else {
        return true;
    };
    let span = inst.span;
    let flag = |params: &crate::ir::Attrs, key: &str| {
        params
            .get(key)
            .and_then(AttrValue::as_int)
            .is_some_and(|v| v & 1 == 1)
    };
    let inverted_set_reset = ["IS_CLR_INVERTED", "IS_PRE_INVERTED"]
        .into_iter()
        .find(|key| flag(&inst.params, key));
    if let Some(key) = inverted_set_reset {
        diags.push(
            Diagnostic::error(format!(
                "`{}`: a slice has no inverter on a latch's set or reset, so `{key}` cannot be \
                 built",
                inst.name
            ))
            .with_span(span)
            .with_note("invert the signal in the design: it costs a lookup table either way"),
        );
        return false;
    }
    let inverted_by = if to.to.starts_with("LD") {
        "IS_G_INVERTED"
    } else {
        "IS_CLK_INVERTED"
    };
    let gate_inverted = flag(&inst.params, inverted_by) != to.gate_inverted;
    for (key, value) in [("GE", 1u64), ("CE", 1), ("CLR", 0), ("PRE", 0)] {
        let held = inst
            .connection(key)
            .and_then(|e| m.expr(e).as_const())
            .and_then(|c| c.to_u64());
        if held.is_some_and(|held| held != value) {
            diags.push(
                Diagnostic::error(format!(
                    "`{}`: a cell with `{key}` tied to {} never changes, and this flow has no \
                     bits for one",
                    inst.name,
                    1 - value
                ))
                .with_span(span),
            );
            return false;
        }
    }
    inst.module = ModuleRef::Unresolved(Name::new(to.to));
    inst.params.remove(inverted_by);
    inst.params.remove("IS_CLR_INVERTED");
    inst.params.remove("IS_PRE_INVERTED");
    if gate_inverted {
        inst.params.set(Name::new(inverted_by), 1i64);
    }
    if let Some(bel) = device.bels.iter().find(|b| b.name == to.to) {
        for (key, value) in &bel.params {
            if inst.params.get(key).is_none() {
                inst.params.set(Name::new(key.clone()), value.clone());
            }
        }
        // The pins the source primitive has not got, or left open, at the
        // level a slice reads with both use bits clear: the netlist then says
        // what the part does, and simulating it finds nothing undriven.
        for (role, value) in [
            ("en", crate::ir::Const::ones(1)),
            ("ce", crate::ir::Const::ones(1)),
            ("rst", crate::ir::Const::zero(1)),
        ] {
            let Some(port) = bel.port(role) else { continue };
            if inst.connection(port).is_none() {
                let e = super::primitives::const_expr(m, value, span);
                inst.connections.push((Name::new(port), e));
            }
        }
    }
    true
}

/// Vivado's rules for the pads of a 7-series bank (`xc7::pads`), over the IO
/// buffers mapping has made, and how many it refuses.
///
/// A pad with no ball is not asked about: nothing says which bank it is in, and
/// Vivado refuses it for that at the last step (`UCIO-1`), which is where this
/// flow differs, on purpose, by placing it.
#[cfg(feature = "synth")]
fn xc7_pad_rules(
    design: &Design,
    module: ModuleId,
    device: &Device,
    constraints: &Constraints,
    diags: &mut Diagnostics,
) -> usize {
    use super::xc7::pads::{Pad, Way, check_pads};
    let Some(m) = design.modules.get(module) else {
        return 0;
    };
    // A device file with one synthetic bank (`xc7a35t-cpg236`'s `io`) says
    // nothing of which pads share one, so there is nothing to ask.
    if device.io_banks.len() < 2 {
        return 0;
    }
    let mut pads = Vec::new();
    let mut mixed = 0usize;
    for (_, cell) in m.cells.iter() {
        let CellKind::Blackbox(primitive) = &cell.kind else {
            continue;
        };
        // Vivado takes the first ball's and says nothing of the second's. A
        // constraint it ignores is one to say something about.
        if let Some(second) = cell
            .attrs
            .get("io_pair_standard")
            .and_then(crate::ir::AttrValue::as_str)
        {
            mixed += 1;
            diags.push(
                Diagnostic::error(format!(
                    "`{}`: the balls of a differential pair have two IO standards, the second \
                     `{second}`",
                    cell.name
                ))
                .with_code(super::constraints::BANK_CONFLICT)
                .with_span(cell.span),
            );
        }
        if cell.attrs.get("pin").is_none() && cell.attrs.get("port").is_none() {
            continue;
        }
        let way = match primitive.as_str() {
            p if p.starts_with("IBUF") => Way::In,
            p if p.starts_with("IOBUF") => Way::InOut,
            p if p.starts_with("OBUF") => Way::Out,
            _ => continue,
        };
        let text = |key: &str| {
            cell.attrs
                .get(key)
                .and_then(crate::ir::AttrValue::as_str)
                .map(str::to_owned)
        };
        let flag = |key: &str| {
            cell.attrs
                .get(key)
                .and_then(crate::ir::AttrValue::as_int)
                .is_some_and(|v| v != 0)
        };
        let Some(ball) = text("pin") else { continue };
        let Some(pin) = device.pin(&ball) else {
            continue;
        };
        let Some(bank) = pin.bank.clone() else {
            continue;
        };
        pads.push(Pad {
            port: text("port").unwrap_or_else(|| cell.name.as_str().to_owned()),
            ball,
            bank: bank.trim_start_matches('b').to_owned(),
            vref_ball: pin.vref,
            standard: text("io_standard")
                .unwrap_or_else(|| "LVCMOS33".to_owned())
                .to_ascii_uppercase(),
            way,
            pair: flag("io_pair"),
            in_term: text("in_term")
                .map(|t| t.to_ascii_uppercase())
                .filter(|t| t != "NONE"),
            diff_term: flag("diff_term"),
            ibufdisable: (way == Way::In
                && cell.inputs.iter().any(|(port, e)| {
                    port.as_str() == "IBUFDISABLE" && m.expr(*e).as_const().is_none()
                }))
            .then_some(if primitive.as_str().contains("INTERMDISABLE") {
                "REQP-1965"
            } else {
                "REQP-1964"
            }),
            span: cell.span,
        });
    }
    let refusals = check_pads(&pads, &constraints.internal_vref);
    for refusal in &refusals {
        diags.push(
            Diagnostic::error(format!("[{}] {}", refusal.rule, refusal.message))
                .with_code(super::constraints::BANK_CONFLICT)
                .with_span(refusal.span),
        );
    }
    refusals.len() + mixed
}

/// Turns every instance of a device primitive left in `module` into a
/// cell of that primitive, and returns how many could not be.
///
/// A primitive a design names (`BUFGMUX mx (.I0(a), .I1(b), .S(s),
/// .O(o))`) elaborates to an instance of a module nothing declares, and
/// survives flattening as one, because nothing knows what is inside it.
/// Every step after this one works on cells — the netlist the placer
/// reads refuses an instance outright — so this is where it becomes the
/// [`CellKind::Blackbox`] cell mapping would have made.
///
/// A cell keeps its inputs apart from its outputs, and an instance does
/// not say which is which. The device does, for a primitive meant to be
/// instantiated: its `bel` line's `outputs` clause
/// ([`super::device::BelKind::outputs`]). An output wired to part of a
/// net gets a net of its own, assigned into that part.
///
/// An input or output IO buffer instantiated by name — `IBUF`, `IBUFG`,
/// `OBUF` — is a wire here: every port of the top gets its buffer from
/// [`super::map`] already, with the standard its constraint gives, and
/// a second buffer would sit in the fabric with no pad to reach.
#[cfg(feature = "synth")]
/// Turns an instance of `primitive` into a cell, reading a connection to one of
/// `output_ports` as an output and every other as an input. False, with a
/// diagnostic and `refused` counted, when an output is wired to something that
/// cannot be driven.
fn cell_from_instance(
    m: &mut crate::ir::Module,
    inst: &crate::ir::Instance,
    primitive: &crate::ir::Name,
    output_ports: &[String],
    refused: &mut usize,
    diags: &mut Diagnostics,
) -> bool {
    use crate::ir::{Assign, Attrs, Cell, ExprKind, Name, Net, NetKind};
    let mut inputs = Vec::new();
    let mut outputs = Vec::new();
    for (port, expr) in &inst.connections {
        if !output_ports.iter().any(|o| o == port.as_str()) {
            inputs.push((port.clone(), *expr));
            continue;
        }
        if let ExprKind::Net(net) = m.expr(*expr).kind {
            outputs.push((port.clone(), net));
            continue;
        }
        let Some(target) = crate::ir::hier::expr_to_lvalue(m, *expr) else {
            *refused += 1;
            diags.push(
                Diagnostic::error(format!(
                    "`{}`: output `{port}` of a `{primitive}` must be wired to a net",
                    inst.name
                ))
                .with_span(inst.span),
            );
            return false;
        };
        let ty = m.expr(*expr).ty.clone();
        let net = m.nets.push(Net {
            name: Name::new(format!("{}${port}", inst.name)),
            ty,
            kind: NetKind::Wire,
            attrs: Attrs::new(),
            span: inst.span,
        });
        let value = m.add_expr(crate::ir::Expr::new(
            ExprKind::Net(net),
            m.nets[net].ty.clone(),
            inst.span,
        ));
        m.assigns.push(Assign {
            target,
            value,
            delay: None,
            attrs: Attrs::new(),
            span: inst.span,
        });
        outputs.push((port.clone(), net));
    }
    m.cells.push(Cell {
        name: inst.name.clone(),
        kind: CellKind::Blackbox(primitive.clone()),
        inputs,
        outputs,
        params: inst.params.clone(),
        attrs: inst.attrs.clone(),
        span: inst.span,
    });
    true
}

/// A serialiser's connections, and the attributes [`serdes_connections`]
/// leaves on its cell.
type SerdesConnections = (
    Vec<(crate::ir::Name, crate::ir::ExprId)>,
    Vec<(&'static str, &'static str)>,
);

/// An `ISERDESE2`'s or `OSERDESE2`'s connections as the fabric takes them,
/// and what the bitstream needs to know of the ones taken away (`CLKB`'s
/// source, `CLKDIVP` in use), as attributes for the cell; or why Vivado, or
/// this flow, refuses it. See `xc7::serdes` for the rules.
///
/// `CLKB` of `~CLK` or `CLK`, or unconnected at a single data rate, is `CLK`'s
/// net on the pin: the site has no `CLKB` inverter, and Vivado routes the same
/// clock to both in every one of those (`iserdes_clocks`). `OCLKB` and
/// `CLKDIVP` are dropped: what Vivado writes depends on neither, and nothing in
/// the database reaches them. A cascade, feedback or delay pin takes a net
/// from the block it is wired to and nothing else.
fn serdes_connections(
    m: &crate::ir::Module,
    inst: &crate::ir::Instance,
    primitive: &str,
) -> Result<SerdesConnections, String> {
    use super::xc7::serdes::{self, Clkb};
    use crate::ir::{ExprKind, UnaryOp};
    let net = |port: &str| inst.connection(port).and_then(|e| m.expr(e).as_net());
    let constant = |port: &str| {
        inst.connection(port)
            .and_then(|e| m.expr(e).as_const())
            .map(|c| c.truth() == crate::logic::Bit::One)
    };
    let connected = |port: &str| inst.connection(port).is_some();
    let mut out = inst.connections.clone();
    let remove = |out: &mut Vec<(crate::ir::Name, crate::ir::ExprId)>, port: &str| {
        out.retain(|(p, _)| p.as_str() != port);
    };
    let no_constants = |ports: &[&str]| -> Result<(), String> {
        for port in ports {
            if constant(port).is_some() {
                return Err(format!(
                    "a constant on `{port}`, which takes its signal from the block it is wired                      to and nothing else"
                ));
            }
        }
        Ok(())
    };
    if primitive == "OSERDESE2" {
        let s = serdes::oserdes(&inst.params)?;
        no_constants(&["SHIFTIN1", "SHIFTIN2"])?;
        if connected("TBYTEOUT") || net("TBYTEIN").is_some() {
            return Err("`TBYTEIN` or `TBYTEOUT` in use, which was not measured".to_owned());
        }
        remove(&mut out, "TBYTEIN");
        // `PDRC-37`: what `T1` reads, if it is not routed, with no `TQ`.
        let t1 = match (connected("T1"), constant("T1")) {
            (false, _) => Some(false),
            (true, Some(value)) => Some(value),
            (true, None) => None,
        };
        if t1.map(|v| v != s.t_inverted[0]) == Some(true) && !connected("TQ") {
            return Err(
                "`T1` reads one with nothing on `TQ`, which holds the pad released; Vivado \
                 refuses it (PDRC-37)"
                    .to_owned(),
            );
        }
        return Ok((out, Vec::new()));
    }
    let s = serdes::iserdes(&inst.params)?;
    no_constants(&["D", "OFB", "SHIFTIN1", "SHIFTIN2"])?;
    // `DDLY` is reached from the delay beside the pad and from nothing else:
    // a signal of the fabric there is unroutable to Vivado (`ddly_no_delay`).
    // The delay may still be an instance here or a cell already.
    if let Some(ddly) = net("DDLY") {
        let is_delay = |module: &crate::ir::ModuleRef| matches!(module, crate::ir::ModuleRef::Unresolved(n) if n.as_str() == "IDELAYE2");
        // A delay of the fabric (`DELAY_SRC("DATAIN")`) is one too: Vivado
        // builds it beside the serialiser (`ddly_datain`), and so does this
        // flow since 2026-11-07, when the placer learned to put the two in one
        // tile (`place::find_relation`'s twins, `xray::idelay`'s
        // `delay_site_free`). It was refused here until then.
        let from_delay = m.instances.iter().any(|(_, i)| {
            is_delay(&i.module)
                && i.connection("DATAOUT").and_then(|e| m.expr(e).as_net()) == Some(ddly)
        }) || m.cells.iter().any(|(_, c)| {
            matches!(&c.kind, crate::ir::CellKind::Blackbox(n) if n.as_str() == "IDELAYE2")
                && c.output("DATAOUT") == Some(ddly)
        });
        if !from_delay {
            return Err(
                "`DDLY` from anything but an `IDELAYE2`'s `DATAOUT`, which is the one road to \
                 it; Vivado cannot route it either (Route 35-7)"
                    .to_owned(),
            );
        }
    } else if connected("DDLY") {
        return Err("a constant on `DDLY`, which takes its signal from a delay".to_owned());
    }
    // `CLKDIVP` reaches the pin on `CLKDIV`'s wire (`IOI_CLK0_<n>`): `CLKDIV`'s
    // own clock is built and writes nothing (`iserdes_clkdivp`), and another
    // is unroutable to Vivado (`iserdes_clkdivp_clk`).
    if connected("CLKDIVP") && constant("CLKDIVP").is_none() && net("CLKDIVP") != net("CLKDIV") {
        return Err(
            "`CLKDIVP` on another clock than `CLKDIV`, whose wire it shares; Vivado cannot \
             route it (Route 35-7)"
                .to_owned(),
        );
    }
    let mut marks = Vec::new();
    if net("CLKDIVP").is_some() {
        marks.push((serdes::CLKDIVP_ATTR, "1"));
    }
    remove(&mut out, "CLKDIVP");
    let Some(clk) = net("CLK") else {
        return Err("`CLK` must be a clock's net".to_owned());
    };
    // `OCLKB`: `OCLK`, `~OCLK` or nothing, which Vivado writes alike.
    if let Some(e) = inst.connection("OCLKB") {
        let oclk = net("OCLK");
        let fine = match &m.expr(e).kind {
            ExprKind::Unary {
                op: UnaryOp::Not,
                expr,
            } => oclk.is_some() && m.expr(*expr).as_net() == oclk,
            _ => oclk.is_some() && m.expr(e).as_net() == oclk,
        };
        if !fine {
            return Err("`OCLKB` other than `OCLK` or `~OCLK`, which was not measured".to_owned());
        }
    }
    remove(&mut out, "OCLKB");
    let clkb = match inst.connection("CLKB") {
        None => Clkb::Open,
        Some(e) => match &m.expr(e).kind {
            ExprKind::Unary {
                op: UnaryOp::Not,
                expr,
            } if m.expr(*expr).as_net() == Some(clk) => Clkb::Inverted,
            _ if m.expr(e).as_net() == Some(clk) => Clkb::Same,
            _ if m.expr(e).as_net().is_some() => Clkb::Other,
            _ => return Err("`CLKB` must be a clock's net, or `~CLK`".to_owned()),
        },
    };
    s.clock_inverter(clkb)?;
    if clkb != Clkb::Other {
        let Some(clk_expr) = inst.connection("CLK") else {
            return Err("`CLK` must be a clock's net".to_owned());
        };
        remove(&mut out, "CLKB");
        out.push((crate::ir::Name::new("CLKB"), clk_expr));
    }
    marks.push((serdes::CLKB_ATTR, clkb.name()));
    Ok((out, marks))
}

fn primitive_instances(
    design: &mut Design,
    module: ModuleId,
    device: &Device,
    diags: &mut Diagnostics,
) -> usize {
    use crate::ir::{Assign, Attrs, Cell, ExprKind, InstanceId, ModuleRef, Name, Net, NetKind};
    let Some(m) = design.modules.get_mut(module) else {
        return 0;
    };
    let mut refused = 0usize;
    // What the differential buffers said of each port they reached.
    #[derive(Default)]
    struct PairPort {
        low_power: Vec<(bool, crate::source::Span)>,
        second: Vec<(Option<u32>, crate::source::Span)>,
    }
    let mut pair_ports: std::collections::BTreeMap<crate::ir::NetId, PairPort> =
        std::collections::BTreeMap::new();
    let ids: Vec<InstanceId> = m.instances.iter().map(|(id, _)| id).collect();
    let mut done: Vec<InstanceId> = Vec::new();
    for id in ids {
        let mut inst = m.instances[id].clone();
        if !retarget_cell(m, &mut inst, device, diags) {
            refused += 1;
            continue;
        }
        let ModuleRef::Unresolved(primitive) = &inst.module else {
            continue;
        };
        // A block with a `dsp` line says which of its ports are outputs there.
        if let Some(shape) = device
            .dsps
            .iter()
            .find(|d| d.name == primitive.as_str() && !d.outputs.is_empty())
        {
            if !cell_from_instance(m, &inst, primitive, &shape.outputs, &mut refused, diags) {
                continue;
            }
            done.push(id);
            continue;
        }
        // A block RAM a design names is a cell too, when the device says which
        // of its ports are outputs: a `bram` line's `outputs`. A port the
        // device does not describe -- a `RAMB18E1`'s cascade -- may be tied
        // low and is then nothing; anything else on it would be dropped, so
        // it is refused, and so is error correction asked for by name. A
        // `RAMB36E1`'s cascade is built (`xray::bram`, `RAM_EXTENSION_<x>`).
        if let Some(bram) = device
            .block_rams
            .iter()
            .find(|b| b.name == primitive.as_str() && !b.outputs.is_empty())
        {
            if let Some(why) = named_block_ram_refusal(primitive.as_str(), &inst.params) {
                refused += 1;
                diags.push(
                    Diagnostic::error(format!("`{}`: {why}", inst.name))
                        .with_span(inst.span)
                        .with_note("this flow builds a block RAM without its error correction"),
                );
                continue;
            }
            let known: Vec<&str> = bram
                .port_map
                .iter()
                .flat_map(|port| port.signals.iter().map(|(_, name)| name.as_str()))
                .chain(bram.outputs.iter().map(String::as_str))
                .collect();
            let mut changed = inst.clone();
            changed.connections.clear();
            let mut unbuilt = false;
            for (port, expr) in &inst.connections {
                if known.contains(&port.as_str()) {
                    changed.connections.push((port.clone(), *expr));
                    continue;
                }
                if m.expr(*expr)
                    .as_const()
                    .is_some_and(|c| c.to_u64() == Some(0))
                {
                    continue;
                }
                unbuilt = true;
                refused += 1;
                diags.push(
                    Diagnostic::error(format!(
                        "`{}`: `{port}` of a `{primitive}` is not built here, and may only be \
                         tied low",
                        inst.name
                    ))
                    .with_span(inst.span),
                );
            }
            if unbuilt
                || !cell_from_instance(m, &changed, primitive, &bram.outputs, &mut refused, diags)
            {
                continue;
            }
            done.push(id);
            continue;
        }
        // A clock generator a design names, as an iCE40UP5K's
        // `SB_PLL40_CORE`: a cell, its outputs the ports its `pll` line
        // gives an output's role — the generated clocks (`out`, and `outb`,
        // `outglobal`, `outglobalb` where they exist), `lock`, a feedback
        // output. Only a line that says which output drives a global
        // network (`outglobal`) is read this way, which is the one family a
        // backend places one for; the others' instances stay what they were.
        if !device.bels.iter().any(|b| b.name == primitive.as_str())
            && let Some(pll) = device
                .clock_resources
                .plls
                .iter()
                .find(|p| p.name == primitive.as_str())
            && pll.ports.iter().any(|(role, _)| role == "outglobal")
        {
            let outputs: Vec<String> = pll
                .ports
                .iter()
                .filter(|(role, _)| role.starts_with("out") || role == "lock" || role == "fbout")
                .map(|(_, port)| port.clone())
                .collect();
            if !cell_from_instance(m, &inst, primitive, &outputs, &mut refused, diags) {
                continue;
            }
            done.push(id);
            continue;
        }
        let Some(bel) = device.bels.iter().find(|b| b.name == primitive.as_str()) else {
            continue;
        };
        // A bidirectional pair by name (`IOBUFDS`) as well: the plain `IOBUF`
        // is a module of the cell library, and its tristate is mapping's.
        let bidirectional = bel.io_dirs.as_slice() == ["inout"]
            && (bel.port("pad_n").is_some() || bel.port("ibufdisable").is_some());
        let pass_through = bel.role == super::device::BelRole::Io
            && (matches!(bel.io_dirs.as_slice(), [d] if d == "in" || d == "out") || bidirectional);
        if pass_through {
            let input = bel.io_dirs[0] == "in";
            let (from, to) = match (bel.port("pad"), bel.port("din"), bel.port("dout")) {
                (Some(pad), Some(din), _) if input => (pad, din),
                (Some(pad), _, Some(dout)) => (dout, pad),
                _ => continue,
            };
            // A differential buffer: its second ball is the pair's slave,
            // which the buffer on the first configures, so that port gets
            // no buffer of its own. What the instance said of its receiver
            // rides on the first port's net to the buffer built there.
            if let Some(pad_n) = bel.port("pad_n") {
                // A ball is a port, or one bit of a vector port (`ADC_DP[i]`
                // from a `generate` loop): the net and, for a bit, which.
                let port_net = |m: &crate::ir::Module, name: &str| {
                    let e = inst.connection(name)?;
                    let (net, bit) = match &m.expr(e).kind {
                        ExprKind::Net(net) => (*net, None),
                        ExprKind::Slice { base, hi, lo } if hi == lo => {
                            (m.expr(*base).as_net()?, Some(*lo))
                        }
                        ExprKind::Index { base, index } => {
                            let bit = m.expr(*index).as_const()?.to_u64()?;
                            (m.expr(*base).as_net()?, Some(u32::try_from(bit).ok()?))
                        }
                        _ => return None,
                    };
                    m.ports.iter().any(|p| p.net == net).then_some((net, bit))
                };
                let (Some((p, p_bit)), Some((n, n_bit))) = (
                    port_net(m, bel.port("pad").unwrap_or("")),
                    port_net(m, pad_n),
                ) else {
                    refused += 1;
                    diags.push(
                        Diagnostic::error(format!(
                            "`{}`: both balls of a `{primitive}` must be ports of the top module",
                            inst.name
                        ))
                        .with_span(inst.span)
                        .with_note(
                            "a differential pair is two package pins, and only a port reaches one",
                        ),
                    );
                    continue;
                };
                let text = |key: &str| {
                    inst.params
                        .get(key)
                        .and_then(crate::ir::AttrValue::as_str)
                        .map(str::to_ascii_uppercase)
                };
                // A buffer is configured per port, so what is said of one
                // bit is said of the whole vector: every pair on it must
                // say the same, and every bit of the second port must be
                // the second ball of some pair.
                let low_power = !(input && text("IBUF_LOW_PWR").as_deref() == Some("FALSE"));
                pair_ports
                    .entry(p)
                    .or_default()
                    .low_power
                    .push((low_power, inst.span));
                let n_port = pair_ports.entry(n).or_default();
                n_port.second.push((n_bit, inst.span));
                if !low_power {
                    m.nets[p].attrs.set("ibuf_low_pwr", 0i64);
                }
                if input && text("DIFF_TERM").as_deref() == Some("TRUE") {
                    m.nets[p].attrs.set("diff_term", 1i64);
                }
                m.nets[n].attrs.set("io_differential_n", 1i64);
                let n_name = m.nets[n].name.as_str().to_owned();
                m.nets[p].attrs.set("io_pair_n", n_name);
                // A `DIFF_OUT` buffer's `OB`, which Vivado reads off the
                // pair's `_N` half through that half's own `ILOGIC`
                // (`buf_ibufds_diff_out_*`): a second output of the buffer
                // mapping builds on the first port, carried there on a kept
                // net the port names, bit by bit.
                if bel.port("din_n").is_some() {
                    m.nets[p]
                        .attrs
                        .set("io_buffer", primitive.as_str().to_owned());
                }
                if let Some(ob) = bel.port("din_n").and_then(|port| inst.connection(port)) {
                    let Some(target) = crate::ir::hier::expr_to_lvalue(m, ob) else {
                        refused += 1;
                        diags.push(
                            Diagnostic::error(format!(
                                "`{}`: the `OB` of a `{primitive}` must be wired to a net",
                                inst.name
                            ))
                            .with_span(inst.span),
                        );
                        continue;
                    };
                    let ty = m.expr(ob).ty.clone();
                    let mut keep = Attrs::new();
                    keep.set("keep", 1i64);
                    let name = format!("{}$ob", inst.name);
                    let net = m.nets.push(Net {
                        name: Name::new(name.clone()),
                        ty,
                        kind: NetKind::Wire,
                        attrs: keep,
                        span: inst.span,
                    });
                    let value = m.add_expr(crate::ir::Expr::new(
                        ExprKind::Net(net),
                        m.nets[net].ty.clone(),
                        inst.span,
                    ));
                    m.assigns.push(Assign {
                        target,
                        value,
                        delay: None,
                        attrs: Attrs::new(),
                        span: inst.span,
                    });
                    m.nets[p]
                        .attrs
                        .set(format!("io_diff_out{}", p_bit.unwrap_or(0)), name);
                }
                // An `IOBUFDS_DIFF_OUT`'s `TS` reaches nothing: Vivado drives
                // both halves from `TM` and leaves `TS` unrouted, but a pad it
                // comes from still counts as read (`buf_iobufds_diff_out_*`).
                if bel.port("din_n").is_some()
                    && let Some(ts) = inst.connection("TS")
                    && let Some(net) = m.expr(ts).as_net()
                    && m.ports.iter().any(|port| port.net == net)
                {
                    m.nets[net].attrs.set("io_read", 1i64);
                }
            }
            // What an instance says of its pad, which a constraint outranks.
            let pad_net = inst
                .connection(bel.port("pad").unwrap_or(""))
                .and_then(|e| match &m.expr(e).kind {
                    ExprKind::Net(net) => Some(*net),
                    ExprKind::Slice { base, .. } | ExprKind::Index { base, .. } => {
                        m.expr(*base).as_net()
                    }
                    _ => None,
                })
                .filter(|net| m.ports.iter().any(|p| p.net == *net));
            if let Some(net) = pad_net {
                let text = |key: &str| {
                    inst.params
                        .get(key)
                        .and_then(crate::ir::AttrValue::as_str)
                        .map(str::to_ascii_uppercase)
                };
                if let Some(standard) = text("IOSTANDARD").filter(|s| s != "DEFAULT") {
                    m.nets[net].attrs.set("io_standard", standard);
                }
                if input && text("IBUF_LOW_PWR").as_deref() == Some("FALSE") {
                    m.nets[net].attrs.set("ibuf_low_pwr", 0i64);
                }
                if !input {
                    if let Some(drive) = inst
                        .params
                        .get("DRIVE")
                        .and_then(crate::ir::AttrValue::as_int)
                    {
                        m.nets[net].attrs.set("drive", drive);
                    }
                    if let Some(slew) = text("SLEW") {
                        m.nets[net].attrs.set("slew", slew);
                    }
                }
            }
            // A receiver's disables are pins of the pad's own buffer, which
            // mapping builds: each rides to it on a kept net the port names,
            // and the buffer is this one rather than the plain `IBUF`.
            let mut carried = 0usize;
            for (role, key) in [
                ("ibufdisable", "io_ibufdisable"),
                ("intermdisable", "io_intermdisable"),
            ] {
                let (Some(port), Some(pad)) = (bel.port(role), bel.port("pad")) else {
                    continue;
                };
                let Some(value) = inst.connection(port) else {
                    continue;
                };
                let Some(pad_net) = inst
                    .connection(pad)
                    .and_then(|e| crate::ir::hier::expr_to_lvalue(m, e))
                    .and_then(|lv| lv.nets().first().copied())
                    .filter(|net| m.ports.iter().any(|p| p.net == *net))
                else {
                    continue;
                };
                // Tied: low is not in use, and high is a pin left unrouted,
                // which reads a one, with its feature set (`buf_ibufdisable_tied*`).
                if let Some(c) = m.expr(value).as_const() {
                    if c.truth() == crate::logic::Bit::One {
                        m.nets[pad_net].attrs.set(format!("{key}_one"), 1i64);
                    }
                    m.nets[pad_net]
                        .attrs
                        .set("io_buffer", primitive.as_str().to_owned());
                    continue;
                }
                let ty = m.expr(value).ty.clone();
                let mut keep = Attrs::new();
                keep.set("keep", 1i64);
                let name = format!("{}${role}", inst.name);
                let net = m.nets.push(Net {
                    name: Name::new(name.clone()),
                    ty,
                    kind: NetKind::Wire,
                    attrs: keep,
                    span: inst.span,
                });
                m.assigns.push(Assign {
                    target: crate::ir::Lvalue::Net(net),
                    value,
                    delay: None,
                    attrs: Attrs::new(),
                    span: inst.span,
                });
                m.nets[pad_net].attrs.set(key, name);
                m.nets[pad_net]
                    .attrs
                    .set("io_buffer", primitive.as_str().to_owned());
                carried += 1;
            }
            let _ = carried;
            let (Some(value), Some(target)) = (inst.connection(from), inst.connection(to)) else {
                done.push(id);
                continue;
            };
            // A buffer with a tristate (`OBUFT`, `OBUFTDS`, `IOBUFDS`) is the
            // tristate it describes, which mapping takes over as it takes
            // `assign pad = t ? 1'bz : d`: so its `T` is honoured. It was
            // dropped until this, and an `OBUFT` drove its pad whatever `T` said.
            if let Some((enable_port, active_low)) = bel.enable_port()
                && let Some(enable) = inst.connection(enable_port)
            {
                let Some(pad_lvalue) = crate::ir::hier::expr_to_lvalue(m, target) else {
                    refused += 1;
                    diags.push(
                        Diagnostic::error(format!(
                            "`{}`: the `{to}` of a `{primitive}` must be wired to a port",
                            inst.name
                        ))
                        .with_span(inst.span),
                    );
                    continue;
                };
                let width = m.expr(target).ty.clone();
                let enable = if active_low {
                    let ty = m.expr(enable).ty.clone();
                    m.add_expr(crate::ir::Expr::new(
                        ExprKind::Unary {
                            op: crate::ir::UnaryOp::Not,
                            expr: enable,
                        },
                        ty,
                        inst.span,
                    ))
                } else {
                    enable
                };
                let out = m.nets.push(Net {
                    name: Name::new(format!("{}$tri", inst.name)),
                    ty: width.clone(),
                    kind: NetKind::Wire,
                    attrs: Attrs::new(),
                    span: inst.span,
                });
                m.cells.push(Cell {
                    name: inst.name.clone(),
                    kind: CellKind::Tristate,
                    inputs: vec![(Name::new("a"), value), (Name::new("en"), enable)],
                    outputs: vec![(Name::new("y"), out)],
                    params: Attrs::new(),
                    attrs: Attrs::new(),
                    span: inst.span,
                });
                let driven = m.add_expr(crate::ir::Expr::new(ExprKind::Net(out), width, inst.span));
                m.assigns.push(Assign {
                    target: pad_lvalue,
                    value: driven,
                    delay: None,
                    attrs: Attrs::new(),
                    span: inst.span,
                });
                // What a bidirectional one reads back is what is on the pad.
                if let Some(read) = bel.port("din").and_then(|p| inst.connection(p))
                    && bidirectional
                {
                    let Some(read) = crate::ir::hier::expr_to_lvalue(m, read) else {
                        refused += 1;
                        diags.push(
                            Diagnostic::error(format!(
                                "`{}`: the `O` of a `{primitive}` must be wired to a net",
                                inst.name
                            ))
                            .with_span(inst.span),
                        );
                        continue;
                    };
                    m.assigns.push(Assign {
                        target: read,
                        value: target,
                        delay: None,
                        attrs: Attrs::new(),
                        span: inst.span,
                    });
                }
                done.push(id);
                continue;
            }
            let Some(target) = crate::ir::hier::expr_to_lvalue(m, target) else {
                refused += 1;
                diags.push(
                    Diagnostic::error(format!(
                        "`{}`: the `{to}` of a `{primitive}` must be wired to a net",
                        inst.name
                    ))
                    .with_span(inst.span),
                );
                continue;
            };
            m.assigns.push(Assign {
                target,
                value,
                delay: None,
                attrs: Attrs::new(),
                span: inst.span,
            });
            done.push(id);
            continue;
        }
        // A pull on a pad, instantiated as a cell (`PULLUP p (.O(pad))`):
        // the pad's buffer takes it, as it takes `set_io -pullup yes`. The
        // whole port is pulled, since a buffer is configured per port.
        if bel.role == super::device::BelRole::Other
            && let pull @ ("PULLUP" | "PULLDOWN" | "KEEPER") = primitive.as_str()
        {
            let port = inst.connection("O").and_then(|e| {
                crate::ir::hier::expr_to_lvalue(m, e).and_then(|lv| lv.nets().first().copied())
            });
            match port.filter(|net| m.ports.iter().any(|p| p.net == *net)) {
                Some(net) => {
                    let key = match pull {
                        "PULLUP" => "pullup",
                        "PULLDOWN" => "pulldown",
                        _ => "keeper",
                    };
                    m.nets[net].attrs.set(key, 1i64);
                    // A cell, not a constraint: Vivado treats the two apart
                    // on a pad nothing else uses. See `primitives::io_buffer`.
                    m.nets[net].attrs.set("pull_cell", 1i64);
                    done.push(id);
                }
                None => {
                    refused += 1;
                    diags.push(
                        Diagnostic::error(format!(
                            "`{}`: a `{pull}` pulls a pad, so its `O` must be wired to a port \
                             of the top module",
                            inst.name
                        ))
                        .with_span(inst.span),
                    );
                }
            }
            continue;
        }
        // A `CAPTUREE2` is a primitive with no output at all, and is
        // instantiated by name all the same; so is a hard block the device
        // gives a site of its own and no output, an iCE40's `SB_WARMBOOT`.
        let outputless = bel.role == super::device::BelRole::Capture
            || (bel.role == super::device::BelRole::Other && bel.site.is_some());
        if bel.outputs.is_empty() && !outputless {
            refused += 1;
            diags.push(
                Diagnostic::error(format!(
                    "`{}` instantiates `{primitive}`, which `{}` provides only through mapping",
                    inst.name, device.name
                ))
                .with_span(inst.span)
                .with_note(
                    "the device does not record which of its ports are outputs, so the instance \
                     cannot become a cell; describe the logic and let mapping infer it",
                ),
            );
            continue;
        }
        // An `IDDR_2CLK`'s `CB`: its pin inverts what it is given, so `~C`
        // is `C` on the pin, and `C` itself is refused unless one of the two
        // parameters inverts it (`REQP-76`). Vivado wrote exactly those three
        // (`iddr_2clk_sweep`); a second clock on `CB` is routed as it is, and
        // one inverted by its parameter was not measured.
        // A set and a reset both in use, which Vivado refuses before placing
        // anything (`REQP-77`, `REQP-129`), as this does.
        if let rule @ ("REQP-77" | "REQP-129") = match primitive.as_str() {
            "IDDR" | "IDDR_2CLK" => "REQP-77",
            "ODDR" => "REQP-129",
            _ => "",
        } {
            let active = |port: &str| {
                inst.connection(port).is_some_and(|e| {
                    m.expr(e)
                        .as_const()
                        .is_none_or(|c| c.truth() != crate::logic::Bit::Zero)
                })
            };
            if active("R") && active("S") {
                refused += 1;
                diags.push(
                    Diagnostic::error(format!(
                        "`{}`: both a set and a reset in use, which Vivado refuses too ({rule})",
                        inst.name
                    ))
                    .with_span(inst.span),
                );
                continue;
            }
        }
        let mut connections = inst.connections.clone();
        if primitive.as_str() == "IDDR_2CLK"
            && let (Some(c), Some(cb)) = (inst.connection("C"), inst.connection("CB"))
        {
            let flag = |name: &str| {
                inst.params
                    .get(name)
                    .and_then(crate::ir::AttrValue::as_int)
                    .is_some_and(|v| v != 0)
            };
            let c_net = m.expr(c).as_net();
            let not_c = match &m.expr(cb).kind {
                ExprKind::Unary {
                    op: crate::ir::UnaryOp::Not,
                    expr,
                } => m.expr(*expr).as_net().is_some() && m.expr(*expr).as_net() == c_net,
                _ => false,
            };
            let same = c_net.is_some() && m.expr(cb).as_net() == c_net;
            // `~C`, uninverted otherwise, or `C` with one of the two inverting it.
            let fine = (not_c && flag("IS_CB_INVERTED") == flag("IS_C_INVERTED"))
                || (same && flag("IS_CB_INVERTED") != flag("IS_C_INVERTED"));
            let refusal = if fine {
                None
            } else if not_c || same {
                Some(
                    "`C` and `CB` are one clock with one inversion, which Vivado refuses (REQP-76)",
                )
            } else if flag("IS_CB_INVERTED") {
                Some("`IS_CB_INVERTED` on a second clock, which was not measured")
            } else {
                None
            };
            if let Some(why) = refusal {
                refused += 1;
                diags.push(
                    Diagnostic::error(format!("`{}`: {why}", inst.name)).with_span(inst.span),
                );
                continue;
            }
            if not_c || same {
                for (port, expr) in &mut connections {
                    if port.as_str() == "CB" {
                        *expr = c;
                    }
                }
            }
        }
        let mut changed = inst.clone();
        if matches!(primitive.as_str(), "ISERDESE2" | "OSERDESE2") {
            match serdes_connections(m, &inst, primitive.as_str()) {
                Ok((rewritten, marks)) => {
                    connections = rewritten;
                    for (key, value) in marks {
                        changed.attrs.set(key, value.to_owned());
                    }
                }
                Err(why) => {
                    refused += 1;
                    diags.push(
                        Diagnostic::error(format!("`{}`: {why}", inst.name)).with_span(inst.span),
                    );
                    continue;
                }
            }
        }
        // A FIFO's output register's enable and reset with `EN_SYN` false,
        // which UG473 says only work with `EN_SYN` true and `DO_REG` 1 and
        // Vivado's design rule refuses connected (`REQP-35`, `REQP-36`). Its own
        // flow takes `REGCE` off the cell and ties `RSTREG` low (`opt_design`
        // on the `FIFO18E1` probe, 2026-11-19), so this does too, before
        // anything routes them.
        if matches!(primitive.as_str(), "FIFO18E1" | "FIFO36E1") {
            let sync = changed.params.get("EN_SYN").is_some_and(|v| {
                v.as_str().is_some_and(|s| s.eq_ignore_ascii_case("TRUE"))
                    || v.as_int().is_some_and(|i| i != 0)
            });
            // Tied to the level that does not reset: a one where the pin is
            // inverted (`f18_inv_async`, which Vivado holds with a one).
            let inverted = changed
                .params
                .get("IS_RSTREG_INVERTED")
                .and_then(|v| v.as_int())
                .is_some_and(|v| v != 0);
            if !sync {
                connections.retain(|(port, _)| port.as_str() != "REGCE");
                let idle = if inverted {
                    crate::ir::Const::ones(1)
                } else {
                    crate::ir::Const::zero(1)
                };
                let idle = super::primitives::const_expr(m, idle, inst.span);
                for (port, expr) in &mut connections {
                    if port.as_str() == "RSTREG" {
                        *expr = idle;
                    }
                }
            }
        }
        changed.connections = connections;
        if !cell_from_instance(m, &changed, primitive, &bel.outputs, &mut refused, diags) {
            continue;
        }
        // A write clock inverted by a parameter is the cell's `_1` where the
        // device has one, and a dual-port distributed RAM nothing reads the
        // second port of is the single-port one: see `distributed_ram_cell`.
        let last = m.cells.iter().map(|(id, _)| id).next_back();
        if let Some(id) = last {
            distributed_ram_cell(&mut m.cells[id], device);
        }
        done.push(id);
    }
    for (net, port) in &pair_ports {
        let name = m.nets[*net].name.as_str();
        if let Some(&(_, span)) = port
            .low_power
            .iter()
            .find(|(lp, _)| *lp != port.low_power[0].0)
        {
            refused += 1;
            diags.push(
                Diagnostic::error(format!(
                    "the bits of `{name}` disagree about `IBUF_LOW_PWR`, and a port's receivers \
                     are configured together"
                ))
                .with_span(span),
            );
        }
        let Some(&(_, span)) = port.second.first() else {
            continue;
        };
        if !port.low_power.is_empty() {
            refused += 1;
            diags.push(
                Diagnostic::error(format!(
                    "`{name}` is the first ball of one differential pair and the second of another"
                ))
                .with_span(span),
            );
            continue;
        }
        let width = m.nets[*net].ty.width().unwrap_or(1);
        let whole = port.second.iter().any(|(bit, _)| bit.is_none());
        let covered: std::collections::BTreeSet<u32> =
            port.second.iter().filter_map(|(bit, _)| *bit).collect();
        if !whole && covered.len() != width as usize {
            refused += 1;
            diags.push(
                Diagnostic::error(format!(
                    "only {} of the {width} bit(s) of `{name}` are the second ball of a \
                     differential pair",
                    covered.len()
                ))
                .with_span(span)
                .with_note(
                    "the second ball gets no buffer of its own, and that is decided per port: \
                     put the other bits on a port of their own",
                ),
            );
        }
    }
    if !done.is_empty() {
        m.instances.retain(|id, _| !done.contains(&id));
    }
    refused
}

/// The modules that are not black boxes and that `module` does not reach
/// through its instances, in id order.
#[cfg(feature = "synth")]
/// A distributed RAM cell as the device has it, rewritten in place: a write
/// clock inverted by a parameter is the cell's `_1` where the device has one
/// (the slice's `CLKINV` is shared with its flip-flops, and the placer reads
/// an edge off the name, `place::slice_mode`), and a dual-port one whose
/// second port nothing reads is the single-port one, as Vivado builds it
/// (`testdata/fpga/vivado/lutram/`'s `ram64x1d_spo` is a `RAM64X1S`): one
/// table, not two.
fn distributed_ram_cell(cell: &mut crate::ir::Cell, device: &Device) {
    use crate::ir::Name;
    let CellKind::Blackbox(primitive) = &cell.kind else {
        return;
    };
    let mut primitive = primitive.clone();
    let inverted = cell
        .params
        .get("IS_WCLK_INVERTED")
        .is_some_and(|v| super::bitstream::param_bit(Some(v), 0));
    let falling = format!("{primitive}_1");
    if inverted && device.bels.iter().any(|b| b.name == falling) {
        cell.params.remove("IS_WCLK_INVERTED");
        primitive = Name::new(falling);
    }
    if let Some(single) = single_port_of(primitive.as_str())
        && !cell.outputs.iter().any(|(port, _)| port.as_str() == "DPO")
        && device.bels.iter().any(|b| b.name == single)
    {
        cell.inputs
            .retain(|(port, _)| !port.as_str().starts_with("DPRA"));
        for (port, _) in &mut cell.outputs {
            if port.as_str() == "SPO" {
                *port = Name::new("O");
            }
        }
        primitive = Name::new(single);
    }
    cell.kind = CellKind::Blackbox(primitive);
}

/// Why a block RAM named with these parameters is not built here, or `None`:
/// error correction (`EN_ECC_READ` or `EN_ECC_WRITE`) is not. A cascade
/// (`RAM_EXTENSION_<x>`) is, and its widths are checked where its features are
/// written (`xray::bram`).
fn named_block_ram_refusal(primitive: &str, params: &crate::ir::Attrs) -> Option<String> {
    let text = |key: &str| {
        params
            .get(key)
            .and_then(crate::ir::AttrValue::as_str)
            .map(str::to_ascii_uppercase)
    };
    for key in ["EN_ECC_READ", "EN_ECC_WRITE"] {
        if text(key).as_deref() == Some("TRUE") {
            return Some(format!(
                "`{key}(\"TRUE\")`: a `{primitive}`'s error correction is not built here"
            ));
        }
    }
    None
}

/// The single-port distributed RAM a dual-port one is with `DPO` unread.
fn single_port_of(primitive: &str) -> Option<String> {
    let (base, edge) = match primitive.strip_suffix("_1") {
        Some(base) => (base, "_1"),
        None => (primitive, ""),
    };
    let single = match base {
        "RAM32X1D" => "RAM32X1S",
        "RAM64X1D" => "RAM64X1S",
        _ => return None,
    };
    Some(format!("{single}{edge}"))
}

fn unreachable_modules(design: &Design, module: ModuleId) -> Vec<ModuleId> {
    let mut reached = vec![false; design.modules.len()];
    let mut stack = vec![module];
    while let Some(id) = stack.pop() {
        match reached.get_mut(id.index()) {
            Some(mark) if !*mark => *mark = true,
            _ => continue,
        }
        stack.extend(design.children(id));
    }
    design
        .modules
        .iter()
        .filter(|(id, m)| !m.blackbox && !reached.get(id.index()).copied().unwrap_or(true))
        .map(|(id, _)| id)
        .collect()
}

/// Every cell type in a module with how many there are, sorted by type.
#[cfg(feature = "synth")]
fn cell_types(design: &Design, module: ModuleId) -> Vec<(String, usize)> {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let Some(module) = design.modules.get(module) else {
        return Vec::new();
    };
    for (_, cell) in module.cells.iter() {
        let name = match &cell.kind {
            CellKind::Blackbox(name) => name.as_str().to_owned(),
            other => format!("${}", other.keyword()),
        };
        *counts.entry(name).or_default() += 1;
    }
    counts.into_iter().collect()
}

// ---------------------------------------------------------------------------
// Placement, routing and the bitstream
// ---------------------------------------------------------------------------

/// Knobs for [`place_and_route`].
#[derive(Clone, Debug)]
pub struct PnrOptions {
    /// The routing architecture to use, or `None` for the built-in one
    /// serving the device.
    ///
    /// This is where a real, IceStorm-derived database is dropped in:
    /// parse it with [`Arch::parse`] and hand it over. Nothing else in
    /// the flow changes.
    ///
    /// [`Arch::parse`]: super::arch::Arch::parse
    pub arch: Option<Arch>,
    /// How placement behaves.
    pub place: PlaceOptions,
    /// How routing behaves.
    pub route: RouteOptions,
    /// Build the bitstream. Turning it off stops after routing, which is
    /// what a caller who only wants a placement report does.
    pub bitstream: bool,
}

impl Default for PnrOptions {
    fn default() -> Self {
        PnrOptions {
            arch: None,
            place: PlaceOptions::default(),
            route: RouteOptions::default(),
            bitstream: true,
        }
    }
}

impl PnrOptions {
    /// The defaults: the built-in architecture for the part, and a
    /// bitstream at the end.
    pub fn new() -> Self {
        PnrOptions::default()
    }
}

/// What [`place_and_route`] produced.
///
/// The architecture and its expanded graph come along because the
/// placement and the routing are indices into them: a site number means
/// nothing without [`PnrResult::graph`].
#[derive(Clone, Debug)]
pub struct PnrResult {
    /// The architecture that was used.
    pub arch: Arch,
    /// Its expanded graph, shared rather than copied.
    pub graph: Arc<RoutingGraph>,
    /// The netlist the placer and the router worked on.
    pub netlist: Netlist,
    /// Which site each instance sits on.
    pub placement: Placement,
    /// What placement did.
    pub placement_report: PlacementReport,
    /// Which pips carry which signal.
    pub routing: Routing,
    /// What routing did.
    pub routing_report: RoutingReport,
    /// The bitstream, when [`PnrOptions::bitstream`] asked for one.
    pub bitstream: Option<Bitstream>,
}

impl PnrResult {
    /// Checks that the routing really implements the netlist, by walking
    /// every sink back to its driver; see [`Routing::verify`].
    pub fn verify(&self) -> Vec<String> {
        self.routing
            .verify(&self.netlist, &self.graph, &self.placement)
    }

    /// The placement and routing reports, one after the other.
    pub fn to_text(&self) -> String {
        let mut out = self.placement_report.to_text();
        out.push_str(&self.routing_report.to_text());
        if let Some(bitstream) = &self.bitstream {
            out.push_str(&format!(
                "bitstream:\n  {} of {} bit(s) set over {} tile(s)\n",
                bitstream.ones(),
                bitstream.format.bits(),
                bitstream.format.tiles.len()
            ));
        }
        out
    }
}

/// Places, routes and (optionally) writes the bitstream for a netlist
/// that [`synthesize_for`] has already produced.
///
/// The three stages are [`place`](super::place::place),
/// [`route`](super::route::route) and
/// [`generate`](super::bitstream::generate), and each reports what it
/// did: [`PnrResult::placement_report`] gives the wirelength before and
/// after annealing, [`PnrResult::routing_report`] the overuse of every
/// rip-up iteration, and [`PnrResult::to_text`] prints both.
///
/// The design is not modified.
///
/// # Errors
///
/// [`FlowError::NoArchitecture`] when the part has no routing
/// architecture, and [`FlowError::Placement`], [`FlowError::Routing`] or
/// [`FlowError::Bitstream`] when a stage could not finish. Every one of
/// those says which cell, which signal or which wire, so a failure is
/// actionable rather than a shrug.
pub fn place_and_route(
    design: &Design,
    module: ModuleId,
    device: &Device,
    constraints: &Constraints,
    options: &PnrOptions,
) -> Result<PnrResult, FlowError> {
    if design.modules.get(module).is_none() {
        return Err(FlowError::NoSuchModule);
    }
    let (arch, graph) = match &options.arch {
        Some(arch) => {
            let graph = Arc::new(arch.build_graph());
            (arch.clone(), graph)
        }
        None => {
            let arch = super::arch::architecture_for(&device.name).ok_or_else(|| {
                FlowError::NoArchitecture {
                    device: device.name.clone(),
                }
            })?;
            let graph = super::arch::builtin_graph_for(&device.name).ok_or_else(|| {
                FlowError::NoArchitecture {
                    device: device.name.clone(),
                }
            })?;
            (arch.clone(), graph)
        }
    };

    let netlist = Netlist::build(design, module, device, &graph)?;
    let (placement, placement_report) =
        super::place::place(&netlist, &arch, &graph, constraints, &options.place)?;
    let (routing, routing_report) =
        super::route::route(&netlist, &graph, &placement, &options.route)?;
    let bitstream = if options.bitstream {
        Some(super::bitstream::generate(
            design, module, &arch, &graph, &netlist, &placement, &routing,
        )?)
    } else {
        None
    };
    Ok(PnrResult {
        arch,
        graph,
        netlist,
        placement,
        placement_report,
        routing,
        routing_report,
        bitstream,
    })
}

/// A design taken all the way: the synthesis report and the
/// place-and-route result.
#[cfg(feature = "synth")]
#[derive(Clone, Debug)]
pub struct Implementation {
    /// What [`synthesize_for`] did.
    pub flow: FlowReport,
    /// What [`place_and_route`] did.
    pub pnr: PnrResult,
}

#[cfg(feature = "synth")]
impl Implementation {
    /// The bitstream, when one was asked for.
    pub fn bitstream(&self) -> Option<&Bitstream> {
        self.pnr.bitstream.as_ref()
    }

    /// Every report, in the order the stages ran.
    pub fn to_text(&self) -> String {
        let mut out = self.flow.to_text();
        out.push_str(&self.pnr.to_text());
        out
    }
}

/// Source-level IR to a bitstream, in one call.
///
/// [`synthesize_for`] followed by [`place_and_route`], with the design
/// left mapped for the device. This is the whole FPGA flow inside
/// Reticle; what comes out is only as trustworthy as the architecture it
/// used, and the one that ships is synthetic
/// ([`super::arch::synthetic`]).
///
/// # Errors
///
/// Everything either of the two stages can report.
#[cfg(feature = "synth")]
pub fn implement(
    design: &mut Design,
    module: ModuleId,
    device: &Device,
    constraints: &Constraints,
    options: &FpgaOptions,
    pnr: &PnrOptions,
    diags: &mut Diagnostics,
) -> Result<Implementation, FlowError> {
    let flow = synthesize_for(design, module, device, constraints, options, diags)?;
    let pnr = place_and_route(design, module, device, constraints, pnr)?;
    Ok(Implementation { flow, pnr })
}

/// One thing wrong with an exported netlist.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetlistProblem {
    /// The object the problem is about: a cell, net, port or pin name,
    /// or the module's name when it is about the whole netlist.
    pub object: String,
    /// What is wrong with it.
    pub message: String,
}

impl fmt::Display for NetlistProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "`{}`: {}", self.object, self.message)
    }
}

/// Checks that the netlist [`export_nextpnr`] would produce is one the
/// tool will accept, against the device database.
///
/// This is the last gate before an external tool sees the design, and it
/// checks what that tool checks, on exactly the bit-level view the JSON
/// writer uses ([`BitView`]), so a clean result means the file itself is
/// clean and not merely the IR behind it:
///
/// - every cell is a *primitive the device declares*, so nothing generic
///   (`$lut`, `$dff`, `$add`) and nothing invented is left;
/// - every connected port is a port that primitive has;
/// - the netlist is flat (no instances) and in cell form (no processes);
/// - every net that something reads has exactly one driver;
/// - every constant is a `0` or a `1`, which is what the family's
///   constant convention can tie (see [`constant_convention`]); an `x`
///   or `z` reaches the tool as a bit with no driver at all;
/// - every `set_io` names a package pin the device has, that pin is an
///   IO pin, and the design has the port it constrains. On a device
///   whose pin list is marked partial ([`Device::pins_partial`]) a pin
///   missing from the list is not a problem: the list cannot tell a
///   missing pin from an unlisted one, and [`Constraints::check`] has
///   already warned that it is unchecked.
///
/// The result is a list of problems, empty when there is nothing wrong.
/// Its order is fixed: the checks run in the order above and each walks
/// the netlist in arena order, so two runs of the same design produce the
/// same list. It is a *check*, not a diagnostic pass: the objects it
/// names have already been reported with spans by the steps that could
/// not map them.
pub fn check_nextpnr_json(
    design: &Design,
    module: ModuleId,
    device: &Device,
    constraints: &Constraints,
) -> Vec<NetlistProblem> {
    let mut problems = Vec::new();
    let mut push = |object: &str, message: String| {
        problems.push(NetlistProblem {
            object: object.to_owned(),
            message,
        });
    };
    let Some(m) = design.modules.get(module) else {
        push("", "the module is not part of the design".to_owned());
        return problems;
    };
    let name = m.name.as_str().to_owned();
    if constant_convention(&device.family).is_none() {
        push(
            &name,
            format!(
                "no nextpnr flow is known for family `{}`, so this check can only be structural",
                device.family
            ),
        );
    }
    if !m.processes.is_empty() {
        push(
            &name,
            format!(
                "{} process(es) are left: a netlist holds cells only, so run synthesis first",
                m.processes.len()
            ),
        );
    }
    for (_, inst) in m.instances.iter() {
        push(
            inst.name.as_str(),
            "an instance is left: nextpnr wants one flat netlist, so flatten the design".to_owned(),
        );
    }
    for (_, mem) in m.memories.iter() {
        push(
            mem.name.as_str(),
            "a memory is left: it did not become block RAM or logic".to_owned(),
        );
    }

    // Cell types and ports, against what the device declares.
    for (_, cell) in m.cells.iter() {
        let CellKind::Blackbox(primitive) = &cell.kind else {
            push(
                cell.name.as_str(),
                format!(
                    "`${}` is a generic cell, not a primitive of `{}`",
                    cell.kind.keyword(),
                    device.name
                ),
            );
            continue;
        };
        let Some(ports) = device.primitive_ports(primitive.as_str()) else {
            push(
                cell.name.as_str(),
                format!(
                    "`{primitive}` is not a primitive `{}` declares",
                    device.name
                ),
            );
            continue;
        };
        if ports.is_empty() {
            // Declared without a port map: the database cannot say what
            // the pins are, so there is nothing to check them against.
            continue;
        }
        let connected = cell
            .inputs
            .iter()
            .map(|(port, _)| port)
            .chain(cell.outputs.iter().map(|(port, _)| port));
        for port in connected {
            if !ports.iter().any(|p| p == port.as_str()) {
                push(
                    cell.name.as_str(),
                    format!("`{primitive}` has no port `{port}`"),
                );
            }
        }
    }

    // Drivers and constants, on the bits the JSON actually carries.
    let view = match BitView::new(m) {
        Ok(view) => view,
        Err(err) => {
            push(&name, format!("the netlist cannot be written: {err}"));
            return problems;
        }
    };
    let mut drivers = vec![0usize; view.slots()];
    let mut external = vec![false; view.slots()];
    let mark = |bits: &[SigBit], drivers: &mut Vec<usize>| {
        for bit in bits {
            if let SigBit::Slot(slot) = view.canonical(*bit) {
                drivers[slot] += 1;
            }
        }
    };
    for port in &m.ports {
        if matches!(port.dir, PortDir::In | PortDir::InOut)
            && let Ok(bits) = view.net_bits(port.net, port.span)
        {
            mark(&bits, &mut drivers);
            if port.dir == PortDir::InOut {
                for bit in &bits {
                    if let SigBit::Slot(slot) = view.canonical(*bit) {
                        external[slot] = true;
                    }
                }
            }
        }
    }
    for (_, cell) in m.cells.iter() {
        for (_, net) in &cell.outputs {
            if let Ok(bits) = view.net_bits(*net, cell.span) {
                mark(&bits, &mut drivers);
            }
        }
    }
    for (slot, count) in drivers.iter().enumerate() {
        if *count > 1 && !external[slot] {
            let (net, bit) = view.owner(slot);
            push(
                m.nets[net].name.as_str(),
                format!("bit {bit} has {count} drivers"),
            );
        }
    }
    // Everything that reads a bit: a cell input, or an output port.
    let mut reads: Vec<(String, Vec<SigBit>)> = Vec::new();
    for (_, cell) in m.cells.iter() {
        for (port, e) in &cell.inputs {
            if let Ok(bits) = view.expr_bits(*e) {
                reads.push((format!("{}.{}", cell.name, port), bits));
            }
        }
    }
    for port in &m.ports {
        // The second ball of a differential pair is driven by the pad of
        // the first, not by the fabric (`primitive_instances`).
        if m.nets[port.net].attrs.get("io_differential_n").is_some() {
            continue;
        }
        if port.dir == PortDir::Out
            && let Ok(bits) = view.net_bits(port.net, port.span)
        {
            reads.push((port.name.as_str().to_owned(), bits));
        }
    }
    for (object, bits) in reads {
        for (index, bit) in bits.iter().enumerate() {
            match view.canonical(*bit) {
                SigBit::Const(Bit::Zero | Bit::One) => {}
                SigBit::Const(other) => push(
                    &object,
                    format!(
                        "bit {index} is the constant `{}`, which no driver ties: {}",
                        other.to_char(),
                        constant_convention(&device.family)
                            .unwrap_or("a constant has to be a 0 or a 1")
                    ),
                ),
                SigBit::Slot(slot) => {
                    if drivers[slot] == 0 {
                        let (net, netbit) = view.owner(slot);
                        push(
                            &object,
                            format!(
                                "bit {index} reads `{}` bit {netbit}, which nothing drives",
                                m.nets[net].name
                            ),
                        );
                    }
                }
            }
        }
    }

    // The pin constraints, against the package and the design.
    for pin in &constraints.pins {
        let signal = pin.signal();
        // Options stated as attributes without a pin (a standard, a DDR
        // clock) place nothing, so there is no package pin to check.
        let placed = (!pin.pin.is_empty()).then(|| device.pin(&pin.pin));
        match placed {
            // A pin list the database marks partial cannot say that a pin
            // is missing, only that it does not know it; nextpnr, which
            // has the package, is the one to refuse it.
            Some(None) if device.pins_partial => {}
            Some(None) => push(
                &signal,
                format!("`{}` has no package pin `{}`", device.name, pin.pin),
            ),
            Some(Some(found)) if !found.kind.is_io() => push(
                &signal,
                format!(
                    "package pin `{}` is a {} pin, which a design cannot drive",
                    pin.pin, found.kind
                ),
            ),
            Some(Some(_)) | None => {}
        }
        if m.port(&pin.port).is_none() {
            push(
                &signal,
                format!("the netlist has no port `{}` to place", pin.port),
            );
        }
    }
    problems
}

/// How a family's nextpnr ties a constant bit of a netlist, as a phrase
/// for a diagnostic; `None` when no nextpnr flow is known for it.
///
/// Both supported families take the JSON strings `"0"` and `"1"` and
/// connect them to nets their packer drives, so a constant needs no cell
/// in the netlist — but it does have to be a *known* bit: an `x` or a `z`
/// arrives as a net with no driver, which the router then fails on.
pub fn constant_convention(family: &str) -> Option<&'static str> {
    match family {
        "ice40" => {
            Some("nextpnr-ice40 ties a `0` or `1` bit to the GND and VCC nets its packer creates")
        }
        "ecp5" => {
            Some("nextpnr-ecp5 ties a `0` or `1` bit to the GND and VCC nets its packer creates")
        }
        "xc7" => Some(
            "a `0` or `1` bit is a Verilog constant that Vivado drives from the GND and VCC \
             primitives it inserts",
        ),
        _ => None,
    }
}

/// Which tool takes a family's export the rest of the way.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PnrRoute {
    /// [`export_nextpnr`]: a JSON netlist and a `.pcf` / `.lpf`.
    Nextpnr,
    /// [`export_vendor`]: structural Verilog, an `.xdc` and a script.
    Vendor,
}

/// The route Reticle recommends for `family`, or `None` when it knows of
/// none (the invented `generic` family, or a database a project wrote
/// itself).
///
/// This is the one piece of a family that cannot be data: which program
/// reads the export, and therefore which files [`reticle fpga`] should
/// write. The two supported open families go to nextpnr; the 7 series
/// goes to Vivado, because Reticle has no Project X-Ray database and
/// will not pretend to.
///
/// ```
/// use reticle::fpga::{PnrRoute, pnr_route};
/// assert_eq!(pnr_route("ice40"), Some(PnrRoute::Nextpnr));
/// assert_eq!(pnr_route("xc7"), Some(PnrRoute::Vendor));
/// assert_eq!(pnr_route("generic"), None);
/// ```
///
/// [`reticle fpga`]: https://docs.rs/reticle
pub fn pnr_route(family: &str) -> Option<PnrRoute> {
    match family {
        "ice40" | "ecp5" => Some(PnrRoute::Nextpnr),
        "xc7" => Some(PnrRoute::Vendor),
        _ => None,
    }
}

/// Builds the files and the command line for nextpnr.
///
/// The design is not modified. Run [`map`](super::map) first so that the
/// IO, clock, memory and DSP primitives are in place.
pub fn export_nextpnr(
    design: &Design,
    module: ModuleId,
    device: &Device,
    constraints: &Constraints,
) -> Result<NextpnrInputs, FlowError> {
    if design.modules.get(module).is_none() {
        return Err(FlowError::NoSuchModule);
    }
    // nextpnr picks the top module out of the JSON by its `top`
    // attribute, so say which one this export is about. Only what it
    // reaches goes in: the modules flattening inlined into it are dead
    // copies, unmapped, and have no business in the tool's input.
    let mut design = design.clone();
    design.top = Some(module);
    design.remove_unused_modules(module);
    let module = design.top.unwrap_or(module);
    // nextpnr's iCE40 packer finds an `SB_IO`'s pad only through an `inout`
    // `PACKAGE_PIN`, which is how the library declares it, and stops at
    // routing with "No wire found for port PACKAGE_PIN" on an output buffer
    // whose pad is written as an output. CHECKED with nextpnr-ice40 on an
    // UltraPlus (docs/fpga-icestorm.md). ECP5's `TRELLIS_IO` is left as it
    // was: nextpnr-ecp5 places it either way and a board runs it.
    let inout: Vec<(String, String)> = if device.family == "ice40" {
        device
            .bels
            .iter()
            .filter(|b| b.role == super::device::BelRole::Io)
            .filter_map(|b| Some((b.name.clone(), b.port("pad")?.to_owned())))
            .collect()
    } else {
        Vec::new()
    };
    let json = emit_json_with(&design, &inout)?;
    let top = design.module(module).name.as_str().to_owned();
    match device.family.as_str() {
        "ice40" => Ok(NextpnrInputs {
            json,
            pcf_or_lpf: constraints.write_pcf(device),
            constraints_name: format!("{top}.pcf"),
            args: ice40_args(device, &top),
        }),
        "ecp5" => Ok(NextpnrInputs {
            json,
            pcf_or_lpf: constraints.write_lpf(device),
            constraints_name: format!("{top}.lpf"),
            args: ecp5_args(device, &top),
        }),
        // Not a silent failure and not a half-written file: the family
        // has a route, it is just not this one, and the message says
        // which function takes it.
        "xc7" => Err(FlowError::VendorOnly {
            family: "xc7".to_owned(),
            device: device.name.clone(),
            tool: "Vivado",
        }),
        other => Err(FlowError::UnknownFamily {
            family: other.to_owned(),
            device: device.name.clone(),
        }),
    }
}

/// The `nextpnr-ice40` command line for this part.
///
/// The device flag comes from the part name (`ice40-hx1k-tq144` gives
/// `--hx1k`), the package from the database.
fn ice40_args(device: &Device, top: &str) -> Vec<String> {
    let mut args = vec!["nextpnr-ice40".to_owned()];
    match ice40_part(&device.name) {
        Some(part) => args.push(format!("--{part}")),
        None => args.push("--hx1k".to_owned()),
    }
    if !device.package.is_empty() {
        args.push("--package".to_owned());
        args.push(device.package.clone());
    }
    args.extend([
        "--json".to_owned(),
        format!("{top}.json"),
        "--pcf".to_owned(),
        format!("{top}.pcf"),
        "--asc".to_owned(),
        format!("{top}.asc"),
    ]);
    args
}

/// The part name inside a device name: the first component that looks
/// like an iCE40 device flag.
fn ice40_part(name: &str) -> Option<&str> {
    const PARTS: [&str; 8] = [
        "lp384", "lp1k", "lp8k", "hx1k", "hx4k", "hx8k", "up5k", "u4k",
    ];
    name.split('-').find(|part| PARTS.contains(part))
}

/// The `nextpnr-ecp5` command line for this part.
fn ecp5_args(device: &Device, top: &str) -> Vec<String> {
    let mut args = vec!["nextpnr-ecp5".to_owned()];
    let size = ecp5_part(&device.name).unwrap_or("25k");
    args.push(format!("--{size}"));
    if !device.package.is_empty() {
        args.push("--package".to_owned());
        args.push(device.package.clone());
    }
    args.extend([
        "--json".to_owned(),
        format!("{top}.json"),
        "--lpf".to_owned(),
        format!("{top}.lpf"),
        "--textcfg".to_owned(),
        format!("{top}.config"),
    ]);
    args
}

/// The nextpnr size flag for an ECP5 part name (`ecp5-45f-...` gives
/// `45k`).
fn ecp5_part(name: &str) -> Option<&'static str> {
    const PARTS: [(&str, &str); 5] = [
        ("12f", "12k"),
        ("25f", "25k"),
        ("45f", "45k"),
        ("85f", "85k"),
        ("um5g", "85k"),
    ];
    name.split('-')
        .find_map(|part| PARTS.iter().find(|(key, _)| *key == part))
        .map(|(_, flag)| *flag)
}

/// Builds the files a vendor tool needs.
///
/// The Verilog is structural: black-box cells become instantiations of
/// the device primitives, which the vendor's library supplies. The
/// constraints are XDC (Vivado) and SDC (Quartus and other SDC
/// consumers); see [`Constraints::write_xdc`] and
/// [`Constraints::write_sdc`] for what each expresses.
///
/// [`Constraints::write_xdc`]: super::Constraints::write_xdc
/// [`Constraints::write_sdc`]: super::Constraints::write_sdc
pub fn export_vendor(
    design: &Design,
    module: ModuleId,
    device: &Device,
    constraints: &Constraints,
) -> Result<VendorInputs, FlowError> {
    if design.modules.get(module).is_none() {
        return Err(FlowError::NoSuchModule);
    }
    let mut design = design.clone();
    design.top = Some(module);
    let top = design.module(module).name.as_str().to_owned();
    let options = VerilogOptions {
        structural_only: false,
        ansi_ports: true,
        keep_attrs: true,
        blackboxes: false,
    };
    let stem = file_stem(&top);
    let (script, args) = match device.family.as_str() {
        "xc7" => (vivado_tcl(device, &top, &stem), vivado_args(&stem)),
        _ => (String::new(), Vec::new()),
    };
    Ok(VendorInputs {
        verilog: emit_verilog_with(&design, &options)?,
        xdc: constraints.write_xdc(device),
        sdc: constraints.write_sdc(device),
        script,
        args,
        stem,
    })
}

/// The Vivado part string for a 7-series device.
///
/// Vivado spells a part as the die, the package and the speed grade run
/// together: `xc7a35tcpg236-1`. The device database holds the three
/// separately — the device name's first component is the die, `package`
/// is the package and `speed` is the grade — so nothing about this part
/// in particular is written here.
fn vivado_part(device: &Device) -> String {
    let die = device.name.split('-').next().unwrap_or(&device.name);
    let mut part = format!("{die}{}", device.package);
    if !device.speed_grade.is_empty() {
        part.push('-');
        part.push_str(&device.speed_grade);
    }
    part
}

/// A Vivado batch script that implements the export.
///
/// The netlist is already a structural netlist of 7-series primitives,
/// so `synth_design` has nothing to infer: it elaborates the
/// instantiations, which is also the point at which Vivado checks that
/// every primitive and every pin Reticle named really exists.
fn vivado_tcl(device: &Device, top: &str, stem: &str) -> String {
    use std::fmt::Write as _;
    let part = vivado_part(device);
    let mut out = String::new();
    let _ = writeln!(
        out,
        "# Vivado batch script written by reticle for {} ({})",
        device.name, device.family
    );
    let _ = writeln!(out, "# Run it with: {}", vivado_args(stem).join(" "));
    let _ = writeln!(
        out,
        "# The netlist is already mapped to 7-series primitives, so this\n\
         # elaborates and checks the instantiations rather than inferring\n\
         # anything. Reticle has not run it: what the test suite proves is\n\
         # that the cells and pins are ones the device database declares."
    );
    // Every name is braced. Tcl substitutes `$NAME` inside a bare word,
    // and a module specialised by a parameter override is called
    // something like `soc_top$CLK_DIV_868`, so an unbraced name would
    // have Vivado look up a variable that does not exist. Braces quote
    // it literally. The module keeps its real name here; only the file
    // names are the flattened `stem`.
    let _ = writeln!(out, "create_project -in_memory -part {{{part}}}");
    let _ = writeln!(out, "read_verilog {{{stem}.v}}");
    let _ = writeln!(out, "read_xdc {{{stem}.xdc}}");
    let _ = writeln!(out, "synth_design -top {{{top}}} -part {{{part}}}");
    let _ = writeln!(out, "opt_design");
    let _ = writeln!(out, "place_design");
    let _ = writeln!(out, "route_design");
    let _ = writeln!(out, "report_utilization -file {{{stem}_utilization.rpt}}");
    let _ = writeln!(out, "report_timing_summary -file {{{stem}_timing.rpt}}");
    let _ = writeln!(out, "write_bitstream -force {{{stem}.bit}}");
    out
}

/// The command line that runs [`vivado_tcl`].
fn vivado_args(stem: &str) -> Vec<String> {
    vec![
        "vivado".to_owned(),
        "-mode".to_owned(),
        "batch".to_owned(),
        "-source".to_owned(),
        format!("{stem}.tcl"),
    ]
}

#[cfg(test)]
mod tests {

    /// A module specialised by a parameter override carries a `$`, which
    /// Tcl reads as the start of a variable name. Every name the script
    /// writes is braced, so Vivado sees the characters rather than a
    /// lookup that would fail.
    #[test]
    fn a_specialised_module_survives_the_vivado_script() {
        let device = crate::fpga::target("xc7a35t-cpg236").expect("the part");
        let top = "soc_top$CLK_DIV_868";
        let stem = file_stem(top);
        assert_eq!(
            stem, "soc_top_CLK_DIV_868",
            "the `$` belongs in no file name"
        );

        let tcl = vivado_tcl(device, top, &stem);
        assert!(
            tcl.contains("synth_design -top {soc_top$CLK_DIV_868}"),
            "the module name must be braced, or Tcl substitutes it:\n{tcl}"
        );
        assert!(
            tcl.contains("read_verilog {soc_top_CLK_DIV_868.v}"),
            "the file read must be the one written:\n{tcl}"
        );
        assert!(
            tcl.contains("write_bitstream -force {soc_top_CLK_DIV_868.bit}"),
            "{tcl}"
        );
        // No `$` may sit in a bare word anywhere in the script.
        for line in tcl.lines().filter(|l| !l.starts_with('#')) {
            for word in line.split_whitespace() {
                assert!(
                    !word.contains('$') || (word.starts_with('{') && word.ends_with('}')),
                    "unbraced `$` in `{word}`:\n{tcl}"
                );
            }
        }
        assert_eq!(
            vivado_args(&stem).last().unwrap(),
            "soc_top_CLK_DIV_868.tcl"
        );
    }

    /// An ordinary name is left exactly as it is.
    #[test]
    fn an_ordinary_module_name_is_not_rewritten() {
        assert_eq!(file_stem("blinky"), "blinky");
        assert_eq!(file_stem("soc_top"), "soc_top");
        assert_eq!(file_stem("a-b.c_1"), "a-b.c_1");
    }
    use super::*;
    use crate::diag::Diagnostics;
    use crate::fpga::{MapOptions, map, target};
    use crate::ir::builder::ModuleBuilder;
    use crate::ir::{CellKind, Id, Name, Type};
    use crate::source::{SourceMap, Span};

    /// Two adders instantiated in a top that comes second in the arena.
    const HIERARCHY: &str = "top top\n\
        module adder\n  net %a u4 wire\n  net %b u4 wire\n  net %y u4 wire\n\
        port a in %a\n  port b in %b\n  port y out %y\n  assign %y = add(%a, %b)\nend\n\
        module top\n  net %x u4 wire\n  net %y u4 wire\n  net %z u4 wire\n  net %t u4 wire\n\
        net %s u4 wire\n  port x in %x\n  port y in %y\n  port z in %z\n  port s out %s\n\
        instance u0 of adder (a=%x, b=%y, y=%t)\n  instance u1 of adder (a=%t, b=%z, y=%s)\n\
        end\n";

    /// `FpgaOptions::verify_mapping` proves the LUT mapping the flow
    /// produced, which is the step `SynthOptions::verify_equivalence` does
    /// not reach: primitive inference and LUT covering both run after
    /// generic synthesis is over, and the mapper once emitted wrong logic
    /// through that gap. iCE40 is the family it matters most for, being a
    /// LUT4 architecture.
    #[test]
    fn the_flow_proves_its_own_lut_mapping() {
        use crate::synth::techmap::{MapEquivalence, MapVerifyOptions};

        let mut map = SourceMap::new();
        let file = map.add("h.rtl", HIERARCHY).unwrap();
        for device_name in ["ice40-hx1k-tq144", "ecp5-45f-CABGA381"] {
            let mut design = Design::parse_text(HIERARCHY, file).unwrap();
            let top = design.top.unwrap();
            let device = target(device_name).unwrap();
            let options = FpgaOptions {
                verify_mapping: Some(MapVerifyOptions::default()),
                ..FpgaOptions::default()
            };
            let mut diags = Diagnostics::new();
            let report = synthesize_for(
                &mut design,
                top,
                device,
                &Constraints::new(),
                &options,
                &mut diags,
            )
            .unwrap();
            assert!(!diags.has_errors(), "{}", diags.render(&map));
            assert_eq!(
                report.mapping,
                Some(MapEquivalence::Equivalent),
                "{device_name}: {:?}",
                report.mapping
            );
            // And nothing is reported when nothing was asked for.
            let mut design = Design::parse_text(HIERARCHY, file).unwrap();
            let mut diags = Diagnostics::new();
            let report = synthesize_for(
                &mut design,
                top,
                device,
                &Constraints::new(),
                &FpgaOptions::default(),
                &mut diags,
            )
            .unwrap();
            assert_eq!(report.mapping, None);
        }
    }

    #[test]
    fn the_flow_flattens_the_hierarchy_first() {
        let mut map = SourceMap::new();
        let file = map.add("h.rtl", HIERARCHY).unwrap();
        let mut design = Design::parse_text(HIERARCHY, file).unwrap();
        let top = design.top.unwrap();
        let device = target("ice40-hx1k-tq144").unwrap();
        let mut diags = Diagnostics::new();
        let report = synthesize_for(
            &mut design,
            top,
            device,
            &Constraints::new(),
            &FpgaOptions::default(),
            &mut diags,
        )
        .unwrap();
        assert!(!diags.has_errors(), "{}", diags.render(&map));
        assert_eq!(report.inlined, 2);
        assert!(
            report
                .to_text()
                .starts_with("hierarchy:\n  2 instance(s) inlined\n")
        );
        // The id the caller holds still names the top, now flat.
        assert_eq!(design.modules[top].name.as_str(), "top");
        assert!(design.modules[top].instances.is_empty());
        let problems = check_nextpnr_json(&design, top, device, &Constraints::new());
        assert!(problems.is_empty(), "{problems:?}");
        // The inlined module is left in the design, but not in the export.
        assert_eq!(design.modules.len(), 2);
        let inputs = export_nextpnr(&design, top, device, &Constraints::new()).unwrap();
        assert!(inputs.json.contains("\"top\": {"));
        assert!(!inputs.json.contains("\"adder\": {"));

        // Turned off, the instances stay and the check says so.
        let mut design = Design::parse_text(HIERARCHY, file).unwrap();
        let options = FpgaOptions {
            flatten: false,
            ..FpgaOptions::default()
        };
        let mut diags = Diagnostics::new();
        let report = synthesize_for(
            &mut design,
            top,
            device,
            &Constraints::new(),
            &options,
            &mut diags,
        )
        .unwrap();
        assert_eq!(report.inlined, 0);
        let problems = check_nextpnr_json(&design, top, device, &Constraints::new());
        assert!(
            problems
                .iter()
                .any(|p| p.message.starts_with("an instance is left")),
            "{problems:?}"
        );
    }

    #[test]
    fn a_hierarchy_that_cannot_be_flattened_is_an_error() {
        // A module that instantiates itself.
        let text = "top r\nmodule r\n  net %a u1 wire\n  port a in %a\n  \
                    instance again of r (a=%a)\nend\n";
        let mut map = SourceMap::new();
        let file = map.add("r.rtl", text).unwrap();
        let mut design = Design::parse_text(text, file).unwrap();
        let top = design.top.unwrap();
        let mut diags = Diagnostics::new();
        let err = synthesize_for(
            &mut design,
            top,
            target("generic").unwrap(),
            &Constraints::new(),
            &FpgaOptions::default(),
            &mut diags,
        )
        .unwrap_err();
        assert_eq!(err, FlowError::Hierarchy);
        assert_eq!(
            err.to_string(),
            "the design could not be flattened; see the reported errors"
        );
        assert!(diags.has_errors());
    }

    /// The flow refuses a design with a hole in it, and says where the
    /// hole is rather than reporting the readers of its undriven outputs.
    #[test]
    fn a_module_nothing_declares_is_named_at_its_instantiation() {
        let text = "top t\nmodule t\n  net %a u1 wire\n  port a out %a\n  \
                    instance u_dev of usb_device_ulpi (o=%a)\nend\n";
        let mut map = SourceMap::new();
        let file = map.add("t.rtl", text).unwrap();
        let mut design = Design::parse_text(text, file).unwrap();
        let top = design.top.unwrap();
        let mut diags = Diagnostics::new();
        let err = synthesize_for(
            &mut design,
            top,
            target("ecp5-45f-CABGA381").unwrap(),
            &Constraints::new(),
            &FpgaOptions::default(),
            &mut diags,
        )
        .unwrap_err();
        assert_eq!(err, FlowError::UndefinedModule);
        assert_eq!(
            err.to_string(),
            "the design instantiates a module nothing defines; see the reported errors"
        );
        assert_eq!(diags.error_count(), 1);
        let rendered = diags.render(&map);
        assert!(
            rendered.contains("error[I0034]: no module named `usb_device_ulpi` is defined"),
            "{rendered}"
        );
        assert!(rendered.contains("`u_dev` instantiates it"), "{rendered}");
        assert!(
            rendered.contains("add the file that defines it"),
            "{rendered}"
        );
        // Nothing was mapped, so the misdirection the user used to read —
        // an error per reader of the hole's outputs — never happens.
        assert!(design.modules[top].cells.is_empty());
    }

    /// The other side of the line: a primitive the *device* declares is a
    /// black box the place-and-route tool fills in, so it is not a missing
    /// module and the check says nothing about it.
    #[test]
    fn a_primitive_the_device_declares_is_not_a_missing_module() {
        let device = target("ecp5-45f-CABGA381").unwrap();
        assert!(device.primitive_names().contains(&"EHXPLLL"));
        let text = "top t\nmodule t\n  net %a u1 wire\n  port a out %a\n  \
                    instance u_pll of EHXPLLL (CLKOP=%a)\nend\n";
        let mut map = SourceMap::new();
        let file = map.add("t.rtl", text).unwrap();
        let design = Design::parse_text(text, file).unwrap();
        let top = design.top.unwrap();
        let mut diags = Diagnostics::new();
        let supplier = format!("the device `{}`", device.name);
        assert_eq!(
            design.check_instance_targets(top, &device.primitive_names(), &supplier, &mut diags),
            0,
            "{}",
            diags.render(&map)
        );
        assert!(diags.is_empty());
    }

    /// A one-flop design with a clock and an output.
    fn blinky() -> (Design, ModuleId, SourceMap) {
        let mut map = SourceMap::new();
        let file = map.add("blinky.v", "").unwrap();
        let span = Span::new(file, 0, 0);
        let mut b = ModuleBuilder::new("blinky", span);
        let clk = b.input("clk", Type::bit());
        let led = b.output("led", Type::bit());
        let (clk_e, led_e) = (b.net(clk), b.net(led));
        let inverted = b.add_net("inverted", Type::bit());
        b.cell(
            "invert",
            CellKind::Not,
            vec![(Name::new("a"), led_e)],
            vec![(Name::new("y"), inverted)],
        );
        let next = b.net(inverted);
        b.cell(
            "toggle",
            CellKind::Dff {
                clk_pos: true,
                has_enable: false,
                reset: None,
            },
            vec![(Name::new("clk"), clk_e), (Name::new("d"), next)],
            vec![(Name::new("q"), led)],
        );
        let mut design = Design::new();
        let top = design.add_module(b.finish());
        design.top = Some(top);
        (design, top, map)
    }

    fn mapped(device: &str) -> (Design, ModuleId, Constraints, SourceMap) {
        let (mut design, top, mut map) = blinky();
        let rcf = "set_io clk 21\nset_io led 99\ncreate_clock -name sys -period 83.333 clk\n";
        let file = map.add("blinky.rcf", rcf).unwrap();
        let mut diags = Diagnostics::new();
        let constraints = Constraints::parse(rcf, file, &mut diags);
        let device = target(device).unwrap();
        map_design(&mut design, top, device, &constraints, &mut diags);
        (design, top, constraints, map)
    }

    fn map_design(
        design: &mut Design,
        top: ModuleId,
        device: &Device,
        constraints: &Constraints,
        diags: &mut Diagnostics,
    ) {
        map(
            design,
            top,
            device,
            constraints,
            &MapOptions {
                global_buffer_threshold: 1,
                ..MapOptions::default()
            },
            diags,
        );
    }

    #[test]
    fn exports_for_nextpnr_ice40() {
        let (design, top, constraints, _map) = mapped("ice40-hx1k-tq144");
        let device = target("ice40-hx1k-tq144").unwrap();
        let inputs = export_nextpnr(&design, top, device, &constraints).unwrap();
        assert!(inputs.json.contains("\"creator\": \"reticle\""));
        assert!(inputs.json.contains("\"SB_IO\""), "{}", inputs.json);
        assert!(inputs.json.contains("\"SB_GB\""));
        assert!(inputs.json.contains("\"top\": 1"));
        // Every pad is `inout`, as the library declares it: nextpnr-ice40
        // refuses an output buffer whose `PACKAGE_PIN` is an `output`
        // ("No wire found for port PACKAGE_PIN"). This fails if the export
        // goes back to writing the pad by the way the cell uses it.
        assert!(inputs.json.contains("\"PACKAGE_PIN\": \"inout\""));
        assert!(!inputs.json.contains("\"PACKAGE_PIN\": \"output\""));
        assert!(!inputs.json.contains("\"PACKAGE_PIN\": \"input\""));
        assert!(inputs.pcf_or_lpf.contains("set_io clk 21"));
        assert_eq!(inputs.constraints_name, "blinky.pcf");
        assert_eq!(
            inputs.args,
            vec![
                "nextpnr-ice40",
                "--hx1k",
                "--package",
                "tq144",
                "--json",
                "blinky.json",
                "--pcf",
                "blinky.pcf",
                "--asc",
                "blinky.asc",
            ]
        );
    }

    #[test]
    fn exports_for_nextpnr_ecp5() {
        let (design, top, constraints, _map) = mapped("ecp5-45f-CABGA381");
        let device = target("ecp5-45f-CABGA381").unwrap();
        let inputs = export_nextpnr(&design, top, device, &constraints).unwrap();
        assert!(inputs.json.contains("\"TRELLIS_IO\""), "{}", inputs.json);
        assert!(inputs.json.contains("\"DCCA\""));
        assert!(
            inputs
                .pcf_or_lpf
                .contains("LOCATE COMP \"clk\" SITE \"21\";")
        );
        assert_eq!(inputs.constraints_name, "blinky.lpf");
        assert_eq!(
            inputs.args,
            vec![
                "nextpnr-ecp5",
                "--45k",
                "--package",
                "CABGA381",
                "--json",
                "blinky.json",
                "--lpf",
                "blinky.lpf",
                "--textcfg",
                "blinky.config",
            ]
        );
    }

    #[test]
    fn exports_for_a_vendor_tool() {
        let (design, top, constraints, _map) = mapped("ice40-hx1k-tq144");
        let device = target("ice40-hx1k-tq144").unwrap();
        let inputs = export_vendor(&design, top, device, &constraints).unwrap();
        assert!(
            inputs.verilog.contains("module blinky"),
            "{}",
            inputs.verilog
        );
        assert!(inputs.verilog.contains("SB_IO"), "{}", inputs.verilog);
        assert!(inputs.xdc.contains("set_property PACKAGE_PIN 21"));
        assert!(inputs.sdc.contains("create_clock -name sys -period 83.333"));
        assert!(!inputs.sdc.contains("PACKAGE_PIN"));
    }

    #[test]
    fn reports_what_it_cannot_export() {
        let (design, top, constraints, _map) = mapped("generic");
        let err =
            export_nextpnr(&design, top, target("generic").unwrap(), &constraints).unwrap_err();
        assert_eq!(
            err.to_string(),
            "no place-and-route flow is known for family `generic` (device `generic`)"
        );
        assert!(err.source().is_none());

        let other = ModuleId::from_index(42);
        let err =
            export_nextpnr(&design, other, target("generic").unwrap(), &constraints).unwrap_err();
        assert_eq!(err, FlowError::NoSuchModule);
        assert_eq!(
            export_vendor(&design, other, target("generic").unwrap(), &constraints).unwrap_err(),
            FlowError::NoSuchModule
        );
        let _ = top;
    }

    #[test]
    fn a_process_form_module_cannot_be_a_netlist() {
        // JSON is for synthesised designs; a module with a process is
        // reported rather than silently half-emitted.
        let mut map = SourceMap::new();
        let file = map.add("t.v", "").unwrap();
        let span = Span::new(file, 0, 0);
        let mut b = ModuleBuilder::new("top", span);
        let clk = b.input("clk", Type::bit());
        let q = b.output_reg("q", Type::bit());
        let one = b.const_bit(true);
        let mut p = b.process(None, crate::ir::ProcessKind::posedge(clk));
        p.nonblocking(q, one);
        b.end_process(p);
        let mut design = Design::new();
        let top = design.add_module(b.finish());
        design.top = Some(top);
        let err = export_nextpnr(
            &design,
            top,
            target("ice40-hx1k-tq144").unwrap(),
            &Constraints::new(),
        )
        .unwrap_err();
        assert!(matches!(err, FlowError::Emit(_)));
        assert!(err.source().is_some());
        assert!(!err.to_string().is_empty());
    }

    #[test]
    fn part_flags_come_from_the_device_name() {
        assert_eq!(ice40_part("ice40-hx8k-ct256"), Some("hx8k"));
        assert_eq!(ice40_part("ice40-lp1k-tq144"), Some("lp1k"));
        assert_eq!(ice40_part("mystery"), None);
        assert_eq!(ecp5_part("ecp5-85f-CABGA381"), Some("85k"));
        assert_eq!(ecp5_part("mystery"), None);
        // An unknown part still produces a runnable command line, with the
        // smallest device of the family.
        let mut device = target("ice40-hx1k-tq144").unwrap().clone();
        device.name = "mystery".to_owned();
        assert_eq!(ice40_args(&device, "t")[1], "--hx1k");
        let mut device = target("ecp5-25f-CABGA381").unwrap().clone();
        device.name = "mystery".to_owned();
        device.package.clear();
        let args = ecp5_args(&device, "t");
        assert_eq!(args[1], "--25k");
        assert_eq!(args[2], "--json");
    }

    /// The whole flow, from the IR to a netlist of one device's
    /// primitives, with nothing generic left in it.
    #[cfg(feature = "synth")]
    #[test]
    fn the_whole_flow_reaches_device_primitives() {
        let (mut design, top, sources) = blinky();
        let device = target("ice40-hx1k-tq144").unwrap();
        let mut diags = Diagnostics::new();
        let options = FpgaOptions {
            map: MapOptions {
                global_buffer_threshold: 1,
                ..MapOptions::default()
            },
            ..FpgaOptions::default()
        };
        let constraints = Constraints::new();
        let report =
            synthesize_for(&mut design, top, device, &constraints, &options, &mut diags).unwrap();
        assert_eq!(diags.render(&sources), "");
        assert_eq!(report.device, "ice40-hx1k-tq144");
        assert_eq!(report.count("SB_LUT4"), 1, "{:?}", report.netlist);
        assert_eq!(report.count("SB_DFF"), 1);
        assert_eq!(report.count("SB_GB"), 1);
        assert_eq!(report.count("SB_IO"), 2);
        assert_eq!(report.cells(), 5);
        assert!(
            report
                .netlist
                .iter()
                .all(|(name, _)| !name.starts_with('$'))
        );
        assert!(
            report.to_text().contains("1 x SB_LUT4"),
            "{}",
            report.to_text()
        );

        // What the netlist says is what the exported JSON says.
        assert!(check_nextpnr_json(&design, top, device, &constraints).is_empty());
        let inputs = export_nextpnr(&design, top, device, &constraints).unwrap();
        assert!(inputs.json.contains("\"SB_LUT4\""), "{}", inputs.json);
        assert!(inputs.json.contains("\"LUT_INIT\""));
        // Generated *names* may start with a `$`, as Yosys' do; no cell
        // *type* may, since a `$`-type is a generic cell.
        assert!(!inputs.json.contains("\"type\": \"$"), "{}", inputs.json);
    }

    /// The flow declines what it cannot do instead of half doing it.
    #[cfg(feature = "synth")]
    #[test]
    fn the_flow_reports_what_it_cannot_take() {
        let (mut design, _top, _sources) = blinky();
        let device = target("ice40-hx1k-tq144").unwrap();
        let mut diags = Diagnostics::new();
        let err = synthesize_for(
            &mut design,
            ModuleId::from_index(42),
            device,
            &Constraints::new(),
            &FpgaOptions::default(),
            &mut diags,
        )
        .unwrap_err();
        assert_eq!(err, FlowError::NoSuchModule);

        // An invalid design is synthesis' business to reject, and the
        // flow stops there rather than mapping nonsense.
        let mut sources = SourceMap::new();
        let file = sources.add("bad.v", "").unwrap();
        let span = Span::new(file, 0, 0);
        let mut b = ModuleBuilder::new("bad", span);
        let a = b.input("a", Type::bits(4));
        let y = b.output("y", Type::bits(8));
        let a_e = b.net(a);
        b.assign(y, a_e);
        let mut design = Design::new();
        let top = design.add_module(b.finish());
        let err = synthesize_for(
            &mut design,
            top,
            device,
            &Constraints::new(),
            &FpgaOptions::default(),
            &mut diags,
        )
        .unwrap_err();
        assert_eq!(err, FlowError::Synthesis);
        assert!(err.to_string().contains("could not be synthesised"));
        assert!(diags.has_errors());
    }

    /// The netlist check finds everything nextpnr would trip over.
    #[cfg(feature = "synth")]
    #[test]
    fn the_check_finds_what_nextpnr_would_reject() {
        use crate::fpga::{IoAttrs, Origin, PinAssignment};

        let (mut design, top, _sources) = blinky();
        let device = target("ice40-hx1k-tq144").unwrap();
        let mut diags = Diagnostics::new();
        // Stopping before the rewrite to device cells leaves exactly the
        // netlist the flow used to produce: generic `$lut` and `$dff`.
        let options = FpgaOptions {
            device_cells: false,
            ..FpgaOptions::default()
        };
        let mut sources = SourceMap::new();
        let file = sources.add("c.rcf", "").unwrap();
        let mut constraints = Constraints::new();
        constraints.pins.push(PinAssignment {
            port: "led".to_owned(),
            bit: None,
            pin: "1234".to_owned(),
            io: IoAttrs::default(),
            span: Span::new(file, 0, 0),
            origin: Origin::File,
        });
        synthesize_for(&mut design, top, device, &constraints, &options, &mut diags).unwrap();
        let problems = check_nextpnr_json(&design, top, device, &constraints);
        let text: Vec<String> = problems.iter().map(NetlistProblem::to_string).collect();
        assert!(
            text.iter().any(|p| p.contains("`$lut` is a generic cell")),
            "{text:?}"
        );
        assert!(
            text.iter().any(|p| p.contains("`$dff` is a generic cell")),
            "{text:?}"
        );
        assert!(
            text.iter().any(|p| p.contains("has no package pin `1234`")),
            "{text:?}"
        );
    }

    /// A netlist with a cell the device never heard of, a port that
    /// primitive does not have and a constant no packer can tie is
    /// reported object by object.
    #[test]
    fn the_check_reads_the_device_database() {
        let mut sources = SourceMap::new();
        let file = sources.add("t.v", "").unwrap();
        let span = Span::new(file, 0, 0);
        let mut b = ModuleBuilder::new("t", span);
        let a = b.input("a", Type::bit());
        let y = b.output("y", Type::bit());
        let a_e = b.net(a);
        let x = b.constant(crate::ir::Const::x(1));
        b.cell(
            "invented",
            CellKind::Blackbox(Name::new("SB_NONESUCH")),
            vec![(Name::new("A"), a_e)],
            vec![(Name::new("Y"), y)],
        );
        b.cell(
            "wrong_port",
            CellKind::Blackbox(Name::new("SB_GB")),
            vec![(Name::new("NOT_A_PORT"), x)],
            vec![],
        );
        let mut design = Design::new();
        let top = design.add_module(b.finish());
        design.top = Some(top);
        let device = target("ice40-hx1k-tq144").unwrap();
        let problems = check_nextpnr_json(&design, top, device, &Constraints::new());
        let text: Vec<String> = problems.iter().map(NetlistProblem::to_string).collect();
        assert!(
            text.iter()
                .any(|p| p.contains("`SB_NONESUCH` is not a primitive")),
            "{text:?}"
        );
        assert!(
            text.iter()
                .any(|p| p.contains("`SB_GB` has no port `NOT_A_PORT`")),
            "{text:?}"
        );
        assert!(
            text.iter().any(|p| p.contains("the constant `x`")),
            "{text:?}"
        );
        // A family with no nextpnr says so rather than pretending.
        let generic = target("generic").unwrap();
        let problems = check_nextpnr_json(&design, top, generic, &Constraints::new());
        assert!(
            problems.iter().any(|p| p
                .message
                .contains("no nextpnr flow is known for family `generic`")),
            "{problems:?}"
        );
        assert!(constant_convention("ice40").is_some());
        assert!(constant_convention("ecp5").is_some());
        assert!(constant_convention("gowin").is_none());
        assert_eq!(
            NetlistProblem {
                object: "c".to_owned(),
                message: "why".to_owned(),
            }
            .to_string(),
            "`c`: why"
        );
    }

    /// An undriven or doubly driven net is one nextpnr cannot route, so
    /// the check reports it even though the IR is perfectly valid.
    #[test]
    fn the_check_finds_undriven_and_multiply_driven_nets() {
        let mut sources = SourceMap::new();
        let file = sources.add("t.v", "").unwrap();
        let span = Span::new(file, 0, 0);
        let mut b = ModuleBuilder::new("t", span);
        let clk = b.input("clk", Type::bit());
        let y = b.output("y", Type::bit());
        let floating = b.add_net("floating", Type::bit());
        let floating_e = b.net(floating);
        let clk_e = b.net(clk);
        b.cell(
            "gb1",
            CellKind::Blackbox(Name::new("SB_GB")),
            vec![(Name::new("USER_SIGNAL_TO_GLOBAL_BUFFER"), floating_e)],
            vec![(Name::new("GLOBAL_BUFFER_OUTPUT"), y)],
        );
        b.cell(
            "gb2",
            CellKind::Blackbox(Name::new("SB_GB")),
            vec![(Name::new("USER_SIGNAL_TO_GLOBAL_BUFFER"), clk_e)],
            vec![(Name::new("GLOBAL_BUFFER_OUTPUT"), y)],
        );
        let mut design = Design::new();
        let top = design.add_module(b.finish());
        design.top = Some(top);
        let device = target("ice40-hx1k-tq144").unwrap();
        let problems = check_nextpnr_json(&design, top, device, &Constraints::new());
        let text: Vec<String> = problems.iter().map(NetlistProblem::to_string).collect();
        assert!(text.iter().any(|p| p.contains("has 2 drivers")), "{text:?}");
        assert!(
            text.iter()
                .any(|p| p.contains("reads `floating` bit 0, which nothing drives")),
            "{text:?}"
        );
    }
}
