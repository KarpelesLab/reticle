//! What a timing-driven placement of a 7-series design measures against.
//!
//! [`place_timing`] describes a [`Netlist`] for
//! [`PlaceTiming`](crate::fpga::place::PlaceTiming): which pins start,
//! continue and end paths, how long each cell takes, and which clock each
//! sequential cell is on, with the periods the constraints give.
//!
//! # Where the numbers come from
//!
//! **Read from Project X-Ray's timing model** (`artix7/timings/*.sdf` at
//! commit 0a0adde, the slow corner's maximum, which is the fourth of the
//! four numbers its pips and the second triple its cells carry):
//!
//! - a lookup table, any input to `O6`: 0.124 ns, and to `O5` 0.152 ns
//!   (`CLBLL_L.sdf`, `LUT6`); [`LUT`] is the first;
//! - a slice flip-flop, clock to `Q` 0.34 ns, and its clock enable's setup
//!   0.109 ns (`slicel.sdf`, `REG_INIT_FF`);
//! - a carry chain: 0.114 ns `CIN` to `CO3`, up to 0.64 ns from `CYINIT`
//!   to an output (`CLBLL_L.sdf`, `CARRY4`); [`CARRY`] is between.
//!
//! **From Vivado 2026.1's `report_timing`**, at speed grade 1 on a block on the
//! XC7A100T, each from a design with that one register setting: [`DSP_COMB`],
//! [`DSP_LAUNCH_A`], [`DSP_LAUNCH_M`], [`DSP_LAUNCH_P`], and [`DSP_SETUP_REG`],
//! [`DSP_SETUP_M`], [`DSP_SETUP_P`]. `Prop_dsp48e1_*` and `Setup_dsp48e1_*`,
//! in `docs/fpga-vivado-parity.md`'s table. And an `IDELAYE2`'s arc,
//! [`idelay_arc`], fitted to the same timer's figures for 34 delays.
//!
//! **Not from it**, and said so: the block RAM's clock to output, the
//! input and output buffers, and the clock managers, whose register port
//! (`DRP`) is timed with the block RAM's figures standing in. `LIOB33.sdf` times
//! only `IBUFDISABLE`; [`BRAM_LAUNCH`], [`INPUT_BUFFER`] and
//! [`OUTPUT_BUFFER`] are the order of Xilinx's DS181 figures, not read off
//! it here.
//!
//! **Fitted, not modelled**, is a connection's delay: [`WIRE`] is a line
//! through what this flow's own router made of a placement of NewAE's
//! ChipWhisperer-Husky Plus, every connection's routed delay summed from
//! its pips' delays (`XrayDatabase::node_delays`) against its tile
//! distance. A timing-driven build prints the fit for its own routing
//! (`routed connections, fitted:`), by least squares over the connections
//! of signals of four sinks or fewer, and the extra a tile the wider ones'
//! take over that line. On 2026-10-22, over the Plus's 192,306
//! connections: **0.310 ns at no distance and 0.048 ns a tile**, and
//! 0.025 ns a tile more on a wide signal, whose tree detours.
//!
//! It was 0.35 ns and **0.035** ns a tile until then, from the 2026-10-21
//! routing by a method nobody recorded: a quarter too cheap a tile. On a
//! probe of the Plus's bus it left the read logic 130 tiles from the pin
//! it drives, a connection the estimate put at 4.9 ns and the router made
//! 9.5. The mean by distance is not a line either — 0.28 ns under
//! two tiles, 1.41 ns at ten to twenty, 7.67 ns at eighty to 160 — so
//! the fit is too dear for the shortest connections and too cheap past a
//! hundred tiles.
//!
//! **All of that is [`DelayModel::Legacy`].** The default,
//! [`DelayModel::Vivado`], has Vivado 2026.1's own figures, measured on
//! Reticle's implementations ([`VIVADO`] says which are measured and which
//! derived), each connection costed by `xray::delay`'s table fitted to Vivado's
//! timer, and [`VIVADO_WIRE`] for the placement's line. See
//! `docs/fpga-vivado-parity.md`.
//!
//! **Those figures are a speed grade's** ([`SpeedGrade`]): [`VIVADO`] grade
//! 3's, at which the model was fitted, and [`VIVADO_2`] and [`VIVADO_1`] grades
//! 2's and 1's, the same cells on the same routes timed again at each
//! (`tools/vivado-parity/regrade.sh`), as are the clock's arrival tables
//! ([`clock_arrival`]). A build times at the grade its device declares, or the
//! one `--speed-grade` names. Grade 1 is about 1.34 times grade 3 in a cell and
//! 1.40 in a connection, grade 2 about 1.11 and 1.14; so a grade-1 part timed
//! by grade 3's figures, as every build was before, was put a quarter under
//! Vivado's figure for it.
//!
//! Paths are timed within one clock's domain, and between two domains that
//! are outputs of one clock manager (`manager_origin`, `related_domains`),
//! register to register, against the least time from a launching edge to the
//! next capturing edge (`PlaceTiming::related`); any other crossing is not
//! timed.
//!
//! **A clock's falling edge is a domain of its own** ([`FALLING_EDGE`]),
//! related to the rising one by the time from one edge to the other
//! (`edge_relations`): half the period, or what a `create_clock -waveform` or
//! a manager's `CLKOUTn_DUTY_CYCLE` says. In it are the cells clocked on that
//! edge: an `FD*_1` (which is what `always @(negedge clk)` and a register on
//! an inverted clock net become, `techcells::fold_clock_inverters`), a
//! `RAM*_1`, a cell with its clock inverter set, a block RAM's or FIFO's
//! port with its own set, and the `Q2` of an `IDDR` and `D2` of an `ODDR` in
//! `OPPOSITE_EDGE`. Until 2026-12-12 a clock had one domain whatever the
//! edge, and a path from one edge to the other was held to the whole
//! period. A latch is left where it was, on its gate's clock's rising edge
//! whichever way it is open: with time borrowing it has more than half a
//! period, and a path through an open latch is not followed.
//!
//! A clock is the signal at a sequential cell's clock pin traced back
//! through the global buffers; its period is the `create_clock` on it, and a
//! clock no constraint names is not timed. Under the legacy model a package pin starts and ends
//! paths in every timed domain, which is pessimistic for a pin no clock
//! drives and is what a design whose bus is synchronous to one clock wants.
//! Under the fitted model a pin is timed only when a constraint puts it in a
//! clock's domain (an input delay, or the clock it carries), as Vivado's
//! timer times no unconstrained pad: timed, a pad's path in `qor/counter64.v`
//! from a register at column 52 to a pin at column 147 was the round's
//! latest, and untimed the median over seeds of the period Vivado's timer has
//! that design achieve went from 6.2 ns to 4.1 (`docs/fpga-vivado-parity.md`).
//! An output pin is timed when a `set_output_delay` names it (until
//! 2026-12-12 this flow had none, and under the fitted model no output pin
//! was timed).
//!
//! The constraints' exceptions are honoured where they name one end: a
//! `set_false_path -from` or `-to` takes the instances its glob matches
//! out of the paths they start or end, a `set_multicycle_path -to`
//! gives the paths ending at them that many periods, and a `set_max_delay
//! -from` or `-to` gives the paths from or to them that delay in place of
//! what their clocks give (`PlaceTiming::max_from`, `max_to`). A constraint
//! naming both ends, and a multicycle path by its start, is applied to the
//! paths between the two and no others (`between_exceptions`,
//! `place::Betweens`; until 2026-12-13 neither was applied). A hold
//! multicycle is not, since nothing here checks hold.
//! [`unapplied_exceptions`] lists what is not applied, and the flow says it.
//!
//! An exception between two clocks (`Constraints::clock_exceptions`: an
//! XDC's `set_false_path`, `set_clock_groups`, `set_multicycle_path` or
//! `set_max_delay` naming clocks at both ends) is applied whole, to the
//! relation between two outputs of one manager (`except_clocks`): a false
//! path or a clock group leaves the pair's paths untimed, as every crossing
//! was before 2026-12-10, and the others change what they are timed against.
//!
//! A `set_input_delay` puts the pads it names in its clock's domain alone,
//! launched that long after the clock's edge less [`CLOCK_INSERTION`], the
//! clock's own way from its pad to the register the data races.
//!
//! A `set_output_delay` puts what ends at the pads it names in its clock's
//! domain, on the edge it names, to be settled that long before the edge:
//! the pad's capture is the delay, the output buffer and
//! [`CLOCK_INSERTION`], since the register that launches the data is
//! clocked that long after the edge the device outside counts from.
//! [`output_delay_checks`] says what that figure holds and what it leaves
//! out. Hold at the device outside is not checked: nothing here is.

use std::collections::HashSet;

use super::sites::{self, MuxExit};
use super::{DelayModel, SpeedGrade};
use crate::fpga::Constraints;
use crate::fpga::arch::{NodeId, RoutingGraph};
use crate::fpga::constraints::{ClockExceptionKind, ClockName, matches_glob};
use crate::fpga::place::{
    Between, BetweenKind, Betweens, ClockExcepted, ClockRelation, Netlist, PathDomain, PinDelays,
    PinTiming, PlaceTiming, Placement, setup_relation,
};
use crate::ir::{AttrValue, Design, ModuleId};
use crate::logic::Bit;

/// A lookup table's input to output, ns.
pub(crate) const LUT: f64 = 0.124;
/// A carry chain cell's input to output, ns: between `CIN` to `CO3`
/// (0.114) and `CYINIT` to an output (up to 0.642).
pub(crate) const CARRY: f64 = 0.3;
/// A `MUXF7`'s data input to output, ns: Vivado 2026.1's routed reports of
/// `testdata/fpga/vivado/muxf/`, grade 1, say 0.212 to 0.247, and 0.296 from `S`.
/// This takes the larger of the data inputs', since that is the usual path.
pub(crate) const MUXF7: f64 = 0.247;
/// A `MUXF8`'s data input to output, ns: the same reports say 0.098 to 0.104.
pub(crate) const MUXF8: f64 = 0.104;
/// A slice flip-flop's clock to `Q`, ns.
pub(crate) const FF_LAUNCH: f64 = 0.34;
/// A slice flip-flop's setup, ns.
pub(crate) const FF_SETUP: f64 = 0.109;
/// A `DSP48E1` with no register at all, `A` to `P`, ns: `B` is 3.656.
pub(crate) const DSP_COMB: f64 = 3.841;
/// `A2` or `B2` to `P` through the multiplier, with no `M` or `P` register, ns.
pub(crate) const DSP_LAUNCH_A: f64 = 4.009;
/// `M` to `P`, with no `P` register, ns; 2.215 to 2.305 by the part of the die,
/// and to `PCOUT` 2.411.
pub(crate) const DSP_LAUNCH_M: f64 = 2.305;
/// The `P` register to `P`, ns.
pub(crate) const DSP_LAUNCH_P: f64 = 0.434;
/// Setup of `A` or `B` at their own register, ns: `A` is 0.362, `B` 0.450.
pub(crate) const DSP_SETUP_REG: f64 = 0.45;
/// Setup of `A` at `M` with no register before it, ns: `B` is 1.743.
pub(crate) const DSP_SETUP_M: f64 = 1.928;
/// Setup of `A` at `P` with no register before it, ns: `B` is 3.536.
pub(crate) const DSP_SETUP_P: f64 = 3.722;
/// `PCIN` to `PCOUT` through a block's adder, with no `P` register, ns.
pub(crate) const DSP_CASCADE: f64 = 1.713;
/// Setup of `PCIN` at a `P` register, ns.
pub(crate) const DSP_SETUP_CASCADE: f64 = 1.4;
/// A shift register's clock to `Q`, ns: Vivado 2026.1's `Prop_srl16e_CLK_Q` and
/// `Prop_srlc32e_CLK_Q` for this part at speed grade 1, which are the same.
pub(crate) const SRL_LAUNCH: f64 = 1.628;
/// A shift register's address to `Q`, ns: `Prop_srl16e_A0_Q`.
pub(crate) const SRL_READ: f64 = 0.299;
/// A shift register's setup, ns: `Setup_srl16e_CLK_D`, 0.222, and the larger
/// `Setup_srl16e_CLK_CE`, 0.517, which is what a chain with an enable has to meet.
pub(crate) const SRL_SETUP: f64 = 0.517;
/// A block RAM's clock to output without its output register, ns.
pub(crate) const BRAM_LAUNCH: f64 = 2.45;
/// A block RAM's input setup, ns.
pub(crate) const BRAM_SETUP: f64 = 0.5;
/// A pad to the fabric through an input buffer, ns.
pub(crate) const INPUT_BUFFER: f64 = 1.2;
/// A clock's arrival at a flip-flop after its edge at the clock's pad, ns,
/// for a clock that comes from a pad through a global buffer: the input
/// buffer, the pad's road to the buffer and the network to a leaf. Only
/// an input delay needs it, since there the data races the clock rather
/// than another register's output. From this flow's own routed estimate
/// of the ChipWhisperer-Husky Plus (2026-10-21): 1.2 + 2.18 + 1.24 ns, the
/// least any of its bus's registers saw, on the road; not measured on a
/// part.
pub(crate) const CLOCK_INSERTION: f64 = 4.6;
/// The fabric to a pad through an output buffer, ns.
pub(crate) const OUTPUT_BUFFER: f64 = 3.0;
/// A connection's delay: intercept, per tile, and per tile more on a wide
/// signal; see the module documentation.
pub(crate) const WIRE: (f64, f64, f64) = (0.31, 0.048, 0.025);

/// Every figure [`place_timing`] times a cell or a connection with, for one
/// [`DelayModel`] and grade: [`LEGACY`] holds the constants above, and
/// [`VIVADO`], [`VIVADO_2`] and [`VIVADO_1`] Vivado 2026.1's at speed grades 3,
/// 2 and 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Figures {
    /// [`LUT`].
    pub lut: f64,
    /// What every path's capture is charged over its setup and the clock's
    /// arrival at its two ends, ns: Vivado's clock uncertainty (0.035 at every
    /// grade on these parts) and the clock's pessimism its common path does
    /// not remove ([`CLOCK_MARGIN`]). None for [`LEGACY`].
    pub clock_margin: f64,
    /// What a capture is charged over [`Figures::clock_margin`] for a path
    /// launched in the other half of its clock region row, and in another
    /// region row, ns ([`REGION_MARGIN`]): `PlaceTiming::region_margin`.
    /// None for [`LEGACY`].
    pub region_margin: (f64, f64),
    /// [`CARRY`], for a pin pair [`Figures::carry_arcs`] has no figure for.
    pub carry: f64,
    /// [`MUXF7`].
    pub muxf7: f64,
    /// [`MUXF8`].
    pub muxf8: f64,
    /// A `MUXF7`'s and a `MUXF8`'s select to output, under
    /// [`DelayModel::Vivado`]: [`Figures::muxf7`] and [`Figures::muxf8`] are
    /// the data inputs'.
    pub muxf_select: (f64, f64),
    /// [`FF_LAUNCH`].
    pub ff_launch: f64,
    /// [`FF_SETUP`]: the data input's, and every input's without
    /// [`Figures::ff_setup_enable`].
    pub ff_setup: f64,
    /// A flip-flop's clock enable's setup and its reset's in a `SLICEL`, or
    /// `None` for [`Figures::ff_setup`]; before placement says the slice, every
    /// flip-flop's.
    pub ff_setup_enable: Option<(f64, f64)>,
    /// The same two in a `SLICEM`, which [`place_timing_on_sites`] gives a
    /// flip-flop placed in one.
    pub ff_setup_enable_m: (f64, f64),
    /// [`DSP_COMB`].
    pub dsp_comb: f64,
    /// [`DSP_LAUNCH_A`].
    pub dsp_launch_a: f64,
    /// [`DSP_LAUNCH_M`].
    pub dsp_launch_m: f64,
    /// [`DSP_LAUNCH_P`].
    pub dsp_launch_p: f64,
    /// [`DSP_SETUP_REG`]: an operand's setup at its own register, `A`'s under
    /// [`DelayModel::Vivado`], and every input's at the block's input
    /// registers under [`DelayModel::Legacy`].
    pub dsp_setup_reg: f64,
    /// `B`'s setup at its own register, under [`DelayModel::Vivado`].
    pub dsp_setup_b: f64,
    /// What a block's `PCOUT` takes over its `P` from the `M` register and
    /// from the `P` register, ns, under [`DelayModel::Vivado`].
    pub dsp_pcout: (f64, f64),
    /// [`DSP_SETUP_M`].
    pub dsp_setup_m: f64,
    /// [`DSP_SETUP_P`].
    pub dsp_setup_p: f64,
    /// [`DSP_CASCADE`].
    pub dsp_cascade: f64,
    /// [`DSP_SETUP_CASCADE`].
    pub dsp_setup_cascade: f64,
    /// [`SRL_LAUNCH`].
    pub srl_launch: f64,
    /// [`SRL_READ`].
    pub srl_read: f64,
    /// [`SRL_SETUP`]: every input's, or the data input's when
    /// [`Figures::srl_setup_enable`] is set.
    pub srl_setup: f64,
    /// A shift register's clock enable's setup, or `None` for
    /// [`Figures::srl_setup`].
    pub srl_setup_enable: Option<f64>,
    /// A distributed RAM's data input's setup, and its write enable's and
    /// write address's when [`Figures::lutram_setup_pins`] has none.
    pub lutram_setup: f64,
    /// A distributed RAM's write enable's setup, and its write address's by
    /// the bit: the write table's inputs `A1` to `A6`, then `WA7` and `WA8`
    /// ([`LUTRAM_ADDRESS`]).
    pub lutram_setup_pins: Option<(f64, [f64; 8])>,
    /// [`BRAM_LAUNCH`].
    pub bram_launch: f64,
    /// [`BRAM_SETUP`]: an address's, and every input's without
    /// [`Figures::bram_setup_pins`].
    pub bram_setup: f64,
    /// A block RAM's data input's, enable's and write enable's setups.
    pub bram_setup_pins: Option<(f64, f64, f64)>,
    /// [`INPUT_BUFFER`].
    pub input_buffer: f64,
    /// [`CLOCK_INSERTION`].
    pub clock_insertion: f64,
    /// [`OUTPUT_BUFFER`].
    pub output_buffer: f64,
    /// [`WIRE`].
    pub wire: (f64, f64, f64),
    /// Each carry chain input's delay to each output, or `None` for
    /// [`Figures::carry`] throughout.
    pub carry_arcs: Option<&'static [(&'static str, [f64; 8])]>,
    /// A slice flip-flop's clock to `Q` once its bel is known, in a `SLICEL`'s
    /// `AFF` to `DFF`, its `A5FF` to `D5FF`, and the same two of a `SLICEM`
    /// ([`place_timing_on_sites`]).
    pub ff_launch_bels: [f64; 4],
    /// What every cell a `<L>5FF` drives pays over what it would pay driven
    /// by a flip-flop's `<L>Q`, ns: such a flip-flop leaves its slice by the
    /// lane's `<L>MUX` output, and Vivado's timer charges the arc or the setup
    /// of the cell it reaches that much more (a lookup table's 0.21 ns against
    /// 0.097 at grade 3). Added to a `<L>5FF`'s launch by
    /// [`place_timing_on_sites`], since every one of its sinks pays it.
    pub five_out: f64,
    /// The same for the other cells that leave a slice by an `<L>MUX` output
    /// ([`MuxOut`]), charged to each sink outside the driver's slice by
    /// [`place_timing_on_sites`].
    pub mux_out: MuxOut,
    /// A flip-flop's data input's setup from a cell of its own slice, in a
    /// `SLICEL` and a `SLICEM` ([`SETUP_INSIDE`] at grade 3).
    pub setup_inside: (f64, f64),
    /// The same through the lane's bypass pin ([`SETUP_BYPASS`] at grade 3).
    pub setup_bypass: (f64, f64),
    /// The same through the lane's lookup table ([`SETUP_WAY`] at grade 3).
    pub setup_way: (f64, f64),
    /// An `IDELAYE2`'s data to `DATAOUT` at no taps, from `IDATAIN` and from
    /// `DATAIN` ([`idelay_arc`]).
    pub idelay: (f64, f64),
}

/// What a cell reached through a slice's `<L>MUX` output pays over one reached
/// from a flip-flop's `<L>Q` or a lookup table's own output, ns, by what drives
/// that output: Vivado's timer charges it to the arc or the setup of the cell
/// it reaches, whatever that cell is, as it does a `<L>5FF`'s
/// ([`Figures::five_out`]). Each is the mean over every such sink of the
/// corpus's seed 1 (`docs/fpga-vivado-parity.md`, "The other `MUX` outputs").
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct MuxOut {
    /// A `MUXF7`'s output, `F7AMUX` by `AMUX` and `F7BMUX` by `CMUX`, and a
    /// distributed RAM's read through one.
    pub f7: f64,
    /// A `MUXF8`'s, by `BMUX`.
    pub f8: f64,
    /// A distributed RAM's read from a table's lower half (`O5`), a
    /// `RAM32M`'s bit 0 or a `RAM32X1D` on the lower halves.
    pub ram_o5: f64,
    /// A carry chain's sum (`O`).
    pub carry_o: f64,
    /// Its last carry out, `CO3`, by `DMUX` to anything but the next
    /// chain's carry in. Not in the cell's arc, as the others are (a table's
    /// is 0.097 ns from it, against 0.22 from a sum), but in the connection:
    /// prjxray's pip `COUT ->> DMUX`, which a node's delay cannot carry
    /// without charging everything else that leaves by `DMUX`
    /// (`sites::cout_exit`). The other carries out were not seen to leave a
    /// slice, and are charged nothing.
    pub carry_co3: f64,
}

/// No [`MuxOut`]: [`LEGACY`]'s.
const NO_MUX_OUT: MuxOut = MuxOut {
    f7: 0.0,
    f8: 0.0,
    ram_o5: 0.0,
    carry_o: 0.0,
    carry_co3: 0.0,
};

/// The figures every build had before [`VIVADO`]'s: [`DelayModel::Legacy`].
pub(crate) const LEGACY: Figures = Figures {
    lut: LUT,
    clock_margin: 0.0,
    region_margin: (0.0, 0.0),
    carry: CARRY,
    muxf7: MUXF7,
    muxf8: MUXF8,
    muxf_select: (MUXF7, MUXF8),
    ff_launch: FF_LAUNCH,
    ff_setup: FF_SETUP,
    ff_setup_enable: None,
    ff_setup_enable_m: (FF_SETUP, FF_SETUP),
    dsp_comb: DSP_COMB,
    dsp_launch_a: DSP_LAUNCH_A,
    dsp_launch_m: DSP_LAUNCH_M,
    dsp_launch_p: DSP_LAUNCH_P,
    dsp_setup_reg: DSP_SETUP_REG,
    dsp_setup_b: DSP_SETUP_REG,
    dsp_pcout: (0.0, 0.0),
    dsp_setup_m: DSP_SETUP_M,
    dsp_setup_p: DSP_SETUP_P,
    dsp_cascade: DSP_CASCADE,
    dsp_setup_cascade: DSP_SETUP_CASCADE,
    srl_launch: SRL_LAUNCH,
    srl_read: SRL_READ,
    srl_setup: SRL_SETUP,
    srl_setup_enable: None,
    lutram_setup: FF_SETUP,
    lutram_setup_pins: None,
    bram_launch: BRAM_LAUNCH,
    bram_setup: BRAM_SETUP,
    bram_setup_pins: None,
    input_buffer: INPUT_BUFFER,
    clock_insertion: CLOCK_INSERTION,
    output_buffer: OUTPUT_BUFFER,
    wire: WIRE,
    carry_arcs: None,
    // Not read: the legacy model times every flip-flop by `FF_LAUNCH` and
    // `FF_SETUP` wherever it is.
    ff_launch_bels: [FF_LAUNCH; 4],
    five_out: 0.0,
    mux_out: NO_MUX_OUT,
    setup_inside: (FF_SETUP, FF_SETUP),
    setup_bypass: (FF_SETUP, FF_SETUP),
    setup_way: (FF_SETUP, FF_SETUP),
    idelay: (0.815, 1.012),
};

/// Vivado 2026.1's figures at `xc7a100tftg256-3`: [`DelayModel::Vivado`].
///
/// **Measured**, each the mean over every cell of the corpus
/// `testdata/fpga/vivado/timing/arcs.txt` was written from, on Reticle's own
/// placements (the slow corner's maximum of `get_timing_arcs`): a lookup
/// table, 0.098 ns, its arcs from a `<L>Q`, a table's own output, a
/// distributed RAM's or a pad (12,181 of seed 1 of twelve designs, 0.097 to
/// 0.099 by driver). *It was 0.13 until 2026-11-11, the mean over every arc
/// when a quarter were 0.21 to 0.25, read then as by nothing this flow could
/// tell apart, not the pin, the half, the fanout nor the slice; it is the
/// driver, an input reached from a `<L>5FF`, a `MUXF7`, a `MUXF8` or a
/// distributed RAM's `<L>MUX` output, which [`FIVE_OUT`] and [`MUX_OUT`]
/// charge since; and 0.13 then charged every table 0.032 too much
/// (`docs/fpga-vivado-parity.md`, "The clock's margin, a table's figure and
/// the `DSP48E1`'s chain").* A
/// flip-flop's clock to `Q` before its site
/// is known (0.313 to 0.393 by slice and bel, which
/// [`place_timing_on_sites`] then applies), its data input's setup, 0.027,
/// its clock enable's, 0.150 in a `SLICEL` and 0.119 in a `SLICEM`, and its
/// reset's, 0.314 and 0.373 (*0.218 and 0.33 for both until 2026-11-11; the
/// twelve designs' 409 enables and 681 resets not reached by an `<L>MUX`
/// output are each one figure a slice*); `MUXF7` and `MUXF8` from a data
/// input, and
/// from `S` (0.217, 0.201); a shift register's clock to `Q`, 1.2, its data's setup and its
/// enable's; a distributed RAM's data input's setup, its write enable's and its
/// write address's; a block RAM's clock to output with no output register,
/// 1.846, and its address's, data's, enable's and write enable's setups; the
/// input and output buffers, at `LVCMOS33`; the carry chain, arc by arc
/// ([`CARRY_ARCS`]); and of a `DSP48E1`, the cascade through its adder, its
/// cascade input's setup, `M` and `P` to `P` and to `PCOUT`, and its
/// operands' setups from a `<L>Q` (`A` 0.254, `B` 0.324; *one figure, 0.375,
/// from mostly `<L>5FF`s until 2026-11-11*). A block RAM's setups are the
/// figures from a `<L>Q`, 0.442, 0.197, 0.348 and 0.437 (*0.46, 0.22, 0.38 and
/// 0.45 until 2026-11-11, read before the drivers were told apart*).
///
/// **Derived, not measured:** a shift register's address to `Q`, and the
/// `DSP48E1`'s figures nothing in the corpus used (no register at all, `A`
/// to `P` through the multiplier, setup at `M` and at `P`), are their grade-1
/// figures above times 0.73, the ratio of grade 3 to grade 1 the block's
/// measured arcs keep (1.255 / 1.713, 1.025 / 1.4, 1.671 / 2.305).
/// `CLOCK_INSERTION`, 4.2, is Vivado's clock delay to the registers of
/// `qor/gray_cdc.v` (4.01 to 4.30 ns), one design read off one report.
pub(crate) const VIVADO: Figures = Figures {
    lut: 0.098,
    clock_margin: CLOCK_MARGIN[2],
    region_margin: REGION_MARGIN[2],
    carry: CARRY,
    muxf7: 0.175,
    muxf8: 0.074,
    muxf_select: (0.217, 0.201),
    ff_launch: 0.345,
    ff_setup: 0.027,
    ff_setup_enable: Some((0.150, 0.314)),
    ff_setup_enable_m: (0.119, 0.373),
    dsp_comb: 2.80,
    dsp_launch_a: 2.93,
    dsp_launch_m: 1.671,
    dsp_launch_p: 0.329,
    dsp_setup_reg: 0.254,
    dsp_setup_b: 0.324,
    dsp_pcout: (0.109, 0.106),
    dsp_setup_m: 1.41,
    dsp_setup_p: 2.72,
    dsp_cascade: 1.255,
    dsp_setup_cascade: 1.025,
    srl_launch: 1.2,
    srl_read: 0.22,
    srl_setup: 0.057,
    srl_setup_enable: Some(0.368),
    lutram_setup: 0.169,
    lutram_setup_pins: Some((0.384, LUTRAM_ADDRESS[2])),
    bram_launch: 1.846,
    bram_setup: 0.442,
    bram_setup_pins: Some((0.197, 0.348, 0.437)),
    input_buffer: 1.34,
    clock_insertion: 4.2,
    output_buffer: 3.151,
    wire: VIVADO_WIRE,
    carry_arcs: Some(CARRY_ARCS),
    ff_launch_bels: [0.341, 0.313, 0.393, 0.361],
    five_out: FIVE_OUT,
    mux_out: MUX_OUT,
    setup_inside: SETUP_INSIDE,
    setup_bypass: SETUP_BYPASS,
    setup_way: SETUP_WAY,
    idelay: (0.601, 0.748),
};

/// [`VIVADO`] at speed grade 2: Vivado 2026.1's figures at `xc7a100tftg256-2`,
/// the same cells of the same placements and routes as grade 3's
/// (`tools/vivado-parity/regrade.sh`; `testdata/fpga/vivado/timing/arcs_2.txt`).
///
/// **Measured**, each of grade 3's figures that is one of Vivado's arcs (a
/// flip-flop's clock to `Q` on each bel, a block RAM's clock to output, the
/// `DSP48E1`'s cascade and its `M` and `P` to `P`, a shift register's and a
/// distributed RAM's setups, the buffers) as that arc's figure at grade 2 on the
/// same cells; each that is a mean over arcs or a reading (*a lookup table's
/// 0.13 until 2026-11-11, measured since at grade 2 as grade 3's is*, a
/// flip-flop's setups, the carry chain's fallback, a block RAM's
/// setups) through the line its class of arc follows from grade 3 to grade 2
/// over those cells, a few picoseconds from every cell of the class
/// (`docs/fpga-vivado-parity.md`, "Speed grades"); and the carry chain arc by
/// arc ([`CARRY_ARCS_2`]). An `IDELAYE2`'s 0.679 and 0.969 ns from Vivado's arc
/// at `xc7a100tftg256-2` (its tap is the other grades'), and
/// [`CLOCK_INSERTION`] grade 3's 4.2 times 1.10, how much later the clock
/// reached `qor/gray_cdc.v`'s registers at grade 2 than at 3.
///
/// The figures refitted on 2026-11-11 (a lookup table, a flip-flop's enable
/// and reset by slice, a `DSP48E1`'s operands' setups and `PCOUT`, a block
/// RAM's setups, a wide multiplexer's select) are this grade's own arcs of the
/// same twelve designs, from a `<L>Q` as grade 3's are; [`CLOCK_MARGIN`] and
/// [`REGION_MARGIN`] this grade's.
///
/// **Derived, not measured**, as grade 3's are: `dsp_comb`, `dsp_launch_a`,
/// `dsp_setup_m`, `dsp_setup_p` and `srl_read`, grade 1's figures (which were
/// measured) times the ratio of grade 2 to grade 1 their class keeps.
#[allow(
    clippy::approx_constant,
    reason = "`dsp_setup_p`, 3.141 ns, is near π by chance"
)]
pub(crate) const VIVADO_2: Figures = Figures {
    lut: 0.107,
    clock_margin: CLOCK_MARGIN[1],
    region_margin: REGION_MARGIN[1],
    carry: 0.335,
    muxf7: 0.192,
    muxf8: 0.082,
    muxf_select: (0.240, 0.225),
    ff_launch: 0.383,
    ff_setup: 0.036,
    ff_setup_enable: Some((0.168, 0.352)),
    ff_setup_enable_m: (0.136, 0.423),
    dsp_comb: 3.259,
    dsp_launch_a: 3.350,
    dsp_launch_m: 1.924,
    dsp_launch_p: 0.370,
    dsp_setup_reg: 0.297,
    dsp_setup_b: 0.374,
    dsp_pcout: (0.108, 0.081),
    dsp_setup_m: 1.619,
    dsp_setup_p: 3.141,
    dsp_cascade: 1.438,
    dsp_setup_cascade: 1.174,
    srl_launch: 1.339,
    srl_read: 0.234,
    srl_setup: 0.054,
    srl_setup_enable: Some(0.418),
    lutram_setup: 0.189,
    lutram_setup_pins: Some((0.435, LUTRAM_ADDRESS[1])),
    bram_launch: 2.125,
    bram_setup: 0.490,
    bram_setup_pins: Some((0.214, 0.387, 0.476)),
    input_buffer: 1.422,
    clock_insertion: 4.62,
    output_buffer: 3.274,
    wire: (0.474, 0.0402, 0.0271),
    carry_arcs: Some(CARRY_ARCS_2),
    ff_launch_bels: [0.379, 0.348, 0.433, 0.398],
    five_out: 0.133,
    mux_out: MuxOut {
        f7: 0.140,
        f8: 0.156,
        ram_o5: 0.166,
        carry_o: 0.142,
        carry_co3: 0.250,
    },
    setup_inside: (-0.040, -0.090),
    setup_bypass: (0.037, 0.009),
    setup_way: (0.073, 0.032),
    idelay: (0.679, 0.969),
};

/// [`VIVADO`] at speed grade 1, measured as [`VIVADO_2`] is, at
/// `xc7a100tftg256-1` (`arcs_1.txt`), with Vivado's own `-1` arcs for an
/// `IDELAYE2` (0.815 and 1.012 ns, which [`LEGACY`] has had since it was
/// measured) and the clock's insertion 1.255 times grade 3's.
///
/// **Measured, not derived**, unlike the other grades': the `DSP48E1`'s
/// figures nothing in the corpus used and a shift register's address to `Q`,
/// which are the constants of this module read off Vivado's `report_timing` at
/// grade 1 ([`DSP_COMB`], [`DSP_LAUNCH_A`], [`DSP_SETUP_M`], [`DSP_SETUP_P`],
/// [`SRL_READ`]). Where the corpus has the same arc, the two agree: its
/// `M` to `P` at grade 1 is [`DSP_LAUNCH_M`]'s 2.305, its `P` to `P`
/// [`DSP_LAUNCH_P`]'s 0.434, its cascade [`DSP_CASCADE`]'s 1.713.
pub(crate) const VIVADO_1: Figures = Figures {
    lut: 0.128,
    clock_margin: CLOCK_MARGIN[0],
    region_margin: REGION_MARGIN[0],
    carry: 0.405,
    muxf7: 0.229,
    muxf8: 0.099,
    muxf_select: (0.288, 0.274),
    ff_launch: 0.460,
    ff_setup: 0.057,
    ff_setup_enable: Some((0.205, 0.429)),
    ff_setup_enable_m: (0.169, 0.524),
    dsp_comb: DSP_COMB,
    dsp_launch_a: DSP_LAUNCH_A,
    dsp_launch_m: 2.305,
    dsp_launch_p: 0.434,
    dsp_setup_reg: 0.362,
    dsp_setup_b: 0.450,
    dsp_pcout: (0.106, 0.044),
    dsp_setup_m: DSP_SETUP_M,
    dsp_setup_p: DSP_SETUP_P,
    dsp_cascade: 1.713,
    dsp_setup_cascade: 1.4,
    srl_launch: 1.621,
    srl_read: SRL_READ,
    srl_setup: 0.052,
    srl_setup_enable: Some(0.517),
    lutram_setup: 0.228,
    lutram_setup_pins: Some((0.533, LUTRAM_ADDRESS[0])),
    bram_launch: 2.454,
    bram_setup: 0.566,
    bram_setup_pins: Some((0.241, 0.443, 0.532)),
    input_buffer: 1.491,
    clock_insertion: 5.27,
    output_buffer: 3.529,
    wire: (0.594, 0.0485, 0.0323),
    carry_arcs: Some(CARRY_ARCS_1),
    ff_launch_bels: [0.456, 0.419, 0.518, 0.478],
    five_out: 0.173,
    mux_out: MuxOut {
        f7: 0.171,
        f8: 0.189,
        ram_o5: 0.210,
        carry_o: 0.176,
        carry_co3: 0.323,
    },
    setup_inside: (-0.040, -0.102),
    setup_bypass: (0.055, 0.022),
    setup_way: (0.094, 0.046),
    idelay: (0.815, 1.012),
};

/// [`WIRE`] for [`VIVADO`]: the same line, fitted to Vivado's interconnect
/// delay of each connection of the corpus against its tile distance
/// (`timing_table.py fit`, `testdata/fpga/vivado/timing/classes.txt`). The
/// corpus is small designs, whose connections are mostly short; how far the
/// line holds past forty tiles has not been measured.
pub(crate) const VIVADO_WIRE: (f64, f64, f64) = (0.414, 0.0358, 0.0244);

/// A carry chain's arcs at grade 3, by input role, to its outputs in the order
/// `s0`, `s1`, `s2`, `s3`, `co0`, `co1`, `co2`, `co3` (`O` and `CO`);
/// `f64::NEG_INFINITY` where the input does not reach the output. The medians
/// of Vivado's arcs over the corpus's chains in `SLICEL`s (`arcs.txt`; a
/// `SLICEM`'s are within 0.02 ns). `cyinit`'s are prjxray's `CARRY4`
/// figures for it (`CLBLL_L.sdf`) times 0.75, the ratio Vivado's `CI` arcs
/// keep to prjxray's: no chain of the corpus started on it in Vivado's
/// netlist, so they are derived, not measured.
pub(crate) const CARRY_ARCS: &[(&str, [f64; 8])] = &[
    (
        "ci",
        [0.159, 0.230, 0.181, 0.234, 0.187, 0.120, 0.173, 0.089],
    ),
    (
        "cyinit",
        [0.362, 0.449, 0.438, 0.482, 0.402, 0.371, 0.444, 0.435],
    ),
    ("di0", [NO, 0.303, 0.411, 0.454, 0.286, 0.343, 0.400, 0.392]),
    ("di1", [NO, NO, 0.395, 0.441, NO, 0.328, 0.385, 0.374]),
    ("di2", [NO, NO, NO, 0.324, NO, NO, 0.266, 0.295]),
    ("di3", [NO, NO, NO, NO, NO, NO, NO, 0.285]),
    (
        "p0",
        [0.187, 0.303, 0.407, 0.452, 0.276, 0.342, 0.403, 0.395],
    ),
    ("p1", [NO, 0.169, 0.432, 0.477, NO, 0.367, 0.428, 0.412]),
    ("p2", [NO, NO, 0.189, 0.267, NO, NO, 0.236, 0.301]),
    ("p3", [NO, NO, NO, 0.187, NO, NO, NO, 0.299]),
];

/// [`CARRY_ARCS`] at grade 2: the medians of the same chains' arcs at
/// `xc7a100tftg256-2` (`arcs_2.txt`), and `cyinit`'s grade 3 figures through
/// the line the chains' arcs follow from grade 3 to grade 2 (1.120 times, less
/// 1.5 ps), since they were derived at grade 3 too.
#[allow(
    clippy::approx_constant,
    reason = "a carry arc of 0.318 ns is near 1/π by chance"
)]
pub(crate) const CARRY_ARCS_2: &[(&str, [f64; 8])] = &[
    (
        "ci",
        [0.181, 0.265, 0.200, 0.260, 0.216, 0.132, 0.190, 0.098],
    ),
    (
        "cyinit",
        [0.404, 0.501, 0.489, 0.538, 0.449, 0.414, 0.496, 0.486],
    ),
    ("di0", [NO, 0.337, 0.459, 0.508, 0.316, 0.384, 0.446, 0.436]),
    ("di1", [NO, NO, 0.442, 0.492, NO, 0.366, 0.430, 0.418]),
    ("di2", [NO, NO, NO, 0.362, NO, NO, 0.295, 0.329]),
    ("di3", [NO, NO, NO, NO, NO, NO, NO, 0.318]),
    (
        "p0",
        [0.207, 0.343, 0.453, 0.503, 0.304, 0.380, 0.446, 0.440],
    ),
    ("p1", [NO, 0.187, 0.481, 0.530, NO, 0.408, 0.475, 0.457]),
    ("p2", [NO, NO, 0.207, 0.295, NO, NO, 0.261, 0.332]),
    ("p3", [NO, NO, NO, 0.206, NO, NO, NO, 0.332]),
];

/// [`CARRY_ARCS`] at grade 1, as [`CARRY_ARCS_2`] is at grade 2
/// (`arcs_1.txt`; `cyinit` 1.361 times grade 3's, less 3.3 ps).
pub(crate) const CARRY_ARCS_1: &[(&str, [f64; 8])] = &[
    (
        "ci",
        [0.223, 0.334, 0.239, 0.313, 0.271, 0.157, 0.228, 0.114],
    ),
    (
        "cyinit",
        [0.489, 0.608, 0.593, 0.652, 0.544, 0.501, 0.601, 0.589],
    ),
    ("di0", [NO, 0.407, 0.556, 0.615, 0.379, 0.465, 0.540, 0.526]),
    ("di1", [NO, NO, 0.537, 0.596, NO, 0.445, 0.520, 0.507]),
    ("di2", [NO, NO, NO, 0.438, NO, NO, 0.356, 0.398]),
    ("di3", [NO, NO, NO, NO, NO, NO, NO, 0.385]),
    (
        "p0",
        [0.247, 0.424, 0.547, 0.606, 0.364, 0.457, 0.536, 0.532],
    ),
    ("p1", [NO, 0.227, 0.580, 0.640, NO, 0.491, 0.570, 0.550]),
    ("p2", [NO, NO, 0.248, 0.352, NO, NO, 0.314, 0.398]),
    ("p3", [NO, NO, NO, 0.248, NO, NO, NO, 0.401]),
];

/// No path from an input to an output.
const NO: f64 = f64::NEG_INFINITY;

/// The figures of `model` at `grade`: the legacy model has one set for every
/// grade, and the fitted model one a grade.
pub(crate) fn figures(model: DelayModel, grade: SpeedGrade) -> &'static Figures {
    match (model, grade) {
        (DelayModel::Legacy, _) => &LEGACY,
        (DelayModel::Vivado, SpeedGrade::One) => &VIVADO_1,
        (DelayModel::Vivado, SpeedGrade::Two) => &VIVADO_2,
        (DelayModel::Vivado, SpeedGrade::Three) => &VIVADO,
    }
}

/// What `model` at `grade` charges every capture for the clock, and over that
/// a path between two clock regions (the other half of a region row, another
/// row), ns: `CLOCK_MARGIN` and `REGION_MARGIN` under the fitted model,
/// nothing under the legacy one. `PlaceTiming::capture` carries the first and
/// `PlaceTiming::region_margin` the second.
#[must_use]
pub fn clock_margins(model: DelayModel, grade: SpeedGrade) -> (f64, (f64, f64)) {
    let f = figures(model, grade);
    (f.clock_margin, f.region_margin)
}

/// An `IDELAYE2`'s count register, `C` to `CNTVALUEOUT`, ns: Vivado 2026.1's
/// `Reg Clk to Q` arc of the delay (`idelay_sweep`).
pub(crate) const IDELAY_COUNT_LAUNCH: f64 = 0.751;

/// An `IDELAYE2`'s data input to `DATAOUT`, ns, at the delay its parameters
/// give: Vivado 2026.1's timer, the slow corner's maximum on the XC7A100T,
/// `Prop_idelaye2_IDATAIN_DATAOUT` or `_DATAIN_DATAOUT`, at the grade of `f`:
/// [`Figures::idelay`], grade 1's for [`DelayModel::Legacy`], whose other
/// figures are grade 1's, and the build's grade's for [`DelayModel::Vivado`].
///
/// **Fitted to Vivado's figures, not read from a document.** The timer's arc
/// on 34 delays at grade 1 (`testdata/fpga/vivado/idelay/`'s sweeps, and
/// probes of `REFCLK_FREQUENCY` at 190, 210 and 300 MHz,
/// `HIGH_PERFORMANCE_MODE` and `SIGNAL_PATTERN`, values 0 to 31), and on 22
/// of the same at grade 3, is this within 1.2 ps of every one:
///
/// `0.815` from `IDATAIN` (`1.012` from `DATAIN`) at grade 1, `0.601`
/// (`0.748`) at grade 3, and `0.679` (`0.969`) at grade 2, measured since on
/// `idelay_sweep` and `ddly_datain` at all three grades,
/// `+ IDELAY_VALUE × tap`, the same tap at every grade (31 taps 2.975 ns at
/// each),
/// where `tap = a / (64 × REFCLK_FREQUENCY) + jitter`, `a` is 1.1132, or
/// 1.094 in `HIGH_PERFORMANCE_MODE`, and `jitter` is 9 ps a tap for the
/// `DATA` pattern, 5 ps in `HIGH_PERFORMANCE_MODE`, and none for `CLOCK`.
/// `1 / (64 × f)` is a tap of a chain calibrated to half the reference
/// clock's period over 32 taps, and `a` the timer's margin on it at this
/// corner; that reading is mine, the figures are Vivado's.
///
/// The timer takes `IDELAY_VALUE` whatever `IDELAY_TYPE` is: a `VAR_LOAD`
/// delay of 9 is nine taps to it (1.679 ns), though nothing of it loads 9. A
/// variable delay moves at run time, which no timer sees.
pub(crate) fn idelay_arc(params: &crate::ir::Attrs, f: &Figures) -> f64 {
    let text = |name: &str, default: &str| {
        params
            .get(name)
            .and_then(AttrValue::as_str)
            .map_or_else(|| default.to_owned(), str::to_ascii_uppercase)
    };
    let number = |name: &str, default: f64| {
        params.get(name).map_or(default, |v| {
            #[allow(clippy::cast_precision_loss, reason = "a tap count or a frequency")]
            let int = v.as_int().map(|i| i as f64);
            int.or_else(|| v.as_str().and_then(|t| t.trim().parse::<f64>().ok()))
                .unwrap_or(default)
        })
    };
    let fabric = text("DELAY_SRC", "IDATAIN") == "DATAIN";
    let fast = text("HIGH_PERFORMANCE_MODE", "FALSE") == "TRUE";
    let clock = text("SIGNAL_PATTERN", "DATA") == "CLOCK";
    let value = number("IDELAY_VALUE", 0.0).clamp(0.0, 31.0);
    let frequency = number("REFCLK_FREQUENCY", 200.0).max(1.0);
    let margin = if fast { 1.094 } else { 1.1132 };
    let jitter = match (clock, fast) {
        (true, _) => 0.0,
        (false, true) => 0.005,
        (false, false) => 0.009,
    };
    let tap = margin * 1000.0 / (64.0 * frequency) + jitter;
    let intercept = if fabric { f.idelay.1 } else { f.idelay.0 };
    intercept + value * tap
}

/// What a `DSP48E1`'s registers make of its pins.
struct DspTiming {
    /// Its outputs start paths this long after the clock, or follow from its
    /// inputs when `None`.
    launch: Option<f64>,
    /// Its inputs end paths this long before the clock, or reach its outputs
    /// when `None`.
    capture: Option<f64>,
    /// Inputs to outputs, when both are so.
    through: f64,
}

/// A block with `input` registers on the operand with fewer, and `m` and `p`
/// its multiplier's and output's. The table is `report_timing`'s, per
/// setting. The enables and resets are read at the same figure as the data,
/// which is too dear for them, and the two operands at the worse of theirs
/// under [`DelayModel::Legacy`]; under [`DelayModel::Vivado`] at `A`'s, `B`
/// taking its own ([`dsp_pin_delays`]).
fn dsp_timing(f: &Figures, input: i64, m: i64, p: i64) -> DspTiming {
    let launch = if p > 0 {
        Some(f.dsp_launch_p)
    } else if m > 0 {
        Some(f.dsp_launch_m)
    } else if input > 0 {
        Some(f.dsp_launch_a)
    } else {
        None
    };
    let capture = if input > 0 {
        Some(f.dsp_setup_reg)
    } else if m > 0 {
        Some(f.dsp_setup_m)
    } else if p > 0 {
        Some(f.dsp_setup_p)
    } else {
        None
    };
    DspTiming {
        launch,
        capture,
        through: f.dsp_comb,
    }
}

/// What a path does at one pin of a block: `chained` when `PCIN` reaches its outputs
/// through its adder.
fn dsp_pin(role: &str, output: bool, shape: &DspTiming, chained: bool) -> PinTiming {
    if is_clock(role) {
        PinTiming::Ignored
    } else if chained && role.starts_with("pcin") {
        PinTiming::Through
    } else if output {
        if shape.launch.is_some() && !chained {
            PinTiming::Start
        } else {
            PinTiming::Through
        }
    } else if shape.capture.is_some() {
        PinTiming::End
    } else {
        PinTiming::Through
    }
}

/// A `DSP48E1` pin's own figures under the fitted model, where they are not
/// its block's: see [`dsp_pin_delays`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct DspPin {
    /// An input's own setup.
    capture: Option<f64>,
    /// An output's own launch, `Start` or `Through`.
    launch: Option<f64>,
}

/// What Vivado 2026.1's timer gives one pin of a block whose shape is
/// `shape`, `input` its operand register (`AREG` or `BREG`, whichever a
/// path waits for) and `preg` its `PREG`, where that is not the block's one
/// figure (**measured**, `fir8`'s and `mul18`'s blocks at the three grades;
/// `docs/fpga-vivado-parity.md`, "The clock's margin, a table's figure and the
/// `DSP48E1`'s chain"):
///
/// - a `PCIN` that ends paths, at the `P` register, its cascade's setup
///   ([`Figures::dsp_setup_cascade`]) whatever the block's other inputs wait
///   for;
/// - `B` at its own register, [`Figures::dsp_setup_b`] (`A`'s is the block's);
/// - a `PCOUT`, [`Figures::dsp_pcout`] after the `P` beside it: from the `P`
///   register 0.435 ns at grade 3 against `P`'s 0.329, from `M` 1.780 against
///   1.671;
/// - and a block in a chain without its own `P` register, whose outputs follow
///   its `PCIN` through its adder, still launches from its `M` register (or
///   its input registers) at its `P` and `PCOUT`: `fir8`'s second block's `M`
///   at 1.780 ns is the start of its latest path, which a chain timed from its
///   first block's `P` alone left out. The analysis takes the later of the two
///   at such an output (`PinDelays::launch`). From the input registers alone
///   the `PCOUT`'s figure is `M`'s step over `P`: derived, not measured.
fn dsp_pin_delays(
    f: &Figures,
    role: &str,
    timing: PinTiming,
    shape: &DspTiming,
    input: i64,
    preg: i64,
) -> DspPin {
    let bit_of = |prefix: &str| {
        role.strip_prefix(prefix)
            .is_some_and(|bit| !bit.is_empty() && bit.bytes().all(|b| b.is_ascii_digit()))
    };
    let pcout = role.starts_with("pcout");
    match timing {
        PinTiming::End if role.starts_with("pcin") => DspPin {
            capture: Some(f.dsp_setup_cascade),
            launch: None,
        },
        PinTiming::End if input > 0 && bit_of("b") => DspPin {
            capture: Some(f.dsp_setup_b),
            launch: None,
        },
        PinTiming::Start if pcout => DspPin {
            capture: None,
            launch: shape.launch.map(|l| {
                l + if preg > 0 {
                    f.dsp_pcout.1
                } else {
                    f.dsp_pcout.0
                }
            }),
        },
        PinTiming::Through if pcout || bit_of("p") => DspPin {
            capture: None,
            launch: shape
                .launch
                .map(|l| l + if pcout { f.dsp_pcout.0 } else { 0.0 }),
        },
        _ => DspPin::default(),
    }
}

/// What one pin of a block does when its two operands have different numbers
/// of registers, `registers` being (`AREG`, `BREG`) and `later` (`MREG`,
/// `PREG`): `None` where the block's one shape ([`dsp_timing`]) already says
/// it, which is every pin when the two are both registered or both not.
///
/// The block's shape is its operand's with fewer registers, so with `BREG` 1
/// and `AREG` 0 it was a block with no input register: `B` a `Through` pin,
/// and whatever reached `B` timed on through the multiplier to `P`. In the
/// part that path ends at the `B` register, and another starts there.
/// `h264_residual` was reported 22.24 ns for it (2026-12-02), and a register
/// on `A` alone with an `M` register behind had `A` wait for the multiplier,
/// 1.41 ns where its own register's setup is 0.254.
///
/// - The registered operand's bits end paths at their own register:
///   [`Figures::dsp_setup_reg`] for `A`, [`Figures::dsp_setup_b`] for `B`.
/// - The other operand's are as the shape has them: through to `P` with no
///   `M` or `P` register, or ending at the first of those.
/// - With neither `M` nor `P`, a `P` or `PCOUT` bit both follows the
///   unregistered operand and is launched from the registered one's
///   register, [`Figures::dsp_launch_a`] after the clock; the analysis takes
///   the later (`PinDelays::launch`). So does a block in a chain of sums,
///   whose outputs follow its `PCIN`.
///
/// **Quoted, not checked.** Project X-Ray's database has no arc of a
/// `DSP48E1` (its `tile_type_DSP_L.json` gives each site pin 0.001 ns and
/// nothing between pins), and no Vivado was at hand. The three figures are
/// the ones this file already had from Vivado's timer on blocks whose
/// operands are registered alike: each operand's setup at its own register,
/// and one clock-to-`P` through the multiplier that [`DSP_LAUNCH_A`] records
/// as the same from `A`'s register and from `B`'s. That they hold for a block
/// with only one operand registered follows from the cell's structure as
/// Xilinx draws it (UG479: `AREG` and `BREG` are separate registers in front
/// of one multiplier) and **has not been measured on such a block**.
fn dsp_operand_registers(
    f: &Figures,
    role: &str,
    output: bool,
    was: PinTiming,
    registers: (i64, i64),
    later: (i64, i64),
) -> Option<(PinTiming, DspPin)> {
    let (a, b) = (registers.0 > 0, registers.1 > 0);
    if a == b {
        return None;
    }
    let bit_of = |prefix: &str| {
        role.strip_prefix(prefix)
            .is_some_and(|bit| !bit.is_empty() && bit.bytes().all(|b| b.is_ascii_digit()))
    };
    if !output {
        let setup = if a && bit_of("a") {
            f.dsp_setup_reg
        } else if b && bit_of("b") {
            f.dsp_setup_b
        } else {
            return None;
        };
        return Some((
            PinTiming::End,
            DspPin {
                capture: Some(setup),
                launch: None,
            },
        ));
    }
    let pcout = role.starts_with("pcout");
    if later != (0, 0) || was != PinTiming::Through || !(pcout || bit_of("p")) {
        return None;
    }
    Some((
        PinTiming::Through,
        DspPin {
            capture: None,
            launch: Some(f.dsp_launch_a + if pcout { f.dsp_pcout.0 } else { 0.0 }),
        },
    ))
}

/// Which outputs of a distributed RAM each of its addresses reaches, as
/// [`PlaceTiming::reaches`] wants it: a write address only the port that
/// reads at it (`SPO`, a `RAM32M`'s `DOD`), a read address only its own port.
/// Every address reached every output until 2026-11-11, so a `RAM32X1D`
/// whose `DPO` alone is read was timed from its write address to `DPO`, a
/// path Vivado's timer does not have: `regfile_alu`'s latest path on seed 1.
fn lutram_reaches(netlist: &Netlist, instance: usize, out: &mut [u8]) {
    let inst = &netlist.instances[instance];
    let outputs: Vec<&str> = inst
        .pins
        .iter()
        .filter(|p| netlist.pins[**p].output)
        .map(|p| netlist.pins[*p].role.as_str())
        .collect();
    for p in &inst.pins {
        let pin = &netlist.pins[*p];
        if pin.output {
            continue;
        }
        let role = pin.role.as_str();
        // The port an address reads: `None` for a write address, which reads
        // `SPO`, and `Some('.')` for a read address, which reads `DPO`.
        let port = if role.starts_with("waddr") {
            None
        } else if role.starts_with("raddr") {
            Some('.')
        } else if let Some(port) = role.strip_prefix("addr").and_then(|r| r.chars().next()) {
            Some(port)
        } else {
            continue;
        };
        let reads = |o: &str| match port {
            None => o.starts_with("spo"),
            Some('.') => o.starts_with("dout"),
            Some(port) => o
                .strip_prefix("do")
                .is_some_and(|rest| rest.starts_with(port)),
        };
        let mut mask = 0u8;
        for (j, role) in outputs.iter().enumerate() {
            if j < 8 && reads(role) {
                mask |= 1 << j;
            }
        }
        out[*p] = mask;
    }
}

/// Which bit of a distributed RAM's write address `role` is, as
/// [`Figures::lutram_setup_pins`] counts them: `waddr<n>` of every shape (a
/// wide one's seventh and eighth are `WA7` and `WA8`), and a `RAM32M`'s or
/// `RAM64M`'s port `D`, which is written at its own address. `None` for
/// anything else, a read address included.
fn lutram_write_bit(kind: &str, role: &str) -> Option<usize> {
    let bit = role.strip_prefix("waddr").or_else(|| {
        role.strip_prefix("addrd")
            .filter(|_| matches!(kind, "lutram_m32" | "lutram_m64"))
    })?;
    bit.parse::<usize>().ok().filter(|b| *b < 8)
}

/// Whether `role` is a clock pin, which no path ends at.
fn is_clock(role: &str) -> bool {
    role.contains("clk") || role == "c"
}

/// Which of a lookup table's outputs each of its inputs reaches, as
/// [`PlaceTiming::reaches`] wants it: bit `j` for the `j`th output pin.
/// `O6` reads the upper half of the truth table when `I5` is tied high —
/// a `LUT6_2`, whose `O5` is the lower half — and all of it otherwise.
fn lut_reaches(netlist: &Netlist, instance: usize, init: &crate::ir::Const, out: &mut [u8]) {
    let inst = &netlist.instances[instance];
    let pin = |role: &str| {
        inst.pins
            .iter()
            .copied()
            .find(|p| netlist.pins[*p].role == role)
    };
    let i5_high = pin("i5").is_none_or(|p| {
        netlist.pins[p].signal.is_none() && netlist.pins[p].constant != Some(Bit::Zero)
    });
    let outputs: Vec<&str> = inst
        .pins
        .iter()
        .filter(|p| netlist.pins[**p].output)
        .map(|p| netlist.pins[*p].role.as_str())
        .collect();
    for p in &inst.pins {
        let pin = &netlist.pins[*p];
        if pin.output {
            continue;
        }
        let Some(k) = pin
            .role
            .strip_prefix('i')
            .and_then(|r| r.parse::<u32>().ok())
        else {
            continue;
        };
        let differs = |from: u32, to: u32| {
            (from..to)
                .filter(|i| i & (1 << k) == 0)
                .any(|i| init.bit(i) != init.bit(i | (1 << k)))
        };
        let mut mask = 0u8;
        for (j, role) in outputs.iter().enumerate() {
            let read = match *role {
                "o5" => k < 5 && differs(0, 32),
                _ if i5_high && k != 5 => differs(32, 64),
                _ => differs(0, 64),
            };
            if read && j < 8 {
                mask |= 1 << j;
            }
        }
        out[*p] = mask;
    }
}

/// A clock manager's reference clock: the signal on its `CLKIN1`.
fn manager_input(netlist: &Netlist, instance: usize) -> Option<usize> {
    netlist.instances[instance]
        .pins
        .iter()
        .find(|p| netlist.pins[**p].role == "ref")
        .and_then(|p| netlist.pins[*p].signal)
}

/// A real parameter of `instance`'s cell: an integer, or text such as
/// `6.0`, which is how a black box keeps a real.
fn real_param(
    design: &Design,
    top: ModuleId,
    netlist: &Netlist,
    instance: usize,
    name: &str,
) -> Option<f64> {
    let cell = design.modules[top]
        .cells
        .get(netlist.instances[instance].cell)?;
    let value = cell.params.get(name)?;
    #[allow(clippy::cast_precision_loss, reason = "a divider or a period")]
    let int = value.as_int().map(|i| i as f64);
    int.or_else(|| value.as_str().and_then(|t| t.trim().parse::<f64>().ok()))
}

/// The period of the output `role` of the clock manager `instance` with a
/// reference clock of `input` ns: `input × DIVCLK_DIVIDE × the output's
/// divider ÷ the feedback's multiplier`, the clock Vivado derives for it
/// from the same parameters. An MMCM's are `CLKFBOUT_MULT_F` and, for
/// `CLKOUT0`, `CLKOUT0_DIVIDE_F`; a PLL's `CLKFBOUT_MULT` and
/// `CLKOUTn_DIVIDE`. Each takes the primitive's default when the cell does
/// not set it (UG472: a multiplier of 5, dividers of 1). The inverted
/// outputs (`CLKOUTnB`) have their output's period; the feedback output a
/// divider of one. A PLL's `CLKOUT0` is the role `out`, which until
/// 2026-11-27 was read as no output, leaving its logic untimed. `None` for a role that is no clock output, or a
/// parameter that is no number.
///
/// What it says is the period the parameters give. NewAE's software
/// writes the logic analyser's dividers through the DRP at run time, to
/// 384 MHz where the parameters say 240: like Vivado, this times the
/// domain at the parameters' figure, and what the part runs is faster.
fn derived_period(
    design: &Design,
    top: ModuleId,
    netlist: &Netlist,
    instance: usize,
    role: &str,
    input: f64,
) -> Option<f64> {
    let mmcm = netlist.instances[instance].kind == "mmcm";
    let param = |name: &str, default: f64| -> Option<f64> {
        match real_param(design, top, netlist, instance, name) {
            Some(v) => Some(v),
            None => {
                let cell = design.modules[top]
                    .cells
                    .get(netlist.instances[instance].cell);
                // Set, but not to a number: no period.
                if cell.is_some_and(|c| c.params.get(name).is_some()) {
                    None
                } else {
                    Some(default)
                }
            }
        }
    };
    let mult = param(
        if mmcm {
            "CLKFBOUT_MULT_F"
        } else {
            "CLKFBOUT_MULT"
        },
        5.0,
    )?;
    let divclk = param("DIVCLK_DIVIDE", 1.0)?;
    let divide = if role == "fbout" || role == "fboutb" {
        1.0
    } else {
        // A PLL's `CLKOUT0` is the role `out` (`xc7.dev`), every family's
        // name for a generated clock, where an MMCM's is `out0`.
        let n = role
            .strip_prefix("out")
            .map(|r| r.trim_end_matches('b'))
            .and_then(|r| {
                if r.is_empty() {
                    Some(0)
                } else {
                    r.parse::<u32>().ok()
                }
            })?;
        let name = if mmcm && n == 0 {
            "CLKOUT0_DIVIDE_F".to_owned()
        } else {
            format!("CLKOUT{n}_DIVIDE")
        };
        param(&name, 1.0)?
    };
    (mult > 0.0).then_some(input * divclk * divide / mult)
}

/// A clock signal's name and period through the global buffers that choose
/// between two clocks: the faster of the two inputs' clocks, each found the
/// same way, at most `depth` buffers deep; `base` for a signal no such
/// buffer drives. See `place_timing`.
fn through_muxes(
    netlist: &Netlist,
    signal: usize,
    depth: u32,
    base: &dyn Fn(usize) -> Option<(String, f64)>,
) -> Option<(String, f64)> {
    let mut signal = signal;
    for _ in 0..depth {
        let Some(driver) = netlist.signals[signal].driver else {
            break;
        };
        let inst = &netlist.instances[netlist.pins[driver].instance];
        if inst.kind != "gb" && !super::is_regional_kind(&inst.kind) {
            break;
        }
        let input = |role: &str| {
            inst.pins
                .iter()
                .find(|p| !netlist.pins[**p].output && netlist.pins[**p].role == role)
                .and_then(|p| netlist.pins[*p].signal)
        };
        match (input("i"), input("i1")) {
            (Some(first), Some(second)) => {
                let a = through_muxes(netlist, first, depth - 1, base);
                let b = through_muxes(netlist, second, depth - 1, base);
                return match (a, b) {
                    (Some(a), Some(b)) => Some(if b.1 < a.1 { b } else { a }),
                    (a, b) => a.or(b),
                };
            }
            (Some(only), None) => signal = only,
            _ => break,
        }
    }
    base(signal)
}

/// The timing a placement of `netlist` is driven by, and the name of each
/// of its domains (the clock's `create_clock` name), in
/// [`PlaceTiming::periods`] order. `design`'s module `top` is what the
/// netlist was built from, for the lookup tables' truth tables; `model` and
/// `grade` choose the figures (`figures`), the periods being the
/// constraints' whatever the grade.
#[must_use]
pub fn place_timing(
    design: &Design,
    top: ModuleId,
    netlist: &Netlist,
    constraints: &Constraints,
    model: DelayModel,
    grade: SpeedGrade,
) -> (PlaceTiming, Vec<String>) {
    let f = figures(model, grade);
    let n = netlist.instances.len();
    let mut pins = vec![PinTiming::Ignored; netlist.pins.len()];
    let mut cell = vec![0.0; n];
    let mut launch = vec![0.0; n];
    let mut capture = vec![0.0; n];
    let mut domain = vec![PathDomain::Untimed; n];
    let mut pin_domain: Vec<Option<PathDomain>> = vec![None; netlist.pins.len()];

    // The root of a clock pin's signal, through the global buffers.
    let root = |mut signal: usize| -> usize {
        for _ in 0..8 {
            let Some(driver) = netlist.signals[signal].driver else {
                break;
            };
            let inst = &netlist.instances[netlist.pins[driver].instance];
            if inst.kind != "gb" && !super::is_regional_kind(&inst.kind) {
                break;
            }
            let input = inst
                .pins
                .iter()
                .find(|p| !netlist.pins[**p].output && netlist.pins[**p].role == "i")
                .and_then(|p| netlist.pins[*p].signal);
            match input {
                Some(next) => signal = next,
                None => break,
            }
        }
        signal
    };
    // A clock signal's name and period: a `create_clock` on its root, or,
    // for an output of a clock manager, what the manager makes of its
    // reference clock (`derived_period`). Untimed, as these were, the
    // logic analyser's MMCM on the Husky Plus sampled at 192 MHz and not
    // at 384: its capture's FIFO stayed empty, and with it every glitch
    // test NewAE's suite has.
    let clock_of = |signal: usize| -> Option<(String, f64)> {
        let mut signal = signal;
        // The chain of managers from the clock to its pad, outermost last.
        let mut chain: Vec<(usize, &str)> = Vec::new();
        for _ in 0..4 {
            let at = root(signal);
            let name = &netlist.signals[at].name;
            if let Some(clock) = constraints.clocks.iter().find(|c| c.net == *name) {
                return chain.iter().rev().try_fold(
                    (clock.name.clone(), clock.period_ns),
                    |(_, period), (instance, role)| {
                        let period = derived_period(design, top, netlist, *instance, role, period)?;
                        let inst = &netlist.instances[*instance];
                        Some((format!("{}.{role}", inst.name), period))
                    },
                );
            }
            let driver = netlist.signals[at].driver?;
            let instance = netlist.pins[driver].instance;
            if !matches!(netlist.instances[instance].kind.as_str(), "mmcm" | "pll") {
                break;
            }
            chain.push((instance, netlist.pins[driver].role.as_str()));
            match manager_input(netlist, instance) {
                Some(next) => signal = next,
                None => break,
            }
        }
        // No clock on the pad: the innermost manager's own `CLKIN1_PERIOD`.
        let mut period = None;
        let mut name = String::new();
        for (instance, role) in chain.iter().rev() {
            let input = match period {
                Some(p) => p,
                None => real_param(design, top, netlist, *instance, "CLKIN1_PERIOD")?,
            };
            period = Some(derived_period(
                design, top, netlist, *instance, role, input,
            )?);
            name = format!("{}.{role}", netlist.instances[*instance].name);
        }
        period.map(|p| (name, p))
    };
    // And through a buffer that chooses between two clocks (`BUFGMUX`), the
    // faster of the two: what it drives is timed against each in turn by
    // Vivado, and in one domain here, so in the stricter one. Followed
    // through its first input alone, as `root` follows a buffer, the Husky
    // Plus's shared FIFO (`fifo_wr_clk`, the trace clock or the logic
    // analyser's) was in no domain at all: the analyser's capture registers
    // wrote it at 400 MHz over a path nothing timed, and whether its
    // samples came back whole depended on the seed.
    let clock_of = |signal: usize| through_muxes(netlist, signal, 8, &clock_of);
    // Which clock manager's output a clock is, and its phase: see
    // `manager_origin`. Two domains that are outputs of one manager are
    // related, and a path between them is timed (`PlaceTiming::related`).
    let clocked = |signal: usize| {
        (
            clock_of(signal),
            manager_origin(design, top, netlist, signal),
        )
    };
    // The part of its period a clock is high for: a manager's output's
    // `CLKOUTn_DUTY_CYCLE`, a `create_clock`'s waveform, and half for
    // anything else. What a path from one of its edges to the other has.
    let duty_of = |signal: usize, clock: &Option<(String, f64)>| -> f64 {
        if let Some(duty) = manager_duty(design, top, netlist, signal) {
            return duty;
        }
        clock
            .as_ref()
            .and_then(|(name, period)| {
                let def = constraints.clocks.iter().find(|c| c.name == *name)?;
                let high = def.high_ns?;
                (*period > 0.0 && high > 0.0 && high < *period).then_some(high / period)
            })
            .unwrap_or(0.5)
    };
    // Whether a cell is clocked on its clock's falling edge: an `FD*_1` or a
    // RAM's `_1`, which is how the flow names a flip-flop of an `always
    // @(negedge clk)` and a distributed RAM written on one, or a cell whose
    // own clock inverter is set (`IS_C_INVERTED`, `IS_CLK_INVERTED`,
    // `IS_WCLK_INVERTED`; a block RAM's or a FIFO's per port, below). A
    // latch is left as it was, on its gate's rising edge whichever way it is
    // open: see the module docs.
    let param_set = |index: usize, key: &str| {
        design.modules[top]
            .cells
            .get(netlist.instances[index].cell)
            .and_then(|c| c.params.get(key))
            .is_some_and(|value| match value {
                AttrValue::Const(c) => c.bit(0) == Bit::One,
                other => other.as_int().is_some_and(|v| v & 1 == 1),
            })
    };
    let falls = |index: usize| -> bool {
        let inst = &netlist.instances[index];
        let kind = inst.kind.as_str();
        if kind == "latch" {
            return false;
        }
        let named = (kind == "ff" || kind == "lutram" || kind.starts_with("lutram_"))
            && inst.primitive.ends_with("_1");
        named
            || netlist.gate_inverted.get(index).copied().unwrap_or(false)
            || ["IS_C_INVERTED", "IS_CLK_INVERTED", "IS_WCLK_INVERTED"]
                .iter()
                .any(|key| param_set(index, key))
    };
    let mut names: Vec<String> = Vec::new();
    let mut periods: Vec<f64> = Vec::new();
    let mut origins: Vec<Option<(usize, f64)>> = Vec::new();
    // Per domain, its clock's name, which edge of it, and the part of its
    // period the clock is high for.
    let mut edges: Vec<(String, bool, f64)> = Vec::new();
    // A clock's falling edge is a domain of its own, named after the clock
    // (`FALLING_EDGE`), with the clock's period: the paths between registers
    // on one edge have the whole period, as they always had, and the paths
    // from one edge to the other are a crossing between two related domains
    // (`edge_relations`), timed against the time from edge to edge. A
    // manager's output's falling edge is that output so much later in its
    // period, which relates it to every other output of the manager too.
    let mut domain_on = |(clock, origin): ClockAt, falling: bool, duty: f64| -> PathDomain {
        let Some((base, period)) = clock else {
            return PathDomain::Untimed;
        };
        let origin = match origin {
            Some((manager, phase)) if falling => Some((manager, phase + duty)),
            other => other,
        };
        let name = if falling {
            format!("{base}{FALLING_EDGE}")
        } else {
            base.clone()
        };
        if let Some(index) = names.iter().position(|n| *n == name) {
            // A domain some of whose clock pins reach the manager another
            // way, or through a buffer choosing between two clocks, is
            // related to nothing but its own clock's other edge: which
            // clock it is cannot be told.
            if origins[index] != origin {
                origins[index] = None;
            }
            return PathDomain::Clock(index);
        }
        names.push(name);
        periods.push(period);
        origins.push(origin);
        edges.push((base, falling, duty));
        PathDomain::Clock(names.len() - 1)
    };
    // The clock on `signal` and the part of its period it is high for, as
    // `domain_on` takes them.
    let at = |signal: usize| -> (ClockAt, f64) {
        let (clock, origin) = clocked(signal);
        let duty = duty_of(signal, &clock);
        ((clock, origin), duty)
    };

    // A cell a clock reaches on a data pin is frozen: the clock network
    // leaves for the fabric at few places (an `HROW`'s `BUFHCLK` lines),
    // and on the Husky Plus the rounds moved two such cells — one read a
    // `BUFGMUX`, one a PLL output — until both needed `HCLK_OUT_L3` of one
    // clock row, and the route stopped with them sharing it after 100
    // passes. The wirelength placement had routed.
    let from_network = |pin: usize| -> bool {
        netlist.pins[pin]
            .signal
            .and_then(|s| netlist.signals[s].driver)
            .is_some_and(|d| {
                matches!(
                    netlist.instances[netlist.pins[d].instance].kind.as_str(),
                    "gb" | "bufh" | "bufr" | "bufio" | "pll" | "mmcm"
                )
            })
    };
    let frozen: Vec<bool> = netlist
        .instances
        .iter()
        .map(|inst| {
            inst.kind != "gb"
                && !super::is_regional_kind(&inst.kind)
                && inst.pins.iter().any(|p| {
                    !netlist.pins[*p].output
                        && !is_clock(&netlist.pins[*p].role)
                        && from_network(*p)
                })
        })
        .collect();
    // The constraints' exceptions, by instance name. A path constraint
    // naming one end is applied to the instances that end matches; one
    // naming both needs the paths between them told apart, which this
    // analysis does not do, and it is left out (see the module docs).
    // An instance answers to its own name and, for a pad's buffer
    // (`LED_ADC$io0`), to its port's (`LED_ADC`), which is what a
    // constraint names and what the constraints' own check knows.
    let answers = |glob: &str, instance: usize| instance_answers(netlist, glob, instance);
    let matching = |glob: &Option<String>| -> Vec<bool> {
        (0..n)
            .map(|i| glob.as_ref().is_some_and(|g| answers(g, i)))
            .collect()
    };
    let mut untimed_from = vec![false; n];
    let mut untimed_to = vec![false; n];
    for path in &constraints.false_paths {
        match (&path.from, &path.to) {
            (Some(_), None) => {
                for (i, m) in matching(&path.from).iter().enumerate() {
                    untimed_from[i] |= m;
                }
            }
            (None, Some(_)) => {
                for (i, m) in matching(&path.to).iter().enumerate() {
                    untimed_to[i] |= m;
                }
            }
            _ => {}
        }
    }
    let mut cycles = vec![1u32; n];
    for multi in &constraints.multicycle_paths {
        if multi.hold || multi.path.from.is_some() || multi.path.to.is_none() {
            continue;
        }
        for (i, m) in matching(&multi.path.to).iter().enumerate() {
            if *m {
                cycles[i] = cycles[i].max(multi.cycles);
            }
        }
    }
    let mut reaches = vec![u8::MAX; netlist.pins.len()];
    // A `DSP48E1`'s pins' own figures under the fitted model: see
    // `dsp_pin_delays`.
    let mut dsp_own: Vec<DspPin> = vec![DspPin::default(); netlist.pins.len()];
    for (index, inst) in netlist.instances.iter().enumerate() {
        if inst.kind != "lut" {
            continue;
        }
        let init =
            design.modules[top]
                .cells
                .get(inst.cell)
                .and_then(|c| match c.params.get("INIT") {
                    Some(AttrValue::Const(init)) if init.width() == 64 => Some(init),
                    _ => None,
                });
        if let Some(init) = init {
            lut_reaches(netlist, index, init, &mut reaches);
        }
    }
    if model == DelayModel::Vivado {
        for (index, inst) in netlist.instances.iter().enumerate() {
            if inst.kind == "lutram" || inst.kind.starts_with("lutram_") {
                lutram_reaches(netlist, index, &mut reaches);
            }
        }
    }
    for (index, inst) in netlist.instances.iter().enumerate() {
        let kind = inst.kind.as_str();
        // The first clock pin that has a signal on it: a tied-off one has
        // nothing to time against.
        let clock = inst
            .pins
            .iter()
            .filter(|p| !netlist.pins[**p].output && is_clock(&netlist.pins[**p].role))
            .find_map(|p| netlist.pins[*p].signal);
        match kind {
            "lut" | "carry" | "gb" | "bufh" | "bufr" | "bufio" | "bufmr" | "mux7" | "mux8" => {
                cell[index] = match kind {
                    "lut" => f.lut,
                    "carry" => f.carry,
                    "mux7" => f.muxf7,
                    "mux8" => f.muxf8,
                    _ => 0.0,
                };
                for pin in &inst.pins {
                    if !is_clock(&netlist.pins[*pin].role)
                        || kind == "gb"
                        || super::is_regional_kind(kind)
                    {
                        pins[*pin] = PinTiming::Through;
                    }
                }
            }
            "srl32" | "srl16" => {
                // Clocked at a fixed address, which is a chain's: its `Q` starts
                // a path, `SRL_LAUNCH` after the clock and five times a flip-
                // flop's. At an address that moves the read is combinational,
                // as a RAM's, and what is lost is the clock's path to `Q`.
                let moves = inst.pins.iter().any(|p| {
                    let pin = &netlist.pins[*p];
                    pin.role.starts_with('a') && pin.signal.is_some()
                });
                capture[index] = f.srl_setup;
                if moves {
                    cell[index] = f.srl_read;
                } else {
                    launch[index] = f.srl_launch;
                }
                for pin in &inst.pins {
                    let role = netlist.pins[*pin].role.as_str();
                    pins[*pin] = if is_clock(role) {
                        PinTiming::Ignored
                    } else if netlist.pins[*pin].output {
                        if moves && role == "q" {
                            PinTiming::Through
                        } else {
                            PinTiming::Start
                        }
                    } else if role.starts_with('a') {
                        PinTiming::Through
                    } else {
                        PinTiming::End
                    };
                }
                if let Some(c) = clock {
                    let (clock, duty) = at(c);
                    domain[index] = domain_on(clock, falls(index), duty);
                }
            }
            kind if kind == "lutram" || kind.starts_with("lutram_") => {
                // The read is combinational, the write is clocked. A read
                // address is any address of a shape that reads at it: every
                // shape reads at its write address too (`SPO`, `DOD`), but
                // the legacy model's one `RAM64X1D`, which has only `DPO`.
                // Under the fitted model a write address is a read address
                // and an endpoint both: its own setup in `own_pin_delays`
                // makes it one (`PlaceTiming::ends_at`), and the outputs it
                // reaches are `SPO`'s alone (`lutram_reaches`).
                cell[index] = f.lut;
                capture[index] = f.lutram_setup;
                for pin in &inst.pins {
                    let role = netlist.pins[*pin].role.as_str();
                    pins[*pin] = if is_clock(role) {
                        PinTiming::Ignored
                    } else if netlist.pins[*pin].output
                        || role.starts_with("raddr")
                        || role.starts_with("addr")
                        || (role.starts_with("waddr")
                            && (kind != "lutram" || model == DelayModel::Vivado))
                    {
                        PinTiming::Through
                    } else {
                        PinTiming::End
                    };
                }
                if let Some(c) = clock {
                    let (clock, duty) = at(c);
                    domain[index] = domain_on(clock, falls(index), duty);
                }
            }
            "io" => {
                launch[index] = f.input_buffer;
                capture[index] = f.output_buffer;
                // A pad carrying a clock launches what it carries as data
                // in that clock's domain, as Vivado has it, and not in
                // every one: on the Husky Plus the logic analyser samples
                // `target_hs1` itself through the clock multiplexers, and
                // timed in its own domain that was the analyser's latest
                // path, 20 ns of 4.17.
                // The pad answers to its port's name, which is what a
                // clock names (its buffer's output is another net).
                let carried = constraints
                    .clocks
                    .iter()
                    .find(|c| answers(&c.net, index))
                    .map(|c| (c.name.clone(), c.period_ns));
                domain[index] = match carried {
                    Some(clock) => {
                        let duty = constraints
                            .clocks
                            .iter()
                            .find(|c| c.name == clock.0)
                            .and_then(|c| c.high_ns)
                            .filter(|high| clock.1 > 0.0 && *high > 0.0 && *high < clock.1)
                            .map_or(0.5, |high| high / clock.1);
                        domain_on((Some(clock), None), false, duty)
                    }
                    // Under the fitted model a pad no constraint puts in a
                    // clock's domain is not timed, as Vivado's timer does not
                    // time one (see the module docs). The legacy model
                    // times it in every domain, as every measured Husky build
                    // was placed.
                    None if model == DelayModel::Vivado => PathDomain::Untimed,
                    None => PathDomain::Every,
                };
                for pin in &inst.pins {
                    pins[*pin] = if netlist.pins[*pin].output {
                        PinTiming::Start
                    } else {
                        PinTiming::End
                    };
                }
            }
            "dsp" => {
                // What a block's pins do depends on which registers it has:
                // see `dsp_timing`. Anything that has one is in that clock's
                // domain, and a block with none is a lookup table of 3.8 ns.
                let cell_of = design.modules[top].cells.get(inst.cell);
                let param = |name: &str| {
                    cell_of
                        .and_then(|c| c.params.get(name))
                        .and_then(AttrValue::as_int)
                        .unwrap_or(1)
                };
                // Under the fitted model an operand none of whose bits has a
                // signal has no register a path waits for: `fir8`'s
                // coefficients are constants on `B`, `BREG` 0, and its blocks
                // were timed as having no input register at all, their `A`
                // at the multiplier's setup and the chain's last block's
                // `PCIN` at that, 1.41 ns where Vivado's timer has 1.025.
                let operand = |prefix: char| {
                    inst.pins.iter().any(|p| {
                        let pin = &netlist.pins[*p];
                        pin.signal.is_some()
                            && pin.role.strip_prefix(prefix).is_some_and(|bit| {
                                !bit.is_empty() && bit.bytes().all(|b| b.is_ascii_digit())
                            })
                    })
                };
                let input = match (model, operand('a'), operand('b')) {
                    (DelayModel::Vivado, true, false) => param("AREG"),
                    (DelayModel::Vivado, false, true) => param("BREG"),
                    _ => param("AREG").min(param("BREG")),
                };
                let mut shape = dsp_timing(f, input, param("MREG"), param("PREG"));
                // A chain of sums: what comes in on `PCIN` goes through this
                // block's adder to the next, `DSP_CASCADE` a block, and is what
                // `fir8`'s 10.988 ns is made of. Without a `P` register that is
                // the block's outputs followed from its cascade in alone: a
                // chain's first block launches, and each after it adds to that,
                // which is what the worst path through one is. With `P`, the
                // chain ends at the setup Vivado gives it.
                let cascade = inst.pins.iter().any(|p| {
                    netlist.pins[*p].role.starts_with("pcin") && netlist.pins[*p].signal.is_some()
                });
                let chained = cascade && param("PREG") == 0;
                if cascade && param("PREG") > 0 && model == DelayModel::Legacy {
                    shape.capture = shape.capture.map(|c| c.max(f.dsp_setup_cascade));
                }
                if chained {
                    shape.through = f.dsp_cascade;
                }
                launch[index] = shape.launch.unwrap_or(0.0);
                capture[index] = shape.capture.unwrap_or(0.0);
                cell[index] = shape.through;
                for pin in &inst.pins {
                    let role = netlist.pins[*pin].role.as_str();
                    pins[*pin] = dsp_pin(role, netlist.pins[*pin].output, &shape, chained);
                    if model == DelayModel::Vivado {
                        dsp_own[*pin] =
                            dsp_pin_delays(f, role, pins[*pin], &shape, input, param("PREG"));
                    }
                }
                // Each operand at its own register. The block's one `input`
                // above is its operand's with fewer, which is right where
                // they are the same and wrong where they are not: with a
                // register on `B` and none on `A` the block was timed as
                // having none, `B` passing what reached it on through the
                // multiplier. See `dsp_operand_registers`.
                if model == DelayModel::Vivado && operand('a') && operand('b') {
                    let registers = (param("AREG"), param("BREG"));
                    let later = (param("MREG"), param("PREG"));
                    for pin in &inst.pins {
                        let role = netlist.pins[*pin].role.as_str();
                        let output = netlist.pins[*pin].output;
                        if let Some((timing, own)) =
                            dsp_operand_registers(f, role, output, pins[*pin], registers, later)
                        {
                            pins[*pin] = timing;
                            dsp_own[*pin] = own;
                        }
                    }
                }
                if let Some(c) = clock {
                    let (clock, duty) = at(c);
                    domain[index] = domain_on(clock, falls(index), duty);
                }
            }
            "iodelay" => {
                // Through from its data input to `DATAOUT`, by what its
                // parameters make it (`idelay_arc`); a variable delay's
                // controls end paths on `C`, at a flip-flop's setup, which
                // was not measured, and its count starts them.
                cell[index] = design.modules[top].cells.get(inst.cell).map_or_else(
                    || idelay_arc(&crate::ir::Attrs::new(), f),
                    |c| idelay_arc(&c.params, f),
                );
                (launch[index], capture[index]) = (IDELAY_COUNT_LAUNCH, f.ff_setup);
                for pin in &inst.pins {
                    let role = netlist.pins[*pin].role.as_str();
                    pins[*pin] = match role {
                        "idatain" | "datain" | "dataout" => PinTiming::Through,
                        _ if is_clock(role) => PinTiming::Ignored,
                        _ if netlist.pins[*pin].output => PinTiming::Start,
                        _ => PinTiming::End,
                    };
                }
                if let Some(c) = clock {
                    let (clock, duty) = at(c);
                    domain[index] = domain_on(clock, falls(index), duty);
                }
            }
            "mmcm" | "pll" | "sysmon" => {
                // A clock manager's or the XADC's register port is a
                // synchronous interface on its `DCLK`: the address, data
                // and strobes end paths, the data out and ready start
                // them. Nothing else of it is a path in the fabric's
                // sense. It used to fall to the arm below, whose clock is
                // the first pin with a clock's name — `CLKIN2`, or
                // `CLKINSEL`, tied off — so the whole port was in no
                // domain and untimed, and the logic analyser's MMCM on the
                // Husky Plus refused NewAE's divider writes in some builds
                // and took them in others.
                (launch[index], capture[index]) = (f.bram_launch, f.bram_setup);
                for pin in &inst.pins {
                    let role = netlist.pins[*pin].role.as_str();
                    pins[*pin] = match role {
                        "daddr" | "di" | "den" | "dwe" | "psen" | "psincdec" => PinTiming::End,
                        "do" | "drdy" | "psdone" => PinTiming::Start,
                        _ => PinTiming::Ignored,
                    };
                }
                // The fine phase shift is the same kind of port on `PSCLK`,
                // and the glitch generator's MMCMs on the Husky Plus have
                // it on `clk_usb` with the register port. One domain an
                // instance: `DCLK`'s, or `PSCLK`'s when it has no `DCLK`.
                let clock_of_role = |role: &str| {
                    inst.pins
                        .iter()
                        .find(|p| netlist.pins[**p].role == role)
                        .and_then(|p| netlist.pins[*p].signal)
                };
                let dclk = clock_of_role("dclk").or_else(|| clock_of_role("psclk"));
                if let Some(c) = dclk {
                    let (clock, duty) = at(c);
                    domain[index] = domain_on(clock, false, duty);
                }
            }
            _ => {
                // A flip-flop, a block RAM, and anything else clocked
                // starts paths at its outputs and ends them at its inputs.
                // A latch is timed as a flip-flop on `G`, which is the edge
                // that closes it: what it holds starts a path and what it
                // takes ends one. A path *through* an open latch, which is
                // what time borrowing is, is not followed, so a design that
                // relies on one is timed as if it could not.
                (launch[index], capture[index]) = match kind {
                    "ff" | "latch" => (f.ff_launch, f.ff_setup),
                    "bram" | "bram36" | "fifo18" | "fifo36" => (f.bram_launch, f.bram_setup),
                    _ => (f.ff_launch, f.ff_setup),
                };
                for pin in &inst.pins {
                    let role = netlist.pins[*pin].role.as_str();
                    // A block RAM cascade's pins are a fixed wire from one
                    // block to the next, not a path that starts or ends at
                    // either: the read is the upper block's.
                    let cascade = role.ends_with("_cascadein") || role.ends_with("_cascadeout");
                    pins[*pin] = if is_clock(role) || cascade {
                        PinTiming::Ignored
                    } else if netlist.pins[*pin].output {
                        PinTiming::Start
                    } else {
                        PinTiming::End
                    };
                }
                if let Some(c) = clock {
                    let (clock, duty) = at(c);
                    domain[index] = domain_on(clock, falls(index), duty);
                }
                // A block RAM's two ports may be on two clocks, each port's
                // pins in its own: see `PlaceTiming::pin_domain`.
                if matches!(kind, "bram" | "bram36" | "fifo18" | "fifo36") {
                    for port in ["p0_", "p1_"] {
                        let clk = format!("{port}clk");
                        let Some(c) = inst
                            .pins
                            .iter()
                            .find(|p| netlist.pins[**p].role == clk)
                            .and_then(|p| netlist.pins[*p].signal)
                        else {
                            continue;
                        };
                        // Each port on the edge its own inverter makes it:
                        // a block RAM's `IS_CLKARDCLK_INVERTED` and
                        // `IS_CLKBWRCLK_INVERTED`, a FIFO's `IS_RDCLK_INVERTED`
                        // and `IS_WRCLK_INVERTED`.
                        let keys: [&str; 2] = if port == "p0_" {
                            ["IS_CLKARDCLK_INVERTED", "IS_RDCLK_INVERTED"]
                        } else {
                            ["IS_CLKBWRCLK_INVERTED", "IS_WRCLK_INVERTED"]
                        };
                        let falling = keys.iter().any(|key| param_set(index, key));
                        let (clock, duty) = at(c);
                        let port_domain = domain_on(clock, falling, duty);
                        for pin in &inst.pins {
                            if netlist.pins[*pin].role.starts_with(port) {
                                pin_domain[*pin] = Some(port_domain);
                            }
                        }
                    }
                }
                // An `IDDR`'s `Q2` and an `ODDR`'s `D2` are on the other edge
                // of the cell's clock than `Q1` and `D1` when the cell is
                // `OPPOSITE_EDGE`, which is the primitives' default: what
                // leaves `Q2` for the fabric left on the falling edge, and
                // what reaches `D2` is taken on it. `SAME_EDGE` and
                // `SAME_EDGE_PIPELINED` present both on the one edge.
                // UG471's account of the modes, quoted and not measured.
                if matches!(inst.primitive.as_str(), "IDDR" | "IDDR_2CLK" | "ODDR")
                    && let Some(c) = clock
                {
                    let opposite = design.modules[top]
                        .cells
                        .get(inst.cell)
                        .and_then(|cell| cell.params.get("DDR_CLK_EDGE"))
                        .and_then(AttrValue::as_str)
                        .is_none_or(|mode| mode == "OPPOSITE_EDGE");
                    if opposite {
                        let (clock, duty) = at(c);
                        let other = domain_on(clock, !falls(index), duty);
                        for pin in &inst.pins {
                            if matches!(netlist.pins[*pin].role.as_str(), "q2" | "d2") {
                                pin_domain[*pin] = Some(other);
                            }
                        }
                    }
                }
            }
        }
    }
    // An input delay puts a pad in its clock's domain, launched that long
    // after the clock's edge, and against the clock's arrival at the
    // register it races (`CLOCK_INSERTION`) rather than an ideal one. A
    // clock that clocks nothing here has no domain, and its delays nothing
    // to apply to.
    for delay in &constraints.input_delays {
        let index = match names.iter().position(|n| *n == delay.clock) {
            Some(index) => index,
            None => {
                // A clock only whose falling edge clocks anything here: the
                // delay is after its rising edge all the same, so the pad is
                // in a rising domain made for it, and its paths to those
                // registers are a crossing from one edge to the other.
                let falling = format!("{}{FALLING_EDGE}", delay.clock);
                let Some(fall) = names.iter().position(|n| *n == falling) else {
                    continue;
                };
                let duty = edges[fall].2;
                names.push(delay.clock.clone());
                periods.push(periods[fall]);
                origins.push(origins[fall].map(|(manager, phase)| (manager, phase - duty)));
                edges.push((delay.clock.clone(), false, duty));
                names.len() - 1
            }
        };
        for (i, inst) in netlist.instances.iter().enumerate() {
            if inst.kind == "io" && delay.ports.iter().any(|g| answers(g, i)) {
                launch[i] = f.input_buffer + delay.delay_ns - f.clock_insertion;
                domain[i] = PathDomain::Clock(index);
            }
        }
    }
    // An output delay puts a pad's inputs in its clock's domain, to be
    // settled that long before the clock's edge at the device outside, as
    // that device sees it: the data leaves a register whose clock came in at
    // a pad and through the network (`CLOCK_INSERTION`), and crosses the
    // output buffer, so the pad's capture is the three together. With
    // `-clock_fall` the edge is the falling one, a domain of its own, which
    // the registers on the rising edge reach in the time the clock is high.
    // A clock that clocks nothing here has no domain, and its delays nothing
    // to apply to. Of two delays on one pad the later stands.
    //
    // What the pad carries into the fabric stays as it was: in the domain an
    // input delay or the clock it carries gave it, or in none.
    let mut output_delay = vec![f64::NAN; n];
    for delay in &constraints.output_delays {
        let falling = format!("{}{FALLING_EDGE}", delay.clock);
        let (name, other) = if delay.falling {
            (&falling, &delay.clock)
        } else {
            (&delay.clock, &falling)
        };
        let index = match names.iter().position(|n| n == name) {
            Some(index) => index,
            None => {
                // A clock only whose other edge clocks anything here: this
                // edge's domain is made for the pads, and the paths to them
                // are a crossing from one edge to the other.
                let Some(from) = names.iter().position(|n| n == other) else {
                    continue;
                };
                let duty = edges[from].2;
                let shift = if delay.falling { duty } else { -duty };
                names.push(name.clone());
                periods.push(periods[from]);
                origins.push(origins[from].map(|(manager, phase)| (manager, phase + shift)));
                edges.push((delay.clock.clone(), delay.falling, duty));
                names.len() - 1
            }
        };
        for (i, inst) in netlist.instances.iter().enumerate() {
            if inst.kind != "io" || !delay.ports.iter().any(|g| answers(g, i)) {
                continue;
            }
            // A pad nothing drives has no path to hold.
            if !inst.pins.iter().any(|p| pins[*p] == PinTiming::End) {
                continue;
            }
            capture[i] = f.output_buffer + delay.delay_ns + f.clock_insertion;
            output_delay[i] = delay.delay_ns;
            let was = domain[i];
            if was == PathDomain::Clock(index) {
                for pin in &inst.pins {
                    if pins[*pin] == PinTiming::End {
                        pin_domain[*pin] = None;
                    }
                }
            } else if matches!(was, PathDomain::Clock(_)) {
                // In another domain by its input delay: only what ends at
                // the pad is in this one.
                for pin in &inst.pins {
                    if pins[*pin] == PinTiming::End {
                        pin_domain[*pin] = Some(PathDomain::Clock(index));
                    }
                }
            } else {
                domain[i] = PathDomain::Clock(index);
                for pin in &inst.pins {
                    pin_domain[*pin] = (pins[*pin] != PinTiming::End).then_some(was);
                }
            }
        }
    }
    if output_delay.iter().all(|d| d.is_nan()) {
        output_delay.clear();
    }
    // A maximum delay with one end gives the paths from or to the
    // instances it names that delay instead of what their clocks give them
    // (`PlaceTiming::max_from`, `PlaceTiming::max_to`): the time from the
    // launching edge to when the data must be settled at its end, with or
    // without `-datapath_only`, which this timing does not tell apart. NewAE
    // give the Husky Plus's bus 15 ns where `clk_usb` is 10.4, through the
    // registers its address and FIFO count are held in and the data pads'
    // tristates. Of two on one instance the shorter stands. A pad's or
    // anything else's not in one clock's domain is left alone, and
    // `unapplied_exceptions` says so.
    //
    // Until 2026-12-12 this was the instance's launch made that much
    // earlier, or its capture that much later, than the period: which the
    // placement's first round read, and nothing after it, a register's launch
    // and setup being rewritten for the site it is placed on
    // (`place_timing_on_sites`, `PlaceTiming::launch_from`). The route, its
    // report and the verdict held those paths to the period, and nothing
    // said so.
    let mut max_from = vec![f64::NAN; n];
    let mut max_to = vec![f64::NAN; n];
    for delay in &constraints.max_delays {
        let (glob, slot) = match (&delay.path.from, &delay.path.to) {
            (Some(g), None) => (g, &mut max_from),
            (None, Some(g)) => (g, &mut max_to),
            _ => continue,
        };
        for i in 0..n {
            if !matches!(domain[i], PathDomain::Clock(_)) || !answers(glob, i) {
                continue;
            }
            slot[i] = if slot[i].is_nan() {
                delay.delay_ns
            } else {
                slot[i].min(delay.delay_ns)
            };
        }
    }
    if max_from.iter().all(|m| m.is_nan()) {
        max_from.clear();
    }
    if max_to.iter().all(|m| m.is_nan()) {
        max_to.clear();
    }
    let mut related = related_domains(&periods, &origins);
    let other_edge = edge_relations(&periods, &edges, &mut related);
    let excepted = except_clocks(netlist, constraints, &names, &periods, &mut related);
    let mut pin_delays = own_pin_delays(netlist, &pins, f, model);
    if model == DelayModel::Vivado {
        // Every path's capture carries the clock's margin, a pin's own setup
        // as well as an instance's.
        for c in &mut capture {
            *c += f.clock_margin;
        }
        pin_delays.launch = vec![None; netlist.pins.len()];
        for (pin, own) in dsp_own.iter().enumerate() {
            if let Some(setup) = own.capture {
                pin_delays.capture[pin] = Some(setup + f.clock_margin);
            }
            pin_delays.launch[pin] = own.launch;
        }
    }
    (
        PlaceTiming {
            pins,
            cell,
            launch,
            capture,
            domain,
            periods,
            wire: f.wire,
            rounds: 3,
            weight: 8.0,
            exponent: 3,
            reaches,
            cycles,
            untimed_from,
            untimed_to,
            frozen,
            pin_domain,
            pin_delays,
            // A dedicated group's own wires: see `PlaceTiming::local_wire`.
            // Vivado's timer puts nothing on a carry's cascade, a table's
            // output into its lane's flip-flop or carry, or a multiplexer's
            // inputs (`docs/fpga-vivado-parity.md`, "Filling slices").
            local_wire: (model != DelayModel::Legacy).then_some(0.0),
            local: Vec::new(),
            clock: Vec::new(),
            skew: Vec::new(),
            bel_launch: Vec::new(),
            clock_region: Vec::new(),
            region_margin: f.region_margin,
            region: Vec::new(),
            related,
            excepted,
            max_from,
            max_to,
            other_edge,
            output_delay,
            between: Betweens::new(n, between_exceptions(netlist, constraints)),
        },
        names,
    )
}

/// Whether `instance` answers to `glob`, a path constraint's end: by its own
/// name and, for a pad's buffer (`LED_ADC$io0`), by its port's (`LED_ADC`),
/// which is what a constraint names and what the constraints' own check
/// knows.
fn instance_answers(netlist: &Netlist, glob: &str, instance: usize) -> bool {
    let inst = &netlist.instances[instance];
    matches_glob(glob, &inst.name)
        || (inst.kind == "io"
            && inst
                .name
                .split_once('$')
                .is_some_and(|(port, _)| matches_glob(glob, port)))
}

/// The exceptions of `constraints` that name both ends of their paths, as
/// [`Betweens`] takes them: a `set_false_path`, a `set_multicycle_path`
/// (not a hold one) and a `set_max_delay` with both `-from` and `-to`, and
/// a `set_multicycle_path -from` alone, which is every path from its
/// starts. One line of a file is one exception, whatever it names: an XDC's
/// line with several cells at each end is kept as a path for each pair of
/// them, all of one span, and is the paths from any of its starts to any of
/// its ends.
fn between_exceptions(netlist: &Netlist, constraints: &Constraints) -> Vec<Between> {
    let n = netlist.instances.len();
    let answering = |globs: &[&str]| -> Vec<bool> {
        (0..n)
            .map(|i| globs.iter().any(|g| instance_answers(netlist, g, i)))
            .collect()
    };
    between_lines(constraints)
        .into_iter()
        .map(|line| Between {
            from: answering(&line.from),
            to: if line.to.is_empty() {
                Vec::new()
            } else {
                answering(&line.to)
            },
            kind: line.kind,
        })
        .collect()
}

/// One line of the constraints naming both ends of its paths, or a
/// multicycle path naming its start alone: see [`between_exceptions`].
struct BetweenLine<'a> {
    command: &'static str,
    kind: BetweenKind,
    span: crate::source::Span,
    /// The globs over its starts, each once, sorted.
    from: Vec<&'a str>,
    /// The globs over its ends; empty for a multicycle path by its start.
    to: Vec<&'a str>,
}

/// The lines [`between_exceptions`] makes exceptions of, in the order of
/// their kind (false paths, multicycle paths with both ends, those with a
/// start alone, maximum delays) and then of where they are written.
fn between_lines(constraints: &Constraints) -> Vec<BetweenLine<'_>> {
    type Ends<'a> = (crate::source::Span, Vec<&'a str>, Vec<&'a str>);
    let mut lines: std::collections::BTreeMap<(u8, usize, u32, u64), Ends> =
        std::collections::BTreeMap::new();
    let paths = constraints
        .false_paths
        .iter()
        .map(|path| (0u8, 0u64, path))
        .chain(
            constraints
                .multicycle_paths
                .iter()
                .filter(|m| !m.hold)
                .map(|m| {
                    (
                        if m.path.to.is_some() { 1 } else { 2 },
                        u64::from(m.cycles),
                        &m.path,
                    )
                }),
        )
        .chain(
            constraints
                .max_delays
                .iter()
                .map(|d| (3, d.delay_ns.to_bits(), &d.path)),
        );
    for (kind, figure, path) in paths {
        let Some(from) = &path.from else { continue };
        if path.to.is_none() && kind != 2 {
            continue;
        }
        let entry = lines
            .entry((kind, path.span.file.index(), path.span.start, figure))
            .or_insert_with(|| (path.span, Vec::new(), Vec::new()));
        entry.1.push(from);
        if let Some(to) = &path.to {
            entry.2.push(to);
        }
    }
    lines
        .into_iter()
        .map(|((kind, _, _, figure), (span, mut from, mut to))| {
            from.sort_unstable();
            from.dedup();
            to.sort_unstable();
            to.dedup();
            BetweenLine {
                command: match kind {
                    0 => "set_false_path",
                    3 => "set_max_delay",
                    _ => "set_multicycle_path",
                },
                kind: match kind {
                    0 => BetweenKind::False,
                    3 => BetweenKind::MaxDelay(f64::from_bits(figure)),
                    _ => BetweenKind::Multicycle(u32::try_from(figure).unwrap_or(u32::MAX).max(1)),
                },
                span,
                from,
                to,
            }
        })
        .collect()
}

/// What the name of a clock's falling-edge domain ends in, after the clock's
/// own: `clk (falling edge)`. See [`place_timing`].
pub const FALLING_EDGE: &str = " (falling edge)";

/// The clock a domain is an edge of, by the domain's name: the name itself,
/// or for a falling-edge domain ([`FALLING_EDGE`]) the name before that.
#[must_use]
pub fn clock_of_domain(name: &str) -> &str {
    name.strip_suffix(FALLING_EDGE).unwrap_or(name)
}

/// The relations between the two edges of each clock that has registers on
/// both, added to `related` where it has none for the pair, and each
/// domain's other edge ([`PlaceTiming::other_edge`]; empty when no clock has
/// both).
///
/// `edges` is each domain's clock, whether it is the falling edge, and the
/// part of the period the clock is high for. From the rising edge to the
/// falling one a path has that part of the period, and from the falling edge
/// to the next rising one the rest: half each for an even clock, which is
/// every clock no `create_clock -waveform` or `CLKOUTn_DUTY_CYCLE` says
/// otherwise of. The two edges of a clock manager's output are related
/// already ([`related_domains`], the falling edge being the output so much
/// later), to the same figures, and are left as they are.
fn edge_relations(
    periods: &[f64],
    edges: &[(String, bool, f64)],
    related: &mut Vec<ClockRelation>,
) -> Vec<Option<usize>> {
    let mut other = vec![None; edges.len()];
    for (rise, (clock, falling, duty)) in edges.iter().enumerate() {
        if *falling {
            continue;
        }
        let Some(fall) = edges.iter().position(|(c, f, _)| *f && c == clock) else {
            continue;
        };
        other[rise] = Some(fall);
        other[fall] = Some(rise);
        let period = periods[rise];
        if period.is_nan() || period <= 0.0 {
            continue;
        }
        for (launch, capture, setup) in [
            (rise, fall, duty * period),
            (fall, rise, (1.0 - duty) * period),
        ] {
            let known = related
                .iter()
                .any(|r| r.launch == launch && r.capture == capture);
            if !known && setup > 0.0 {
                related.push(ClockRelation {
                    launch,
                    capture,
                    setup,
                });
            }
        }
    }
    if other.iter().all(Option::is_none) {
        other.clear();
    }
    other
}

/// A path constraint that changes nothing, or less than it says: see
/// [`unapplied_exceptions`].
#[derive(Clone, Debug, PartialEq)]
pub struct Unapplied {
    /// What is not applied and why, a sentence without its full stop.
    pub message: String,
    /// Where the constraint was written.
    pub span: crate::source::Span,
    /// Whether it is one naming both ends of its paths.
    pub both_ends: bool,
}

/// The path constraints naming cells (`Constraints::false_paths`,
/// `multicycle_paths`, `max_delays`) that [`place_timing`] does not apply to
/// `netlist`, or applies to less than they name, each with why. `timing` is
/// what it made.
///
/// An end that no instance of the placed design answers to changes nothing;
/// the cells may have been optimised away, or the glob mistyped. A maximum
/// delay is applied to cells in one clock's domain: a pad no constraint puts
/// in one, or a cell no clock reaches, is left as it was. And one naming both
/// ends, or a multicycle path by its start, changes nothing when either end
/// names nothing here or nothing it starts from is timed (it is applied
/// otherwise, since 2026-12-13: `between_exceptions`).
///
/// Until 2026-12-12 each of these was silent from a `.rcf`, and the last two
/// from an XDC too.
#[must_use]
pub fn unapplied_exceptions(
    netlist: &Netlist,
    constraints: &Constraints,
    timing: &PlaceTiming,
) -> Vec<Unapplied> {
    let mut out = Vec::new();
    let matched = |glob: &str| -> Vec<usize> {
        (0..netlist.instances.len())
            .filter(|i| instance_answers(netlist, glob, *i))
            .collect()
    };
    let clocked = |i: usize| matches!(timing.domain.get(i), Some(PathDomain::Clock(_)));
    let false_paths = constraints
        .false_paths
        .iter()
        .map(|path| ("set_false_path", path, false, false));
    let multicycles = constraints
        .multicycle_paths
        .iter()
        .filter(|multi| !multi.hold)
        .map(|multi| ("set_multicycle_path", &multi.path, true, false));
    let max_delays = constraints
        .max_delays
        .iter()
        .map(|delay| ("set_max_delay", &delay.path, false, true));
    for (command, path, by_end, in_domain) in false_paths.chain(multicycles).chain(max_delays) {
        let mut say = |message: String| {
            out.push(Unapplied {
                message,
                span: path.span,
                both_ends: false,
            });
        };
        // One naming both ends, and a multicycle path by its start, are a
        // line each below.
        let (flag, glob) = match (&path.from, &path.to) {
            (Some(_), Some(_)) => continue,
            (Some(_), None) if by_end => continue,
            (Some(from), None) => ("-from", from),
            (None, Some(to)) => ("-to", to),
            (None, None) => continue,
        };
        let named = matched(glob);
        if named.is_empty() {
            say(format!(
                "`{command} {flag} {glob}` names no cell or pad of the placed design, so it \
                 changes nothing"
            ));
            continue;
        }
        if !in_domain {
            continue;
        }
        let outside = named.iter().filter(|i| !clocked(**i)).count();
        if outside == named.len() {
            say(format!(
                "`{command} {flag} {glob}` names {outside} cell(s) or pad(s), none in one \
                 clock's domain, so it changes nothing: a maximum delay is applied to what a \
                 clock times (a pad, once an input delay puts it in a clock's domain)"
            ));
        } else if outside > 0 {
            say(format!(
                "`{command} {flag} {glob}`: {outside} of the {} cell(s) or pad(s) it names \
                 are in no one clock's domain and are left as they were",
                named.len()
            ));
        }
    }
    // A line naming both ends, or a multicycle path's start, is applied to
    // the paths from the cells its starts name to those its ends name
    // (`between_exceptions`), so it changes nothing when either end names
    // nothing here, or when nothing it starts from is timed.
    for line in between_lines(constraints) {
        let count = |globs: &[&str]| {
            (0..netlist.instances.len())
                .filter(|i| globs.iter().any(|g| instance_answers(netlist, g, *i)))
                .count()
        };
        let shown = |globs: &[&str]| match globs {
            [one] => (*one).to_owned(),
            [first, ..] => format!("{first} (the first of {})", globs.len()),
            [] => String::new(),
        };
        let written = if line.to.is_empty() {
            format!("`{} -from {}`", line.command, shown(&line.from))
        } else {
            format!(
                "`{} -from {} -to {}`",
                line.command,
                shown(&line.from),
                shown(&line.to)
            )
        };
        let timed = (0..netlist.instances.len())
            .filter(|i| {
                timing.domain.get(*i) != Some(&PathDomain::Untimed)
                    && line.from.iter().any(|g| instance_answers(netlist, g, *i))
            })
            .count();
        let why = if count(&line.from) == 0 {
            "its `-from` names no cell or pad of the placed design"
        } else if !line.to.is_empty() && count(&line.to) == 0 {
            "its `-to` names no cell or pad of the placed design"
        } else if timed == 0 {
            "nothing its `-from` names is timed (a pad no constraint puts in a clock's domain, \
             or a cell no clock reaches)"
        } else {
            continue;
        };
        out.push(Unapplied {
            message: format!("{written} changes nothing: {why}"),
            span: line.span,
            both_ends: !line.to.is_empty(),
        });
    }
    out
}

/// One pad an output delay holds, as a routed or estimated design meets it:
/// see [`output_delay_checks`].
#[derive(Clone, Debug, PartialEq)]
pub struct OutputDelayCheck {
    /// The pad's buffer, by its instance's name (`stp$io0`).
    pub pad: String,
    /// The pad's pin the path ends at, by its role: the data, or the
    /// tristate's enable.
    pub role: String,
    /// The domain the path was launched in, and the pad's own, as indices
    /// into the names [`place_timing`] gives.
    pub launch: usize,
    /// See [`OutputDelayCheck::launch`].
    pub capture: usize,
    /// The delay the constraint asks, ns.
    pub delay_ns: f64,
    /// What the clock is charged from its own pad to a register, ns:
    /// `Figures::clock_insertion` and `Figures::clock_margin`.
    pub clock_ns: f64,
    /// From the launching register's clock to the pad's buffer, ns: where
    /// the register's clock is later than the earliest
    /// (`PlaceTiming::skew`), its clock to output, and every cell and
    /// connection after it.
    pub data_ns: f64,
    /// The output buffer, ns: `Figures::output_buffer`.
    pub buffer_ns: f64,
    /// When the pad has to be settled, ns after the launching edge at the
    /// clock's pad: the time between the two edges less the delay.
    pub required_ns: f64,
}

impl OutputDelayCheck {
    /// When the pad is settled, ns after the launching edge at the clock's
    /// own pad.
    #[must_use]
    pub fn arrival_ns(&self) -> f64 {
        self.clock_ns + self.data_ns + self.buffer_ns
    }

    /// What is left: negative when the pad is late.
    #[must_use]
    pub fn slack_ns(&self) -> f64 {
        self.required_ns - self.arrival_ns()
    }
}

/// Every pad an output delay holds (`PlaceTiming::output_delay`) with the
/// latest path to it, each connection's delay in `wire` as
/// [`crate::fpga::place::endpoint_checks`] takes it, taken apart into what
/// the figure is made of; in the order of that function, a pad once for each
/// group of paths that reaches it.
///
/// The analysis times such a pad as any endpoint, its capture carrying the
/// delay, the output buffer and the clock's way in; this says the same
/// check the way the constraint is written, the arrival at the pad against
/// the capturing edge less the delay.
///
/// **What is in the arrival, and what is not.** In it: the clock from its
/// own pad to a register as one figure a speed grade
/// (`Figures::clock_insertion`, Vivado's for one design whose clock comes
/// in at a pad and through a global buffer, with the margin every capture
/// carries), where this register's clock is later than the earliest by the
/// die's table (`PlaceTiming::clock`, for the dies measured), the register's
/// clock to output, the cells and the routed connections to the pad, and the
/// output buffer as one figure (`Figures::output_buffer`, Vivado's arc at
/// `LVCMOS33`). Not in it: this design's own clock route from its pad to its
/// buffer, which is not timed, so a clock that enters far from its buffer, or
/// through a clock manager that takes the insertion out, is charged the same
/// figure; the pad's own standard, drive and slew; the board. Nothing here
/// checks the hold of what the pad drives.
#[must_use]
pub fn output_delay_checks(
    netlist: &Netlist,
    timing: &PlaceTiming,
    wire: &[f64],
    model: DelayModel,
    grade: SpeedGrade,
) -> Vec<OutputDelayCheck> {
    if timing.output_delay.is_empty() {
        return Vec::new();
    }
    let f = figures(model, grade);
    crate::fpga::place::endpoint_checks(netlist, timing, wire)
        .into_iter()
        .filter_map(|check| {
            let pin = &netlist.pins[check.pin];
            let delay_ns = timing.output_delay_of(pin.instance)?;
            let clock_ns = f.clock_insertion + f.clock_margin;
            Some(OutputDelayCheck {
                pad: netlist.instances[pin.instance].name.clone(),
                role: pin.role.clone(),
                launch: check.launch,
                capture: check.capture,
                delay_ns,
                clock_ns,
                data_ns: check.at - clock_ns - f.output_buffer - delay_ns,
                buffer_ns: f.output_buffer,
                required_ns: check.required - delay_ns,
            })
        })
        .collect()
}

/// The output delays of `constraints` that [`place_timing`] applies to
/// nothing of `netlist`, each with why, a sentence without its full stop:
/// one whose clock times nothing here (neither of its edges is among
/// `names`, the domains [`place_timing`] made), and one whose ports no
/// driven pad of the placed design answers to.
#[must_use]
pub fn unapplied_output_delays(
    netlist: &Netlist,
    constraints: &Constraints,
    timing: &PlaceTiming,
    names: &[String],
) -> Vec<String> {
    let mut out = Vec::new();
    for delay in &constraints.output_delays {
        let ports = delay.ports.join(" ");
        if !names.iter().any(|n| clock_of_domain(n) == delay.clock) {
            out.push(format!(
                "`set_output_delay -clock {} {ports}` is not applied: no register here is on \
                 that clock, so the pads it names are not timed (the clocks that time something \
                 are: {}); a delay is against the clock the registers driving the pad are on, \
                 or its other edge",
                delay.clock,
                if names.is_empty() {
                    "none".to_owned()
                } else {
                    names.join(", ")
                }
            ));
            continue;
        }
        let held = netlist.instances.iter().enumerate().any(|(i, inst)| {
            inst.kind == "io"
                && timing.output_delay_of(i).is_some()
                && delay.ports.iter().any(|g| instance_answers(netlist, g, i))
        });
        if !held {
            out.push(format!(
                "`set_output_delay -clock {} {ports}` names no pad of the placed design that \
                 anything drives, so it changes nothing",
                delay.clock
            ));
        }
    }
    out
}

/// Where the clock of the registers behind a pad comes from, for
/// [`output_delay_clocks`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum ClockWay {
    /// Through a global or regional buffer, from a pad or the fabric.
    Buffered,
    /// Through no buffer: general interconnect.
    Unbuffered,
    /// From a clock manager's output.
    Managed,
}

/// What [`output_delay_checks`]' one figure for the clock's way in does not
/// fit, of the pads an output delay holds (`PlaceTiming::output_delay`),
/// each a sentence without its full stop; nothing for a design whose held
/// pads are all driven by registers on a clock that comes through a global
/// buffer and no clock manager.
///
/// That figure (`Figures::clock_insertion`) is a clock's from its pad
/// through a global buffer to a register. A clock no global buffer drives
/// reaches its registers through general interconnect, by a route this
/// timing does not count: the pad may be later than said by more than the
/// figure, so the check does not hold. A clock manager's output reaches them
/// with whatever of the insertion the manager's feedback takes out, so the
/// pad is earlier than said, by up to the figure: the check errs late.
#[must_use]
pub fn output_delay_clocks(netlist: &Netlist, timing: &PlaceTiming) -> Vec<String> {
    let class = |pin: usize| timing.pins.get(pin).copied().unwrap_or(PinTiming::Ignored);
    let driver_of = |pin: usize| {
        netlist.pins[pin]
            .signal
            .and_then(|s| netlist.signals[s].driver)
    };
    // The way of the clock on `instance`'s clock pin, if it has one.
    let way = |instance: usize| -> Option<ClockWay> {
        let inst = &netlist.instances[instance];
        let clock = inst
            .pins
            .iter()
            .find(|p| !netlist.pins[**p].output && is_clock(&netlist.pins[**p].role))?;
        let mut pin = *clock;
        let mut buffered = false;
        for _ in 0..8 {
            let Some(driver) = driver_of(pin) else { break };
            let from = &netlist.instances[netlist.pins[driver].instance];
            match from.kind.as_str() {
                "mmcm" | "pll" => return Some(ClockWay::Managed),
                kind if kind == "gb" || super::is_regional_kind(kind) => {
                    buffered = true;
                    let Some(input) = from
                        .pins
                        .iter()
                        .find(|p| !netlist.pins[**p].output && netlist.pins[**p].role == "i")
                    else {
                        break;
                    };
                    pin = *input;
                }
                _ => break,
            }
        }
        Some(if buffered {
            ClockWay::Buffered
        } else {
            ClockWay::Unbuffered
        })
    };
    let mut pads = [0usize; 3];
    for (pad, inst) in netlist.instances.iter().enumerate() {
        if timing.output_delay_of(pad).is_none() {
            continue;
        }
        // Back from the pad through the cells paths pass through, to the
        // registers that start them.
        let mut ways: Vec<ClockWay> = Vec::new();
        let mut seen: HashSet<usize> = HashSet::new();
        let mut stack: Vec<usize> = inst
            .pins
            .iter()
            .copied()
            .filter(|p| class(*p) == PinTiming::End)
            .collect();
        while let Some(input) = stack.pop() {
            let Some(driver) = driver_of(input) else {
                continue;
            };
            let cell = netlist.pins[driver].instance;
            match class(driver) {
                PinTiming::Start => ways.extend(way(cell)),
                PinTiming::Through if seen.insert(cell) => {
                    stack.extend(
                        netlist.instances[cell].pins.iter().copied().filter(|p| {
                            !netlist.pins[*p].output && class(*p) == PinTiming::Through
                        }),
                    );
                }
                _ => {}
            }
        }
        ways.sort_unstable();
        ways.dedup();
        for way in ways {
            pads[way as usize] += 1;
        }
    }
    let mut out = Vec::new();
    if pads[ClockWay::Unbuffered as usize] > 0 {
        out.push(format!(
            "{} pad(s) an output delay holds are driven by registers whose clock no global \
             buffer drives: their arrival is counted with a clock's way in on the global \
             network, and that clock's route through general interconnect is not timed, so \
             the pad may be later than the report says and the check does not hold for them \
             (`--timing-endpoints` writes each clock's routed arrival at its registers)",
            pads[ClockWay::Unbuffered as usize]
        ));
    }
    if pads[ClockWay::Managed as usize] > 0 {
        out.push(format!(
            "{} pad(s) an output delay holds are driven by registers on a clock manager's \
             output: their arrival is counted as if the clock came straight from its pad \
             through a global buffer, and what of that way in the manager's feedback takes \
             out is not known here, so the pad is earlier than the report says by up to that \
             figure and the check errs late",
            pads[ClockWay::Managed as usize]
        ));
    }
    out
}

/// A clock manager's output by its netlist role, or by its pin's name: its
/// number, and whether it is the inverted one. `out` is a PLL's `CLKOUT0`.
fn manager_output(name: &str) -> Option<(u32, bool)> {
    let rest = name
        .strip_prefix("CLKOUT")
        .or_else(|| name.strip_prefix("out"))?;
    let inverted = rest.ends_with(['b', 'B']);
    let number = rest.trim_end_matches(['b', 'B']);
    let n = if number.is_empty() {
        0
    } else {
        number.parse().ok()?
    };
    Some((n, inverted))
}

/// The domains a constraint's clock names: by a glob over their names, or as
/// an output of a clock manager, the domain named after that output of the
/// instance (`clock_of` names it `<instance>.<role>`). A manager the source
/// instantiates as `u_mmcm` is `u_mmcm` here or a cell inside it
/// (`u_mmcm.u_mmcm`, a library wrapper's), so either answers.
fn domains_named(netlist: &Netlist, names: &[String], clock: &ClockName) -> Vec<usize> {
    match clock {
        // Both edges of a clock answer to its name.
        ClockName::Named(glob) => (0..names.len())
            .filter(|d| matches_glob(glob, clock_of_domain(&names[*d])))
            .collect(),
        ClockName::ManagerOutput { cell, pin } => {
            let Some(wanted) = manager_output(pin) else {
                return Vec::new();
            };
            let mut found = Vec::new();
            for inst in &netlist.instances {
                let inside = inst
                    .name
                    .strip_prefix(cell.as_str())
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'));
                if !inside || !matches!(inst.kind.as_str(), "mmcm" | "pll") {
                    continue;
                }
                for pin in &inst.pins {
                    let role = netlist.pins[*pin].role.as_str();
                    if !netlist.pins[*pin].output || manager_output(role) != Some(wanted) {
                        continue;
                    }
                    let name = format!("{}.{role}", inst.name);
                    for (d, domain) in names.iter().enumerate() {
                        if clock_of_domain(domain) == name && !found.contains(&d) {
                            found.push(d);
                        }
                    }
                }
            }
            found
        }
    }
}

/// The ends of the constraints' exceptions between clocks
/// (`Constraints::clock_exceptions`) that name no domain of `names`, the
/// domains [`place_timing`] made of `netlist`: each as the constraint wrote
/// it and where. Such an exception changes nothing, and a glob mistyped in a
/// `.rcf` is the likeliest reason, so the flow says it.
#[must_use]
pub fn unnamed_clocks(
    netlist: &Netlist,
    constraints: &Constraints,
    names: &[String],
) -> Vec<(String, crate::source::Span)> {
    let mut out = Vec::new();
    for exception in &constraints.clock_exceptions {
        for end in [&exception.from, &exception.to] {
            if end
                .iter()
                .any(|clock| !domains_named(netlist, names, clock).is_empty())
            {
                continue;
            }
            let written: Vec<String> = end
                .iter()
                .map(|clock| match clock {
                    ClockName::Named(glob) => format!("`{glob}`"),
                    ClockName::ManagerOutput { cell, pin } => format!("`{cell}`'s `{pin}`"),
                })
                .collect();
            out.push((written.join(", "), exception.span));
        }
    }
    out
}

/// Applies the constraints' exceptions between clocks
/// (`Constraints::clock_exceptions`) to `related`, and says which pairs they
/// changed ([`PlaceTiming::excepted`]).
///
/// An exception is about the paths between two clocks, and what times those
/// here is the pair's relation, so that is all there is to change: a false
/// path (or `set_clock_groups`) takes the relation out, and the pair's paths
/// are then what every crossing was before 2026-12-10, untimed, in no path
/// group, weighed by nothing in the placement or the route and counted in no
/// domain's longest path. A multicycle path of `cycles` moves the capturing
/// edge on from the first one after the launch by one period fewer than
/// that, periods of the capturing clock or with `-start` of the launching
/// one; a maximum delay is the relation itself.
///
/// Which wins is by kind, as Vivado has it and whatever the order written: a
/// false path over a maximum delay over a multicycle path. Of two of one kind
/// on one pair the later stands. An exception between two clocks that are not
/// related changes nothing, as nothing between them is timed.
fn except_clocks(
    netlist: &Netlist,
    constraints: &Constraints,
    names: &[String],
    periods: &[f64],
    related: &mut Vec<ClockRelation>,
) -> Vec<ClockExcepted> {
    let mut excepted: Vec<ClockExcepted> = Vec::new();
    let rank = |kind: &ClockExceptionKind| match kind {
        ClockExceptionKind::Multicycle { .. } => 0,
        ClockExceptionKind::MaxDelay(_) => 1,
        ClockExceptionKind::FalsePath => 2,
    };
    let edges = related.clone();
    for pass in 0..3 {
        for exception in &constraints.clock_exceptions {
            if rank(&exception.kind) != pass {
                continue;
            }
            let all = |list: &[ClockName]| -> Vec<usize> {
                let mut out = Vec::new();
                for clock in list {
                    for d in domains_named(netlist, names, clock) {
                        if !out.contains(&d) {
                            out.push(d);
                        }
                    }
                }
                out
            };
            let (from, to) = (all(&exception.from), all(&exception.to));
            for &launch in &from {
                for &capture in &to {
                    // Between two clocks: the two edges of one are not a
                    // pair an exception between clocks is about.
                    if launch == capture
                        || clock_of_domain(&names[launch]) == clock_of_domain(&names[capture])
                    {
                        continue;
                    }
                    let Some(at) = related
                        .iter()
                        .position(|r| r.launch == launch && r.capture == capture)
                    else {
                        continue;
                    };
                    // From the edges' own relation, not from what an earlier
                    // exception made of it.
                    let base = edges
                        .iter()
                        .find(|r| r.launch == launch && r.capture == capture)
                        .map_or(related[at].setup, |r| r.setup);
                    let setup = match exception.kind {
                        ClockExceptionKind::FalsePath => None,
                        ClockExceptionKind::Multicycle { cycles, start } => {
                            let period = periods[if start { launch } else { capture }];
                            Some(base + f64::from(cycles.max(1) - 1) * period)
                        }
                        ClockExceptionKind::MaxDelay(ns) => Some(ns),
                    };
                    match setup {
                        Some(setup) => related[at].setup = setup,
                        None => {
                            related.remove(at);
                        }
                    }
                    excepted.retain(|e| !(e.launch == launch && e.capture == capture));
                    excepted.push(ClockExcepted {
                        launch,
                        capture,
                        setup,
                    });
                }
            }
        }
    }
    excepted.sort_by_key(|e| (e.launch, e.capture));
    excepted
}

/// A clock pin's clock, its name and period, and which clock manager's output
/// it is with its phase (`manager_origin`).
type ClockAt = (Option<(String, f64)>, Option<(usize, f64)>);

/// Which clock manager's output the clock on `signal` is, and its phase as a
/// fraction of its period: the manager's instance, and `CLKOUTn_PHASE` over
/// 360, a half more for an inverted output (`CLKOUTnB`).
///
/// Followed back through global buffers (`BUFG`, `BUFGCE`) and horizontal
/// ones (`BUFHCE`) with one input, which pass the clock's edges as they
/// are. `None` for anything else on the way: a buffer that chooses between
/// two clocks (whose output is either), a regional buffer (`BUFR`, which
/// may divide), or no manager at all. And `None` for the feedback output,
/// whose phase `CLKFBOUT_PHASE` moves every other output against: its
/// relation to them is not worked out here.
///
/// The outputs of one manager share their counters' common edge when every
/// phase is zero (UG472, which describes every output as a division of the
/// one VCO); that is what Vivado assumes of the clocks it derives on them.
/// Quoted, not measured on a part.
fn manager_origin(
    design: &Design,
    top: ModuleId,
    netlist: &Netlist,
    signal: usize,
) -> Option<(usize, f64)> {
    let mut signal = signal;
    for _ in 0..8 {
        let driver = netlist.signals[signal].driver?;
        let instance = netlist.pins[driver].instance;
        let inst = &netlist.instances[instance];
        match inst.kind.as_str() {
            "gb" | "bufh" => {
                let input = |role: &str| {
                    inst.pins
                        .iter()
                        .find(|p| !netlist.pins[**p].output && netlist.pins[**p].role == role)
                        .and_then(|p| netlist.pins[*p].signal)
                };
                if input("i1").is_some() {
                    return None;
                }
                signal = input("i")?;
            }
            "mmcm" | "pll" => {
                let role = netlist.pins[driver].role.as_str();
                let rest = role.strip_prefix("out")?;
                let inverted = rest.ends_with('b');
                let number = rest.trim_end_matches('b');
                let n: u32 = if number.is_empty() {
                    0
                } else {
                    number.parse().ok()?
                };
                let name = format!("CLKOUT{n}_PHASE");
                let set = design.modules[top]
                    .cells
                    .get(inst.cell)
                    .is_some_and(|c| c.params.get(&name).is_some());
                let degrees = match real_param(design, top, netlist, instance, &name) {
                    Some(d) => d,
                    // Set, but not to a number: no phase is known.
                    None if set => return None,
                    None => 0.0,
                };
                let half = if inverted { 0.5 } else { 0.0 };
                return Some((instance, degrees / 360.0 + half));
            }
            _ => return None,
        }
    }
    None
}

/// The part of its period the clock on `signal` is high for, when it is a
/// clock manager's output: its `CLKOUTn_DUTY_CYCLE`, half when the cell does
/// not set it, and for an inverted output (`CLKOUTnB`) what is left of one.
/// `None` for anything [`manager_origin`] does not follow to a manager's
/// output, or a parameter set to no number.
fn manager_duty(design: &Design, top: ModuleId, netlist: &Netlist, signal: usize) -> Option<f64> {
    let mut signal = signal;
    for _ in 0..8 {
        let driver = netlist.signals[signal].driver?;
        let instance = netlist.pins[driver].instance;
        let inst = &netlist.instances[instance];
        match inst.kind.as_str() {
            "gb" | "bufh" => {
                let input = |role: &str| {
                    inst.pins
                        .iter()
                        .find(|p| !netlist.pins[**p].output && netlist.pins[**p].role == role)
                        .and_then(|p| netlist.pins[*p].signal)
                };
                if input("i1").is_some() {
                    return None;
                }
                signal = input("i")?;
            }
            "mmcm" | "pll" => {
                let (n, inverted) = manager_output(netlist.pins[driver].role.as_str())?;
                let name = format!("CLKOUT{n}_DUTY_CYCLE");
                let set = design.modules[top]
                    .cells
                    .get(inst.cell)
                    .is_some_and(|c| c.params.get(&name).is_some());
                let duty = match real_param(design, top, netlist, instance, &name) {
                    Some(d) if d > 0.0 && d < 1.0 => d,
                    Some(_) => return None,
                    None if set => return None,
                    None => 0.5,
                };
                return Some(if inverted { 1.0 - duty } else { duty });
            }
            _ => return None,
        }
    }
    None
}

/// Every pair of domains related by being outputs of one clock manager
/// (`origins`, from `manager_origin`), each way, with the setup relation
/// between their edges (`place::setup_relation`). A pair whose periods have
/// no common period within its reach is left out, and so untimed.
fn related_domains(periods: &[f64], origins: &[Option<(usize, f64)>]) -> Vec<ClockRelation> {
    let mut related = Vec::new();
    for (a, origin_a) in origins.iter().enumerate() {
        let Some((manager_a, phase_a)) = origin_a else {
            continue;
        };
        for (b, origin_b) in origins.iter().enumerate() {
            let Some((manager_b, phase_b)) = origin_b else {
                continue;
            };
            if a == b || manager_a != manager_b {
                continue;
            }
            let launch = (periods[a], phase_a * periods[a]);
            let capture = (periods[b], phase_b * periods[b]);
            if let Some(setup) = setup_relation(launch, capture) {
                related.push(ClockRelation {
                    launch: a,
                    capture: b,
                    setup,
                });
            }
        }
    }
    related
}

/// The delays of single pins that `f` has figures for: a flip-flop's clock
/// enable and reset, a shift register's enable, a distributed RAM's write
/// enable and address, a block RAM's inputs by kind, and a carry chain's arcs.
/// Empty for [`LEGACY`], which has none.
fn own_pin_delays(
    netlist: &Netlist,
    pins: &[PinTiming],
    f: &Figures,
    model: DelayModel,
) -> PinDelays {
    let mut own = PinDelays::default();
    if model == DelayModel::Legacy {
        return own;
    }
    own.per_output = true;
    own.capture = vec![None; netlist.pins.len()];
    own.through = vec![None; netlist.pins.len()];
    for inst in &netlist.instances {
        let kind = inst.kind.as_str();
        let lutram = kind == "lutram" || kind.starts_with("lutram_");
        for pin in &inst.pins {
            let role = netlist.pins[*pin].role.as_str();
            // A distributed RAM's write address ends paths though it is a read
            // address too, which is what a setup of its own on a `Through`
            // input says (`PlaceTiming::ends_at`).
            let write =
                lutram && !netlist.pins[*pin].output && lutram_write_bit(kind, role).is_some();
            if pins[*pin] != PinTiming::End && !(write && pins[*pin] == PinTiming::Through) {
                continue;
            }
            let setup = match kind {
                "ff" | "latch" => f.ff_setup_enable.and_then(|(enable, reset)| match role {
                    "en" => Some(enable),
                    "rst" => Some(reset),
                    _ => None,
                }),
                "srl16" | "srl32" => f.srl_setup_enable.filter(|_| role == "ce"),
                _ if lutram => f.lutram_setup_pins.and_then(|(enable, address)| {
                    if role == "we" {
                        Some(enable)
                    } else {
                        lutram_write_bit(kind, role).map(|bit| address[bit])
                    }
                }),
                "bram" | "bram36" | "fifo18" | "fifo36" => {
                    f.bram_setup_pins.and_then(|(data, enable, write)| {
                        let role = role.split_once('_').map_or(role, |(_, r)| r);
                        if role.starts_with("din") {
                            Some(data)
                        } else if role.starts_with("we") {
                            Some(write)
                        } else if role == "en" {
                            Some(enable)
                        } else {
                            None
                        }
                    })
                }
                _ => None,
            };
            own.capture[*pin] = setup.map(|s| s + f.clock_margin);
        }
        if kind == "mux7" || kind == "mux8" {
            // A wide multiplexer's select is slower than its data inputs.
            let select = if kind == "mux7" {
                f.muxf_select.0
            } else {
                f.muxf_select.1
            };
            for pin in &inst.pins {
                if netlist.pins[*pin].role == "s" && pins[*pin] == PinTiming::Through {
                    own.through[*pin] = Some([select; 8]);
                }
            }
            continue;
        }
        if kind != "carry" {
            continue;
        }
        let Some(arcs) = f.carry_arcs else { continue };
        // Each `Through` output's place among the instance's, as the
        // analysis counts them, and where it is in the table's order.
        let outputs: Vec<Option<usize>> = inst
            .pins
            .iter()
            .filter(|p| netlist.pins[**p].output && pins[**p] == PinTiming::Through)
            .map(|p| {
                let role = netlist.pins[*p].role.as_str();
                let (base, bit) = role.split_at(role.len() - 1);
                let bit = bit.parse::<usize>().ok()?;
                match base {
                    "s" if bit < 4 => Some(bit),
                    "co" if bit < 4 => Some(4 + bit),
                    _ => None,
                }
            })
            .collect();
        if outputs.len() > 8 {
            continue;
        }
        for pin in &inst.pins {
            if netlist.pins[*pin].output || pins[*pin] != PinTiming::Through {
                continue;
            }
            let role = netlist.pins[*pin].role.as_str();
            let Some((_, table)) = arcs.iter().find(|(r, _)| *r == role) else {
                continue;
            };
            let mut row = [f.carry; 8];
            for (j, at) in outputs.iter().enumerate() {
                if let Some(at) = at {
                    row[j] = table[*at];
                }
            }
            own.through[*pin] = Some(row);
        }
    }
    own
}

/// When a global clock reaches a slice's flip-flop on one die, in
/// picoseconds after it reaches the earliest: by clock region row and
/// column at the row's `HCLK` row, and a growth for each row away from it.
/// Vivado 2026.1's interconnect delay of the clock net to the clock pin
/// (`get_net_delays -interconnect_only`, the slow corner's maximum) at speed
/// grade 3, **measured** by `tools/vivado-parity/clock_arrival.tcl` and
/// tabled by `clock_arrival.py table`; see [`XC7A100T_CLOCK`] and
/// [`XC7A35T_CLOCK`] for each die's runs.
struct ClockTable {
    /// The grid columns of [`ClockTable::arrival`]: every column of the
    /// die with slices.
    columns: &'static [u32],
    /// The `HCLK` rows, by grid row: each clock region row of
    /// [`ClockTable::arrival`] is the tiles nearer one than any other.
    rows: &'static [u32],
    /// Per region row, top of the die first, and per column of
    /// [`ClockTable::columns`]. A region row whose column had no slice
    /// there takes its nearest column's figure.
    arrival: &'static [&'static [u16]],
    /// How much later the clock reaches a row for each row it is from its
    /// region's `HCLK` row.
    ps_per_row: f64,
}

/// The `xc7a100t`'s [`ClockTable`]: 700 flip-flops a run, 474 held to every
/// even slice column on three rows of each region row and the rest where
/// Vivado put them, from a global buffer at each of `BUFGCTRL_X0Y0`, `X0Y16`
/// and `X0Y31`, which moved none of it by more than 3 ps; every one of the
/// 2,100 is within 6 ps of the table (`testdata/fpga/vivado/clock/arrival.txt`).
/// The outer rows are 120 to 150 ps later than the inner two, the columns
/// past the outermost block RAM columns 40 to 80 ps later than the rest, and
/// a row 0.83 ps later for each row from its `HCLK` row: 19 ps at a region's
/// edge, 23 rows out, against its middle, in every column measured.
const XC7A100T_CLOCK: ClockTable = ClockTable {
    columns: &[
        10, 13, 14, 17, 23, 24, 30, 33, 35, 38, 39, 42, 43, 46, 51, 52, 55, 56, 59, 61, 64, 65, 68,
        69, 72, 74, 80, 83, 84, 90, 93, 98, 100, 103, 104, 107, 112, 114, 117, 123, 124, 130, 133,
        134, 137,
    ],
    rows: &[26, 78, 130, 182],
    arrival: &[
        &[
            232, 232, 230, 230, 170, 171, 170, 170, 170, 170, 169, 169, 169, 169, 167, 165, 165,
            163, 163, 162, 162, 160, 160, 159, 159, 156, 151, 151, 154, 155, 155, 159, 159, 159,
            160, 160, 198, 198, 198, 198, 198, 198, 198, 198, 198,
        ],
        &[
            80, 80, 79, 79, 19, 19, 19, 19, 19, 19, 19, 19, 16, 16, 16, 14, 14, 12, 12, 11, 11, 9,
            9, 7, 7, 5, 0, 0, 3, 4, 4, 8, 8, 8, 9, 9, 70, 72, 72, 77, 79, 84, 84, 86, 86,
        ],
        &[
            103, 103, 102, 102, 42, 42, 42, 42, 42, 42, 42, 42, 39, 39, 39, 37, 37, 35, 35, 34, 34,
            32, 32, 30, 30, 28, 23, 23, 26, 27, 27, 31, 31, 31, 32, 32, 93, 95, 95, 100, 102, 107,
            107, 109, 109,
        ],
        &[
            223, 223, 221, 221, 161, 162, 161, 161, 161, 161, 160, 160, 160, 160, 158, 156, 156,
            154, 154, 153, 153, 151, 151, 150, 150, 147, 142, 142, 145, 146, 146, 150, 150, 150,
            151, 153, 189, 189, 189, 189, 190, 190, 190, 190, 190,
        ],
    ],
    ps_per_row: 0.83,
};

/// The `xc7a35t`'s [`ClockTable`], both packages: Project X-Ray's
/// `xc7a50t` grid, whose three region rows Vivado's `xc7a35t` has whole.
/// Measured as the `xc7a100t`'s was, at `xc7a35tftg256-3`: 700 flip-flops a
/// run, 297 held to every even slice column on three rows of each region
/// row, from `BUFGCTRL_X0Y0`, `X0Y16` and `X0Y31`; every one of the 2,100 is
/// within 6.1 ps of the table against their own insertion delay, and the 700
/// of a fourth run at `xc7a35tcpg236-3` within 5.9 against theirs, which is
/// the FTG256's to 1 ps (`testdata/fpga/vivado/clock/arrival_xc7a35t.txt`).
/// The top region row is 150 ps later than the middle one and the bottom row
/// 23 ps, the columns left of the leftmost block RAM column and right of the
/// rightmost about 60 ps later than the rest, and the growth a row the
/// `xc7a100t`'s, 0.83 ps. The top row has no slices right of column 91, and
/// its figures there are column 91's; no site there is timed.
const XC7A35T_CLOCK: ClockTable = ClockTable {
    columns: &[
        10, 13, 14, 17, 23, 24, 30, 33, 35, 38, 39, 42, 43, 46, 51, 52, 55, 56, 62, 65, 67, 70, 71,
        74, 79, 81, 84, 90, 91, 97, 100, 101, 104,
    ],
    rows: &[26, 78, 130],
    arrival: &[
        &[
            217, 217, 216, 216, 157, 158, 157, 157, 157, 157, 156, 156, 156, 156, 154, 153, 153,
            151, 151, 151, 152, 152, 153, 153, 156, 156, 156, 156, 156, 156, 156, 156, 156,
        ],
        &[
            66, 66, 64, 64, 6, 6, 6, 6, 6, 6, 6, 6, 2, 2, 2, 1, 1, 0, 2, 2, 3, 3, 3, 3, 7, 7, 7, 9,
            9, 65, 65, 69, 69,
        ],
        &[
            89, 89, 87, 87, 29, 29, 29, 29, 29, 29, 29, 29, 25, 25, 25, 24, 24, 23, 25, 25, 26, 26,
            26, 26, 30, 30, 30, 32, 32, 88, 89, 94, 95,
        ],
    ],
    ps_per_row: 0.83,
};

/// [`XC7A100T_CLOCK`] at speed grade 2: the same probe from the same three
/// buffers at `xc7a100tftg256-2`; every one of the 2,100 flip-flops within
/// 5.1 ps of it (`testdata/fpga/vivado/clock/arrival_grades.txt`). Not grade
/// 3's times a factor: the outer region rows are later by more than the inner
/// ones (`docs/fpga-vivado-parity.md`, "Speed grades").
const XC7A100T_CLOCK_2: ClockTable = ClockTable {
    columns: &[
        10, 13, 14, 17, 23, 24, 30, 33, 35, 38, 39, 42, 43, 46, 51, 52, 55, 56, 59, 61, 64, 65, 68,
        69, 72, 74, 80, 83, 84, 90, 93, 98, 100, 103, 104, 107, 112, 114, 117, 123, 124, 130, 133,
        134, 137,
    ],
    rows: &[26, 78, 130, 182],
    arrival: &[
        &[
            252, 252, 251, 251, 183, 184, 183, 183, 183, 183, 182, 182, 181, 181, 180, 179, 179,
            177, 177, 175, 175, 173, 173, 172, 172, 170, 163, 163, 165, 167, 167, 171, 171, 171,
            172, 172, 214, 214, 214, 214, 215, 215, 215, 215, 215,
        ],
        &[
            89, 89, 86, 86, 19, 20, 20, 20, 20, 20, 20, 20, 16, 16, 16, 14, 14, 12, 12, 11, 11, 10,
            10, 8, 8, 5, 0, 0, 1, 4, 4, 8, 8, 8, 9, 9, 78, 80, 80, 84, 86, 93, 93, 94, 94,
        ],
        &[
            108, 108, 105, 105, 38, 39, 39, 39, 39, 39, 39, 39, 35, 35, 35, 33, 33, 31, 31, 30, 30,
            29, 29, 27, 27, 24, 19, 19, 20, 23, 23, 27, 27, 27, 28, 28, 97, 99, 99, 103, 105, 112,
            112, 113, 113,
        ],
        &[
            252, 252, 251, 251, 184, 184, 184, 184, 184, 184, 182, 182, 181, 181, 180, 179, 179,
            177, 177, 175, 175, 174, 174, 172, 172, 170, 164, 164, 165, 167, 167, 171, 171, 171,
            172, 174, 214, 214, 214, 214, 217, 217, 217, 217, 217,
        ],
    ],
    ps_per_row: 0.83,
};

/// [`XC7A100T_CLOCK`] at speed grade 1: the same probe from the same three
/// buffers at `xc7a100tftg256-1`; every one of the 2,100 flip-flops within
/// 3.5 ps of it (`testdata/fpga/vivado/clock/arrival_grades.txt`). Not grade
/// 3's times a factor: the outer region rows are later by more than the inner
/// ones (`docs/fpga-vivado-parity.md`, "Speed grades").
const XC7A100T_CLOCK_1: ClockTable = ClockTable {
    columns: &[
        10, 13, 14, 17, 23, 24, 30, 33, 35, 38, 39, 42, 43, 46, 51, 52, 55, 56, 59, 61, 64, 65, 68,
        69, 72, 74, 80, 83, 84, 90, 93, 98, 100, 103, 104, 107, 112, 114, 117, 123, 124, 130, 133,
        134, 137,
    ],
    rows: &[26, 78, 130, 182],
    arrival: &[
        &[
            284, 284, 283, 283, 205, 205, 205, 205, 204, 204, 203, 203, 203, 203, 200, 200, 200,
            198, 198, 197, 197, 195, 195, 192, 192, 190, 183, 183, 184, 188, 188, 190, 191, 191,
            191, 191, 240, 240, 240, 240, 241, 241, 241, 241, 241,
        ],
        &[
            100, 100, 99, 99, 20, 22, 20, 20, 20, 20, 20, 20, 17, 17, 17, 15, 15, 15, 15, 14, 14,
            10, 10, 9, 9, 7, 0, 0, 0, 5, 5, 7, 7, 7, 7, 7, 90, 92, 92, 95, 99, 105, 105, 107, 107,
        ],
        &[
            116, 116, 115, 115, 37, 38, 37, 37, 37, 37, 37, 37, 33, 33, 33, 32, 32, 31, 31, 30, 30,
            26, 26, 25, 25, 23, 16, 16, 17, 21, 21, 23, 24, 24, 24, 24, 106, 108, 108, 112, 115,
            121, 121, 123, 123,
        ],
        &[
            290, 290, 289, 289, 211, 211, 211, 211, 210, 210, 209, 209, 209, 209, 206, 206, 206,
            204, 204, 203, 203, 201, 201, 198, 198, 196, 189, 189, 190, 194, 194, 196, 197, 197,
            197, 198, 246, 246, 247, 246, 248, 248, 248, 248, 248,
        ],
    ],
    ps_per_row: 0.91,
};

/// [`XC7A35T_CLOCK`] at speed grade 2: three runs at `xc7a35tftg256-2`, every
/// one of their 2,100 flip-flops within 6.1 ps of it, and a fourth at
/// `xc7a35tcpg236-2` that it was not fitted to
/// (`testdata/fpga/vivado/clock/arrival_xc7a35t_grades.txt`).
const XC7A35T_CLOCK_2: ClockTable = ClockTable {
    columns: &[
        10, 13, 14, 17, 23, 24, 30, 33, 35, 38, 39, 42, 43, 46, 51, 52, 55, 56, 62, 65, 67, 70, 71,
        74, 79, 81, 84, 90, 91, 97, 100, 101, 104,
    ],
    rows: &[26, 78, 130],
    arrival: &[
        &[
            238, 238, 236, 236, 170, 171, 170, 170, 170, 170, 168, 168, 167, 167, 166, 165, 165,
            163, 163, 163, 165, 165, 165, 165, 167, 167, 167, 168, 168, 168, 168, 168, 168,
        ],
        &[
            74, 74, 73, 73, 7, 7, 7, 7, 7, 7, 7, 7, 3, 3, 3, 2, 2, 0, 2, 2, 3, 3, 4, 4, 8, 8, 8,
            10, 10, 73, 73, 75, 75,
        ],
        &[
            93, 93, 92, 92, 26, 26, 26, 26, 26, 26, 26, 26, 22, 22, 22, 21, 21, 19, 21, 21, 22, 22,
            23, 23, 27, 27, 27, 29, 29, 92, 92, 96, 97,
        ],
    ],
    ps_per_row: 0.83,
};

/// [`XC7A35T_CLOCK`] at speed grade 1: three runs at `xc7a35tftg256-1`, every
/// one of their 2,100 flip-flops within 5.1 ps of it, and a fourth at
/// `xc7a35tcpg236-1` that it was not fitted to
/// (`testdata/fpga/vivado/clock/arrival_xc7a35t_grades.txt`).
const XC7A35T_CLOCK_1: ClockTable = ClockTable {
    columns: &[
        10, 13, 14, 17, 23, 24, 30, 33, 35, 38, 39, 42, 43, 46, 51, 52, 55, 56, 62, 65, 67, 70, 71,
        74, 79, 81, 84, 90, 91, 97, 100, 101, 104,
    ],
    rows: &[26, 78, 130],
    arrival: &[
        &[
            258, 258, 257, 257, 189, 190, 189, 189, 189, 189, 188, 188, 187, 187, 186, 185, 185,
            184, 184, 184, 184, 184, 185, 185, 187, 187, 187, 187, 188, 188, 188, 188, 188,
        ],
        &[
            75, 75, 72, 72, 5, 5, 5, 5, 5, 5, 5, 5, 2, 2, 2, 2, 2, 0, 2, 2, 2, 2, 4, 4, 7, 7, 7, 7,
            7, 74, 74, 75, 75,
        ],
        &[
            91, 91, 88, 88, 22, 22, 22, 22, 22, 22, 22, 22, 19, 19, 19, 18, 18, 17, 18, 18, 19, 19,
            20, 20, 23, 24, 24, 24, 24, 91, 91, 94, 94,
        ],
    ],
    ps_per_row: 0.91,
};

/// The [`ClockTable`] measured for `part` at `grade`, `part` a part name as
/// the database gives it (`xc7a35tcpg236-1`, or Reticle's `7a35tcpg236`): by
/// its die, whatever its package, and by the grade the build times at, not
/// the one in the name (the database names every part `-1`). `None` for a die
/// nobody measured.
fn clock_table(part: &str, grade: SpeedGrade) -> Option<&'static ClockTable> {
    let tables: [&'static ClockTable; 3] = if part.contains("7a100t") {
        [&XC7A100T_CLOCK_1, &XC7A100T_CLOCK_2, &XC7A100T_CLOCK]
    } else if part.contains("7a35t") {
        [&XC7A35T_CLOCK_1, &XC7A35T_CLOCK_2, &XC7A35T_CLOCK]
    } else {
        return None;
    };
    Some(tables[grade.index()])
}

/// [`crate::fpga::place::PlaceTiming::clock`] for `graph`, a fabric of the
/// part `part` whose tile types `arch` gives: per site of a slice, a block
/// RAM or a `DSP48E1`, when the global clock reaches it (the die's
/// `ClockTable` at `grade`), and `NaN` for any other site. Empty for a part
/// whose die was not measured, the `xc7a100t` and the `xc7a35t` being, and
/// for a fabric with an `HCLK` row that die does not have, or with none.
#[must_use]
pub fn clock_arrival(
    part: &str,
    grade: SpeedGrade,
    arch: &crate::fpga::arch::Arch,
    graph: &RoutingGraph,
) -> Vec<f32> {
    let Some(table) = clock_table(part, grade) else {
        return Vec::new();
    };
    let (width, height) = (arch.width, arch.height);
    let type_at = |x: u32, y: u32| {
        arch.tiles
            .get((y * width + x) as usize)
            .copied()
            .flatten()
            .map(|t| arch.tile_types[t].name.as_str())
    };
    let mut rows: Vec<u32> = (0..height)
        .filter(|y| (0..width).any(|x| matches!(type_at(x, *y), Some("HCLK_L" | "HCLK_R"))))
        .collect();
    rows.dedup();
    // A fabric loaded over a region holds only the rows inside it, which
    // have to be the part's.
    if rows.is_empty() || rows.iter().any(|row| !table.rows.contains(row)) {
        return Vec::new();
    }
    graph
        .sites
        .iter()
        .map(|site| {
            let (x, y) = site.tile;
            let timed = type_at(x, y).is_some_and(|name| {
                ["CLBLL_", "CLBLM_", "BRAM_", "DSP_"]
                    .iter()
                    .any(|prefix| name.starts_with(prefix))
            });
            if !timed {
                return f32::NAN;
            }
            let block = type_at(x, y).map_or(0.0, |name| {
                let (dsp, bram) = BLOCK_CLOCK_PS[grade.index()];
                if name.starts_with("DSP_") {
                    dsp
                } else if name.starts_with("BRAM_") {
                    bram
                } else {
                    0.0
                }
            });
            #[allow(
                clippy::cast_possible_truncation,
                reason = "a quarter of a nanosecond at most, which f32 holds"
            )]
            let ns = ((table.at(x, y) + block) / 1000.0) as f32;
            ns
        })
        .collect()
}

impl ClockTable {
    /// When the clock reaches a register in tile `(x, y)` of the grid, in
    /// picoseconds after the earliest: [`ClockTable::arrival`] of the clock
    /// region row the tile is in and its nearest column, plus
    /// [`ClockTable::ps_per_row`] for each row it is from its `HCLK` row.
    fn at(&self, x: u32, y: u32) -> f64 {
        let band = (0..self.rows.len())
            .min_by_key(|b| (self.rows[*b].abs_diff(y), *b))
            .unwrap_or(0);
        let column = (0..self.columns.len())
            .min_by_key(|c| (self.columns[*c].abs_diff(x), *c))
            .unwrap_or(0);
        let figure = self
            .arrival
            .get(band)
            .and_then(|row| row.get(column))
            .copied()
            .unwrap_or(0);
        f64::from(figure) + self.ps_per_row * f64::from(self.rows[band].abs_diff(y))
    }
}

/// When the global clock reaches a register in tile `(x, y)` of the grid of
/// `part`'s die at `grade`, in picoseconds after the earliest, by its
/// `ClockTable`; what [`clock_arrival`] gives every site of a fabric of that
/// part. `None` for a die nobody measured.
#[must_use]
pub fn clock_arrival_ps(part: &str, grade: SpeedGrade, x: u32, y: u32) -> Option<f64> {
    clock_table(part, grade).map(|table| table.at(x, y))
}

/// A flip-flop's data input's setup by how its data reaches it, in a `SLICEL`
/// and a `SLICEM`: from a cell of its own slice, inside the site; through the
/// lane's bypass pin `<L>X`; and through the lane's lookup table, a way
/// ([`super::thru`]), at grade 3; [`Figures::setup_inside`] and the others are
/// each grade's. See [`place_timing_on_sites`] for where each was read.
const SETUP_INSIDE: (f64, f64) = (-0.039, -0.082);
/// See [`SETUP_INSIDE`]: from a flip-flop's `<L>Q`, a pad or a table's own
/// output; from a `<L>5FF`, [`FIVE_OUT`] more, which its launch carries.
const SETUP_BYPASS: (f64, f64) = (0.030, 0.005);
/// [`Figures::five_out`] at grade 3: Vivado 2026.1's arcs at
/// `xc7a100tftg256-3` on Reticle's routes of seed 1 of twelve designs of the
/// timing corpus, a lookup table's 0.209 ns from a `<L>5FF` (3,221 arcs)
/// against 0.099 from a `<L>Q` (9,345), and a flip-flop's bypass setup 0.112
/// more (708 setups against 1,019); grade 2's 0.133 and grade 1's 0.173 the same arcs
/// at those grades (five designs).
const FIVE_OUT: f64 = 0.112;
/// [`Figures::clock_margin`] at grades 1, 2 and 3: what Vivado 2026.1's timer
/// charges a path with both ends in one clock region over its launch, its
/// setup and the clock's arrival at its two ends as [`clock_arrival`] has
/// them, ns: its clock uncertainty, 0.035 ns at every grade, and the clock's
/// pessimism it keeps at the capture, 33, 36 and 35 ps at grades 1, 2 and 3
/// (the two dies' means of `testdata/fpga/vivado/clock/pessimism.txt`'s
/// `one_region`; see [`REGION_MARGIN`] for how it was taken apart).
/// **Measured.**
///
/// *0.062 ns at every grade until 2026-11-11*, the mean of what the model's
/// launch and capture together were under Vivado's on 34 latest paths of
/// seeds 1 to 3 (`docs/fpga-vivado-parity.md`, "The clock's margin, a table's
/// figure and the `DSP48E1`'s chain"): paths of every kind together, those
/// within one site keeping nothing, those between regions twice the rest, and
/// the two put on the same figure.
const CLOCK_MARGIN: [f64; 3] = [0.068, 0.071, 0.070];
/// [`Figures::region_margin`] at grades 1, 2 and 3: what Vivado 2026.1's timer
/// keeps of the clock's pessimism at a path's capture when the path launched
/// in the other half of the capture's clock region row, and in another region
/// row, over what it keeps when both ends are in one region, ns.
///
/// **Measured**, with the timer's own terms: a setup path's launch is timed on
/// the clock's late delay (the slow corner's maximum) and its capture on the
/// early one (the slow corner's minimum), and the clock pessimism removal
/// gives back the difference on the part of the two clock paths they share.
/// On Reticle's routes of seeds 1 to 3 of the corpus at `xc7a100tftg256-3`,
/// `-2` and `-1`, each clock's 400 worst setup paths (one an endpoint) and
/// the global clock's slow maximum and minimum to every clock pin: every
/// path's skew is its capture's early delay less its launch's late one plus
/// the credit, to a picosecond; and what the capture keeps, its late less its
/// early delay less the credit, is 35 ps (25 in the launch's tile column on
/// its side of the `HCLK` row, 42 elsewhere in the region) with both ends in
/// one region, 95 in the other half of the row and 103 in another row, at
/// grade 3; 37, 102 and 110 at grade 2; 34, 112 and 121 at grade 1. Between
/// rows the credit is the global buffer's alone; between halves 5 ps more.
/// The in-region part is [`CLOCK_MARGIN`]'s (with the uncertainty, 0.035 ns);
/// this is the rest, the two dies' (`xc7a100t` and `xc7a35t`) means, each die
/// within 4 ps of them (`docs/fpga-vivado-parity.md`, "The clock's pessimism
/// between regions").
const REGION_MARGIN: [(f64, f64); 3] = [(0.078, 0.085), (0.065, 0.072), (0.060, 0.066)];
/// A distributed RAM's write address's setup at grades 1, 2 and 3, by bit:
/// the write table's inputs `A1` to `A6` (`WADR0` to `WADR5` of every leaf,
/// on the `D` table's pins), then `WA7` on `CX` and `WA8` on `BX`, from a
/// `<L>Q`, ns.
///
/// **Measured**: Vivado 2026.1's setup arcs on Reticle's routes of seeds 1,
/// 2, 3 and 5 of `lutram32`, `sad`, `esad` and `regfile_alu` (`RAM32M`,
/// `RAM32X1D`; 3,216 write-address arcs a grade, constants left out) and of
/// seeds 1 to 3 of a probe of every wider shape written for Vivado
/// (`RAM64X1D`, `RAM64X1S`, `RAM64M`, `RAM128X1S`, `RAM256X1S`), at
/// `xc7a100tftg256-3`, `-2` and `-1`. The figure is the pin's and not the
/// leaf's: a `RAM32M`'s port `A` and a `RAM32X1D`'s `DP` charge `WADR0` what
/// port `D` does, all of them reading the write address off the `D` table's
/// inputs. And it is the driver's: from a `<L>5FF` every pin is
/// [`FIVE_OUT`] more at grade 3 (0.110 to 0.114 a pin; 0.13 and 0.17 at
/// grades 2 and 1), which its launch carries, as it does a flip-flop's
/// setup. `WA7` and `WA8` are 0.368 and 0.382 at grade 3 from a `<L>Q`
/// (seeds 4 to 9 of the probe); *at grades 2 and 1 they were reached only
/// from `<L>5FF`s* (0.544 and 0.552, 0.664 and 0.678), and are those less
/// [`Figures::five_out`]: derived, not measured from a `<L>Q`.
///
/// *0.07, 0.088 and 0.119 for every bit until 2026-11-11*, charged only to a
/// `RAM64X1D`'s write address, the one shape whose write address was not
/// taken for a read address; no other write address was an endpoint at all
/// (`docs/fpga-vivado-parity.md`, "A distributed RAM's write address,
/// timed").
const LUTRAM_ADDRESS: [[f64; 8]; 3] = [
    [-0.060, -0.058, 0.021, 0.082, 0.119, 0.236, 0.491, 0.505],
    [-0.062, -0.065, 0.017, 0.067, 0.098, 0.195, 0.411, 0.419],
    [-0.066, -0.071, 0.013, 0.058, 0.087, 0.174, 0.368, 0.382],
];
/// How much later the clock reaches a `DSP48E1`'s and a block RAM's clock pin
/// than a slice flip-flop's on the same rows, ps, at grades 1, 2 and 3:
/// Vivado 2026.1's interconnect delay of the clock net to each pin (the slow
/// corner's maximum; its minimum within 2 ps of it) on Reticle's routes of
/// seed 1 of `mul18`, `fir8`, `bram_fifo` and `analyser_fifo`, against the
/// mean of the flip-flops of the same clock within three rows. **Measured** on
/// nine `DSP48E1` clock pins and 19 block RAM clock pins at grades 3 and 1, and
/// on `mul18`'s and `bram_fifo`'s alone at grade 2. [`clock_arrival`] adds it
/// to the column's figure.
const BLOCK_CLOCK_PS: [(f64, f64); 3] = [(91.0, 35.0), (84.0, 32.0), (79.0, 30.0)];
/// [`Figures::mux_out`] at grade 3: Vivado 2026.1's arcs at `xc7a100tftg256-3`
/// on Reticle's routes of seed 1 of twelve designs of the timing corpus (and
/// grades 2 and 1 the same routes at those parts), each sink's arc or setup
/// from such an output less the mean of its class's from a `<L>Q`, a table's
/// own output or a pad: a `MUXF7`'s 0.125 ns (64 sinks, `barrel`), a
/// `MUXF8`'s 0.139 (64, `widemux`), a distributed RAM's lower half's 0.143
/// (723: tables and carry chains' `DI`, `regfile_alu`, `sad`, `esad`), a carry
/// chain's sum's 0.125 (207: tables and flip-flops' resets, `analyser_fifo`,
/// `regfile_alu`, `counter64`). A `<L>5FF`'s, measured the same way over
/// the same arcs, is 0.111 ([`FIVE_OUT`]). And a last carry out's 0.217,
/// in its connection: Vivado's interconnect delay to each of 145 sinks a
/// `CO3` reached by `DMUX` (`regfile_alu`, `sad`, `esad`) over Reticle's own
/// figure for the same route without `COUT ->> DMUX`. Grades 2 and 1 take it
/// in the proportion the routes' model gives that pip at each grade
/// ([`super::delay::OTHER_PER_MILLE`], 0.250 and 0.323): derived, not
/// measured.
const MUX_OUT: MuxOut = MuxOut {
    f7: 0.125,
    f8: 0.139,
    ram_o5: 0.143,
    carry_o: 0.125,
    carry_co3: 0.217,
};
/// See [`SETUP_INSIDE`]: from a flip-flop's `<L>Q`, a pad or a table's own
/// output, as [`SETUP_BYPASS`] is. *It was 0.122 and 0.083 until 2026-11-10,
/// the means of "Filling slices" over both kinds of driver, which charged a
/// way from a `<L>Q` 0.06 ns too much and, once a `<L>5FF`'s launch carried
/// [`FIVE_OUT`], one from a `<L>5FF` 0.06 too much as well.*
const SETUP_WAY: (f64, f64) = (0.064, 0.027);

/// A flip-flop's launch on `bel` as its sinks see it: its clock to `Q` there
/// ([`Figures::ff_launch_bels`]), and on a `<L>5FF` what its `<L>MUX` output
/// costs every sink ([`Figures::five_out`]).
fn ff_launch_on(f: &Figures, bel: &str) -> f64 {
    let slicem = bel.starts_with("SLICEM");
    let five = bel.ends_with("5FF");
    f.ff_launch_bels[usize::from(slicem) * 2 + usize::from(five)]
        + if five { f.five_out } else { 0.0 }
}

/// [`PlaceTiming::bel_launch`] for `graph` under `model` at `grade`: each
/// flip-flop's site's launch as [`place_timing_on_sites`] will time a
/// register there, so the placement's timing rounds see what the route's
/// will (a `SLICEL`'s `<L>5FF` 0.425 ns at grade 3 against its `<L>FF`'s
/// 0.341). Empty for [`DelayModel::Legacy`], which times every flip-flop
/// alike, and `NaN` for every other site.
#[must_use]
#[allow(
    clippy::cast_possible_truncation,
    reason = "a fraction of a nanosecond, which f32 holds"
)]
pub fn bel_launch(model: DelayModel, grade: SpeedGrade, graph: &RoutingGraph) -> Vec<f32> {
    if model == DelayModel::Legacy {
        return Vec::new();
    }
    let f = figures(model, grade);
    graph
        .sites
        .iter()
        .map(|site| {
            if site.kind == "ff" {
                ff_launch_on(f, &site.bel) as f32
            } else {
                f32::NAN
            }
        })
        .collect()
}

/// What a placement says of the cells' own figures, for a `model` that has
/// them: a flip-flop's clock to `Q` by its slice and bel, 0.341 ns in a
/// `SLICEL`'s `AFF` to `DFF` and 0.393 in a `SLICEM`'s, 0.313 and 0.361 in
/// their `A5FF` to `D5FF` (Vivado 2026.1, grade 3, every flip-flop of the
/// corpus: `arcs.txt`; `Figures::ff_launch_bels` at the other grades). And
/// its data input's setup by where the data comes
/// from, in a `SLICEL` and a `SLICEM`: -0.039 and -0.082 ns from a cell of its
/// own slice, which reaches it inside the site (`SETUP_INSIDE`); 0.030 and
/// 0.005 through the slice's bypass pin from anything but a `<L>5FF`
/// (`SETUP_BYPASS`), whose own launch carries the 0.112 more Vivado charges a
/// setup it reaches (`Figures::five_out`);
/// and 0.064 and 0.027 through the lane's table on one of `ways`, the ways the
/// router is given ([`crate::fpga::place::route_throughs_needed`];
/// `SETUP_WAY`). A way ends at the lane's `<L>FF` alone, and is open only
/// when the lane's signals do not fit without it, so a flip-flop on that bel
/// fed from elsewhere takes it.
///
/// Each is the mean of Vivado's setup over the flip-flops of three seeds of
/// the timing corpus as this flow placed and routed them, 13,224 in all,
/// classed by the site pin Vivado says each is reached by
/// (`docs/fpga-vivado-parity.md`, "Filling slices"). Before, -0.050 from the
/// slice and 0.079 from anywhere else, measured before there were ways, were
/// every slice's: a `SLICEM`'s ends were 0.02 to 0.03 ns late and a way's in a
/// `SLICEL` 0.04 early. A pin's setup is one of two figures about 0.1 ns apart,
/// *read then as by something not read, and the bypass's 0.082 and 0.058 were
/// means over both*: the upper is the data from a `<L>5FF` (0.138 to 0.150 in
/// a `SLICEL` against 0.026 to 0.037 from a `<L>Q`, 1,226 flip-flops of seed 1
/// of twelve designs; `docs/fpga-vivado-parity.md`, "A flip-flop's `MUX`
/// output"), which is now in the driver's launch. *The way's figures were the
/// old means still, since that read did not tell a way's flip-flops apart;*
/// they are split the same way now, 0.065 and 0.027 from a `<L>Q` through the
/// upper half against 0.177 and 0.137 from a `<L>5FF` (seed 1 of twelve
/// designs, 632 flip-flops; "The other `MUX` outputs"). One figure
/// for all, the 0.027 before placement, put a register-to-register path's end
/// 0.05 ns early, and those were the endpoints the estimate was furthest under
/// Vivado on. Nothing for [`DelayModel::Legacy`], whose one figure is every
/// flip-flop's.
pub fn place_timing_on_sites(
    timing: &mut PlaceTiming,
    model: DelayModel,
    grade: SpeedGrade,
    netlist: &Netlist,
    graph: &RoutingGraph,
    placement: &Placement,
    ways: &[NodeId],
) {
    if model == DelayModel::Legacy {
        return;
    }
    let f = figures(model, grade);
    // The data inputs a way open to the router ends on.
    let through: HashSet<NodeId> = ways
        .iter()
        .flat_map(|way| graph.outgoing(*way).iter().map(|pip| graph.pip(*pip).to))
        .collect();
    for (index, inst) in netlist.instances.iter().enumerate() {
        if inst.kind != "ff" {
            continue;
        }
        let Some(site) = placement.site_of(index) else {
            continue;
        };
        let bel = graph.sites[site].bel.as_str();
        let slicem = bel.starts_with("SLICEM");
        timing.launch[index] = ff_launch_on(f, bel);
        // The slice a bel is in: `SLICEL_X0_AFF` is in `SLICEL_X0`.
        let slice_of = |site: usize| {
            let site = &graph.sites[site];
            let bel = site.bel.as_str();
            let end = bel.match_indices('_').nth(1).map_or(bel.len(), |(i, _)| i);
            (site.tile, &bel[..end])
        };
        let here = slice_of(site);
        let by_slice = |(l, m): (f64, f64)| if slicem { m } else { l };
        let way = graph.sites[site]
            .pin("d")
            .is_some_and(|d| through.contains(&d));
        for pin in &inst.pins {
            let p = &netlist.pins[*pin];
            if timing.pin_delays.capture.len() <= *pin {
                continue;
            }
            // A clock enable's and a reset's setups by the slice, which the
            // figures before placement took as a `SLICEL`'s.
            if let Some(l) = f
                .ff_setup_enable
                .filter(|_| p.role == "en" || p.role == "rst")
            {
                let (enable, reset) = if slicem { f.ff_setup_enable_m } else { l };
                let setup = if p.role == "en" { enable } else { reset };
                timing.pin_delays.capture[*pin] = Some(setup + f.clock_margin);
                continue;
            }
            if p.role != "d" {
                continue;
            }
            let inside = p
                .signal
                .and_then(|s| netlist.signals[s].driver)
                .and_then(|d| placement.site_of(netlist.pins[d].instance))
                .is_some_and(|d| slice_of(d) == here);
            timing.pin_delays.capture[*pin] = Some(
                f.clock_margin
                    + if inside {
                        by_slice(f.setup_inside)
                    } else if way {
                        by_slice(f.setup_way)
                    } else {
                        by_slice(f.setup_bypass)
                    },
            );
        }
    }
    // Every other cell that leaves its slice by an `<L>MUX` output costs each
    // sink it reaches that way what [`MuxOut`] says, which the sink's own arc
    // or setup carries: a sink inside the slice, on a wire the output reaches
    // without the `<L>MUX` (the `MUXF8` reading a `MUXF7`, the lane's
    // flip-flop reading a sum), pays nothing. A `<L>5FF` is the exception, as
    // every sink it has pays the same, and its launch carries it.
    //
    // *A `DSP48E1`'s operands' one setup, 0.375 ns, was read where most of
    // its drivers were `<L>5FF`s, and took [`Figures::five_out`] back off
    // until 2026-11-11; that was done for a block RAM's and a distributed
    // RAM's setups as well until 2026-11-10. Every such setup is the figure
    // from a `<L>Q` now (a `DSP48E1`'s `A` 0.254 ns, `B` 0.324), as every
    // other is, and a `<L>5FF`'s launch carries the rest (`A` 0.362 from one).*
    // What a sink reached by an `<L>MUX` from `driver`, a pin of a placed
    // cell, pays; none for one reached by its own output's node or a pip
    // from it.
    let mux_out = |driver: usize, sink: usize| -> f64 {
        let d = &netlist.pins[driver];
        let Some(node) = placement
            .site_of(d.instance)
            .and_then(|site| graph.sites[site].pin(&d.role))
        else {
            return 0.0;
        };
        let lutram = {
            let kind = netlist.instances[d.instance].kind.as_str();
            kind == "lutram" || kind.starts_with("lutram_")
        };
        // A lookup table's own lower half was not seen to leave a slice in
        // the corpus, and is charged nothing: not measured.
        let cost = match sites::mux_exit(&graph.wire(node).name) {
            Some(MuxExit::F7) => f.mux_out.f7,
            Some(MuxExit::F8) => f.mux_out.f8,
            Some(MuxExit::LowerHalf) if lutram => f.mux_out.ram_o5,
            Some(MuxExit::CarrySum) => f.mux_out.carry_o,
            // The next chain's carry in is the chain's own wire.
            Some(MuxExit::CarryOut) => {
                let s = &netlist.pins[sink];
                if netlist.instances[s.instance].kind == "carry" && s.role == "ci" {
                    return 0.0;
                }
                f.mux_out.carry_co3
            }
            _ => return 0.0,
        };
        let s = &netlist.pins[sink];
        let inside = placement
            .site_of(s.instance)
            .and_then(|site| graph.sites[site].pin(&s.role))
            .is_some_and(|to| {
                to == node
                    || graph
                        .outgoing(node)
                        .iter()
                        .any(|pip| graph.pip(*pip).to == to)
            });
        if inside { 0.0 } else { cost }
    };
    for (index, p) in netlist.pins.iter().enumerate() {
        if p.output {
            continue;
        }
        let Some(driver) = p.signal.and_then(|s| netlist.signals[s].driver) else {
            continue;
        };
        let extra = mux_out(driver, index);
        if extra == 0.0 {
            continue;
        }
        match timing.pins.get(index) {
            Some(PinTiming::End) => {
                if timing.pin_delays.capture.len() < netlist.pins.len() {
                    timing.pin_delays.capture.resize(netlist.pins.len(), None);
                }
                let own = timing.pin_delays.capture[index].unwrap_or(timing.capture[p.instance]);
                timing.pin_delays.capture[index] = Some(own + extra);
            }
            Some(PinTiming::Through) => {
                let arcs: [f64; 8] =
                    std::array::from_fn(|j| timing.through_at(p.instance, index, j) + extra);
                if timing.pin_delays.through.len() < netlist.pins.len() {
                    timing.pin_delays.through.resize(netlist.pins.len(), None);
                }
                timing.pin_delays.through[index] = Some(arcs);
                // And its setup, for one that ends paths too: a distributed
                // RAM's write address.
                if let Some(Some(own)) = timing.pin_delays.capture.get(index).copied() {
                    timing.pin_delays.capture[index] = Some(own + extra);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fpga::place::{Instance, NetPin, Signal};
    use crate::ir::{CellId, Const, Id};

    /// **The clock reaches a site when its die's table says, for the dies
    /// measured.** A fabric of the `xc7a100t`'s `HCLK` rows, a logic tile
    /// everywhere else but one pad's: a slice in column 10 on the first
    /// `HCLK` row takes the table's first figure, four rows below it that
    /// plus four rows' growth, column 11 its nearest column's (10), the
    /// third region row its own; a `DSP48E1`'s site in column 11 its
    /// column's figure and 79 ps, a block RAM's 30 ps
    /// ([`BLOCK_CLOCK_PS`]); the pad's site has none; a fabric loaded
    /// over a region holding two of the four rows is timed by all four; and
    /// a die nobody measured, or a fabric with an `HCLK` row elsewhere, gets
    /// no figures. A fabric of the `xc7a35t`'s three rows takes that die's
    /// table, either package, which is not the `xc7a100t`'s at the same
    /// site; and the `xc7a35t`'s table refuses the `xc7a100t`'s fourth row.
    ///
    /// Would catch the region row or the column looked up wrong, the growth
    /// away from the `HCLK` row left out or signed wrong, a site of any tile
    /// timed, a table applied to a die it was not measured on, and the two
    /// dies' tables swapped, and a block's clock pin taken as a slice's or
    /// the two blocks' figures swapped. Would not catch a figure itself being wrong,
    /// which only Vivado's timer says (`docs/fpga-vivado-parity.md`,
    /// "Filling slices" and "The clock's arrival on the XC7A35T").
    #[test]
    fn the_clock_reaches_a_site_when_the_table_says() {
        use crate::fpga::arch::{Arch, BelDecl, TileType, WireDecl, WireRef};
        let build = |rows: &[u32]| {
            let mut arch = Arch::new("t", "test", 14, 184);
            for (name, bel) in [
                ("CLBLL_L", Some("ff")),
                ("HCLK_L", None),
                ("LIOB33", Some("io")),
                ("DSP_L", Some("dsp")),
                ("BRAM_L", Some("bram")),
            ] {
                let mut tile = TileType::new(name, "tile", 2, 2);
                tile.wires.push(WireDecl {
                    name: "w".to_owned(),
                    dx: 0,
                    dy: 0,
                });
                if let Some(kind) = bel {
                    let mut b = BelDecl::new(kind, kind);
                    b.pins.push(("d".to_owned(), WireRef::local("w")));
                    tile.bels.push(b);
                }
                arch.tile_types.push(tile);
            }
            for y in 0..184 {
                for x in 0..14 {
                    let kind = if rows.contains(&y) {
                        1
                    } else if (x, y) == (12, 40) {
                        2
                    } else if (x, y) == (11, 27) {
                        3
                    } else if (x, y) == (11, 31) {
                        4
                    } else {
                        0
                    };
                    arch.set_tile(x, y, kind);
                }
            }
            let graph = arch.build_graph();
            (arch, graph)
        };
        let big = &XC7A100T_CLOCK;
        let (arch, graph) = build(big.rows);
        let arrival = clock_arrival("7a100tftg256", SpeedGrade::Three, &arch, &graph);
        assert_eq!(arrival.len(), graph.sites.len());
        let at = |x: u32, y: u32| {
            let site = graph.sites.iter().position(|s| s.tile == (x, y)).unwrap();
            arrival[site]
        };
        #[allow(clippy::cast_possible_truncation, reason = "as the table's own")]
        let ns = |ps: f64| (ps / 1000.0) as f32;
        assert_eq!(
            at(10, 27),
            ns(f64::from(big.arrival[0][0]) + big.ps_per_row)
        );
        assert_eq!(
            at(10, 31),
            ns(f64::from(big.arrival[0][0]) + 5.0 * big.ps_per_row)
        );
        assert_eq!(at(11, 28), at(10, 28), "column 11 is column 10's");
        // A `DSP48E1`'s and a block RAM's clock pins are later than the
        // column's flip-flops'.
        assert_eq!(
            at(11, 27),
            ns(f64::from(big.arrival[0][0]) + big.ps_per_row + 79.0)
        );
        assert_eq!(
            at(11, 31),
            ns(f64::from(big.arrival[0][0]) + 5.0 * big.ps_per_row + 30.0)
        );
        assert_eq!(
            at(10, 131),
            ns(f64::from(big.arrival[2][0]) + big.ps_per_row)
        );
        assert!(at(12, 40).is_nan(), "a pad's site has no figure");
        assert!(
            clock_arrival("7a35tcpg236", SpeedGrade::Three, &arch, &graph).is_empty(),
            "the xc7a35t has no fourth region row"
        );
        assert!(clock_arrival("7k325tffg900", SpeedGrade::Three, &arch, &graph).is_empty());
        assert_eq!(
            clock_arrival_ps("xc7a100tftg256-3", SpeedGrade::Three, 10, 27),
            Some(f64::from(big.arrival[0][0]) + big.ps_per_row)
        );
        assert_eq!(
            clock_arrival_ps("xc7z020clg400-1", SpeedGrade::Three, 10, 27),
            None
        );
        let (arch, graph) = build(&[26, 78, 130, 183]);
        assert!(clock_arrival("7a100tftg256", SpeedGrade::Three, &arch, &graph).is_empty());
        // A region holding two of the rows is timed by all four.
        let (arch, graph) = build(&[78, 130]);
        let arrival = clock_arrival("7a100tftg256", SpeedGrade::Three, &arch, &graph);
        let site = graph.sites.iter().position(|s| s.tile == (10, 27)).unwrap();
        assert_eq!(
            arrival[site],
            ns(f64::from(big.arrival[0][0]) + big.ps_per_row)
        );
        // The xc7a35t's three rows, in either package, by its own table.
        let small = &XC7A35T_CLOCK;
        let (arch, graph) = build(small.rows);
        let site = |x: u32, y: u32| graph.sites.iter().position(|s| s.tile == (x, y)).unwrap();
        for part in ["7a35tcpg236", "7a35tftg256"] {
            let arrival = clock_arrival(part, SpeedGrade::Three, &arch, &graph);
            assert_eq!(arrival.len(), graph.sites.len());
            assert_eq!(
                arrival[site(10, 27)],
                ns(f64::from(small.arrival[0][0]) + small.ps_per_row)
            );
            assert_eq!(
                arrival[site(13, 77)],
                ns(f64::from(small.arrival[1][1]) + small.ps_per_row)
            );
            assert_ne!(
                arrival[site(10, 27)],
                ns(f64::from(big.arrival[0][0]) + big.ps_per_row),
                "not the xc7a100t's figure"
            );
        }
        // And at each grade by that grade's table, which is not grade 3's.
        for (grade, table) in [
            (SpeedGrade::One, &XC7A35T_CLOCK_1),
            (SpeedGrade::Two, &XC7A35T_CLOCK_2),
        ] {
            let arrival = clock_arrival("7a35tcpg236", grade, &arch, &graph);
            let figure = ns(f64::from(table.arrival[0][0]) + table.ps_per_row);
            assert_eq!(arrival[site(10, 27)], figure);
            assert_ne!(
                figure,
                ns(f64::from(small.arrival[0][0]) + small.ps_per_row)
            );
        }
        assert_eq!(
            clock_arrival_ps("xc7a100tftg256-3", SpeedGrade::One, 10, 27),
            Some(f64::from(XC7A100T_CLOCK_1.arrival[0][0]) + XC7A100T_CLOCK_1.ps_per_row),
            "by the grade asked, not the one in the name"
        );
    }

    /// **A flip-flop's setup is the one for how its data reaches it, in its
    /// kind of slice.** Two tiles of a table and three flip-flops, a
    /// `SLICEL`'s `AFF` and `A5FF` and a `SLICEM`'s `AFF`, each `AFF`'s `D`
    /// reachable by a way of its own. A flip-flop fed from its own slice's
    /// table gets [`SETUP_INSIDE`]; one fed from the other tile
    /// [`SETUP_BYPASS`], or [`SETUP_WAY`] when its lane's way is among those
    /// open, each the `SLICEL`'s or the `SLICEM`'s figure by its bel; the
    /// `A5FF` the bypass's whatever is open, as no way reaches it. The legacy
    /// model sets none.
    ///
    /// Would catch the ways ignored, a way taken for one it does not reach,
    /// the two slices' figures swapped (a data input's, an enable's or a
    /// reset's), the slice read from the driver's bel,
    /// a `<L>5FF`'s launch without what its `<L>MUX` output costs its sinks
    /// ([`Figures::five_out`]), the clock's margin left off a setup or another
    /// grade's taken, and a
    /// `DSP48E1`'s or a block RAM's setup given it back (as they were until
    /// 2026-11-11 and 2026-11-10). Would not catch a
    /// figure itself being wrong: those are Vivado's
    /// means (`docs/fpga-vivado-parity.md`, "Filling slices"), which only a
    /// run against Vivado's timer asks, nor the router passing a way by,
    /// which `route_throughs_needed` opening only what a lane needs rules out.
    #[test]
    fn a_flip_flops_setup_is_the_one_for_how_its_data_arrives() {
        use crate::fpga::arch::{Arch, BelDecl, PipDecl, TileType, WireDecl, WireRef};
        let mut arch = Arch::new("t", "test", 2, 1);
        let mut tile = TileType::new("clb", "logic_tile", 8, 8);
        for name in ["o6", "byp", "way_l", "way_m", "d_l", "d_l5", "d_m", "i"] {
            tile.wires.push(WireDecl {
                name: name.to_owned(),
                dx: 0,
                dy: 0,
            });
        }
        for (from, to) in [
            ("o6", "d_l"),
            ("o6", "byp"),
            ("byp", "d_l"),
            ("byp", "d_l5"),
            ("byp", "d_m"),
            ("way_l", "d_l"),
            ("way_m", "d_m"),
        ] {
            tile.pips.push(PipDecl {
                from: WireRef::local(from),
                to: WireRef::local(to),
                bits: Vec::new(),
            });
        }
        let mut lut = BelDecl::new("SLICEL_X0_A6LUT", "lut");
        lut.pins.push(("i0".to_owned(), WireRef::local("i")));
        lut.pins.push(("o".to_owned(), WireRef::local("o6")));
        tile.bels.push(lut);
        for (name, d) in [
            ("SLICEL_X0_AFF", "d_l"),
            ("SLICEL_X0_A5FF", "d_l5"),
            ("SLICEM_X0_AFF", "d_m"),
        ] {
            let mut ff = BelDecl::new(name, "ff");
            ff.pins.push(("d".to_owned(), WireRef::local(d)));
            tile.bels.push(ff);
        }
        arch.tile_types.push(tile);
        arch.set_tile(0, 0, 0);
        arch.set_tile(1, 0, 0);
        let graph = arch.build_graph();
        let site = |x: u32, bel: &str| {
            (0..graph.sites.len())
                .find(|s| graph.sites[*s].tile == (x, 0) && graph.sites[*s].bel == bel)
                .unwrap()
        };
        let node = |x: u32, name: &str| {
            (0..graph.nodes.len())
                .find(|n| graph.nodes[*n].name == name && graph.nodes[*n].tile == (x, 0))
                .map(|n| NodeId::try_from(n).unwrap())
                .unwrap()
        };
        // Instances: 0 a table in tile 0, 1 a table in tile 1; then the
        // flip-flops, 2 in tile 0's `SLICEL` `AFF` reading table 0, and 3, 4
        // and 5 in tile 1's `AFF`, `A5FF` and `SLICEM` `AFF` reading table 0.
        type Spec<'a> = (&'a str, &'a [(&'a str, usize, bool)]);
        // And 6 and 7, `DSP48E1`s with a setup of their own, reading the `AFF`
        // and the `A5FF` of tile 1, and 8 a block RAM reading the `A5FF`.
        let specs: [Spec<'_>; 9] = [
            ("lut", &[("o", 0, true)]),
            ("lut", &[("o", 1, true)]),
            ("ff", &[("d", 0, false)]),
            ("ff", &[("d", 0, false), ("q", 2, true), ("en", 0, false)]),
            ("ff", &[("d", 0, false), ("q", 3, true)]),
            ("ff", &[("d", 0, false), ("rst", 0, false)]),
            ("dsp", &[("d", 2, false)]),
            ("dsp", &[("d", 3, false)]),
            ("bram", &[("d", 3, false)]),
        ];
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
        for (instance, (kind, pins)) in specs.iter().enumerate() {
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
                primitive: kind.to_uppercase(),
                kind: (*kind).to_owned(),
                pins: own,
                pin: None,
            });
        }
        let mut placement = Placement::new(9, graph.sites.len());
        for (instance, (x, bel)) in [
            (0, "SLICEL_X0_A6LUT"),
            (1, "SLICEL_X0_A6LUT"),
            (0, "SLICEL_X0_AFF"),
            (1, "SLICEL_X0_AFF"),
            (1, "SLICEL_X0_A5FF"),
            (1, "SLICEM_X0_AFF"),
        ]
        .iter()
        .enumerate()
        {
            placement.place(instance, site(*x, bel));
        }
        let n = netlist.pins.len();
        let block_pin = |instance: usize| netlist.instances[instance].pins[0];
        let mut pins = vec![PinTiming::Ignored; n];
        pins[block_pin(6)] = PinTiming::End;
        pins[block_pin(7)] = PinTiming::End;
        pins[block_pin(8)] = PinTiming::End;
        let timing = PlaceTiming {
            pins,
            cell: vec![0.0; 9],
            launch: vec![0.0; 9],
            capture: vec![0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.4, 0.4, 0.4],
            domain: vec![PathDomain::Untimed; 9],
            cycles: Vec::new(),
            untimed_from: Vec::new(),
            untimed_to: Vec::new(),
            periods: Vec::new(),
            wire: (0.0, 0.0, 0.0),
            rounds: 0,
            weight: 0.0,
            exponent: 1,
            reaches: Vec::new(),
            frozen: Vec::new(),
            pin_domain: Vec::new(),
            pin_delays: PinDelays {
                capture: vec![None; n],
                ..PinDelays::default()
            },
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
        let setups = |model: DelayModel, ways: &[NodeId]| {
            let mut timing = timing.clone();
            place_timing_on_sites(
                &mut timing,
                model,
                SpeedGrade::Three,
                &netlist,
                &graph,
                &placement,
                ways,
            );
            (2..6)
                .map(|ff| timing.pin_delays.capture[netlist.instances[ff].pins[0]])
                .collect::<Vec<_>>()
        };
        let (l, m) = (0, 1);
        // Each setup carries its grade's clock margin.
        let pick_at = |margin: f64, pair: (f64, f64), which: usize| {
            Some(margin + if which == l { pair.0 } else { pair.1 })
        };
        let pick = |pair: (f64, f64), which: usize| pick_at(CLOCK_MARGIN[2], pair, which);
        assert_eq!(
            setups(DelayModel::Vivado, &[]),
            vec![
                pick(SETUP_INSIDE, l),
                pick(SETUP_BYPASS, l),
                pick(SETUP_BYPASS, l),
                pick(SETUP_BYPASS, m),
            ]
        );
        let ways = [node(1, "way_l"), node(1, "way_m")];
        assert_eq!(
            setups(DelayModel::Vivado, &ways),
            vec![
                pick(SETUP_INSIDE, l),
                pick(SETUP_WAY, l),
                pick(SETUP_BYPASS, l),
                pick(SETUP_WAY, m),
            ]
        );
        // Tile 0's way is not tile 1's.
        assert_eq!(
            setups(DelayModel::Vivado, &[node(0, "way_l")])[1],
            pick(SETUP_BYPASS, l)
        );
        assert_eq!(setups(DelayModel::Legacy, &ways), vec![None; 4]);
        // A clock enable's and a reset's setups are their slice's: the
        // `SLICEL`'s enable, the `SLICEM`'s reset.
        let mut fast = timing.clone();
        place_timing_on_sites(
            &mut fast,
            DelayModel::Vivado,
            SpeedGrade::Three,
            &netlist,
            &graph,
            &placement,
            &[],
        );
        let own = |ff: usize, k: usize| fast.pin_delays.capture[netlist.instances[ff].pins[k]];
        assert_eq!(own(3, 2), Some(CLOCK_MARGIN[2] + 0.150));
        assert_eq!(
            own(5, 1),
            Some(CLOCK_MARGIN[2] + VIVADO.ff_setup_enable_m.1)
        );
        // At grade 1 the same ends take grade 1's figures, and the launch too.
        let mut slow = timing.clone();
        place_timing_on_sites(
            &mut slow,
            DelayModel::Vivado,
            SpeedGrade::One,
            &netlist,
            &graph,
            &placement,
            &ways,
        );
        let ends: Vec<_> = (2..6)
            .map(|ff| slow.pin_delays.capture[netlist.instances[ff].pins[0]])
            .collect();
        assert_eq!(
            ends,
            vec![
                pick_at(CLOCK_MARGIN[0], VIVADO_1.setup_inside, l),
                pick_at(CLOCK_MARGIN[0], VIVADO_1.setup_way, l),
                pick_at(CLOCK_MARGIN[0], VIVADO_1.setup_bypass, l),
                pick_at(CLOCK_MARGIN[0], VIVADO_1.setup_way, m),
            ]
        );
        assert_eq!(slow.launch[2], VIVADO_1.ff_launch_bels[0]);
        assert_eq!(slow.launch[5], VIVADO_1.ff_launch_bels[2]);
        // A `<L>5FF` leaves its slice by the lane's `<L>MUX`, which every one
        // of its sinks pays.
        assert_eq!(
            slow.launch[4],
            VIVADO_1.ff_launch_bels[1] + VIVADO_1.five_out
        );
        // A `DSP48E1`'s setup and a block RAM's are the figures from a `<L>Q`,
        // and the `A5FF`'s launch carries the rest: neither gives it back
        // (a `DSP48E1`'s did until 2026-11-11).
        assert_eq!(slow.pin_delays.capture[block_pin(6)], None);
        assert_eq!(slow.pin_delays.capture[block_pin(7)], None);
        assert_eq!(slow.pin_delays.capture[block_pin(8)], None);
        // The placement's rounds see each flip-flop's site launch as this
        // does, and nothing on a table's site or under the legacy model.
        let bels = bel_launch(DelayModel::Vivado, SpeedGrade::One, &graph);
        for ff in 2..6 {
            #[allow(clippy::cast_possible_truncation, reason = "as `bel_launch` keeps it")]
            let want = slow.launch[ff] as f32;
            assert_eq!(bels[placement.site_of(ff).unwrap()], want, "{ff}");
        }
        assert!(bels[site(0, "SLICEL_X0_A6LUT")].is_nan());
        assert!(bel_launch(DelayModel::Legacy, SpeedGrade::One, &graph).is_empty());
    }

    /// **A cell reached through a slice's `<L>MUX` output pays what that
    /// output costs, and one reached inside the slice does not.** Two tiles
    /// of one type whose wires `sites` names as it names a slice's: in tile
    /// 0 a `MUXF7`, the `MUXF8` reading it (on its output's own node), a
    /// carry chain, a distributed RAM with one bit on a lower half and one on
    /// an upper, a lookup table on a lower half, and the `AFF` its sum reaches
    /// by a pip; in tile 1 a lookup table reading every one of those outputs,
    /// a `DSP48E1` reading the `MUXF7` and an `AFF` reading the sum.
    ///
    /// And the last carry out (`COUT`) charged at the table, and not at a
    /// second carry chain's carry in that reads it in tile 1; and a table
    /// input given a setup of its own, as a distributed RAM's write address
    /// has, charged on that setup too.
    ///
    /// Would catch each output charged another's figure or none, the `MUXF8`
    /// or the `AFF` beside the sum charged though inside, the next chain's
    /// carry in or a lookup table's own lower half charged, the RAM's upper
    /// half charged, a `DSP48E1` not given back [`Figures::five_out`], a write
    /// address's setup not charged, a sink charged under the legacy model, and `sites` renaming a wire without
    /// [`sites::mux_exit`] (the wires here are its namers'). Would not catch
    /// a figure itself being wrong, which only Vivado's timer asks
    /// (`docs/fpga-vivado-parity.md`, "The other `MUX` outputs").
    #[test]
    fn a_cell_reached_by_a_slices_mux_output_pays_it() {
        use crate::fpga::arch::{Arch, BelDecl, PipDecl, TileType, WireDecl, WireRef};
        let f7 = sites::wide_mux_wire("CLBLL_L", "F7A");
        let f8 = sites::wide_mux_wire("CLBLL_L", "F8");
        let sum = sites::carry_wire("CLBLL_L", "XOR_A");
        let ram_lo = sites::lut5_wire("CLBLM_M", 'A');
        let lut_lo = sites::lut5_wire("CLBLL_L", 'B');
        let wires: Vec<String> = [
            f7.as_str(),
            f8.as_str(),
            sum.as_str(),
            "CLBLL_L_COUT",
            "CLBLL_L_CARRY_CI",
            ram_lo.as_str(),
            "CLBLM_M_A",
            lut_lo.as_str(),
            "CLBLL_L_FF_A",
            "CLBLL_L_DSP_A",
            "CLBLL_L_A1",
            "CLBLL_L_A2",
            "CLBLL_L_A3",
            "CLBLL_L_A4",
            "CLBLL_L_A5",
            "CLBLL_L_A6",
            "CLBLL_L_B1",
            "CLBLL_L_A",
        ]
        .iter()
        .map(|w| (*w).to_owned())
        .collect();
        let mut arch = Arch::new("t", "test", 2, 1);
        let mut tile = TileType::new("clb", "logic_tile", 8, 8);
        for name in &wires {
            tile.wires.push(WireDecl {
                name: name.clone(),
                dx: 0,
                dy: 0,
            });
        }
        tile.pips.push(PipDecl {
            from: WireRef::local(&sum),
            to: WireRef::local("CLBLL_L_FF_A"),
            bits: Vec::new(),
        });
        let bel = |name: &str, kind: &str, pins: &[(&str, &str)]| {
            let mut bel = BelDecl::new(name, kind);
            for (role, wire) in pins {
                bel.pins.push(((*role).to_owned(), WireRef::local(*wire)));
            }
            bel
        };
        tile.bels
            .push(bel("SLICEL_X0_F7AMUX", "mux7", &[("o", f7.as_str())]));
        tile.bels.push(bel(
            "SLICEL_X0_F8MUX",
            "mux8",
            &[("i1", f7.as_str()), ("o", f8.as_str())],
        ));
        tile.bels.push(bel(
            "SLICEL_X0_CARRY4",
            "carry",
            &[
                ("s0", sum.as_str()),
                ("co3", "CLBLL_L_COUT"),
                ("ci", "CLBLL_L_CARRY_CI"),
            ],
        ));
        tile.bels.push(bel(
            "SLICEM_X0_RAM32M",
            "lutram_m32",
            &[("spo0", ram_lo.as_str()), ("spo1", "CLBLM_M_A")],
        ));
        tile.bels.push(bel(
            "SLICEL_X0_B5LUT",
            "lut",
            &[("i0", "CLBLL_L_B1"), ("o", lut_lo.as_str())],
        ));
        tile.bels
            .push(bel("SLICEL_X0_AFF", "ff", &[("d", "CLBLL_L_FF_A")]));
        tile.bels.push(bel(
            "SLICEL_X0_A6LUT",
            "lut",
            &[
                ("i0", "CLBLL_L_A1"),
                ("i1", "CLBLL_L_A2"),
                ("i2", "CLBLL_L_A3"),
                ("i3", "CLBLL_L_A4"),
                ("i4", "CLBLL_L_A5"),
                ("i5", "CLBLL_L_A6"),
                ("o", "CLBLL_L_A"),
            ],
        ));
        tile.bels
            .push(bel("DSP48_X0", "dsp", &[("a0", "CLBLL_L_DSP_A")]));
        arch.tile_types.push(tile);
        arch.set_tile(0, 0, 0);
        arch.set_tile(1, 0, 0);
        let graph = arch.build_graph();
        let site = |x: u32, bel: &str| {
            (0..graph.sites.len())
                .find(|s| graph.sites[*s].tile == (x, 0) && graph.sites[*s].bel == bel)
                .unwrap()
        };
        // Signals: 0 the `MUXF7`'s, 1 the `MUXF8`'s, 2 the sum, 3 the last
        // carry out, 4 and 5 the RAM's lower and upper halves, 6 the table's
        // lower half.
        type Spec<'a> = (&'a str, u32, &'a str, &'a [(&'a str, usize, bool)]);
        let specs: [Spec<'_>; 10] = [
            ("mux7", 0, "SLICEL_X0_F7AMUX", &[("o", 0, true)]),
            (
                "mux8",
                0,
                "SLICEL_X0_F8MUX",
                &[("i1", 0, false), ("o", 1, true)],
            ),
            (
                "carry",
                0,
                "SLICEL_X0_CARRY4",
                &[("s0", 2, true), ("co3", 3, true)],
            ),
            (
                "lutram_m32",
                0,
                "SLICEM_X0_RAM32M",
                &[("spo0", 4, true), ("spo1", 5, true)],
            ),
            ("ff", 0, "SLICEL_X0_AFF", &[("d", 2, false)]),
            (
                "lut",
                1,
                "SLICEL_X0_A6LUT",
                &[
                    ("i0", 0, false),
                    ("i1", 1, false),
                    ("i2", 2, false),
                    ("i3", 3, false),
                    ("i4", 4, false),
                    ("i5", 5, false),
                ],
            ),
            ("dsp", 1, "DSP48_X0", &[("a0", 0, false)]),
            ("ff", 1, "SLICEL_X0_AFF", &[("d", 2, false)]),
            ("lut", 0, "SLICEL_X0_B5LUT", &[("o", 6, true)]),
            ("carry", 1, "SLICEL_X0_CARRY4", &[("ci", 3, false)]),
        ];
        let mut netlist = Netlist {
            instances: Vec::new(),
            pins: Vec::new(),
            signals: (0..7)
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
        let mut placement = Placement::new(specs.len(), graph.sites.len());
        for (instance, (kind, x, at, pins)) in specs.iter().enumerate() {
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
                primitive: kind.to_uppercase(),
                kind: (*kind).to_owned(),
                pins: own,
                pin: None,
            });
            placement.place(instance, site(*x, at));
        }
        // The far table reads signal 6 too, on a pin of its own.
        let lut_lo_sink = netlist.pins.len();
        netlist.pins.push(NetPin {
            instance: 5,
            port: "I6".to_owned(),
            bit: 0,
            role: "i0".to_owned(),
            output: false,
            signal: Some(6),
            constant: None,
        });
        netlist.instances[5].pins.push(lut_lo_sink);
        netlist.signals[6].sinks.push(lut_lo_sink);
        let n = netlist.pins.len();
        let mut pins = vec![PinTiming::Ignored; n];
        for (index, p) in netlist.pins.iter().enumerate() {
            if !p.output {
                pins[index] = match netlist.instances[p.instance].kind.as_str() {
                    "ff" | "dsp" => PinTiming::End,
                    _ => PinTiming::Through,
                };
            }
        }
        let timing = PlaceTiming {
            pins,
            cell: vec![0.1; specs.len()],
            launch: vec![0.0; specs.len()],
            capture: vec![0.4; specs.len()],
            domain: vec![PathDomain::Untimed; specs.len()],
            cycles: Vec::new(),
            untimed_from: Vec::new(),
            untimed_to: Vec::new(),
            periods: Vec::new(),
            wire: (0.0, 0.0, 0.0),
            rounds: 0,
            weight: 0.0,
            exponent: 1,
            reaches: Vec::new(),
            frozen: Vec::new(),
            pin_domain: Vec::new(),
            pin_delays: PinDelays {
                capture: vec![None; n],
                ..PinDelays::default()
            },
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
        let on = |model: DelayModel| {
            let mut timing = timing.clone();
            place_timing_on_sites(
                &mut timing,
                model,
                SpeedGrade::Three,
                &netlist,
                &graph,
                &placement,
                &[],
            );
            timing
        };
        let pin = |instance: usize, role: &str| {
            *netlist.instances[instance]
                .pins
                .iter()
                .find(|p| netlist.pins[**p].role == role)
                .unwrap()
        };
        let through = |timing: &PlaceTiming, pin: usize| {
            timing.pin_delays.through.get(pin).copied().flatten()
        };
        let capture = |timing: &PlaceTiming, pin: usize| {
            timing.pin_delays.capture.get(pin).copied().flatten()
        };
        let t = on(DelayModel::Vivado);
        let m = MUX_OUT;
        // The far table: each output's figure, and none from the RAM's upper
        // half or a table's own lower half.
        let table: Vec<Option<[f64; 8]>> = ["i0", "i1", "i2", "i3", "i4", "i5"]
            .iter()
            .map(|role| through(&t, pin(5, role)))
            .collect();
        assert_eq!(
            table,
            vec![
                Some([0.1 + m.f7; 8]),
                Some([0.1 + m.f8; 8]),
                Some([0.1 + m.carry_o; 8]),
                Some([0.1 + m.carry_co3; 8]),
                Some([0.1 + m.ram_o5; 8]),
                None,
            ]
        );
        // A `Through` input that ends paths as well, as a distributed RAM's
        // write address does, pays the output's cost on its setup too.
        let mut ends = timing.clone();
        ends.pin_delays.capture[pin(5, "i2")] = Some(0.2);
        ends.pin_delays.capture[pin(5, "i5")] = Some(0.2);
        place_timing_on_sites(
            &mut ends,
            DelayModel::Vivado,
            SpeedGrade::Three,
            &netlist,
            &graph,
            &placement,
            &[],
        );
        assert_eq!(capture(&ends, pin(5, "i2")), Some(0.2 + m.carry_o));
        assert_eq!(
            capture(&ends, pin(5, "i5")),
            Some(0.2),
            "the RAM's upper half"
        );
        assert_eq!(through(&t, lut_lo_sink), None);
        // The last carry out into the next chain's carry in is the chain's.
        assert_eq!(through(&t, pin(9, "ci")), None);
        // Inside the slice: the `MUXF8` on the `MUXF7`'s own node, and the
        // `AFF` the sum reaches by a pip, which has its setup from inside.
        assert_eq!(through(&t, pin(1, "i1")), None);
        assert_eq!(
            capture(&t, pin(4, "d")),
            Some(CLOCK_MARGIN[2] + SETUP_INSIDE.0)
        );
        // Outside: the far `AFF`'s bypass setup and the sum's cost.
        assert_eq!(
            capture(&t, pin(7, "d")),
            Some(CLOCK_MARGIN[2] + SETUP_BYPASS.0 + m.carry_o)
        );
        // A `DSP48E1`'s setup is the figure from a `<L>Q`, and pays the
        // `MUXF7`'s cost as any other sink (it gave a `<L>5FF`'s back until
        // 2026-11-11).
        assert_eq!(capture(&t, pin(6, "a0")), Some(0.4 + m.f7));
        // The legacy model charges none of it.
        let legacy = on(DelayModel::Legacy);
        assert!(legacy.pin_delays.through.iter().all(Option::is_none));
        assert!(legacy.pin_delays.capture.iter().all(Option::is_none));
    }

    /// **A `LUT6_2`'s inputs reach the half that reads them.** One table,
    /// `O6` and `O5`, `I5` tied high so `O6` is the upper half: the lower
    /// half is `I1`, the upper `I0 & I2`. So `I0` and `I2` reach `O6` only,
    /// `I1` reaches `O5` only, and `I3` neither. Would catch the halves
    /// swapped, `I5` taken as a signal (the whole table, so `I1` would reach
    /// `O6` too), and a mask that ignores the truth table; would not catch a
    /// table whose model differs from the silicon's, which the mapped
    /// netlist's own checks are for.
    /// Each register setting against `report_timing`'s figure for it. Would
    /// catch a register read for another or a setup taken from the wrong one.
    /// Whether the figures hold of a placed path is a different question,
    /// which only a comparison with Vivado's own routed report asks.
    #[test]
    fn a_blocks_paths_are_the_ones_its_registers_make() {
        let none = dsp_timing(&LEGACY, 0, 0, 0);
        assert_eq!((none.launch, none.capture), (None, None));
        assert!((none.through - 3.841).abs() < 1e-9);
        assert_eq!(dsp_timing(&LEGACY, 0, 0, 1).launch, Some(0.434));
        assert_eq!(dsp_timing(&LEGACY, 0, 0, 1).capture, Some(3.722));
        assert_eq!(dsp_timing(&LEGACY, 0, 1, 0).launch, Some(2.305));
        assert_eq!(dsp_timing(&LEGACY, 0, 1, 0).capture, Some(1.928));
        assert_eq!(dsp_timing(&LEGACY, 1, 0, 0).launch, Some(4.009));
        assert_eq!(dsp_timing(&LEGACY, 2, 1, 1).capture, Some(0.45));
        assert_eq!(dsp_timing(&LEGACY, 2, 1, 1).launch, Some(0.434));
    }

    /// **A chain of sums is one long path**, as Vivado's timer has `fir8`'s: `PCIN`
    /// goes on to `PCOUT` through a block with no `P`, and ends at a block with one.
    /// Would catch each block's cascade ending there, which is what made `fir8` look
    /// like 4.9 ns beside Vivado's 10.988; would not catch a figure wrong, or say
    /// that the estimate of a routed chain agrees with Vivado's, which nothing has.
    #[test]
    fn a_chain_of_sums_is_one_long_path() {
        let mut middle = dsp_timing(&LEGACY, 2, 1, 0);
        middle.through = DSP_CASCADE;
        assert_eq!(dsp_pin("pcin7", false, &middle, true), PinTiming::Through);
        assert_eq!(dsp_pin("pcout7", true, &middle, true), PinTiming::Through);
        assert_eq!(dsp_pin("a3", false, &middle, true), PinTiming::End);
        assert_eq!(dsp_pin("clk", false, &middle, true), PinTiming::Ignored);
        let last = dsp_timing(&LEGACY, 2, 1, 1);
        assert_eq!(dsp_pin("pcin7", false, &last, false), PinTiming::End);
        assert_eq!(dsp_pin("p3", true, &last, false), PinTiming::Start);
    }

    /// **Under the fitted model a chain of sums is timed as Vivado's timer has
    /// `fir8`'s.** Three blocks on one clock, their `A` from a flip-flop and
    /// no `B` (`fir8`'s coefficients are constants), `AREG` 2 and `BREG` 0:
    /// the first with `P` and no `M`, the second with `M` and no `P` (its
    /// `PCOUT` the chain's), the last with both. At grade 3: the first block's
    /// `PCOUT` launches 0.435 ns after the clock (its `P`'s 0.329 and the
    /// `PCOUT`'s step); the second's `PCOUT` follows its `PCIN` and launches
    /// itself from `M` at 1.780; the last's `PCIN` sets up at the cascade's
    /// 1.025 and its `A` at its own register's 0.254, each with the clock's
    /// margin, the constant `B` waiting for nothing. So with no wire the latest
    /// path is the second block's `M` through the last block's setup, 1.780 +
    /// 1.025 + the margin, where through the first block's `P` it is 0.435 +
    /// 1.255 + 1.025. The legacy model times every input of the last block at
    /// the multiplier's setup (no input register, `BREG` 0) or the cascade's,
    /// whichever is later, and nothing launches inside the chain. The timing
    /// carries grade 3's figures for a path between clock regions, the legacy
    /// model none.
    ///
    /// Would catch a constant operand taken as one with no register (the last
    /// block's `PCIN` and `A` at 1.41 ns, as `fir8`'s were), `PCIN` given the
    /// block's setup, a chained block's `M` left out (2.777 ns), a `PCOUT`
    /// launched at `P`'s figure, the regions' figures not handed to the
    /// analysis, or the legacy model changed; would not catch a
    /// figure wrong about the part, which only Vivado's timer says
    /// (`docs/fpga-vivado-parity.md`, "The clock's margin, a table's figure
    /// and the `DSP48E1`'s chain").
    #[test]
    fn a_chain_of_sums_launches_where_vivados_timer_says() {
        use crate::ir::{Attrs, Cell, CellKind, Name};
        let pin = |instance: usize, role: &str, output: bool, signal: usize| NetPin {
            instance,
            port: role.to_uppercase(),
            bit: 0,
            role: role.to_owned(),
            output,
            signal: Some(signal),
            constant: None,
        };
        let mut map = crate::source::SourceMap::new();
        let file = map.add("t.rcf", "").unwrap();
        let mut design = Design::new();
        let top = design.add_module(crate::ir::Module::new(
            "t",
            crate::source::Span::new(file, 0, 0),
        ));
        let mut cells = Vec::new();
        for (name, m, p) in [("pad", 0, 0), ("d0", 0, 1), ("d1", 1, 0), ("d2", 1, 1)] {
            let mut params = Attrs::new();
            params.set("AREG", 2i64);
            params.set("BREG", 0i64);
            params.set("MREG", m);
            params.set("PREG", p);
            cells.push(design.modules[top].cells.push(Cell {
                name: Name::new(name),
                kind: CellKind::Blackbox(Name::new("DSP48E1")),
                inputs: Vec::new(),
                outputs: Vec::new(),
                params,
                attrs: Attrs::new(),
                span: crate::source::Span::new(file, 0, 0),
            }));
        }
        let instance = |cell: CellId, name: &str, kind: &str, pins: Vec<usize>| Instance {
            cell,
            name: name.to_owned(),
            primitive: String::new(),
            kind: kind.to_owned(),
            pins,
            pin: None,
        };
        // Signals: 0 the clock pad, 1 the buffered clock, 2 the flip-flop's
        // `Q`, 3 the first block's `PCOUT`, 4 the second's, 5 the last's `P`.
        let pins = vec![
            pin(0, "din", true, 0),
            pin(1, "i", false, 0),
            pin(1, "o", true, 1),
            pin(2, "clk", false, 1),
            pin(2, "q", true, 2),
            pin(3, "clk", false, 1),
            pin(3, "a0", false, 2),
            pin(3, "pcout0", true, 3),
            pin(4, "clk", false, 1),
            pin(4, "a0", false, 2),
            pin(4, "pcin0", false, 3),
            pin(4, "pcout0", true, 4),
            pin(5, "clk", false, 1),
            pin(5, "a0", false, 2),
            pin(5, "pcin0", false, 4),
            pin(5, "p0", true, 5),
        ];
        let signal = |name: &str, driver: usize, sinks: Vec<usize>| Signal {
            name: name.to_owned(),
            driver: Some(driver),
            sinks,
        };
        let netlist = Netlist {
            instances: vec![
                instance(cells[0], "clk$io0", "io", vec![0]),
                instance(cells[0], "clk$gbuf", "gb", vec![1, 2]),
                instance(cells[0], "q", "ff", vec![3, 4]),
                instance(cells[1], "d0", "dsp", vec![5, 6, 7]),
                instance(cells[2], "d1", "dsp", vec![8, 9, 10, 11]),
                instance(cells[3], "d2", "dsp", vec![12, 13, 14, 15]),
            ],
            signals: vec![
                signal("clk", 0, vec![1]),
                signal("clk$gb", 2, vec![3, 5, 8, 12]),
                signal("q", 4, vec![6, 9, 13]),
                signal("pc0", 7, vec![10]),
                signal("pc1", 11, vec![14]),
                signal("p", 15, vec![]),
            ],
            pins,
            off_fabric: Vec::new(),
            sterilises: Vec::new(),
            gate_inverted: Vec::new(),
        };
        let mut diags = crate::diag::Diagnostics::new();
        let constraints =
            Constraints::parse("create_clock -name c -period 10 clk\n", file, &mut diags);
        assert!(!diags.has_errors());
        let timed = |model: DelayModel| {
            place_timing(
                &design,
                top,
                &netlist,
                &constraints,
                model,
                SpeedGrade::Three,
            )
            .0
        };
        let close = |got: f64, want: f64, what: &str| {
            assert!((got - want).abs() < 1e-9, "{what}: {got} against {want}");
        };
        let t = timed(DelayModel::Vivado);
        assert_eq!(t.pins[7], PinTiming::Start);
        close(t.launch_at(3, 7), 0.435, "the first block's PCOUT");
        assert_eq!(t.pins[11], PinTiming::Through);
        close(
            t.launch_at(4, 11),
            1.780,
            "the second block's M at its PCOUT",
        );
        close(
            t.capture_at(5, 14),
            1.025 + CLOCK_MARGIN[2],
            "the last PCIN",
        );
        close(
            t.capture_at(5, 13),
            0.254 + CLOCK_MARGIN[2],
            "the last block's A",
        );
        let wire = vec![0.0; netlist.pins.len()];
        let (_, longest) = crate::fpga::place::path_criticality(&netlist, &t, &wire);
        assert_eq!(longest, vec![2875], "1.780 + 1.025 and the margin");
        // A path between clock regions is charged its grade's figures, which
        // the analysis reads off the timing (`PlaceTiming::region_margin`).
        assert_eq!(t.region_margin, REGION_MARGIN[2]);
        let legacy = timed(DelayModel::Legacy);
        assert_eq!(legacy.region_margin, (0.0, 0.0));
        close(
            legacy.capture_at(5, 14),
            DSP_SETUP_M,
            "the legacy model's PCIN",
        );
        close(
            legacy.capture_at(5, 13),
            DSP_SETUP_M,
            "the legacy model's A",
        );
        assert!(legacy.pin_delays.launch.iter().all(Option::is_none));
    }

    /// A block with a register on one operand and none on the other: the
    /// registered operand ends paths at its own register and starts them at
    /// `P`, and the other goes through. A `DSP48E1` with `BREG` 1 and `AREG`,
    /// `MREG`, `PREG` 0, a flip-flop on each operand and one behind `P`: what
    /// the flow makes of `testdata/fpga/dsp_one_operand_register.v`.
    ///
    /// This test was `..._is_timed_as_having_none` and pinned the fault: the
    /// block took the registers of its operand with fewer, so `B` was a
    /// `Through` pin and what reached it was timed on through the multiplier,
    /// 22.24 ns on `h264_residual` for a path the part does not have.
    ///
    /// Would catch: `B` passing paths on again, `A` made an endpoint, `P`
    /// losing either its launch from the `B` register or its path from `A`,
    /// the wrong operand's setup, and the mirror case (`AREG` alone). The
    /// legacy model is pinned as it was, fault and all, because the builds
    /// measured on a board were placed by it. Would not catch the figures
    /// being wrong for such a block: they are the ones measured on blocks
    /// with both operands registered, and nothing here has a Vivado report of
    /// one with one (`dsp_operand_registers`).
    #[test]
    fn a_block_with_one_operand_register_ends_and_starts_paths_there() {
        use crate::ir::{Attrs, Cell, CellKind, Name};
        let pin = |instance: usize, role: &str, output: bool, signal: usize| NetPin {
            instance,
            port: role.to_uppercase(),
            bit: 0,
            role: role.to_owned(),
            output,
            signal: Some(signal),
            constant: None,
        };
        let mut map = crate::source::SourceMap::new();
        let file = map.add("t.rcf", "").unwrap();
        let mut design = Design::new();
        let top = design.add_module(crate::ir::Module::new(
            "t",
            crate::source::Span::new(file, 0, 0),
        ));
        let mut cell = |name: &str, registers: Option<(i64, i64)>| {
            let mut params = Attrs::new();
            if let Some((a, b)) = registers {
                params.set("AREG", a);
                params.set("BREG", b);
                params.set("MREG", 0i64);
                params.set("PREG", 0i64);
            }
            design.modules[top].cells.push(Cell {
                name: Name::new(name),
                kind: CellKind::Blackbox(Name::new("DSP48E1")),
                inputs: Vec::new(),
                outputs: Vec::new(),
                params,
                attrs: Attrs::new(),
                span: crate::source::Span::new(file, 0, 0),
            })
        };
        let pad = cell("pad", None);
        let dsp = cell("mul", Some((0, 1)));
        let mirrored = cell("mirrored", Some((1, 0)));
        let both = cell("both", Some((1, 1)));
        let instance = |cell: CellId, name: &str, kind: &str, pins: Vec<usize>| Instance {
            cell,
            name: name.to_owned(),
            primitive: String::new(),
            kind: kind.to_owned(),
            pins,
            pin: None,
        };
        // Signals: 0 the clock pad, 1 the buffered clock, 2 the `A`
        // flip-flop's `Q`, 3 the `B` flip-flop's, 4 the block's `P`.
        let pins = vec![
            pin(0, "din", true, 0),
            pin(1, "i", false, 0),
            pin(1, "o", true, 1),
            pin(2, "clk", false, 1),
            pin(2, "q", true, 2),
            pin(3, "clk", false, 1),
            pin(3, "q", true, 3),
            pin(4, "clk", false, 1),
            pin(4, "a0", false, 2),
            pin(4, "b0", false, 3),
            pin(4, "p0", true, 4),
            pin(5, "clk", false, 1),
            pin(5, "d", false, 4),
        ];
        let signal = |name: &str, driver: usize, sinks: Vec<usize>| Signal {
            name: name.to_owned(),
            driver: Some(driver),
            sinks,
        };
        let netlist = Netlist {
            instances: vec![
                instance(pad, "clk$io0", "io", vec![0]),
                instance(pad, "clk$gbuf", "gb", vec![1, 2]),
                instance(pad, "aq", "ff", vec![3, 4]),
                instance(pad, "bsrc", "ff", vec![5, 6]),
                instance(dsp, "mul", "dsp", vec![7, 8, 9, 10]),
                instance(pad, "y", "ff", vec![11, 12]),
            ],
            signals: vec![
                signal("clk", 0, vec![1]),
                signal("clk$gb", 2, vec![3, 5, 7, 11]),
                signal("aq", 4, vec![8]),
                signal("bsrc", 6, vec![9]),
                signal("p", 10, vec![12]),
            ],
            pins,
            off_fabric: Vec::new(),
            sterilises: Vec::new(),
            gate_inverted: Vec::new(),
        };
        let mut diags = crate::diag::Diagnostics::new();
        let constraints =
            Constraints::parse("create_clock -name c -period 10 clk\n", file, &mut diags);
        assert!(!diags.has_errors());
        let timed = |netlist: &Netlist, model| {
            place_timing(&design, top, netlist, &constraints, model, SpeedGrade::Two).0
        };
        let f = figures(DelayModel::Vivado, SpeedGrade::Two);
        let t = timed(&netlist, DelayModel::Vivado);
        assert_eq!(t.pins[8], PinTiming::Through, "A, which has no register");
        assert_eq!(t.pin_delays.capture[8], None);
        assert_eq!(t.pins[9], PinTiming::End, "B, behind BREG 1");
        assert_eq!(
            t.pin_delays.capture[9],
            Some(f.dsp_setup_b + f.clock_margin)
        );
        // `P` follows `A` and is launched from the `B` register as well.
        assert_eq!(t.pins[10], PinTiming::Through, "P");
        assert_eq!(t.pin_delays.launch[10], Some(f.dsp_launch_a));

        // The other way about: `A` at its own setup, `B` through.
        let mut other = netlist.clone();
        other.instances[4].cell = mirrored;
        let t = timed(&other, DelayModel::Vivado);
        assert_eq!(t.pins[8], PinTiming::End, "A, behind AREG 1");
        assert_eq!(
            t.pin_delays.capture[8],
            Some(f.dsp_setup_reg + f.clock_margin)
        );
        assert_eq!(t.pins[9], PinTiming::Through, "B, which has no register");
        assert_eq!(t.pin_delays.launch[10], Some(f.dsp_launch_a));

        // Both registered is the block it always was: ends, and a start.
        let mut alike = netlist.clone();
        alike.instances[4].cell = both;
        let t = timed(&alike, DelayModel::Vivado);
        assert_eq!(
            (t.pins[8], t.pins[9], t.pins[10]),
            (PinTiming::End, PinTiming::End, PinTiming::Start)
        );
        assert_eq!(t.launch[4], f.dsp_launch_a);

        // The legacy model, as it was.
        let t = timed(&netlist, DelayModel::Legacy);
        assert_eq!(
            (t.pins[8], t.pins[9], t.pins[10]),
            (PinTiming::Through, PinTiming::Through, PinTiming::Through)
        );
    }

    /// **A distributed RAM's write address ends paths at its own bit's setup
    /// and is still a read address.** A flip-flop driving a `RAM32X1D`'s
    /// (`lutram_d32`) write address bits 0 and 4 and its read address, a
    /// `RAM32M`'s (`lutram_m32`) port `A` and port `D` addresses, a
    /// `RAM256X1S`'s (`lutram_s256`) sixth bit, `WA7` and `WA8`, and a
    /// `RAM64X1D`'s (`lutram`) write address; the `RAM32X1D`'s `SPO` into
    /// another flip-flop. Under the fitted model at grade 3 each write address
    /// is a `Through` pin that ends paths at [`LUTRAM_ADDRESS`]'s figure for its
    /// bit with the clock's margin, the `RAM64X1D`'s too; no read address ends
    /// paths; the write enable and data keep their figures; and the path from
    /// the write address through `SPO` to the second flip-flop is still timed.
    /// At grade 1 a bit takes grade 1's figure. Under the legacy model the
    /// `RAM64X1D`'s write address is an `End` pin at the instance's setup and
    /// the others end nothing, as before. Would catch a write address left
    /// out as an endpoint, a read address taken for one, port `A`'s address of
    /// a `RAM32M` taken for its write address, the bits read from the wrong
    /// column or grade, the margin left off, the write address no longer
    /// passing paths on to `SPO`, or the legacy model changed; would not catch
    /// a figure wrong about the part, which only Vivado's timer says.
    #[test]
    fn a_rams_write_address_ends_paths_at_its_own_bits_setup() {
        let mut pins = Vec::new();
        let mut instances = Vec::new();
        // Signals: 0 the clock pad, 1 the buffered clock, 2 the flip-flop's
        // `Q`, 3 the `RAM32X1D`'s `SPO`, 4 the second flip-flop's `Q`; each
        // pin its role, whether it is an output, and its signal.
        type Pins<'a> = &'a [(&'a str, bool, usize)];
        let layout: [(&str, Pins<'_>); 8] = [
            ("io", &[("din", true, 0)]),
            ("gb", &[("i", false, 0), ("o", true, 1)]),
            ("ff", &[("clk", false, 1), ("q", true, 2)]),
            (
                "lutram_d32",
                &[
                    ("wclk", false, 1),
                    ("waddr0", false, 2),
                    ("waddr4", false, 2),
                    ("raddr0", false, 2),
                    ("din", false, 2),
                    ("we", false, 2),
                    ("dout", true, 5),
                    ("spo", true, 3),
                ],
            ),
            (
                "lutram_m32",
                &[
                    ("wclk", false, 1),
                    ("addra0", false, 2),
                    ("addrd0", false, 2),
                    ("addrd4", false, 2),
                    ("doa0", true, 6),
                    ("dod0", true, 7),
                ],
            ),
            (
                "lutram_s256",
                &[
                    ("wclk", false, 1),
                    ("waddr5", false, 2),
                    ("waddr6", false, 2),
                    ("waddr7", false, 2),
                    ("spo", true, 8),
                ],
            ),
            (
                "lutram",
                &[
                    ("wclk", false, 1),
                    ("waddr0", false, 2),
                    ("raddr0", false, 2),
                    ("dout", true, 9),
                ],
            ),
            ("ff", &[("clk", false, 1), ("d", false, 3), ("q", true, 4)]),
        ];
        let mut at = std::collections::HashMap::new();
        let mut signals: Vec<Signal> = (0..10)
            .map(|s| Signal {
                name: if s == 0 {
                    "clk".to_owned()
                } else {
                    format!("s{s}")
                },
                driver: None,
                sinks: Vec::new(),
            })
            .collect();
        for (index, (kind, roles)) in layout.iter().enumerate() {
            let mut own = Vec::new();
            for (role, output, signal) in *roles {
                let pin = pins.len();
                own.push(pin);
                at.insert((index, *role), pin);
                pins.push(NetPin {
                    instance: index,
                    port: role.to_uppercase(),
                    bit: 0,
                    role: (*role).to_owned(),
                    output: *output,
                    signal: Some(*signal),
                    constant: None,
                });
                if *output {
                    signals[*signal].driver = Some(pin);
                } else {
                    signals[*signal].sinks.push(pin);
                }
            }
            instances.push(Instance {
                cell: CellId::from_index(0),
                name: format!("{kind}{index}"),
                primitive: String::new(),
                kind: (*kind).to_owned(),
                pins: own,
                pin: None,
            });
        }
        let netlist = Netlist {
            instances,
            pins,
            signals,
            off_fabric: Vec::new(),
            sterilises: Vec::new(),
            gate_inverted: Vec::new(),
        };
        let mut map = crate::source::SourceMap::new();
        let file = map.add("t.rcf", "").unwrap();
        let mut design = Design::new();
        let top = design.add_module(crate::ir::Module::new(
            "t",
            crate::source::Span::new(file, 0, 0),
        ));
        let mut diags = crate::diag::Diagnostics::new();
        let constraints =
            Constraints::parse("create_clock -name c -period 10 clk\n", file, &mut diags);
        assert!(!diags.has_errors());
        let timed = |model: DelayModel, grade: SpeedGrade| {
            place_timing(&design, top, &netlist, &constraints, model, grade).0
        };
        let pin = |instance: usize, role: &str| at[&(instance, role)];
        let close = |got: f64, want: f64, what: &str| {
            assert!((got - want).abs() < 1e-9, "{what}: {got} against {want}");
        };
        let t = timed(DelayModel::Vivado, SpeedGrade::Three);
        let address = LUTRAM_ADDRESS[2];
        for (instance, role, bit) in [
            (3, "waddr0", 0),
            (3, "waddr4", 4),
            (4, "addrd0", 0),
            (4, "addrd4", 4),
            (5, "waddr5", 5),
            (5, "waddr6", 6),
            (5, "waddr7", 7),
            (6, "waddr0", 0),
        ] {
            let p = pin(instance, role);
            assert_eq!(t.pins[p], PinTiming::Through, "{instance} {role}");
            assert!(t.ends_at(p), "{instance} {role}");
            close(
                t.capture_at(instance, p),
                address[bit] + CLOCK_MARGIN[2],
                role,
            );
        }
        for (instance, role) in [(3, "raddr0"), (4, "addra0"), (6, "raddr0")] {
            assert!(!t.ends_at(pin(instance, role)), "{instance} {role}");
        }
        close(t.capture_at(3, pin(3, "we")), 0.384 + CLOCK_MARGIN[2], "we");
        close(
            t.capture_at(3, pin(3, "din")),
            VIVADO.lutram_setup + CLOCK_MARGIN[2],
            "din",
        );
        // The write address through `SPO` to the second flip-flop, and the
        // write address's own endpoint, are both timed.
        let wire = vec![0.0; netlist.pins.len()];
        let ends = crate::fpga::place::endpoint_arrivals(&netlist, &t, &wire);
        let arrival = |p: usize| ends.iter().find(|e| e.0 == p).map(|e| e.2);
        close(
            arrival(pin(3, "waddr0")).unwrap_or(f64::NAN),
            VIVADO.ff_launch + address[0] + CLOCK_MARGIN[2],
            "the write address's own endpoint",
        );
        close(
            arrival(pin(7, "d")).unwrap_or(f64::NAN),
            VIVADO.ff_launch + VIVADO.lut + VIVADO.ff_setup + CLOCK_MARGIN[2],
            "the read through SPO",
        );
        let one = timed(DelayModel::Vivado, SpeedGrade::One);
        close(
            one.capture_at(5, pin(5, "waddr6")),
            LUTRAM_ADDRESS[0][6] + CLOCK_MARGIN[0],
            "WA7 at grade 1",
        );
        let legacy = timed(DelayModel::Legacy, SpeedGrade::Three);
        assert_eq!(legacy.pins[pin(6, "waddr0")], PinTiming::End);
        close(
            legacy.capture_at(6, pin(6, "waddr0")),
            LEGACY.lutram_setup,
            "the legacy model's RAM64X1D",
        );
        for (instance, role) in [(3, "waddr0"), (4, "addrd0"), (5, "waddr6")] {
            assert!(!legacy.ends_at(pin(instance, role)), "{instance} {role}");
        }
    }

    /// **A distributed RAM's address reaches the port that reads at it, and a
    /// wide multiplexer's select is its own arc.** A `RAM32X1D`
    /// (`lutram_d32`) with both outputs, `DPO` (`dout`) before `SPO`: its
    /// write address reaches `SPO` alone and its read address `DPO` alone; a
    /// `RAM32M` (`lutram_m32`) with ports `A` and `D`: `ADDRA` reaches `DOA`'s
    /// two bits and `ADDRD` `DOD`'s. And a `MUXF7` and a `MUXF8`, whose `S` is
    /// 0.217 and 0.201 ns at grade 3 under the fitted model where their data
    /// inputs are the instance's. Would catch a write address reaching the
    /// read port (`regfile_alu`'s latest path through a `RAM32X1D` whose `DPO`
    /// alone is read, which Vivado's timer does not have), a port's letter
    /// read wrongly, a select at its data input's figure, or the two
    /// multiplexers' figures swapped; would not catch a figure wrong about the
    /// part.
    #[test]
    fn a_rams_address_reaches_its_own_port_and_a_select_is_its_own_arc() {
        let mut pins = Vec::new();
        let mut instances = Vec::new();
        for (index, (kind, roles)) in [
            ("lutram_d32", &["waddr0", "raddr0", "dout", "spo"][..]),
            (
                "lutram_m32",
                &["addra0", "addrd0", "doa0", "doa1", "dod0", "dod1"][..],
            ),
            ("mux7", &["i0", "i1", "s", "o"][..]),
            ("mux8", &["i0", "i1", "s", "o"][..]),
        ]
        .into_iter()
        .enumerate()
        {
            let mut own = Vec::new();
            for role in roles {
                own.push(pins.len());
                pins.push(NetPin {
                    instance: index,
                    port: role.to_uppercase(),
                    bit: 0,
                    role: (*role).to_owned(),
                    output: (role.starts_with('d') && !role.starts_with("di"))
                        || *role == "spo"
                        || *role == "o",
                    signal: Some(pins.len()),
                    constant: None,
                });
            }
            instances.push(Instance {
                cell: CellId::from_index(index),
                name: kind.to_owned(),
                primitive: String::new(),
                kind: kind.to_owned(),
                pins: own,
                pin: None,
            });
        }
        let netlist = Netlist {
            instances,
            pins,
            signals: Vec::new(),
            off_fabric: Vec::new(),
            sterilises: Vec::new(),
            gate_inverted: Vec::new(),
        };
        let mut reaches = vec![u8::MAX; netlist.pins.len()];
        lutram_reaches(&netlist, 0, &mut reaches);
        lutram_reaches(&netlist, 1, &mut reaches);
        // `RAM32X1D`: outputs `dout` (bit 0) and `spo` (bit 1).
        assert_eq!((reaches[0], reaches[1]), (0b10, 0b01));
        // `RAM32M`: outputs `doa0`, `doa1`, `dod0`, `dod1`.
        assert_eq!((reaches[4], reaches[5]), (0b0011, 0b1100));
        let classes: Vec<PinTiming> = netlist.pins.iter().map(|_| PinTiming::Through).collect();
        let own = own_pin_delays(&netlist, &classes, &VIVADO, DelayModel::Vivado);
        assert_eq!(own.through[12], Some([0.217; 8]));
        assert_eq!(own.through[16], Some([0.201; 8]));
        assert_eq!(own.through[10], None, "a data input is the instance's");
        let legacy = own_pin_delays(&netlist, &classes, &LEGACY, DelayModel::Legacy);
        assert_eq!(legacy, PinDelays::default());
    }

    /// **Under the Vivado model a carry chain's arcs and a flip-flop's
    /// enable and reset are their own.** A `CARRY4` with every pin, outputs in
    /// the order the device file gives them (`O` then `CO`), and an `FDRE`:
    /// `CI` reaches `CO3` in 0.089 ns and `S0` in 0.395, `DI1` does not reach
    /// `O0` at all, and the flip-flop's enable needs 0.150 ns and its reset
    /// 0.314 (a `SLICEL`'s, before placement says the slice; 0.218 and 0.33
    /// until 2026-11-11), each with the clock's margin, where its data input
    /// takes the instance's 0.027. The legacy model
    /// has none of it. Would catch the outputs counted in another order, an arc
    /// read from the wrong row or column, a pin's setup given to another, or
    /// the legacy model given the new figures; would not catch a figure wrong
    /// about the part, which `testdata/fpga/vivado/timing/arcs.txt` is.
    #[test]
    fn a_carry_chains_arcs_and_a_flip_flops_setups_are_their_own() {
        let mut pins = Vec::new();
        let mut instance_pins = [Vec::new(), Vec::new()];
        let mut add = |instance: usize, role: String, output: bool| {
            instance_pins[instance].push(pins.len());
            pins.push(NetPin {
                instance,
                port: role.to_uppercase(),
                bit: 0,
                role,
                output,
                signal: None,
                constant: None,
            });
        };
        add(0, "ci".to_owned(), false);
        add(0, "cyinit".to_owned(), false);
        for i in 0..4 {
            add(0, format!("p{i}"), false);
            add(0, format!("di{i}"), false);
        }
        for i in 0..4 {
            add(0, format!("s{i}"), true);
        }
        for i in 0..4 {
            add(0, format!("co{i}"), true);
        }
        for (role, output) in [
            ("clk", false),
            ("d", false),
            ("en", false),
            ("rst", false),
            ("q", true),
        ] {
            add(1, role.to_owned(), output);
        }
        let instance = |kind: &str, pins: Vec<usize>| Instance {
            cell: CellId::from_index(0),
            name: kind.to_owned(),
            primitive: kind.to_uppercase(),
            kind: kind.to_owned(),
            pins,
            pin: None,
        };
        let [carry, ff] = instance_pins;
        let netlist = Netlist {
            instances: vec![instance("carry", carry), instance("ff", ff)],
            signals: Vec::new(),
            pins,
            off_fabric: Vec::new(),
            sterilises: Vec::new(),
            gate_inverted: Vec::new(),
        };
        let classes: Vec<PinTiming> = netlist
            .pins
            .iter()
            .map(|p| match (p.instance, p.role.as_str(), p.output) {
                (0, _, _) => PinTiming::Through,
                (1, "clk", _) => PinTiming::Ignored,
                (1, _, true) => PinTiming::Start,
                _ => PinTiming::End,
            })
            .collect();
        let pin = |instance: usize, role: &str| {
            netlist
                .pins
                .iter()
                .position(|p| p.instance == instance && p.role == role)
                .unwrap()
        };
        let own = own_pin_delays(&netlist, &classes, &VIVADO, DelayModel::Vivado);
        let arcs = |role: &str| own.through[pin(0, role)].unwrap();
        assert!((arcs("ci")[7] - 0.089).abs() < 1e-9);
        assert!((arcs("p0")[7] - 0.395).abs() < 1e-9);
        assert!((arcs("p0")[0] - 0.187).abs() < 1e-9);
        assert_eq!(arcs("di1")[0], f64::NEG_INFINITY);
        assert_eq!(own.capture[pin(1, "en")], Some(0.150 + CLOCK_MARGIN[2]));
        assert_eq!(own.capture[pin(1, "rst")], Some(0.314 + CLOCK_MARGIN[2]));
        assert_eq!(own.capture[pin(1, "d")], None);
        let legacy = own_pin_delays(&netlist, &classes, &LEGACY, DelayModel::Legacy);
        assert_eq!(legacy, PinDelays::default());
    }

    #[test]
    fn a_paired_tables_inputs_reach_the_half_that_reads_them() {
        let mut init = Const::zero(64);
        for i in 0..64u32 {
            let bit = |k: u32| i & (1 << k) != 0;
            let value = if bit(5) { bit(0) && bit(2) } else { bit(1) };
            if value {
                init.set_bit(i, Bit::One);
            }
        }
        let mut pins = Vec::new();
        for (role, output, constant) in [
            ("i0", false, None),
            ("i1", false, None),
            ("i2", false, None),
            ("i3", false, None),
            ("i5", false, Some(Bit::One)),
            ("o", true, None),
            ("o5", true, None),
        ] {
            pins.push(NetPin {
                instance: 0,
                port: role.to_uppercase(),
                bit: 0,
                role: role.to_owned(),
                output,
                signal: if constant.is_some() {
                    None
                } else {
                    Some(pins.len())
                },
                constant,
            });
        }
        let netlist = Netlist {
            instances: vec![Instance {
                cell: CellId::from_index(0),
                name: "t".to_owned(),
                primitive: "LUT6_2".to_owned(),
                kind: "lut".to_owned(),
                pins: (0..pins.len()).collect(),
                pin: None,
            }],
            signals: (0..pins.len())
                .map(|i| Signal {
                    name: format!("s{i}"),
                    driver: None,
                    sinks: Vec::new(),
                })
                .collect(),
            pins,
            off_fabric: Vec::new(),
            sterilises: Vec::new(),
            gate_inverted: Vec::new(),
        };
        let mut reaches = vec![u8::MAX; netlist.pins.len()];
        lut_reaches(&netlist, 0, &init, &mut reaches);
        // Bit 0 is `O6` (the first output pin), bit 1 `O5`.
        assert_eq!(&reaches[..4], &[0b01, 0b10, 0b01, 0b00]);
    }

    /// **An input delay puts its pad in its clock's domain, launched late.**
    /// A clock pad through a global buffer clocks a flip-flop that reads
    /// two other pads, `rd` and `data`; `rd` alone has an input delay of
    /// a period and two nanoseconds. It launches at that, plus its buffer,
    /// less the clock's arrival, and only in the clock's domain; `data`
    /// launches at its buffer in every domain under the legacy model, as a
    /// pad always did, and in none under the fitted one; and the clock's own
    /// pad in the clock's domain. Would catch the delay ignored,
    /// applied to the wrong pad, applied without the clock's arrival taken
    /// off, or left in every domain, or a clock's pad launching in every
    /// domain (as it did), or a maximum delay not moving the launch of the
    /// pad it is from or the capture of the register it is to by its
    /// difference from the period, or moving another's, or the fitted model
    /// timing a pad no constraint names, or not timing one an input delay
    /// names; would not
    /// catch [`CLOCK_INSERTION`] being the wrong number for a part, which
    /// only a part says.
    #[test]
    fn an_input_delay_launches_its_pad_late_in_its_clocks_domain() {
        let pin = |instance: usize, role: &str, output: bool, signal: usize| NetPin {
            instance,
            port: role.to_uppercase(),
            bit: 0,
            role: role.to_owned(),
            output,
            signal: Some(signal),
            constant: None,
        };
        let instance = |i: usize, name: &str, kind: &str, pins: Vec<usize>| Instance {
            cell: CellId::from_index(i),
            name: name.to_owned(),
            primitive: String::new(),
            kind: kind.to_owned(),
            pins,
            pin: None,
        };
        // Signals: 0 the clock pad, 1 the buffered clock, 2 `rd`, 3 `data`.
        let pins = vec![
            pin(0, "din", true, 0),
            pin(1, "i", false, 0),
            pin(1, "o", true, 1),
            pin(2, "din", true, 2),
            pin(3, "din", true, 3),
            pin(4, "clk", false, 1),
            pin(4, "d", false, 2),
            pin(4, "ce", false, 3),
        ];
        let signal = |name: &str, driver: usize, sinks: Vec<usize>| Signal {
            name: name.to_owned(),
            driver: Some(driver),
            sinks,
        };
        let netlist = Netlist {
            instances: vec![
                instance(0, "clk$io0", "io", vec![0]),
                instance(1, "clk$gbuf", "gb", vec![1, 2]),
                instance(2, "rd$io0", "io", vec![3]),
                instance(3, "data$io0", "io", vec![4]),
                instance(4, "q", "ff", vec![5, 6, 7]),
            ],
            signals: vec![
                signal("clk", 0, vec![1]),
                signal("clk$gb", 2, vec![5]),
                signal("rd", 3, vec![6]),
                signal("data", 4, vec![7]),
            ],
            pins,
            off_fabric: Vec::new(),
            sterilises: Vec::new(),
            gate_inverted: Vec::new(),
        };
        let mut map = crate::source::SourceMap::new();
        let file = map.add("t.rcf", "").unwrap();
        let mut diags = crate::diag::Diagnostics::new();
        let constraints = Constraints::parse(
            "create_clock -name bus -period 10 clk\nset_input_delay -clock bus 12 rd\n",
            file,
            &mut diags,
        );
        assert!(!diags.has_errors());
        let mut design = Design::new();
        let top = design.add_module(crate::ir::Module::new(
            "t",
            crate::source::Span::new(file, 0, 0),
        ));
        let (timing, names) = place_timing(
            &design,
            top,
            &netlist,
            &constraints,
            DelayModel::Legacy,
            SpeedGrade::Three,
        );
        assert_eq!(names, vec!["bus".to_owned()]);
        assert!((timing.launch[2] - (INPUT_BUFFER + 12.0 - CLOCK_INSERTION)).abs() < 1e-9);
        assert_eq!(timing.domain[2], PathDomain::Clock(0));
        assert!((timing.launch[3] - INPUT_BUFFER).abs() < 1e-9);
        assert_eq!(timing.domain[3], PathDomain::Every);
        // The clock's own pad launches what it carries in its clock's
        // domain alone.
        assert_eq!(timing.domain[0], PathDomain::Clock(0));

        // A maximum delay of 15 ns from `rd` is what a path from it may
        // take, and one to `q` what a path to it may: held apart from the
        // launch and the capture, which the placement rewrites for the
        // sites (`PlaceTiming::max_from`). Until 2026-12-12 they were the
        // launch five earlier and the capture five later, and lost there.
        let relaxed = Constraints::parse(
            "create_clock -name bus -period 10 clk\nset_input_delay -clock bus 12 rd\n\
             set_max_delay 15 -from rd\nset_max_delay 15 -to q\n",
            file,
            &mut diags,
        );
        assert!(!diags.has_errors());
        let (eased, _) = place_timing(
            &design,
            top,
            &netlist,
            &relaxed,
            DelayModel::Legacy,
            SpeedGrade::Three,
        );
        assert!((timing.launch[2] - eased.launch[2]).abs() < 1e-9);
        assert!((timing.capture[4] - eased.capture[4]).abs() < 1e-9);
        assert!(
            (eased.max_from[2] - 15.0).abs() < 1e-9,
            "{:?}",
            eased.max_from
        );
        assert!((eased.max_to[4] - 15.0).abs() < 1e-9, "{:?}", eased.max_to);
        assert!(
            eased.max_from[3].is_nan() && eased.max_to[3].is_nan(),
            "`data` is untouched"
        );
        assert!(timing.max_from.is_empty() && timing.max_to.is_empty());
        // `rd`'s path to `q.d` is checked against the delay from `rd`, which
        // stands over the one to `q`; `data`'s to `q.ce`, from a pad given
        // none, against the one to `q`.
        let checks = crate::fpga::place::endpoint_checks(&netlist, &eased, &[]);
        let required = |pin: usize| -> Vec<f64> {
            checks
                .iter()
                .filter(|c| c.pin == pin)
                .map(|c| c.required)
                .collect()
        };
        assert_eq!(required(6), vec![15.0], "{checks:?}");
        assert_eq!(required(7), vec![15.0], "{checks:?}");
        let tighter = Constraints::parse(
            "create_clock -name bus -period 10 clk\nset_input_delay -clock bus 12 rd\n\
             set_max_delay 4 -from rd\nset_max_delay 15 -to q\nset_max_delay 7 -from nothing\n\
             set_max_delay 7 -from data\n",
            file,
            &mut diags,
        );
        let (tight, _) = place_timing(
            &design,
            top,
            &netlist,
            &tighter,
            DelayModel::Legacy,
            SpeedGrade::Three,
        );
        let checks = crate::fpga::place::endpoint_checks(&netlist, &tight, &[]);
        let of = |pin: usize| -> Vec<f64> {
            checks
                .iter()
                .filter(|c| c.pin == pin)
                .map(|c| c.required)
                .collect()
        };
        assert_eq!(of(6), vec![4.0], "{checks:?}");
        assert_eq!(of(7), vec![15.0], "{checks:?}");
        // And the two that change nothing are said: an end no cell answers
        // to, and a pad in no one clock's domain.
        let unapplied = unapplied_exceptions(&netlist, &tighter, &tight);
        let said: Vec<&str> = unapplied.iter().map(|u| u.message.as_str()).collect();
        assert_eq!(said.len(), 2, "{said:?}");
        assert!(
            said[0].contains("`set_max_delay -from nothing` names no cell"),
            "{said:?}"
        );
        assert!(
            said[1].contains("`set_max_delay -from data` names 1 cell(s) or pad(s), none in one"),
            "{said:?}"
        );

        // Under the fitted model `data`, which no constraint names, is not
        // timed at all, as Vivado's timer times no pad without a delay on
        // it; `rd` and the clock's own pad are timed as before.
        let (fitted, _) = place_timing(
            &design,
            top,
            &netlist,
            &constraints,
            DelayModel::Vivado,
            SpeedGrade::Three,
        );
        assert_eq!(fitted.domain[3], PathDomain::Untimed);
        assert_eq!(fitted.domain[2], PathDomain::Clock(0));
        assert_eq!(fitted.domain[0], PathDomain::Clock(0));
    }

    /// **An output delay holds its pad to be settled that long before the
    /// clock's edge, as the device outside sees it.** A clock pad through a
    /// global buffer clocks `r` on its rising edge and `n` on its falling
    /// one. `r` drives the pads `stp` (a delay of 5 ns), `dat` (5 ns, a pad
    /// that is read as well, by `c`), `half` (1 ns before the falling edge)
    /// and `free` (no delay); `n` drives `back` (2 ns).
    ///
    /// A held pad's capture is the output buffer, the delay and the clock's
    /// way in, so `stp`'s path is checked at the register's launch plus that
    /// against the period of 10, and said by [`output_delay_checks`] as an
    /// arrival of the way in, the launch and the buffer against 10 − 5.
    /// `half` is in the falling edge's domain, made for it, and has the 5 ns
    /// the clock is high less its delay; `back`, from the falling edge to the
    /// rising one, the same. What `dat` carries in is not put in the clock's
    /// domain by its output delay: untimed under the fitted model, in every
    /// domain under the legacy one, as before. `free` is as it was. A delay
    /// against a clock nothing is on, and one naming no pad, are each said.
    ///
    /// Would catch the clock's way in or the buffer left out of the capture
    /// or counted twice, the delay taken on the wrong side, a pad's input
    /// side timed by its output delay, `-clock_fall` held to the whole
    /// period, a pad with no delay timed, and an unapplied delay going
    /// quiet. Would not catch [`CLOCK_INSERTION`] or [`OUTPUT_BUFFER`] being
    /// the wrong number for a part or a pad's standard, which only a part
    /// says, nor anything about hold, which nothing here checks.
    #[test]
    fn an_output_delay_holds_its_pad_before_its_clocks_edge() {
        let pin = |instance: usize, role: &str, output: bool, signal: usize| NetPin {
            instance,
            port: role.to_uppercase(),
            bit: 0,
            role: role.to_owned(),
            output,
            signal: Some(signal),
            constant: None,
        };
        let instance =
            |i: usize, name: &str, kind: &str, primitive: &str, pins: Vec<usize>| Instance {
                cell: CellId::from_index(i),
                name: name.to_owned(),
                primitive: primitive.to_owned(),
                kind: kind.to_owned(),
                pins,
                pin: None,
            };
        // Signals: 0 the clock pad, 1 the buffered clock, 2 `r`, 3 `n`,
        // 4 what `dat` reads.
        let pins = vec![
            pin(0, "din", true, 0),   // 0
            pin(1, "i", false, 0),    // 1
            pin(1, "o", true, 1),     // 2
            pin(2, "clk", false, 1),  // 3
            pin(2, "q", true, 2),     // 4
            pin(3, "clk", false, 1),  // 5
            pin(3, "q", true, 3),     // 6
            pin(4, "dout", false, 2), // 7: stp
            pin(5, "dout", false, 2), // 8: dat
            pin(5, "oe", false, 2),   // 9
            pin(5, "din", true, 4),   // 10
            pin(6, "clk", false, 1),  // 11
            pin(6, "d", false, 4),    // 12: c
            pin(7, "dout", false, 2), // 13: half
            pin(8, "dout", false, 2), // 14: free
            pin(9, "dout", false, 3), // 15: back
        ];
        let signal = |name: &str, driver: usize, sinks: Vec<usize>| Signal {
            name: name.to_owned(),
            driver: Some(driver),
            sinks,
        };
        let netlist = Netlist {
            instances: vec![
                instance(0, "clk$io0", "io", "", vec![0]),
                instance(1, "clk$gbuf", "gb", "", vec![1, 2]),
                instance(2, "r", "ff", "FDRE", vec![3, 4]),
                instance(3, "n", "ff", "FDRE_1", vec![5, 6]),
                instance(4, "stp$io0", "io", "", vec![7]),
                instance(5, "dat$io0", "io", "", vec![8, 9, 10]),
                instance(6, "c", "ff", "FDRE", vec![11, 12]),
                instance(7, "half$io0", "io", "", vec![13]),
                instance(8, "free$io0", "io", "", vec![14]),
                instance(9, "back$io0", "io", "", vec![15]),
            ],
            signals: vec![
                signal("clk", 0, vec![1]),
                signal("clk$gb", 2, vec![3, 5, 11]),
                signal("r", 4, vec![7, 8, 9, 13, 14]),
                signal("n", 6, vec![15]),
                signal("dat", 10, vec![12]),
            ],
            pins,
            off_fabric: Vec::new(),
            sterilises: Vec::new(),
            gate_inverted: Vec::new(),
        };
        let mut map = crate::source::SourceMap::new();
        let file = map.add("t.rcf", "").unwrap();
        let mut diags = crate::diag::Diagnostics::new();
        let constraints = Constraints::parse(
            "create_clock -name bus -period 10 clk\n\
             set_output_delay -clock bus -max 9 stp\n\
             set_output_delay -clock bus -max 5 stp dat\n\
             set_output_delay -clock bus -clock_fall 1 half\n\
             set_output_delay -clock bus 2 back\n\
             set_output_delay -clock other 2 stp\n\
             set_output_delay -clock bus 2 nothing\n",
            file,
            &mut diags,
        );
        assert!(!diags.has_errors());
        let mut design = Design::new();
        let top = design.add_module(crate::ir::Module::new(
            "t",
            crate::source::Span::new(file, 0, 0),
        ));
        let (timing, names) = place_timing(
            &design,
            top,
            &netlist,
            &constraints,
            DelayModel::Legacy,
            SpeedGrade::Three,
        );
        assert_eq!(
            names,
            vec!["bus".to_owned(), format!("bus{FALLING_EDGE}")],
            "the falling edge's domain is `n`'s, and `half`'s"
        );
        // The later of two delays on `stp` stands.
        let held = OUTPUT_BUFFER + 5.0 + CLOCK_INSERTION;
        assert!((timing.capture[4] - held).abs() < 1e-9);
        assert!((timing.capture[5] - held).abs() < 1e-9);
        assert!((timing.capture[7] - (OUTPUT_BUFFER + 1.0 + CLOCK_INSERTION)).abs() < 1e-9);
        assert!((timing.capture[8] - OUTPUT_BUFFER).abs() < 1e-9, "`free`");
        assert_eq!(timing.output_delay_of(4), Some(5.0));
        assert_eq!(timing.output_delay_of(7), Some(1.0));
        assert_eq!(timing.output_delay_of(8), None);
        assert_eq!(timing.output_delay_of(0), None, "the clock's own pad");
        assert_eq!(timing.domain[4], PathDomain::Clock(0));
        assert_eq!(timing.domain[7], PathDomain::Clock(1));
        assert_eq!(timing.domain[9], PathDomain::Clock(0));
        assert_eq!(timing.domain[8], PathDomain::Every, "the legacy model's");
        // What `dat` carries in is where it was.
        assert_eq!(timing.domain[5], PathDomain::Clock(0));
        assert_eq!(timing.pin_domain[10], Some(PathDomain::Every));
        assert_eq!(timing.pin_domain[8], None);

        let checks = crate::fpga::place::endpoint_checks(&netlist, &timing, &[]);
        let of = |pin: usize| -> Vec<(usize, f64, f64)> {
            checks
                .iter()
                .filter(|c| c.pin == pin)
                .map(|c| (c.launch, c.at, c.required))
                .collect()
        };
        let close = |got: &[(usize, f64, f64)], want: &[(usize, f64, f64)]| {
            got.len() == want.len()
                && got.iter().zip(want).all(|(g, w)| {
                    g.0 == w.0 && (g.1 - w.1).abs() < 1e-9 && (g.2 - w.2).abs() < 1e-9
                })
        };
        assert!(close(&of(7), &[(0, FF_LAUNCH + held, 10.0)]), "{:?}", of(7));
        assert!(close(&of(9), &[(0, FF_LAUNCH + held, 10.0)]), "{:?}", of(9));
        // From the rising edge to the falling one, and back: half the period.
        let half = FF_LAUNCH + OUTPUT_BUFFER + 1.0 + CLOCK_INSERTION;
        assert!(close(&of(13), &[(0, half, 5.0)]), "{:?}", of(13));
        let back = FF_LAUNCH + OUTPUT_BUFFER + 2.0 + CLOCK_INSERTION;
        assert!(close(&of(15), &[(1, back, 5.0)]), "{:?}", of(15));

        // The same as the constraint is written.
        let said = output_delay_checks(
            &netlist,
            &timing,
            &[],
            DelayModel::Legacy,
            SpeedGrade::Three,
        );
        assert_eq!(said.len(), 5, "{said:?}");
        let stp = said.iter().find(|c| c.pad == "stp$io0").unwrap();
        assert_eq!((stp.launch, stp.capture, stp.role.as_str()), (0, 0, "dout"));
        assert!((stp.clock_ns - CLOCK_INSERTION).abs() < 1e-9);
        assert!((stp.data_ns - FF_LAUNCH).abs() < 1e-9);
        assert!((stp.buffer_ns - OUTPUT_BUFFER).abs() < 1e-9);
        assert!((stp.required_ns - 5.0).abs() < 1e-9);
        let arrival = CLOCK_INSERTION + FF_LAUNCH + OUTPUT_BUFFER;
        assert!((stp.arrival_ns() - arrival).abs() < 1e-9);
        assert!((stp.slack_ns() - (5.0 - arrival)).abs() < 1e-9);
        let half = said.iter().find(|c| c.pad == "half$io0").unwrap();
        assert_eq!((half.launch, half.capture), (0, 1));
        assert!((half.required_ns - 4.0).abs() < 1e-9);
        assert!((half.arrival_ns() - arrival).abs() < 1e-9);

        let unapplied = unapplied_output_delays(&netlist, &constraints, &timing, &names);
        assert_eq!(unapplied.len(), 2, "{unapplied:?}");
        assert!(
            unapplied[0].contains("`set_output_delay -clock other stp` is not applied"),
            "{unapplied:?}"
        );
        assert!(
            unapplied[1].contains("`set_output_delay -clock bus nothing` names no pad"),
            "{unapplied:?}"
        );
        assert!(output_delay_clocks(&netlist, &timing).is_empty());

        // Under the fitted model the capture carries the clock's margin as
        // every capture does, a pad with no delay is not timed at all, and
        // what `dat` carries in is not either.
        let (fitted, _) = place_timing(
            &design,
            top,
            &netlist,
            &constraints,
            DelayModel::Vivado,
            SpeedGrade::Three,
        );
        let f = &VIVADO;
        let held = f.output_buffer + 5.0 + f.clock_insertion + f.clock_margin;
        assert!((fitted.capture[4] - held).abs() < 1e-9);
        assert_eq!(fitted.domain[8], PathDomain::Untimed);
        assert_eq!(fitted.pin_domain[10], Some(PathDomain::Untimed));
        let checks = crate::fpga::place::endpoint_checks(&netlist, &fitted, &[]);
        assert!(
            checks.iter().all(|c| c.pin != 12 && c.pin != 14),
            "{checks:?}"
        );
        assert_eq!(
            checks.iter().filter(|c| c.pin == 8 || c.pin == 9).count(),
            2
        );
        let said = output_delay_checks(
            &netlist,
            &fitted,
            &[],
            DelayModel::Vivado,
            SpeedGrade::Three,
        );
        let stp = said.iter().find(|c| c.pad == "stp$io0").unwrap();
        assert!((stp.clock_ns - (f.clock_insertion + f.clock_margin)).abs() < 1e-9);
        assert!((stp.data_ns - f.ff_launch).abs() < 1e-9, "{stp:?}");

        // A clock no global buffer drives is not the clock the figure is
        // of, and a pad behind it says so.
        let mut bare = netlist.clone();
        for clock_pin in [3, 5, 11] {
            bare.pins[clock_pin].signal = Some(0);
        }
        bare.signals[0].sinks = vec![1, 3, 5, 11];
        bare.signals[1].sinks.clear();
        let (timing, _) = place_timing(
            &design,
            top,
            &bare,
            &constraints,
            DelayModel::Legacy,
            SpeedGrade::Three,
        );
        let remarks = output_delay_clocks(&bare, &timing);
        assert_eq!(remarks.len(), 1, "{remarks:?}");
        assert!(
            remarks[0].starts_with("4 pad(s) an output delay holds are driven by registers whose clock no global buffer drives"),
            "{remarks:?}"
        );
    }

    /// **An exception naming both ends is applied to the paths between
    /// them and to no others.** A clock pad through a global buffer clocks
    /// `r` on its rising edge and `f` on its falling one; both drive a
    /// lookup table that drives the pad `stp`, held by an output delay of
    /// 2 ns of a 20 ns clock, and `r` drives the register `c` as well. The
    /// pad has two checks: from `r` against the period, and from `f`
    /// against the 10 ns between the edges.
    ///
    /// With `set_false_path -from f -to stp` the pad is timed from `r`
    /// alone. With `set_multicycle_path 2 -from f -to stp` the path from `f`
    /// has the 10 ns and a period more, the following edge. With
    /// `set_max_delay 7 -from f -to stp` it has 7 ns. With
    /// `set_multicycle_path 3 -from r`, by its start alone, both of `r`'s
    /// ends have three periods and `f`'s path is as it was. A false path
    /// from `f` to `c`, which no path of `f` reaches, changes nothing; one
    /// whose start names nothing is said to change nothing. Of a false path
    /// and a maximum delay on the same paths the false path stands.
    ///
    /// Until 2026-12-13 none of these forms was applied. Would catch an
    /// exception reaching the paths from the other start or to the other
    /// end, a multicycle path counted in periods without the relation, a
    /// false path that relaxes without removing, and the ranking. Would not
    /// catch an exception that should name a pin of a cell and not the
    /// cell: every start pin of a cell is one start here.
    #[test]
    fn an_exception_naming_both_ends_is_applied_to_the_paths_between_them() {
        let pin = |instance: usize, role: &str, output: bool, signal: usize| NetPin {
            instance,
            port: role.to_uppercase(),
            bit: 0,
            role: role.to_owned(),
            output,
            signal: Some(signal),
            constant: None,
        };
        let instance =
            |i: usize, name: &str, kind: &str, primitive: &str, pins: Vec<usize>| Instance {
                cell: CellId::from_index(i),
                name: name.to_owned(),
                primitive: primitive.to_owned(),
                kind: kind.to_owned(),
                pins,
                pin: None,
            };
        // Signals: 0 the clock pad, 1 the buffered clock, 2 `r`, 3 `f`,
        // 4 the table's output.
        let pins = vec![
            pin(0, "din", true, 0),   // 0
            pin(1, "i", false, 0),    // 1
            pin(1, "o", true, 1),     // 2
            pin(2, "clk", false, 1),  // 3
            pin(2, "q", true, 2),     // 4
            pin(3, "clk", false, 1),  // 5
            pin(3, "q", true, 3),     // 6
            pin(4, "i0", false, 2),   // 7
            pin(4, "i1", false, 3),   // 8
            pin(4, "o", true, 4),     // 9
            pin(5, "dout", false, 4), // 10: stp
            pin(6, "clk", false, 1),  // 11
            pin(6, "d", false, 2),    // 12: c
        ];
        let signal = |name: &str, driver: usize, sinks: Vec<usize>| Signal {
            name: name.to_owned(),
            driver: Some(driver),
            sinks,
        };
        let netlist = Netlist {
            instances: vec![
                instance(0, "clk$io0", "io", "", vec![0]),
                instance(1, "clk$gbuf", "gb", "", vec![1, 2]),
                instance(2, "r", "ff", "FDRE", vec![3, 4]),
                instance(3, "f", "ff", "FDRE_1", vec![5, 6]),
                instance(4, "gate", "lut", "LUT2", vec![7, 8, 9]),
                instance(5, "stp$io0", "io", "", vec![10]),
                instance(6, "c", "ff", "FDRE", vec![11, 12]),
            ],
            signals: vec![
                signal("clk", 0, vec![1]),
                signal("clk$gb", 2, vec![3, 5, 11]),
                signal("r", 4, vec![7, 12]),
                signal("f", 6, vec![8]),
                signal("gated", 9, vec![10]),
            ],
            pins,
            off_fabric: Vec::new(),
            sterilises: Vec::new(),
            gate_inverted: Vec::new(),
        };
        let mut map = crate::source::SourceMap::new();
        let file = map.add("t.rcf", "").unwrap();
        let mut design = Design::new();
        let top = design.add_module(crate::ir::Module::new(
            "t",
            crate::source::Span::new(file, 0, 0),
        ));
        // Each check as (endpoint pin, launching domain, required).
        let checks = |more: &str| -> (Vec<(usize, usize, f64)>, Vec<String>, PlaceTiming) {
            let mut diags = crate::diag::Diagnostics::new();
            let text = format!(
                "create_clock -name bus -period 20 clk\n\
                 set_output_delay -clock bus 2 stp\n{more}"
            );
            let constraints = Constraints::parse(&text, file, &mut diags);
            assert!(!diags.has_errors());
            let (timing, names) = place_timing(
                &design,
                top,
                &netlist,
                &constraints,
                DelayModel::Legacy,
                SpeedGrade::Three,
            );
            assert_eq!(names, vec!["bus".to_owned(), format!("bus{FALLING_EDGE}")]);
            let mut found: Vec<(usize, usize, f64)> =
                crate::fpga::place::endpoint_checks(&netlist, &timing, &[])
                    .iter()
                    .map(|c| (c.pin, c.launch, c.required))
                    .collect();
            found.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
            let said = unapplied_exceptions(&netlist, &constraints, &timing)
                .into_iter()
                .map(|u| u.message)
                .collect();
            (found, said, timing)
        };
        let same = |got: &[(usize, usize, f64)], want: &[(usize, usize, f64)]| {
            got.len() == want.len()
                && got
                    .iter()
                    .zip(want)
                    .all(|(g, w)| g.0 == w.0 && g.1 == w.1 && (g.2 - w.2).abs() < 1e-9)
        };
        let plain = [(10, 0, 20.0), (10, 1, 10.0), (12, 0, 20.0)];
        let (found, said, timing) = checks("");
        assert!(same(&found, &plain), "{found:?}");
        assert!(said.is_empty() && timing.between.is_empty(), "{said:?}");
        // The pad is late from the falling edge, by the estimate.
        let late = |timing: &PlaceTiming| -> Vec<usize> {
            crate::fpga::place::endpoint_checks(&netlist, timing, &[])
                .iter()
                .filter(|c| c.at > c.required)
                .map(|c| c.launch)
                .collect()
        };
        assert_eq!(late(&timing), vec![1]);

        let (found, said, timing) = checks("set_false_path -from f -to stp\n");
        assert!(same(&found, &[(10, 0, 20.0), (12, 0, 20.0)]), "{found:?}");
        assert!(said.is_empty(), "{said:?}");
        assert!(late(&timing).is_empty());
        assert_eq!(timing.between.of_path(3, 5), (true, None, None));
        assert_eq!(timing.between.of_path(2, 5), (false, None, None));

        let (found, _, timing) = checks("set_multicycle_path 2 -setup -from f -to stp\n");
        assert!(
            same(&found, &[(10, 0, 20.0), (10, 1, 30.0), (12, 0, 20.0)]),
            "{found:?}"
        );
        assert!(late(&timing).is_empty());

        let (found, _, _) = checks("set_max_delay 7 -from f -to stp\n");
        assert!(
            same(&found, &[(10, 0, 20.0), (10, 1, 7.0), (12, 0, 20.0)]),
            "{found:?}"
        );

        let (found, said, _) = checks("set_multicycle_path 3 -setup -from r\n");
        assert!(
            same(&found, &[(10, 0, 60.0), (10, 1, 10.0), (12, 0, 60.0)]),
            "{found:?}"
        );
        assert!(said.is_empty(), "{said:?}");

        let (found, said, _) = checks(
            "set_false_path -from f -to c\nset_false_path -from nothing -to stp\n\
             set_false_path -from f -to nowhere\n",
        );
        assert!(same(&found, &plain), "{found:?}");
        assert_eq!(said.len(), 2, "{said:?}");
        assert!(
            said[0].contains(
                "`set_false_path -from f -to nowhere` changes nothing: its `-to` names no cell"
            ) || said[1].contains(
                "`set_false_path -from f -to nowhere` changes nothing: its `-to` names no cell"
            ),
            "{said:?}"
        );
        assert!(
            said.iter().any(|m| m.contains(
                "`set_false_path -from nothing -to stp` changes nothing: its `-from` names no cell"
            )),
            "{said:?}"
        );

        let (found, _, _) =
            checks("set_max_delay 7 -from f -to stp\nset_false_path -from f -to stp\n");
        assert!(same(&found, &[(10, 0, 20.0), (12, 0, 20.0)]), "{found:?}");

        // The one-ended forms are as they were, beside one with both ends.
        let (found, _, _) =
            checks("set_multicycle_path 2 -setup -to c\nset_false_path -from f -to stp\n");
        assert!(same(&found, &[(10, 0, 20.0), (12, 0, 40.0)]), "{found:?}");
    }

    /// **A clock's falling edge is a domain of its own, half a period from
    /// the rising one.** A clock pad through a global buffer clocks `a` and
    /// `p` on its rising edge (`FDRE`) and `n` on its falling one (`FDRE_1`),
    /// `a` to `n` to `p`. `n` is in `bus (falling edge)`, related to `bus`
    /// at 5 ns of the 10 each way, so `n.d` and `p.d` are each checked
    /// against 5 ns and nothing against 10; with a waveform that falls 3 ns
    /// after it rises, 3 ns to the falling edge and 7 back. A maximum delay
    /// from `n` is what `p.d` is checked against instead. A latch on the
    /// same clock stays in the rising domain.
    ///
    /// Until 2026-12-12 all three registers were in `bus` and both paths had
    /// 10 ns. Would catch the falling register left in the rising domain,
    /// the relation missing either way or not the waveform's, an exception
    /// between clocks reaching between the edges, and a latch moved. Would
    /// not catch the edge being wrong about the cell (`FDRE_1` is the flow's
    /// own name for a falling-edge flip-flop, checked on the bitstream's
    /// `CLKINV` elsewhere), nor a part.
    #[test]
    fn a_falling_edge_register_is_in_its_clocks_falling_domain() {
        let pin = |instance: usize, role: &str, output: bool, signal: usize| NetPin {
            instance,
            port: role.to_uppercase(),
            bit: 0,
            role: role.to_owned(),
            output,
            signal: Some(signal),
            constant: None,
        };
        let instance =
            |i: usize, name: &str, kind: &str, primitive: &str, pins: Vec<usize>| Instance {
                cell: CellId::from_index(i),
                name: name.to_owned(),
                primitive: primitive.to_owned(),
                kind: kind.to_owned(),
                pins,
                pin: None,
            };
        // Signals: 0 the clock pad, 1 the buffered clock, 2 `a`, 3 `n`,
        // 4 `p`.
        let pins = vec![
            pin(0, "din", true, 0),
            pin(1, "i", false, 0),
            pin(1, "o", true, 1),
            pin(2, "clk", false, 1),
            pin(2, "d", false, 4),
            pin(2, "q", true, 2),
            pin(3, "clk", false, 1),
            pin(3, "d", false, 2),
            pin(3, "q", true, 3),
            pin(4, "clk", false, 1),
            pin(4, "d", false, 3),
            pin(4, "q", true, 4),
            pin(5, "clk", false, 1),
            pin(5, "d", false, 4),
        ];
        let signal = |name: &str, driver: usize, sinks: Vec<usize>| Signal {
            name: name.to_owned(),
            driver: Some(driver),
            sinks,
        };
        let netlist = Netlist {
            instances: vec![
                instance(0, "clk$io0", "io", "IBUF", vec![0]),
                instance(1, "clk$gbuf", "gb", "BUFG", vec![1, 2]),
                instance(2, "a", "ff", "FDRE", vec![3, 4, 5]),
                instance(3, "n", "ff", "FDRE_1", vec![6, 7, 8]),
                instance(4, "p", "ff", "FDRE", vec![9, 10, 11]),
                instance(5, "l", "latch", "LDCE", vec![12, 13]),
            ],
            signals: vec![
                signal("clk", 0, vec![1]),
                signal("clk$gb", 2, vec![3, 6, 9, 12]),
                signal("a", 5, vec![7]),
                signal("n", 8, vec![10]),
                signal("p", 11, vec![4, 13]),
            ],
            pins,
            off_fabric: Vec::new(),
            sterilises: Vec::new(),
            gate_inverted: Vec::new(),
        };
        let mut map = crate::source::SourceMap::new();
        let file = map.add("t.rcf", "").unwrap();
        let mut design = Design::new();
        let top = design.add_module(crate::ir::Module::new(
            "t",
            crate::source::Span::new(file, 0, 0),
        ));
        let timed = |text: &str| {
            let mut diags = crate::diag::Diagnostics::new();
            let constraints = Constraints::parse(text, file, &mut diags);
            assert!(!diags.has_errors(), "{text}");
            place_timing(
                &design,
                top,
                &netlist,
                &constraints,
                DelayModel::Vivado,
                SpeedGrade::Three,
            )
        };
        let relations = |timing: &PlaceTiming| -> Vec<(usize, usize, f64)> {
            let mut all: Vec<(usize, usize, f64)> = timing
                .related
                .iter()
                .map(|r| (r.launch, r.capture, r.setup))
                .collect();
            all.sort_by(|a, b| a.partial_cmp(b).unwrap());
            all
        };
        let required = |timing: &PlaceTiming, pin: usize| -> Vec<(usize, f64)> {
            crate::fpga::place::endpoint_checks(&netlist, timing, &[])
                .iter()
                .filter(|c| c.pin == pin)
                .map(|c| (c.launch, c.required))
                .collect()
        };

        let (timing, names) = timed("create_clock -name bus -period 10 clk\n");
        assert_eq!(names, vec!["bus".to_owned(), format!("bus{FALLING_EDGE}")]);
        assert_eq!(timing.periods, vec![10.0, 10.0]);
        assert_eq!(timing.domain[2], PathDomain::Clock(0));
        assert_eq!(timing.domain[3], PathDomain::Clock(1));
        assert_eq!(timing.domain[4], PathDomain::Clock(0));
        assert_eq!(timing.domain[5], PathDomain::Clock(0), "a latch is left");
        assert_eq!(relations(&timing), vec![(0, 1, 5.0), (1, 0, 5.0)]);
        assert_eq!(timing.other_edge, vec![Some(1), Some(0)]);
        assert!(timing.edges_of_one_clock(0, 1) && timing.edges_of_one_clock(1, 0));
        // `n.d` from the rising edge, `p.d` from the falling one, each
        // against half the period and against nothing else; `a.d`, from `p`
        // on its own edge, against the whole of it.
        assert_eq!(required(&timing, 7), vec![(0, 5.0)]);
        assert_eq!(required(&timing, 10), vec![(1, 5.0)]);
        assert_eq!(required(&timing, 4), vec![(0, 10.0)]);

        // A clock high for 3 ns of its 10.
        let (uneven, _) = timed("create_clock -name bus -period 10 -waveform 0,3 clk\n");
        assert_eq!(relations(&uneven), vec![(0, 1, 3.0), (1, 0, 7.0)]);
        assert_eq!(required(&uneven, 7), vec![(0, 3.0)]);
        assert_eq!(required(&uneven, 10), vec![(1, 7.0)]);

        // A maximum delay from `n` stands in the relation's place, and one
        // to `n` likewise.
        let (maxed, _) = timed(
            "create_clock -name bus -period 10 clk\nset_max_delay 4 -from n\n\
             set_max_delay 2.5 -to n\n",
        );
        assert_eq!(required(&maxed, 10), vec![(1, 4.0)]);
        assert_eq!(required(&maxed, 7), vec![(0, 2.5)]);
        assert_eq!(required(&maxed, 4), vec![(0, 10.0)]);

        // An exception between clocks naming the one clock at both ends is
        // not about its two edges.
        let (excepted, _) = timed(
            "create_clock -name bus -period 10 clk\n\
             set_false_path -from_clock bus -to_clock bus\n",
        );
        assert_eq!(relations(&excepted), vec![(0, 1, 5.0), (1, 0, 5.0)]);
        assert!(excepted.excepted.is_empty());
    }

    /// **What a buffer choosing between two clocks drives is timed at the
    /// faster.** Two pads with clocks of 10 and 4 ns into a `BUFGMUX`'s
    /// first and second inputs, and a flip-flop on its output: the
    /// flip-flop is in the 4 ns clock's domain. Followed through the first
    /// input alone it was in the 10 ns one; on the Husky Plus the logic
    /// analyser's clock was the second input of the buffer clocking its
    /// FIFO, and the FIFO's write was timed in no domain. Would catch the
    /// second input ignored, or the slower clock taken; would not catch a
    /// mux whose select is a constant (a `set_case_analysis`), which this
    /// does not read and Vivado would.
    #[test]
    fn a_clock_multiplexers_output_is_timed_at_its_faster_clock() {
        let pin = |instance: usize, role: &str, output: bool, signal: usize| NetPin {
            instance,
            port: role.to_uppercase(),
            bit: 0,
            role: role.to_owned(),
            output,
            signal: Some(signal),
            constant: None,
        };
        let instance = |i: usize, name: &str, kind: &str, pins: Vec<usize>| Instance {
            cell: CellId::from_index(i),
            name: name.to_owned(),
            primitive: String::new(),
            kind: kind.to_owned(),
            pins,
            pin: None,
        };
        // Signals: 0 `slow`, 1 `fast`, 2 the multiplexed clock, 3 `d`.
        let pins = vec![
            pin(0, "din", true, 0),
            pin(1, "din", true, 1),
            pin(2, "i", false, 0),
            pin(2, "i1", false, 1),
            pin(2, "o", true, 2),
            pin(3, "din", true, 3),
            pin(4, "clk", false, 2),
            pin(4, "d", false, 3),
        ];
        let signal = |name: &str, driver: usize, sinks: Vec<usize>| Signal {
            name: name.to_owned(),
            driver: Some(driver),
            sinks,
        };
        let netlist = Netlist {
            instances: vec![
                instance(0, "slow$io0", "io", vec![0]),
                instance(1, "fast$io0", "io", vec![1]),
                instance(2, "mux", "gb", vec![2, 3, 4]),
                instance(3, "d$io0", "io", vec![5]),
                instance(4, "q", "ff", vec![6, 7]),
            ],
            signals: vec![
                signal("slow", 0, vec![2]),
                signal("fast", 1, vec![3]),
                signal("muxed", 4, vec![6]),
                signal("d", 5, vec![7]),
            ],
            pins,
            off_fabric: Vec::new(),
            sterilises: Vec::new(),
            gate_inverted: Vec::new(),
        };
        let mut map = crate::source::SourceMap::new();
        let file = map.add("t.rcf", "").unwrap();
        let mut diags = crate::diag::Diagnostics::new();
        let constraints = Constraints::parse(
            "create_clock -name slow -period 10 slow\ncreate_clock -name fast -period 4 fast\n",
            file,
            &mut diags,
        );
        assert!(!diags.has_errors());
        let mut design = Design::new();
        let top = design.add_module(crate::ir::Module::new(
            "t",
            crate::source::Span::new(file, 0, 0),
        ));
        let (timing, names) = place_timing(
            &design,
            top,
            &netlist,
            &constraints,
            DelayModel::Legacy,
            SpeedGrade::Three,
        );
        let PathDomain::Clock(d) = timing.domain[4] else {
            panic!("the flip-flop is in no domain: {:?}", timing.domain[4]);
        };
        assert_eq!(names[d], "fast");
        assert!((timing.periods[d] - 4.0).abs() < 1e-9);
    }

    /// **A clock manager's register port is timed on its `DCLK`.** An MMCM
    /// whose `CLKIN2` and `CLKINSEL` are tied off, reference clock `ref`,
    /// register clock `bus`, written by a flip-flop on `bus` and read back
    /// by another. The MMCM is in `bus`'s domain, its address an endpoint
    /// and its data out a launch at the block RAM's figure, its fine phase
    /// shift's enable an endpoint and its done a launch, and its clock
    /// output no path at all. Its clock used to be the first pin named for
    /// one, `CLKIN2`, which carries nothing, so the whole port was
    /// untimed. Would catch the domain taken from another pin again, or a
    /// clock output timed as data; would not catch the stand-in figures
    /// being wrong for the part, which DS181 has and this does not.
    #[test]
    fn a_clock_managers_register_port_is_timed_on_its_dclk() {
        let pin = |instance: usize, role: &str, output: bool, signal: Option<usize>| NetPin {
            instance,
            port: role.to_uppercase(),
            bit: 0,
            role: role.to_owned(),
            output,
            signal,
            constant: None,
        };
        let instance = |i: usize, name: &str, kind: &str, pins: Vec<usize>| Instance {
            cell: CellId::from_index(i),
            name: name.to_owned(),
            primitive: String::new(),
            kind: kind.to_owned(),
            pins,
            pin: None,
        };
        // Signals: 0 `ref`, 1 `bus`, 2 the address, 3 the data out, 4 the
        // clock out.
        let pins = vec![
            pin(0, "din", true, Some(0)),
            pin(1, "din", true, Some(1)),
            pin(2, "clkin2", false, None),
            pin(2, "clkinsel", false, None),
            pin(2, "ref", false, Some(0)),
            pin(2, "dclk", false, Some(1)),
            pin(2, "daddr", false, Some(2)),
            pin(2, "do", true, Some(3)),
            pin(2, "out0", true, Some(4)),
            pin(2, "psen", false, Some(2)),
            pin(2, "psdone", true, Some(5)),
            pin(3, "clk", false, Some(1)),
            pin(3, "q", true, Some(2)),
            pin(4, "clk", false, Some(1)),
            pin(4, "d", false, Some(3)),
        ];
        let signal = |name: &str, driver: usize, sinks: Vec<usize>| Signal {
            name: name.to_owned(),
            driver: Some(driver),
            sinks,
        };
        let netlist = Netlist {
            instances: vec![
                instance(0, "ref$io0", "io", vec![0]),
                instance(1, "bus$io0", "io", vec![1]),
                instance(2, "mmcm", "mmcm", vec![2, 3, 4, 5, 6, 7, 8, 9, 10]),
                instance(3, "addr", "ff", vec![11, 12]),
                instance(4, "back", "ff", vec![13, 14]),
            ],
            signals: vec![
                signal("ref", 0, vec![4]),
                signal("bus", 1, vec![5, 11, 13]),
                signal("addr", 12, vec![6, 9]),
                signal("do", 7, vec![14]),
                signal("out0", 8, vec![]),
                signal("psdone", 10, vec![]),
            ],
            pins,
            off_fabric: Vec::new(),
            sterilises: Vec::new(),
            gate_inverted: Vec::new(),
        };
        let mut map = crate::source::SourceMap::new();
        let file = map.add("t.rcf", "").unwrap();
        let mut diags = crate::diag::Diagnostics::new();
        let constraints = Constraints::parse(
            "create_clock -name bus -period 10 bus\ncreate_clock -name ref -period 40 ref\n",
            file,
            &mut diags,
        );
        assert!(!diags.has_errors());
        let mut design = Design::new();
        let top = design.add_module(crate::ir::Module::new(
            "t",
            crate::source::Span::new(file, 0, 0),
        ));
        let (timing, names) = place_timing(
            &design,
            top,
            &netlist,
            &constraints,
            DelayModel::Legacy,
            SpeedGrade::Three,
        );
        let bus = names
            .iter()
            .position(|n| n == "bus")
            .expect("bus is a domain");
        assert_eq!(timing.domain[2], PathDomain::Clock(bus));
        assert_eq!(timing.pins[6], PinTiming::End, "the address");
        assert_eq!(timing.pins[7], PinTiming::Start, "the data out");
        assert_eq!(timing.pins[8], PinTiming::Ignored, "the clock out");
        assert_eq!(timing.pins[9], PinTiming::End, "the phase shift's enable");
        assert_eq!(timing.pins[10], PinTiming::Start, "the phase shift's done");
        assert_eq!(timing.pins[4], PinTiming::Ignored, "the reference clock");
        assert!((timing.launch[2] - BRAM_LAUNCH).abs() < 1e-9);
        assert!((timing.capture[2] - BRAM_SETUP).abs() < 1e-9);
    }

    /// **A clock manager's outputs are clocks of their own.** An MMCM
    /// whose reference is the pad `ref`, multiplying by `6.0` (text, as a
    /// black box keeps a real) and dividing `CLKOUT0` by `5.0` and
    /// `CLKOUT1` by 12, clocks one flip-flop from each output, the first
    /// through a global buffer. With `ref` at 10 ns the two are domains of
    /// 10 × 5 ÷ 6 and 10 × 12 ÷ 6 ns, named for the manager's outputs; with
    /// no clock on `ref`, its `CLKIN1_PERIOD` of 5 ns stands in. Would catch
    /// an output left untimed (as every one was), the divider of one
    /// output used for the other, `CLKOUT0`'s fractional divider not read,
    /// the buffer not looked through, or a real given as text read as no
    /// number; would not catch a manager's own clock out of its range,
    /// which the bitstream writer refuses, nor a runtime divider write,
    /// which no static analysis sees.
    #[test]
    fn a_clock_managers_outputs_are_clocks_of_their_own() {
        use crate::ir::{Attrs, Cell, CellKind, Name};
        let pin = |instance: usize, role: &str, output: bool, signal: usize| NetPin {
            instance,
            port: role.to_uppercase(),
            bit: 0,
            role: role.to_owned(),
            output,
            signal: Some(signal),
            constant: None,
        };
        let mut map = crate::source::SourceMap::new();
        let file = map.add("t.rcf", "").unwrap();
        let mut design = Design::new();
        let top = design.add_module(crate::ir::Module::new(
            "t",
            crate::source::Span::new(file, 0, 0),
        ));
        let mut params = Attrs::new();
        params.set("CLKFBOUT_MULT_F", "6.0");
        params.set("CLKOUT0_DIVIDE_F", "5.0");
        params.set("CLKOUT1_DIVIDE", 12i64);
        params.set("CLKIN1_PERIOD", "5.0");
        let mut cells = Vec::new();
        for (name, params) in [("pad", Attrs::new()), ("m", params)] {
            cells.push(design.modules[top].cells.push(Cell {
                name: Name::new(name),
                kind: CellKind::Blackbox(Name::new("MMCME2_ADV")),
                inputs: Vec::new(),
                outputs: Vec::new(),
                params,
                attrs: Attrs::new(),
                span: crate::source::Span::new(file, 0, 0),
            }));
        }
        let instance = |cell: CellId, name: &str, kind: &str, pins: Vec<usize>| Instance {
            cell,
            name: name.to_owned(),
            primitive: String::new(),
            kind: kind.to_owned(),
            pins,
            pin: None,
        };
        // Signals: 0 `ref`, 1 out0, 2 out0 buffered, 3 out1, 4 and 5 data.
        let pins = vec![
            pin(0, "din", true, 0),
            pin(1, "ref", false, 0),
            pin(1, "out0", true, 1),
            pin(1, "out1", true, 3),
            pin(2, "i", false, 1),
            pin(2, "o", true, 2),
            pin(3, "clk", false, 2),
            pin(3, "q", true, 4),
            pin(4, "clk", false, 3),
            pin(4, "q", true, 5),
        ];
        let signal = |name: &str, driver: usize, sinks: Vec<usize>| Signal {
            name: name.to_owned(),
            driver: Some(driver),
            sinks,
        };
        let netlist = Netlist {
            instances: vec![
                instance(cells[0], "ref$io0", "io", vec![0]),
                instance(cells[1], "m", "mmcm", vec![1, 2, 3]),
                instance(cells[0], "bufg", "gb", vec![4, 5]),
                instance(cells[0], "fast", "ff", vec![6, 7]),
                instance(cells[0], "slow", "ff", vec![8, 9]),
            ],
            signals: vec![
                signal("ref", 0, vec![1]),
                signal("m_out0", 2, vec![4]),
                signal("clk0", 5, vec![6]),
                signal("m_out1", 3, vec![8]),
                signal("a", 7, vec![]),
                signal("b", 9, vec![]),
            ],
            pins,
            off_fabric: Vec::new(),
            sterilises: Vec::new(),
            gate_inverted: Vec::new(),
        };
        let period_of = |rcf: &str, instance: usize| -> (String, f64) {
            let mut diags = crate::diag::Diagnostics::new();
            let constraints = Constraints::parse(rcf, file, &mut diags);
            assert!(!diags.has_errors());
            let (timing, names) = place_timing(
                &design,
                top,
                &netlist,
                &constraints,
                DelayModel::Legacy,
                SpeedGrade::Three,
            );
            let PathDomain::Clock(d) = timing.domain[instance] else {
                panic!("{instance} is untimed: {:?}", timing.domain[instance]);
            };
            (names[d].clone(), timing.periods[d])
        };
        let close = |(name, got): (String, f64), want_name: &str, want: f64| {
            assert_eq!(name, want_name);
            assert!((got - want).abs() < 1e-9, "{name}: {got} ns, want {want}");
        };
        let rcf = "create_clock -name ref -period 10 ref\n";
        close(period_of(rcf, 3), "m.out0", 10.0 * 5.0 / 6.0);
        close(period_of(rcf, 4), "m.out1", 10.0 * 12.0 / 6.0);
        close(period_of("", 3), "m.out0", 5.0 * 5.0 / 6.0);

        // A PLL, as `xc7.dev` declares one: its `CLKOUT0` is the role `out`,
        // the name every family's generated clock has, and not `out0`. That
        // role read as no output at all, so logic on a `PLLE2`'s `CLKOUT0`
        // was in no domain (found on the SDRAM controller, which moved to
        // `CLKOUT1` to be timed). Would catch `out` going unread again.
        let mut netlist = netlist;
        netlist.instances[1].kind = "pll".to_owned();
        netlist.pins[2].role = "out".to_owned();
        let pll = design.modules[top].cells.get_mut(cells[1]).unwrap();
        pll.kind = CellKind::Blackbox(Name::new("PLLE2_ADV"));
        pll.params = Attrs::new();
        pll.params.set("CLKFBOUT_MULT", 20i64);
        pll.params.set("CLKOUT0_DIVIDE", 6i64);
        pll.params.set("CLKOUT1_DIVIDE", 5i64);
        let mut diags = crate::diag::Diagnostics::new();
        let constraints =
            Constraints::parse("create_clock -name ref -period 20 ref\n", file, &mut diags);
        let (timing, names) = place_timing(
            &design,
            top,
            &netlist,
            &constraints,
            DelayModel::Legacy,
            SpeedGrade::Three,
        );
        for (instance, want_name, want) in [(3, "m.out", 20.0 * 6.0 / 20.0), (4, "m.out1", 5.0)] {
            let PathDomain::Clock(d) = timing.domain[instance] else {
                panic!("{instance} is untimed: {:?}", timing.domain[instance]);
            };
            close((names[d].clone(), timing.periods[d]), want_name, want);
        }
    }

    /// **Two outputs of one clock manager are related, and nothing else is.**
    /// An MMCM `m` on the pad clock `ref` (10 ns), multiplying by 6 and
    /// dividing `CLKOUT0` by 6 (10 ns, through a global buffer) and `CLKOUT1`
    /// by 12 (20 ns), a second MMCM `n` on the same pad with the same
    /// `CLKOUT0`, and a flip-flop on each and on `ref` itself. `m.out0` and
    /// `m.out1` are related both ways at 10 ns, and no other pair is: not
    /// `n.out0` and `m.out0`, of one period from one pad but through two
    /// managers, whose phases against each other nothing here knows, and
    /// not `ref` and either manager's output, which the manager's
    /// compensation relates in a way this does not model. With `CLKOUT1`
    /// shifted 90 degrees (5 ns of its 20) the relation is 5 ns both ways;
    /// with `CLKOUT0B` in place of `CLKOUT0`, half a period late (5 ns of
    /// 10), 5 ns both ways too, against 10 for the true output; and through a
    /// buffer choosing between `CLKOUT0` and `CLKOUT1`, whose output is either,
    /// no relation is left.
    ///
    /// Would catch two managers' outputs related because they share a pad or
    /// a period, a manager's input related to its outputs, a phase or an
    /// inversion not read, or a clock multiplexer looked through; would not
    /// catch UG472's account of the outputs' common edge being wrong about a
    /// part, which nothing here measured.
    #[test]
    fn outputs_of_one_clock_manager_are_related_and_nothing_else_is() {
        use crate::ir::{Attrs, Cell, CellKind, Name};
        let pin = |instance: usize, role: &str, output: bool, signal: usize| NetPin {
            instance,
            port: role.to_uppercase(),
            bit: 0,
            role: role.to_owned(),
            output,
            signal: Some(signal),
            constant: None,
        };
        let mut map = crate::source::SourceMap::new();
        let file = map.add("t.rcf", "").unwrap();
        let mut design = Design::new();
        let top = design.add_module(crate::ir::Module::new(
            "t",
            crate::source::Span::new(file, 0, 0),
        ));
        let mut params = Attrs::new();
        params.set("CLKFBOUT_MULT_F", "6.0");
        params.set("CLKOUT0_DIVIDE_F", "6.0");
        params.set("CLKOUT1_DIVIDE", 12i64);
        let mut cells = Vec::new();
        for (name, params) in [("pad", Attrs::new()), ("m", params.clone()), ("n", params)] {
            cells.push(design.modules[top].cells.push(Cell {
                name: Name::new(name),
                kind: CellKind::Blackbox(Name::new("MMCME2_ADV")),
                inputs: Vec::new(),
                outputs: Vec::new(),
                params,
                attrs: Attrs::new(),
                span: crate::source::Span::new(file, 0, 0),
            }));
        }
        let instance = |cell: CellId, name: &str, kind: &str, pins: Vec<usize>| Instance {
            cell,
            name: name.to_owned(),
            primitive: String::new(),
            kind: kind.to_owned(),
            pins,
            pin: None,
        };
        // Signals: 0 `ref`, 1 m.out0, 2 it buffered, 3 m.out1, 4 n.out0,
        // 5 to 8 the flip-flops' outputs.
        let pins = vec![
            pin(0, "din", true, 0),
            pin(1, "ref", false, 0),
            pin(1, "out0", true, 1),
            pin(1, "out1", true, 3),
            pin(2, "i", false, 1),
            pin(2, "o", true, 2),
            pin(3, "ref", false, 0),
            pin(3, "out0", true, 4),
            pin(4, "clk", false, 2),
            pin(4, "q", true, 5),
            pin(5, "clk", false, 3),
            pin(5, "q", true, 6),
            pin(6, "clk", false, 4),
            pin(6, "q", true, 7),
            pin(7, "clk", false, 0),
            pin(7, "q", true, 8),
        ];
        let signal = |name: &str, driver: usize, sinks: Vec<usize>| Signal {
            name: name.to_owned(),
            driver: Some(driver),
            sinks,
        };
        let netlist = Netlist {
            instances: vec![
                instance(cells[0], "ref$io0", "io", vec![0]),
                instance(cells[1], "m", "mmcm", vec![1, 2, 3]),
                instance(cells[0], "bufg", "gb", vec![4, 5]),
                instance(cells[2], "n", "mmcm", vec![6, 7]),
                instance(cells[0], "on_m0", "ff", vec![8, 9]),
                instance(cells[0], "on_m1", "ff", vec![10, 11]),
                instance(cells[0], "on_n0", "ff", vec![12, 13]),
                instance(cells[0], "on_ref", "ff", vec![14, 15]),
            ],
            signals: vec![
                signal("ref", 0, vec![1, 6, 14]),
                signal("m_out0", 2, vec![4]),
                signal("clk0", 5, vec![8]),
                signal("m_out1", 3, vec![10]),
                signal("n_out0", 7, vec![12]),
                signal("a", 9, vec![]),
                signal("b", 11, vec![]),
                signal("c", 13, vec![]),
                signal("d", 15, vec![]),
            ],
            pins,
            off_fabric: Vec::new(),
            sterilises: Vec::new(),
            gate_inverted: Vec::new(),
        };
        let mut diags = crate::diag::Diagnostics::new();
        let constraints =
            Constraints::parse("create_clock -name ref -period 10 ref\n", file, &mut diags);
        assert!(!diags.has_errors());
        // Each relation as (launch, capture, ns), by the domains' names.
        let related = |design: &Design, netlist: &Netlist| -> Vec<(String, String, f64)> {
            let (timing, names) = place_timing(
                design,
                top,
                netlist,
                &constraints,
                DelayModel::Legacy,
                SpeedGrade::Three,
            );
            assert_eq!(names.len(), 4, "{names:?}");
            let mut out: Vec<(String, String, f64)> = timing
                .related
                .iter()
                .map(|r| (names[r.launch].clone(), names[r.capture].clone(), r.setup))
                .collect();
            out.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
            out
        };
        let expect = |got: Vec<(String, String, f64)>, want: &[(&str, &str, f64)]| {
            assert_eq!(got.len(), want.len(), "{got:?}");
            for (g, w) in got.iter().zip(want) {
                assert!(
                    g.0 == w.0 && g.1 == w.1 && (g.2 - w.2).abs() < 1e-9,
                    "{got:?}, wanted {want:?}"
                );
            }
        };
        expect(
            related(&design, &netlist),
            &[("m.out0", "m.out1", 10.0), ("m.out1", "m.out0", 10.0)],
        );

        let mut shifted = design.clone();
        let m = shifted.modules[top].cells.get_mut(cells[1]).unwrap();
        m.params.set("CLKOUT1_PHASE", "90.0");
        expect(
            related(&shifted, &netlist),
            &[("m.out0", "m.out1", 5.0), ("m.out1", "m.out0", 5.0)],
        );

        let mut inverted = netlist.clone();
        inverted.pins[2].role = "out0b".to_owned();
        expect(
            related(&design, &inverted),
            &[("m.out0b", "m.out1", 5.0), ("m.out1", "m.out0b", 5.0)],
        );

        // A `BUFGMUX` of `CLKOUT0` and `CLKOUT1`: timed as the faster, and
        // related to nothing.
        let mut muxed = netlist.clone();
        let extra = muxed.pins.len();
        muxed.pins.push(pin(2, "i1", false, 3));
        muxed.instances[2].pins.push(extra);
        muxed.signals[3].sinks.push(extra);
        expect(related(&design, &muxed), &[]);
    }

    /// The relations and the excepted pairs of the first design of
    /// `outputs_of_one_clock_manager_are_related_and_nothing_else_is`, a 10
    /// ns `m.out0` and a 20 ns `m.out1` related at 10 ns both ways, under the
    /// exceptions `lines` of a `.rcf`, and a false path from `CLKOUT0` to
    /// `CLKOUT1` of each clock manager cell of `managers`.
    #[allow(clippy::type_complexity, reason = "two short lists of a test")]
    fn excepted_relations(
        lines: &str,
        managers: &[&str],
    ) -> (
        Vec<(String, String, f64)>,
        Vec<(String, String, Option<f64>)>,
    ) {
        use crate::ir::{Attrs, Cell, CellKind, Name};
        let pin = |instance: usize, role: &str, output: bool, signal: usize| NetPin {
            instance,
            port: role.to_uppercase(),
            bit: 0,
            role: role.to_owned(),
            output,
            signal: Some(signal),
            constant: None,
        };
        let mut map = crate::source::SourceMap::new();
        let file = map.add("t.rcf", "").unwrap();
        let span = crate::source::Span::new(file, 0, 0);
        let mut design = Design::new();
        let top = design.add_module(crate::ir::Module::new("t", span));
        let mut params = Attrs::new();
        params.set("CLKFBOUT_MULT_F", "6.0");
        params.set("CLKOUT0_DIVIDE_F", "6.0");
        params.set("CLKOUT1_DIVIDE", 12i64);
        let mut cells = Vec::new();
        for (name, params) in [("pad", Attrs::new()), ("m", params)] {
            cells.push(design.modules[top].cells.push(Cell {
                name: Name::new(name),
                kind: CellKind::Blackbox(Name::new("MMCME2_ADV")),
                inputs: Vec::new(),
                outputs: Vec::new(),
                params,
                attrs: Attrs::new(),
                span,
            }));
        }
        let instance = |cell: CellId, name: &str, kind: &str, pins: Vec<usize>| Instance {
            cell,
            name: name.to_owned(),
            primitive: String::new(),
            kind: kind.to_owned(),
            pins,
            pin: None,
        };
        let signal = |name: &str, driver: usize, sinks: Vec<usize>| Signal {
            name: name.to_owned(),
            driver: Some(driver),
            sinks,
        };
        // The manager is `u.m`, as a library wrapper instantiated as `u`
        // leaves it; a register on each of its two outputs and one on `ref`.
        let netlist = Netlist {
            instances: vec![
                instance(cells[0], "ref$io0", "io", vec![0]),
                instance(cells[1], "u.m", "mmcm", vec![1, 2, 3]),
                instance(cells[0], "on_m0", "ff", vec![4, 5]),
                instance(cells[0], "on_m1", "ff", vec![6, 7]),
                instance(cells[0], "on_ref", "ff", vec![8, 9]),
            ],
            signals: vec![
                signal("ref", 0, vec![1, 8]),
                signal("m_out0", 2, vec![4]),
                signal("m_out1", 3, vec![6]),
                signal("a", 5, vec![]),
                signal("b", 7, vec![]),
                signal("c", 9, vec![]),
            ],
            pins: vec![
                pin(0, "din", true, 0),
                pin(1, "ref", false, 0),
                pin(1, "out0", true, 1),
                pin(1, "out1", true, 2),
                pin(2, "clk", false, 1),
                pin(2, "q", true, 3),
                pin(3, "clk", false, 2),
                pin(3, "q", true, 4),
                pin(4, "clk", false, 0),
                pin(4, "q", true, 5),
            ],
            off_fabric: Vec::new(),
            sterilises: Vec::new(),
            gate_inverted: Vec::new(),
        };
        let mut diags = crate::diag::Diagnostics::new();
        let text = format!("create_clock -name ref -period 10 ref\n{lines}");
        let mut constraints = Constraints::parse(&text, file, &mut diags);
        assert!(!diags.has_errors(), "{text}");
        let output = |cell: &str, pin: &str| ClockName::ManagerOutput {
            cell: cell.to_owned(),
            pin: pin.to_owned(),
        };
        for cell in managers {
            constraints
                .clock_exceptions
                .push(crate::fpga::constraints::ClockException {
                    from: vec![output(cell, "CLKOUT0")],
                    to: vec![output(cell, "CLKOUT1")],
                    kind: ClockExceptionKind::FalsePath,
                    span,
                });
        }
        let (timing, names) = place_timing(
            &design,
            top,
            &netlist,
            &constraints,
            DelayModel::Legacy,
            SpeedGrade::Three,
        );
        let mut sorted = names.clone();
        sorted.sort();
        assert_eq!(sorted, ["ref", "u.m.out0", "u.m.out1"]);
        let mut related: Vec<(String, String, f64)> = timing
            .related
            .iter()
            .map(|r| (names[r.launch].clone(), names[r.capture].clone(), r.setup))
            .collect();
        related.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
        let mut excepted: Vec<(String, String, Option<f64>)> = timing
            .excepted
            .iter()
            .map(|e| (names[e.launch].clone(), names[e.capture].clone(), e.setup))
            .collect();
        excepted.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
        (related, excepted)
    }

    /// **An exception between two outputs of one clock manager changes their
    /// relation, and nothing else.** `u.m.out0` (10 ns) and `u.m.out1` (20
    /// ns) are related at 10 ns both ways. A false path from one to the
    /// other takes that direction's relation out and leaves the other; named
    /// by a glob over the clocks' names, or as the manager's cell and pins,
    /// which is what an XDC's clocks come to (the cell `u` of a manager the
    /// netlist calls `u.m`). A multicycle path of two is a period of the
    /// capturing clock more, 30 ns, or with `-start` of the launching one,
    /// 20; a maximum delay is the relation. A false path wins over the
    /// others whichever is written first, and a maximum delay over a
    /// multicycle path. An exception to or from `ref`, which is related to
    /// neither, changes nothing, and neither does one naming another
    /// manager's cell.
    ///
    /// The paths of a pair with no relation are in no path group
    /// (`place::crossings_into`), which
    /// `place::a_path_between_related_domains_is_timed_against_their_relation`
    /// holds: so this, with that, is the exception reaching the placement's
    /// criticalities, the route's and every report. Would catch an exception
    /// not applied, applied both ways, applied to the wrong pair, the
    /// multicycle's period taken from the wrong clock, and the precedence by
    /// order written. Would not catch a design whose manager the netlist
    /// names in some third way; `tests/fpga_xray_related_clocks.rs` builds a
    /// real `PLLE2_BASE` from an XDC for that.
    #[test]
    fn an_exception_between_a_managers_outputs_changes_their_relation() {
        let (a, b) = ("u.m.out0", "u.m.out1");
        let rel = |x: &str, y: &str, ns: f64| (x.to_owned(), y.to_owned(), ns);
        let exc = |x: &str, y: &str, ns: Option<f64>| (x.to_owned(), y.to_owned(), ns);
        let both = vec![rel(a, b, 10.0), rel(b, a, 10.0)];
        assert_eq!(excepted_relations("", &[]), (both.clone(), vec![]));

        let cut = (vec![rel(b, a, 10.0)], vec![exc(a, b, None)]);
        assert_eq!(
            excepted_relations(
                "set_false_path -from_clock u.m.out0 -to_clock u.m.out1\n",
                &[]
            ),
            cut
        );
        assert_eq!(excepted_relations("", &["u"]), cut);
        assert_eq!(excepted_relations("", &["u.m"]), cut);
        for other in ["u.", "v", "u.mm", "m"] {
            assert_eq!(
                excepted_relations("", &[other]),
                (both.clone(), vec![]),
                "{other}"
            );
        }
        // Every pair, by a glob.
        assert_eq!(
            excepted_relations("set_false_path -from_clock * -to_clock *\n", &[]),
            (vec![], vec![exc(a, b, None), exc(b, a, None)])
        );
        assert_eq!(
            excepted_relations(
                "set_multicycle_path 2 -from_clock *.out0 -to_clock *.out1\n",
                &[]
            ),
            (
                vec![rel(a, b, 30.0), rel(b, a, 10.0)],
                vec![exc(a, b, Some(30.0))]
            )
        );
        assert_eq!(
            excepted_relations(
                "set_multicycle_path 2 -start -from_clock *.out0 -to_clock *.out1\n",
                &[]
            ),
            (
                vec![rel(a, b, 20.0), rel(b, a, 10.0)],
                vec![exc(a, b, Some(20.0))]
            )
        );
        assert_eq!(
            excepted_relations("set_max_delay 7 -from_clock *.out1 -to_clock *.out0\n", &[]),
            (
                vec![rel(a, b, 10.0), rel(b, a, 7.0)],
                vec![exc(b, a, Some(7.0))]
            )
        );
        // By kind, whatever the order written.
        assert_eq!(
            excepted_relations(
                "set_false_path -from_clock *.out0 -to_clock *.out1\n\
                 set_max_delay 7 -from_clock *.out0 -to_clock *.out1\n\
                 set_max_delay 7 -from_clock *.out1 -to_clock *.out0\n\
                 set_multicycle_path 3 -from_clock *.out1 -to_clock *.out0\n",
                &[]
            ),
            (
                vec![rel(b, a, 7.0)],
                vec![exc(a, b, None), exc(b, a, Some(7.0))]
            )
        );
        // `ref` is related to neither output.
        assert_eq!(
            excepted_relations(
                "set_false_path -from_clock ref -to_clock *\n\
                 set_false_path -from_clock * -to_clock ref\n",
                &[]
            ),
            (both, vec![])
        );
    }

    /// **An input delay's arc is Vivado's timer's**, within 1.5 ps, on every
    /// delay asked: `Prop_idelaye2_IDATAIN_DATAOUT` and `_DATAIN_DATAOUT` of the
    /// routed `idelay_sweep`, `idelay_iddr`, `idelay_lvds`, `datain_default`
    /// and `datain_value`, and of probes at 190, 210 and 300 MHz, in
    /// `HIGH_PERFORMANCE_MODE` and with the `CLOCK` pattern
    /// (`(REFCLK_FREQUENCY, HIGH_PERFORMANCE_MODE, SIGNAL_PATTERN, IDELAY_TYPE,
    /// IDELAY_VALUE, DELAY_SRC, ns)`), at grade 1 for the legacy model; and at
    /// grade 3 for the Vivado model, which Vivado said is every one of those
    /// 0.214 ns less (0.264 from `DATAIN`), checked on 22 of them, a few here.
    /// Would catch the tap off by a picosecond, the reference clock or either
    /// mode ignored, a loaded delay timed at no taps, `DATAIN`'s intercept for
    /// `IDATAIN`'s, or one grade's for the other's; would not catch the arc at
    /// another corner, which was not asked, or say that a routed path through
    /// one is Vivado's, which nothing here compares.
    #[test]
    fn an_input_delays_arc_is_vivados_timers() {
        let vivado: [(&str, &str, &str, &str, i64, &str, f64); 36] = [
            ("200.0", "FALSE", "DATA", "FIXED", 0, "IDATAIN", 0.815),
            ("200.0", "FALSE", "DATA", "FIXED", 1, "IDATAIN", 0.911),
            ("200.0", "FALSE", "DATA", "FIXED", 2, "IDATAIN", 1.007),
            ("200.0", "FALSE", "DATA", "FIXED", 3, "IDATAIN", 1.103),
            ("200.0", "FALSE", "DATA", "FIXED", 4, "IDATAIN", 1.199),
            ("200.0", "FALSE", "DATA", "FIXED", 6, "IDATAIN", 1.392),
            ("200.0", "FALSE", "DATA", "FIXED", 8, "IDATAIN", 1.583),
            ("200.0", "FALSE", "DATA", "FIXED", 13, "IDATAIN", 2.062),
            ("200.0", "FALSE", "DATA", "FIXED", 16, "IDATAIN", 2.350),
            ("200.0", "FALSE", "DATA", "FIXED", 31, "IDATAIN", 3.790),
            ("200.0", "FALSE", "DATA", "VARIABLE", 0, "IDATAIN", 0.815),
            ("200.0", "FALSE", "DATA", "VARIABLE", 5, "IDATAIN", 1.295),
            ("200.0", "FALSE", "DATA", "VAR_LOAD", 9, "IDATAIN", 1.679),
            (
                "200.0",
                "FALSE",
                "DATA",
                "VAR_LOAD_PIPE",
                0,
                "IDATAIN",
                0.815,
            ),
            ("200.0", "FALSE", "CLOCK", "FIXED", 0, "IDATAIN", 0.815),
            ("200.0", "FALSE", "CLOCK", "FIXED", 13, "IDATAIN", 1.945),
            ("200.0", "TRUE", "DATA", "FIXED", 0, "IDATAIN", 0.815),
            ("200.0", "TRUE", "DATA", "FIXED", 1, "IDATAIN", 0.905),
            ("200.0", "TRUE", "DATA", "FIXED", 8, "IDATAIN", 1.539),
            ("200.0", "TRUE", "DATA", "FIXED", 13, "IDATAIN", 1.991),
            ("200.0", "TRUE", "DATA", "FIXED", 31, "IDATAIN", 3.620),
            ("200.0", "TRUE", "CLOCK", "FIXED", 13, "IDATAIN", 1.926),
            ("200.0", "TRUE", "CLOCK", "FIXED", 31, "IDATAIN", 3.465),
            ("190.0", "FALSE", "DATA", "FIXED", 8, "IDATAIN", 1.619),
            ("190.0", "FALSE", "DATA", "FIXED", 31, "IDATAIN", 3.931),
            ("190.0", "TRUE", "DATA", "FIXED", 31, "IDATAIN", 3.759),
            ("210.0", "FALSE", "DATA", "FIXED", 0, "IDATAIN", 0.815),
            ("210.0", "FALSE", "DATA", "FIXED", 8, "IDATAIN", 1.549),
            ("210.0", "FALSE", "DATA", "FIXED", 31, "IDATAIN", 3.661),
            ("210.0", "TRUE", "DATA", "FIXED", 31, "IDATAIN", 3.493),
            ("300.0", "FALSE", "DATA", "FIXED", 0, "IDATAIN", 0.815),
            ("300.0", "FALSE", "DATA", "FIXED", 8, "IDATAIN", 1.351),
            ("300.0", "FALSE", "DATA", "FIXED", 31, "IDATAIN", 2.891),
            ("300.0", "TRUE", "DATA", "FIXED", 31, "IDATAIN", 2.736),
            ("200.0", "FALSE", "DATA", "FIXED", 0, "DATAIN", 1.012),
            ("200.0", "FALSE", "DATA", "FIXED", 21, "DATAIN", 3.027),
        ];
        for (reference, fast, pattern, kind, value, source, ns) in vivado {
            let mut params = crate::ir::Attrs::new();
            params.set("REFCLK_FREQUENCY", reference);
            params.set("HIGH_PERFORMANCE_MODE", fast);
            params.set("SIGNAL_PATTERN", pattern);
            params.set("IDELAY_TYPE", kind);
            params.set("IDELAY_VALUE", value);
            params.set("DELAY_SRC", source);
            let ours = idelay_arc(&params, &LEGACY);
            assert!(
                (ours - ns).abs() < 0.0015,
                "{reference} {fast} {pattern} {kind} {value} {source}: {ours:.4} where Vivado \
                 says {ns}"
            );
        }
        // And with nothing said, the defaults: 200 MHz, `DATA`, `IDATAIN`, 0.
        let none = crate::ir::Attrs::new();
        assert!((idelay_arc(&none, &LEGACY) - 0.815).abs() < 1e-9);
        // Grade 3, Vivado's figures for the Vivado model.
        let grade3: [(&str, &str, &str, i64, &str, f64); 7] = [
            ("200.0", "FALSE", "DATA", 0, "IDATAIN", 0.601),
            ("200.0", "FALSE", "DATA", 31, "IDATAIN", 3.576),
            ("200.0", "TRUE", "DATA", 13, "IDATAIN", 1.777),
            ("200.0", "TRUE", "CLOCK", 31, "IDATAIN", 3.251),
            ("300.0", "TRUE", "DATA", 31, "IDATAIN", 2.522),
            ("190.0", "FALSE", "DATA", 8, "IDATAIN", 1.405),
            ("200.0", "FALSE", "DATA", 21, "DATAIN", 2.763),
        ];
        for (reference, fast, pattern, value, source, ns) in grade3 {
            let mut params = crate::ir::Attrs::new();
            params.set("REFCLK_FREQUENCY", reference);
            params.set("HIGH_PERFORMANCE_MODE", fast);
            params.set("SIGNAL_PATTERN", pattern);
            params.set("IDELAY_VALUE", value);
            params.set("DELAY_SRC", source);
            let ours = idelay_arc(&params, &VIVADO);
            assert!(
                (ours - ns).abs() < 0.0015,
                "grade 3 {reference} {fast} {pattern} {value} {source}: {ours:.4} where \
                 Vivado says {ns}"
            );
        }
        // Grades 2 and 1 for the Vivado model, Vivado's arcs at
        // `xc7a100tftg256-2` and `-1` on `idelay_sweep` and `ddly_datain`.
        let graded: [(&Figures, i64, &str, f64); 6] = [
            (&VIVADO_2, 0, "IDATAIN", 0.679),
            (&VIVADO_2, 31, "IDATAIN", 3.654),
            (&VIVADO_2, 0, "DATAIN", 0.969),
            (&VIVADO_1, 0, "IDATAIN", 0.815),
            (&VIVADO_1, 31, "IDATAIN", 3.790),
            (&VIVADO_1, 0, "DATAIN", 1.012),
        ];
        for (f, value, source, ns) in graded {
            let mut params = crate::ir::Attrs::new();
            params.set("IDELAY_VALUE", value);
            params.set("DELAY_SRC", source);
            let ours = idelay_arc(&params, f);
            assert!(
                (ours - ns).abs() < 0.0015,
                "{value} {source}: {ours:.4} where Vivado says {ns}"
            );
        }
    }

    /// **A pad's delay is on the path from its pad**, as Vivado's timer has it:
    /// `IDATAIN` and `DATAOUT` go through it at its arc, a fixed delay of no
    /// clock, so that a register behind it is reached from the pad through the
    /// delay. It was a flip-flop to this analysis, so that the pad's path ended
    /// at the delay and the register's started there, in no domain at all.
    /// Would catch that back; the arc's figure is the test above's.
    #[test]
    fn a_pads_delay_is_on_the_path_from_its_pad() {
        let pin = |instance: usize, role: &str, output: bool, signal: usize| NetPin {
            instance,
            port: role.to_uppercase(),
            bit: 0,
            role: role.to_owned(),
            output,
            signal: Some(signal),
            constant: None,
        };
        let instance = |i: usize, name: &str, kind: &str, pins: Vec<usize>| Instance {
            cell: CellId::from_index(i),
            name: name.to_owned(),
            primitive: String::new(),
            kind: kind.to_owned(),
            pins,
            pin: None,
        };
        // Signals: 0 the pad, 1 the delayed data.
        let pins = vec![
            pin(0, "din", true, 0),
            pin(1, "idatain", false, 0),
            pin(1, "dataout", true, 1),
            pin(2, "d", false, 1),
        ];
        let signal = |name: &str, driver: usize, sinks: Vec<usize>| Signal {
            name: name.to_owned(),
            driver: Some(driver),
            sinks,
        };
        let netlist = Netlist {
            instances: vec![
                instance(0, "p$io0", "io", vec![0]),
                instance(1, "u0", "iodelay", vec![1, 2]),
                instance(2, "q", "ff", vec![3]),
            ],
            signals: vec![signal("p", 0, vec![1]), signal("d", 2, vec![3])],
            pins,
            off_fabric: Vec::new(),
            sterilises: Vec::new(),
            gate_inverted: Vec::new(),
        };
        let mut map = crate::source::SourceMap::new();
        let file = map.add("t.rcf", "").unwrap();
        let mut design = Design::new();
        let top = design.add_module(crate::ir::Module::new(
            "t",
            crate::source::Span::new(file, 0, 0),
        ));
        for (model, arc) in [(DelayModel::Legacy, 0.815), (DelayModel::Vivado, 0.601)] {
            let (timing, _) = place_timing(
                &design,
                top,
                &netlist,
                &Constraints::new(),
                model,
                SpeedGrade::Three,
            );
            assert_eq!(timing.pins[1], PinTiming::Through);
            assert_eq!(timing.pins[2], PinTiming::Through);
            assert!((timing.cell[1] - arc).abs() < 1e-9, "{}", timing.cell[1]);
        }
    }
}
