//! The last mapping step: generic LUTs and flip-flops become the
//! family's own primitives.
//!
//! [`super::primitives`] maps what a device does in *hard* logic (block
//! RAM, DSP, carry, IO, clock buffers) and the technology mapper
//! ([`crate::synth::techmap`]) covers everything else with generic
//! [`CellKind::Lut`] cells. What is left after those two are cells that
//! the fabric implements but that still carry Reticle's own names: a
//! `lut` and a `dff` rather than an `SB_LUT4` and an `SB_DFFESR`. A
//! place-and-route tool knows nothing about the generic ones, so
//! [`map_cells`] rewrites them into the device's primitives, with the
//! parameters those primitives take, which is the last thing between a
//! synthesised design and nextpnr.
//!
//! Everything here is driven by the device database, never by the family
//! name:
//!
//! | Generic cell | Becomes | Parameters |
//! |--------------|---------|------------|
//! | [`CellKind::Lut`] | the [`BelRole::Lut`] primitive | its declared parameter, holding the truth table |
//! | [`CellKind::Dff`] | the [`BelRole::Ff`] primitive whose `mode` matches, one per bit | the parameters that `bel` line declares |
//!
//! # LUT init ordering
//!
//! A mapped LUT's `init` has one bit per input pattern, **bit `i` being
//! the output for the pattern whose bit `j` is the value of input `j`**,
//! input 0 the least significant (see [`crate::synth::techmap`]). Both
//! families Reticle ships use exactly that order — an `SB_LUT4`'s
//! `LUT_INIT` bit `i` is the output for `{I3,I2,I1,I0} == i`, and an ECP5
//! `LUT4`'s `INIT` bit `i` for `{D,C,B,A} == i` — so the truth table is
//! written out unchanged and the *j*-th declared input port (`I0`, or
//! `A`) is fed input `j`. A family that numbered its pins the other way
//! round would need its `.dev` file to list the ports in its own order,
//! which is why the order of the `i=...` list is part of the database.
//!
//! A LUT of fewer inputs than the device's is widened rather than left
//! partly connected: the unused inputs are tied to zero and the truth
//! table is repeated `2^(K-k)` times, so the function ignores them. That
//! keeps the primitive's parameter exactly as wide as the family expects
//! (16 bits for a 4-input family), which is what the tools assume.
//!
//! # Flip-flops
//!
//! A `dff` cell is as wide as the register it came from; a fabric
//! flip-flop is one bit. A wide cell therefore becomes one primitive per
//! bit, driving one new single-bit net each, with a concatenation
//! assigned to the original net so that everything reading it is
//! undisturbed.
//!
//! Which primitive a bit gets is decided by the [`FfVariant`] the device
//! declares: the clock edge, whether there is a clock enable, and the
//! kind and polarity of the set or reset. The *value* the reset loads
//! decides set versus reset per bit, so a register reset to `8'b00010000`
//! becomes seven resetting flip-flops and one setting one.
//!
//! # Polarity the family does not have
//!
//! Every `SB_DFF*` set and reset pin is active high, and
//! `always @(posedge clk or negedge rst_n)` is how nearly all real HDL is
//! written, so matching polarity exactly would refuse most designs on
//! iCE40. It is not refused: when the device declares the same flip-flop
//! with the *other* polarity, the net feeding the pin is inverted and
//! that primitive is used. The same is done for a clock enable whose
//! polarity the family lacks (`enable_low` in a `mode` clause).
//!
//! The inverter is one of the device's own LUTs, and there is **one per
//! net**, not one per flip-flop: a reset fanning out to two hundred flops
//! costs one LUT, which is what a vendor flow does too.
//! [`CellMapReport::inverted`] lists the nets and
//! [`CellMapReport::inverters`] counts them. This mirrors
//! [`crate::asic::library`], which inserts an inverter rather than
//! refusing a polarity no standard cell has.
//!
//! # A constant on a flip-flop's data input
//!
//! A lookup table can absorb a constant input into its truth table; a
//! flip-flop's data input cannot absorb anything, so a register bit that is
//! genuinely constant — `reg [2:0] stage` for four states, where `stage[2]`
//! is always zero — needs something to **drive** that constant. On a real
//! fabric there is nothing to leave it connected to: on an ECP5 the data
//! comes off the fabric's `M` wire, and an unrouted slice input on that
//! family reads as a **one**, so the bit comes up set and the design reads a
//! value it cannot produce. That cost eight rounds of investigation on a USB
//! device that would not enumerate; `docs/fpga-trellis.md` has it in full.
//!
//! So [`map_cells`] finishes by giving every such flip-flop a driver:
//! **one lookup table per constant**, shared by every flip-flop of the
//! module that wants that value, with a truth table that is all zeros or all
//! ones and therefore ignores every input. That is what a vendor flow does —
//! nextpnr's `pack_constants` builds a `$PACKER_GND` and a `$PACKER_VCC`
//! LUT4 with `INIT` 0 and 0xFFFF — and it is what Lattice's own bitstreams
//! for a Cynthion contain, measured rather than assumed: one `SLICEA.K0`
//! with `INIT` all zeros and one with all ones per design, every input tied
//! high, feeding eight to thirty-two flip-flops each across the whole die,
//! and not one flip-flop anywhere with nothing routed to its data wire.
//! `tests/fpga_trellis.rs`'s
//! `what_lattices_own_packer_writes_for_a_constant` is that measurement.
//!
//! Three things about it are deliberate:
//!
//! - **the constant is decided on the bit-level view**
//!   ([`crate::ir::emit::BitView`]), so a constant that reaches the pin
//!   through a continuous assignment, a slice or a concatenation counts as
//!   one. The netlist builder resolves the pin the same way, which is what
//!   makes this the same question the backend would have asked;
//! - **the driver is placed like any other LUT.** Nothing here chooses a
//!   site: the cell goes into the netlist and the placer allocates it, so it
//!   cannot collide with a LUT the placer has already used, and a design with
//!   no spare LUT is a placement error with the message placement errors
//!   have;
//! - **an `x` or a `z` is not built.** There is no wire value for either, so
//!   such a pin is left as it is, and the backend refuses the flip-flop by
//!   name and position rather than inventing a level for it.
//!
//! [`CellMapReport::constants`] lists the flip-flops; the LUTs themselves
//! are counted in [`CellMapReport::primitives`] like any other.
//!
//! What is *not* fixed this way is the **clock edge**. Inverting a clock
//! makes a second clock network with its own skew and duty-cycle
//! distortion, which is a physical-design decision and not a mapper's to
//! take, so a design wanting an edge the family does not declare is still
//! reported ([`NO_FF_VARIANT`]) and left generic — as is a polarity on a
//! device that declares no LUT to invert with. Leaving such a cell
//! generic rather than approximating it is deliberate: [`super::flow`]'s
//! netlist check then reports it as not a device primitive, and the user
//! sees one honest error instead of a netlist that simulates differently
//! from the design.
//!
//! [`BelRole::Lut`]: super::device::BelRole::Lut
//! [`BelRole::Ff`]: super::device::BelRole::Ff
//! [`FfVariant`]: super::device::FfVariant

use std::collections::BTreeMap;
use std::fmt::Write as _;

use super::device::{BelKind, BelRole, BramShape, Device, FfReset, FfVariant};
use super::primitives::{
    Names, add_assign, add_cell, add_cell_in, add_net, add_net_in, const_expr, expr, net_expr,
    slice_expr,
};
use crate::diag::{Diagnostic, Diagnostics};
use crate::ir::emit::{BitView, SigBit};
use crate::ir::{
    AttrValue, Bit, Cell, CellId, CellKind, Const, Design, ExprId, ExprKind, Module, ModuleId,
    Name, NetId, Type,
};

/// Diagnostic code for a flip-flop the device has no primitive for.
pub const NO_FF_VARIANT: &str = "F0310";
/// Diagnostic code for a device that cannot express a mapped LUT.
pub const NO_LUT_PRIMITIVE: &str = "F0311";

/// What [`map_cells`] did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CellMapReport {
    /// The `MUXF7`s and `MUXF8`s a slice could not hold, made lookup tables:
    /// see `legalise_wide_muxes`.
    pub wide_tables: u32,
    /// How many of each device primitive the rewrite produced, sorted by
    /// primitive name.
    pub primitives: Vec<(String, u32)>,
    /// The cells that stayed generic, as `(cell, why)`, in cell order.
    pub declined: Vec<(String, String)>,
    /// Nets given an inverter because the device declares no flip-flop of
    /// the polarity the design asked for, as `(net, which pin it feeds)`.
    ///
    /// One entry per net, however many flip-flops share it; the inverter
    /// itself is counted in `primitives` like any other LUT.
    pub inverted: Vec<(String, String)>,
    /// Primitive pins that were a constant and now have a lookup table
    /// driving them, as `(cell, port, the constant)`, in cell order.
    ///
    /// One entry per **bit** of one pin of one cell — a block RAM's
    /// fourteen-bit address contributes one entry per constant bit — and
    /// **one LUT per constant**, shared by every pin of the module that
    /// wants that value, which is what nextpnr's `pack_constants` does and
    /// what Lattice's own bitstreams for this board contain. The LUTs
    /// themselves are counted in `primitives` like any other.
    pub constants: Vec<(String, String, Bit)>,
    /// Clock enables widened to `enable | reset` because the device's
    /// flip-flop applies its synchronous set/reset only on an enabled edge
    /// (`enable_gates_reset`, an iCE40's `SB_DFFESR`), as `(enable, reset)`.
    ///
    /// One entry per distinct pair, however many flip-flops share it; the
    /// lookup table computing it is counted in `primitives`.
    pub widened: Vec<(String, String)>,
}

impl CellMapReport {
    /// True when nothing was rewritten and nothing was declined.
    pub fn is_empty(&self) -> bool {
        self.primitives.is_empty()
            && self.declined.is_empty()
            && self.inverted.is_empty()
            && self.constants.is_empty()
            && self.widened.is_empty()
    }

    /// How many primitive pin bits were given a constant driver, which is
    /// not the number of drivers: there is one LUT per constant, not one
    /// per pin.
    pub fn constant_data_pins(&self) -> usize {
        self.constants.len()
    }

    /// How many polarity inverters were inserted, which is how many nets
    /// needed one.
    pub fn inverters(&self) -> usize {
        self.inverted.len()
    }

    /// How many instances of `primitive` were produced.
    pub fn count(&self, primitive: &str) -> u32 {
        self.primitives
            .iter()
            .find(|(name, _)| name == primitive)
            .map_or(0, |(_, n)| *n)
    }

    /// The total number of primitives produced.
    pub fn total(&self) -> u32 {
        self.primitives.iter().map(|(_, n)| *n).sum()
    }

    /// Renders the report as plain text, one line per primitive.
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        for (name, count) in &self.primitives {
            let _ = writeln!(out, "  {count} x {name}");
        }
        for (net, pin) in &self.inverted {
            let _ = writeln!(out, "  {net} inverted for the {pin} the device has");
        }
        for (en, rst) in &self.widened {
            let _ = writeln!(
                out,
                "  enable {en} widened by {rst}, a synchronous reset the device applies only on an enabled edge"
            );
        }
        for (cell, port, value) in &self.constants {
            let _ = writeln!(out, "  {cell}'s {port} is the constant {value}, now driven");
        }
        for (cell, why) in &self.declined {
            let _ = writeln!(out, "  {cell} stays generic ({why})");
        }
        out
    }

    fn bump(&mut self, primitive: &str, n: u32) {
        match self
            .primitives
            .iter_mut()
            .find(|(name, _)| name == primitive)
        {
            Some((_, count)) => *count += n,
            None => {
                self.primitives.push((primitive.to_owned(), n));
                self.primitives.sort();
            }
        }
    }
}

/// Rewrites the generic LUTs and flip-flops of `module` into `device`'s
/// primitives, in place.
///
/// Cells that are already black boxes (what [`super::map`] produced) and
/// everything else are left alone. A cell the device cannot express stays
/// as it is and is reported through `diags`; see the module docs.
pub fn map_cells(
    design: &mut Design,
    module: ModuleId,
    device: &Device,
    diags: &mut Diagnostics,
) -> CellMapReport {
    let mut report = CellMapReport::default();
    let Some(module) = design.modules.get_mut(module) else {
        return report;
    };
    map_luts(module, device, &mut report, diags);
    map_flip_flops(module, device, &mut report, diags);
    map_latches(module, device, &mut report);
    drive_constant_data(module, device, &mut report, diags);
    report.wide_tables = legalise_wide_muxes(module, device);
    report
}

/// Makes a lookup table of every `MUXF7` and `MUXF8` a slice could not hold,
/// and says how many.
///
/// A `MUXF7` reads two tables over wires that are those tables' outputs and a
/// `MUXF8` two `MUXF7`s likewise, so a cell is held only when each of its data
/// inputs is such a cell's output, read by no other multiplexer. The mapper's
/// own keep to that; one a design names need not, and one of each can claim
/// the same table. So can a carry chain, whose propagate is also that wire
/// and a rule of its own in the placer.
///
/// **What Vivado does differs and costs the same or more.** It makes a `LUT3`
/// of a named `MUXF7` with two flip-flops for data (`f7_from_ff`), and with one
/// it keeps the cell and passes the flip-flop through the free table beside it
/// (`f7_half`), which is one table either way. A `MUXF8` on flip-flops it keeps
/// and passes them through four tables and both `MUXF7`s, select wires tied
/// to ground (`f8_from_ff`), where this spends one. It copies a table two read
/// (`f7_shared`), which comes to the same count as this makes. All of it
/// is in `testdata/fpga/vivado/muxf/vivado.txt`.
fn legalise_wide_muxes(module: &mut Module, device: &Device) -> u32 {
    let (Some(mux7), Some(mux8), Some(lut)) = (
        device.bel(BelRole::Mux7).cloned(),
        device.bel(BelRole::Mux8).cloned(),
        device.bel(BelRole::Lut).cloned(),
    ) else {
        return 0;
    };
    let is = |cell: &Cell, bel: &BelKind| matches!(&cell.kind, CellKind::Blackbox(n) if n.as_str() == bel.name);
    if !module
        .cells
        .iter()
        .any(|(_, c)| is(c, &mux7) || is(c, &mux8))
    {
        return 0;
    }
    let Ok(view) = BitView::new(module) else {
        return 0;
    };
    let bit = |e: ExprId| -> Option<SigBit> {
        match view.expr_bits(e).ok()?.as_slice() {
            [b] => Some(view.canonical(*b)),
            _ => None,
        }
    };
    let mut driver: BTreeMap<usize, CellId> = BTreeMap::new();
    for (id, cell) in module.cells.iter() {
        for (_, net) in &cell.outputs {
            for b in view.net_bits(*net, cell.span).into_iter().flatten() {
                if let SigBit::Slot(s) = view.canonical(b) {
                    driver.insert(s, id);
                }
            }
        }
    }
    // What a carry chain has for a propagate: that wire is taken.
    let mut propagate: Vec<usize> = Vec::new();
    if let Some((carry, shape)) = device
        .bel(BelRole::Carry)
        .and_then(|c| c.wide_carry().map(|s| (c, s)))
    {
        for (_, cell) in module.cells.iter().filter(|(_, c)| is(c, carry)) {
            let bits = cell.input(shape.propagate).map(|e| view.expr_bits(e));
            for b in bits.into_iter().flatten().flatten() {
                if let SigBit::Slot(s) = view.canonical(b) {
                    propagate.push(s);
                }
            }
        }
    }
    let mut claimed: Vec<CellId> = Vec::new();
    let mut undone: Vec<CellId> = Vec::new();
    for (level, wanted) in [(&mux7, &lut), (&mux8, &mux7)] {
        for (id, cell) in module.cells.iter().filter(|(_, c)| is(c, level)) {
            let pin = |role: &str| level.port(role).and_then(|p| cell.input(p)).and_then(bit);
            let holds = match (pin("i0"), pin("i1"), pin("s")) {
                (Some(SigBit::Slot(a)), Some(SigBit::Slot(b)), Some(SigBit::Slot(_))) if a != b => {
                    match (driver.get(&a), driver.get(&b)) {
                        (Some(x), Some(y)) => {
                            let usable = |slot: usize, cell: CellId| {
                                is(&module.cells[cell], wanted)
                                    && !claimed.contains(&cell)
                                    && !undone.contains(&cell)
                                    && !propagate.contains(&slot)
                            };
                            let fine = usable(a, *x) && usable(b, *y);
                            if fine {
                                claimed.push(*x);
                                claimed.push(*y);
                            }
                            fine
                        }
                        _ => false,
                    }
                }
                _ => false,
            };
            if !holds {
                undone.push(id);
            }
        }
    }
    drop(view);
    let Some((init_name, _)) = lut.params.first().cloned() else {
        return 0;
    };
    let pins: Vec<Name> = lut.port_names("i").into_iter().map(Name::new).collect();
    let out = Name::new(lut.port("o").unwrap_or("O"));
    if pins.len() != 6 {
        return 0;
    }
    let count = undone.len();
    for id in undone {
        let cell = &module.cells[id];
        let span = cell.span;
        let bel = if is(cell, &mux7) { &mux7 } else { &mux8 };
        // A pin the instance left open reads low, and an output it left open
        // still has to go somewhere for the table to be a cell.
        let (i0, i1, s) = (
            bel.port("i0").and_then(|p| cell.input(p)),
            bel.port("i1").and_then(|p| cell.input(p)),
            bel.port("s").and_then(|p| cell.input(p)),
        );
        let output = cell.outputs.first().map(|(_, net)| *net);
        let name = cell.name.as_str().to_owned();
        let zero = const_expr(module, Const::zero(1), span);
        let (i0, i1, s) = (i0.unwrap_or(zero), i1.unwrap_or(zero), s.unwrap_or(zero));
        let y = match output {
            Some(net) => net,
            None => add_net(module, &format!("{name}$unread"), Type::bit(), span),
        };
        let inputs = pins
            .iter()
            .enumerate()
            .map(|(k, pin)| (pin.clone(), [i0, i1, s].get(k).copied().unwrap_or(zero)))
            .collect();
        let cell = &mut module.cells[id];
        cell.kind = CellKind::Blackbox(Name::new(lut.name.clone()));
        cell.inputs = inputs;
        cell.outputs = vec![(out.clone(), y)];
        cell.params.set(
            init_name.clone(),
            AttrValue::Const(Const::from_u64(
                crate::synth::techmap::WIDE_MUX_INIT * 0x0101_0101_0101_0101,
                64,
            )),
        );
    }
    u32::try_from(count).unwrap_or(u32::MAX)
}

// --- lookup tables ----------------------------------------------------------

/// The parameter a LUT primitive carries its truth table in, and how many
/// bits the family expects it to have.
///
/// The database states both: the primitive's first (and, for every family
/// Reticle ships, only) declared parameter is the init, and the width of
/// the default value it is declared with is the width the family expects.
fn lut_init_param(bel: &BelKind, inputs: u32) -> (Name, u32) {
    let default_width = 1u32 << inputs.min(31);
    match bel.params.first() {
        Some((name, AttrValue::Const(value))) => (Name::new(name.clone()), value.width()),
        Some((name, _)) => (Name::new(name.clone()), default_width),
        None => (Name::new("INIT"), default_width),
    }
}

fn map_luts(
    module: &mut Module,
    device: &Device,
    report: &mut CellMapReport,
    diags: &mut Diagnostics,
) {
    let luts: Vec<CellId> = module
        .cells
        .iter()
        .filter(|(_, c)| matches!(c.kind, CellKind::Lut { .. }))
        .map(|(id, _)| id)
        .collect();
    if luts.is_empty() {
        return;
    }
    let Some(bel) = device.bel(BelRole::Lut).cloned() else {
        let span = module.cells[luts[0]].span;
        diags.push(
            Diagnostic::error(format!(
                "`{}` declares no LUT primitive, so {} mapped LUT(s) stay generic",
                device.name,
                luts.len()
            ))
            .with_code(NO_LUT_PRIMITIVE)
            .with_span(span)
            .with_note("add a `bel <name> lut port i=... o=...` line to the device file"),
        );
        for id in luts {
            report.declined.push((
                module.cells[id].name.as_str().to_owned(),
                format!("`{}` declares no LUT primitive", device.name),
            ));
        }
        return;
    };
    for id in luts {
        map_lut(module, device, &bel, id, report, diags);
    }
}

/// Makes the device's `MUXF7` or `MUXF8` of a cell the technology mapper
/// tagged as one, and says whether it did.
///
/// The tag only names the hardware; the truth table must still be the
/// multiplexer's, because that table is what the mapping proof read. A cell
/// that is anything else stays a lookup table, which is right whatever it is.
fn map_wide_mux(
    module: &mut Module,
    device: &Device,
    id: CellId,
    report: &mut CellMapReport,
) -> bool {
    use crate::synth::techmap::{WIDE_MUX_ATTR, WIDE_MUX_INIT, WideMux};
    let cell = &module.cells[id];
    let role = match cell.attrs.get(WIDE_MUX_ATTR).and_then(AttrValue::as_str) {
        Some(tag) if tag == WideMux::F7.attr() => BelRole::Mux7,
        Some(tag) if tag == WideMux::F8.attr() => BelRole::Mux8,
        _ => return false,
    };
    let CellKind::Lut { k: 3, init } = &cell.kind else {
        return false;
    };
    if init.to_u64() != Some(WIDE_MUX_INIT) {
        return false;
    }
    let (Some(bel), Some(a), Some(y)) =
        (device.bel(role).cloned(), cell.input("a"), cell.output("y"))
    else {
        return false;
    };
    let (Some(i0), Some(i1), Some(s), Some(o)) =
        (bel.port("i0"), bel.port("i1"), bel.port("s"), bel.port("o"))
    else {
        return false;
    };
    let span = cell.span;
    let inputs = vec![
        (Name::new(i0), slice_expr(module, a, 0, 0, span)),
        (Name::new(i1), slice_expr(module, a, 1, 1, span)),
        (Name::new(s), slice_expr(module, a, 2, 2, span)),
    ];
    let cell = &mut module.cells[id];
    cell.kind = CellKind::Blackbox(Name::new(bel.name.clone()));
    cell.inputs = inputs;
    cell.outputs = vec![(Name::new(o), y)];
    cell.attrs.remove(WIDE_MUX_ATTR);
    report.bump(&bel.name, 1);
    true
}

fn map_lut(
    module: &mut Module,
    device: &Device,
    bel: &BelKind,
    id: CellId,
    report: &mut CellMapReport,
    diags: &mut Diagnostics,
) {
    if map_wide_mux(module, device, id, report) {
        return;
    }
    let cell = &module.cells[id];
    let CellKind::Lut { k, init } = cell.kind.clone() else {
        return;
    };
    let name = cell.name.as_str().to_owned();
    let span = cell.span;
    let (Some(a), Some(y)) = (cell.input("a"), cell.output("y")) else {
        report
            .declined
            .push((name, "the cell is not wired".to_owned()));
        return;
    };
    // A port list of one name is a bus (the generic family's `i=I`); a
    // list of several is one pin per input, input 0 first.
    let pins: Vec<Name> = bel.port_names("i").into_iter().map(Name::new).collect();
    let width = if pins.len() > 1 {
        u32::try_from(pins.len()).unwrap_or(device.lut_size)
    } else {
        device.lut_size
    };
    // The second half of the condition is not a real family's problem:
    // a truth table has 2^width bits, so a file claiming a LUT wider
    // than 16 inputs is refused rather than built.
    if k > width || width > 16 {
        diags.push(
            Diagnostic::error(format!(
                "cell `{name}` is a {k}-input LUT, but `{}` has {width}-input LUTs",
                device.name
            ))
            .with_code(NO_LUT_PRIMITIVE)
            .with_span(span)
            .with_note("map the logic with the device's LUT size"),
        );
        report
            .declined
            .push((name, format!("{k} inputs do not fit a {width}-input LUT")));
        return;
    }
    // Widen the truth table to the primitive's: repeating it once per
    // value of each added input makes the function ignore them, and the
    // added inputs are tied low.
    let copies = 1u32 << (width - k);
    let init = init.replicate(copies);
    let (param, param_width) = lut_init_param(bel, width);
    let init = if init.width() == param_width {
        init
    } else {
        init.resize(param_width)
    };

    let mut inputs: Vec<(Name, ExprId)> = Vec::new();
    if pins.len() > 1 {
        for (index, pin) in pins.iter().enumerate() {
            let bit = u32::try_from(index).unwrap_or(0);
            let value = if bit < k {
                slice_expr(module, a, bit, bit, span)
            } else {
                const_expr(module, Const::zero(1), span)
            };
            inputs.push((pin.clone(), value));
        }
    } else {
        let pin = pins.first().cloned().unwrap_or_else(|| Name::new("I"));
        let value = if k == width {
            a
        } else {
            let mut parts = vec![const_expr(module, Const::zero(width - k), span)];
            parts.push(a);
            expr(module, ExprKind::Concat(parts), span)
        };
        inputs.push((pin, value));
    }
    let out = Name::new(bel.port("o").unwrap_or("O"));

    let cell = &mut module.cells[id];
    cell.kind = CellKind::Blackbox(Name::new(bel.name.clone()));
    cell.inputs = inputs;
    cell.outputs = vec![(out, y)];
    cell.params.set(param, AttrValue::Const(init));
    report.bump(&bel.name, 1);
}

// --- flip-flops -------------------------------------------------------------

fn map_flip_flops(
    module: &mut Module,
    device: &Device,
    report: &mut CellMapReport,
    diags: &mut Diagnostics,
) {
    let ffs: Vec<CellId> = module
        .cells
        .iter()
        .filter(|(_, c)| matches!(c.kind, CellKind::Dff { .. }))
        .map(|(id, _)| id)
        .collect();
    if ffs.is_empty() {
        return;
    }
    let mut ctx = FfCtx {
        device,
        lut: device.bel(BelRole::Lut).cloned(),
        inverted: BTreeMap::new(),
        widened: BTreeMap::new(),
        names: Names::of(module),
        report,
        diags,
    };
    let mut replaced: Vec<CellId> = Vec::new();
    for id in ffs {
        if map_flip_flop(module, &mut ctx, id) {
            replaced.push(id);
        }
    }
    if !replaced.is_empty() {
        replaced.sort_unstable();
        module
            .cells
            .retain(|id, _| replaced.binary_search(&id).is_err());
    }
}

/// What flip-flop mapping carries from one cell to the next.
///
/// The inverter cache is the whole reason this exists: a reset net that
/// two hundred flip-flops read is inverted once, not two hundred times.
struct FfCtx<'a> {
    /// The device being mapped onto.
    device: &'a Device,
    /// Its LUT primitive, which is what an inverter is built from;
    /// `None` when the device declares none, in which case no polarity
    /// can be fixed and a mismatch is reported as before.
    lut: Option<BelKind>,
    /// The complement of each net, or constant part of one, that has
    /// one: by net, and by `(hi, lo)` when it is a part.
    inverted: BTreeMap<SignalKey, NetId>,
    /// Each `enable | reset` built so far, by the two signals and the
    /// reset's active level; see [`FfCtx::widen`].
    widened: BTreeMap<(SignalKey, SignalKey, bool), NetId>,
    /// The names the module uses, which every net and cell added while the
    /// flip-flops are mapped takes its own from; none is removed until they
    /// all are.
    names: Names,
    /// Where the counts, the inversions and the declines go.
    report: &'a mut CellMapReport,
    /// Where the refusals go.
    diags: &'a mut Diagnostics,
}

impl FfCtx<'_> {
    /// The expression carrying the complement of `signal`, building the
    /// inverter the first time a net asks for one.
    ///
    /// The inverter is a one-input LUT of the device's own kind, mapped
    /// by the same path as any other LUT so that it picks up the
    /// family's parameter name, its width and its pin order with no
    /// special case. `pin` names what the complement feeds, for the
    /// report.
    fn invert(
        &mut self,
        module: &mut Module,
        signal: ExprId,
        pin: &str,
        span: crate::source::Span,
    ) -> ExprId {
        let bel = self
            .lut
            .clone()
            .expect("a polarity is only flipped when the device has a LUT");
        // A part of a net is cached as well as a whole one: a reset that
        // is one bit of a vector — `compare_en_r[i]` in NewAE's `esad`,
        // read by the eight bits of a counter — was otherwise inverted
        // once per flip-flop, and every bit had a reset net of its own.
        let key = signal_key(module, signal);
        if let Some(net) = key.and_then(|key| self.inverted.get(&key)) {
            return net_expr(module, *net, span);
        }
        let base = match key {
            Some((net, None)) => format!("{}$n", module.nets[net].name),
            Some((net, Some((hi, lo)))) if hi == lo => {
                format!("{}${lo}$n", module.nets[net].name)
            }
            Some((net, Some((hi, lo)))) => format!("{}${hi}_{lo}$n", module.nets[net].name),
            None => "ff$n".to_owned(),
        };
        let out = add_net_in(module, &mut self.names, &base, Type::bit(), span);
        let cell = add_cell_in(
            module,
            &mut self.names,
            &format!("{base}$inv"),
            CellKind::Lut {
                k: 1,
                // Bit `i` is the output for input pattern `i`: a one for
                // a zero in, a zero for a one in.
                init: Const::from_u64(0b01, 2),
            },
            vec![(Name::new("a"), signal)],
            vec![(Name::new("y"), out)],
            span,
        );
        map_lut(module, self.device, &bel, cell, self.report, self.diags);
        let named = match key {
            Some(key) => {
                self.inverted.insert(key, out);
                key_name(module, key)
            }
            None => base,
        };
        self.report.inverted.push((named, pin.to_owned()));
        net_expr(module, out, span)
    }

    /// The expression carrying `en | rst` — the clock enable, or the
    /// set/reset at its active level `rst_active_high` — building the
    /// lookup table the first time a pair asks for it.
    ///
    /// This is what makes a flip-flop whose synchronous reset acts only
    /// on an enabled edge (`enable_gates_reset`) behave like the
    /// reset-wins `dff` it is given: with the enable widened, an edge with
    /// the reset asserted is always an enabled one, so the reset is never
    /// lost, and an edge with neither holds as before. Both signals are in
    /// the IR's polarity, so the result is an active-high enable that
    /// [`FfCtx::control`] then inverts if the primitive wants it low.
    fn widen(
        &mut self,
        module: &mut Module,
        en: ExprId,
        rst: ExprId,
        rst_active_high: bool,
        span: crate::source::Span,
    ) -> ExprId {
        let bel = self
            .lut
            .clone()
            .expect("an enable is only widened when the device has a LUT");
        let key = signal_key(module, en)
            .zip(signal_key(module, rst))
            .map(|(e, r)| (e, r, rst_active_high));
        if let Some(net) = key.and_then(|key| self.widened.get(&key)) {
            return net_expr(module, *net, span);
        }
        let (en_name, rst_name) = match key {
            Some((e, r, _)) => (key_name(module, e), key_name(module, r)),
            None => ("ff_en".to_owned(), "ff_rst".to_owned()),
        };
        let base = format!("{en_name}$or${rst_name}").replace(['[', ']', ':'], "_");
        let out = add_net_in(module, &mut self.names, &base, Type::bit(), span);
        // Input 0 is the enable and input 1 the reset; bit `i` of the
        // table is the output for pattern `i`.
        let mut init = 0u64;
        for pattern in 0..4u64 {
            let en_on = pattern & 1 == 1;
            let rst_on = (pattern >> 1 & 1 == 1) == rst_active_high;
            if en_on || rst_on {
                init |= 1 << pattern;
            }
        }
        let a = expr(module, ExprKind::Concat(vec![rst, en]), span);
        let cell = add_cell_in(
            module,
            &mut self.names,
            &format!("{base}$lut"),
            CellKind::Lut {
                k: 2,
                init: Const::from_u64(init, 4),
            },
            vec![(Name::new("a"), a)],
            vec![(Name::new("y"), out)],
            span,
        );
        map_lut(module, self.device, &bel, cell, self.report, self.diags);
        if let Some(key) = key {
            self.widened.insert(key, out);
        }
        self.report.widened.push((en_name, rst_name));
        net_expr(module, out, span)
    }

    /// The clock enable and set/reset one bit presents to its primitive,
    /// inverted where that primitive's pin has the other polarity.
    fn control(
        &mut self,
        module: &mut Module,
        matched: &FfMatch,
        signals: (Option<ExprId>, Option<ExprId>),
        span: crate::source::Span,
    ) -> (Option<ExprId>, Option<ExprId>) {
        let (en, rst) = signals;
        let en = match (matched.invert_enable, en) {
            (true, Some(e)) => Some(self.invert(module, e, "clock enable", span)),
            (_, other) => other,
        };
        let rst = match (matched.invert_reset, rst) {
            (true, Some(e)) => Some(self.invert(module, e, "set/reset", span)),
            (_, other) => other,
        };
        (en, rst)
    }
}

/// One device flip-flop that can implement what a bit asked for, and
/// which of its inputs has to be inverted on the way in.
struct FfMatch {
    /// The primitive to instantiate.
    bel: BelKind,
    /// True when the set/reset net must be inverted first.
    invert_reset: bool,
    /// True when the clock-enable net must be inverted first.
    invert_enable: bool,
    /// True when the primitive applies its synchronous set/reset only on
    /// an enabled edge, so its enable must be `en | rst` for it to behave
    /// as the reset-wins `dff` it replaces (see [`FfCtx::widen`]).
    widen_enable: bool,
}

/// A net, or a constant part of one, as the caches of [`FfCtx`] key it.
type SignalKey = (NetId, Option<(u32, u32)>);

/// The net, or constant part of one, that `signal` reads, when it is that
/// simple.
fn signal_key(module: &Module, signal: ExprId) -> Option<SignalKey> {
    match &module.expr(signal).kind {
        ExprKind::Net(net) => Some((*net, None)),
        ExprKind::Slice { base, hi, lo } => module
            .expr(*base)
            .as_net()
            .map(|net| (net, Some((*hi, *lo)))),
        _ => None,
    }
}

/// How a report names a [`SignalKey`]: `rst`, `bus[3]` or `bus[7:4]`.
fn key_name(module: &Module, key: SignalKey) -> String {
    match key {
        (net, None) => module.nets[net].name.as_str().to_owned(),
        (net, Some((hi, lo))) if hi == lo => format!("{}[{lo}]", module.nets[net].name),
        (net, Some((hi, lo))) => format!("{}[{hi}:{lo}]", module.nets[net].name),
    }
}

/// The device flip-flop to use for `want`, inverting a set/reset or a
/// clock enable when that is what it takes.
///
/// Candidates are tried in order of cost: the exact variant first, then
/// one inversion, then two; and then the same four with the synchronous
/// set/reset gated by the enable, which costs a lookup table per enable and
/// reset pair (see [`FfCtx::widen`]). The clock edge is never inverted; see
/// the module docs.
fn resolve_variant(device: &Device, want: FfVariant, can_invert: bool) -> Option<FfMatch> {
    let gated = want.with_gated_reset();
    let options: [(Option<FfVariant>, bool, bool, bool); 8] = [
        (Some(want), false, false, false),
        (want.with_flipped_reset(), true, false, false),
        (want.with_flipped_enable(), false, true, false),
        (
            want.with_flipped_reset()
                .and_then(FfVariant::with_flipped_enable),
            true,
            true,
            false,
        ),
        (gated, false, false, true),
        (
            gated.and_then(FfVariant::with_flipped_reset),
            true,
            false,
            true,
        ),
        (
            gated.and_then(FfVariant::with_flipped_enable),
            false,
            true,
            true,
        ),
        (
            gated
                .and_then(FfVariant::with_flipped_reset)
                .and_then(FfVariant::with_flipped_enable),
            true,
            true,
            true,
        ),
    ];
    for (variant, invert_reset, invert_enable, widen_enable) in options {
        let Some(variant) = variant else { continue };
        if (invert_reset || invert_enable || widen_enable) && !can_invert {
            continue;
        }
        if let Some(bel) = device.ff_variant(variant) {
            return Some(FfMatch {
                bel: bel.clone(),
                invert_reset,
                invert_enable,
                widen_enable,
            });
        }
    }
    None
}

/// The variant bit `bit` of `cell` needs.
fn variant_of(kind: &CellKind, bit: u32) -> FfVariant {
    let CellKind::Dff {
        clk_pos,
        has_enable,
        reset,
    } = kind
    else {
        return FfVariant::plain();
    };
    FfVariant {
        clk_pos: *clk_pos,
        has_enable: *has_enable,
        // The IR's clock enable is active high; a family whose only
        // enable pin is active low gets an inverter, not a refusal.
        enable_active_high: true,
        reset: reset.as_ref().map(|r| FfReset {
            asynchronous: r.asynchronous,
            // An `x` in the reset value is a don't-care; taking it as a
            // zero keeps the flip-flop the simpler of the two.
            sets: r.value.bit(bit) == Bit::One,
            active_high: r.active_high,
        }),
        // A Reticle `dff`'s synchronous reset wins over its enable.
        enable_gates_reset: false,
    }
}

/// Maps one flip-flop; returns true when the original cell is to be
/// removed because per-bit primitives replaced it.
fn map_flip_flop(module: &mut Module, ctx: &mut FfCtx<'_>, id: CellId) -> bool {
    let device = ctx.device;
    let cell = &module.cells[id];
    let kind = cell.kind.clone();
    let name = cell.name.as_str().to_owned();
    let span = cell.span;
    let (Some(clk), Some(d), Some(q)) = (cell.input("clk"), cell.input("d"), cell.output("q"))
    else {
        ctx.report
            .declined
            .push((name, "the cell is not wired".to_owned()));
        return false;
    };
    let en = cell.input("en");
    let rst = cell.input("rst");
    let width = module.nets.get(q).and_then(|n| n.ty.width()).unwrap_or(1);
    let init = match module.nets.get(q).and_then(|n| n.attrs.get("init")) {
        Some(AttrValue::Const(c)) => Some(c.clone()),
        _ => None,
    };

    // Every bit must be mappable before anything is rewritten, so that a
    // register with one impossible bit is reported whole rather than left
    // half converted.
    let can_invert = ctx.lut.is_some();
    let mut matches: Vec<FfMatch> = Vec::with_capacity(usize::try_from(width).unwrap_or(0));
    for bit in 0..width {
        let variant = variant_of(&kind, bit);
        match resolve_variant(device, variant, can_invert) {
            Some(matched) => matches.push(matched),
            None => {
                ctx.diags.push(
                    Diagnostic::error(format!(
                        "`{}` has no flip-flop with {}",
                        device.name,
                        variant.describe()
                    ))
                    .with_code(NO_FF_VARIANT)
                    .with_span(span)
                    .with_note(format!(
                        "flip-flop `{name}`{} needs one, and stays a generic cell that a place-and-route tool will reject",
                        if width > 1 { format!(" (bit {bit})") } else { String::new() }
                    ))
                    .with_note(format!(
                        "`{}` declares {}",
                        device.name,
                        declared_variants(device)
                    )),
                );
                ctx.report.declined.push((
                    name,
                    format!(
                        "`{}` has no flip-flop with {}",
                        device.name,
                        variant.describe()
                    ),
                ));
                return false;
            }
        }
    }

    // A primitive whose synchronous reset waits for the enable is given
    // `en | rst` as its enable, built once for the whole register.
    let wide_en = match (en, rst, &kind) {
        (
            Some(e),
            Some(r),
            CellKind::Dff {
                reset: Some(reset), ..
            },
        ) if matches.iter().any(|m| m.widen_enable) => {
            Some(ctx.widen(module, e, r, reset.active_high, span))
        }
        _ => None,
    };
    let en_for = |matched: &FfMatch| if matched.widen_enable { wide_en } else { en };

    if width == 1 {
        let matched = &matches[0];
        let (en, rst) = ctx.control(module, matched, (en_for(matched), rst), span);
        let bel = &matched.bel;
        let mut inputs = vec![
            (Name::new(bel.port("clk").unwrap_or("C")), clk),
            (Name::new(bel.port("d").unwrap_or("D")), d),
        ];
        connect_control(module, bel, &mut inputs, en, rst, span);
        let out = Name::new(bel.port("q").unwrap_or("Q"));
        let cell = &mut module.cells[id];
        cell.kind = CellKind::Blackbox(Name::new(bel.name.clone()));
        cell.inputs = inputs;
        cell.outputs = vec![(out, q)];
        set_params(cell, bel);
        set_init(cell, bel, init.as_ref(), 0);
        ctx.report.bump(&bel.name, 1);
        return false;
    }

    let mut bits = Vec::with_capacity(usize::try_from(width).unwrap_or(0));
    for bit in 0..width {
        let matched = &matches[usize::try_from(bit).unwrap_or(0)];
        let (en, rst) = ctx.control(module, matched, (en_for(matched), rst), span);
        let bel = &matched.bel;
        let net = add_net_in(
            module,
            &mut ctx.names,
            &format!("{name}$q{bit}"),
            Type::bit(),
            span,
        );
        let d_bit = slice_expr(module, d, bit, bit, span);
        let mut inputs = vec![
            (Name::new(bel.port("clk").unwrap_or("C")), clk),
            (Name::new(bel.port("d").unwrap_or("D")), d_bit),
        ];
        connect_control(module, bel, &mut inputs, en, rst, span);
        let new = add_cell_in(
            module,
            &mut ctx.names,
            &format!("{name}$ff{bit}"),
            CellKind::Blackbox(Name::new(bel.name.clone())),
            inputs,
            vec![(Name::new(bel.port("q").unwrap_or("Q")), net)],
            span,
        );
        set_params(&mut module.cells[new], bel);
        set_init(&mut module.cells[new], bel, init.as_ref(), bit);
        ctx.report.bump(&bel.name, 1);
        bits.push(net_expr(module, net, span));
    }
    bits.reverse();
    let value = expr(module, ExprKind::Concat(bits), span);
    add_assign(module, q, value, span);
    true
}

/// Adds the enable and set/reset inputs a variant has, tying an input the
/// primitive has but the flip-flop does not to its inactive level.
fn connect_control(
    module: &mut Module,
    bel: &BelKind,
    inputs: &mut Vec<(Name, ExprId)>,
    en: Option<ExprId>,
    rst: Option<ExprId>,
    span: crate::source::Span,
) {
    let variant = bel.ff.unwrap_or_else(FfVariant::plain);
    if let Some(port) = bel.port("en") {
        let value = match (variant.has_enable, en) {
            (true, Some(en)) => Some(en),
            // The primitive has a clock-enable pin but this variant does
            // not use it (an ECP5 `TRELLIS_FF` with `CEMUX="1"`): hold it
            // high so the flop always captures.
            (false, _) => Some(const_expr(module, Const::ones(1), span)),
            (true, None) => None,
        };
        if let Some(value) = value {
            inputs.push((Name::new(port), value));
        }
    }
    if let Some(port) = bel.port("rst") {
        let value = match (variant.reset, rst) {
            (Some(_), Some(rst)) => Some(rst),
            // Likewise for an unused set/reset pin: drive it to the level
            // that does nothing, which is the inactive one.
            (None, _) => Some(const_expr(module, Const::zero(1), span)),
            (Some(_), None) => None,
        };
        if let Some(value) = value {
            inputs.push((Name::new(port), value));
        }
    }
}

/// Gives a flip-flop primitive the power-up value its register declares,
/// bit `bit` of the `init` its output net carries, in the one-bit `INIT`
/// parameter the device declares for it; a primitive with no such
/// parameter, or a bit the register leaves unknown, keeps the device's
/// default.
///
/// The defaults are the primitives' own — on the 7 series `FDRE` and
/// `FDCE` power up at 0, `FDSE` and `FDPE` at 1 — and until this every
/// flip-flop took them, so a register's declared initial value was lost
/// whenever it disagreed. NewAE's Husky declares `reg presamp_running =
/// 1'b0;` and sets it synchronously, which maps to an `FDSE`: it came up
/// at 1, which with no presamples it is never cleared from, and that shut
/// the gate every ADC sample leaves the fast FIFO through, so no capture
/// ever finished on the part.
fn set_init(cell: &mut Cell, bel: &BelKind, init: Option<&Const>, bit: u32) {
    let Some(init) = init else { return };
    let value = match init.bit(bit) {
        Bit::One => Const::ones(1),
        Bit::Zero => Const::zero(1),
        _ => return,
    };
    let declared = bel.params.iter().any(|(key, value)| {
        key == "INIT" && matches!(value, AttrValue::Const(c) if c.width() == 1)
    });
    if declared {
        cell.params.set(Name::new("INIT"), AttrValue::Const(value));
    }
}

/// Copies the parameters the device declares for a primitive onto a cell.
fn set_params(cell: &mut Cell, bel: &BelKind) {
    for (key, value) in &bel.params {
        cell.params.set(Name::new(key.clone()), value.clone());
    }
}

// --- latches ------------------------------------------------------------------

/// The device's latch primitive that a reset drives to `one`: `LDPE` or `LDCE`
/// on the 7 series, told apart by what their `INIT` defaults to.
fn latch_bel(device: &Device, one: bool) -> Option<BelKind> {
    let wanted = if one { Bit::One } else { Bit::Zero };
    device
        .bels
        .iter()
        .find(|b| {
            b.role == BelRole::Latch
                && b.params.iter().any(|(key, value)| {
                    key == "INIT" && matches!(value, AttrValue::Const(c) if c.bit(0) == wanted)
                })
        })
        .cloned()
}

/// What one `$dlatch` is, once its enable and its data have been read.
struct LatchShape {
    /// The primitive: [`latch_bel`] of what `rst` drives it to.
    bel: BelKind,
    /// The gate.
    gate: ExprId,
    /// The gate's sense is low, which is a slice's `CLKINV`.
    gate_inverted: bool,
    /// The data.
    data: ExprId,
    /// The set or reset, if it has one.
    rst: Option<ExprId>,
}

/// Replaces the `$dlatch` cell `id` with one primitive per bit.
fn emit_latch(
    module: &mut Module,
    id: CellId,
    shape: &LatchShape,
    report: Option<&mut CellMapReport>,
) {
    let cell = &module.cells[id];
    let name = cell.name.as_str().to_owned();
    let span = cell.span;
    let Some(q) = cell.output("q") else { return };
    let width = module.nets.get(q).and_then(|n| n.ty.width()).unwrap_or(1);
    let init = match module.nets.get(q).and_then(|n| n.attrs.get("init")) {
        Some(AttrValue::Const(c)) => Some(c.clone()),
        _ => None,
    };
    let bel = &shape.bel;
    let mut bits = Vec::with_capacity(usize::try_from(width).unwrap_or(0));
    for bit in 0..width {
        let d_bit = if width == 1 {
            shape.data
        } else {
            slice_expr(module, shape.data, bit, bit, span)
        };
        let net = if width == 1 {
            q
        } else {
            add_net(module, &format!("{name}$q{bit}"), Type::bit(), span)
        };
        let mut inputs = vec![
            (Name::new(bel.port("clk").unwrap_or("G")), shape.gate),
            (Name::new(bel.port("d").unwrap_or("D")), d_bit),
        ];
        // Not `connect_control`: a latch has no `FfVariant` to say which of
        // the two it uses. An unused enable is high and an unused reset low,
        // which a slice reads with both of its use bits clear.
        if let Some(port) = bel.port("en") {
            let high = const_expr(module, Const::ones(1), span);
            inputs.push((Name::new(port), high));
        }
        if let Some(port) = bel.port("rst") {
            let reset = shape
                .rst
                .unwrap_or_else(|| const_expr(module, Const::zero(1), span));
            inputs.push((Name::new(port), reset));
        }
        let new = add_cell(
            module,
            &format!("{name}$l{bit}"),
            CellKind::Blackbox(Name::new(bel.name.clone())),
            inputs,
            vec![(Name::new(bel.port("q").unwrap_or("Q")), net)],
            span,
        );
        set_params(&mut module.cells[new], bel);
        set_init(&mut module.cells[new], bel, init.as_ref(), bit);
        if shape.gate_inverted {
            module.cells[new]
                .params
                .set(Name::new("IS_G_INVERTED"), 1i64);
        }
        bits.push(net_expr(module, net, span));
    }
    if let Some(report) = report {
        report.bump(&bel.name, width);
    }
    if width > 1 {
        bits.reverse();
        let value = expr(module, ExprKind::Concat(bits), span);
        add_assign(module, q, value, span);
    }
}

/// The `$dlatch` cells whose enable and data say a slice's latch has a pin or
/// a polarity for them, as those primitives, while the cells that say so are
/// still there to read. The lookup table mapper would otherwise fold them
/// into a table on the gate.
///
/// Gives every flip-flop whose set or reset the device has only in the other
/// polarity that polarity now, before the lookup tables are mapped, with a
/// `not` cell in front of its `rst`; returns how many flip-flops it changed.
///
/// [`map_cells`] would do the same after the mapping, with an inverter table
/// of its own: a level of logic and a wire between the table that computes
/// the reset and the pin, on every path through it. Before the mapping the
/// `not` is one more node for the mapper, which takes it into the table that
/// computes the reset, or into two tables where the reset is read both ways
/// (`CutOptions::duplicate_complements`). NewAE's `esad` resets its
/// counters with `if (!(armed && ready && ...))`, which was a table, a
/// wire and an inverter before 68 reset pins. A reset that a flip-flop
/// drives still takes an inverter table, as Vivado's netlist has one too.
///
/// Only a flip-flop whose every bit `resolve_variant` maps with the reset
/// inverted and the enable as it is; anything else is left to [`map_cells`].
pub fn flip_reset_polarities(module: &mut Module, device: &Device) -> usize {
    if device.bel(BelRole::Lut).is_none() {
        return 0;
    }
    let ffs: Vec<CellId> = module
        .cells
        .iter()
        .filter(|(_, c)| matches!(&c.kind, CellKind::Dff { reset: Some(_), .. }))
        .map(|(id, _)| id)
        .collect();
    let mut names = Names::of(module);
    let mut inverted: BTreeMap<(NetId, Option<(u32, u32)>), NetId> = BTreeMap::new();
    let mut flipped = 0usize;
    for id in ffs {
        let cell = &module.cells[id];
        let (Some(rst), Some(q)) = (cell.input("rst"), cell.output("q")) else {
            continue;
        };
        let width = module.nets.get(q).and_then(|n| n.ty.width()).unwrap_or(1);
        let kind = cell.kind.clone();
        let every = (0..width).all(|bit| {
            resolve_variant(device, variant_of(&kind, bit), true)
                .is_some_and(|m| m.invert_reset && !m.invert_enable)
        });
        if !every {
            continue;
        }
        let span = cell.span;
        let key = match &module.expr(rst).kind {
            ExprKind::Net(net) => Some((*net, None)),
            ExprKind::Slice { base, hi, lo } => module
                .expr(*base)
                .as_net()
                .map(|net| (net, Some((*hi, *lo)))),
            _ => None,
        };
        let out = match key.and_then(|key| inverted.get(&key)) {
            Some(net) => *net,
            None => {
                let base = match key {
                    Some((net, None)) => format!("{}$rn", module.nets[net].name),
                    Some((net, Some((hi, lo)))) => {
                        format!("{}${hi}_{lo}$rn", module.nets[net].name)
                    }
                    None => "ff$rn".to_owned(),
                };
                let out = add_net_in(module, &mut names, &base, Type::bit(), span);
                add_cell_in(
                    module,
                    &mut names,
                    &format!("{base}$not"),
                    CellKind::Not,
                    vec![(Name::new("a"), rst)],
                    vec![(Name::new("y"), out)],
                    span,
                );
                if let Some(key) = key {
                    inverted.insert(key, out);
                }
                out
            }
        };
        let complement = net_expr(module, out, span);
        let cell = &mut module.cells[id];
        if let CellKind::Dff {
            reset: Some(reset), ..
        } = &mut cell.kind
        {
            reset.active_high = !reset.active_high;
        }
        for (port, value) in cell.inputs.iter_mut() {
            if port.as_str() == "rst" {
                *value = complement;
            }
        }
        flipped += 1;
    }
    flipped
}

/// A flip-flop whose clock is the complement of a net takes that net on the
/// other edge, and returns how many were turned round.
///
/// `wire nclk = ~clk; always @(posedge nclk)`, or a module given `.clk(~clk)`,
/// is a register on `clk`'s falling edge, and Vivado builds it as one: the
/// inverter goes into the flip-flop's own clock inverter (`IS_C_INVERTED`,
/// which this flow writes as an `FD*_1`). Left as it was written, the
/// complement was a lookup table driving a global buffer of its own: a second
/// clock tree, later than the first by a table and its routes, which no
/// constraint named, so every register on it was in no clock's domain and
/// neither started nor ended a timed path. Until 2026-12-12 it was built so,
/// and a path from such a register to one on `clk` was missing from every
/// estimate.
///
/// Only where the device has the flip-flop on the other edge for every bit,
/// so that a family with one edge keeps its inverter and its message. The
/// `not` is left for whatever else reads it, and swept when nothing does.
pub fn fold_clock_inverters(module: &mut Module, device: &Device) -> usize {
    let mut inverts: BTreeMap<NetId, ExprId> = BTreeMap::new();
    for (_, cell) in module.cells.iter() {
        if matches!(cell.kind, CellKind::Not)
            && let (Some(a), Some(y)) = (cell.input("a"), cell.output("y"))
            && module.nets.get(y).and_then(|n| n.ty.width()).unwrap_or(1) == 1
        {
            inverts.insert(y, a);
        }
    }
    if inverts.is_empty() {
        return 0;
    }
    let ffs: Vec<CellId> = module
        .cells
        .iter()
        .filter(|(_, c)| matches!(c.kind, CellKind::Dff { .. }))
        .map(|(id, _)| id)
        .collect();
    let can_invert = device.bel(BelRole::Lut).is_some();
    let mut folded = 0usize;
    for id in ffs {
        let cell = &module.cells[id];
        let (Some(clk), Some(q)) = (cell.input("clk"), cell.output("q")) else {
            continue;
        };
        let Some(source) = module
            .exprs
            .get(clk)
            .and_then(|e| e.as_net())
            .and_then(|net| inverts.get(&net).copied())
        else {
            continue;
        };
        let mut kind = cell.kind.clone();
        if let CellKind::Dff { clk_pos, .. } = &mut kind {
            *clk_pos = !*clk_pos;
        }
        let width = module.nets.get(q).and_then(|n| n.ty.width()).unwrap_or(1);
        if !(0..width)
            .all(|bit| resolve_variant(device, variant_of(&kind, bit), can_invert).is_some())
        {
            continue;
        }
        let cell = &mut module.cells[id];
        cell.kind = kind;
        for (port, value) in cell.inputs.iter_mut() {
            if port.as_str() == "clk" {
                *value = source;
            }
        }
        folded += 1;
    }
    folded
}

/// Three shapes, each what Vivado's synthesis makes of the same source
/// (`testdata/fpga/vivado/slice_cells/infer_latch_*`):
///
/// | source | cells | becomes |
/// |---|---|---|
/// | `if (!g) l = d;` | `en = !g` | `LDCE`, `G = g`, `IS_G_INVERTED` |
/// | `if (r) l = 0; else if (g) l = d;` | `en = r \\| g`, `d = !r & d` (or a `mux` when wide) | `LDCE`, `CLR = r` |
/// | `if (r) l = 1; else if (g) l = d;` | `en = r \\| g`, `d = r \\| d` (or a `mux`) | `LDPE`, `PRE = r` |
///
/// The second and third are not only smaller. With a lookup table on the gate
/// the latch is opened by a function of two signals, which may glitch; on the
/// pins the clear is the slice's own. Anything else stays a `$dlatch` for
/// [`map_cells`], with its enable a lookup table, as Vivado leaves an
/// `if (a && b)` (`infer_latch_en`).
pub fn shape_latches(module: &mut Module, device: &Device) {
    let (Some(ldce), Some(ldpe)) = (latch_bel(device, false), latch_bel(device, true)) else {
        return;
    };
    // Which cell drives each net with what, for the kinds a shape is built of.
    let mut drivers: BTreeMap<NetId, CellId> = BTreeMap::new();
    for (id, cell) in module.cells.iter() {
        if matches!(
            cell.kind,
            CellKind::Not | CellKind::And | CellKind::Or | CellKind::Mux
        ) && let Some(out) = cell.output("y")
        {
            drivers.insert(out, id);
        }
    }
    let net_of = |module: &Module, e: ExprId| module.exprs.get(e).and_then(|e| e.as_net());
    let of_kind = |module: &Module, e: ExprId, kind: fn(&CellKind) -> bool| {
        let net = net_of(module, e)?;
        let id = *drivers.get(&net)?;
        kind(&module.cells[id].kind).then_some(id)
    };
    // The bits an expression reads, for an expression that is a net or part
    // of one: `sr[2]` written twice is two expressions and one wire.
    let wire_of = |module: &Module, e: ExprId| -> Option<(NetId, Option<(u32, u32)>)> {
        let expr = module.exprs.get(e)?;
        match &expr.kind {
            ExprKind::Net(net) => Some((*net, None)),
            ExprKind::Slice { base, hi, lo } => {
                Some((module.expr(*base).as_net()?, Some((*hi, *lo))))
            }
            ExprKind::Index { base, index } => {
                let bit = u32::try_from(module.expr(*index).as_const()?.to_u64()?).ok()?;
                Some((module.expr(*base).as_net()?, Some((bit, bit))))
            }
            _ => None,
        }
    };
    let same = |module: &Module, a: ExprId, b: ExprId| {
        a == b || matches!((wire_of(module, a), wire_of(module, b)), (Some(x), Some(y)) if x == y)
    };
    let inverse_of = |module: &Module, e: ExprId| {
        let id = of_kind(module, e, |k| matches!(k, CellKind::Not))?;
        module.cells[id].input("a")
    };
    let latches: Vec<CellId> = module
        .cells
        .iter()
        .filter(|(_, c)| matches!(c.kind, CellKind::Dlatch))
        .map(|(id, _)| id)
        .collect();
    let mut replaced = Vec::new();
    for id in latches {
        let cell = &module.cells[id];
        let (Some(en), Some(d)) = (cell.input("en"), cell.input("d")) else {
            continue;
        };
        // The data with `reset` taken out, and what `reset` drives it to.
        let unset = |module: &Module, reset: ExprId| -> Option<(ExprId, bool)> {
            if let Some(mux) = of_kind(module, d, |k| matches!(k, CellKind::Mux)) {
                let mux = &module.cells[mux];
                let (data, held, s) = (mux.input("a")?, mux.input("b")?, mux.input("s")?);
                if !same(module, s, reset) {
                    return None;
                }
                let value = module.expr(held).as_const()?;
                let width = value.width();
                if (0..width).all(|bit| value.bit(bit) == Bit::Zero) {
                    return Some((data, false));
                }
                if (0..width).all(|bit| value.bit(bit) == Bit::One) {
                    return Some((data, true));
                }
                return None;
            }
            if let Some(and) = of_kind(module, d, |k| matches!(k, CellKind::And)) {
                let and = &module.cells[and];
                let (a, b) = (and.input("a")?, and.input("b")?);
                let complement = |x: ExprId| {
                    inverse_of(module, x).is_some_and(|i| same(module, i, reset))
                        || inverse_of(module, reset).is_some_and(|i| same(module, i, x))
                };
                if complement(a) {
                    return Some((b, false));
                }
                if complement(b) {
                    return Some((a, false));
                }
                return None;
            }
            let or = of_kind(module, d, |k| matches!(k, CellKind::Or))?;
            let or = &module.cells[or];
            let (a, b) = (or.input("a")?, or.input("b")?);
            if same(module, a, reset) {
                return Some((b, true));
            }
            if same(module, b, reset) {
                return Some((a, true));
            }
            None
        };
        let mut gate = en;
        let mut data = d;
        let mut rst = None;
        let mut one = false;
        if let Some(or) = of_kind(module, en, |k| matches!(k, CellKind::Or)) {
            let or = &module.cells[or];
            if let (Some(a), Some(b)) = (or.input("a"), or.input("b")) {
                for (reset, g) in [(a, b), (b, a)] {
                    if let Some((plain, sets)) = unset(module, reset) {
                        gate = g;
                        data = plain;
                        rst = Some(reset);
                        one = sets;
                        break;
                    }
                }
            }
        }
        let inverted = inverse_of(module, gate);
        let shape = LatchShape {
            bel: if one { ldpe.clone() } else { ldce.clone() },
            gate: inverted.unwrap_or(gate),
            gate_inverted: inverted.is_some(),
            data,
            rst,
        };
        if shape.rst.is_some() || shape.gate_inverted {
            emit_latch(module, id, &shape, None);
            replaced.push(id);
        }
    }
    if !replaced.is_empty() {
        module.cells.retain(|id, _| !replaced.contains(&id));
    }
}

/// Every `$dlatch` left becomes the device's [`BelRole::Latch`] primitive that
/// resets to zero, one per bit: the enable on its gate, its own enable tied
/// high and its reset tied low, which is what Vivado makes of the same source
/// (`testdata/fpga/vivado/slice_cells/infer_latch`).
///
/// A device with no such primitive leaves the cell generic, and a later step
/// says so: every family but the 7 series, today.
fn map_latches(module: &mut Module, device: &Device, report: &mut CellMapReport) {
    let Some(bel) = latch_bel(device, false) else {
        return;
    };
    let latches: Vec<CellId> = module
        .cells
        .iter()
        .filter(|(_, c)| matches!(c.kind, CellKind::Dlatch))
        .map(|(id, _)| id)
        .collect();
    let mut replaced = Vec::new();
    for id in latches {
        let cell = &module.cells[id];
        let (Some(en), Some(d), true) = (
            cell.input("en"),
            cell.input("d"),
            cell.output("q").is_some(),
        ) else {
            let name = cell.name.as_str().to_owned();
            report
                .declined
                .push((name, "the cell is not wired".to_owned()));
            continue;
        };
        let shape = LatchShape {
            bel: bel.clone(),
            gate: en,
            gate_inverted: false,
            data: d,
            rst: None,
        };
        emit_latch(module, id, &shape, Some(report));
        replaced.push(id);
    }
    if !replaced.is_empty() {
        module.cells.retain(|id, _| !replaced.contains(&id));
    }
}

// --- a constant on a primitive's input pin ----------------------------------

/// Whether a family *designs* this pin to take a constant, so leaving one
/// on it is correct rather than the defect [`drive_constant_data`] exists
/// to prevent.
///
/// This is the whole exception list, and every entry is a mechanism that
/// has been read somewhere rather than a guess. Anything not named here
/// gets a driver, which is the safe default: a pin nothing drives does not
/// read the constant it was given — on an ECP5 it reads a **one** and on
/// the 7 series the database says every `IMUX` reads `VCC_WIRE` — so
/// "needs a driver" is the answer to assume when nothing says otherwise.
///
/// | Pin | What absorbs the constant |
/// |---|---|
/// | any input of a `lut` | the **truth table**. [`map_lut`] widens a narrow table so the function ignores the tied inputs, and Lattice's own packer does the same thing from the other end — `SLICE<l>.<X><n>MUX = 1` on every unused input, with the value folded into `INIT`, in all 4262 carry halves of this board's own bitstreams |
/// | a `ff`'s `clk`, `en`, `rst` | a **mux bit the backend writes**. On an ECP5 `SLICE<l>.CEMUX = 1` and `LSR<c>.LSRMUX`; on the 7 series a cleared `CEUSEDMUX` ties `CE` to one and a cleared `SRUSEDMUX` ties `SR` to zero, which is exactly what a flip-flop with no enable and no reset wants. Only `d` has no such bit, and `d` is what this pass was written for (the 7 series excepted since 2026-12-09: `xc7.dev` says `absorbs d`, and `xray::ffdata` ties the slice's bypass input instead) |
/// | a `carry`'s `ci` | **dedicated metal** from the cell below. Nothing outside the chain may drive it, and a lookup table on one would describe a connection the fabric has not got |
/// | a `carry`'s `cyinit` | the pin a family designs as its way in: [`WideCarry`](super::device::WideCarry) is "the chain goes on `ci` and the constant on `init`" |
/// | a wide `carry`'s `p` and `di` | **the lane's own truth table.** These two roles exist only on the [`WideCarry`](super::device::WideCarry) shape — a 7-series `CARRY4`'s `S` and `DI` — and `src/fpga/xray/carry.rs` already puts a constant propagate into a lookup table of that lane and a constant generate into the *lower half* of it, because `DI` is reached from the slice's own `O5` and not from general routing. A driver elsewhere would cost a lookup table and a route to get to a pin the fabric wires short. The narrow shapes' operands (`a`, `b`, `i0`, `i1`) are **not** here: those are the pins that cost a board |
/// | an `io`'s `oe` / `oen` | the **direction recipe**. Which of `IBUF`/`OBUF`/`IOBUF` a port gets, and which `BASE_TYPE` value an ECP5 pad gets, is decided from this pin; the ECP5 then ties the wire itself (`CIB.JB0MUX`), and that tie is on every Cynthion bitstream this flow has put in a part |
/// | an `io`'s `pad` | it reaches the outside world, not the fabric, and `Netlist::off_fabric` already says so |
/// | any `clk` | a clock is not a data pin. A lookup table on one would be a clock arriving on general routing, which both fabric backends refuse by name — so a constant here is reported, not papered over |
/// | every pin of a `gb` | its `i` is a clock, and its `en` is a constant **this flow puts there on purpose**: [`super::primitives`] ties an ECP5 `DCCA`'s `CE` high because nothing gates a clock here, and leaving it unconnected would let the tool decide what an unenabled clock buffer does. A lookup table on it would ask the router for a path into a clock buffer's enable for no defect at all |
///
/// A `dsp` and a `pll` are not `bel` lines — they are shapes of their own
/// — so they never reach this list, and the pins they hold at a constant
/// are the ones their own `tie` clause names: a declaration that the
/// *silicon* drives them, which `src/fpga/xray/cmt.rs` then reads off the
/// pin to pick the site's inverter bits.
///
/// The table above is what every family has in common. A family with a
/// mechanism another family has not got names the pin in its own `.dev`
/// file instead, with an `absorbs` clause, and
/// [`BelKind::absorbs_constant`] is consulted first — which is how a
/// 7-series `OBUF`'s data pin gets a driver while an ECP5 `TRELLIS_IO`'s
/// does not.
///
/// **That one is a real disagreement with the vendor and is deliberate.**
/// `ecppack` writes `CIB.J<x>MUX` for **not one** of the 318 output pads
/// of `analyzer.bit`, `selftest.bit` and `facedancer.bit`, on the data
/// wire or the tristate wire: it routes its constant lookup table into
/// every one of them instead, which is what
/// `tests/fpga_trellis.rs`'s
/// `what_lattices_own_packer_writes_for_a_constant_on_a_pad` measures. The
/// tie this flow writes instead is in every bitstream it has put in a
/// Cynthion, including the one whose `R4` holds a constant zero and which
/// a USB host enumerates — so it is measured on **silicon**, where the
/// vendor's answer is measured in somebody else's file. Replacing
/// something that works on a part with something that works on a part is
/// churn, and the part is the better instrument. The 7 series has no such
/// field, so there the constant is built.
fn absorbs_constant(bel: &BelKind, port: &str) -> bool {
    if bel.absorbs_constant(port) {
        return true;
    }
    match bel.role {
        BelRole::Lut | BelRole::GlobalBuffer => true,
        // A shift register's address and enable are tied by the backend, as a
        // block RAM's are: a one is what the wire reads undriven and a zero
        // comes from `GND_WIRE` (`xray::srl`).
        BelRole::Ff | BelRole::Latch | BelRole::Srl32 | BelRole::Srl16 => port != "d",
        BelRole::Carry => matches!(port, "ci" | "cyinit" | "p" | "di") || port.ends_with("clk"),
        _ => matches!(port, "oe" | "oen" | "pad") || port.ends_with("clk"),
    }
}

/// Whether a block RAM pin of abstract role `role` needs a driver on a
/// block of this shape.
///
/// A `bram` block is not a `bel` line — it is declared by its own block
/// with a `port` map of abstract roles (`clk`, `en`, `addr`, `din`,
/// `dout`, `we`, `rst`) — so it is asked separately, and the answer is
/// narrower than for a `bel`: **its address, on a family whose own `.dev`
/// file states what the bits below the word address must read.**
///
/// That clause is `pad` on a `mode` line, and the ECP5 is the family that
/// has one:
///
/// ```text
/// mode 18 1024 param DATA_WIDTH_A=18 DATA_WIDTH_B=18 addr 4 pad 4'b0011 …
/// ```
///
/// A `DP16KD` in 18-bit mode addresses its words through `AD[13:4]` and
/// **reads** `AD[3:0]`, which must be `0011`. Two of those four bits are a
/// constant zero, nothing routed them, and an unrouted input on that
/// family is a **one** — so every 18-bit block RAM this flow built
/// addressed its contents through `1111`. Driving them is the fix.
///
/// A family that states no `pad` is read as not reading those bits, and
/// **that is a reading rather than a measurement.** It is the right one
/// for the two families whose libraries say so — a `RAMB18E1` in 18-bit
/// mode uses `ADDRARDADDR[13:4]` and an `SB_RAM40_4K` in 8-bit mode
/// `ADDR[8:0]`, with the rest unused — but it is their documentation
/// speaking and not this project's instrument. What makes it safe to rely
/// on: nextpnr ties those bits to zero on both families, so a netlist that
/// goes out to nextpnr gets them driven there, and on the 7 series
/// `XrayFabric::configure_block_rams` now gives an unused address bit the
/// idle policy, so a contended ground fan can no longer fail a build over
/// one.
///
/// The other roles stay with the backends' own tie passes, which is what
/// those were written for, and the gap that leaves is named in
/// `tests/fpga_constants.rs`.
fn bram_pin_needs_a_driver(role: &str, shape: &BramShape) -> bool {
    role == "addr"
        && shape
            .mode_layouts
            .iter()
            .any(|layout| layout.addr_pad.is_some())
}

/// Every `(primitive, port)` of `device` that a constant may not be left
/// on, from the device's own declarations and from nothing else.
fn pins_needing_a_driver(device: &Device) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for bel in &device.bels {
        for (role, names) in &bel.ports {
            if absorbs_constant(bel, role) {
                continue;
            }
            for name in names.split(',').filter(|n| !n.is_empty()) {
                out.push((bel.name.clone(), name.to_owned()));
            }
        }
    }
    for bram in &device.block_rams {
        for port in &bram.port_map {
            for (role, name) in &port.signals {
                if bram_pin_needs_a_driver(role, bram) {
                    out.push((bram.name.clone(), name.clone()));
                }
            }
        }
    }
    // A family declares its one flip-flop once per parameter set — an ECP5
    // has thirty-six `TRELLIS_FF` lines, and three `bram` blocks per device
    // say the same two ports — so the same `(primitive, port)` pair arrives
    // many times, and a cell would be given a driver once per line.
    out.sort();
    out.dedup();
    out
}

/// Gives every pin that is a constant and cannot absorb one something that
/// drives it: one lookup table per constant, shared by every cell of the
/// module that asks for that value.
///
/// Which pins those are is [`absorbs_constant`]'s answer, read off the
/// device's own port maps: **every input of every primitive except the
/// ones a family designs to take a constant**. The default is the one that
/// is safe, because the fault this prevents is silent — a netlist has no
/// unrouted wires, so a constant pin evaluates to the constant in every
/// simulation, every exhaustive model check and every SAT proof in this
/// tree, and the bitstream decodes perfectly either way.
///
/// See the module docs for why a fabric flip-flop cannot absorb a constant
/// the way a lookup table can, and
/// `tests/fpga_trellis.rs`'s `what_lattices_own_packer_writes_for_a_constant`
/// for the vendor bitstreams this shape was read out of.
///
/// # The five pins that were added one defect at a time
///
/// A flip-flop's data input is the pin this was written for. A distributed
/// RAM's inputs are in exactly the same position and for a sharper reason:
/// an unrouted lookup-table input is *tied high* on this family
/// (`SLICE<l>.<X><n>MUX = 1`), so a write-data or address bit left as a
/// constant zero would read as a one, and a memory addressed one word off
/// is not something a structural check would notice. Every input of a
/// `lutram` primitive is therefore given a real driver, which is what
/// nextpnr's `pack_constants` does for all of them.
///
/// A **carry** element's inputs were the third case and the expensive one.
/// `cnt + 1` is an adder whose second operand is a constant, so thirty-one
/// of its thirty-two `b` pins are a constant **zero** — and a constant on
/// a carry cell's operand pin is not a wire anything routes, so on an ECP5
/// every one of them read as a **one** and the chain computed `cnt - 1`.
/// Nothing off the part could see it: the design synthesised, placed,
/// routed, and every set bit of its bitstream decoded back through the
/// database into the arcs the router chose, while the exhaustive check in
/// `src/fpga/primitives.rs` and the SAT proof in `tests/fpga_carry.rs`
/// both passed. What found it was a Cynthion that stopped enumerating.
///
/// A **block RAM's address** and an **output buffer's data** are the
/// fourth and fifth, and they are the reason this is now a rule with a
/// short list of exceptions rather than a list of three roles:
///
/// - an ECP5 `DP16KD` in 18-bit mode wants `AD[3:0] = 0011`, which
///   `src/fpga/devices/ecp5.dev` states as `pad 4'b0011`. Two of those
///   four bits are a constant **zero**, nothing routed them, and an
///   unrouted input on that family reads as a one — so every 18-bit
///   block RAM this flow built addressed its contents through `AD[3:0]`
///   reading `1111`. That is the `lutram` fault again, in the hard block,
///   and no test of this flow's own output could have seen it. It is
///   driven now, and only on the family whose file states the value:
///   [`bram_pin_needs_a_driver`] says why;
/// - an output buffer's data pin had nothing anywhere on the 7 series.
///   `assign led = 1'b1` left the pad's input unrouted and the pad came
///   out **low** on a Basys 3 — the opposite symptom to the ECP5's, from
///   the same cause, with no diagnostic on either. It is built now.
///
/// The two families' answers differ and that is the point of the
/// `absorbs` clause: an ECP5 pad's data wire *can* be tied, in the `CIB`
/// tile beside it, and that tie is in every bitstream this flow has put in
/// a Cynthion — so `ecp5.dev` says `absorbs dout` and this pass leaves it
/// alone there. A 7-series `OBUF` has no such field.
///
/// The 7-series block RAM address is not fixed here at all, and that is
/// worth being exact about. Those bits are ones the block does **not**
/// read, and what went wrong was the post-route tie pass failing a build
/// over them: it hunts a free `GND_WIRE -> GFAN<n>` path, an interconnect
/// tile has exactly **two** such fans for its 48 inputs and the router
/// competes for both, so whether a build succeeded depended on where the
/// block landed. `examples/basys3/ssd1306_console.v` failed on `097a1d4`
/// (at one placement, though it was recorded as nine: see
/// `docs/fpga-xray.md`), and `selftest.v` is the design
/// `docs/fpga-xray.md` records building, then not, then building again. The
/// remedy there is `src/fpga/xray/bram.rs`'s `unused_address_bit`, which
/// gives such a bit the idle policy instead — no lookup table and no route
/// for a bit nothing reads.
///
/// A pin the element could absorb the constant into — an ECP5 `CCU2C`
/// lane whose `INIT` could be rewritten, which is what `ecppack` does —
/// would be cheaper by a net, and is not done: the driver is correct on
/// every family and the folding would be correct on one.
fn drive_constant_data(
    module: &mut Module,
    device: &Device,
    report: &mut CellMapReport,
    diags: &mut Diagnostics,
) {
    let Some(lut) = device.bel(BelRole::Lut).cloned() else {
        // No LUT to build a constant out of. The backend refuses such a
        // flip-flop rather than writing one that comes up wrong; see
        // `TrellisFabric::configure_registers`.
        return;
    };
    let data_ports = pins_needing_a_driver(device);
    if data_ports.is_empty() {
        return;
    }
    // The pins of which a one is the backend's and a zero is a table of the
    // cell's own, not the module's shared one (`BelKind::absorbs_one`).
    let own_zero: Vec<(&str, &str)> = device
        .bels
        .iter()
        .flat_map(|bel| {
            bel.absorbs_one.iter().flat_map(move |role| {
                bel.ports
                    .iter()
                    .filter(move |(r, _)| r == role)
                    .flat_map(|(_, names)| names.split(',').filter(|n| !n.is_empty()))
                    .map(move |name| (bel.name.as_str(), name))
            })
        })
        .collect();
    // Which pin asks for which constant, decided on the bit-level view so
    // that a constant reaching the pin through a continuous assignment, a
    // slice or a concatenation counts as one — and **per bit**, because a
    // block RAM's address arrives as one fourteen-bit pin of which four
    // bits are the constant.
    let mut wanted: Vec<(CellId, String, Vec<Option<Bit>>, bool)> = Vec::new();
    match BitView::new(module) {
        Ok(view) => {
            for (id, cell) in module.cells.iter() {
                let CellKind::Blackbox(primitive) = &cell.kind else {
                    continue;
                };
                for (_, port) in data_ports
                    .iter()
                    .filter(|(name, _)| name == primitive.as_str())
                {
                    // An output port of the cell is not in `inputs`, which
                    // is how a role name that means an input on one
                    // primitive and an output on another is told apart: an
                    // `io`'s `dout` carries the design's value *to* the
                    // pad, a `lutram`'s `dout` is what it reads back.
                    let Some(d) = cell.input(port) else { continue };
                    let Ok(bits) = view.expr_bits(d) else {
                        continue;
                    };
                    let own = own_zero.contains(&(primitive.as_str(), port.as_str()));
                    let values: Vec<Option<Bit>> = bits
                        .iter()
                        .map(|bit| match view.canonical(*bit) {
                            // A one the backend applies itself stays a
                            // constant on the pin.
                            SigBit::Const(Bit::One) if own => None,
                            // An `x` or a `z` is not built: there is no
                            // wire value for either, so the pin is left as
                            // it is and the backend names it.
                            SigBit::Const(value @ (Bit::Zero | Bit::One)) => Some(value),
                            _ => None,
                        })
                        .collect();
                    if values.iter().any(Option::is_some) {
                        wanted.push((id, port.clone(), values, own));
                    }
                }
            }
        }
        // A module whose assignments do not resolve is not this pass's
        // problem to report: the netlist builder says so with a span.
        Err(_) => return,
    }

    let mut zero: Option<NetId> = None;
    let mut one: Option<NetId> = None;
    for (id, port, values, own) in wanted {
        let span = module.cells[id].span;
        let name = module.cells[id].name.as_str().to_owned();
        let Some(old) = module.cells[id].input(&port) else {
            continue;
        };
        // A pin with some constant bits and some real ones keeps the real
        // ones, and they are taken off a net rather than off the original
        // expression: a block RAM's address arrives as a concatenation, and
        // slicing *that* ten times would repeat the whole concatenation ten
        // times in everything downstream reads.
        let width = u32::try_from(values.len()).unwrap_or(1);
        let kept = values.iter().any(Option::is_none).then(|| {
            let net = add_net(module, &format!("{name}${port}"), Type::bits(width), span);
            add_assign(module, net, old, span);
            net_expr(module, net, span)
        });
        // One expression per bit, least significant first: the shared
        // driver where the bit was a constant, the pin's own bit where it
        // was not.
        let mut parts: Vec<ExprId> = Vec::with_capacity(values.len());
        for (index, value) in values.iter().enumerate() {
            let bit = u32::try_from(index).unwrap_or(0);
            let Some(value) = value else {
                let base = kept.unwrap_or(old);
                parts.push(slice_expr(module, base, bit, bit, span));
                continue;
            };
            // A table of the cell's own, named after it, where the family
            // says so: placed in the cell's own lane, it reaches the pin
            // over the slice's wire and is never routed.
            let net = if own {
                let base = format!("{name}$zero");
                constant_lut(module, device, &lut, *value, &base, span, report, diags)
            } else {
                let held = if *value == Bit::One {
                    &mut one
                } else {
                    &mut zero
                };
                match *held {
                    Some(net) => net,
                    None => {
                        let base = if *value == Bit::One {
                            "const1"
                        } else {
                            "const0"
                        };
                        let net =
                            constant_lut(module, device, &lut, *value, base, span, report, diags);
                        *held = Some(net);
                        net
                    }
                }
            };
            parts.push(net_expr(module, net, span));
            report.constants.push((name.clone(), port.clone(), *value));
        }
        // `Concat` is most significant first.
        parts.reverse();
        let driven = if parts.len() == 1 {
            parts[0]
        } else {
            expr(module, ExprKind::Concat(parts), span)
        };
        if let Some((_, slot)) = module.cells[id]
            .inputs
            .iter_mut()
            .find(|(p, _)| p.as_str() == port)
        {
            *slot = driven;
        }
    }
}

/// One lookup table of the device's own kind whose output is `value`
/// whatever its inputs do, and the net it drives.
///
/// A one-input LUT with both halves of its truth table equal to `value`:
/// after [`map_lut`] widens it to the family's size the whole table is
/// `value`, so the function ignores every input. That is what makes it
/// safe on a fabric that ties an unrouted LUT input high — the value does
/// not depend on what the inputs read — and it is the shape Lattice's own
/// packer writes, an `INIT` of all zeros or all ones with every input
/// tied.
#[allow(
    clippy::too_many_arguments,
    reason = "the table, its value and name, and where to say what"
)]
fn constant_lut(
    module: &mut Module,
    device: &Device,
    bel: &BelKind,
    value: Bit,
    base: &str,
    span: crate::source::Span,
    report: &mut CellMapReport,
    diags: &mut Diagnostics,
) -> NetId {
    let one = value == Bit::One;
    let out = add_net(module, base, Type::bit(), span);
    let init = if one { Const::ones(2) } else { Const::zero(2) };
    let a = const_expr(module, Const::zero(1), span);
    let cell = add_cell(
        module,
        &format!("{base}$lut"),
        CellKind::Lut { k: 1, init },
        vec![(Name::new("a"), a)],
        vec![(Name::new("y"), out)],
        span,
    );
    map_lut(module, device, bel, cell, report, diags);
    out
}

/// The flip-flop primitives a device declares, as a sentence.
fn declared_variants(device: &Device) -> String {
    let mut names: Vec<&str> = Vec::new();
    for (bel, _) in device.ff_variants() {
        if !names.contains(&bel.name.as_str()) {
            names.push(bel.name.as_str());
        }
    }
    if names.is_empty() {
        return "no flip-flop at all".to_owned();
    }
    format!(
        "{} ({} variant(s))",
        names.join(", "),
        device.ff_variants().count()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fpga::target;
    use crate::ir::Reset;
    use crate::ir::builder::ModuleBuilder;
    use crate::ir::validate::validate;
    use crate::source::{SourceMap, Span};

    fn span() -> (SourceMap, Span) {
        let mut map = SourceMap::new();
        let file = map.add("top.v", "").unwrap();
        let span = Span::new(file, 0, 0);
        (map, span)
    }

    /// **A tag names hardware and the truth table has the last word.** What the
    /// mapping proof read is the table; a cell tagged as a `MUXF7` over any
    /// other function must stay the table it is. Would catch the tag being
    /// taken on trust, which nothing else would, since the mapper's own never
    /// disagree.
    #[test]
    fn a_tagged_table_with_another_function_stays_a_table() {
        use crate::synth::techmap::{WIDE_MUX_ATTR, WIDE_MUX_INIT};
        for (init, want) in [(WIDE_MUX_INIT, "MUXF7"), (0xCB, "LUT6")] {
            let (_map, span) = span();
            let mut b = ModuleBuilder::new("top", span);
            let a = b.input("a", Type::bits(3));
            let y = b.add_net("y", Type::bit());
            let a_e = b.net(a);
            let id = b.cell(
                "l",
                CellKind::Lut {
                    k: 3,
                    init: Const::from_u64(init, 8),
                },
                vec![(Name::new("a"), a_e)],
                vec![(Name::new("y"), y)],
            );
            let mut design = Design::new();
            let top = design.add_module(b.finish());
            design.modules[top].cells[id]
                .attrs
                .set(WIDE_MUX_ATTR, AttrValue::String("F7".to_owned()));
            let device = target("xc7a35t-cpg236").expect("the device");
            let mut diags = Diagnostics::new();
            let report = map_luts_only(&mut design, top, device, &mut diags);
            assert_eq!(report.count(want), 1, "init {init:#x}: {report:?}");
            assert!(!diags.has_errors());
        }
    }

    /// Only the lookup table half of [`map_cells`], with nothing else to read.
    fn map_luts_only(
        design: &mut Design,
        top: ModuleId,
        device: &Device,
        diags: &mut Diagnostics,
    ) -> CellMapReport {
        let mut report = CellMapReport::default();
        map_luts(&mut design.modules[top], device, &mut report, diags);
        report
    }

    /// A module with one LUT and one flip-flop of the given shape.
    fn design_with(kind: CellKind, width: u32) -> (Design, ModuleId, SourceMap) {
        let (map, span) = span();
        let mut b = ModuleBuilder::new("top", span);
        let clk = b.input("clk", Type::bit());
        let rst = b.input("rst", Type::bit());
        let en = b.input("en", Type::bit());
        let a = b.input("a", Type::bits(2));
        let q = b.output("q", Type::bits(width));
        let lut_out = b.add_net("lut_out", Type::bit());
        let a_e = b.net(a);
        b.cell(
            "l",
            CellKind::Lut {
                k: 2,
                // a & !b: pattern 01 only.
                init: Const::from_u64(0b0010, 4),
            },
            vec![(Name::new("a"), a_e)],
            vec![(Name::new("y"), lut_out)],
        );
        let lut_e = b.net(lut_out);
        let d = b.replicate(width, lut_e);
        let mut inputs = vec![(Name::new("clk"), b.net(clk)), (Name::new("d"), d)];
        if let CellKind::Dff {
            has_enable, reset, ..
        } = &kind
        {
            if *has_enable {
                inputs.push((Name::new("en"), b.net(en)));
            }
            if reset.is_some() {
                inputs.push((Name::new("rst"), b.net(rst)));
            }
        }
        b.cell("r", kind, inputs, vec![(Name::new("q"), q)]);
        let mut design = Design::new();
        let top = design.add_module(b.finish());
        design.top = Some(top);
        (design, top, map)
    }

    /// A module whose register's top bits are a constant: one LUT feeds bit
    /// 0 and `value` is concatenated above it, so bits 1.. are a flip-flop
    /// whose data input is a constant and nothing else.
    fn design_with_constant_bits(width: u32, value: Bit) -> (Design, ModuleId, SourceMap) {
        let (map, span) = span();
        let mut b = ModuleBuilder::new("top", span);
        let clk = b.input("clk", Type::bit());
        let a = b.input("a", Type::bits(2));
        let q = b.output("q", Type::bits(width));
        let lut_out = b.add_net("lut_out", Type::bit());
        let a_e = b.net(a);
        b.cell(
            "l",
            CellKind::Lut {
                k: 2,
                init: Const::from_u64(0b0010, 4),
            },
            vec![(Name::new("a"), a_e)],
            vec![(Name::new("y"), lut_out)],
        );
        let lut_e = b.net(lut_out);
        // A concatenation is most significant part first, so the constants
        // are the top bits and the LUT is bit 0.
        let top_bits = if value == Bit::One {
            b.constant(Const::ones(width - 1))
        } else {
            b.constant(Const::zero(width - 1))
        };
        let d = b.concat(vec![top_bits, lut_e]);
        let clk_e = b.net(clk);
        b.cell(
            "r",
            CellKind::Dff {
                clk_pos: true,
                has_enable: false,
                reset: None,
            },
            vec![(Name::new("clk"), clk_e), (Name::new("d"), d)],
            vec![(Name::new("q"), q)],
        );
        let mut design = Design::new();
        let top = design.add_module(b.finish());
        design.top = Some(top);
        (design, top, map)
    }

    /// The net a cell's port is connected to, or `None` when it is not a
    /// plain net.
    fn port_net(design: &Design, top: ModuleId, cell: &str, port: &str) -> Option<String> {
        let module = design.module(top);
        let (_, cell) = module.cells.iter().find(|(_, c)| c.name.as_str() == cell)?;
        let e = cell.input(port)?;
        let net = module.expr(e).as_net()?;
        Some(module.nets[net].name.as_str().to_owned())
    }

    fn cells_named(design: &Design, top: ModuleId, primitive: &str) -> usize {
        design
            .module(top)
            .cells
            .iter()
            .filter(|(_, c)| matches!(&c.kind, CellKind::Blackbox(n) if n.as_str() == primitive))
            .count()
    }

    /// A flip-flop whose data input is the constant zero gets a lookup table
    /// that makes the zero, because an unrouted slice input on an ECP5 reads
    /// as a **one** and the flop would otherwise come up set. This is the
    /// defect that kept a USB device from enumerating for eight rounds; see
    /// `docs/fpga-trellis.md`.
    #[test]
    fn a_constant_on_a_flip_flops_data_input_gets_a_driver() {
        let (mut design, top, _map) = design_with_constant_bits(2, Bit::Zero);
        let mut diags = Diagnostics::new();
        let device = target("ecp5-45f-CABGA381").unwrap();
        let report = map_cells(&mut design, top, device, &mut diags);
        assert_eq!(diags.len(), 0, "{:?}", diags.iter().next());
        assert!(!validate(&design).has_errors());

        // Two flip-flops, and the mapped LUT plus one for the constant.
        assert_eq!(cells_named(&design, top, "TRELLIS_FF"), 2);
        assert_eq!(report.count("LUT4"), 2);
        assert_eq!(
            report.constants,
            vec![("r$ff1".to_owned(), "DI".to_owned(), Bit::Zero)],
            "one flip-flop asked for a constant, and it is the top bit"
        );
        assert_eq!(report.constant_data_pins(), 1);
        assert!(
            report
                .to_text()
                .contains("r$ff1's DI is the constant 0, now driven"),
            "{}",
            report.to_text()
        );

        // The flop's data comes off the driver's net, and that driver is a
        // LUT4 whose truth table is all zeros however its inputs read.
        assert_eq!(
            port_net(&design, top, "r$ff1", "DI").as_deref(),
            Some("const0")
        );
        let driver = design
            .module(top)
            .cells
            .iter()
            .find(|(_, c)| c.name.as_str() == "const0$lut")
            .map(|(_, c)| c.clone())
            .expect("the constant driver is in the netlist");
        let Some(AttrValue::Const(init)) = driver.params.get("INIT") else {
            panic!("no INIT on the constant driver");
        };
        assert_eq!(init.width(), 16);
        assert_eq!(init.to_u64(), Some(0x0000));
        assert_eq!(
            driver
                .inputs
                .iter()
                .map(|(n, _)| n.as_str())
                .collect::<Vec<_>>(),
            ["A", "B", "C", "D"],
            "every input is connected, so nothing is left for the fabric to decide"
        );
    }

    /// The constant one is the same shape with the other truth table — and
    /// on an ECP5 it costs no `INIT` bits at all, since all ones is what the
    /// field defaults to. It is built anyway, because *why* an undriven wire
    /// reads as a one is a property of the silicon and not something a
    /// netlist should depend on.
    #[test]
    fn a_constant_one_gets_a_driver_of_its_own() {
        let (mut design, top, _map) = design_with_constant_bits(2, Bit::One);
        let mut diags = Diagnostics::new();
        let device = target("ecp5-45f-CABGA381").unwrap();
        let report = map_cells(&mut design, top, device, &mut diags);
        assert_eq!(diags.len(), 0, "{:?}", diags.iter().next());
        assert!(!validate(&design).has_errors());
        assert_eq!(
            report.constants,
            vec![("r$ff1".to_owned(), "DI".to_owned(), Bit::One)]
        );
        assert_eq!(
            port_net(&design, top, "r$ff1", "DI").as_deref(),
            Some("const1")
        );
        let driver = design
            .module(top)
            .cells
            .iter()
            .find(|(_, c)| c.name.as_str() == "const1$lut")
            .map(|(_, c)| c.clone())
            .expect("the constant driver is in the netlist");
        let Some(AttrValue::Const(init)) = driver.params.get("INIT") else {
            panic!("no INIT on the constant driver");
        };
        assert_eq!(init.to_u64(), Some(0xFFFF));
    }

    /// One driver per constant, not one per flip-flop, which is what
    /// nextpnr's `pack_constants` does and what Lattice's own bitstreams for
    /// a Cynthion contain: one `SLICEA.K0` feeding eight, twelve, eighteen
    /// or thirty-two flip-flops across the whole die.
    #[test]
    fn every_flip_flop_wanting_the_same_constant_shares_one_driver() {
        let (mut design, top, _map) = design_with_constant_bits(5, Bit::Zero);
        let mut diags = Diagnostics::new();
        let device = target("ecp5-45f-CABGA381").unwrap();
        let report = map_cells(&mut design, top, device, &mut diags);
        assert_eq!(diags.len(), 0, "{:?}", diags.iter().next());
        assert!(!validate(&design).has_errors());
        assert_eq!(report.constant_data_pins(), 4, "bits 1 to 4 are the zero");
        assert_eq!(report.count("LUT4"), 2, "the mapped one and one constant");
        assert_eq!(
            cells_named(&design, top, "LUT4"),
            2,
            "and no second copy of the constant in the module either"
        );
        for bit in 1..5 {
            assert_eq!(
                port_net(&design, top, &format!("r$ff{bit}"), "DI").as_deref(),
                Some("const0"),
                "bit {bit}"
            );
        }
    }

    /// A device whose file declares no LUT cannot have a constant built for
    /// it, and the pass says nothing rather than half-doing it. The backend
    /// is what refuses such a flip-flop, by name and position.
    #[test]
    fn a_device_with_no_lut_gets_no_constant_driver() {
        let (mut design, top, _map) = design_with_constant_bits(2, Bit::Zero);
        let mut diags = Diagnostics::new();
        let mut device = target("ecp5-45f-CABGA381").unwrap().clone();
        device.bels.retain(|bel| bel.role != BelRole::Lut);
        let report = map_cells(&mut design, top, &device, &mut diags);
        assert!(report.constants.is_empty());
        assert_eq!(
            port_net(&design, top, "r$ff1", "DI"),
            None,
            "the data input is still the constant it was"
        );
    }

    /// A register's declared power-up value reaches its primitive's `INIT`.
    /// Two bits of a synchronously *set* register, so each becomes an
    /// `FDSE`, whose own default is 1: bit 0 is declared 0 and must say
    /// so, bit 1 is declared 1. The flip-flop mapper used to copy only the
    /// device's defaults, and NewAE's Husky came up with a register its
    /// source starts at 0 holding 1, which stopped every capture. Would
    /// catch the `init` ignored again or taken from the wrong bit; would
    /// not catch a bitstream writer that dropped the parameter, which
    /// `fpga_xray` pins.
    #[test]
    fn a_registers_initial_value_becomes_its_flip_flops_init() {
        let (mut design, top, _map) = design_with(
            CellKind::Dff {
                clk_pos: true,
                has_enable: false,
                reset: Some(crate::ir::Reset {
                    asynchronous: false,
                    active_high: true,
                    value: Const::ones(2),
                }),
            },
            2,
        );
        let q = design.module(top).net_by_name("q").unwrap();
        design.modules[top].nets[q]
            .attrs
            .set("init", AttrValue::Const(Const::from_u64(0b10, 2)));
        let mut diags = Diagnostics::new();
        let device = target("xc7a35t-cpg236").unwrap();
        map_cells(&mut design, top, device, &mut diags);
        let init = |name: &str| {
            let (_, cell) = design
                .module(top)
                .cells
                .iter()
                .find(|(_, c)| c.name.as_str() == name)
                .unwrap();
            assert!(matches!(&cell.kind, CellKind::Blackbox(n) if n.as_str() == "FDSE"));
            cell.params.get("INIT").cloned()
        };
        assert_eq!(init("r$ff0"), Some(AttrValue::Const(Const::zero(1))));
        assert_eq!(init("r$ff1"), Some(AttrValue::Const(Const::ones(1))));
    }

    #[test]
    fn a_lut_becomes_the_family_primitive() {
        let (mut design, top, _map) = design_with(
            CellKind::Dff {
                clk_pos: true,
                has_enable: false,
                reset: None,
            },
            1,
        );
        let mut diags = Diagnostics::new();
        let device = target("ice40-hx1k-tq144").unwrap();
        let report = map_cells(&mut design, top, device, &mut diags);
        assert_eq!(diags.len(), 0);
        assert_eq!(cells_named(&design, top, "SB_LUT4"), 1);
        assert_eq!(report.count("SB_LUT4"), 1);
        assert!(!validate(&design).has_errors());

        let cell = design
            .module(top)
            .cells
            .iter()
            .find(|(_, c)| matches!(&c.kind, CellKind::Blackbox(n) if n.as_str() == "SB_LUT4"))
            .map(|(_, c)| c.clone())
            .unwrap();
        // Four pins, the two unused ones tied low, in pin order.
        let pins: Vec<&str> = cell.inputs.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(pins, ["I0", "I1", "I2", "I3"]);
        // `a & !b` over two inputs is 4'b0010; repeated four times it is
        // 16'b0010_0010_0010_0010 = 0x2222, which is what a four-input
        // SB_LUT4 ignoring I2 and I3 computes.
        let init = cell.params.get("LUT_INIT").unwrap();
        let AttrValue::Const(init) = init else {
            panic!("LUT_INIT is not a constant: {init:?}")
        };
        assert_eq!(init.width(), 16);
        assert_eq!(init.to_u64(), Some(0x2222));
    }

    #[test]
    fn a_wide_flip_flop_becomes_one_primitive_per_bit() {
        let (mut design, top, _map) = design_with(
            CellKind::Dff {
                clk_pos: true,
                has_enable: true,
                reset: Some(Reset {
                    asynchronous: false,
                    active_high: true,
                    // Bit 1 is set, the others are reset.
                    value: Const::from_u64(0b0010, 4),
                }),
            },
            4,
        );
        let mut diags = Diagnostics::new();
        let device = target("ice40-hx1k-tq144").unwrap();
        let report = map_cells(&mut design, top, device, &mut diags);
        assert_eq!(diags.len(), 0, "{:?}", diags.iter().next());
        assert_eq!(cells_named(&design, top, "SB_DFFESR"), 3);
        assert_eq!(cells_named(&design, top, "SB_DFFESS"), 1);
        assert_eq!(report.count("SB_DFFESR"), 3);
        assert!(!validate(&design).has_errors());
        assert!(report.to_text().contains("3 x SB_DFFESR"));
    }

    #[test]
    fn an_ecp5_flip_flop_carries_its_muxes() {
        let (mut design, top, _map) = design_with(
            CellKind::Dff {
                clk_pos: false,
                has_enable: false,
                reset: Some(Reset {
                    asynchronous: true,
                    active_high: false,
                    value: Const::zero(1),
                }),
            },
            1,
        );
        let mut diags = Diagnostics::new();
        let device = target("ecp5-45f-CABGA381").unwrap();
        map_cells(&mut design, top, device, &mut diags);
        assert_eq!(diags.len(), 0);
        let cell = design
            .module(top)
            .cells
            .iter()
            .find(|(_, c)| matches!(&c.kind, CellKind::Blackbox(n) if n.as_str() == "TRELLIS_FF"))
            .map(|(_, c)| c.clone())
            .unwrap();
        assert_eq!(cell.params.get("CLKMUX").unwrap().as_str(), Some("INV"));
        assert_eq!(cell.params.get("LSRMUX").unwrap().as_str(), Some("INV"));
        assert_eq!(cell.params.get("SRMODE").unwrap().as_str(), Some("ASYNC"));
        assert_eq!(cell.params.get("REGSET").unwrap().as_str(), Some("RESET"));
        // The unused clock enable is tied high, not left dangling.
        let ce = cell
            .inputs
            .iter()
            .find(|(n, _)| n.as_str() == "CE")
            .unwrap();
        let value = design.module(top).exprs[ce.1].as_const().unwrap();
        assert_eq!(value.to_u64(), Some(1));
        assert_eq!(cells_named(&design, top, "LUT4"), 1);
    }

    /// `flip_reset_polarities` gives an active-low reset the 7 series has
    /// only active high that polarity, reading the complement of the net it
    /// read through a `not`, so that `map_cells` has nothing left to invert;
    /// an active-high reset it leaves alone. Would catch the `not` left out or
    /// put on the wrong signal, the polarity not flipped (`map_cells` would
    /// invert again) and a reset that needs nothing touched.
    #[test]
    fn a_reset_flipped_before_the_mapping_reads_its_complement() {
        let device = target("xc7a100t-ftg256").unwrap();
        let low = |active_high: bool| CellKind::Dff {
            clk_pos: true,
            has_enable: false,
            reset: Some(Reset {
                asynchronous: false,
                active_high,
                value: Const::zero(4),
            }),
        };
        let (mut design, top, _map) = design_with(low(false), 4);
        assert_eq!(flip_reset_polarities(design.module_mut(top), device), 1);
        let module = design.module(top);
        let (_, ff) = module
            .cells
            .iter()
            .find(|(_, c)| c.name.as_str() == "r")
            .expect("the flip-flop");
        assert!(matches!(
            &ff.kind,
            CellKind::Dff { reset: Some(r), .. } if r.active_high
        ));
        let rst = module.expr(ff.input("rst").unwrap()).as_net().unwrap();
        let (_, not) = module
            .cells
            .iter()
            .find(|(_, c)| c.output("y") == Some(rst))
            .expect("what drives the reset");
        assert_eq!(not.kind, CellKind::Not);
        let port = module
            .ports
            .iter()
            .find(|p| p.name.as_str() == "rst")
            .unwrap();
        assert_eq!(
            module.expr(not.input("a").unwrap()).as_net(),
            Some(port.net)
        );
        let mut diags = Diagnostics::new();
        let report = map_cells(&mut design, top, device, &mut diags);
        assert_eq!(diags.len(), 0, "{:?}", diags.iter().next());
        assert_eq!(report.inverters(), 0);
        assert_eq!(cells_named(&design, top, "FDRE"), 4);

        let (mut design, top, _map) = design_with(low(true), 4);
        assert_eq!(flip_reset_polarities(design.module_mut(top), device), 0);
    }

    #[test]
    fn an_active_low_reset_is_inverted_onto_the_polarity_ice40_has() {
        // Every iCE40 set/reset is active high, and `negedge rst_n` is
        // how nearly all HDL is written, so the mapper inverts the net
        // and uses `SB_DFFR` rather than refusing.
        let (mut design, top, _map) = design_with(
            CellKind::Dff {
                clk_pos: true,
                has_enable: false,
                reset: Some(Reset {
                    asynchronous: true,
                    active_high: false,
                    value: Const::zero(1),
                }),
            },
            1,
        );
        let mut diags = Diagnostics::new();
        let device = target("ice40-hx1k-tq144").unwrap();
        let report = map_cells(&mut design, top, device, &mut diags);
        assert_eq!(diags.len(), 0, "{:?}", diags.iter().next());
        assert_eq!(cells_named(&design, top, "SB_DFFR"), 1);
        assert!(report.declined.is_empty());
        // One inverter, named after the net it complements, and it is an
        // ordinary LUT of the family: the design's own LUT plus this one.
        assert_eq!(report.inverters(), 1);
        assert_eq!(
            report.inverted,
            [("rst".to_owned(), "set/reset".to_owned())]
        );
        assert_eq!(cells_named(&design, top, "SB_LUT4"), 2);
        assert!(report.to_text().contains("rst inverted for the set/reset"));
        assert!(!validate(&design).has_errors());

        // The inverter really computes a complement: bit `i` of the
        // truth table is the output for input pattern `i`, and with I1,
        // I2 and I3 tied low that is 16'h5555.
        let inv = design
            .module(top)
            .cells
            .iter()
            .find(|(_, c)| c.name.as_str() == "rst$n$inv")
            .map(|(_, c)| c.clone())
            .expect("the inverter");
        let AttrValue::Const(init) = inv.params.get("LUT_INIT").unwrap() else {
            panic!("LUT_INIT is not a constant")
        };
        assert_eq!(init.to_u64(), Some(0x5555));
    }

    #[test]
    fn one_inverter_serves_every_flip_flop_on_the_net() {
        // A four-bit register is four `SB_DFFR`s, and the reset they
        // share costs one LUT between them, not four.
        let (mut design, top, _map) = design_with(
            CellKind::Dff {
                clk_pos: true,
                has_enable: false,
                reset: Some(Reset {
                    asynchronous: true,
                    active_high: false,
                    value: Const::zero(4),
                }),
            },
            4,
        );
        let mut diags = Diagnostics::new();
        let device = target("ice40-hx1k-tq144").unwrap();
        let report = map_cells(&mut design, top, device, &mut diags);
        assert_eq!(diags.len(), 0, "{:?}", diags.iter().next());
        assert_eq!(cells_named(&design, top, "SB_DFFR"), 4);
        assert_eq!(report.inverters(), 1);
        assert_eq!(cells_named(&design, top, "SB_LUT4"), 2);
        assert!(!validate(&design).has_errors());
    }

    /// **A part of a net is inverted once too.** Four one-bit registers,
    /// each reading its reset as its own `rsts[1]` expression, which is
    /// what NewAE's `esad` became: `compare_en_r[i]` resets the eight bits
    /// of counter `i`. The cache was keyed by whole nets, so each bit got
    /// an inverter and a reset net of its own — 2,048 lookup tables and
    /// 2,048 control sets on the Husky, where a slice's flip-flops share
    /// one reset. Would catch the cache missing a part-select; would not
    /// catch two *different* expressions of one value (`~x` and a LUT
    /// computing it) being inverted twice, which no key on the expression
    /// can see.
    #[test]
    fn a_bit_of_a_vector_is_inverted_once_for_every_flip_flop() {
        let (_map, span) = span();
        let mut b = ModuleBuilder::new("top", span);
        let clk = b.input("clk", Type::bit());
        let rsts = b.input("rsts", Type::bits(2));
        let d = b.input("d", Type::bit());
        for n in 0..4 {
            let q = b.output(format!("q{n}"), Type::bit());
            let rsts_e = b.net(rsts);
            let rst = b.slice(rsts_e, 1, 1);
            let inputs = vec![
                (Name::new("clk"), b.net(clk)),
                (Name::new("d"), b.net(d)),
                (Name::new("rst"), rst),
            ];
            b.cell(
                format!("r{n}"),
                CellKind::Dff {
                    clk_pos: true,
                    has_enable: false,
                    reset: Some(Reset {
                        asynchronous: true,
                        active_high: false,
                        value: Const::zero(1),
                    }),
                },
                inputs,
                vec![(Name::new("q"), q)],
            );
        }
        let mut design = Design::new();
        let top = design.add_module(b.finish());
        design.top = Some(top);
        let mut diags = Diagnostics::new();
        let device = target("ice40-hx1k-tq144").unwrap();
        let report = map_cells(&mut design, top, device, &mut diags);
        assert_eq!(diags.len(), 0, "{:?}", diags.iter().next());
        assert_eq!(cells_named(&design, top, "SB_DFFR"), 4);
        assert_eq!(report.inverters(), 1, "{:?}", report.inverted);
        assert_eq!(
            report.inverted,
            [("rsts[1]".to_owned(), "set/reset".to_owned())]
        );
        assert_eq!(cells_named(&design, top, "SB_LUT4"), 1);
        assert!(!validate(&design).has_errors());
    }

    #[test]
    fn a_clock_edge_the_device_lacks_is_still_reported() {
        // Inverting a clock would make a second clock network, so it is
        // not something the mapper does: a family with no falling-edge
        // flip-flop is reported, not approximated.
        let (mut design, top, map) = design_with(
            CellKind::Dff {
                clk_pos: false,
                has_enable: false,
                reset: None,
            },
            1,
        );
        let mut device = target("ice40-hx1k-tq144").unwrap().clone();
        device.bels.retain(|b| b.ff.is_none_or(|v| v.clk_pos));
        let mut diags = Diagnostics::new();
        let report = map_cells(&mut design, top, &device, &mut diags);
        assert!(diags.has_errors());
        let text = diags.render(&map);
        assert!(
            text.contains("has no flip-flop with a falling clock edge"),
            "{text}"
        );
        assert_eq!(report.declined.len(), 1);
        assert_eq!(report.inverters(), 0);
        // The cell is untouched, so nothing silently changed meaning.
        assert!(
            design
                .module(top)
                .cells
                .iter()
                .any(|(_, c)| matches!(c.kind, CellKind::Dff { .. }))
        );
    }

    #[test]
    fn a_device_with_no_lut_cannot_fix_a_polarity() {
        // The inverter is one of the device's own LUTs, so a family that
        // declares none is back to an exact match or a refusal.
        let (mut design, top, map) = design_with(
            CellKind::Dff {
                clk_pos: true,
                has_enable: false,
                reset: Some(Reset {
                    asynchronous: true,
                    active_high: false,
                    value: Const::zero(1),
                }),
            },
            1,
        );
        let mut device = target("ice40-hx1k-tq144").unwrap().clone();
        device.bels.retain(|b| b.role != BelRole::Lut);
        let mut diags = Diagnostics::new();
        let report = map_cells(&mut design, top, &device, &mut diags);
        assert!(diags.has_errors());
        let text = diags.render(&map);
        assert!(
            text.contains(
                "has no flip-flop with a rising clock edge, an active-low asynchronous reset"
            ),
            "{text}"
        );
        assert!(text.contains("SB_DFFR"), "{text}");
        assert_eq!(report.inverters(), 0);
        assert_eq!(report.declined.len(), 2, "the LUT is declined too");
    }

    #[test]
    fn an_enable_polarity_the_device_lacks_is_inverted_too() {
        // No shipped family has an active-low clock enable, so this is a
        // device whose `SB_DFFE` has been re-declared with one: the
        // enable net is inverted exactly as a reset would be.
        let (mut design, top, _map) = design_with(
            CellKind::Dff {
                clk_pos: true,
                has_enable: true,
                reset: None,
            },
            1,
        );
        let mut device = target("ice40-hx1k-tq144").unwrap().clone();
        for bel in &mut device.bels {
            if let Some(variant) = &mut bel.ff
                && variant.has_enable
            {
                variant.enable_active_high = false;
            }
        }
        let mut diags = Diagnostics::new();
        let report = map_cells(&mut design, top, &device, &mut diags);
        assert_eq!(diags.len(), 0, "{:?}", diags.iter().next());
        assert_eq!(cells_named(&design, top, "SB_DFFE"), 1);
        assert_eq!(
            report.inverted,
            [("en".to_owned(), "clock enable".to_owned())]
        );
        assert!(!validate(&design).has_errors());
    }

    #[test]
    fn a_six_input_family_widens_the_truth_table() {
        let (mut design, top, _map) = design_with(
            CellKind::Dff {
                clk_pos: true,
                has_enable: false,
                reset: None,
            },
            1,
        );
        let mut diags = Diagnostics::new();
        let device = target("generic-k6").unwrap();
        map_cells(&mut design, top, device, &mut diags);
        assert_eq!(diags.len(), 0);
        let cell = design
            .module(top)
            .cells
            .iter()
            .find(|(_, c)| matches!(&c.kind, CellKind::Blackbox(n) if n.as_str() == "LUT"))
            .map(|(_, c)| c.clone())
            .unwrap();
        // One bus port, not six pins, because the family declares `i=I`.
        assert_eq!(cell.inputs.len(), 1);
        assert_eq!(cell.inputs[0].0.as_str(), "I");
        let AttrValue::Const(init) = cell.params.get("INIT").unwrap() else {
            panic!("INIT is not a constant")
        };
        assert_eq!(init.width(), 64);
        assert_eq!(init.to_u64(), Some(0x2222_2222_2222_2222));
        assert!(!validate(&design).has_errors());
    }
}
