//! Mapping generic IR cells onto a device's primitives.
//!
//! [`map`] rewrites one module in place so that what a device does in
//! hard logic is expressed as that device's primitives, and everything
//! else is left for the technology mapper. Six things happen, in this
//! order, each of them optional ([`MapOptions`]) and each of them
//! reported ([`MapReport`]):
//!
//! | Step | What it recognises | What it emits |
//! |------|--------------------|---------------|
//! | Block RAM | a [`Memory`] with its `MemRdPort` / `MemWrPort` cells | one block per width x depth slice (per read port, when the block has too few), carrying its slice of the initial contents, plus address decoding and output muxing as cells; or, below the threshold, the memory built out of logic |
//! | DSP | a `Mul`, and a `Mul` feeding an `Add` | one multiplier or multiply-accumulate block |
//! | Carry | an `Add` at least `min_carry_width` bits wide | a chain of carry primitives: one per bit plus an `Xor` pair for each sum on a one-bit element, or one per `width` bits plus one `Xor` per bit for the propagate on a [`WideCarry`] element, which computes its own sums |
//! | IO buffers | every top-level port | one IO primitive per bit, carrying the constraints' `io_standard`, `drive`, `slew` and `pullup`; for a port with a `ddr` clock, one per *two* bits with both edges registered (in the buffer where the family's buffer does it, in a `ddr_in` / `ddr_out` register beside it where it does not); an `iodelay` element where a delay is asked for; and, for an `inout` port a [`CellKind::Tristate`] drives, a **bidirectional** buffer that takes that cell's data and enable over and re-drives the port's net from the pad's input |
//! | PLLs | a clock constraint on a net nothing drives | the device's PLL, its dividers solved by [`super::pll::solve`], fed from the clock constrained on an input port |
//! | Clock buffers | a net driving many flip-flop clock pins | a global buffer, with the clock pins moved onto it |
//!
//! Every primitive becomes a [`CellKind::Blackbox`] named after the
//! device's primitive, with its parameters in [`Cell::params`] and the
//! constraints that produced it in [`Cell::attrs`], so the result is still
//! ordinary IR: it validates, prints as `.rtl`, and emits as Verilog or
//! Yosys JSON like anything else.
//!
//! # Nothing is guessed
//!
//! Each step asks the database for what it needs — a [`BramShape`] whose
//! width modes fit, a [`DspShape`] wide enough, a primitive with the
//! ports the step must connect — and *declines with a note* when the
//! device does not describe it.
//!
//! # DSP blocks, signed and unsigned
//!
//! A [`DspShape`] without `signed` is mapped as it always was: the
//! cell's full operand widths must fit the ports, and the block gets the
//! generic `A_WIDTH` / `B_WIDTH` parameters. A `signed` one (the 7-series
//! `DSP48E1`) is mapped by the operands' *significant* width: the IR's
//! `mul` is one width throughout, so an 8x8 multiply into 16 bits arrives
//! as `resize(a, 16) * resize(b, 16)`, and the extension is looked
//! through. A sign extension of `k` bits fits a port of `N` when
//! `k <= N`, a zero extension when `k < N` (the sign must stay zero), and
//! anything no wider than the port fits as it stands, being congruent
//! modulo its own width — which a result that wide is all that needs. The
//! operands are swapped when only that order fits. Every bit of a result
//! wider than the `p` port is a copy of its sign, because the product of
//! exact operands is exact. The line's `tie` pins and `param`s go on every
//! instance; they are what make a `DSP48E1` multiply at all.
//!
//! A multiply that does not fit one block used to be left in logic with a
//! note, never split, on the reasoning that splitting is a cascade of partial
//! products through `PCIN` with a 17-bit shift, its own correctness problem,
//! and that a wrong wide multiplier would cost more than a large one. That is
//! still the risk and it is now checked rather than avoided: `dsp_split` cuts
//! one as Vivado does, and `tests/fpga_dsp.rs` holds it to the arithmetic.
//!
//! # The memory fallback
//!
//! A memory that fits no block RAM is not left as a memory: a
//! place-and-route tool takes primitives only, so it is *built out of
//! logic* here, and which logic comes from the device file. A family
//! that declares a distributed RAM primitive with a usable port map (the
//! ECP5's `TRELLIS_DPR16X4`) gets one per bank, with its shape read off
//! that port map rather than written in Rust; a family that declares
//! none (iCE40) gets one flip-flop per bit, a write enable decoded per
//! word and a multiplexer per read port. Several read ports mean several
//! copies of a distributed RAM, which has one; one array of flip-flops
//! serves them all.
//!
//! The cases the fallback cannot take are *named* rather than
//! approximated: initial contents flip-flops cannot be preloaded with, a
//! write that is not clocked, write ports on different clocks, and a
//! memory over [`MapOptions::max_logic_bits`], where "it does not fit
//! this part" is the useful answer. [`BramFallback`] says which of these
//! happened and what was built.
//!
//! # Block RAM wiring and contents
//!
//! How a mode puts a word on the pins and in the contents is the
//! database's [`BramModeLayout`], not Rust: the data pins a narrow mode
//! uses (the iCE40 spreads 512x8 over pins 0, 2, .., 14), where the word
//! address starts on the address port and what the pins below it are
//! tied to (the ECP5 addresses in units of its narrowest mode, so its
//! 18-bit mode starts at pin 4, with the write byte enables tied high),
//! and where each bit of each word sits in the rows the initialisation
//! parameters hold.
//!
//! A memory with initial contents ([`Memory::init`]) gets them in every
//! block: each block the width and depth slices it holds, every copy of
//! a duplicated memory the same, `x` and `z` bits and words past the
//! end of the contents as 0. When the database cannot say where they go
//! — a primitive without the `init` flag, no `init_params`, a mode
//! without a layout — the memory is still mapped and the loss is a
//! warning ([`NO_BRAM_INIT`]), never a silence: the netlist's blocks
//! start blank, and a ROM in them would read zeros on the device.
//!
//! # Vivado's arrangement
//!
//! With [`MapOptions::vivado_memories`], on a part that has a `RAMB36E1`
//! and a `RAMB18E1`, a memory is laid out as Vivado 2026.1 lays it out,
//! read off its own netlists (`vivado_columns`): the blocks side by side
//! at the depth that covers the memory, `RAMB36E1`s and a `RAMB18E1` for
//! what they leave, each column its own shape and mode, and simple dual
//! port at 512 words. That is the one place the paragraphs above do not
//! hold: those modes have parity bits, whose contents the database's
//! layouts do not describe, so their contents are laid out by rule
//! (`linear_contents`), the rule the database's layouts agree with
//! wherever they say. `docs/fpga-vivado-parity.md`, "Memories as Vivado
//! arranges them", has the measurements.
//!
//! Deeper than 32,768 words a bit is two `RAMB36E1`s cascaded
//! (`RAM_EXTENSION_<x>`, the lower block's `CASCADEOUT<x>` on the upper's
//! `CASCADEIN<x>`); a single port of 512 words or fewer, wider than one of
//! the block's ports, is split over both (`vivado_split_port`); a single port
//! in distributed RAM is a single-port primitive a bit
//! (`vivado_single_lutram_words`); a register loaded bit for bit from reads on
//! no clock makes them reads on its clock (`Mapper::clock_registered_reads`);
//! and a small memory under a tight clock is distributed RAM
//! (`Mapper::lutram_by_clock`), each as Vivado builds it: "Deeper than a
//! block, and single ports, as Vivado builds them" there.
//!
//! [`Memory::init`]: crate::ir::Memory::init
//! [`BramModeLayout`]: super::device::BramModeLayout
//!
//! [`Memory`]: crate::ir::Memory
//! [`DspShape`]: super::device::DspShape
//! [`Cell::params`]: crate::ir::Cell::params
//! [`Cell::attrs`]: crate::ir::Cell::attrs

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt::Write as _;

use super::arch::FastMap;
use super::constraints::{Constraints, IoAttrs};
use super::device::{
    BelKind, BelRole, BramInitLayout, BramInitParams, BramModeLayout, BramShape, Device, DspShape,
    OperandCarry, PllFeedback, PllShape, WideCarry,
};
use super::pll::PllSolution;
use crate::diag::{Diagnostic, Diagnostics};
use crate::ir::expr::operands;
use crate::ir::{
    Assign, AttrValue, Attrs, Bit, Cell, CellId, CellKind, Const, Design, Expr, ExprId, ExprKind,
    Lvalue, MemoryId, Module, ModuleId, Name, Net, NetId, NetKind, PortDir, Type, UnaryOp,
    infer_type,
};
use crate::source::Span;

/// Diagnostic code for a memory that could not become a block RAM.
pub const NO_BLOCK_RAM: &str = "F0300";
/// Diagnostic code for a clock that could not get a global buffer.
pub const NO_GLOBAL_BUFFER: &str = "F0301";
/// Diagnostic code for an IO buffer Reticle could not wire completely.
pub const PARTIAL_IO: &str = "F0302";
/// Diagnostic code for a clock constraint no PLL of the device can meet.
pub const NO_PLL: &str = "F0303";
/// Diagnostic code for an IO register or delay the device cannot build.
pub const NO_IO_REGISTER: &str = "F0304";
/// Diagnostic code for a memory whose initial contents the block RAMs it
/// was mapped to cannot hold.
pub const NO_BRAM_INIT: &str = "F0305";

/// Which mapping steps run, and the thresholds they use.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MapOptions {
    /// Map memories onto block RAMs.
    pub infer_block_ram: bool,
    /// Memories smaller than this many bits stay in logic, unless
    /// `ram_style = "block"` says otherwise.
    pub min_bram_bits: u64,
    /// A memory of more than this many bits is not built out of logic
    /// when it misses a block RAM: it is left as a memory and reported,
    /// since some thousands of flip-flops are almost never what the
    /// designer meant and the honest answer is that the design does not
    /// fit the part. Built of the device's distributed RAM, each block
    /// counts as one bit does: a 7-series `RAM64X1D` holds 64 of them in
    /// two lookup tables, so the count is of what would be built, not of
    /// what is stored.
    pub max_logic_bits: u64,
    /// Map memories as Vivado 2026.1 maps them on a 7-series part: to block
    /// RAM from [`VIVADO_MIN_BRAM_BITS`] by its count
    /// (`Mapper::vivado_bram_bits`), arranged as Vivado arranges them
    /// (`vivado_columns`), a read and a write at one address sharing a port
    /// (`Mapper::pair_ports`), simple dual port at 512 words, and a register
    /// after a read in the block (`Mapper::output_register`); and below that
    /// to the distributed RAM
    /// shapes it uses (`Mapper::emit_vivado_lutram`), in place of
    /// `min_bram_bits` and the device's first `lutram` shape. Off by default,
    /// and only meaningful for a device that declares those shapes; the
    /// `reticle fpga` command turns it on for the 7 series unless
    /// `--memories legacy` asks for the mapping before.
    pub vivado_memories: bool,
    /// Map multipliers onto DSP blocks.
    pub infer_dsp: bool,
    /// Take the flip-flops around a multiply into its block's registers, on
    /// a block with a clock to give them. `dsp_absorb` says which and why.
    pub dsp_registers: bool,
    /// Keep a multiply smaller than the shape's `smallest` in logic, as
    /// Vivado does. Off, every multiply that fits takes a block, which is what
    /// the tests that prove a narrow block's result exhaustively ask for.
    pub dsp_smallest: bool,
    /// Cut a multiply too wide for one block over several, joined by their
    /// cascade, as Vivado does; off, it stays in logic. `dsp_split` has the
    /// account.
    pub dsp_split: bool,
    /// Take an adder after a multiply into the block's own, as Vivado does.
    /// `dsp_fold` has the account.
    pub dsp_fold: bool,
    /// Insert an IO buffer at every top-level port.
    pub insert_io_buffers: bool,
    /// Instantiate a PLL for a clock constraint on a net nothing drives,
    /// from the clock constrained on an input port.
    pub infer_pll: bool,
    /// Put heavily used clocks on a global buffer.
    pub insert_clock_buffers: bool,
    /// How many flip-flop clock pins a net must drive to earn one.
    pub global_buffer_threshold: usize,
    /// Expand wide adders onto the carry chain.
    pub map_carry: bool,
    /// The narrowest adder worth a carry chain.
    pub min_carry_width: u32,
    /// The narrowest subtraction put on the carry chain, on a family whose
    /// chain is a wide element (`subtract_on_the_chain`); `u32::MAX`, the
    /// default, puts none there.
    ///
    /// **Off because the part disagrees, for a reason not yet found.** On
    /// the ChipWhisperer-Husky Plus, with subtractions of sixteen bits and
    /// more on the chain, test ramps were exact two times in three at 8
    /// bits and 131,070 samples, two in three at 12 bits and 30,000, and
    /// one in three at 12 bits and 131,070, the same counts in five builds
    /// from three placements; the same sources and flow with none on the
    /// chain were exact twelve times in twelve (2026-10-25, 26). Keeping
    /// the subtractions of `fifo_top_husky` off the chain a group at a time
    /// found it: with the subtraction in `last_sample <= sample_counter ==
    /// samples_to_collect-1` alone off it, twelve in twelve, and with the
    /// others off and it on, the same failures.
    ///
    /// **The chain's arithmetic is not what is wrong.** The suspect was
    /// the constant generates of one that subtracting a constant gives
    /// nearly every lane. Measured on the part (2026-10-27): five
    /// subtractions of constants (1, 2, 3, 6, `0x5A5A5`) from the sample
    /// count, on the chain, read back through the register `max_samples`
    /// is read from, were right for 2,098 sample counts each. What the
    /// capture then does wrong is dynamic and not found; one candidate is
    /// a hold race on the comparison, which is a few tables long once the
    /// subtraction is a chain and sixteen when it is not. At four
    /// bits the Husky's route also stopped converging (859 nodes overused
    /// after 98 minutes), its SAD engine's 256 differences being twelve
    /// bits. `tests/fpga_carry.rs` keeps the mapping exercised at a low
    /// threshold.
    pub min_subtract_carry_width: u32,
    /// The narrowest equality compared on the carry chain, on a family
    /// whose chain is a wide element (`compare_on_the_chain`);
    /// `u32::MAX`, the default, puts none there.
    ///
    /// **Off until it is measured to help.** On the Husky Plus at 16 bits
    /// (2026-10-27) the logic analyser's latest path fell from about 9 ns
    /// to 6.5 to 7.1, and test ramps were exact twelve times in twelve
    /// once `xray::legalise_carries` kept the lanes below a read sum. The
    /// ADC domain's latest path rose from about 10.5 ns to 18.6 to 20.2 and
    /// `clk_usb`'s from 16.5 to 17.6 to 22.5, through paired lookup tables
    /// placed across the die, and 220 MHz captures went wrong again; three
    /// builds, one change in each, so not yet a verdict on this alone.
    pub min_compare_carry_width: u32,
    /// The narrowest equality against a sum or a difference compared in
    /// kept three-bit-pair lanes and a tree of their AND
    /// (`compare_in_lanes`); `u32::MAX` puts none there. Sixteen bits by
    /// default.
    ///
    /// **Measured on the Husky Plus** (2026-10-28), at 16 bits against
    /// none, master's sources and seeds 1 to 3 each way: the logic
    /// analyser's latest path 5.6 to 6.0 ns against 7.6 to 8.6 (its
    /// `capture_count == capture_depth - 1` was sixteen tables in a row),
    /// every test ramp exact on all six, and 29, 28 and 26 of NewAE's
    /// tests against 27, 26 and 24. It had been left off because builds
    /// with it read ramps back wrong (2026-10-27), and so then did every
    /// build whatever it changed: the stand-in slow FIFOs' read, since
    /// given two cycles, was what those had in common.
    pub min_compare_lane_width: u32,
    /// The narrowest ordering (`<`, `<=`, `>`, `>=`) compared on the carry
    /// chain, on a family whose chain is a wide element
    /// (`magnitude_on_the_chain`); `u32::MAX`, the default, puts none there
    /// and leaves every one to lookup tables, as it always was.
    ///
    /// Vivado puts them there: two bits of each operand to a lane, the lane's
    /// equality its propagate and its `>` its generate, so that a 32-bit
    /// `a < b` is sixteen lanes and one level of tables in front of four or
    /// five `CARRY4`s, where in tables alone it is a tree several deep.
    /// `reticle fpga` asks for it on the 7 series unless `--synthesis legacy`.
    pub min_magnitude_carry_width: u32,
    /// Take a carry chain's carry in on the first `CARRY4`'s `CYINIT` and
    /// its carry out off the last one's `CO`, where the adder spells them
    /// as lanes of its own: a low bit both operands share (`{x, c} + {y, c}`,
    /// which is how a subtraction's `+ 1` and the shared adders' carry in
    /// are written, when it is a constant) and a top bit both have zero
    /// (`{0, x} + {0, y}`, whose
    /// top sum is the carry out). Off, each is a lane of the chain, which
    /// can be a `CARRY4` of its own: an 8-bit `a > b` was two where Vivado
    /// has one. `reticle fpga` asks for it on the 7 series unless
    /// `--synthesis legacy`.
    pub carry_ends: bool,
    /// Compare on the chain at [`MapOptions::min_compare_carry_width`] any
    /// equality between two signals, as Vivado does, and not only one
    /// against a sum or a difference. Neither ever takes an equality with a
    /// constant there. Off by default; `reticle fpga` asks for it on the 7
    /// series unless `--synthesis legacy`.
    pub compare_any_on_the_chain: bool,
    /// The narrowest ordering against a constant (`a < 1000` and the rest)
    /// compared in kept lanes of a lookup table's inputs each, their `>` and
    /// their equality, and a small tree over the lanes
    /// (`ordering_in_lanes`); `u32::MAX`, the default, leaves every one to
    /// the optimiser and the mapper, as it always was.
    ///
    /// Left to them, a 16-bit `a <= 6` is a chain of ANDs and ORs that the
    /// AND balancing cannot see through, and three tables deep where two
    /// are enough: the Husky Plus analyser's FIFO ends its read clock's
    /// latest path in `rused_next <= PROG_EMPTY` so. `reticle fpga` asks for
    /// it on the 7 series unless `--synthesis legacy`.
    pub min_constant_ordering_lane_width: u32,
    /// How many bit pairs each lane of an equality compared on the chain
    /// takes (`compare_on_the_chain`): three by default, a lookup table's
    /// six inputs, and Vivado's lane. Two leaves the lane's table four
    /// inputs, so that the chain's constant generate can come off that
    /// table's own `O5` (`xray::CarryOptions::generates_on_their_tables`)
    /// rather than off a buffer table in front of it. `reticle fpga` asks for
    /// three on the 7 series, the generate tied on the bypass input
    /// (`xray::CarryOptions::generates_on_the_bypass`), and a caller's fewer
    /// are kept (`flow::VIVADO_COMPARE_LANE_BITS`).
    pub compare_lane_bits: u32,
    /// Leave in lookup tables the adders Vivado leaves there, rather than
    /// every adder of [`MapOptions::min_carry_width`] bits and more on the
    /// chain: `a + 1` to 11 bits, `a + c` of a one-bit `c` to 10, and two
    /// signals to 5 (`vivado_table_width`). Only for the adders the design
    /// wrote; the ones this mapping makes of a subtraction, an ordering or an
    /// equality keep their own widths. Off by default; `reticle fpga` asks for
    /// it on the 7 series unless `--synthesis legacy`.
    pub vivado_adder_widths: bool,
    /// Put a sum of three terms, two adders or subtractions in a row of
    /// which the inner is read by nothing else, on one carry chain through a
    /// carry-save stage, as Vivado does (`ternary_on_the_chain`), rather
    /// than on two chains in a row. Off by default; `reticle fpga` asks for
    /// it on the 7 series unless `--synthesis legacy`.
    pub ternary_adders: bool,
}

impl Default for MapOptions {
    fn default() -> Self {
        MapOptions {
            infer_block_ram: true,
            min_bram_bits: 256,
            max_logic_bits: 4096,
            vivado_memories: false,
            infer_dsp: true,
            dsp_registers: true,
            dsp_smallest: true,
            dsp_split: true,
            dsp_fold: true,
            insert_io_buffers: true,
            infer_pll: true,
            insert_clock_buffers: true,
            global_buffer_threshold: 8,
            map_carry: true,
            min_carry_width: 4,
            min_subtract_carry_width: u32::MAX,
            min_compare_carry_width: u32::MAX,
            min_compare_lane_width: 16,
            min_magnitude_carry_width: u32::MAX,
            carry_ends: false,
            compare_any_on_the_chain: false,
            min_constant_ordering_lane_width: u32::MAX,
            compare_lane_bits: 3,
            vivado_adder_widths: false,
            ternary_adders: false,
        }
    }
}

/// One memory turned into block RAMs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BramMapping {
    /// The memory's name.
    pub memory: String,
    /// The primitive used.
    pub primitive: String,
    /// Width of one element.
    pub data_width: u32,
    /// Number of elements.
    pub depth: u64,
    /// The width mode chosen, as `(data_width, depth)`.
    pub mode: (u32, u32),
    /// How many blocks side by side carry the width.
    pub wide: u32,
    /// How many blocks stacked carry the depth.
    pub deep: u32,
    /// How many copies of the contents there are: one, or one per read
    /// port when the memory wanted more ports than one block has, all
    /// written together from the memory's single write port (or, for a
    /// read-only memory, never written at all).
    pub copies: u32,
    /// The blocks carry the memory's initial contents in their
    /// initialisation parameters. False for a memory without any, and
    /// for one whose contents the blocks could not hold, which is then
    /// reported as a warning ([`NO_BRAM_INIT`]).
    pub initialised: bool,
    /// Columns of other blocks beside the `wide` of `primitive` in `mode`,
    /// as `(primitive, mode, count)`: Vivado's arrangement puts a
    /// `RAMB18E1` beside `RAMB36E1`s for the bits they leave. Empty for a
    /// memory in one mode.
    pub others: Vec<(String, (u32, u32), u32)>,
    /// The first column is in simple dual port, read on one port and
    /// written on the other with a word across both.
    pub simple_dual: bool,
    /// How many reads share a physical port with a write.
    pub pairs: u32,
    /// How many registers after a read the blocks took as their own
    /// output registers.
    pub output_registers: u32,
    /// Each of the `wide` columns is two blocks a row, cascaded as one of
    /// twice the depth (a 7-series `RAMB36E1`'s `RAM_EXTENSION_<x>`), so that
    /// `mode` is each block's and a row holds twice its words.
    pub cascaded: bool,
    /// A single port split over both ports of its blocks, the low bits of a
    /// word on port A and the rest on port B at another address of the same
    /// block, as Vivado builds a single port of 512 words or fewer wider than
    /// one port.
    pub split: bool,
}

impl BramMapping {
    /// Total number of blocks used.
    pub fn blocks(&self) -> u32 {
        let columns = self.wide * self.per_column() + self.others.iter().map(|o| o.2).sum::<u32>();
        columns * self.deep * self.copies
    }

    /// The blocks of one column's row: two in a cascade, one otherwise.
    fn per_column(&self) -> u32 {
        if self.cascaded { 2 } else { 1 }
    }
}

/// What happened to a memory that did not become a block RAM.
///
/// The fallback is *performed*, not only decided: `style` says what the
/// memory was actually built from and `cells` how many of them it took.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BramFallback {
    /// The memory's name.
    pub memory: String,
    /// Why it was not mapped onto a block RAM.
    pub reason: String,
    /// What it was built from instead: `distributed LUT RAM` when the
    /// device declares a usable one, `flip-flops` when it does not,
    /// `logic` for a read-only memory that is nothing but multiplexers,
    /// and `a memory` when even this could not be done, which `reason`
    /// then explains.
    pub style: &'static str,
    /// The primitive the fallback instantiated, when it used one.
    pub primitive: Option<String>,
    /// How many storage elements it built — flip-flops, or distributed
    /// RAM primitives. Zero for a read-only memory and for one that was
    /// left in place.
    pub cells: u32,
    /// True when the memory really was lowered and no `memory` is left
    /// in the netlist. False is what [`super::check_nextpnr_json`]
    /// reports as "it did not become block RAM or logic".
    pub built: bool,
}

/// One multiplier turned into a DSP block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DspMapping {
    /// The name of the cell that was replaced.
    pub cell: String,
    /// The primitive used.
    pub primitive: String,
    /// Width of the first operand.
    pub a_width: u32,
    /// Width of the second operand.
    pub b_width: u32,
    /// Width of the result.
    pub p_width: u32,
    /// True when an adder was folded into the block.
    pub multiply_add: bool,
    /// True when that adder accumulates the block's own output.
    pub accumulate: bool,
}

/// One port given IO buffers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IoMapping {
    /// The port's name.
    pub port: String,
    /// The primitive used.
    pub primitive: String,
    /// How many buffers, one per pin: one per bit, or one per two bits
    /// for a double-data-rate port.
    pub bits: u32,
    /// The pin the constraints assign, if any.
    pub pin: Option<String>,
    /// The IO standard the constraints ask for, if any.
    pub io_standard: Option<String>,
    /// For a double-data-rate port, the clock of its registers and the
    /// primitive that registers both edges: the IO buffer itself on a
    /// family whose buffer does (iCE40 `SB_IO`), a register beside it on
    /// one that does not (ECP5 `IDDRX1F` / `ODDRX1F`).
    pub ddr: Option<(String, String)>,
    /// The delay put between the pin and the fabric, in the device's
    /// steps, and the primitive that provides it.
    pub delay: Option<(u32, String)>,
}

/// One clock net considered for a global buffer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClockMapping {
    /// The net carrying the clock.
    pub net: String,
    /// How many clock pins it drives. A flip-flop counts once per bit it
    /// will become; a clocked memory port and a distributed RAM's write
    /// clock count once each.
    pub fanout: usize,
    /// The buffer inserted, or `None` when the net stayed on local
    /// routing.
    pub primitive: Option<String>,
    /// Why it stayed, when it did.
    pub reason: Option<String>,
}

/// One PLL instantiated because a clock constraint asked for a frequency
/// the input clock does not have.
///
/// Frequencies are whole hertz so that the report compares exactly; the
/// solver's own [`super::pll::PllSolution`] keeps the unrounded values.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PllMapping {
    /// The net the PLL drives: the one the constraint named.
    pub net: String,
    /// The input clock it is generated from.
    pub source: String,
    /// The primitive used.
    pub primitive: String,
    /// The input clock's frequency.
    pub input_hz: u64,
    /// The frequency the constraint asked for.
    pub requested_hz: u64,
    /// The frequency the chosen dividers give.
    pub achieved_hz: u64,
    /// The VCO frequency of that setting.
    pub vco_hz: u64,
    /// Every parameter the setting fixes, with its value.
    pub params: Vec<(String, i64)>,
}

impl PllMapping {
    /// How far the achieved frequency is from the request, in parts per
    /// million; positive when it is above.
    pub fn error_ppm(&self) -> f64 {
        if self.requested_hz == 0 {
            return 0.0;
        }
        let achieved = hz_to_f64(self.achieved_hz);
        let requested = hz_to_f64(self.requested_hz);
        (achieved - requested) / requested * 1e6
    }
}

/// Hertz as a float. Clock frequencies are below 2^53 Hz by nine orders
/// of magnitude, where the conversion is exact.
fn hz_to_f64(hz: u64) -> f64 {
    let high = u32::try_from(hz >> 32).unwrap_or(u32::MAX);
    let low = u32::try_from(hz & 0xFFFF_FFFF).unwrap_or(0);
    f64::from(high) * 4_294_967_296.0 + f64::from(low)
}

/// Megahertz, for a report line.
fn mhz(hz: u64) -> String {
    format!("{:.3} MHz", hz_to_f64(hz) / 1e6)
}

/// One adder expanded onto the carry chain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CarryMapping {
    /// The name of the cell that was replaced.
    pub cell: String,
    /// The primitive used.
    pub primitive: String,
    /// How many bits the adder had.
    pub width: u32,
    /// How many carry primitives the chain uses. On a one-bit element
    /// that is one per bit except the last, whose carry-out nothing
    /// reads; on a [`WideCarry`] element it is one per `width` bits of
    /// it, rounded up, and the lanes left over in the last instance are
    /// tied off.
    pub primitives: u32,
}

/// What [`map`] did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MapReport {
    /// The device the module was mapped for.
    pub device: String,
    /// Memories turned into block RAMs.
    pub block_rams: Vec<BramMapping>,
    /// Memories left in logic.
    pub bram_fallbacks: Vec<BramFallback>,
    /// Multipliers turned into DSP blocks.
    pub dsps: Vec<DspMapping>,
    /// Ports given IO buffers.
    pub io_buffers: Vec<IoMapping>,
    /// Clock nets and what became of them.
    pub clocks: Vec<ClockMapping>,
    /// PLLs instantiated for clock constraints.
    pub plls: Vec<PllMapping>,
    /// Adders expanded onto the carry chain.
    pub carry_chains: Vec<CarryMapping>,
    /// Anything a step declined to do, in the order it was decided.
    pub notes: Vec<String>,
}

impl MapReport {
    /// True when nothing was mapped and nothing was declined.
    pub fn is_empty(&self) -> bool {
        self.block_rams.is_empty()
            && self.bram_fallbacks.is_empty()
            && self.dsps.is_empty()
            && self.io_buffers.is_empty()
            && self.clocks.is_empty()
            && self.plls.is_empty()
            && self.carry_chains.is_empty()
            && self.notes.is_empty()
    }

    /// Renders the report as plain text, one section per step.
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "device: {}", self.device);
        if !self.block_rams.is_empty() || !self.bram_fallbacks.is_empty() {
            out.push_str("block RAM:\n");
            for item in &self.block_rams {
                let _ = write!(
                    out,
                    "  {} ({}x{}) -> {} x {} in {}x{} mode ({} wide, {} deep",
                    item.memory,
                    item.depth,
                    item.data_width,
                    item.wide * item.per_column() * item.deep * item.copies,
                    item.primitive,
                    item.mode.0,
                    item.mode.1,
                    item.wide,
                    item.deep
                );
                for (primitive, mode, count) in &item.others {
                    let _ = write!(
                        out,
                        ", and {} x {primitive} in {}x{} mode beside",
                        count * item.deep * item.copies,
                        mode.0,
                        mode.1
                    );
                }
                if item.cascaded {
                    out.push_str(", each column two blocks cascaded");
                }
                if item.split {
                    out.push_str(", one port split over both");
                }
                if item.simple_dual {
                    out.push_str(", simple dual port");
                }
                if item.pairs > 0 {
                    let _ = write!(out, ", {} read(s) sharing a write's port", item.pairs);
                }
                if item.output_registers > 0 {
                    let _ = write!(
                        out,
                        ", {} output register(s) in the block",
                        item.output_registers
                    );
                }
                if item.copies > 1 {
                    let _ = write!(out, ", {} copies, one per read port", item.copies);
                }
                if item.initialised {
                    out.push_str(", initialised");
                }
                out.push_str(")\n");
            }
            for item in &self.bram_fallbacks {
                let _ = write!(out, "  {} -> {}", item.memory, item.style);
                match (&item.primitive, item.cells) {
                    (Some(primitive), n) => {
                        let _ = write!(out, ", {n} x {primitive}");
                    }
                    (None, n) if n > 0 => {
                        let _ = write!(out, ", {n} flip-flop(s)");
                    }
                    (None, _) => {}
                }
                let _ = writeln!(out, " ({})", item.reason);
            }
        }
        if !self.dsps.is_empty() {
            out.push_str("dsp:\n");
            for item in &self.dsps {
                let shape = if item.accumulate {
                    "multiply-accumulate"
                } else if item.multiply_add {
                    "multiply-add"
                } else {
                    "multiply"
                };
                let _ = writeln!(
                    out,
                    "  {} ({}x{} -> {}) -> {} {}",
                    item.cell, item.a_width, item.b_width, item.p_width, item.primitive, shape
                );
            }
        }
        if !self.carry_chains.is_empty() {
            out.push_str("carry:\n");
            for item in &self.carry_chains {
                let _ = writeln!(
                    out,
                    "  {} ({} bits) -> {} x {}",
                    item.cell, item.width, item.primitives, item.primitive
                );
            }
        }
        if !self.io_buffers.is_empty() {
            out.push_str("io:\n");
            for item in &self.io_buffers {
                let _ = write!(
                    out,
                    "  {} ({} bits) -> {}",
                    item.port, item.bits, item.primitive
                );
                if let Some(pin) = &item.pin {
                    let _ = write!(out, " at pin {pin}");
                }
                if let Some(standard) = &item.io_standard {
                    let _ = write!(out, " as {standard}");
                }
                if let Some((clock, primitive)) = &item.ddr {
                    let _ = write!(out, ", double data rate on {clock} ({primitive})");
                }
                if let Some((steps, primitive)) = &item.delay {
                    let _ = write!(out, ", delayed {steps} step(s) ({primitive})");
                }
                out.push('\n');
            }
        }
        if !self.plls.is_empty() {
            out.push_str("pll:\n");
            for item in &self.plls {
                let params: Vec<String> = item
                    .params
                    .iter()
                    .map(|(key, value)| format!("{key}={value}"))
                    .collect();
                let _ = writeln!(
                    out,
                    "  {} -> {} from {} at {}: {} for {} asked ({:+.1} ppm), vco {}, {}",
                    item.net,
                    item.primitive,
                    item.source,
                    mhz(item.input_hz),
                    mhz(item.achieved_hz),
                    mhz(item.requested_hz),
                    // Rounded first, so that a tiny negative error does
                    // not print as `-0.0`.
                    (item.error_ppm() * 10.0).round() / 10.0 + 0.0,
                    mhz(item.vco_hz),
                    params.join(" ")
                );
            }
        }
        if !self.clocks.is_empty() {
            out.push_str("clocks:\n");
            for item in &self.clocks {
                match (&item.primitive, &item.reason) {
                    (Some(primitive), _) => {
                        let _ = writeln!(
                            out,
                            "  {} ({} clock pins) -> {}",
                            item.net, item.fanout, primitive
                        );
                    }
                    (None, Some(reason)) => {
                        let _ = writeln!(
                            out,
                            "  {} ({} clock pins) -> local routing ({reason})",
                            item.net, item.fanout
                        );
                    }
                    (None, None) => {
                        let _ = writeln!(
                            out,
                            "  {} ({} clock pins) -> local routing",
                            item.net, item.fanout
                        );
                    }
                }
            }
        }
        if !self.notes.is_empty() {
            out.push_str("notes:\n");
            for note in &self.notes {
                let _ = writeln!(out, "  {note}");
            }
        }
        out
    }
}

/// Maps `module` onto `device`, in place.
///
/// `constraints` supplies the IO options carried onto the IO buffers;
/// pass an empty value when there are none. Problems that the user can do
/// something about are reported through `diags`; what was mapped is in the
/// returned [`MapReport`].
pub fn map(
    design: &mut Design,
    module: ModuleId,
    device: &Device,
    constraints: &Constraints,
    options: &MapOptions,
    diags: &mut Diagnostics,
) -> MapReport {
    let mut report = MapReport {
        device: device.name.clone(),
        ..MapReport::default()
    };
    let Some(module) = design.modules.get_mut(module) else {
        return report;
    };
    let mut mapper = Mapper {
        device,
        constraints,
        options,
        report: &mut report,
        diags,
        dsp_blocks: 0,
        names: None,
    };
    if options.infer_block_ram {
        mapper.block_rams(module);
    }
    if options.infer_dsp {
        mapper.dsps(module);
    }
    if options.map_carry {
        mapper.carry_chains(module);
    }
    if options.insert_io_buffers {
        mapper.io_buffers(module);
    }
    if options.infer_pll {
        mapper.clock_generators(module);
    }
    if options.insert_clock_buffers {
        mapper.clock_buffers(module);
    }
    report
}

/// What one block of a sum of products does beyond multiplying, and what building
/// it gives back. See `dsp_fold`.
#[derive(Clone, Debug, Default)]
struct FoldRole {
    /// Its `OPMODE`.
    opmode: Option<u64>,
    /// The block below's `PCOUT`.
    pcin: Option<NetId>,
    /// Make a `PCOUT` for the block above, and say which: `pcout`.
    want_pcout: bool,
    /// What goes on `C`.
    c: Option<ExprId>,
    /// A flip-flop after the product is `M`, not `P`.
    stage_on_m: bool,
    /// The block is one: what it drives is `fold_dsps`' to connect.
    part_of_sum: bool,
    /// The clock its registers have to share with the rest of the sum.
    clock: Option<ExprId>,
    /// The flip-flop after the sum, on the top block.
    sum_register: Option<super::dsp_absorb::SumRegister>,
    /// Its `PCOUT`.
    pcout: Option<NetId>,
    /// Its `P`.
    product: Option<NetId>,
}

/// The state one [`map`] call carries between steps.
struct Mapper<'a> {
    device: &'a Device,
    constraints: &'a Constraints,
    options: &'a MapOptions,
    report: &'a mut MapReport,
    diags: &'a mut Diagnostics,
    /// The blocks the multiplies have taken so far.
    dsp_blocks: usize,
    /// While the adders are put on the carry chain, the module's names,
    /// which every net and cell that adds takes its own from: see [`Names`].
    names: Option<Names>,
}

// --- small IR helpers -------------------------------------------------------
//
// The ones marked `pub(super)` are shared with [`super::techcells`],
// which builds the same kind of cells one step later in the flow.

/// Adds an expression node, typed by the operator rules.
///
/// Every node built here has operands the rules accept; an ill-typed one
/// would be a bug in this module, so it falls back to the first operand's
/// type and lets `ir::validate` report it with a span, exactly as
/// `ModuleBuilder` does.
pub(super) fn expr(module: &mut Module, kind: ExprKind, span: Span) -> ExprId {
    let ty = match infer_type(module, &kind) {
        Ok(ty) => ty,
        Err(_) => operands(&kind)
            .first()
            .and_then(|id| module.exprs.get(*id))
            .map_or(Type::bit(), |e| e.ty.clone()),
    };
    module.add_expr(Expr::new(kind, ty, span))
}

pub(super) fn net_expr(module: &mut Module, net: NetId, span: Span) -> ExprId {
    expr(module, ExprKind::Net(net), span)
}

pub(super) fn const_expr(module: &mut Module, value: Const, span: Span) -> ExprId {
    expr(module, ExprKind::Const(value), span)
}

/// `base[hi:lo]`, or `base` itself when the slice covers everything.
pub(super) fn slice_expr(
    module: &mut Module,
    base: ExprId,
    hi: u32,
    lo: u32,
    span: Span,
) -> ExprId {
    let width = module.exprs.get(base).and_then(|e| e.ty.width());
    if lo == 0 && width == Some(hi + 1) {
        return base;
    }
    expr(module, ExprKind::Slice { base, hi, lo }, span)
}

/// A name no net and no cell of the module uses yet: `base`, or `base$1`,
/// `base$2` and so on until one is free.
///
/// The obvious way to write that is a lookup per candidate, and it is
/// why lowering a memory to logic used to take minutes: the hundreds of
/// cells one memory becomes all ask for the same base, so candidate `k`
/// costs `k` scans of every net and cell, and a module with a dozen
/// small memories spends its afternoon looking up names. One pass
/// collecting the suffixes already spoken for gives the same answer —
/// the *smallest* free suffix, so the names are the ones the old loop
/// produced — for one scan instead of `k` of them.
fn unique_name(module: &Module, base: &str) -> Name {
    let mut base_taken = false;
    let mut taken: HashSet<u32> = HashSet::new();
    {
        let mut note = |name: &str| {
            if name == base {
                base_taken = true;
            } else if let Some(suffix) = name
                .strip_prefix(base)
                .and_then(|rest| rest.strip_prefix('$'))
                .and_then(|digits| digits.parse::<u32>().ok())
            {
                taken.insert(suffix);
            }
        };
        for (_, net) in module.nets.iter() {
            note(net.name.as_str());
        }
        for (_, cell) in module.cells.iter() {
            note(cell.name.as_str());
        }
    }
    if !base_taken {
        return Name::new(base);
    }
    for suffix in 1u32.. {
        if !taken.contains(&suffix) {
            return Name::new(format!("{base}${suffix}"));
        }
    }
    unreachable!("a unique name always exists")
}

/// The names a module's nets and cells use, for a run of additions that
/// would otherwise each read them all: [`Names::fresh`] answers what
/// [`unique_name`] answers, from an index of the names built once.
///
/// It is only right while every name the module gains goes through it and
/// none is removed or renamed, so it lives for one such run:
/// `techcells::map_flip_flops` splitting a design's registers into a
/// primitive a bit, which on the ChipWhisperer-Husky Plus was two names for
/// each of thirty thousand bits, each a scan of every net and cell, and a
/// third of the time before placement (2026-11-09).
pub(super) struct Names {
    /// Every name in use.
    used: FastMap<String, ()>,
    /// Per base, the suffixes of the `base$<n>` names in use: `n` as
    /// [`unique_name`] reads it, everything after the name's last `$`.
    suffixes: FastMap<String, FastMap<u32, ()>>,
}

impl Names {
    /// The names `module` uses now.
    pub(super) fn of(module: &Module) -> Names {
        let mut names = Names {
            used: FastMap::default(),
            suffixes: FastMap::default(),
        };
        for (_, net) in module.nets.iter() {
            names.note(net.name.as_str());
        }
        for (_, cell) in module.cells.iter() {
            names.note(cell.name.as_str());
        }
        names
    }

    /// Files `name` as used.
    fn note(&mut self, name: &str) {
        self.used.insert(name.to_owned(), ());
        // A name is `base$<n>` for one base at most: `n` parses as a `u32`,
        // so it has no `$` in it, and the base is everything before the
        // last one.
        if let Some((base, digits)) = name.rsplit_once('$')
            && let Ok(suffix) = digits.parse::<u32>()
        {
            self.suffixes
                .entry(base.to_owned())
                .or_default()
                .insert(suffix, ());
        }
    }

    /// [`unique_name`]'s answer for `base`, filed as used.
    pub(super) fn fresh(&mut self, base: &str) -> Name {
        let name = if self.used.contains_key(base) {
            let taken = self.suffixes.get(base);
            let suffix = (1u32..)
                .find(|k| !taken.is_some_and(|t| t.contains_key(k)))
                .unwrap_or(u32::MAX);
            format!("{base}${suffix}")
        } else {
            base.to_owned()
        };
        self.note(&name);
        Name::new(name)
    }
}

pub(super) fn add_net(module: &mut Module, base: &str, ty: Type, span: Span) -> NetId {
    let name = unique_name(module, base);
    push_net(module, name, ty, span)
}

/// [`add_net`], with its name from `names`.
pub(super) fn add_net_in(
    module: &mut Module,
    names: &mut Names,
    base: &str,
    ty: Type,
    span: Span,
) -> NetId {
    let name = names.fresh(base);
    push_net(module, name, ty, span)
}

fn push_net(module: &mut Module, name: Name, ty: Type, span: Span) -> NetId {
    module.nets.push(Net {
        name,
        ty,
        kind: NetKind::Wire,
        attrs: Attrs::new(),
        span,
    })
}

pub(super) fn add_cell(
    module: &mut Module,
    base: &str,
    kind: CellKind,
    inputs: Vec<(Name, ExprId)>,
    outputs: Vec<(Name, NetId)>,
    span: Span,
) -> CellId {
    let name = unique_name(module, base);
    push_cell(module, name, kind, inputs, outputs, span)
}

/// [`add_cell`], with its name from `names`.
pub(super) fn add_cell_in(
    module: &mut Module,
    names: &mut Names,
    base: &str,
    kind: CellKind,
    inputs: Vec<(Name, ExprId)>,
    outputs: Vec<(Name, NetId)>,
    span: Span,
) -> CellId {
    let name = names.fresh(base);
    push_cell(module, name, kind, inputs, outputs, span)
}

fn push_cell(
    module: &mut Module,
    name: Name,
    kind: CellKind,
    inputs: Vec<(Name, ExprId)>,
    outputs: Vec<(Name, NetId)>,
    span: Span,
) -> CellId {
    module.cells.push(Cell {
        name,
        kind,
        inputs,
        outputs,
        params: Attrs::new(),
        attrs: Attrs::new(),
        span,
    })
}

pub(super) fn add_assign(module: &mut Module, target: NetId, value: ExprId, span: Span) {
    module.assigns.push(Assign {
        target: Lvalue::Net(target),
        value,
        delay: None,
        attrs: Attrs::new(),
        span,
    });
}

/// `value` on every bit of an `bits`-wide pin; `value` itself when the
/// pin is one bit, which is every family but a byte-enabled block RAM.
fn repeat_bits(module: &mut Module, value: ExprId, bits: u32, span: Span) -> ExprId {
    if bits <= 1 {
        return value;
    }
    let parts = vec![value; usize::try_from(bits).unwrap_or(1)];
    expr(module, ExprKind::Concat(parts), span)
}

/// Number of address bits needed to index `depth` elements.
fn addr_bits(depth: u64) -> u32 {
    if depth <= 1 {
        0
    } else {
        u64::BITS - (depth - 1).leading_zeros()
    }
}

/// `ceil(a / b)` for positive `b`.
fn div_ceil_u32(a: u32, b: u32) -> u32 {
    a.div_ceil(b)
}

/// One multiplier operand as a two's-complement port will see it: the
/// value it was extended from, how many bits of it matter, and whether
/// the extension copied its sign.
#[derive(Clone, Copy, Debug)]
struct SignedOperand {
    /// The expression to connect, before widening to the pin.
    source: ExprId,
    /// The bits of `source` that carry the value.
    bits: u32,
    /// Widen by copying the sign bit rather than with zeros.
    sign_extend: bool,
    /// The port sees the operand's exact integer value. When false it
    /// sees only something congruent to it modulo `2^modulus`.
    exact: bool,
    /// For an inexact operand, the power of two its value is right
    /// modulo; unused when `exact`.
    modulus: u32,
    /// The value, when the operand is a constant: a `32'sd113` is eight bits
    /// on the port, not thirty-two.
    constant: Option<i128>,
}

impl SignedOperand {
    /// `source` widened to a pin of `pin` bits.
    fn widen(&self, module: &mut Module, pin: u32, span: Span) -> ExprId {
        if let Some(value) = self.constant {
            let mask = if pin >= 64 {
                u64::MAX
            } else {
                (1u64 << pin) - 1
            };
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "the low bits of a two's-complement number are what is meant"
            )]
            let bits = (value as u64) & mask;
            return const_expr(module, Const::from_u64(bits, pin), span);
        }
        if expr_width(module, self.source) == pin {
            return self.source;
        }
        // A resize copies the sign only of an operand typed signed, and one
        // taken back through a register need not be.
        let source = if self.sign_extend
            && !module
                .exprs
                .get(self.source)
                .is_some_and(|e| e.ty.is_signed())
        {
            let width = expr_width(module, self.source);
            expr(
                module,
                ExprKind::Resize {
                    expr: self.source,
                    width,
                    signed: true,
                },
                span,
            )
        } else {
            self.source
        };
        expr(
            module,
            ExprKind::Resize {
                expr: source,
                width: pin,
                signed: self.sign_extend,
            },
            span,
        )
    }
}

/// How the two operands of a multiply reach a block that multiplies
/// two's-complement operands, and which goes on which port.
#[derive(Clone, Copy, Debug)]
struct SignedPlan {
    /// What goes on the `a` port.
    a: SignedOperand,
    /// What goes on the `b` port.
    b: SignedOperand,
}

/// The widest adder of operands `a` and `b` that Vivado 2026.1's synthesis
/// leaves in lookup tables (`MapOptions::vivado_adder_widths`). Measured,
/// a registered `a OP b` at each width from 2 to 32 bits (`synth_design -mode
/// out_of_context`, `xc7a100tftg256-3`):
///
/// - `a + 1`: tables to 11 bits, a chain from 12;
/// - `a + c`, `c` one bit (a counter's `r + c` too): tables to 10, a chain
///   from 11;
/// - `a + b`, two signals: tables to 5, a chain from 6.
///
/// Any other constant was not asked, and is taken as two signals.
fn vivado_table_width(module: &Module, a: ExprId, b: ExprId) -> u32 {
    if const_operand(module, a) == Some(1) || const_operand(module, b) == Some(1) {
        11
    } else if one_bit_operand(module, a).is_some() || one_bit_operand(module, b).is_some() {
        10
    } else {
        5
    }
}

/// The one-bit signal operand `e` widens with zeros, when it is one: a zero
/// extension of a bit, or a concatenation of zeros above one. The bit is
/// answered as an expression of one bit; a zero extension's may be a
/// constant, which is how `vivado_table_width` has always read it.
fn one_bit_operand(module: &Module, e: ExprId) -> Option<ExprId> {
    let (inner, bits, signed) = significant_operand(module, e);
    if bits == 1 && !signed && expr_width(module, e) > 1 {
        return Some(inner);
    }
    let Some(ExprKind::Concat(parts)) = module.exprs.get(e).map(|x| &x.kind) else {
        return None;
    };
    let (last, high) = parts.split_last()?;
    (expr_width(module, *last) == 1
        && const_operand(module, *last).is_none()
        && high.iter().all(|p| {
            matches!(
                module.exprs.get(*p).map(|x| &x.kind),
                Some(ExprKind::Const(c)) if c.to_u64() == Some(0)
            )
        }))
    .then_some(*last)
}

/// The narrowest sum of three terms [`MapOptions::ternary_adders`] puts on one
/// chain when a term is one bit or exactly one is subtracted; one bit more
/// when all three are wide and none or two are. Vivado 2026.1's synthesis,
/// asked of registered `a + b + c`, `a - b + c`, `a + b - c`, `a - b - c`,
/// `c - (a + b)`, `c - (a - b)` and `a + (b - c)`, of a one-bit `c` in
/// `a + b + c`, `a - b + c`, `a - b - c` and `a + b - c`, and of a three-bit
/// one in `a - b + c`, at 2 to 20, 24 and 32 bits (`synth_design -mode
/// out_of_context`, `xc7a100tftg256-3`). Measured;
/// docs/fpga-vivado-parity.md, "Three terms on one chain".
const VIVADO_TERNARY_NARROWEST: u32 = 6;

/// The low bit both operands of an adder hold, as the last part of each
/// one's concatenation: one constant, or one signal. Then the sum's low bit
/// is zero and the carry out of it is that bit, which is how a carry in is
/// written as an adder.
///
/// **A constant only, until 2026-11-07.** A signal there goes on the first
/// `CARRY4`'s `CYINIT`, which a slice feeds from its `AX` input, and bit 0's
/// generate takes `AX` too unless it comes from the table's `O5`:
/// `xray::legalise_carries` refused the two on one pin, and the shared
/// adders' carry in (`s ? c - d : a + b`) is such a signal. Vivado puts it
/// there, the generate on `O5`, and `legalise_carries` does that now (its
/// `SharedAx`), or gives the carry in a `CARRY4` of its own below when the
/// two tables do not fit in one.
fn shared_low_bit(module: &Module, a: ExprId, b: ExprId) -> Option<ExprId> {
    let low = |e: ExprId| match module.exprs.get(e).map(|x| &x.kind) {
        Some(ExprKind::Concat(parts)) => parts
            .last()
            .copied()
            .filter(|&p| expr_width(module, p) == 1),
        _ => None,
    };
    let (x, y) = (low(a)?, low(b)?);
    let constant = |e: ExprId| match module.exprs.get(e).map(|x| &x.kind) {
        Some(ExprKind::Const(c)) => c.to_u64(),
        _ => None,
    };
    match (constant(x), constant(y)) {
        (Some(p), Some(q)) if p == q => Some(x),
        (None, None) if same_signal(module, x, y) => Some(x),
        _ => None,
    }
}

/// True when `x` and `y` are one bit of one net, written as a net or a
/// constant part-select of one.
fn same_signal(module: &Module, x: ExprId, y: ExprId) -> bool {
    if x == y {
        return true;
    }
    match (
        module.exprs.get(x).map(|e| &e.kind),
        module.exprs.get(y).map(|e| &e.kind),
    ) {
        (Some(ExprKind::Net(a)), Some(ExprKind::Net(b))) => a == b,
        (
            Some(ExprKind::Slice {
                base: a,
                hi: ah,
                lo: al,
            }),
            Some(ExprKind::Slice {
                base: b,
                hi: bh,
                lo: bl,
            }),
        ) => ah == bh && al == bl && same_signal(module, *a, *b),
        _ => false,
    }
}

/// True when the top bit of `e`, `width` bits wide, is the constant zero: as
/// the first part of a concatenation, the top lane of `{0, x} + {0, y}`, or
/// above the operand a zero extension widened.
fn top_bit_zero(module: &Module, e: ExprId, width: u32) -> bool {
    if expr_width(module, e) != width {
        return false;
    }
    let (_, bits, sign_extended) = significant_operand(module, e);
    if bits < width && !sign_extended {
        return true;
    }
    let Some(ExprKind::Concat(parts)) = module.exprs.get(e).map(|x| &x.kind) else {
        return false;
    };
    parts.first().is_some_and(|&p| {
        expr_width(module, p) == 1
            && matches!(
                module.exprs.get(p).map(|x| &x.kind),
                Some(ExprKind::Const(c)) if c.to_u64() == Some(0)
            )
    })
}

/// The value an operand was widened from.
///
/// A `Mul` cell's operands and result are all one width, so an 8x8
/// multiply into a 16-bit result arrives as a 16x16 one whose operands
/// are `resize(a, u16)` — eight bits of value and eight of zeros. A
/// 25x18 block cannot take sixteen bits on its 18-bit port as they
/// stand, but it can take the eight that matter, and that is what makes
/// a 16x16 into 32 fit one block at all. Only a [`ExprKind::Resize`]
/// that *widens* is looked through; it copies the sign when it asks for
/// a signed result of a signed operand, which is the rule the IR states.
fn significant_operand(module: &Module, e: ExprId) -> (ExprId, u32, bool) {
    let width = expr_width(module, e);
    if let Some(ExprKind::Resize {
        expr: inner,
        width: to,
        signed,
    }) = module.exprs.get(e).map(|x| &x.kind)
    {
        let bits = expr_width(module, *inner);
        if bits < *to {
            let inner_signed = matches!(
                module.exprs.get(*inner).map(|x| &x.ty),
                Some(Type::Bits { signed: true, .. })
            );
            return (*inner, bits, *signed && inner_signed);
        }
    }
    (e, width, false)
}

/// How operand `e` can reach a two's-complement port of `port` bits, or
/// `None` when it cannot without losing a bit the result depends on.
///
/// Exactly, when it is a sign extension of at most `port` bits or a zero
/// extension of fewer than `port` (one bit is needed for the sign that
/// stays zero). Otherwise, when the whole operand is no wider than the
/// port, it goes on as it stands: the port then reads it as a possibly
/// negative number that is still congruent to it modulo `2^width`, and
/// so is the product modulo the operand's own width — which is all a
/// `Mul` whose result is that wide asks for.
fn signed_operand(module: &Module, e: ExprId, port: u32) -> Option<SignedOperand> {
    let width = expr_width(module, e);
    if let Some(value) = const_operand(module, e) {
        let bits = const_width(value);
        if bits <= port {
            return Some(SignedOperand {
                source: e,
                bits,
                sign_extend: true,
                exact: true,
                modulus: 0,
                constant: Some(value),
            });
        }
    }
    let (source, bits, sign_extend) = significant_operand(module, e);
    if (sign_extend && bits <= port) || (!sign_extend && bits < port) {
        return Some(SignedOperand {
            source,
            bits,
            sign_extend,
            exact: true,
            modulus: 0,
            constant: None,
        });
    }
    (width <= port).then_some(SignedOperand {
        source: e,
        bits: width,
        sign_extend: false,
        exact: false,
        modulus: width,
        constant: None,
    })
}

/// The fewest bits that hold `value` with its sign.
fn const_width(value: i128) -> u32 {
    let magnitude = if value < 0 { !value } else { value };
    128 - magnitude.leading_zeros() + 1
}

/// Whether a `result`-bit product of `a` and `b` can come out of `shape`,
/// a block that multiplies two's complement, and how; `a` on the `a`
/// port when that works, otherwise the two swapped.
///
/// The product of two exact operands is exact in `a_width + b_width`
/// bits, so when the `p` port is at least that wide every bit of the
/// result is right, those above the port being copies of its sign. An
/// inexact operand makes the product right only modulo its width, and a
/// `p` port narrower than the full product only modulo `p`; the result
/// must fit under both.
fn signed_plan(
    module: &Module,
    a: ExprId,
    b: ExprId,
    result: u32,
    shape: &DspShape,
) -> Option<SignedPlan> {
    let fits = |x: ExprId, y: ExprId| -> Option<SignedPlan> {
        let a = signed_operand(module, x, shape.a_width)?;
        let b = signed_operand(module, y, shape.b_width)?;
        let mut limit = u32::MAX;
        for op in [a, b] {
            if !op.exact {
                limit = limit.min(op.modulus);
            }
        }
        if shape.a_width + shape.b_width > shape.p_width {
            limit = limit.min(shape.p_width);
        }
        (result <= limit).then_some(SignedPlan { a, b })
    };
    // A constant goes on `b`, and otherwise the wider operand on `a`, the wider
    // port, which is what Vivado does (`k_const` and `t_s6x12` in
    // `testdata/fpga/vivado/dsp/inference.txt`): `b` is only for two that
    // tie, and the design's `a` then stays on `a`.
    let swap = match (const_operand(module, a), const_operand(module, b)) {
        (Some(_), None) => true,
        (None, Some(_)) => false,
        _ => {
            let bits = |e: ExprId| signed_operand(module, e, u32::MAX).map_or(0, |op| op.bits);
            bits(b) > bits(a)
        }
    };
    if swap {
        return fits(b, a).or_else(|| fits(a, b));
    }
    fits(a, b).or_else(|| fits(b, a))
}

/// The value of an operand that is a constant, through a resize.
fn const_operand(module: &Module, e: ExprId) -> Option<i128> {
    let expr = module.exprs.get(e)?;
    match &expr.kind {
        ExprKind::Const(value) => {
            let width = value.width();
            let raw = i128::from(value.to_u64()?);
            let signed = expr.ty.is_signed();
            Some(if signed && width > 0 && raw >> (width - 1) & 1 == 1 {
                raw - (1i128 << width)
            } else {
                raw
            })
        }
        _ => None,
    }
}

/// True when a multiply is large enough to be worth a block, by the widths its
/// operands take on two's-complement ports: both at least the shape's smaller
/// `smallest`, and one at least its larger.
///
/// **Measured** (`testdata/fpga/vivado/dsp/inference.txt`, `t_` lines): Vivado
/// takes `6x12`, `6x18`, `8x12`, `11x11` and leaves `6x10`, `8x10`, `9x9`,
/// `10x10`, `5x18`. Unsigned operands count one wider, for the sign that stays
/// zero, which is what its own `u10x10` taking a block and `u9x9` not says.
/// By a power of two it uses no block, that being wires.
fn worth_a_block(plan: &SignedPlan, shape: &DspShape) -> bool {
    let bits = |op: &SignedOperand| -> Option<u32> {
        if let Some(value) = op.constant {
            if value.unsigned_abs().is_power_of_two() || value == 0 {
                return None;
            }
            return Some(const_width(value));
        }
        Some(op.bits + u32::from(op.exact && !op.sign_extend))
    };
    let (Some(a), Some(b)) = (bits(&plan.a), bits(&plan.b)) else {
        return false;
    };
    a.min(b) >= shape.smallest.0 && a.max(b) >= shape.smallest.1
}

/// The width of an expression, or 1 when it is not a bit vector.
fn expr_width(module: &Module, id: ExprId) -> u32 {
    module.exprs.get(id).and_then(|e| e.ty.width()).unwrap_or(1)
}

/// The width of a net, or 1 when it is not a bit vector.
/// True when a continuous assignment of `module` writes an element of
/// `mem`.
fn assigns_an_element(module: &Module, mem: MemoryId) -> bool {
    fn writes(target: &Lvalue, mem: MemoryId) -> bool {
        match target {
            Lvalue::MemElem { mem: m, .. } | Lvalue::MemPart { mem: m, .. } => *m == mem,
            Lvalue::Concat(parts) => parts.iter().any(|p| writes(p, mem)),
            _ => false,
        }
    }
    module.assigns.iter().any(|a| writes(&a.target, mem))
}

fn net_width(module: &Module, id: NetId) -> u32 {
    module.nets.get(id).and_then(|n| n.ty.width()).unwrap_or(1)
}

/// How many times each net is read, counting every cell input, every
/// continuous assign and every statement.
/// A register whose bits reads on no clock load: the register, its clock,
/// its output, and each read taken with the register's bit each of its bits
/// loads ([`Mapper::clock_registered_reads`]).
type RegisteredReads = (CellId, ExprId, NetId, Vec<(usize, Vec<u32>)>);

/// Whether any expression of `module` but `except` (and what it is made of)
/// reads `net`.
fn net_read_elsewhere(module: &Module, net: NetId, except: ExprId) -> bool {
    let mut roots = Vec::new();
    module.for_each_root_expr(|id| roots.push(id));
    let mut seen = vec![false; module.exprs.len()];
    let mut stack: Vec<ExprId> = roots.into_iter().filter(|r| *r != except).collect();
    while let Some(id) = stack.pop() {
        let Some(slot) = seen.get_mut(id.index()) else {
            continue;
        };
        if std::mem::replace(slot, true) {
            continue;
        }
        let e = &module.exprs[id];
        if e.as_net() == Some(net) {
            return true;
        }
        stack.extend(operands(&e.kind));
    }
    false
}

fn net_use_counts(module: &Module) -> Vec<usize> {
    let mut counts = vec![0usize; module.nets.len()];
    let mut roots = Vec::new();
    module.for_each_root_expr(|id| roots.push(id));
    let mut visits = vec![0u8; module.exprs.len()];
    let mut touched = Vec::new();
    for id in roots {
        count_nets(module, id, &mut counts, &mut visits, &mut touched);
        for t in touched.drain(..) {
            visits[t] = 0;
        }
    }
    counts
}

/// Adds one to `counts` for every read of a net under `id`, **saturating
/// at two**: one is the only count anything asks about.
///
/// An expression is a graph, and a node two operands share is read twice.
/// Counting that by walking every path, as this did, is exponential in the
/// depth of the sharing: on the flattened ChipWhisperer-Husky the DSP step,
/// which asks once per multiplier, ran for over half an hour on 78 MB. A
/// node walked a third time can only add to counts already at two, so
/// each is walked at most twice; `visits` is per root and reset through
/// `touched`.
fn count_nets(
    module: &Module,
    id: ExprId,
    counts: &mut [usize],
    visits: &mut [u8],
    touched: &mut Vec<usize>,
) {
    let mut stack = vec![id];
    while let Some(id) = stack.pop() {
        let Some(node) = module.exprs.get(id) else {
            continue;
        };
        let seen = &mut visits[id.index()];
        if *seen == 0 {
            touched.push(id.index());
        }
        if *seen >= 2 {
            continue;
        }
        *seen += 1;
        if let ExprKind::Net(net) = node.kind {
            if let Some(slot) = counts.get_mut(net.index()) {
                *slot = (*slot + 1).min(2);
            }
            continue;
        }
        stack.extend(operands(&node.kind));
    }
}

impl Mapper<'_> {
    fn note(&mut self, note: impl Into<String>) {
        self.report.notes.push(note.into());
    }

    // --- block RAM ----------------------------------------------------------

    /// Makes a read on no clock whose every bit only a register on a clock
    /// loads, each into a bit of its own, a read on that clock, and those
    /// bits of the register the read's: what the vendor's template for a
    /// memory read wider than it is written (`q[i * 8 +: 8] <= mem[{a, i}]`
    /// in a loop) reaches the mapper as, four reads on no clock and a
    /// register of their bits, which Vivado builds as four reads on the
    /// clock, a copy of the memory each (`memarr/asym_4096x8_r32`: four
    /// `RAMB36E1`). The register must have no enable and no reset and start
    /// at zero, as a block's read does; its other bits stay a register.
    ///
    /// `q <= mem[a]` reads the memory before the edge's writes, as the read
    /// on the clock does, so the two are the same. Only with
    /// [`MapOptions::vivado_memories`].
    fn clock_registered_reads(&mut self, module: &mut Module) {
        use crate::ir::emit::{BitView, SigBit};
        let Ok(view) = BitView::new(module) else {
            return;
        };
        let canonical = |bits: Vec<SigBit>| -> Vec<SigBit> {
            bits.into_iter().map(|b| view.canonical(b)).collect()
        };
        // Each read on no clock, by the bits of its data.
        let mut reads: Vec<(CellId, NetId, Vec<SigBit>)> = Vec::new();
        for (id, cell) in module.cells.iter() {
            if !matches!(cell.kind, CellKind::MemRdPort { clocked: false, .. })
                || cell.input("en").is_some()
            {
                continue;
            }
            let Some(net) = cell.output("data") else {
                continue;
            };
            let Some(span) = module.nets.get(net).map(|n| n.span) else {
                continue;
            };
            let Ok(bits) = view.net_bits(net, span) else {
                continue;
            };
            reads.push((id, net, canonical(bits)));
        }
        if reads.is_empty() {
            return;
        }
        // (register, its clock, its q, and per read taken: the read and the
        // register's bit each of its bits loads)
        let mut plans: Vec<RegisteredReads> = Vec::new();
        for (id, cell) in module.cells.iter() {
            let CellKind::Dff {
                clk_pos: true,
                has_enable: false,
                reset: None,
            } = cell.kind
            else {
                continue;
            };
            let (Some(d), Some(clk), Some(q)) =
                (cell.input("d"), cell.input("clk"), cell.output("q"))
            else {
                continue;
            };
            if !starts_at_zero(module, q) {
                continue;
            }
            let Ok(dbits) = view.expr_bits(d) else {
                continue;
            };
            let dbits = canonical(dbits);
            let mut taken = Vec::new();
            for (index, (_, net, rbits)) in reads.iter().enumerate() {
                let mut at = Vec::with_capacity(rbits.len());
                for bit in rbits {
                    let found: Vec<usize> = dbits
                        .iter()
                        .enumerate()
                        .filter(|(_, b)| *b == bit)
                        .map(|(k, _)| k)
                        .collect();
                    match (bit, found.as_slice()) {
                        (SigBit::Slot(_), [k]) => at.push(u32::try_from(*k).unwrap_or(u32::MAX)),
                        _ => break,
                    }
                }
                if at.len() == rbits.len() && !net_read_elsewhere(module, *net, d) {
                    taken.push((index, at));
                }
            }
            if !taken.is_empty() {
                plans.push((id, clk, q, taken));
            }
        }
        let mut gone: Vec<CellId> = Vec::new();
        for (reg, clk, q, taken) in plans {
            let span = module.cells[reg].span;
            let width = net_width(module, q);
            // Which read bit, if any, each bit of the register is now.
            let mut source: Vec<Option<(NetId, u32)>> = vec![None; width as usize];
            for (index, at) in &taken {
                let (read, net, _) = reads[*index];
                if let CellKind::MemRdPort { clocked, .. } = &mut module.cells[read].kind {
                    *clocked = true;
                }
                module.cells[read].inputs.push((Name::new("clk"), clk));
                for (j, k) in at.iter().enumerate() {
                    if let Some(slot) = source.get_mut(*k as usize) {
                        *slot = Some((net, u32::try_from(j).unwrap_or(0)));
                    }
                }
            }
            // The register keeps the bits no read took.
            let kept: Vec<u32> = (0..width)
                .filter(|k| source[*k as usize].is_none())
                .collect();
            let rest = if kept.is_empty() {
                gone.push(reg);
                None
            } else {
                let name = format!("{}$kept", module.nets[q].name.as_str());
                let net = add_net(
                    module,
                    &name,
                    Type::bits(u32::try_from(kept.len()).unwrap_or(u32::MAX)),
                    span,
                );
                let Some(d) = module.cells[reg].input("d") else {
                    continue;
                };
                let parts: Vec<ExprId> = kept
                    .iter()
                    .rev()
                    .map(|k| slice_expr(module, d, *k, *k, span))
                    .collect();
                let value = if parts.len() == 1 {
                    parts[0]
                } else {
                    expr(module, ExprKind::Concat(parts), span)
                };
                let cell = &mut module.cells[reg];
                for (port, e) in &mut cell.inputs {
                    if port.as_str() == "d" {
                        *e = value;
                    }
                }
                for (port, n) in &mut cell.outputs {
                    if port.as_str() == "q" {
                        *n = net;
                    }
                }
                Some(net)
            };
            let mut next_kept = 0u32;
            let mut parts: Vec<ExprId> = (0..width)
                .map(|k| match source[k as usize] {
                    Some((net, j)) => {
                        let whole = net_expr(module, net, span);
                        slice_expr(module, whole, j, j, span)
                    }
                    None => {
                        let at = next_kept;
                        next_kept += 1;
                        match rest {
                            Some(net) => {
                                let whole = net_expr(module, net, span);
                                slice_expr(module, whole, at, at, span)
                            }
                            None => const_expr(module, Const::zero(1), span),
                        }
                    }
                })
                .collect();
            parts.reverse();
            let value = if parts.len() == 1 {
                parts[0]
            } else {
                expr(module, ExprKind::Concat(parts), span)
            };
            add_assign(module, q, value, span);
            let names = taken.len();
            self.note(format!(
                "register `{}` is loaded from {names} read(s) on no clock, each bit from one: \
                 those reads are on its clock",
                module.nets[q].name.as_str()
            ));
        }
        if !gone.is_empty() {
            module.cells.retain(|id, _| !gone.contains(&id));
        }
    }

    fn block_rams(&mut self, module: &mut Module) {
        if self.options.vivado_memories && self.vivado_block_ram_shapes().is_some() {
            self.clock_registered_reads(module);
        }
        // A memory written part of a word at a time that the block RAM
        // mapper does not take with byte write enables is built as a
        // memory per lane, each mapped as any memory is: the lanes join the
        // queue behind the memories there are.
        let mut queue: std::collections::VecDeque<MemoryId> = module.memories.ids().collect();
        let mut mapped: Vec<CellId> = Vec::new();
        let mut lowered: Vec<MemoryId> = Vec::new();
        while let Some(mem) = queue.pop_front() {
            if assigns_an_element(module, mem) {
                // Neither a block RAM nor the logic fallback builds a
                // continuous `assign w[k] = v`: both read the write
                // ports, and building without it would make every read
                // of that word `x`, silently. Synthesis turns a memory
                // written only that way into wires; one also written
                // through a port is refused here, out loud.
                let memory = &module.memories[mem];
                let (name, span) = (memory.name.as_str().to_owned(), memory.span);
                self.decline_lowering(
                    &name,
                    "a continuous assignment writes an element of it, which neither a block \
                     RAM nor the logic fallback can build",
                    span,
                );
                continue;
            }
            if let Some(used) = self.block_ram(module, mem) {
                mapped.extend(used);
            } else if super::lanes::has_lanes(module, mem) {
                if let Some(split) = self.split_lanes(module, mem) {
                    mapped.extend(split.ports);
                    lowered.push(mem);
                    queue.extend(split.lanes);
                }
            } else if let Some(used) = self.lower_memory(module, mem) {
                mapped.extend(used);
                lowered.push(mem);
            }
        }
        if !mapped.is_empty() {
            module.cells.retain(|id, _| !mapped.contains(&id));
        }
        if !lowered.is_empty() {
            // The memories are gone, so the ids of the ones left move.
            // Every port cell of a lowered memory went with it, so the
            // only references to fix are those of the survivors, wherever
            // they are named: a port, a read expression or an assignment.
            let remap = module.memories.retain(|id, _| !lowered.contains(&id));
            crate::synth::opt::dce::map_memories(module, |old| {
                remap.get(old.index()).copied().flatten().unwrap_or(old)
            });
        }
    }

    /// Builds a memory written part of an element at a time as a memory
    /// per lane ([`super::lanes::split`]), what the block RAM mapper does
    /// not take with byte write enables: each lane is then mapped as any
    /// memory is, the mappers below taking a write port with one enable. A
    /// memory that cannot be split is refused, by name, rather than mapped
    /// with its enables read as one.
    fn split_lanes(&mut self, module: &mut Module, mem: MemoryId) -> Option<super::lanes::Split> {
        let memory = &module.memories[mem];
        let (name, span) = (memory.name.as_str().to_owned(), memory.span);
        // What the block RAM mapper said of the whole memory is said of
        // its lanes instead.
        if let Some(at) = self
            .report
            .bram_fallbacks
            .iter()
            .rposition(|f| f.memory == name && !f.built)
        {
            self.report.bram_fallbacks.remove(at);
        }
        match super::lanes::split(module, mem) {
            Some(split) => {
                self.note(format!(
                    "memory `{name}` is written part of a word at a time: built as {} \
                     memories, a lane each",
                    split.lanes.len()
                ));
                Some(split)
            }
            None => {
                self.decline_lowering(
                    &name,
                    "it is written part of a word at a time and read other than through a \
                     port, which neither a block RAM nor the logic fallback can build",
                    span,
                );
                None
            }
        }
    }

    /// Records what happened to a memory the block RAM mapper declined.
    fn record_fallback(
        &mut self,
        memory: &str,
        style: &'static str,
        primitive: Option<String>,
        cells: u32,
    ) {
        if let Some(entry) = self
            .report
            .bram_fallbacks
            .iter_mut()
            .rev()
            .find(|f| f.memory == memory)
        {
            entry.style = style;
            entry.primitive = primitive;
            entry.cells = cells;
            entry.built = true;
        }
    }

    /// Maps one memory, returning the port cells it replaced.
    fn block_ram(&mut self, module: &mut Module, mem: MemoryId) -> Option<Vec<CellId>> {
        let memory = module.memories.get(mem)?;
        let name = memory.name.as_str().to_owned();
        let span = memory.span;
        let width = memory.elem.width().unwrap_or(0);
        let depth = memory.size;
        let style = memory
            .attrs
            .get("ram_style")
            .and_then(AttrValue::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        let forced = matches!(style.as_str(), "block" | "bram" | "ram_block");
        let refused = matches!(
            style.as_str(),
            "distributed" | "logic" | "registers" | "ff" | "flops"
        );
        let fallback_style = if self.lutram_shape().is_some() {
            "distributed LUT RAM"
        } else {
            "flip-flops"
        };
        let give_up = |this: &mut Self, reason: String, report: bool| {
            if report {
                this.diags.push(
                    Diagnostic::warning(format!(
                        "memory `{name}` does not fit a block RAM of `{}`: {reason}",
                        this.device.name
                    ))
                    .with_code(NO_BLOCK_RAM)
                    .with_span(span)
                    .with_note(format!("it will be built from {fallback_style}")),
                );
            }
            this.report.bram_fallbacks.push(BramFallback {
                memory: name.clone(),
                reason,
                // Filled in by `lower_memory`, which runs next and says
                // what was really built.
                style: "a memory",
                primitive: None,
                cells: 0,
                built: false,
            });
            None::<Vec<CellId>>
        };

        // A memory written part of a word at a time is taken with the
        // block's byte write enables, where Vivado's arrangement has them
        // and its lanes are bytes; any other is left, saying nothing, for
        // `block_rams` to build a lane at a time.
        let lanes = if super::lanes::has_lanes(module, mem) {
            let arranged = self.options.vivado_memories && self.vivado_block_ram_shapes().is_some();
            match (arranged, super::lanes::byte_lanes(module, mem)) {
                (true, Some(lane)) => Some(lane),
                _ => return None,
            }
        } else {
            None
        };
        if refused {
            return give_up(
                self,
                format!("`ram_style = \"{style}\"` asks for logic"),
                false,
            );
        }
        if width == 0 || depth == 0 {
            return give_up(self, "it is empty".to_owned(), false);
        }
        let bits = u64::from(width) * depth;
        if self.options.vivado_memories && !forced {
            let counted = self.vivado_bram_bits(module, mem, width, depth);
            if counted < VIVADO_MIN_BRAM_BITS {
                return give_up(
                    self,
                    format!(
                        "{counted} bits as Vivado counts them is below its {VIVADO_MIN_BRAM_BITS} \
                         bit threshold"
                    ),
                    false,
                );
            }
        } else if !forced && bits < self.options.min_bram_bits {
            return give_up(
                self,
                format!(
                    "{bits} bits is below the {} bit threshold",
                    self.options.min_bram_bits
                ),
                false,
            );
        }
        if self.device.block_rams.is_empty() {
            return give_up(
                self,
                format!("`{}` has no block RAM", self.device.name),
                forced,
            );
        }

        // The ports of this memory, in cell order.
        let mut reads: Vec<CellId> = Vec::new();
        let mut writes: Vec<CellId> = Vec::new();
        for (id, cell) in module.cells.iter() {
            match &cell.kind {
                CellKind::MemRdPort { mem: m, .. } if *m == mem => reads.push(id),
                CellKind::MemWrPort { mem: m, .. } if *m == mem => writes.push(id),
                _ => {}
            }
        }
        if reads.is_empty() && writes.is_empty() {
            return give_up(self, "it has no ports".to_owned(), false);
        }
        if self.options.vivado_memories
            && !forced
            && lanes.is_none()
            && let Some(why) = self.lutram_by_clock(module, mem, (&reads, &writes), width, depth)
        {
            return give_up(self, why, false);
        }
        // Vivado's arrangement (`vivado_columns`) where the part has its two
        // block RAMs; otherwise the one mode that costs least.
        let vivado_shapes = if self.options.vivado_memories {
            self.vivado_block_ram_shapes()
        } else {
            None
        };
        // A read and a write at one address on one physical port, as Vivado
        // builds a single port and each side of a true dual port.
        let mut pairs = match vivado_shapes {
            Some(_) => self.pair_ports(module, &reads, &writes),
            None => Vec::new(),
        };
        // A block RAM reads on a clock edge. Giving one a read port that
        // has no clock would leave the block's clock pin unconnected and
        // the netlist reading a cycle late: the honest answer is that
        // this memory is distributed RAM or flip-flops, which is exactly
        // where the fallback puts it. A read written first is the register
        // after it, which the block's own read becomes.
        let asynchronous = |pairs: &[(PortPair, Vec<CellId>)]| {
            reads.iter().enumerate().any(|(index, id)| {
                matches!(
                    module.cells[*id].kind,
                    CellKind::MemRdPort { clocked: false, .. }
                ) && !pairs
                    .iter()
                    .any(|(p, _)| p.read == index && p.out.is_some())
            })
        };
        if asynchronous(&pairs) {
            return give_up(
                self,
                "a block RAM reads on a clock edge and this memory has an asynchronous read \
                 port"
                    .to_owned(),
                forced,
            );
        }

        let has_init = module.memories[mem]
            .init
            .as_ref()
            .is_some_and(|v| !v.is_empty());
        let chosen = match vivado_shapes {
            Some((big, _)) => Some((big, (0, 0), 0, 0)),
            None => self.choose_bram(width, depth, has_init),
        };
        let Some((shape_index, mode, wide, deep)) = chosen else {
            return give_up(
                self,
                format!(
                    "no width mode of `{}` fits {depth}x{width}",
                    self.device.name
                ),
                forced,
            );
        };
        let shape = &self.device.block_rams[shape_index];
        // A port each for the pairs, the writes and the reads, in that
        // order, when they fit one block: Vivado puts a single port on port
        // A (`sp_*`) and a true dual port's two sides on A and B (`tdp_*`).
        // When they do not, nothing is paired, and a read that was written
        // first has no block RAM.
        let mut paired: Option<BramCopy> = None;
        if !pairs.is_empty() {
            let physical = reads.len() + writes.len() - pairs.len();
            if physical <= shape.port_map.len() {
                let mut read_slots = vec![0; reads.len()];
                let mut write_slots = vec![0; writes.len()];
                let mut next = 0;
                for (pair, _) in &pairs {
                    read_slots[pair.read] = next;
                    write_slots[pair.write] = next;
                    next += 1;
                }
                for (index, slot) in write_slots.iter_mut().enumerate() {
                    if !pairs.iter().any(|(p, _)| p.write == index) {
                        *slot = next;
                        next += 1;
                    }
                }
                for (index, slot) in read_slots.iter_mut().enumerate() {
                    if !pairs.iter().any(|(p, _)| p.read == index) {
                        *slot = next;
                        next += 1;
                    }
                }
                paired = Some(BramCopy {
                    reads: reads.clone(),
                    read_slots,
                    write_slots,
                    index: 0,
                });
            } else {
                pairs.clear();
                if asynchronous(&pairs) {
                    return give_up(
                        self,
                        "a block RAM reads on a clock edge and this memory has an asynchronous \
                         read port, written first, beside more ports than a block has"
                            .to_owned(),
                        forced,
                    );
                }
            }
        }
        // One block, every port of the memory on a port of it. When that
        // does not fit, the answer a real flow gives a register file is
        // duplication: one copy of the contents per read port, each with
        // one read and one write port of its own, all written together
        // from the one write port. It costs read ports, not silicon
        // behaviour, so it is only right when there is at most one
        // writer — two writers would need the copies kept in step, which
        // the blocks cannot do between them. A ROM (no writer at all) is
        // the easy case: every copy holds the same initial contents and
        // nothing ever changes them.
        // Vivado writes a block on port A and reads it on port B
        // (`testdata/fpga/vivado/bram/ib_1024x18`: `ENARDEN` is the write
        // enable, `WEBWE` is zero).
        let writes_first = self.options.vivado_memories;
        let mut groups = match paired {
            Some(copy) => vec![copy],
            None => match allocate_ports(shape, reads.len(), writes.len(), writes_first) {
                Some((read_slots, write_slots)) => vec![BramCopy {
                    reads: reads.clone(),
                    read_slots,
                    write_slots,
                    index: 0,
                }],
                None if writes.len() <= 1 && reads.len() > 1 => {
                    match allocate_ports(shape, 1, writes.len(), writes_first) {
                        Some((read_slots, write_slots)) => reads
                            .iter()
                            .enumerate()
                            .map(|(index, id)| BramCopy {
                                reads: vec![*id],
                                read_slots: read_slots.clone(),
                                write_slots: write_slots.clone(),
                                index,
                            })
                            .collect(),
                        None => {
                            let reason = port_shortfall(shape, reads.len(), writes.len());
                            return give_up(self, reason, true);
                        }
                    }
                }
                None => {
                    let reason = port_shortfall(shape, reads.len(), writes.len());
                    return give_up(self, reason, true);
                }
            },
        };
        let copies = u32::try_from(groups.len()).unwrap_or(1);

        // The blocks side by side: Vivado's columns, or `wide` of one mode.
        let shape = shape.clone();
        // A single port of 512 words or fewer, wider than one port of the
        // block, is split over both, as Vivado splits it
        // ([`vivado_split_port`]).
        let split = match (vivado_shapes, pairs.as_slice()) {
            (Some(_), [_]) if reads.len() == 1 && writes.len() == 1 && groups.len() == 1 => {
                vivado_split_port(width, depth, lanes)
            }
            _ => None,
        };
        let (columns, deep) = match vivado_shapes {
            Some(shapes) => {
                // Simple dual port wants one write and, in each copy, one read
                // on another port.
                let sdp = pairs.is_empty()
                    && writes.len() == 1
                    && groups.iter().all(|g| g.reads.len() == 1);
                // A split port's columns are those of one port's bits, at the
                // depth of the block both halves' words fill.
                let (width, depth) = match split {
                    Some(bits) => (bits, 1024),
                    None => (width, depth),
                };
                let (plan, deep): (Vec<PlannedColumn>, u32) = match lanes {
                    Some(lane) => {
                        let (plan, deep) = vivado_lane_columns(width, depth, sdp, lane);
                        let plan = plan.into_iter().map(|(c, pins)| (c, Some(pins))).collect();
                        (plan, deep)
                    }
                    None => {
                        let (plan, deep) = vivado_columns(width, depth, sdp);
                        (plan.into_iter().map(|c| (c, None)).collect(), deep)
                    }
                };
                // Vivado's cascade is slower than two blocks stacked and a
                // read multiplexer, by Vivado's own timer (`sdp_65536x1`:
                // 3.27 ns cascaded, 2.72 stacked), but where the register
                // after the read goes into the blocks, which a stack's
                // multiplexer keeps out (`reg_65536x1`: 1.91 cascaded, 2.75
                // stacked). So a cascade only there, and only as one row: a
                // read multiplexed after two rows keeps its register out.
                let (mut plan, mut deep) = (plan, deep);
                let registered = !reads.is_empty()
                    && reads
                        .iter()
                        .all(|read| self.output_register(module, *read).is_some());
                if !(registered && deep == 1) && plan.iter().any(|(c, _)| c.cascade) {
                    for (column, _) in &mut plan {
                        column.cascade = false;
                    }
                    deep = u32::try_from(depth.div_ceil(32768)).unwrap_or(u32::MAX);
                }
                let columns: Vec<BramColumnPlan> = plan
                    .iter()
                    .map(|(column, pins)| {
                        let mut planned = self.vivado_column_plan(shapes, column);
                        planned.pins = pins.clone();
                        planned
                    })
                    .collect();
                if columns.iter().any(|c| c.sdp) {
                    for group in &mut groups {
                        group.read_slots = vec![0];
                        group.write_slots = vec![1];
                    }
                }
                (columns, deep)
            }
            None => {
                let layout = shape.layout_for_mode(mode);
                let params: Vec<(Name, AttrValue)> = shape
                    .params_for_mode(mode)
                    .iter()
                    .map(|(k, v)| (Name::new(k.clone()), v.clone()))
                    .collect();
                let columns = (0..wide)
                    .map(|w| BramColumnPlan {
                        shape: shape.clone(),
                        mode,
                        layout: layout.clone(),
                        params: params.clone(),
                        lo: w * mode.0,
                        hi: ((w + 1) * mode.0 - 1).min(width.saturating_sub(1)),
                        sdp: false,
                        cascade: false,
                        pins: None,
                    })
                    .collect();
                (columns, deep)
            }
        };
        let Some(first) = columns.first().cloned() else {
            return give_up(self, "it is empty".to_owned(), false);
        };
        if copies > 1 {
            let how = if writes.is_empty() {
                "each holding the same initial contents"
            } else {
                "written together"
            };
            self.note(format!(
                "memory `{name}` has {} read ports and one `{}` serves one, so its contents are \
                 held in {copies} copies {how}",
                reads.len(),
                first.shape.name
            ));
        }
        let initialise = if vivado_shapes.is_some() {
            let held = columns
                .iter()
                .all(|c| c.shape.init_supported && c.shape.init_params.is_some());
            self.bram_contents_linear(module, mem, held, &first.shape.name)
        } else {
            self.bram_contents(module, mem, &shape, &first.layout, mode)
        };
        // Each register after a read that a block takes as its own output
        // register, as Vivado does, where nothing is multiplexed after it.
        let mut absorbed: Vec<CellId> = pairs.iter().flat_map(|(_, c)| c.clone()).collect();
        for copy in &groups {
            let out_regs: Vec<Option<OutReg>> = copy
                .reads
                .iter()
                .enumerate()
                .map(|(index, id)| {
                    let first = pairs
                        .iter()
                        .any(|(p, _)| p.read == index && p.out.is_some());
                    if vivado_shapes.is_none() || deep != 1 || first || split.is_some() {
                        return None;
                    }
                    let (reg, cell) = self.output_register(module, *id)?;
                    absorbed.push(cell);
                    Some(reg)
                })
                .collect();
            let plan = BramPlan {
                columns: columns.clone(),
                // A cascade's row is two blocks deep in words.
                mode_depth: first.mode.1 * if first.cascade { 2 } else { 1 },
                deep,
                read_slots: copy.read_slots.clone(),
                write_slots: copy.write_slots.clone(),
                copy: copy.index,
                copies: groups.len(),
                initialise,
                pairs: pairs.iter().map(|(p, _)| p.clone()).collect(),
                out_regs,
                single_ports: vivado_shapes.is_some(),
                split,
            };
            self.emit_bram(module, mem, &plan, &copy.reads, &writes);
        }
        // The report: the first column's mode and how many share it, and
        // the others beside it.
        let same = |c: &BramColumnPlan| c.shape.name == first.shape.name && c.mode == first.mode;
        let mut others: Vec<(String, (u32, u32), u32)> = Vec::new();
        for column in columns.iter().filter(|c| !same(c)) {
            match others
                .iter_mut()
                .find(|(n, m, _)| *n == column.shape.name && *m == column.mode)
            {
                Some(entry) => entry.2 += 1,
                None => others.push((column.shape.name.clone(), column.mode, 1)),
            }
        }
        self.report.block_rams.push(BramMapping {
            memory: name,
            primitive: first.shape.name.clone(),
            data_width: width,
            depth,
            mode: first.mode,
            wide: u32::try_from(columns.iter().filter(|c| same(c)).count()).unwrap_or(0),
            deep,
            copies,
            initialised: initialise,
            others,
            simple_dual: first.sdp,
            cascaded: first.cascade,
            split: split.is_some(),
            pairs: u32::try_from(pairs.len()).unwrap_or(0),
            output_registers: u32::try_from(
                absorbed.len() - pairs.iter().map(|(_, c)| c.len()).sum::<usize>(),
            )
            .unwrap_or(0),
        });
        let mut replaced = reads;
        replaced.extend(writes);
        replaced.extend(absorbed);
        Some(replaced)
    }

    /// Why Vivado 2026.1's synthesis would build this memory of distributed
    /// RAM under its clock, or `None`: **measured**, with its synthesis of
    /// `testdata/fpga/vivado/memarr/`'s designs at periods from 5 to 1.4 ns
    /// (`INFO: [Synth 8-5584] ... The timing constraints suggest that the
    /// chosen mapping will yield better timing results`):
    ///
    /// - one write port and one read port, the read not registered again
    ///   (`reg_1024x18` stays a block at 1.4 ns), its word 32,768 bits or
    ///   fewer as Vivado counts them (`sdp_1024x32` moves; `sdp_1024x36`,
    ///   `sdp_2048x18`, `sdp_4096x9` and `sdp_4096x16` stay at 1.4 ns);
    /// - up to 1,024 words, at 3.5 ns or less (`sdp_32x32`, `sdp_64x16`,
    ///   `sdp_128x8`, `sdp_512x8` to `sdp_512x64`, `sdp_1024x18`,
    ///   `sdp_1024x32`, `sp_wf_1024x18`, `sp_rf_1024x18`: blocks at 4 ns,
    ///   distributed RAM at 3.5). Vivado moves 2,048 words at 3.2 ns too
    ///   (`sdp_2048x9`: a block at 3.5, distributed at 3.2), which this does
    ///   not: measured slower here, by Vivado's timer.
    ///
    /// The smallest period of the clocks the constraints declare on the
    /// ports' clocks decides; a port on a clock they do not declare decides
    /// nothing. Between the periods measured, the line is a guess.
    fn lutram_by_clock(
        &self,
        module: &Module,
        mem: MemoryId,
        (reads, writes): (&[CellId], &[CellId]),
        width: u32,
        depth: u64,
    ) -> Option<String> {
        let ([read], [write]) = (reads, writes) else {
            return None;
        };
        // Vivado moves 2,048 words at 3.2 ns too (`sdp_2048x9`), and there
        // its choice is the slower here: by Vivado's timer this flow's
        // distributed RAM of it reached 3.82 ns where its block reached 3.29.
        let limit = match depth.max(1).next_power_of_two() {
            0..=1024 => 3.5,
            _ => return None,
        };
        if self.vivado_bram_bits(module, mem, width, depth) > 32768
            || self.output_register(module, *read).is_some()
            || !self.has_vivado_lutram()
        {
            return None;
        }
        let period = [*read, *write]
            .iter()
            .filter_map(|cell| module.cells[*cell].input("clk"))
            .filter_map(|clk| module.exprs.get(clk).and_then(Expr::as_net))
            .filter_map(|net| {
                let name = module.nets.get(net)?.name.as_str();
                self.constraints.clock_of_net(name).map(|c| c.period_ns)
            })
            .filter(|p| *p > 0.0)
            .min_by(f64::total_cmp)?;
        (period <= limit).then(|| {
            format!(
                "under a clock of {period} ns, at or under the {limit} ns Vivado's synthesis \
                 builds a memory this size of distributed RAM at"
            )
        })
    }

    /// The `RAMB36E1` and `RAMB18E1` of a 7-series device, by index into its
    /// block RAMs, when it declares both with every mode Vivado's
    /// arrangement takes (`vivado_columns`); `None` sends a memory to
    /// [`Mapper::choose_bram`] as before.
    fn vivado_block_ram_shapes(&self) -> Option<(usize, usize)> {
        let find = |name: &str, modes: &[(u32, u32)]| {
            self.device.block_rams.iter().position(|shape| {
                shape.name == name && modes.iter().all(|m| shape.width_modes.contains(m))
            })
        };
        let big = find(
            "RAMB36E1",
            &[
                (36, 1024),
                (18, 2048),
                (9, 4096),
                (4, 8192),
                (2, 16384),
                (1, 32768),
            ],
        )?;
        let small = find(
            "RAMB18E1",
            &[(18, 1024), (9, 2048), (4, 4096), (2, 8192), (1, 16384)],
        )?;
        Some((big, small))
    }

    /// A column of [`vivado_columns`] as this device's shape, mode, layout
    /// and parameters. A simple-dual-port mode is not one of the device's:
    /// it is the true-dual-port mode of half the width and twice the depth
    /// with its word's address a bit higher, twice the parity pins and
    /// Vivado's parameters (`RAM_MODE` `SDP`, read on A and written on B,
    /// the other two widths zero; `b18_sdp36` and `b36_sdp72` of
    /// `testdata/fpga/vivado/bram/`).
    fn vivado_column_plan(&self, shapes: (usize, usize), column: &VivadoColumn) -> BramColumnPlan {
        let shape = &self.device.block_rams[if column.big { shapes.0 } else { shapes.1 }];
        let mode = (column.width, column.depth);
        let base = if column.sdp {
            (column.width / 2, column.depth * 2)
        } else {
            mode
        };
        let mut layout = shape.layout_for_mode(base);
        let mut params: Vec<(Name, AttrValue)> = shape
            .params_for_mode(base)
            .iter()
            .map(|(k, v)| (Name::new(k.clone()), v.clone()))
            .collect();
        if column.sdp {
            layout.addr_low += 1;
            layout.parity *= 2;
            layout.addr_pad = None;
            layout.init = None;
            let like = |old: &AttrValue, value: u32| match old {
                AttrValue::Const(c) => {
                    AttrValue::Const(Const::from_u64(u64::from(value), c.width()))
                }
                _ => AttrValue::Int(i64::from(value)),
            };
            for (key, value) in &mut params {
                let width = match key.as_str() {
                    "READ_WIDTH_A" | "WRITE_WIDTH_B" => column.width,
                    "READ_WIDTH_B" | "WRITE_WIDTH_A" => 0,
                    "RAM_MODE" => {
                        *value = AttrValue::String("SDP".to_owned());
                        continue;
                    }
                    _ => continue,
                };
                *value = like(value, width);
            }
        }
        BramColumnPlan {
            shape: shape.clone(),
            mode,
            layout,
            params,
            lo: column.lo,
            hi: column.hi,
            sdp: column.sdp,
            cascade: column.cascade,
            pins: None,
        }
    }

    /// Whether a memory's initial contents go into Vivado-arranged blocks,
    /// which hold them in every mode the same way ([`linear_contents`]):
    /// true when it has some and `held` says the blocks can take them, a
    /// warning when they cannot, as [`Mapper::bram_contents`].
    fn bram_contents_linear(
        &mut self,
        module: &Module,
        mem: MemoryId,
        held: bool,
        primitive: &str,
    ) -> bool {
        let memory = &module.memories[mem];
        let Some(init) = &memory.init else {
            return false;
        };
        let name = memory.name.as_str().to_owned();
        if !held {
            let device = &self.device.name;
            self.diags.push(
                Diagnostic::warning(format!(
                    "memory `{name}` has initial contents that its block RAMs will not hold: \
                     `{device}` declares no way to initialise `{primitive}`"
                ))
                .with_code(NO_BRAM_INIT)
                .with_span(memory.span)
                .with_note(format!(
                    "the `{primitive}` cells start blank, so on the device the memory reads \
                     zeros until it is written"
                )),
            );
            return false;
        }
        if init.iter().any(|word| !word.is_fully_known()) {
            self.note(format!(
                "memory `{name}` has `x` or `z` bits in its initial contents; the block RAMs \
                 hold them as 0"
            ));
        }
        true
    }

    /// The reads of a memory that share a physical port with one of its
    /// writes, as Vivado builds them, each with the cells it absorbs: a
    /// read at a write's address on its clock reads first when it reads
    /// always, and changes nothing on a write when it reads only while the
    /// write's enable is low; a read on no clock at a write's address,
    /// chosen against the write's data by the write's enable into a
    /// register on the write's clock, is written first, and that register
    /// is the block's read. Anything else stays a port of its own.
    fn pair_ports(
        &self,
        module: &Module,
        reads: &[CellId],
        writes: &[CellId],
    ) -> Vec<(PortPair, Vec<CellId>)> {
        use crate::ir::emit::{BitView, SigBit};
        let Ok(view) = BitView::new(module) else {
            return Vec::new();
        };
        let bits = |e: Option<ExprId>| -> Option<Vec<SigBit>> {
            let bits = view.expr_bits(e?).ok()?;
            Some(bits.into_iter().map(|b| view.canonical(b)).collect())
        };
        let net_bits = |net: NetId| -> Option<Vec<SigBit>> {
            let span = module.nets.get(net)?.span;
            view.net_bits(net, span).ok()
        };
        let uses = net_use_counts(module);
        let a_port = |net: NetId| module.ports.iter().any(|p| p.net == net);
        let read_once = |net: NetId| uses.get(net.index()) == Some(&1) && !a_port(net);
        let one = vec![SigBit::Const(Bit::One)];
        let mut taken = vec![false; writes.len()];
        let mut out = Vec::new();
        for (r, read) in reads.iter().enumerate() {
            let rc = &module.cells[*read];
            let CellKind::MemRdPort { clocked, .. } = rc.kind else {
                continue;
            };
            let Some(raddr) = bits(rc.input("addr")) else {
                continue;
            };
            for (w, write) in writes.iter().enumerate() {
                let wc = &module.cells[*write];
                if taken[w] || !matches!(wc.kind, CellKind::MemWrPort { clocked: true, .. }) {
                    continue;
                }
                if bits(wc.input("addr")).as_ref() != Some(&raddr) {
                    continue;
                }
                let wclk = bits(wc.input("clk"));
                let Some(wen) = bits(wc.input("en")) else {
                    continue;
                };
                let found: Option<(PairMode, Option<NetId>, Vec<CellId>)> = if clocked {
                    if bits(rc.input("clk")) != wclk {
                        continue;
                    }
                    let ren = rc.input("en").and_then(|e| bits(Some(e)));
                    match ren {
                        None => Some((PairMode::ReadFirst, None, Vec::new())),
                        Some(en) if en == one => Some((PairMode::ReadFirst, None, Vec::new())),
                        Some(en) => {
                            // The read's enable the write's complemented: a
                            // `not` cell or a `~` written out.
                            let negated = module.cells.iter().any(|(_, cell)| {
                                matches!(cell.kind, CellKind::Not)
                                    && cell.output("y").and_then(net_bits).as_ref() == Some(&en)
                                    && bits(cell.input("a")).as_ref() == Some(&wen)
                            }) || rc.input("en").is_some_and(|e| {
                                matches!(
                                    module.exprs[e].kind,
                                    ExprKind::Unary { op: UnaryOp::Not, expr }
                                        if bits(Some(expr)).as_ref() == Some(&wen)
                                )
                            });
                            // A write a lane at a time: the read's enable no
                            // lane's, `if (~|we) q <= mem[a]`, the `not` of an
                            // `or` of every lane's enable and nothing else.
                            let lanes: HashSet<SigBit> = wen
                                .iter()
                                .filter(|b| !matches!(b, SigBit::Const(_)))
                                .copied()
                                .collect();
                            let none_of_the_lanes = wen.len() > 1
                                && !lanes.is_empty()
                                && module.cells.iter().any(|(_, not)| {
                                    matches!(not.kind, CellKind::Not)
                                        && not.output("y").and_then(net_bits).as_ref() == Some(&en)
                                        && bits(not.input("a")).is_some_and(|any| {
                                            module.cells.iter().any(|(_, or)| {
                                                matches!(or.kind, CellKind::ReduceOr)
                                                    && or.output("y").and_then(net_bits).as_ref()
                                                        == Some(&any)
                                                    && bits(or.input("a")).is_some_and(|ins| {
                                                        ins.iter().copied().collect::<HashSet<_>>()
                                                            == lanes
                                                    })
                                            })
                                        })
                                });
                            (negated || none_of_the_lanes)
                                .then(|| (PairMode::NoChange, None, Vec::new()))
                        }
                    }
                } else {
                    // Written first: read -> mux(we ? data : read) -> register.
                    let data = bits(wc.input("data"));
                    rc.output("data")
                        .filter(|n| read_once(*n))
                        .and_then(|rnet| {
                            let rbits = net_bits(rnet)?;
                            let (mux, mux_cell) = module.cells.iter().find_map(|(id, cell)| {
                                let hit = matches!(cell.kind, CellKind::Mux)
                                    && bits(cell.input("a")).as_ref() == Some(&rbits)
                                    && bits(cell.input("b")) == data
                                    && bits(cell.input("s")).as_ref() == Some(&wen);
                                hit.then(|| cell.output("y").map(|y| (y, id))).flatten()
                            })?;
                            if !read_once(mux) {
                                return None;
                            }
                            let mbits = net_bits(mux)?;
                            let (q, reg) = module.cells.iter().find_map(|(id, cell)| {
                                let hit = matches!(
                                    cell.kind,
                                    CellKind::Dff {
                                        clk_pos: true,
                                        has_enable: false,
                                        reset: None
                                    }
                                ) && bits(cell.input("d")).as_ref() == Some(&mbits)
                                    && bits(cell.input("clk")) == wclk;
                                hit.then(|| cell.output("q").map(|q| (q, id))).flatten()
                            })?;
                            starts_at_zero(module, q)
                                .then(|| (PairMode::WriteFirst, Some(q), vec![mux_cell, reg]))
                        })
                };
                if let Some((mode, q, cells)) = found {
                    taken[w] = true;
                    out.push((
                        PortPair {
                            read: r,
                            write: w,
                            mode,
                            out: q,
                        },
                        cells,
                    ));
                    break;
                }
            }
        }
        out
    }

    /// The register after a clocked read that a block takes as its output
    /// register (`DO<x>_REG`), as Vivado does: a flip-flop on the read's
    /// clock, with an enable or none and no reset, starting at zero as the
    /// block's register does, loading the read's whole word and nothing
    /// else reading it.
    fn output_register(&self, module: &Module, read: CellId) -> Option<(OutReg, CellId)> {
        use crate::ir::emit::{BitView, SigBit};
        let rc = &module.cells[read];
        if !matches!(rc.kind, CellKind::MemRdPort { clocked: true, .. }) {
            return None;
        }
        let rnet = rc.output("data")?;
        let uses = net_use_counts(module);
        if uses.get(rnet.index()) != Some(&1) || module.ports.iter().any(|p| p.net == rnet) {
            return None;
        }
        let view = BitView::new(module).ok()?;
        let bits = |e: Option<ExprId>| -> Option<Vec<SigBit>> {
            let bits = view.expr_bits(e?).ok()?;
            Some(bits.into_iter().map(|b| view.canonical(b)).collect())
        };
        let rbits = view.net_bits(rnet, module.nets[rnet].span).ok()?;
        let clk = bits(rc.input("clk"));
        module.cells.iter().find_map(|(id, cell)| {
            let CellKind::Dff {
                clk_pos: true,
                has_enable,
                reset: None,
            } = cell.kind
            else {
                return None;
            };
            if bits(cell.input("d")).as_ref() != Some(&rbits) || bits(cell.input("clk")) != clk {
                return None;
            }
            let q = cell.output("q")?;
            if !starts_at_zero(module, q) {
                return None;
            }
            let en = if has_enable { cell.input("en") } else { None };
            Some((OutReg { q, en }, id))
        })
    }

    /// Decides whether the blocks of a memory mapped to `shape` in `mode`
    /// can carry its initial contents: true when the memory has some and
    /// the database says where they go. A memory with contents the blocks
    /// cannot hold is a warning, never a silence: its netlist's blocks
    /// start blank, so a ROM would read zeros on the board.
    fn bram_contents(
        &mut self,
        module: &Module,
        mem: MemoryId,
        shape: &BramShape,
        layout: &BramModeLayout,
        mode: (u32, u32),
    ) -> bool {
        let memory = &module.memories[mem];
        let Some(init) = &memory.init else {
            return false;
        };
        let (mode_width, mode_depth) = mode;
        let device = &self.device.name;
        let primitive = &shape.name;
        let problem = match (&shape.init_params, &layout.init) {
            _ if !shape.init_supported => Some(format!(
                "`{device}` declares no way to initialise `{primitive}` (no `init` flag)"
            )),
            (None, _) => Some(format!(
                "`{device}`'s database does not say which parameters hold `{primitive}`'s \
                 contents (no `init_params`)"
            )),
            (_, None) => Some(format!(
                "`{device}`'s database does not say where the words of `{primitive}`'s \
                 {mode_width}x{mode_depth} mode sit in its contents"
            )),
            (Some(params), Some(words)) => init_layout_problem(params, words, mode).map(|why| {
                format!(
                    "`{device}`'s layout for the {mode_width}x{mode_depth} mode of \
                     `{primitive}` does not fit its contents: {why}"
                )
            }),
        };
        let name = memory.name.as_str().to_owned();
        if let Some(problem) = problem {
            self.diags.push(
                Diagnostic::warning(format!(
                    "memory `{name}` has initial contents that its block RAMs will not hold: \
                     {problem}"
                ))
                .with_code(NO_BRAM_INIT)
                .with_span(memory.span)
                .with_note(format!(
                    "the `{primitive}` cells start blank, so on the device the memory reads \
                     zeros until it is written"
                )),
            );
            return false;
        }
        if init.iter().any(|word| !word.is_fully_known()) {
            self.note(format!(
                "memory `{name}` has `x` or `z` bits in its initial contents; the block RAMs \
                 hold them as 0"
            ));
        }
        true
    }

    /// Picks the mode that costs the fewest blocks, then the one that
    /// spreads a word over fewest blocks, then one without parity bits,
    /// then the widest.
    ///
    /// **Cost, not count.** A mode can cost more than the blocks it
    /// occupies: `blocks * (1 + sterilises)`, where
    /// [`sterilises`](crate::fpga::device::BramModeLayout::sterilises)
    /// names the other blocks each one makes unusable. An ECP5 `DP16KD` in
    /// 18-bit mode takes two data bits off the next block's interconnect
    /// column, so it costs two. A 9-bit memory 288 deep needs one block in
    /// either mode, and the tie used to hand it the 18-bit one and
    /// sterilise a neighbour for nothing -- `testdata/fpga/cynthion/`'s
    /// decompressor, five such memories beside a 32768-byte window, could
    /// not be placed at all. Counting the neighbour decides it without a
    /// tie.
    ///
    /// Saying it that way rather than as "prefer the narrowest mode"
    /// matters: narrow-is-better is the ECP5's situation and not the
    /// iCE40's, whose `SB_RAM40_4K` sterilises nothing and whose widest
    /// mode is the one to want. A general rule changed a family it had no
    /// business changing, and `a_small_memory_fits_one_block` said so.
    ///
    /// **Fewest blocks per word** next, because a word split across blocks
    /// side by side is a different arrangement from one a single block
    /// holds, and the one this flow has evidence for is the single block.
    ///
    /// **Without parity** before widest: a 16-bit memory fits one block of
    /// a `RAMB18E1` at 16 bits or at 18, and the 16-bit mode is the one it
    /// always had. A mode with parity is for the memory that needs the
    /// bits — 72 bits wide is four blocks at 18 and five at 16 — and is
    /// never offered one with initial contents
    /// ([`BramModeLayout::parity`](crate::fpga::device::BramModeLayout::parity)).
    ///
    /// **Widest** last, which is the oldest rule here and keeps a memory
    /// that fits either way on the simplest addressing. It is also what
    /// keeps a 320 x 4 memory in the 9-bit mode rather than the 4-bit one,
    /// a tie at one block either way.
    ///
    /// There was briefly a fourth term ahead of all of these, ordering a
    /// mode no part had been read back in behind every other. It is gone:
    /// `testdata/fpga/cynthion/bram_probe.v` read all three of the ECP5's
    /// narrow modes back off a Cynthion and found every address and every
    /// value correct, and `docs/fpga-trellis.md` has that measurement and
    /// the confounded comparison that had asked for the term.
    fn choose_bram(
        &self,
        width: u32,
        depth: u64,
        has_init: bool,
    ) -> Option<(usize, (u32, u32), u32, u32)> {
        let mut best: Option<(usize, (u32, u32), u32, u32)> = None;
        let mut best_key: Option<(u64, u64, u32, u32, bool, u32)> = None;
        let vivado = self.options.vivado_memories;
        // A block of twice the bits costs twice: a 7-series `RAMB36E1` is
        // both halves of the tile a `RAMB18E1` is one of. Counted only for
        // Vivado's mapping, which is the only one that offers a device's
        // second shape at all.
        let smallest = self
            .device
            .block_rams
            .iter()
            .map(BramShape::bits)
            .filter(|bits| *bits > 0)
            .min()
            .unwrap_or(1);
        for (index, shape) in self.device.block_rams.iter().enumerate() {
            if index > 0 && !vivado {
                continue;
            }
            let size = if vivado {
                shape.bits().div_ceil(smallest).max(1)
            } else {
                1
            };
            for (mode, &(mode_width, mode_depth)) in shape.width_modes.iter().enumerate() {
                if mode_width == 0 || mode_depth == 0 {
                    continue;
                }
                // A mode with parity bits has nowhere to put their initial
                // contents (`BramModeLayout::parity`).
                let parity = shape.mode_layouts.get(mode).is_some_and(|l| l.parity > 0);
                if parity && has_init {
                    continue;
                }
                let wide = div_ceil_u32(width, mode_width);
                let Ok(deep) = u32::try_from(depth.div_ceil(u64::from(mode_depth))) else {
                    continue;
                };
                let blocks = u64::from(wide) * u64::from(deep);
                // `mode_layouts` runs in step with `width_modes`; a mode
                // the device file gave no layout at all costs only its own
                // blocks, because then there is nothing to sterilise.
                let neighbours = u64::try_from(
                    shape
                        .mode_layouts
                        .get(mode)
                        .map_or(0, |layout| layout.sterilises.len()),
                )
                .unwrap_or(0);
                // The blocks the mode really costs, then fewest blocks per
                // word, then the widest. See the doc comment.
                let cost = blocks * size * (1 + neighbours);
                // Then the fewest blocks, for Vivado's mapping: a 4096x9
                // memory is one `RAMB36E1` to Vivado and not two
                // `RAMB18E1`s, which cost the same tile.
                let fewest = if vivado { blocks } else { 0 };
                // And a word in blocks side by side before blocks one above
                // another, which want a multiplexer: a 2048x36 memory is two
                // `RAMB36E1`s of 2048x18 to Vivado
                // (`testdata/fpga/vivado/bram/ib_2048x36`).
                let stacked = if vivado { deep } else { 0 };
                let key = (cost, fewest, stacked, wide, parity, u32::MAX - mode_width);
                if best_key.is_none_or(|b| key < b) {
                    best_key = Some(key);
                    best = Some((index, (mode_width, mode_depth), wide, deep));
                }
            }
        }
        best
    }

    /// Builds the blocks, the address decoding and the output muxing.
    ///
    /// The blocks are `plan.columns` side by side, each holding its bits of
    /// every word of a depth slice, and `plan.deep` such rows one above the
    /// other. A legacy plan's columns are one shape in one mode; Vivado's can
    /// mix a `RAMB36E1` and a `RAMB18E1` (`vivado_columns`).
    fn emit_bram(
        &mut self,
        module: &mut Module,
        mem: MemoryId,
        plan: &BramPlan,
        reads: &[CellId],
        writes: &[CellId],
    ) {
        let deep = plan.deep;
        let memory = &module.memories[mem];
        let memory_name = memory.name.as_str().to_owned();
        // Two copies of one memory must not name their nets alike.
        let base = plan.tag(&memory_name);
        let span = memory.span;
        let width = memory.elem.width().unwrap_or(0);
        let size = memory.size;
        let mode_depth = plan.mode_depth;
        // The memory's own address width decides the split: a block deeper
        // than the whole memory simply uses fewer of its address bits.
        let total_bits = addr_bits(size);
        let local_bits = addr_bits(u64::from(mode_depth)).min(total_bits);
        let high_bits = total_bits - local_bits;
        let vivado = self.options.vivado_memories;
        // The address bits below a word, which the block does not read:
        // ones, as Vivado's netlist has them (`ib_1024x18`'s
        // `ADDRARDADDR[3:0]` are on `<const1>`), which is also what an input
        // nothing drives reads, so that neither needs a ground.
        let layouts: Vec<BramModeLayout> = plan
            .columns
            .iter()
            .map(|column| {
                let mut owned = column.layout.clone();
                if vivado
                    && column.shape.name.starts_with("RAMB")
                    && owned.addr_pad.is_none()
                    && owned.addr_low > 0
                {
                    owned.addr_pad = Some(Const::ones(owned.addr_low));
                }
                owned
            })
            .collect();
        // The contents, when they go into the blocks: `bram_contents`
        // checked that the database describes where.
        let mut init = if plan.initialise {
            memory.init.clone()
        } else {
            None
        };

        // One port description per read and write port of the memory,
        // resolved once so the per-block loop only wires things up.
        let mut read_ports: Vec<PortWiring> = reads
            .iter()
            .map(|id| self.port_wiring(module, *id, local_bits, high_bits, span))
            .collect();
        let mut write_ports: Vec<PortWiring> = writes
            .iter()
            .map(|id| self.port_wiring(module, *id, local_bits, high_bits, span))
            .collect();
        // A read sharing a port with a write takes the port's enable as it
        // is, the write's enable on the write enables alone; one written
        // first is the register after it, on the write's clock.
        for pair in &plan.pairs {
            let Some(port) = read_ports.get_mut(pair.read) else {
                continue;
            };
            port.en = None;
            if let Some(out) = pair.out {
                port.out = Some(out);
                port.clk = write_ports.get(pair.write).and_then(|w| w.clk);
            }
        }
        for (index, reg) in plan.out_regs.iter().enumerate() {
            if let (Some(reg), Some(port)) = (reg, read_ports.get_mut(index)) {
                port.out = Some(reg.q);
            }
        }
        // A single port split over both of the block's ports is two pairs,
        // one a side, each its share of the word at its half of the block's
        // words; the read joins the two after.
        let split_plan;
        let mut split_out: Option<(NetId, [NetId; 2], u32)> = None;
        let plan = match plan.split {
            Some(bits) if read_ports.len() == 1 && write_ports.len() == 1 => {
                let (sides, joined) = self.split_ports(
                    module,
                    (&read_ports[0], &write_ports[0]),
                    (width, bits, mode_depth, total_bits),
                    &base,
                    span,
                );
                if let (Some(out), Some(nets)) = (read_ports[0].out, joined) {
                    split_out = Some((out, nets, bits));
                }
                init = init.map(|words| split_contents(&words, bits, mode_depth, total_bits));
                let ([ra, rb], [wa, wb]) = sides;
                read_ports = vec![ra, rb];
                write_ports = vec![wa, wb];
                let mut owned = plan.clone();
                let pair = |side: usize| PortPair {
                    read: side,
                    write: side,
                    out: None,
                    ..plan.pairs[0].clone()
                };
                owned.pairs = vec![pair(0), pair(1)];
                owned.read_slots = vec![0, 1];
                owned.write_slots = vec![0, 1];
                owned.out_regs = vec![None, None];
                split_plan = owned;
                &split_plan
            }
            _ => plan,
        };

        // The address a block sees does not depend on which block it is,
        // only on how its mode places a word, so it is built once per port
        // and placement.
        let mut placements: Vec<(u32, Option<Const>, u32, u32)> = Vec::new();
        let mut class_of: Vec<usize> = Vec::with_capacity(plan.columns.len());
        for (column, layout) in plan.columns.iter().zip(&layouts) {
            let key = (
                layout.addr_low,
                layout.addr_pad.clone(),
                // A cascade's pair reads one address bit more, its top
                // (`ADDR<x>[15]` of a `RAMB36E1`), which picks the block.
                column.shape.addr_width() + u32::from(column.cascade),
                column.mode.1,
            );
            let class = match placements.iter().position(|k| *k == key) {
                Some(class) => class,
                None => {
                    placements.push(key);
                    placements.len() - 1
                }
            };
            class_of.push(class);
        }
        let mut read_addrs: Vec<Vec<ExprId>> = Vec::new();
        let mut write_addrs: Vec<Vec<ExprId>> = Vec::new();
        for class in 0..placements.len() {
            let Some(at) = class_of.iter().position(|c| *c == class) else {
                continue;
            };
            let prim_addr_bits =
                plan.columns[at].shape.addr_width() + u32::from(plan.columns[at].cascade);
            let words = plan.columns[at].mode.1;
            let layout = &layouts[at];
            read_addrs.push(
                read_ports
                    .iter()
                    .map(|port| self.block_addr(module, port, prim_addr_bits, layout, words, span))
                    .collect(),
            );
            write_addrs.push(
                write_ports
                    .iter()
                    .map(|port| self.block_addr(module, port, prim_addr_bits, layout, words, span))
                    .collect(),
            );
        }

        // For each read port, the value read by each depth slice.
        let mut rows: Vec<Vec<ExprId>> = vec![Vec::new(); read_ports.len()];
        for d in 0..deep {
            // The address decoding is per port and per depth slice; the
            // blocks side by side that carry the width share it.
            let read_ens: Vec<ExprId> = read_ports
                .iter()
                .map(|port| self.block_enable(module, port, d, span))
                .collect();
            let write_ens: Vec<ExprId> = write_ports
                .iter()
                .map(|port| self.block_enable(module, port, d, span))
                .collect();
            let mut row_parts: Vec<Vec<ExprId>> = vec![Vec::new(); read_ports.len()];
            for (w, column) in plan.columns.iter().enumerate() {
                let w = u32::try_from(w).unwrap_or(u32::MAX);
                let shape = &column.shape;
                let layout = &layouts[usize::try_from(w).unwrap_or(0)];
                let class = class_of[usize::try_from(w).unwrap_or(0)];
                let (mode_width, _) = column.mode;
                let (lo, hi) = (column.lo, column.hi);
                // How many data pins a block uses: as many as the mode is
                // wide, unless the mode spreads its bits, in which case up
                // to the highest pin it uses.
                let data_pins = layout
                    .data_bits
                    .iter()
                    .max()
                    .map_or(mode_width - layout.parity, |top| top + 1);
                // The mode's top bits on the parity pins, when it has any.
                let parity = layout.parity;
                // A cascaded column is two blocks a row, the lower's
                // `CASCADEOUT<x>` on the upper's `CASCADEIN<x>` and the read
                // off the upper alone; any other column is one block.
                let halves: u32 = if column.cascade { 2 } else { 1 };
                let mut cascade_nets: Vec<(usize, NetId)> = Vec::new();
                for half in 0..halves {
                    let reads_here = half + 1 == halves;
                    let mut inputs: Vec<(Name, ExprId)> = Vec::new();
                    let mut outputs: Vec<(Name, NetId)> = Vec::new();
                    if column.sdp {
                        let regce = match plan.out_regs.first() {
                            Some(Some(reg)) => Some(match reg.en {
                                Some(en) => en,
                                None => const_expr(module, Const::ones(1), span),
                            }),
                            _ => None,
                        };
                        self.sdp_wiring(
                            module,
                            column,
                            &base,
                            (w, d),
                            &SdpPorts {
                                read: read_ports.first(),
                                write: write_ports.first(),
                                read_addr: read_addrs[class].first().copied(),
                                write_addr: write_addrs[class].first().copied(),
                                read_en: read_ens.first().copied(),
                                write_en: write_ens.first().copied(),
                                regce,
                                span,
                            },
                            &mut inputs,
                            &mut outputs,
                            &mut row_parts,
                        );
                    }
                    for (index, port) in read_ports.iter().enumerate() {
                        if column.sdp {
                            break;
                        }
                        let Some(slot) = plan.read_slots.get(index) else {
                            continue;
                        };
                        let Some(map) = shape.port_map.get(*slot) else {
                            continue;
                        };
                        if let Some(name) = map.signal("addr") {
                            inputs.push((Name::new(name), read_addrs[class][index]));
                        }
                        if let (Some(name), Some(clk)) = (map.signal("clk"), port.clk) {
                            inputs.push((Name::new(name), clk));
                        }
                        if let Some(name) = map.signal("en") {
                            inputs.push((Name::new(name), read_ens[index]));
                        }
                        if let Some(name) = map.signal("ce") {
                            inputs.push((Name::new(name), read_ens[index]));
                        }
                        if let (Some(Some(reg)), Some(name)) =
                            (plan.out_regs.get(index), map.signal("regce"))
                        {
                            let enable = match reg.en {
                                Some(en) => en,
                                None => const_expr(module, Const::ones(1), span),
                            };
                            inputs.push((Name::new(name), enable));
                        }
                        if let (true, Some(name)) = (reads_here, map.signal("dout")) {
                            let net = add_net(
                                module,
                                &format!("{base}$rd{index}_w{w}_d{d}"),
                                Type::bits(data_pins),
                                span,
                            );
                            outputs.push((Name::new(name), net));
                            let mut value = net_expr(module, net, span);
                            if let (true, Some(name)) = (parity > 0, map.signal("doutp")) {
                                let top = add_net(
                                    module,
                                    &format!("{base}$rdp{index}_w{w}_d{d}"),
                                    Type::bits(parity),
                                    span,
                                );
                                outputs.push((Name::new(name), top));
                                let top = net_expr(module, top, span);
                                value = expr(module, ExprKind::Concat(vec![top, value]), span);
                            }
                            let part = if let Some(pins) = &column.pins {
                                from_pins(module, value, pins, span)
                            } else if layout.data_bits.is_empty() {
                                slice_expr(module, value, hi - lo, 0, span)
                            } else {
                                // Data bit `j` comes off the pin the mode puts
                                // it on; most significant first.
                                let bits: Vec<ExprId> = (0..=hi - lo)
                                    .rev()
                                    .map(|j| {
                                        let pin = layout.data_bit(j);
                                        slice_expr(module, value, pin, pin, span)
                                    })
                                    .collect();
                                if bits.len() == 1 {
                                    bits[0]
                                } else {
                                    expr(module, ExprKind::Concat(bits), span)
                                }
                            };
                            row_parts[index].push(part);
                        }
                    }
                    for (index, port) in write_ports.iter().enumerate() {
                        if column.sdp {
                            break;
                        }
                        let Some(slot) = plan.write_slots.get(index) else {
                            continue;
                        };
                        let Some(map) = shape.port_map.get(*slot) else {
                            continue;
                        };
                        // A port a read shares has its address, clock and enable
                        // from the read already.
                        let shared = plan.pairs.iter().any(|p| p.write == index);
                        if let (false, Some(name)) = (shared, map.signal("addr")) {
                            inputs.push((Name::new(name), write_addrs[class][index]));
                        }
                        if let (false, Some(name), Some(clk)) =
                            (shared, map.signal("clk"), port.clk)
                        {
                            inputs.push((Name::new(name), clk));
                        }
                        if let (false, Some(name)) = (shared, map.signal("en")) {
                            inputs.push((Name::new(name), write_ens[index]));
                        }
                        if let Some(name) = map.signal("we") {
                            // A family with byte write enables has a pin per
                            // byte; a memory written a whole word at a time
                            // drives every one of them alike. Leaving the
                            // upper bits off would write one byte and drop
                            // the rest, silently. One written a lane at a time
                            // drives each with its lane's enable.
                            let bits = map.width("we");
                            let name = Name::new(name);
                            let value = match (port.lanes_en, &column.pins) {
                                // The block's enable holds a depth slice's
                                // address, its own or the read's that shares
                                // the port, so the lanes need nothing else.
                                (Some(lanes), Some(pins)) => {
                                    lane_write_enables(module, lanes, column, pins, bits, span)
                                }
                                _ => repeat_bits(module, write_ens[index], bits, span),
                            };
                            inputs.push((name, value));
                        }
                        if let (false, Some(name)) = (shared, map.signal("ce")) {
                            inputs.push((Name::new(name), write_ens[index]));
                        }
                        if let Some(name) = map.signal("din")
                            && let Some(data) = port.data
                        {
                            let value = if let Some(pins) = &column.pins {
                                pin_word(module, data, lo, pins, mode_width, span)
                            } else if layout.data_bits.is_empty() {
                                let part = slice_expr(module, data, hi, lo, span);
                                self.resize(module, part, mode_width, span)
                            } else {
                                spread_data(module, data, layout, lo, hi, data_pins, span)
                            };
                            match (parity > 0, map.signal("dinp")) {
                                (true, Some(pins)) => {
                                    let low = slice_expr(module, value, data_pins - 1, 0, span);
                                    let top =
                                        slice_expr(module, value, mode_width - 1, data_pins, span);
                                    inputs.push((Name::new(name), low));
                                    inputs.push((Name::new(pins), top));
                                }
                                _ => inputs.push((Name::new(name), value)),
                            }
                        }
                    }
                    if column.cascade {
                        let mut used: Vec<usize> = plan
                            .read_slots
                            .iter()
                            .chain(&plan.write_slots)
                            .copied()
                            .collect();
                        used.sort_unstable();
                        used.dedup();
                        for slot in used {
                            let Some(map) = shape.port_map.get(slot) else {
                                continue;
                            };
                            if reads_here {
                                let found = cascade_nets.iter().find(|(s, _)| *s == slot);
                                if let (Some(name), Some((_, net))) =
                                    (map.signal("cascadein"), found)
                                {
                                    let value = net_expr(module, *net, span);
                                    inputs.push((Name::new(name), value));
                                }
                            } else if let Some(name) = map.signal("cascadeout") {
                                let net = add_net(
                                    module,
                                    &format!("{base}$casc{slot}_w{w}_d{d}"),
                                    Type::bit(),
                                    span,
                                );
                                outputs.push((Name::new(name), net));
                                cascade_nets.push((slot, net));
                            }
                        }
                    }
                    // Every control input the memory leaves alone, tied low in
                    // the netlist as Vivado's netlist ties it: a read port's
                    // write enable, the resets, the output register's clock
                    // enable and reset. The fabric ties a pin nothing drives
                    // anyway, and these say so to anything that reads the
                    // netlist, a simulation first (`tools/vivado-parity/`: on
                    // Xilinx's models a pin left open floats and writes).
                    if vivado && shape.name.starts_with("RAMB") {
                        for map in &shape.port_map {
                            for role in ["we", "rst", "regce", "rstreg"] {
                                let Some(name) = map.signal(role) else {
                                    continue;
                                };
                                if inputs.iter().any(|(n, _)| n.as_str() == name) {
                                    continue;
                                }
                                let zero = const_expr(module, Const::zero(map.width(role)), span);
                                inputs.push((Name::new(name), zero));
                            }
                        }
                    }
                    let tag = match (column.cascade, reads_here) {
                        (false, _) => "",
                        (true, false) => "_lower",
                        (true, true) => "_upper",
                    };
                    let cell = add_cell(
                        module,
                        &format!("{base}$ram_w{w}_d{d}{tag}"),
                        CellKind::Blackbox(Name::new(shape.name.clone())),
                        inputs,
                        outputs,
                        span,
                    );
                    for (key, value) in &column.params {
                        module.cells[cell].params.set(key.clone(), value.clone());
                    }
                    if vivado && shape.name.starts_with("RAMB") {
                        self.vivado_port_params(module, cell, plan, column.sdp);
                    }
                    if column.cascade {
                        let side = if reads_here { "UPPER" } else { "LOWER" };
                        let mut used: Vec<usize> = plan
                            .read_slots
                            .iter()
                            .chain(&plan.write_slots)
                            .copied()
                            .collect();
                        used.sort_unstable();
                        used.dedup();
                        for slot in used {
                            let letter = if slot == 0 { 'A' } else { 'B' };
                            module.cells[cell].params.set(
                                Name::new(format!("RAM_EXTENSION_{letter}")),
                                AttrValue::String(side.to_owned()),
                            );
                        }
                    }
                    // Which block of the column's rows this is, counted as the
                    // contents are: a cascade's lower block first.
                    let slice = d * halves + half;
                    if let Some(init) = &init {
                        // Every copy holds the whole contents; this block
                        // holds its width slice of its depth slice of them.
                        let words = &layout.init;
                        let contents = match (&shape.init_params, words) {
                            (Some(params), _) if vivado && shape.name.starts_with("RAMB") => {
                                match &column.pins {
                                    Some(pins) => {
                                        // The words as the pins hold them, laid
                                        // out as a column of the whole word.
                                        let words = pin_contents(init, column, pins);
                                        let whole = BramColumnPlan {
                                            lo: 0,
                                            hi: column.mode.0 - 1,
                                            pins: None,
                                            ..column.clone()
                                        };
                                        linear_contents(
                                            &words,
                                            params,
                                            &whole,
                                            column.mode.1,
                                            slice,
                                        )
                                    }
                                    None => {
                                        linear_contents(init, params, column, column.mode.1, slice)
                                    }
                                }
                            }
                            (Some(params), Some(words)) => {
                                block_contents(init, width, params, words, column.mode, w, d)
                            }
                            _ => Vec::new(),
                        };
                        for (key, value) in contents {
                            module.cells[cell].params.set(key, value);
                        }
                    }
                    module.cells[cell].attrs.set("memory", memory_name.clone());
                }
            }
            for (index, parts) in row_parts.into_iter().enumerate() {
                let mut parts = parts;
                parts.reverse();
                let value = if parts.len() == 1 {
                    parts[0]
                } else {
                    expr(module, ExprKind::Concat(parts), span)
                };
                rows[index].push(value);
            }
        }

        // Each read port's data net is the depth slices muxed on the high
        // address bits, registered when the port is clocked.
        for (index, port) in read_ports.iter().enumerate() {
            let Some(data_net) = port.out else {
                continue;
            };
            let parts = &rows[index];
            if parts.len() == 1 {
                let value = self.resize(module, parts[0], net_width(module, data_net), span);
                add_assign(module, data_net, value, span);
                continue;
            }
            let select = self.read_select(module, port, &base, index, span);
            let out = ReadOutput {
                base: &base,
                index,
                width: net_width(module, data_net),
                span,
            };
            let value = self.mux_tree(module, parts, &select, &out);
            add_assign(module, data_net, value, span);
        }
        if let Some((out, [a, b], bits)) = split_out {
            // Port A's bits, then port B's share of what is left.
            let rest = width - bits;
            let low = net_expr(module, a, span);
            let high = net_expr(module, b, span);
            let high = slice_expr(module, high, rest - 1, 0, span);
            let value = expr(module, ExprKind::Concat(vec![high, low]), span);
            add_assign(module, out, value, span);
        }

        if let Some(first) = plan.columns.first() {
            module.memories[mem]
                .attrs
                .set("mapped_to", first.shape.name.clone());
        }
    }

    /// The parameters of a Vivado block RAM that its ports decide: each
    /// written port reads first, as Vivado's do, but a port a read shares,
    /// which takes the read's mode; an output register in the block on a
    /// port that has one; and both widths of a port nothing uses zero, as
    /// Vivado writes a single port's (`testdata/fpga/vivado/memarr/sp_*`).
    fn vivado_port_params(&self, module: &mut Module, cell: CellId, plan: &BramPlan, sdp: bool) {
        let letter = |slot: usize| if slot == 0 { 'A' } else { 'B' };
        let set = |module: &mut Module, key: String, value: AttrValue| {
            module.cells[cell].params.set(Name::new(key), value);
        };
        if sdp {
            // Vivado's simple dual port reads first on both.
            for slot in [0, 1] {
                set(
                    module,
                    format!("WRITE_MODE_{}", letter(slot)),
                    AttrValue::String("READ_FIRST".to_owned()),
                );
            }
        } else {
            // Vivado reads first on a port it writes, whatever reads it: a
            // read on the other port of the word being written then has the
            // old word, which is what the description says, where in
            // `WRITE_FIRST` UG473 calls it invalid.
            for (index, slot) in plan.write_slots.iter().enumerate() {
                let mode = plan
                    .pairs
                    .iter()
                    .find(|p| p.write == index)
                    .map_or("READ_FIRST", |p| p.mode.param());
                set(
                    module,
                    format!("WRITE_MODE_{}", letter(*slot)),
                    AttrValue::String(mode.to_owned()),
                );
            }
            if plan.single_ports {
                for slot in [0, 1] {
                    let used = plan.read_slots.contains(&slot) || plan.write_slots.contains(&slot);
                    if !used {
                        for side in ["READ", "WRITE"] {
                            set(
                                module,
                                format!("{side}_WIDTH_{}", letter(slot)),
                                AttrValue::Int(0),
                            );
                        }
                        // One port has no collision to guard against, and
                        // Vivado asks for the faster read on every block it
                        // uses one port of (`sp_*` and `rom_16384x2`).
                        set(
                            module,
                            "RDADDR_COLLISION_HWCONFIG".to_owned(),
                            AttrValue::String("PERFORMANCE".to_owned()),
                        );
                    }
                }
            }
        }
        for (index, reg) in plan.out_regs.iter().enumerate() {
            let (Some(_), Some(slot)) = (reg, plan.read_slots.get(index)) else {
                continue;
            };
            let slot = if sdp { 0 } else { *slot };
            set(module, format!("DO{}_REG", letter(slot)), AttrValue::Int(1));
        }
    }

    /// One simple-dual-port block's pins: the read on port A, the write on
    /// port B, and a word's halves on both, as Vivado wires `sdp_512x36`: bits
    /// 15:0 of a `RAMB18E1`'s 36 on `DIADI` and `DOADO`, 31:16 on `DIBDI`
    /// and `DOBDO`, 33:32 on `DIPADIP` and 35:34 on `DIPBDIP`; a
    /// `RAMB36E1`'s 72 likewise, 32 bits a side.
    #[allow(clippy::too_many_arguments)]
    fn sdp_wiring(
        &mut self,
        module: &mut Module,
        column: &BramColumnPlan,
        base: &str,
        (w, d): (u32, u32),
        ports: &SdpPorts<'_>,
        inputs: &mut Vec<(Name, ExprId)>,
        outputs: &mut Vec<(Name, NetId)>,
        row_parts: &mut [Vec<ExprId>],
    ) {
        let span = ports.span;
        let (Some(a), Some(b)) = (column.shape.port_map.first(), column.shape.port_map.get(1))
        else {
            return;
        };
        let (mode_width, _) = column.mode;
        let parity = column.layout.parity;
        let data = mode_width - parity;
        let (half, half_parity) = (data / 2, parity / 2);
        if let Some(read) = ports.read {
            if let (Some(name), Some(addr)) = (a.signal("addr"), ports.read_addr) {
                inputs.push((Name::new(name), addr));
            }
            if let (Some(name), Some(clk)) = (a.signal("clk"), read.clk) {
                inputs.push((Name::new(name), clk));
            }
            if let (Some(name), Some(en)) = (a.signal("en"), ports.read_en) {
                inputs.push((Name::new(name), en));
            }
            if let (Some(name), Some(regce)) = (a.signal("regce"), ports.regce) {
                inputs.push((Name::new(name), regce));
            }
            let mut pieces: Vec<ExprId> = Vec::new();
            for (map, role, bits, tag) in [
                (b, "doutp", half_parity, "pb"),
                (a, "doutp", half_parity, "pa"),
                (b, "dout", half, "b"),
                (a, "dout", half, "a"),
            ] {
                let Some(name) = map.signal(role) else {
                    continue;
                };
                let net = add_net(
                    module,
                    &format!("{base}$rd0{tag}_w{w}_d{d}"),
                    Type::bits(bits),
                    span,
                );
                outputs.push((Name::new(name), net));
                pieces.push(net_expr(module, net, span));
            }
            let value = expr(module, ExprKind::Concat(pieces), span);
            let part = match &column.pins {
                Some(pins) => from_pins(module, value, pins, span),
                None => slice_expr(module, value, column.hi - column.lo, 0, span),
            };
            if let Some(parts) = row_parts.first_mut() {
                parts.push(part);
            }
        }
        if let Some(write) = ports.write {
            if let (Some(name), Some(addr)) = (b.signal("addr"), ports.write_addr) {
                inputs.push((Name::new(name), addr));
            }
            if let (Some(name), Some(clk)) = (b.signal("clk"), write.clk) {
                inputs.push((Name::new(name), clk));
            }
            if let (Some(name), Some(en)) = (b.signal("en"), ports.write_en) {
                inputs.push((Name::new(name), en));
                if let Some(we) = b.signal("we") {
                    let value = match (write.lanes_en, &column.pins) {
                        (Some(lanes), Some(pins)) => {
                            lane_write_enables(module, lanes, column, pins, b.width("we"), span)
                        }
                        _ => repeat_bits(module, en, b.width("we"), span),
                    };
                    inputs.push((Name::new(we), value));
                }
            }
            if let Some(data_in) = write.data {
                let value = match &column.pins {
                    Some(pins) => pin_word(module, data_in, column.lo, pins, mode_width, span),
                    None => {
                        let part = slice_expr(module, data_in, column.hi, column.lo, span);
                        self.resize(module, part, mode_width, span)
                    }
                };
                for (map, role, hi, lo) in [
                    (a, "din", half - 1, 0),
                    (b, "din", data - 1, half),
                    (a, "dinp", data + half_parity - 1, data),
                    (b, "dinp", mode_width - 1, data + half_parity),
                ] {
                    if let Some(name) = map.signal(role) {
                        inputs.push((Name::new(name), slice_expr(module, value, hi, lo, span)));
                    }
                }
            }
        }
    }

    /// The two sides of a single port split over both ports of a block
    /// ([`vivado_split_port`]): reads and writes on port A of the word's
    /// first `bits` bits, at the block's word `{0, 1.., a}`, and on port B of
    /// the rest, zero-extended, at `{1, 1.., a}`, the bits between the top
    /// and the word's address ones, as Vivado ties them; and the two nets a
    /// side's read lands on, `bits` wide each, when the port reads.
    #[allow(clippy::type_complexity, reason = "two sides, each a read and a write")]
    fn split_ports(
        &mut self,
        module: &mut Module,
        (read, write): (&PortWiring, &PortWiring),
        (width, bits, mode_depth, total_bits): (u32, u32, u32, u32),
        base: &str,
        span: Span,
    ) -> (([PortWiring; 2], [PortWiring; 2]), Option<[NetId; 2]>) {
        let word_bits = addr_bits(u64::from(mode_depth));
        let pad = word_bits.saturating_sub(total_bits + 1);
        let address = |this: &mut Self, module: &mut Module, top: u64, low: Option<ExprId>| {
            let mut parts = vec![const_expr(module, Const::from_u64(top, 1), span)];
            if pad > 0 {
                parts.push(const_expr(module, Const::ones(pad), span));
            }
            if let Some(low) = low {
                parts.push(this.resize(module, low, total_bits, span));
            }
            Some(expr(module, ExprKind::Concat(parts), span))
        };
        // A side's share of a vector a bit per bit of the word, `bits` wide.
        let share = |this: &mut Self, module: &mut Module, value: Option<ExprId>, side: u32| {
            let value = value?;
            let lo = side * bits;
            let hi = (lo + bits).min(width) - 1;
            let part = slice_expr(module, value, hi, lo, span);
            Some(this.resize(module, part, bits, span))
        };
        let nets = read.out.map(|_| {
            [0, 1].map(|side| {
                add_net(
                    module,
                    &format!("{base}$split{side}"),
                    Type::bits(bits),
                    span,
                )
            })
        });
        let reads = [0u32, 1].map(|side| PortWiring {
            low: address(self, module, u64::from(side), read.low),
            high: None,
            high_bits: 0,
            clk: read.clk,
            en: read.en,
            lanes_en: None,
            data: None,
            out: nets.map(|n| n[side as usize]),
        });
        let writes = [0u32, 1].map(|side| PortWiring {
            low: address(self, module, u64::from(side), write.low),
            high: None,
            high_bits: 0,
            clk: write.clk,
            en: write.en,
            lanes_en: share(self, module, write.lanes_en, side),
            data: share(self, module, write.data, side),
            out: None,
        });
        ((reads, writes), nets)
    }

    /// The signals of one memory port, in the form the block wiring needs.
    fn port_wiring(
        &mut self,
        module: &mut Module,
        cell: CellId,
        local_bits: u32,
        high_bits: u32,
        span: Span,
    ) -> PortWiring {
        let cell = &module.cells[cell];
        let addr = cell.input("addr");
        let clk = cell.input("clk");
        let en = cell.input("en");
        let data = cell.input("data");
        let out = cell.output("data");
        // A port may carry fewer address bits than the memory needs; use
        // what it has rather than slicing past its end.
        let available = addr.map_or(0, |a| expr_width(module, a));
        let local = local_bits.min(available);
        let high_count = high_bits.min(available.saturating_sub(local));
        let low = match addr {
            Some(a) if local > 0 => Some(slice_expr(module, a, local - 1, 0, span)),
            _ => None,
        };
        let high = match addr {
            Some(a) if high_count > 0 => {
                Some(slice_expr(module, a, local + high_count - 1, local, span))
            }
            _ => None,
        };
        // An enable per bit enables the block when any bit is enabled; its
        // write enables take the bits.
        let (en, lanes_en) = match en {
            Some(e) if expr_width(module, e) > 1 => {
                let any = add_net(module, "bram$any", Type::bit(), span);
                add_cell(
                    module,
                    "bram$or",
                    CellKind::ReduceOr,
                    vec![(Name::new("a"), e)],
                    vec![(Name::new("y"), any)],
                    span,
                );
                (Some(net_expr(module, any, span)), Some(e))
            }
            other => (other, None),
        };
        PortWiring {
            low,
            high,
            high_bits: high_count,
            clk,
            en,
            lanes_en,
            data,
            out,
        }
    }

    /// The address a block sees, zero-extended to the primitive's width.
    ///
    /// A mode whose word address starts above bit 0 of the address port
    /// ([`BramModeLayout::addr_low`]) gets the word address, as wide as
    /// the mode's depth needs, shifted up to there, with the bits below
    /// tied to the mode's pad.
    fn block_addr(
        &mut self,
        module: &mut Module,
        port: &PortWiring,
        prim_addr_bits: u32,
        layout: &BramModeLayout,
        mode_depth: u32,
        span: Span,
    ) -> ExprId {
        if layout.addr_low == 0 {
            return match port.low {
                Some(addr) => self.resize(module, addr, prim_addr_bits, span),
                None => const_expr(module, Const::zero(prim_addr_bits.max(1)), span),
            };
        }
        let word_bits = addr_bits(u64::from(mode_depth)).max(1);
        let word = match port.low {
            Some(addr) => self.resize(module, addr, word_bits, span),
            None => const_expr(module, Const::zero(word_bits), span),
        };
        let pad = layout
            .addr_pad
            .clone()
            .unwrap_or_else(|| Const::zero(layout.addr_low));
        let pad = const_expr(module, pad, span);
        let pad = self.resize(module, pad, layout.addr_low, span);
        let joined = expr(module, ExprKind::Concat(vec![word, pad]), span);
        self.resize(module, joined, prim_addr_bits, span)
    }

    /// The enable a block at depth slice `d` sees: the port's enable and
    /// the high address bits matching `d`.
    fn block_enable(
        &mut self,
        module: &mut Module,
        port: &PortWiring,
        d: u32,
        span: Span,
    ) -> ExprId {
        let enable = match port.en {
            Some(en) => en,
            None => const_expr(module, Const::ones(1), span),
        };
        let Some(high) = port.high else {
            return enable;
        };
        if port.high_bits == 0 {
            return enable;
        }
        let want = const_expr(module, Const::from_u64(u64::from(d), port.high_bits), span);
        let hit = add_net(module, "bram$sel", Type::bit(), span);
        add_cell(
            module,
            "bram$eq",
            CellKind::Eq,
            vec![(Name::new("a"), high), (Name::new("b"), want)],
            vec![(Name::new("y"), hit)],
            span,
        );
        let hit_expr = net_expr(module, hit, span);
        let gated = add_net(module, "bram$en", Type::bit(), span);
        add_cell(
            module,
            "bram$and",
            CellKind::And,
            vec![(Name::new("a"), enable), (Name::new("b"), hit_expr)],
            vec![(Name::new("y"), gated)],
            span,
        );
        net_expr(module, gated, span)
    }

    /// The select bits the output mux uses: the read port's high address
    /// bits, registered when the port is clocked so that the mux follows
    /// the data out of the block.
    fn read_select(
        &mut self,
        module: &mut Module,
        port: &PortWiring,
        base: &str,
        index: usize,
        span: Span,
    ) -> Vec<ExprId> {
        let Some(high) = port.high else {
            return Vec::new();
        };
        let high_bits = port.high_bits;
        let source = match port.clk {
            Some(clk) => {
                let q = add_net(
                    module,
                    &format!("{base}$rd{index}_sel"),
                    Type::bits(high_bits),
                    span,
                );
                let mut inputs = vec![(Name::new("clk"), clk), (Name::new("d"), high)];
                let has_enable = port.en.is_some();
                if let Some(en) = port.en {
                    inputs.push((Name::new("en"), en));
                }
                add_cell(
                    module,
                    &format!("{base}$rd{index}_selff"),
                    CellKind::Dff {
                        clk_pos: true,
                        has_enable,
                        reset: None,
                    },
                    inputs,
                    vec![(Name::new("q"), q)],
                    span,
                );
                net_expr(module, q, span)
            }
            None => high,
        };
        (0..high_bits)
            .map(|bit| slice_expr(module, source, bit, bit, span))
            .collect()
    }

    /// A balanced tree of `Mux` cells selecting one of `parts`.
    fn mux_tree(
        &mut self,
        module: &mut Module,
        parts: &[ExprId],
        select: &[ExprId],
        out: &ReadOutput<'_>,
    ) -> ExprId {
        let span = out.span;
        if parts.len() == 1 || select.is_empty() {
            return self.resize(module, parts[0], out.width, span);
        }
        let level = select.len() - 1;
        let half = 1usize << level;
        let low = self.mux_tree_part(module, parts, 0, half, &select[..level], out);
        let high = self.mux_tree_part(module, parts, half, parts.len(), &select[..level], out);
        let net = add_net(
            module,
            &format!("{}$rd{}_mux", out.base, out.index),
            Type::bits(out.width),
            span,
        );
        add_cell(
            module,
            &format!("{}$rd{}_muxcell", out.base, out.index),
            CellKind::Mux,
            vec![
                (Name::new("a"), low),
                (Name::new("b"), high),
                (Name::new("s"), select[level]),
            ],
            vec![(Name::new("y"), net)],
            span,
        );
        net_expr(module, net, span)
    }

    /// One half of [`Mapper::mux_tree`]; an absent half reads as `x`,
    /// which is what an out-of-range address gives.
    fn mux_tree_part(
        &mut self,
        module: &mut Module,
        parts: &[ExprId],
        start: usize,
        end: usize,
        select: &[ExprId],
        out: &ReadOutput<'_>,
    ) -> ExprId {
        if start >= parts.len() {
            return const_expr(module, Const::x(out.width), out.span);
        }
        let slice = &parts[start..end.min(parts.len())];
        self.mux_tree(module, slice, select, out)
    }

    /// Zero-extends or truncates `value` to `width`.
    fn resize(&mut self, module: &mut Module, value: ExprId, width: u32, span: Span) -> ExprId {
        if expr_width(module, value) == width {
            return value;
        }
        expr(
            module,
            ExprKind::Resize {
                expr: value,
                width,
                signed: false,
            },
            span,
        )
    }

    // --- memories that stay in logic ----------------------------------------

    /// The device's distributed RAM primitive and its shape, when it
    /// declares one Reticle can wire up.
    ///
    /// The shape is read off the port map rather than declared
    /// separately: the block is as wide as it has `dout` pins and as
    /// deep as its `raddr` pins address, which for an ECP5
    /// `TRELLIS_DPR16X4` is four bits wide and sixteen deep. A `lutram`
    /// line without those port names is a primitive the database records
    /// but cannot connect, and the fallback then uses flip-flops.
    fn lutram_shape(&self) -> Option<LutRamShape> {
        let bel = self.device.bel(BelRole::LutRam)?;
        if !bel.has_ports(&["wclk", "we", "waddr", "din", "raddr", "dout"]) {
            return None;
        }
        let width = u32::try_from(bel.port_names("dout").len()).ok()?;
        let addr_bits = u32::try_from(bel.port_names("raddr").len()).ok()?;
        if width == 0
            || addr_bits == 0
            || addr_bits >= 31
            || bel.port_names("din").len() != bel.port_names("dout").len()
            || bel.port_names("waddr").len() != bel.port_names("raddr").len()
        {
            return None;
        }
        Some(LutRamShape {
            bel: bel.clone(),
            width,
            addr_bits,
        })
    }

    /// Builds a memory the block RAM step turned down out of logic, and
    /// returns the port cells that became part of it.
    ///
    /// `None` leaves the memory alone, which only happens for the cases
    /// the report names: contents that flip-flops cannot be preloaded
    /// with, a write that is not clocked, two write ports on different
    /// clocks, or a memory so large that building it from logic would be
    /// a worse answer than saying it does not fit.
    fn lower_memory(&mut self, module: &mut Module, mem: MemoryId) -> Option<Vec<CellId>> {
        let memory = module.memories.get(mem)?;
        let name = memory.name.as_str().to_owned();
        let span = memory.span;
        let width = memory.elem.width().unwrap_or(0);
        let depth = memory.size;
        let has_init = memory.init.as_ref().is_some_and(|v| !v.is_empty());
        let init = memory.init.clone().unwrap_or_default();
        // A `ram_style` naming logic is an instruction, not a hint, so it
        // lifts the size limit the same way `ram_style = "block"` lifts
        // the block RAM threshold.
        let asked_for_logic = memory
            .attrs
            .get("ram_style")
            .and_then(AttrValue::as_str)
            .is_some_and(|style| {
                matches!(
                    style.to_ascii_lowercase().as_str(),
                    "distributed" | "logic" | "registers" | "ff" | "flops"
                )
            });

        let mut reads: Vec<CellId> = Vec::new();
        let mut writes: Vec<CellId> = Vec::new();
        for (id, cell) in module.cells.iter() {
            match &cell.kind {
                CellKind::MemRdPort { mem: m, .. } if *m == mem => reads.push(id),
                CellKind::MemWrPort { mem: m, .. } if *m == mem => writes.push(id),
                _ => {}
            }
        }
        // Nothing reads it, or it holds nothing: it has no effect, so it
        // goes away with its ports rather than being built.
        if reads.is_empty() || width == 0 || depth == 0 {
            self.record_fallback(&name, "logic", None, 0);
            let mut replaced = reads;
            replaced.extend(writes);
            return Some(replaced);
        }
        let Ok(rows_wanted) = usize::try_from(depth) else {
            self.decline_lowering(&name, "it has more words than this machine can count", span);
            return None;
        };
        // The limit is on what would be built: a flip-flop per bit, or a
        // distributed RAM block per block's worth of words and bits for
        // each read port, which holds as many bits as it has.
        let vivado = self.options.vivado_memories && writes.len() == 1 && self.has_vivado_lutram();
        // A single port, as Vivado builds one: a single-port primitive a bit.
        let single = vivado && self.single_port_lutram(module, &reads, &writes);
        let shape = self.lutram_shape().filter(|_| writes.len() == 1 && !vivado);
        let bits = u64::from(width) * depth;
        let lane = module.memories[mem]
            .attrs
            .get(super::lanes::LANE_OF)
            .is_some();
        let cells = match &shape {
            _ if single => u64::from(width) * depth.div_ceil(vivado_single_lutram_words(depth).0),
            _ if vivado => {
                let (words, pieces) = vivado_lutram_plan(width, depth, lane);
                pieces.len() as u64 * depth.div_ceil(words) * reads.len() as u64
            }
            Some(shape) => {
                let words = 1u64 << shape.addr_bits;
                let blocks = depth.div_ceil(words) * u64::from(width.div_ceil(shape.width));
                blocks * reads.len() as u64
            }
            None => bits,
        };
        if !asked_for_logic && cells > self.options.max_logic_bits {
            let what = match &shape {
                Some(shape) => format!("{cells} `{}` blocks", shape.bel.name),
                None => format!("{bits} bits"),
            };
            self.decline_lowering(
                &name,
                &format!(
                    "{what} is over the {} bit limit for building a memory out of logic",
                    self.options.max_logic_bits
                ),
                span,
            );
            return None;
        }

        // The write side decides the storage: its clock drives every
        // flip-flop, and a distributed RAM has exactly one write port.
        let mut write_clk: Option<ExprId> = None;
        for id in &writes {
            let cell = &module.cells[*id];
            let Some(clk) = cell.input("clk") else {
                self.decline_lowering(
                    &name,
                    "a write port is not clocked, so it is a latch array rather than a register \
                     file",
                    span,
                );
                return None;
            };
            let same = write_clk.is_none_or(|first| {
                module.exprs.get(first).and_then(Expr::as_net)
                    == module.exprs.get(clk).and_then(Expr::as_net)
            });
            if !same {
                self.decline_lowering(
                    &name,
                    "its write ports are on different clocks, which one array of flip-flops \
                     cannot serve",
                    span,
                );
                return None;
            }
            write_clk = Some(clk);
        }
        if has_init && !writes.is_empty() && !vivado {
            self.decline_lowering(
                &name,
                "it has initial contents, which flip-flops built from logic cannot be loaded \
                 with",
                span,
            );
            return None;
        }

        let plan = LogicPlan {
            name: name.clone(),
            span,
            width,
            rows_wanted,
            init,
            lane,
        };
        if single {
            let cells =
                self.emit_vivado_single_lutram(module, &plan, reads[0], writes[0], write_clk);
            let primitive = vivado_single_lutram_words(depth).1;
            self.record_fallback(
                &name,
                "distributed LUT RAM",
                Some(primitive.to_owned()),
                cells,
            );
            let mut replaced = reads;
            replaced.extend(writes);
            return Some(replaced);
        }
        if vivado {
            let cells = self.emit_vivado_lutram(module, &plan, &reads, &writes, write_clk);
            let names = vivado_lutram_names(width, depth, lane);
            self.record_fallback(&name, "distributed LUT RAM", Some(names), cells);
            let mut replaced = reads;
            replaced.extend(writes);
            return Some(replaced);
        }
        let cells = match &shape {
            Some(shape) => self.emit_lutram(module, &plan, shape, &reads, &writes, write_clk),
            None => self.emit_registers(module, &plan, &reads, &writes, write_clk),
        };
        match &shape {
            Some(shape) => {
                self.record_fallback(
                    &name,
                    "distributed LUT RAM",
                    Some(shape.bel.name.clone()),
                    cells,
                );
            }
            None if writes.is_empty() => self.record_fallback(&name, "logic", None, 0),
            None => self.record_fallback(&name, "flip-flops", None, cells),
        }
        let mut replaced = reads;
        replaced.extend(writes);
        Some(replaced)
    }

    /// Records a memory the fallback could not build either, with the
    /// reason, so that the netlist check's complaint has an explanation
    /// beside it.
    fn decline_lowering(&mut self, name: &str, why: &str, span: Span) {
        self.diags.push(
            Diagnostic::warning(format!("memory `{name}` is left as a memory: {why}"))
                .with_code(NO_BLOCK_RAM)
                .with_span(span)
                .with_note(
                    "a place-and-route tool takes primitives only, so the design will not build \
                     as it stands",
                ),
        );
        if let Some(entry) = self
            .report
            .bram_fallbacks
            .iter_mut()
            .rev()
            .find(|f| f.memory == name)
        {
            entry.reason = format!("{}; {why}", entry.reason);
        }
        self.note(format!("memory `{name}` stays generic: {why}"));
    }

    /// The signals of one memory port, for the logic fallback.
    fn logic_port(&mut self, module: &Module, cell: CellId) -> LogicPort {
        let cell = &module.cells[cell];
        LogicPort {
            addr: cell.input("addr"),
            clk: cell.input("clk"),
            en: cell.input("en"),
            data: cell.input("data"),
            out: cell.output("data"),
        }
    }

    /// True when the port's address selects row `row`, and its enable is
    /// on.
    fn row_hit(
        &mut self,
        module: &mut Module,
        port: &LogicPort,
        row: u64,
        bits: u32,
        span: Span,
    ) -> ExprId {
        let enable = match port.en {
            Some(en) => en,
            None => const_expr(module, Const::ones(1), span),
        };
        if bits == 0 {
            return enable;
        }
        let Some(addr) = port.addr else { return enable };
        let want = const_expr(module, Const::from_u64(row, bits), span);
        let selected = slice_expr(module, addr, bits - 1, 0, span);
        let hit = add_net(module, "mem$sel", Type::bit(), span);
        add_cell(
            module,
            "mem$eq",
            CellKind::Eq,
            vec![(Name::new("a"), selected), (Name::new("b"), want)],
            vec![(Name::new("y"), hit)],
            span,
        );
        let hit = net_expr(module, hit, span);
        let gated = add_net(module, "mem$we", Type::bit(), span);
        add_cell(
            module,
            "mem$and",
            CellKind::And,
            vec![(Name::new("a"), enable), (Name::new("b"), hit)],
            vec![(Name::new("y"), gated)],
            span,
        );
        net_expr(module, gated, span)
    }

    /// Drives one read port's net with `value`, through an output
    /// register when the port is clocked.
    fn finish_read(
        &mut self,
        module: &mut Module,
        plan: &LogicPlan,
        port: &LogicPort,
        index: usize,
        value: ExprId,
    ) {
        let Some(out) = port.out else { return };
        let span = plan.span;
        let want = net_width(module, out);
        let value = self.resize(module, value, want, span);
        let Some(clk) = port.clk.filter(|_| port.out.is_some()) else {
            add_assign(module, out, value, span);
            return;
        };
        let mut inputs = vec![(Name::new("clk"), clk), (Name::new("d"), value)];
        let has_enable = port.en.is_some();
        if let Some(en) = port.en {
            inputs.push((Name::new("en"), en));
        }
        add_cell(
            module,
            &format!("{}$rd{index}_q", plan.name),
            CellKind::Dff {
                clk_pos: true,
                has_enable,
                reset: None,
            },
            inputs,
            vec![(Name::new("q"), out)],
            span,
        );
    }

    /// The multiplexer selecting one of `rows` on the low bits of a read
    /// port's address.
    fn row_mux(
        &mut self,
        module: &mut Module,
        plan: &LogicPlan,
        port: &LogicPort,
        index: usize,
        rows: &[ExprId],
        bits: u32,
    ) -> ExprId {
        let span = plan.span;
        if rows.len() == 1 || bits == 0 {
            return rows[0];
        }
        let select: Vec<ExprId> = match port.addr {
            Some(addr) => (0..bits)
                .map(|bit| slice_expr(module, addr, bit, bit, span))
                .collect(),
            None => Vec::new(),
        };
        let out = ReadOutput {
            base: &plan.name,
            index,
            width: plan.width,
            span,
        };
        self.mux_tree(module, rows, &select, &out)
    }

    /// One flip-flop array: a register per word, a decoded write enable
    /// and a read multiplexer.
    ///
    /// A memory with no write port at all is a ROM, and then every row
    /// is a constant from the memory's initial contents rather than a
    /// register, so nothing is stored and only the multiplexer is built.
    fn emit_registers(
        &mut self,
        module: &mut Module,
        plan: &LogicPlan,
        reads: &[CellId],
        writes: &[CellId],
        write_clk: Option<ExprId>,
    ) -> u32 {
        let span = plan.span;
        let bits = addr_bits(plan.rows_wanted as u64);
        let write_ports: Vec<LogicPort> = writes
            .iter()
            .map(|id| self.logic_port(module, *id))
            .collect();
        let read_ports: Vec<LogicPort> = reads
            .iter()
            .map(|id| self.logic_port(module, *id))
            .collect();

        let mut rows: Vec<ExprId> = Vec::with_capacity(plan.rows_wanted);
        let mut flops = 0u32;
        for row in 0..plan.rows_wanted {
            if write_ports.is_empty() {
                rows.push(plan.constant_row(module, row, span));
                continue;
            }
            let q = add_net(
                module,
                &format!("{}$w{row}", plan.name),
                Type::bits(plan.width),
                span,
            );
            let q_expr = net_expr(module, q, span);
            // The word a write leaves behind: the last port that hits
            // this row wins, as the last assignment of a process does.
            let mut value = q_expr;
            let mut enable: Option<ExprId> = None;
            for port in &write_ports {
                let hit = self.row_hit(module, port, row as u64, bits, span);
                if let Some(data) = port.data {
                    let data = self.resize(module, data, plan.width, span);
                    let next = add_net(
                        module,
                        &format!("{}$w{row}_d", plan.name),
                        Type::bits(plan.width),
                        span,
                    );
                    add_cell(
                        module,
                        &format!("{}$w{row}_mux", plan.name),
                        CellKind::Mux,
                        vec![
                            (Name::new("a"), value),
                            (Name::new("b"), data),
                            (Name::new("s"), hit),
                        ],
                        vec![(Name::new("y"), next)],
                        span,
                    );
                    value = net_expr(module, next, span);
                }
                enable = Some(match enable {
                    None => hit,
                    Some(previous) => {
                        let any = add_net(module, "mem$any", Type::bit(), span);
                        add_cell(
                            module,
                            "mem$or",
                            CellKind::Or,
                            vec![(Name::new("a"), previous), (Name::new("b"), hit)],
                            vec![(Name::new("y"), any)],
                            span,
                        );
                        net_expr(module, any, span)
                    }
                });
            }
            let mut inputs = vec![
                (
                    Name::new("clk"),
                    write_clk.unwrap_or_else(|| const_expr(module, Const::zero(1), span)),
                ),
                (Name::new("d"), value),
            ];
            let has_enable = enable.is_some();
            if let Some(enable) = enable {
                inputs.push((Name::new("en"), enable));
            }
            add_cell(
                module,
                &format!("{}$ff{row}", plan.name),
                CellKind::Dff {
                    clk_pos: true,
                    has_enable,
                    reset: None,
                },
                inputs,
                vec![(Name::new("q"), q)],
                span,
            );
            flops += plan.width;
            rows.push(q_expr);
        }
        for (index, port) in read_ports.iter().enumerate() {
            let value = self.row_mux(module, plan, port, index, &rows, bits);
            self.finish_read(module, plan, port, index, value);
        }
        flops
    }

    /// One array of the device's distributed RAM primitive per read
    /// port.
    ///
    /// The primitive has one write port and one asynchronous read port,
    /// so several readers means several copies of the contents, each
    /// written from the one write port — the same duplication a vendor
    /// flow applies, and the same one [`Mapper::block_ram`] applies to a
    /// register file.
    fn emit_lutram(
        &mut self,
        module: &mut Module,
        plan: &LogicPlan,
        shape: &LutRamShape,
        reads: &[CellId],
        writes: &[CellId],
        write_clk: Option<ExprId>,
    ) -> u32 {
        let span = plan.span;
        let write = self.logic_port(module, writes[0]);
        let read_ports: Vec<LogicPort> = reads
            .iter()
            .map(|id| self.logic_port(module, *id))
            .collect();
        let banks = div_ceil_u32(plan.width, shape.width);
        let total = addr_bits(plan.rows_wanted as u64);
        let low = shape.addr_bits.min(total);
        let high = total - low;
        let rows = 1usize << high;
        let waddr = write
            .addr
            .map(|addr| self.resize_low(module, addr, low, span));
        let clk = write_clk.unwrap_or_else(|| const_expr(module, Const::zero(1), span));

        let mut built = 0u32;
        for (index, port) in read_ports.iter().enumerate() {
            let raddr = port
                .addr
                .map(|addr| self.resize_low(module, addr, low, span));
            let mut row_values: Vec<ExprId> = Vec::with_capacity(rows);
            for row in 0..rows {
                let we = self.row_hit_high(module, &write, row as u64, high, low, span);
                let mut parts: Vec<ExprId> = Vec::with_capacity(banks as usize);
                for bank in 0..banks {
                    let lo = bank * shape.width;
                    let hi = ((bank + 1) * shape.width - 1).min(plan.width - 1);
                    let mut inputs: Vec<(Name, ExprId)> = Vec::new();
                    let mut outputs: Vec<(Name, NetId)> = Vec::new();
                    inputs.push((Name::new(shape.bel.port("wclk").unwrap_or("WCK")), clk));
                    inputs.push((Name::new(shape.bel.port("we").unwrap_or("WRE")), we));
                    for (bit, pin) in shape.bel.port_names("waddr").iter().enumerate() {
                        let value = self.addr_bit(module, waddr, bit, span);
                        inputs.push((Name::new(*pin), value));
                    }
                    for (bit, pin) in shape.bel.port_names("raddr").iter().enumerate() {
                        let value = self.addr_bit(module, raddr, bit, span);
                        inputs.push((Name::new(*pin), value));
                    }
                    let data = write.data.map(|data| {
                        let part = slice_expr(module, data, hi, lo, span);
                        self.resize(module, part, shape.width, span)
                    });
                    for (bit, pin) in shape.bel.port_names("din").iter().enumerate() {
                        let bit = u32::try_from(bit).unwrap_or(0);
                        let value = match data {
                            Some(data) => slice_expr(module, data, bit, bit, span),
                            None => const_expr(module, Const::zero(1), span),
                        };
                        inputs.push((Name::new(*pin), value));
                    }
                    let mut bits: Vec<ExprId> = Vec::new();
                    for (bit, pin) in shape.bel.port_names("dout").iter().enumerate() {
                        let net = add_net(
                            module,
                            &format!("{}$rd{index}_r{row}_b{bank}_{bit}", plan.name),
                            Type::bit(),
                            span,
                        );
                        outputs.push((Name::new(*pin), net));
                        bits.push(net_expr(module, net, span));
                    }
                    let cell = add_cell(
                        module,
                        &format!("{}$dpr{index}_{row}_{bank}", plan.name),
                        CellKind::Blackbox(Name::new(shape.bel.name.clone())),
                        inputs,
                        outputs,
                        span,
                    );
                    for (key, value) in &shape.bel.params {
                        module.cells[cell].params.set(key.clone(), value.clone());
                    }
                    module.cells[cell].attrs.set("memory", plan.name.clone());
                    built += 1;
                    bits.truncate(usize::try_from(hi - lo + 1).unwrap_or(0));
                    bits.reverse();
                    parts.push(expr(module, ExprKind::Concat(bits), span));
                }
                parts.reverse();
                let value = if parts.len() == 1 {
                    parts[0]
                } else {
                    expr(module, ExprKind::Concat(parts), span)
                };
                row_values.push(value);
            }
            let value = self.mux_high(module, plan, port, index, &row_values, (low, high));
            self.finish_read(module, plan, port, index, value);
        }
        built
    }

    /// Whether the device declares every shape [`Mapper::emit_vivado_lutram`]
    /// builds with.
    fn has_vivado_lutram(&self) -> bool {
        ["RAM32M", "RAM32X1D", "RAM64M", "RAM64X1D", "RAM128X1D"]
            .iter()
            .all(|name| {
                self.device
                    .bels
                    .iter()
                    .any(|b| b.role == BelRole::LutRam && b.name == *name)
            })
    }

    /// The bits of memory `mem` as Vivado counts them against
    /// [`VIVADO_MIN_BRAM_BITS`]: its depth rounded up to a power of two, by
    /// its width less every bit each write port writes as a constant zero,
    /// for a memory with no initial contents.
    fn vivado_bram_bits(&self, module: &Module, mem: MemoryId, width: u32, depth: u64) -> u64 {
        let has_init = module.memories[mem]
            .init
            .as_ref()
            .is_some_and(|v| !v.is_empty());
        let mut zero = vec![!has_init; width as usize];
        let view = crate::ir::emit::BitView::new(module).ok();
        let mut writes = 0;
        for (_, cell) in module.cells.iter() {
            let CellKind::MemWrPort { mem: m, .. } = &cell.kind else {
                continue;
            };
            if *m != mem {
                continue;
            }
            writes += 1;
            let bits = match (&view, cell.input("data")) {
                (Some(view), Some(data)) => view.expr_bits(data).unwrap_or_default(),
                _ => Vec::new(),
            };
            for (at, flag) in zero.iter_mut().enumerate() {
                let constant = bits.get(at).is_some_and(|bit| {
                    matches!(bit, crate::ir::emit::SigBit::Const(crate::logic::Bit::Zero))
                });
                *flag &= constant;
            }
        }
        let trimmed = if writes == 0 {
            0
        } else {
            u64::try_from(zero.iter().filter(|z| **z).count()).unwrap_or(0)
        };
        depth.next_power_of_two() * (u64::from(width) - trimmed)
    }

    /// One copy per read port of a memory, built of the distributed RAM
    /// shapes Vivado uses for it ([`vivado_lutram_plan`]), the write port's
    /// address on the shapes' write address and each read port's on their
    /// read ports. Initial contents go into each shape's `INIT`, where Vivado
    /// puts them (`xray::lutram`).
    fn emit_vivado_lutram(
        &mut self,
        module: &mut Module,
        plan: &LogicPlan,
        reads: &[CellId],
        writes: &[CellId],
        write_clk: Option<ExprId>,
    ) -> u32 {
        let span = plan.span;
        let width = plan.width;
        let depth = plan.rows_wanted as u64;
        let write = self.logic_port(module, writes[0]);
        let read_ports: Vec<LogicPort> = reads
            .iter()
            .map(|id| self.logic_port(module, *id))
            .collect();
        let (words, pieces) = vivado_lutram_plan(width, depth, plan.lane);
        let total = addr_bits(depth);
        let low = addr_bits(words).min(total);
        let high = total - low;
        let rows = 1usize << high;
        let clk = write_clk.unwrap_or_else(|| const_expr(module, Const::zero(1), span));
        let data_width = write.data.map_or(0, |d| expr_width(module, d));
        let data: Vec<ExprId> = (0..width)
            .map(|bit| match write.data {
                Some(d) if bit < data_width => slice_expr(module, d, bit, bit, span),
                _ => const_expr(module, Const::zero(1), span),
            })
            .collect();
        let zero = const_expr(module, Const::zero(1), span);
        let init_bit = |word: u64, bit: u32| -> bool {
            usize::try_from(word)
                .ok()
                .and_then(|w| plan.init.get(w))
                .and_then(|c| c.get(bit))
                .is_some_and(|b| b == crate::logic::Bit::One)
        };

        let mut built = 0u32;
        for (index, port) in read_ports.iter().enumerate() {
            let mut row_values: Vec<ExprId> = Vec::with_capacity(rows);
            for row in 0..rows {
                let we = self.row_hit_high(module, &write, row as u64, high, low, span);
                let mut out: Vec<Option<ExprId>> = vec![None; width as usize];
                for (piece_index, (piece, first)) in pieces.iter().enumerate() {
                    let n = piece.addr_bits();
                    let waddr = self.addr_vec(module, write.addr, n.min(low), n, span);
                    let raddr = self.addr_vec(module, port.addr, n.min(low), n, span);
                    let bit_of = |at: u32| data.get(at as usize).copied().unwrap_or(zero);
                    let mut inputs: Vec<(Name, ExprId)> =
                        vec![(Name::new("WCLK"), clk), (Name::new("WE"), we)];
                    let mut outputs: Vec<(Name, NetId)> = Vec::new();
                    let mut params: Vec<(String, Const)> = Vec::new();
                    let tag = format!("{}$lr{index}_r{row}_p{piece_index}", plan.name);
                    // Word `k` of this bank, which is word `row * words + k`.
                    let word = |k: u64| row as u64 * words + k;
                    match piece {
                        LutRamPiece::M32 | LutRamPiece::M64 => {
                            let per = if *piece == LutRamPiece::M32 { 2 } else { 1 };
                            for port_name in ["A", "B", "C"] {
                                inputs.push((Name::new(format!("ADDR{port_name}")), raddr));
                            }
                            inputs.push((Name::new("ADDRD"), waddr));
                            for (p, port_name) in ["A", "B", "C", "D"].iter().enumerate() {
                                let p = u32::try_from(p).unwrap_or(0);
                                let bits: Vec<u32> =
                                    (0..per).map(|k| first + p * per + k).collect();
                                let used = |b: u32| p < 3 && b < width;
                                // A port nothing reads is written zero, as
                                // Vivado writes it, but for `D`'s first bit when
                                // `C`'s is zero too: Vivado then takes `C`'s data
                                // from `D`'s, which this flow's bel does not, and
                                // leaves its route to `CI` going nowhere. So that
                                // one is the piece's first bit, routed already.
                                let c_low_unused = first + 2 * per >= width;
                                let spare = |k: usize| {
                                    if p == 3 && k == 0 && c_low_unused {
                                        bit_of(*first)
                                    } else {
                                        zero
                                    }
                                };
                                let value = if per == 1 {
                                    if used(bits[0]) {
                                        bit_of(bits[0])
                                    } else {
                                        spare(0)
                                    }
                                } else {
                                    let parts: Vec<ExprId> = bits
                                        .iter()
                                        .enumerate()
                                        .rev()
                                        .map(|(k, b)| if used(*b) { bit_of(*b) } else { spare(k) })
                                        .collect();
                                    expr(module, ExprKind::Concat(parts), span)
                                };
                                inputs.push((Name::new(format!("DI{port_name}")), value));
                                let net = add_net(
                                    module,
                                    &format!("{tag}_do{port_name}"),
                                    if per == 1 {
                                        Type::bit()
                                    } else {
                                        Type::bits(per)
                                    },
                                    span,
                                );
                                outputs.push((Name::new(format!("DO{port_name}")), net));
                                let whole = net_expr(module, net, span);
                                for (k, b) in bits.iter().enumerate() {
                                    if !used(*b) {
                                        continue;
                                    }
                                    let k = u32::try_from(k).unwrap_or(0);
                                    out[*b as usize] = Some(if per == 1 {
                                        whole
                                    } else {
                                        slice_expr(module, whole, k, k, span)
                                    });
                                }
                                if p < 3 {
                                    let mut init = Vec::new();
                                    for w in 0..(1u64 << n) {
                                        for b in &bits {
                                            init.push(if used(*b) && init_bit(word(w), *b) {
                                                crate::logic::Bit::One
                                            } else {
                                                crate::logic::Bit::Zero
                                            });
                                        }
                                    }
                                    params.push((
                                        format!("INIT_{port_name}"),
                                        Const::from_bits(&init),
                                    ));
                                }
                            }
                        }
                        LutRamPiece::D32 | LutRamPiece::D64 | LutRamPiece::D128 => {
                            if *piece == LutRamPiece::D128 {
                                inputs.push((Name::new("A"), waddr));
                                inputs.push((Name::new("DPRA"), raddr));
                            } else {
                                for i in 0..n {
                                    let w = self.addr_bit_within(module, write.addr, i, low, span);
                                    let r = self.addr_bit_within(module, port.addr, i, low, span);
                                    inputs.push((Name::new(format!("A{i}")), w));
                                    inputs.push((Name::new(format!("DPRA{i}")), r));
                                }
                            }
                            inputs.push((Name::new("D"), bit_of(*first)));
                            let net = add_net(module, &format!("{tag}_dpo"), Type::bit(), span);
                            outputs.push((Name::new("DPO"), net));
                            out[*first as usize] = Some(net_expr(module, net, span));
                            let init: Vec<crate::logic::Bit> = (0..(1u64 << n))
                                .map(|w| {
                                    if init_bit(word(w), *first) {
                                        crate::logic::Bit::One
                                    } else {
                                        crate::logic::Bit::Zero
                                    }
                                })
                                .collect();
                            params.push(("INIT".to_owned(), Const::from_bits(&init)));
                        }
                    }
                    let cell = add_cell(
                        module,
                        &tag,
                        CellKind::Blackbox(Name::new(piece.primitive())),
                        inputs,
                        outputs,
                        span,
                    );
                    if !plan.init.is_empty() {
                        for (key, value) in params {
                            module.cells[cell].params.set(key, AttrValue::Const(value));
                        }
                    }
                    module.cells[cell].attrs.set("memory", plan.name.clone());
                    built += 1;
                }
                let mut bits: Vec<ExprId> = out.into_iter().map(|b| b.unwrap_or(zero)).collect();
                bits.reverse();
                let value = if bits.len() == 1 {
                    bits[0]
                } else {
                    expr(module, ExprKind::Concat(bits), span)
                };
                row_values.push(value);
            }
            let value = self.mux_high(module, plan, port, index, &row_values, (low, high));
            self.finish_read(module, plan, port, index, value);
        }
        built
    }

    /// Whether a memory of one write and one read port is a single port: the
    /// read at the write's address, bit for bit, and the device has every
    /// single-port distributed RAM [`vivado_single_lutram_words`] picks from.
    fn single_port_lutram(&self, module: &Module, reads: &[CellId], writes: &[CellId]) -> bool {
        use crate::ir::emit::{BitView, SigBit};
        let ([read], [write]) = (reads, writes) else {
            return false;
        };
        let has = |name: &str| {
            self.device
                .bels
                .iter()
                .any(|b| b.role == BelRole::LutRam && b.name == name)
        };
        if !["RAM32X1S", "RAM64X1S", "RAM128X1S", "RAM256X1S"]
            .iter()
            .all(|name| has(name))
        {
            return false;
        }
        let Ok(view) = BitView::new(module) else {
            return false;
        };
        let bits = |e: Option<ExprId>| -> Option<Vec<SigBit>> {
            let bits = view.expr_bits(e?).ok()?;
            Some(bits.into_iter().map(|b| view.canonical(b)).collect())
        };
        let raddr = bits(module.cells[*read].input("addr"));
        raddr.is_some() && raddr == bits(module.cells[*write].input("addr"))
    }

    /// A single port in distributed RAM as Vivado builds one
    /// ([`vivado_single_lutram_words`]): a single-port primitive a bit, in
    /// banks of its depth, the port's address on each, and a multiplexer over
    /// the banks after them. Initial contents go into each primitive's `INIT`.
    fn emit_vivado_single_lutram(
        &mut self,
        module: &mut Module,
        plan: &LogicPlan,
        read: CellId,
        write: CellId,
        write_clk: Option<ExprId>,
    ) -> u32 {
        let span = plan.span;
        let width = plan.width;
        let depth = plan.rows_wanted as u64;
        let write = self.logic_port(module, write);
        let port = self.logic_port(module, read);
        let (words, primitive) = vivado_single_lutram_words(depth);
        let n = addr_bits(words);
        let total = addr_bits(depth);
        let low = n.min(total);
        let high = total - low;
        let rows = 1usize << high;
        let clk = write_clk.unwrap_or_else(|| const_expr(module, Const::zero(1), span));
        let data_width = write.data.map_or(0, |d| expr_width(module, d));
        let zero = const_expr(module, Const::zero(1), span);
        let mut built = 0u32;
        let mut row_values: Vec<ExprId> = Vec::with_capacity(rows);
        for row in 0..rows {
            let we = self.row_hit_high(module, &write, row as u64, high, low, span);
            let mut bits: Vec<ExprId> = Vec::with_capacity(width as usize);
            for bit in 0..width {
                let mut inputs: Vec<(Name, ExprId)> =
                    vec![(Name::new("WCLK"), clk), (Name::new("WE"), we)];
                if words == 256 {
                    let addr = self.addr_vec(module, write.addr, low, n, span);
                    inputs.push((Name::new("A"), addr));
                } else {
                    for i in 0..n {
                        let a = self.addr_bit_within(module, write.addr, i, low, span);
                        inputs.push((Name::new(format!("A{i}")), a));
                    }
                }
                let d = match write.data {
                    Some(d) if bit < data_width => slice_expr(module, d, bit, bit, span),
                    _ => zero,
                };
                inputs.push((Name::new("D"), d));
                let tag = format!("{}$ls_r{row}_b{bit}", plan.name);
                let net = add_net(module, &format!("{tag}_o"), Type::bit(), span);
                let cell = add_cell(
                    module,
                    &tag,
                    CellKind::Blackbox(Name::new(primitive)),
                    inputs,
                    vec![(Name::new("O"), net)],
                    span,
                );
                if !plan.init.is_empty() {
                    let init: Vec<Bit> = (0..words)
                        .map(|k| {
                            let one = usize::try_from(row as u64 * words + k)
                                .ok()
                                .and_then(|w| plan.init.get(w))
                                .and_then(|c| c.get(bit))
                                == Some(Bit::One);
                            if one { Bit::One } else { Bit::Zero }
                        })
                        .collect();
                    module.cells[cell]
                        .params
                        .set("INIT", AttrValue::Const(Const::from_bits(&init)));
                }
                module.cells[cell].attrs.set("memory", plan.name.clone());
                bits.push(net_expr(module, net, span));
                built += 1;
            }
            bits.reverse();
            let value = if bits.len() == 1 {
                bits[0]
            } else {
                expr(module, ExprKind::Concat(bits), span)
            };
            row_values.push(value);
        }
        let value = self.mux_high(module, plan, &port, 0, &row_values, (low, high));
        self.finish_read(module, plan, &port, 0, value);
        built
    }

    /// Bit `bit` of the low `low` bits of an address, or a zero above them
    /// and for a port with none.
    fn addr_bit_within(
        &mut self,
        module: &mut Module,
        addr: Option<ExprId>,
        bit: u32,
        low: u32,
        span: Span,
    ) -> ExprId {
        if bit >= low {
            return const_expr(module, Const::zero(1), span);
        }
        self.addr_bit(module, addr, bit as usize, span)
    }

    /// The low `low` bits of an address as an `n`-bit vector, zero above.
    fn addr_vec(
        &mut self,
        module: &mut Module,
        addr: Option<ExprId>,
        low: u32,
        n: u32,
        span: Span,
    ) -> ExprId {
        let parts: Vec<ExprId> = (0..n)
            .rev()
            .map(|bit| self.addr_bit_within(module, addr, bit, low, span))
            .collect();
        expr(module, ExprKind::Concat(parts), span)
    }

    /// Bit `bit` of an address that may be narrower than the pin list,
    /// or a zero when it is.
    fn addr_bit(
        &mut self,
        module: &mut Module,
        addr: Option<ExprId>,
        bit: usize,
        span: Span,
    ) -> ExprId {
        let bit = u32::try_from(bit).unwrap_or(0);
        match addr {
            Some(addr) if bit < expr_width(module, addr) => {
                slice_expr(module, addr, bit, bit, span)
            }
            _ => const_expr(module, Const::zero(1), span),
        }
    }

    /// The low `bits` of an address, or a zero when it has none.
    fn resize_low(&mut self, module: &mut Module, addr: ExprId, bits: u32, span: Span) -> ExprId {
        if bits == 0 {
            return const_expr(module, Const::zero(1), span);
        }
        let available = expr_width(module, addr);
        slice_expr(module, addr, bits.min(available) - 1, 0, span)
    }

    /// Like [`Mapper::row_hit`], but on the *high* address bits, which is
    /// what selects one bank of a distributed RAM array.
    fn row_hit_high(
        &mut self,
        module: &mut Module,
        port: &LogicPort,
        row: u64,
        high: u32,
        low: u32,
        span: Span,
    ) -> ExprId {
        let enable = match port.en {
            Some(en) => en,
            None => const_expr(module, Const::ones(1), span),
        };
        if high == 0 {
            return enable;
        }
        let Some(addr) = port.addr else { return enable };
        let available = expr_width(module, addr);
        if low + high > available {
            return enable;
        }
        let want = const_expr(module, Const::from_u64(row, high), span);
        let selected = slice_expr(module, addr, low + high - 1, low, span);
        let hit = add_net(module, "mem$bank", Type::bit(), span);
        add_cell(
            module,
            "mem$eq",
            CellKind::Eq,
            vec![(Name::new("a"), selected), (Name::new("b"), want)],
            vec![(Name::new("y"), hit)],
            span,
        );
        let hit = net_expr(module, hit, span);
        let gated = add_net(module, "mem$we", Type::bit(), span);
        add_cell(
            module,
            "mem$and",
            CellKind::And,
            vec![(Name::new("a"), enable), (Name::new("b"), hit)],
            vec![(Name::new("y"), gated)],
            span,
        );
        net_expr(module, gated, span)
    }

    /// The multiplexer over the banks of a distributed RAM array,
    /// selected by the address bits above the ones one block carries.
    fn mux_high(
        &mut self,
        module: &mut Module,
        plan: &LogicPlan,
        port: &LogicPort,
        index: usize,
        rows: &[ExprId],
        split: (u32, u32),
    ) -> ExprId {
        let (low, high) = split;
        let span = plan.span;
        if rows.len() == 1 || high == 0 {
            return rows[0];
        }
        let select: Vec<ExprId> = match port.addr {
            Some(addr) if low + high <= expr_width(module, addr) => (0..high)
                .map(|bit| slice_expr(module, addr, low + bit, low + bit, span))
                .collect(),
            _ => Vec::new(),
        };
        let out = ReadOutput {
            base: &plan.name,
            index,
            width: plan.width,
            span,
        };
        self.mux_tree(module, rows, &select, &out)
    }

    // --- DSP ---------------------------------------------------------------

    fn dsps(&mut self, module: &mut Module) {
        if self.device.dsps.is_empty() {
            return;
        }
        let mut removed: Vec<CellId> = Vec::new();
        let muls: Vec<CellId> = module
            .cells
            .iter()
            .filter(|(_, c)| c.kind == CellKind::Mul)
            .map(|(id, _)| id)
            .collect();
        // Who reads what, counted once and again only after a multiplier
        // became a block, which is when a count can have changed.
        let mut uses = net_use_counts(module);
        let mut flops = super::dsp_absorb::Index::new(module);
        let mut done: Vec<CellId> = Vec::new();
        if self.options.dsp_fold && self.options.dsp_registers {
            let folds = self.dsp_folds(module, &uses);
            for fold in folds {
                if !self.dsp_blocks_left(fold.terms.len()) {
                    continue;
                }
                let (used, mapped) = self.fold_dsps(module, &fold, &mut uses, &mut flops);
                removed.extend(used);
                done.extend(mapped);
            }
        }
        for mul in muls {
            if done.contains(&mul) {
                continue;
            }
            if let Some(used) = self.dsp(module, mul, &uses, &mut flops, &mut FoldRole::default()) {
                removed.extend(used);
                uses = net_use_counts(module);
            }
        }
        if !removed.is_empty() {
            module.cells.retain(|id, _| !removed.contains(&id));
        }
    }

    /// True when the part has `blocks` more blocks than the multiplies have taken.
    fn dsp_blocks_left(&self, blocks: usize) -> bool {
        let count = self.device.dsps.iter().map(|d| d.count).max().unwrap_or(0);
        count == 0 || self.dsp_blocks + blocks <= count
    }

    /// The sums of products the device's block can take. See `dsp_fold`.
    fn dsp_folds(&self, module: &Module, uses: &[usize]) -> Vec<super::dsp_fold::Fold> {
        let Some(shape) = self
            .device
            .dsps
            .iter()
            .find(|shape| shape.signed && shape.port("pcin").is_some())
        else {
            return Vec::new();
        };
        let smallest = self.options.dsp_smallest;
        let product_is = |module: &Module, mul: CellId| -> Option<(u32, bool)> {
            let cell = module.cells.get(mul)?;
            let (a, b, y) = (cell.input("a")?, cell.input("b")?, cell.output("y")?);
            let plan = signed_plan(module, a, b, net_width(module, y), shape)?;
            if smallest && !worth_a_block(&plan, shape) {
                return None;
            }
            // `exact` for one read unsigned means its sign stays zero.
            let width = |op: &SignedOperand| op.bits + u32::from(op.exact && !op.sign_extend);
            let negative = |op: &SignedOperand| {
                if let Some(value) = op.constant {
                    value < 0
                } else {
                    op.sign_extend || !op.exact
                }
            };
            Some((
                width(&plan.a) + width(&plan.b),
                negative(&plan.a) || negative(&plan.b),
            ))
        };
        super::dsp_fold::find(module, uses, &product_is)
    }

    /// Builds one sum's chain of blocks, and gives the cells to remove and the
    /// multiplies done.
    fn fold_dsps(
        &mut self,
        module: &mut Module,
        fold: &super::dsp_fold::Fold,
        uses: &mut Vec<usize>,
        flops: &mut super::dsp_absorb::Index,
    ) -> (Vec<CellId>, Vec<CellId>) {
        use super::dsp_fold::Addend;
        let mut removed: Vec<CellId> = fold.adds.clone();
        let mut mapped = Vec::new();
        let span = module.cells[fold.adds[0]].span;
        // The flip-flop after the sum, if that is all it feeds: the top block's
        // `P`. An accumulator's has to be, since `P` is what it adds.
        let after = super::dsp_absorb::output_after(module, flops, fold.clock, fold.root, uses);
        if matches!(fold.addend, Addend::Own) && after.is_none() {
            return (Vec::new(), Vec::new());
        }
        let clock = fold
            .clock
            .or_else(|| after.as_ref().map(super::dsp_absorb::SumRegister::clock));
        let count = fold.terms.len();
        let mut cascade: Option<NetId> = None;
        let mut product: Option<NetId> = None;
        let (mut ok, mut last_clock) = (true, clock);
        for (index, term) in fold.terms.iter().enumerate() {
            let first = index == 0;
            let last = index + 1 == count;
            let mut role = FoldRole {
                opmode: Some(match (first, fold.addend) {
                    (true, Addend::None) => 0b000_0101,
                    (true, Addend::Value(_)) => 0b011_0101,
                    (true, Addend::Own) => 0b010_0101,
                    (false, _) => 0b001_0101,
                }),
                pcin: cascade,
                want_pcout: !last,
                c: match (first, fold.addend) {
                    (true, Addend::Value(e)) => Some(e),
                    _ => None,
                },
                // A term's flip-flop is `M`, except on the lowest block of a
                // chain, which has `P` free: as Vivado has it (`fir8`).
                stage_on_m: last || !first,
                part_of_sum: true,
                clock: last_clock,
                sum_register: if last { after.clone() } else { None },
                pcout: None,
                product: None,
            };
            let Some(used) = self.dsp(module, term.mul, uses, flops, &mut role) else {
                ok = false;
                break;
            };
            removed.extend(used);
            mapped.push(term.mul);
            cascade = role.pcout;
            product = role.product;
            last_clock = role.clock;
            *uses = net_use_counts(module);
        }
        if !ok {
            // A multiply that `dsp_folds` found fit, `dsp` refused. Before any
            // block is built nothing is lost: the sum's adders stay, and with
            // them what drives the sum. After one is, the products it took are
            // gone and the sum cannot be what the source says, so the build
            // stops here, at the source line, rather than going on to an
            // undriven net or a sum short of a term. Neither can happen while
            // the two ask the same question, which they once did not: `dsp_fold`
            // has the story.
            let name = module.nets[fold.root].name.as_str().to_owned();
            if mapped.is_empty() {
                self.note(format!(
                    "a sum of products ending at `{name}` stays in logic: its first \
                     product goes on no block"
                ));
                return (Vec::new(), Vec::new());
            }
            self.diags.push(
                Diagnostic::error(format!(
                    "internal error: the sum of products ending at `{name}` was taken into \
                     {} DSP block(s) and then a product of it was refused",
                    mapped.len()
                ))
                .with_span(span)
                .with_note(
                    "the sum would be built short of a term; this is a bug in the flow, \
                     not in the design",
                ),
            );
        }
        let Some(product) = product else {
            return (removed, mapped);
        };
        let value = net_expr(module, product, span);
        let value = slice_expr(module, value, fold.width - 1, 0, span);
        let (target, value) = match &after {
            Some(stage) => match stage.connect(module, fold.root, value, span) {
                Some(found) => found,
                None => (fold.root, value),
            },
            None => (fold.root, value),
        };
        if let Some(stage) = &after {
            removed.push(stage.cell());
        }
        add_assign(module, target, value, span);
        (removed, mapped)
    }

    fn dsp(
        &mut self,
        module: &mut Module,
        mul: CellId,
        uses: &[usize],
        flops: &mut super::dsp_absorb::Index,
        role: &mut FoldRole,
    ) -> Option<Vec<CellId>> {
        let cell = module.cells.get(mul)?;
        let name = cell.name.as_str().to_owned();
        let span = cell.span;
        let a = cell.input("a")?;
        let b = cell.input("b")?;
        let y = cell.output("y")?;
        let (a_width, b_width) = (expr_width(module, a), expr_width(module, b));
        let y_width = net_width(module, y);

        // Fold a following adder in when the device has an accumulator and
        // the multiplier's result goes nowhere else.
        let single_use = uses.get(y.index()).copied().unwrap_or(0) == 1;
        let add = if single_use {
            self.adder_fed_by(module, y)
        } else {
            None
        };

        let mut result_net = y;
        let mut result_width = y_width;
        let mut addend = None;
        let mut fused = None;
        if let Some((add_id, other)) = add {
            let add_cell = &module.cells[add_id];
            if let Some(out) = add_cell.output("y") {
                result_net = out;
                result_width = net_width(module, out);
                addend = Some(other);
                fused = Some(add_id);
            }
        }

        // A block that takes the adder too, then — when none does — one
        // that takes the multiply alone. Failing the first is no reason
        // to leave the multiply in logic.
        let connected = |shape: &&DspShape| {
            shape.port("a").is_some() && shape.port("b").is_some() && shape.port("p").is_some()
        };
        let mut shape = None;
        if addend.is_some() {
            shape = self.device.dsps.iter().find(|shape| {
                connected(shape)
                    && shape.has_accumulator
                    && !shape.signed
                    && shape.port("c").is_some()
                    && shape.fits_multiply(a_width, b_width, result_width)
            });
        }
        if shape.is_none() {
            addend = None;
            fused = None;
            result_net = y;
            result_width = y_width;
            shape = self.device.dsps.iter().find(|shape| {
                connected(shape)
                    && if shape.signed {
                        signed_plan(module, a, b, result_width, shape).is_some()
                    } else {
                        shape.fits_multiply(a_width, b_width, result_width)
                    }
            });
        }
        // Small enough to stay in logic, as Vivado leaves it: see
        // `testdata/fpga/vivado/dsp/inference.txt`'s `t_` lines.
        if let Some(shape) = shape
            && shape.signed
            && self.options.dsp_smallest
            && let Some(plan) = signed_plan(module, a, b, result_width, shape)
            && !worth_a_block(&plan, shape)
        {
            self.note(format!(
                "cell `{name}` ({}x{}) is small enough to stay in logic",
                plan.a.bits, plan.b.bits
            ));
            return None;
        }
        if shape.is_some() && !self.dsp_blocks_left(1) {
            self.note(format!(
                "cell `{name}` stays in logic: the part's {} DSP block(s) are taken",
                self.dsp_blocks
            ));
            return None;
        }
        let Some(shape) = shape.cloned() else {
            if self.options.dsp_split
                && let Some(removed) = self.split_dsp(module, mul, uses, flops)
            {
                return Some(removed);
            }
            self.note(format!(
                "cell `{name}` ({a_width}x{b_width} -> {result_width}) fits no DSP block of `{}`",
                self.device.name
            ));
            return None;
        };

        let accumulate = addend.is_some_and(|_| self.feeds_back(module, result_net));
        let a_port = Name::new(shape.port("a").unwrap_or("a"));
        let b_port = Name::new(shape.port("b").unwrap_or("b"));
        let p_name = shape.port("p").unwrap_or("p").to_owned();
        let mut inputs = Vec::new();
        let (report_a, report_b);
        let mut absorbed = None;
        if shape.signed {
            let mut plan = signed_plan(module, a, b, result_width, &shape)?;
            report_a = plan.a.bits;
            report_b = plan.b.bits;
            // Only a block whose line gives it a clock has registers to offer.
            if self.options.dsp_registers && shape.port("clk").is_some() {
                let mut found = super::dsp_absorb::plan(
                    module,
                    flops,
                    plan.a.source,
                    plan.b.source,
                    y,
                    uses,
                    role.clock,
                    span,
                );
                if role.stage_on_m {
                    found.stage_on_m();
                }
                if role.clock.is_none() {
                    role.clock = found.clk;
                }
                if let Some(source) = found.a {
                    plan.a.source = source;
                }
                if let Some(source) = found.b {
                    plan.b.source = source;
                }
                absorbed = Some(found);
            }
            let a_pin = shape.pin_width(a_port.as_str()).unwrap_or(shape.a_width);
            let b_pin = shape.pin_width(b_port.as_str()).unwrap_or(shape.b_width);
            let a_value = plan.a.widen(module, a_pin, span);
            let b_value = plan.b.widen(module, b_pin, span);
            inputs.push((a_port, a_value));
            inputs.push((b_port, b_value));
        } else {
            report_a = a_width;
            report_b = b_width;
            let a_value = self.resize(module, a, shape.a_width, span);
            let b_value = self.resize(module, b, shape.b_width, span);
            inputs.push((a_port, a_value));
            inputs.push((b_port, b_value));
            if let (Some(addend), Some(port)) = (addend, shape.port("c")) {
                let value = self.resize(module, addend, shape.p_width, span);
                inputs.push((Name::new(port), value));
            }
        }
        for (pin, value) in &shape.ties {
            let value = const_expr(module, value.clone(), span);
            inputs.push((Name::new(pin.as_str()), value));
        }
        let p_bits = shape.pin_width(&p_name).unwrap_or(shape.p_width);
        let p_type = if shape.signed {
            Type::sbits(p_bits)
        } else {
            Type::bits(p_bits)
        };
        let product = add_net(module, &format!("{name}$p"), p_type, span);
        let mut outputs = vec![(Name::new(p_name), product)];
        if role.want_pcout {
            let net = add_net(module, &format!("{name}$pc"), Type::bits(p_bits), span);
            outputs.push((Name::new(shape.port("pcout").unwrap_or("PCOUT")), net));
            role.pcout = Some(net);
        }
        role.product = Some(product);
        let cell = add_cell(
            module,
            &format!("{name}$dsp"),
            CellKind::Blackbox(Name::new(shape.name.clone())),
            inputs,
            outputs,
            span,
        );
        if shape.params.is_empty() {
            module.cells[cell].params.set("A_WIDTH", i64::from(a_width));
            module.cells[cell].params.set("B_WIDTH", i64::from(b_width));
        } else {
            for (key, value) in &shape.params {
                module.cells[cell].params.set(key.as_str(), value.clone());
            }
        }
        if let Some(found) = absorbed.as_ref().filter(|found| found.any()) {
            let cell = &mut module.cells[cell];
            let mut set = |port: &str, value: ExprId| {
                if let Some(input) = cell.inputs.iter_mut().find(|(p, _)| p.as_str() == port) {
                    input.1 = value;
                }
            };
            if let Some(clk) = found.clk {
                set(shape.port("clk").unwrap_or("CLK"), clk);
            }
            for (pin, value) in &found.pins {
                set(pin, *value);
            }
            let params = &mut cell.params;
            for (name, value) in [
                ("AREG", found.areg),
                ("ACASCREG", found.areg),
                ("BREG", found.breg),
                ("BCASCREG", found.breg),
                ("MREG", found.mreg),
                ("PREG", found.preg),
                // Reads nothing here; what Vivado writes, for the same bits.
                ("CREG", u32::from(found.mreg == 1 || found.preg == 0)),
            ] {
                params.set(name, i64::from(value));
            }
        } else if absorbed.is_some() {
            module.cells[cell].params.set("CREG", 1i64);
        }
        if role.part_of_sum {
            self.apply_fold_role(module, cell, &shape, role, flops, span);
        }
        let value = net_expr(module, product, span);
        let result = if result_width <= shape.p_width {
            slice_expr(module, value, result_width - 1, 0, span)
        } else {
            // Only a signed block gets here: its product is exact, so
            // every bit above the port is a copy of its sign.
            let low = slice_expr(module, value, shape.p_width - 1, 0, span);
            let mut value = low;
            for (width, signed) in [
                (shape.p_width, true),
                (result_width, true),
                (result_width, false),
            ] {
                value = expr(
                    module,
                    ExprKind::Resize {
                        expr: value,
                        width,
                        signed,
                    },
                    span,
                );
            }
            value
        };
        let mut taken = Vec::new();
        if role.part_of_sum {
            // What the multiply drove was read only by the sum, which is the
            // block's now: `fold_dsps` drives what the sum drove.
            if let Some(found) = &absorbed {
                taken = found.removed();
            }
        } else {
            match absorbed.as_ref().and_then(|found| {
                let (q, value) = found.connect(module, y, result, span)?;
                taken = found.removed();
                Some((q, value))
            }) {
                Some((q, value)) => add_assign(module, q, value, span),
                None => add_assign(module, result_net, result, span),
            }
        }

        self.dsp_blocks += 1;
        self.report.dsps.push(DspMapping {
            cell: name,
            primitive: shape.name.clone(),
            a_width: report_a,
            b_width: report_b,
            p_width: result_width,
            multiply_add: fused.is_some() || role.part_of_sum,
            accumulate: accumulate || role.opmode == Some(0b010_0101),
        });
        let mut removed = vec![mul];
        removed.extend(fused);
        removed.extend(taken);
        Some(removed)
    }

    /// What being part of a sum changes on a block just built: its `OPMODE`, its
    /// cascade in, its `C` and its `P`.
    fn apply_fold_role(
        &mut self,
        module: &mut Module,
        cell: CellId,
        shape: &DspShape,
        role: &FoldRole,
        flops: &mut super::dsp_absorb::Index,
        span: Span,
    ) {
        let opmode = role
            .opmode
            .map(|code| const_expr(module, Const::from_u64(code, 7), span));
        let pcin = role.pcin.map(|net| net_expr(module, net, span));
        let mut changes: Vec<(String, ExprId)> = Vec::new();
        if let Some(opmode) = opmode {
            changes.push(("OPMODE".to_owned(), opmode));
        }
        if let Some(pcin) = pcin {
            changes.push(("PCIN".to_owned(), pcin));
        }
        let mut c_register = false;
        if let Some(addend) = role.c {
            // The addend, or what it was a flip-flop before, as wide as `C`.
            let c_width = shape.pin_width("C").unwrap_or(shape.p_width);
            let stage = super::dsp_absorb::one_stage(module, flops, addend, role.clock, span);
            let source = match stage {
                Some((before, en, rst)) => {
                    c_register = true;
                    let value =
                        en.unwrap_or_else(|| const_expr(module, Const::from_u64(1, 1), span));
                    changes.push(("CEC".to_owned(), value));
                    if let Some(rst) = rst {
                        changes.push(("RSTC".to_owned(), rst));
                    }
                    before
                }
                None => addend,
            };
            // Only the sum's low bits are read, so what fills the rest does not
            // matter: its top bit, as Vivado has it (`f_add`).
            let have = expr_width(module, source);
            let fill = slice_expr(module, source, have - 1, have - 1, span);
            let wide = if have < c_width {
                let mut parts = vec![fill; (c_width - have) as usize];
                parts.push(source);
                expr(module, ExprKind::Concat(parts), span)
            } else {
                slice_expr(module, source, c_width - 1, 0, span)
            };
            changes.push(("C".to_owned(), wide));
        }
        let mut preg = None;
        if let Some(register) = &role.sum_register {
            let (enable, reset) = register.pins(module, span);
            changes.push(("CEP".to_owned(), enable));
            if let Some(reset) = reset {
                changes.push(("RSTP".to_owned(), reset));
            }
            changes.push((
                shape.port("clk").unwrap_or("CLK").to_owned(),
                register.clock(),
            ));
            preg = Some(1i64);
        }
        let creg = i64::from(c_register);
        let cell = &mut module.cells[cell];
        for (port, value) in changes {
            if let Some(input) = cell.inputs.iter_mut().find(|(p, _)| p.as_str() == port) {
                input.1 = value;
            }
        }
        if let Some(preg) = preg {
            cell.params.set("PREG", preg);
        }
        if role.c.is_some() {
            cell.params.set("CREG", creg);
        }
    }

    /// A multiply over several blocks, when the device's block has the cascade
    /// for it and the multiply is not one Vivado would keep in logic. See
    /// `dsp_split`.
    fn split_dsp(
        &mut self,
        module: &mut Module,
        mul: CellId,
        uses: &[usize],
        flops: &mut super::dsp_absorb::Index,
    ) -> Option<Vec<CellId>> {
        /// Past this a multiply is more blocks than it is worth: 48x48 is 9.
        const MOST_BLOCKS: usize = 16;
        let left = {
            let count = self.device.dsps.iter().map(|d| d.count).max().unwrap_or(0);
            if count == 0 {
                MOST_BLOCKS
            } else {
                MOST_BLOCKS.min(count.saturating_sub(self.dsp_blocks))
            }
        };
        let shape = self
            .device
            .dsps
            .iter()
            .find(|shape| shape.signed && shape.port("pcin").is_some())?
            .clone();
        let cell = module.cells.get(mul)?;
        let name = cell.name.as_str().to_owned();
        let span = cell.span;
        let (a, b) = (cell.input("a")?, cell.input("b")?);
        let y = cell.output("y")?;
        let wide = |module: &Module, e: ExprId| -> super::dsp_split::Wide {
            if let Some(value) = const_operand(module, e) {
                return super::dsp_split::Wide {
                    source: e,
                    bits: const_width(value).min(expr_width(module, e)),
                    sign_extend: true,
                };
            }
            let (source, bits, sign_extend) = significant_operand(module, e);
            super::dsp_split::Wide {
                source,
                bits,
                sign_extend,
            }
        };
        let (wide_a, wide_b) = (wide(module, a), wide(module, b));
        let signed_width = |w: &super::dsp_split::Wide| w.bits + u32::from(!w.sign_extend);
        if self.options.dsp_smallest
            && signed_width(&wide_a).min(signed_width(&wide_b)) < shape.smallest.0
        {
            return None;
        }
        let done = super::dsp_split::split(
            module, &shape, flops, &wide_a, &wide_b, y, uses, left, &name, span,
        )?;
        self.dsp_blocks += done.blocks;
        self.report.dsps.push(DspMapping {
            cell: name,
            primitive: shape.name.clone(),
            a_width: wide_a.bits,
            b_width: wide_b.bits,
            p_width: net_width(module, y),
            multiply_add: false,
            accumulate: false,
        });
        let mut removed = vec![mul];
        removed.extend(done.taken);
        Some(removed)
    }

    /// The `Add` cell whose only other operand is not `net`, when `net`
    /// feeds exactly one adder input directly.
    fn adder_fed_by(&self, module: &Module, net: NetId) -> Option<(CellId, ExprId)> {
        for (id, cell) in module.cells.iter() {
            if cell.kind != CellKind::Add {
                continue;
            }
            let (Some(a), Some(b)) = (cell.input("a"), cell.input("b")) else {
                continue;
            };
            let a_net = module.exprs.get(a).and_then(Expr::as_net);
            let b_net = module.exprs.get(b).and_then(Expr::as_net);
            if a_net == Some(net) {
                return Some((id, b));
            }
            if b_net == Some(net) {
                return Some((id, a));
            }
        }
        None
    }

    /// True when `net` comes back into the design through a flip-flop,
    /// which is what makes an adder an accumulator.
    fn feeds_back(&self, module: &Module, net: NetId) -> bool {
        module.cells.iter().any(|(_, cell)| {
            matches!(cell.kind, CellKind::Dff { .. })
                && cell
                    .input("d")
                    .and_then(|d| module.exprs.get(d))
                    .and_then(Expr::as_net)
                    == Some(net)
        })
    }

    // --- carry chains -------------------------------------------------------

    fn carry_chains(&mut self, module: &mut Module) {
        let Some(bel) = self.device.bel(BelRole::Carry).cloned() else {
            return;
        };
        let wide = bel.wide_carry().is_some() || bel.operand_carry().is_some();
        if !wide && !bel.has_ports(&["ci", "i0", "i1", "co"]) {
            let adders = module
                .cells
                .iter()
                .filter(|(_, c)| c.kind == CellKind::Add)
                .count();
            if adders > 0 {
                self.note(format!(
                    "`{}` describes the carry element `{}` without a (ci, i0, i1, co) port map, so {adders} adder(s) stay generic",
                    self.device.name, bel.name
                ));
            }
            return;
        }
        // The adders the design wrote, before the rewrites below add their
        // own: Vivado's widths for the chain are about those
        // (`MapOptions::vivado_adder_widths`).
        let written: HashSet<CellId> = if self.options.vivado_adder_widths {
            module
                .cells
                .iter()
                .filter(|(_, c)| c.kind == CellKind::Add)
                .map(|(id, _)| id)
                .collect()
        } else {
            HashSet::new()
        };
        if bel.operand_carry().is_none() && bel.wide_carry().is_some() {
            if self.options.ternary_adders {
                self.ternary_on_the_chain(module);
            }
            self.share_muxed_adders(module);
            self.subtract_on_the_chain(module);
            self.magnitude_on_the_chain(module);
            self.ordering_in_lanes(module);
            self.compare_on_the_chain(module);
            self.compare_in_lanes(module);
        }
        let adders: Vec<CellId> = module
            .cells
            .iter()
            .filter(|(_, c)| c.kind == CellKind::Add)
            .map(|(id, _)| id)
            .collect();
        let mut removed = Vec::new();
        // Each adder's primitives take their names from one index of the
        // module's, and none is removed until they all are mapped.
        self.names = Some(Names::of(module));
        for add in adders {
            let cell = &module.cells[add];
            let Some(y) = cell.output("y") else {
                continue;
            };
            let width = net_width(module, y);
            if width < self.options.min_carry_width {
                continue;
            }
            let (Some(a), Some(b)) = (cell.input("a"), cell.input("b")) else {
                continue;
            };
            if written.contains(&add) && width <= vivado_table_width(module, a, b) {
                continue;
            }
            let name = cell.name.as_str().to_owned();
            let span = cell.span;
            let primitives = match (bel.operand_carry(), bel.wide_carry()) {
                (Some(shape), _) => {
                    let lanes = width + u32::from(shape.init.is_none());
                    self.emit_operand_carry(module, &bel, shape, &name, a, b, y, width, span);
                    lanes.div_ceil(shape.width)
                }
                (None, Some(shape)) => {
                    self.emit_wide_carry(module, &bel, shape, &name, a, b, y, width, span)
                }
                (None, None) => {
                    self.emit_carry(module, &bel, &name, a, b, y, width, span);
                    width.saturating_sub(1)
                }
            };
            self.report.carry_chains.push(CarryMapping {
                cell: name,
                primitive: bel.name.clone(),
                width,
                primitives,
            });
            removed.push(add);
        }
        self.names = None;
        if !removed.is_empty() {
            removed.sort_unstable();
            module
                .cells
                .retain(|id, _| removed.binary_search(&id).is_err());
        }
    }

    /// [`add_net`], from [`Mapper::names`] while there are any.
    fn add_net(&mut self, module: &mut Module, base: &str, ty: Type, span: Span) -> NetId {
        match self.names.as_mut() {
            Some(names) => add_net_in(module, names, base, ty, span),
            None => add_net(module, base, ty, span),
        }
    }

    /// [`add_cell`], from [`Mapper::names`] while there are any.
    fn add_cell(
        &mut self,
        module: &mut Module,
        base: &str,
        kind: CellKind,
        inputs: Vec<(Name, ExprId)>,
        outputs: Vec<(Name, NetId)>,
        span: Span,
    ) -> CellId {
        match self.names.as_mut() {
            Some(names) => add_cell_in(module, names, base, kind, inputs, outputs, span),
            None => add_cell(module, base, kind, inputs, outputs, span),
        }
    }

    /// Compares each wide ordering on the carry chain, in lanes of two bits.
    ///
    /// Lane `i` holds bits `2i` and `2i + 1` of each operand. Its propagate is
    /// their equality and its generate their `>`, so the carry out of lane `i`
    /// is `a > b` over every bit up to the lane's when nothing was carried
    /// into the lowest, and `a >= b` when a one was: an equal lane passes on
    /// what reached it, an unequal one answers for everything below it. As an
    /// addition, the carry element's only shape, lane `i` adds `x = gt` to
    /// `y = ge`: `x ^ y` is the lane's equality, and where they agree the
    /// carry is `x`, its `>`. The carry out of the top lane is read as the
    /// sum of one more lane of zeros, and the one `>=` starts from rides in
    /// an extra low lane as in [`Self::share_muxed_adders`].
    ///
    /// `a < b` is `b > a` and `a <= b` is `b >= a`; a signed ordering is the
    /// unsigned one with each operand's sign bit flipped, which is what makes
    /// the most negative number the smallest.
    ///
    /// For a wide carry element only, at
    /// [`MapOptions::min_magnitude_carry_width`] bits and more, and never
    /// against a constant; operands of different widths are extended to the
    /// wider as the comparison would extend them.
    fn magnitude_on_the_chain(&mut self, module: &mut Module) {
        let orderings: Vec<CellId> = module
            .cells
            .iter()
            .filter(|(_, c)| {
                matches!(
                    c.kind,
                    CellKind::Lt | CellKind::Le | CellKind::Gt | CellKind::Ge
                )
            })
            .map(|(id, _)| id)
            .collect();
        let mut removed: Vec<CellId> = Vec::new();
        for ordering in orderings {
            let cell = &module.cells[ordering];
            let (Some(a), Some(b), Some(y)) = (cell.input("a"), cell.input("b"), cell.output("y"))
            else {
                continue;
            };
            let width = expr_width(module, a).max(expr_width(module, b));
            // Against a constant each lane is a function of two bits, and
            // Vivado leaves the whole of it to tables: a 32-bit `a < 1000` is
            // seven of them and no chain.
            let constant = |e: ExprId| {
                module
                    .exprs
                    .get(e)
                    .is_some_and(|x| matches!(x.kind, ExprKind::Const(_)))
            };
            if width < self.options.min_magnitude_carry_width.max(2)
                || net_width(module, y) != 1
                || constant(a)
                || constant(b)
            {
                continue;
            }
            let signed_of = |e: ExprId| module.exprs.get(e).is_some_and(|x| x.ty.is_signed());
            let signed = signed_of(a) && signed_of(b);
            let (kind, span, name) = (cell.kind.clone(), cell.span, cell.name.as_str().to_owned());
            // `x > z` or `x >= z`, with the operands in that order.
            let (x, z, or_equal) = match kind {
                CellKind::Gt => (a, b, false),
                CellKind::Ge => (a, b, true),
                CellKind::Lt => (b, a, false),
                _ => (b, a, true),
            };
            // Each operand at the full width, extended as the comparison
            // extends it, and its sign bit flipped for a signed one.
            let operand = |module: &mut Module, e: ExprId, which: &str| -> ExprId {
                let e = if expr_width(module, e) < width {
                    expr(
                        module,
                        ExprKind::Resize {
                            expr: e,
                            width,
                            signed,
                        },
                        span,
                    )
                } else {
                    e
                };
                if !signed {
                    return e;
                }
                let label = format!("{name}$flip{which}");
                let net = add_net(module, &label, Type::bits(width), span);
                let mut sign = Const::zero(width);
                sign.set_bit(width - 1, crate::logic::Bit::One);
                let sign = const_expr(module, sign, span);
                add_cell(
                    module,
                    &label,
                    CellKind::Xor,
                    vec![(Name::new("a"), e), (Name::new("b"), sign)],
                    vec![(Name::new("y"), net)],
                    span,
                );
                net_expr(module, net, span)
            };
            let x = operand(module, x, "a");
            let z = operand(module, z, "b");
            let lanes = width.div_ceil(2);
            let (mut gts, mut ges): (Vec<ExprId>, Vec<ExprId>) = (Vec::new(), Vec::new());
            for lane in 0..lanes {
                let lo = lane * 2;
                let hi = (lo + 1).min(width - 1);
                let (px, pz) = (
                    slice_expr(module, x, hi, lo, span),
                    slice_expr(module, z, hi, lo, span),
                );
                for (kind, label, into) in [
                    (CellKind::Gt, "gt", &mut gts),
                    (CellKind::Ge, "ge", &mut ges),
                ] {
                    let label = format!("{name}${label}{lane}");
                    let bit = add_net(module, &label, Type::bit(), span);
                    add_cell(
                        module,
                        &label,
                        kind,
                        vec![(Name::new("a"), px), (Name::new("b"), pz)],
                        vec![(Name::new("y"), bit)],
                        span,
                    );
                    into.push(net_expr(module, bit, span));
                }
            }
            // Most significant first: `{0, L[lanes-1], ..., L[0]}`, and the
            // carry in below them for `>=`.
            let mut sides = Vec::new();
            for mut parts in [gts, ges] {
                parts.reverse();
                parts.insert(0, const_expr(module, Const::zero(1), span));
                if or_equal {
                    parts.push(const_expr(module, Const::ones(1), span));
                }
                sides.push(expr(module, ExprKind::Concat(parts), span));
            }
            let sum_width = lanes + 1 + u32::from(or_equal);
            let label = format!("{name}$chain");
            let sum = add_net(module, &label, Type::bits(sum_width), span);
            add_cell(
                module,
                &label,
                CellKind::Add,
                vec![(Name::new("a"), sides[0]), (Name::new("b"), sides[1])],
                vec![(Name::new("y"), sum)],
                span,
            );
            let sum = net_expr(module, sum, span);
            let top = slice_expr(module, sum, sum_width - 1, sum_width - 1, span);
            add_assign(module, y, top, span);
            removed.push(ordering);
        }
        if !removed.is_empty() {
            let count = removed.len();
            module.cells.retain(|id, _| !removed.contains(&id));
            self.note(format!("{count} ordering(s) compared on the carry chain"));
        }
    }

    /// Compares each wide ordering against a constant in lanes of as many
    /// bits as a lookup table has inputs, each lane's `>` and equality a net
    /// marked `keep`, so that each is one table, and the ordering the chain
    /// `g[n] | e[n] & (g[n-1] | e[n-1] & (... g[0]))` over them, where the
    /// lowest lane's `g` is its `>=` for an ordering that holds when equal.
    /// Sixteen bits of a six-input table are three lanes, five signals and
    /// one table over them: two deep.
    ///
    /// `a < k` is `k > a`, a signed ordering the unsigned one with the sign
    /// bits flipped, as on the chain ([`Self::magnitude_on_the_chain`]).
    ///
    /// At [`MapOptions::min_constant_ordering_lane_width`] bits and more,
    /// for an ordering one operand of which is a constant and that the chain
    /// has not taken.
    fn ordering_in_lanes(&mut self, module: &mut Module) {
        let lane = self.device.lut_size.max(2);
        let orderings: Vec<CellId> = module
            .cells
            .iter()
            .filter(|(_, c)| {
                matches!(
                    c.kind,
                    CellKind::Lt | CellKind::Le | CellKind::Gt | CellKind::Ge
                )
            })
            .map(|(id, _)| id)
            .collect();
        let mut removed: Vec<CellId> = Vec::new();
        for ordering in orderings {
            let cell = &module.cells[ordering];
            let (Some(a), Some(b), Some(y)) = (cell.input("a"), cell.input("b"), cell.output("y"))
            else {
                continue;
            };
            let width = expr_width(module, a).max(expr_width(module, b));
            let constant = |e: ExprId| {
                module
                    .exprs
                    .get(e)
                    .is_some_and(|x| matches!(x.kind, ExprKind::Const(_)))
            };
            if width < self.options.min_constant_ordering_lane_width.max(lane + 1)
                || net_width(module, y) != 1
                || !(constant(a) || constant(b))
            {
                continue;
            }
            let signed_of = |e: ExprId| module.exprs.get(e).is_some_and(|x| x.ty.is_signed());
            let signed = signed_of(a) && signed_of(b);
            let (kind, span, name) = (cell.kind.clone(), cell.span, cell.name.as_str().to_owned());
            let (x, z, or_equal) = match kind {
                CellKind::Gt => (a, b, false),
                CellKind::Ge => (a, b, true),
                CellKind::Lt => (b, a, false),
                _ => (b, a, true),
            };
            let operand = |module: &mut Module, e: ExprId, which: &str| -> ExprId {
                let e = if expr_width(module, e) < width {
                    expr(
                        module,
                        ExprKind::Resize {
                            expr: e,
                            width,
                            signed,
                        },
                        span,
                    )
                } else {
                    e
                };
                if !signed {
                    return e;
                }
                let label = format!("{name}$flip{which}");
                let net = add_net(module, &label, Type::bits(width), span);
                let mut sign = Const::zero(width);
                sign.set_bit(width - 1, crate::logic::Bit::One);
                let sign = const_expr(module, sign, span);
                add_cell(
                    module,
                    &label,
                    CellKind::Xor,
                    vec![(Name::new("a"), e), (Name::new("b"), sign)],
                    vec![(Name::new("y"), net)],
                    span,
                );
                net_expr(module, net, span)
            };
            let x = operand(module, x, "a");
            let z = operand(module, z, "b");
            let lanes = width.div_ceil(lane);
            // One kept bit of `kind` over lane `i`'s slices.
            let kept = |module: &mut Module, kind: CellKind, i: u32, what: &str| -> ExprId {
                let lo = i * lane;
                let hi = (lo + lane - 1).min(width - 1);
                let (px, pz) = (
                    slice_expr(module, x, hi, lo, span),
                    slice_expr(module, z, hi, lo, span),
                );
                let label = format!("{name}${what}{i}");
                let bit = add_net(module, &label, Type::bit(), span);
                module.nets[bit].attrs.set("keep", "true");
                add_cell(
                    module,
                    &label,
                    kind,
                    vec![(Name::new("a"), px), (Name::new("b"), pz)],
                    vec![(Name::new("y"), bit)],
                    span,
                );
                net_expr(module, bit, span)
            };
            let gate = |module: &mut Module, kind: CellKind, a: ExprId, b: ExprId| {
                let label = format!("{name}$lanes");
                let bit = add_net(module, &label, Type::bit(), span);
                add_cell(
                    module,
                    &label,
                    kind,
                    vec![(Name::new("a"), a), (Name::new("b"), b)],
                    vec![(Name::new("y"), bit)],
                    span,
                );
                net_expr(module, bit, span)
            };
            let first = if or_equal { CellKind::Ge } else { CellKind::Gt };
            let mut acc = kept(module, first, 0, "g");
            for i in 1..lanes {
                let g = kept(module, CellKind::Gt, i, "g");
                let e = kept(module, CellKind::Eq, i, "e");
                let held = gate(module, CellKind::And, e, acc);
                acc = gate(module, CellKind::Or, g, held);
            }
            add_assign(module, y, acc, span);
            removed.push(ordering);
        }
        if !removed.is_empty() {
            let count = removed.len();
            module.cells.retain(|id, _| !removed.contains(&id));
            self.note(format!(
                "{count} ordering(s) against a constant compared in kept lanes"
            ));
        }
    }

    /// Compares each wide `a == b` (or `!=`) on the carry chain, as the
    /// carry out of `{0, L} + 1`, where bit `i` of `L` is the equality of
    /// the operands' bits `3i` to `3i + 2`: the sum carries out of its top
    /// lane exactly when every lane is one. A lane is one lookup table of
    /// six inputs and the AND of them all is the chain, a counter's
    /// increment in shape.
    ///
    /// Left to lookup tables, the AND is a tree, and when one operand is
    /// itself deep the tree is balanced against that operand's depth: the
    /// Husky Plus's logic analyser ends a capture at
    /// `capture_count == capture_depth - 1`, and `capture_count` reached
    /// the register through sixteen tables in a row, 9.2 ns of a clock it
    /// runs at 2.5. On the chain, `capture_count` is one table and three
    /// carry elements from it, whatever `capture_depth - 1` costs.
    ///
    /// For a wide carry element only, at
    /// [`MapOptions::min_compare_carry_width`] bits and more, and only
    /// where the operands are as wide as each other.
    fn compare_on_the_chain(&mut self, module: &mut Module) {
        // Only a compare against a sum or a difference: that operand is
        // what makes the tree deep. Every other wide equality is a tree
        // of three or four tables already, and on the chain it is a
        // column of slices the placer has to keep: with all of them there
        // the Husky Plus's `clk_usb` had 1,370 to 1,812 late endpoints
        // where it had 279.
        let mut arithmetic: HashSet<NetId> = HashSet::new();
        for (_, cell) in module.cells.iter() {
            if matches!(cell.kind, CellKind::Add | CellKind::Sub)
                && let Some(y) = cell.output("y")
            {
                arithmetic.insert(y);
            }
        }
        let compares: Vec<CellId> = module
            .cells
            .iter()
            .filter(|(_, c)| matches!(c.kind, CellKind::Eq | CellKind::Ne))
            .map(|(id, _)| id)
            .collect();
        let mut removed: Vec<CellId> = Vec::new();
        for compare in compares {
            let cell = &module.cells[compare];
            let (Some(a), Some(b), Some(y)) = (cell.input("a"), cell.input("b"), cell.output("y"))
            else {
                continue;
            };
            let width = expr_width(module, a);
            if width < self.options.min_compare_carry_width.max(4)
                || expr_width(module, b) != width
                || net_width(module, y) != 1
            {
                continue;
            }
            let summed = |e: ExprId| {
                module
                    .exprs
                    .get(e)
                    .and_then(Expr::as_net)
                    .is_some_and(|net| arithmetic.contains(&net))
            };
            let constant = |e: ExprId| {
                module
                    .exprs
                    .get(e)
                    .is_some_and(|x| matches!(x.kind, ExprKind::Const(_)))
            };
            // Vivado's rule leaves an equality with a constant to tables.
            let any = self.options.compare_any_on_the_chain;
            if !(summed(a) || summed(b) || any) || (any && (constant(a) || constant(b))) {
                continue;
            }
            let equal = cell.kind == CellKind::Eq;
            let (span, name) = (cell.span, cell.name.as_str().to_owned());
            let per_lane = self.options.compare_lane_bits.clamp(1, 3);
            let lanes = width.div_ceil(per_lane);
            let mut parts: Vec<ExprId> = Vec::new();
            for lane in 0..lanes {
                let lo = lane * per_lane;
                let hi = (lo + per_lane - 1).min(width - 1);
                let (pa, pb) = (
                    slice_expr(module, a, hi, lo, span),
                    slice_expr(module, b, hi, lo, span),
                );
                let label = format!("{name}$lane{lane}");
                let bit = add_net(module, &label, Type::bit(), span);
                add_cell(
                    module,
                    &label,
                    CellKind::Eq,
                    vec![(Name::new("a"), pa), (Name::new("b"), pb)],
                    vec![(Name::new("y"), bit)],
                    span,
                );
                parts.push(net_expr(module, bit, span));
            }
            // Most significant first: `{0, L[lanes-1], ..., L[0]}`.
            parts.reverse();
            parts.insert(0, const_expr(module, Const::from_u64(0, 1), span));
            // With the chain's ends on its own pins (`carry_ends`), the `+ 1`
            // is a low bit both operands share, `{0, L, 1} + {0, 1}`, which
            // goes on `CYINIT`: every lane is then `S = L`, its generate the
            // zero it amounts to, as Vivado's are. As `{0, L} + 1` lane 0 was
            // `S = ~L[0]` with `L[0]` on its generate, a second table of the
            // same inputs, which at three bit pairs a lane shares no table
            // with the first and came in on the bypass input from another
            // slice. The top bit is the carry out either way.
            let shared = self.options.carry_ends;
            let (lanes_expr, one, top) = if shared {
                parts.push(const_expr(module, Const::from_u64(1, 1), span));
                let low = vec![
                    const_expr(module, Const::from_u64(0, lanes + 1), span),
                    const_expr(module, Const::from_u64(1, 1), span),
                ];
                (
                    expr(module, ExprKind::Concat(parts), span),
                    expr(module, ExprKind::Concat(low), span),
                    lanes + 1,
                )
            } else {
                (
                    expr(module, ExprKind::Concat(parts), span),
                    const_expr(module, Const::from_u64(1, lanes + 1), span),
                    lanes,
                )
            };
            let label = format!("{name}$chain");
            let sum = add_net(module, &label, Type::bits(top + 1), span);
            add_cell(
                module,
                &label,
                CellKind::Add,
                vec![(Name::new("a"), lanes_expr), (Name::new("b"), one)],
                vec![(Name::new("y"), sum)],
                span,
            );
            let sum = net_expr(module, sum, span);
            let all = slice_expr(module, sum, top, top, span);
            add_cell(
                module,
                &format!("{name}$all"),
                if equal { CellKind::Buf } else { CellKind::Not },
                vec![(Name::new("a"), all)],
                vec![(Name::new("y"), y)],
                span,
            );
            removed.push(compare);
        }
        if !removed.is_empty() {
            let count = removed.len();
            module.cells.retain(|id, _| !removed.contains(&id));
            self.note(format!(
                "{count} equality comparison(s) compared on the carry chain"
            ));
        }
    }

    /// Compares each wide `a == b` (or `!=`) whose operand is a sum or a
    /// difference in lanes of three bit pairs, each lane's equality a net
    /// marked `keep` so that it stays one lookup table, and the AND of the
    /// lanes a tree of its own. Left to the optimiser, the lanes dissolve
    /// into the operand's logic and the tree is balanced against its
    /// depth: `capture_count == capture_depth - 1` in NewAE's logic
    /// analyser was sixteen tables in a row from `capture_count`. Kept, it
    /// is a lane and two levels of AND, whatever the difference costs; and
    /// unlike [`Self::compare_on_the_chain`] it is lookup tables only.
    fn compare_in_lanes(&mut self, module: &mut Module) {
        let mut arithmetic: HashSet<NetId> = HashSet::new();
        for (_, cell) in module.cells.iter() {
            if matches!(cell.kind, CellKind::Add | CellKind::Sub)
                && let Some(y) = cell.output("y")
            {
                arithmetic.insert(y);
            }
        }
        let compares: Vec<CellId> = module
            .cells
            .iter()
            .filter(|(_, c)| matches!(c.kind, CellKind::Eq | CellKind::Ne))
            .map(|(id, _)| id)
            .collect();
        let mut removed: Vec<CellId> = Vec::new();
        for compare in compares {
            let cell = &module.cells[compare];
            let (Some(a), Some(b), Some(y)) = (cell.input("a"), cell.input("b"), cell.output("y"))
            else {
                continue;
            };
            let width = expr_width(module, a);
            if width < self.options.min_compare_lane_width.max(4)
                || expr_width(module, b) != width
                || net_width(module, y) != 1
            {
                continue;
            }
            let summed = |e: ExprId| {
                module
                    .exprs
                    .get(e)
                    .and_then(Expr::as_net)
                    .is_some_and(|net| arithmetic.contains(&net))
            };
            if !summed(a) && !summed(b) {
                continue;
            }
            let equal = cell.kind == CellKind::Eq;
            let (span, name) = (cell.span, cell.name.as_str().to_owned());
            let lanes = width.div_ceil(3);
            let mut parts: Vec<ExprId> = Vec::new();
            for lane in 0..lanes {
                let lo = lane * 3;
                let hi = (lo + 2).min(width - 1);
                let (pa, pb) = (
                    slice_expr(module, a, hi, lo, span),
                    slice_expr(module, b, hi, lo, span),
                );
                let label = format!("{name}$lane{lane}");
                let bit = add_net(module, &label, Type::bit(), span);
                module.nets[bit].attrs.set("keep", "true");
                add_cell(
                    module,
                    &label,
                    CellKind::Eq,
                    vec![(Name::new("a"), pa), (Name::new("b"), pb)],
                    vec![(Name::new("y"), bit)],
                    span,
                );
                parts.push(net_expr(module, bit, span));
            }
            parts.reverse();
            let lanes_expr = expr(module, ExprKind::Concat(parts), span);
            let all = add_net(module, &format!("{name}$all"), Type::bit(), span);
            add_cell(
                module,
                &format!("{name}$all"),
                CellKind::ReduceAnd,
                vec![(Name::new("a"), lanes_expr)],
                vec![(Name::new("y"), all)],
                span,
            );
            let all = net_expr(module, all, span);
            add_cell(
                module,
                &format!("{name}$out"),
                if equal { CellKind::Buf } else { CellKind::Not },
                vec![(Name::new("a"), all)],
                vec![(Name::new("y"), y)],
                span,
            );
            removed.push(compare);
        }
        if !removed.is_empty() {
            let count = removed.len();
            module.cells.retain(|id, _| !removed.contains(&id));
            self.note(format!(
                "{count} equality comparison(s) compared in kept lanes"
            ));
        }
    }

    /// Rewrites `s ? (c ± d) : (a ± b)` into one adder whose operands are
    /// chosen instead of its results: `(s ? c : a) + (s ? d' : b')`, where
    /// a subtraction's second operand is complemented, and the `+ 1` a
    /// subtraction needs is a carry in of `s` (or `~s`, or one).
    ///
    /// Two chains and a multiplexer behind them are three lookup tables a
    /// bit; one chain with the multiplexers in front is a propagate table
    /// and a generate table a bit. The ChipWhisperer-Husky's `esad`
    /// computes `decision ? x - r : y + r` in each of its 256 counters,
    /// and a subtraction was not mapped onto the chain at all then, so
    /// there it was a 14-table ripple next to an 8-table chain. One is now
    /// ([`Self::subtract_on_the_chain`]), but two chains and a multiplexer
    /// are still dearer than one.
    ///
    /// The carry in rides in an extra low bit: `{X, cin} + {Y, cin}` has
    /// `cin` as the carry out of bit 0 and zero as its sum, so the upper
    /// bits are `X + Y + cin`. That costs one lane, and the wide carry's
    /// own fabric carry in is left alone.
    ///
    /// Only for a wide carry element (the 7-series `CARRY4`), whose
    /// generate input is what makes the shared form cheaper; an adder or a
    /// subtraction anything else reads stays as it is, as does any operand
    /// whose width is not the result's.
    fn share_muxed_adders(&mut self, module: &mut Module) {
        /// One adder or subtraction feeding a multiplexer: the cell, its
        /// two operands, and whether it subtracts.
        type Arith = (CellId, ExprId, ExprId, bool);
        let uses = net_use_counts(module);
        let mut driver: std::collections::HashMap<NetId, CellId> = std::collections::HashMap::new();
        for (id, cell) in module.cells.iter() {
            if matches!(cell.kind, CellKind::Add | CellKind::Sub)
                && let Some(y) = cell.output("y")
            {
                driver.insert(y, id);
            }
        }
        let muxes: Vec<CellId> = module
            .cells
            .iter()
            .filter(|(_, c)| c.kind == CellKind::Mux)
            .map(|(id, _)| id)
            .collect();
        // The adder behind `e` when `e` is a whole net of `width` bits that
        // nothing else reads, and its operands are as wide.
        let arith = |module: &Module, e: ExprId, width: u32| -> Option<Arith> {
            let net = module.exprs.get(e).and_then(Expr::as_net)?;
            if uses.get(net.index()).copied() != Some(1) || net_width(module, net) != width {
                return None;
            }
            let id = *driver.get(&net)?;
            let c = &module.cells[id];
            let (x, z) = (c.input("a")?, c.input("b")?);
            let wide = |e: ExprId| module.exprs.get(e).and_then(|e| e.ty.width()) == Some(width);
            (wide(x) && wide(z)).then_some((id, x, z, c.kind == CellKind::Sub))
        };
        let mut removed: Vec<CellId> = Vec::new();
        let mut shared = 0usize;
        for mux in muxes {
            let cell = &module.cells[mux];
            let (Some(a), Some(b), Some(sel), Some(y)) = (
                cell.input("a"),
                cell.input("b"),
                cell.input("s"),
                cell.output("y"),
            ) else {
                continue;
            };
            let width = net_width(module, y);
            if width < self.options.min_carry_width {
                continue;
            }
            let (span, name) = (cell.span, cell.name.as_str().to_owned());
            let (Some(low), Some(high)) = (arith(module, a, width), arith(module, b, width)) else {
                continue;
            };
            if low.0 == high.0 || removed.contains(&low.0) || removed.contains(&high.0) {
                continue;
            }
            let mut fresh = 0usize;
            let mut gate =
                |module: &mut Module, kind: CellKind, inputs: Vec<(&str, ExprId)>, ty: Type| {
                    fresh += 1;
                    let label = format!("{name}$share${fresh}");
                    let net = add_net(module, &label, ty, span);
                    let inputs = inputs.into_iter().map(|(n, e)| (Name::new(n), e)).collect();
                    add_cell(
                        module,
                        &label,
                        kind,
                        inputs,
                        vec![(Name::new("y"), net)],
                        span,
                    );
                    net_expr(module, net, span)
                };
            let ty = Type::bits(width);
            let low_b = if low.3 {
                gate(module, CellKind::Not, vec![("a", low.2)], ty.clone())
            } else {
                low.2
            };
            let high_b = if high.3 {
                gate(module, CellKind::Not, vec![("a", high.2)], ty.clone())
            } else {
                high.2
            };
            let x = gate(
                module,
                CellKind::Mux,
                vec![("a", low.1), ("b", high.1), ("s", sel)],
                ty.clone(),
            );
            let z = gate(
                module,
                CellKind::Mux,
                vec![("a", low_b), ("b", high_b), ("s", sel)],
                ty.clone(),
            );
            let cin = match (low.3, high.3) {
                (false, false) => None,
                (true, true) => Some(const_expr(module, Const::ones(1), span)),
                (false, true) => Some(sel),
                (true, false) => Some(gate(module, CellKind::Not, vec![("a", sel)], Type::bit())),
            };
            let (x, z, sum_width) = match cin {
                None => (x, z, width),
                Some(c) => (
                    expr(module, ExprKind::Concat(vec![x, c]), span),
                    expr(module, ExprKind::Concat(vec![z, c]), span),
                    width + 1,
                ),
            };
            let sum = gate(
                module,
                CellKind::Add,
                vec![("a", x), ("b", z)],
                Type::bits(sum_width),
            );
            let sum = slice_expr(module, sum, sum_width - 1, sum_width - width, span);
            add_assign(module, y, sum, span);
            removed.extend([mux, low.0, high.0]);
            shared += 1;
        }
        if shared > 0 {
            module.cells.retain(|id, _| !removed.contains(&id));
            self.note(format!(
                "{shared} pair(s) of adders behind a multiplexer share one carry chain"
            ));
        }
    }

    /// Rewrites a sum of three terms, two adders or subtractions in a row
    /// (`(a - b) + c`, `a + b + c`, `c - (a + b)` and the rest), as one
    /// adder that the carry chain maps whole, as Vivado 2026.1 does.
    ///
    /// Each term is an operand or its complement, a subtraction's `-x` being
    /// `~x + 1`, so the sum is `A + B + C + k`, `k` the number of terms
    /// complemented (never three: one term is always added). A carry-save
    /// stage makes the three terms two, `X = A ^ B ^ C` and `Y` the majority
    /// of each bit's three shifted up one, and the chain adds those: bit
    /// `i`'s propagate `X[i] ^ Y[i]` reads bits `i` and `i - 1` of each
    /// term, six signals, one table; its generate is `Y[i]`, a table of three.
    /// `k` is `Y[0]`, which the shift leaves free, and the chain's carry in.
    ///
    /// A one-bit term that `k` absorbs needs no carry-save stage at all:
    /// `a + b + c` is `a + b` with `c` carried in, and `a - b - c` is
    /// `a + ~b` with `~c` carried in (`1 - c` is `~c` for one bit), the carry
    /// in riding in an extra low bit as in [`Self::share_muxed_adders`].
    ///
    /// **Measured** (registered sums at 2 to 20, 24 and 32 bits,
    /// `synth_design -mode out_of_context`, `xc7a100tftg256-3`): Vivado puts
    /// every one of these forms on one chain, a table in front of it where a
    /// term is narrow and two where all three are wide; from 6 bits when one
    /// term is one bit or exactly one is subtracted, from 7 when all three
    /// are wider than a bit and none or two are subtracted. Narrower, its
    /// sums are tables, which this rewrite leaves to the rest of the mapping.
    /// An inner sum anything else reads is two chains in Vivado's netlist
    /// too, and is left alone here. A constant term was not measured and is
    /// not taken.
    ///
    /// For a wide carry element, at [`MapOptions::ternary_adders`], where
    /// every term is as wide as the result.
    fn ternary_on_the_chain(&mut self, module: &mut Module) {
        /// An adder or a subtraction: the cell, its operands, and whether it
        /// subtracts.
        type Arith = (CellId, ExprId, ExprId, bool);
        let uses = net_use_counts(module);
        let mut driver: std::collections::HashMap<NetId, CellId> = std::collections::HashMap::new();
        for (id, cell) in module.cells.iter() {
            if matches!(cell.kind, CellKind::Add | CellKind::Sub)
                && let Some(y) = cell.output("y")
            {
                driver.insert(y, id);
            }
        }
        let outers: Vec<CellId> = module
            .cells
            .iter()
            .filter(|(_, c)| matches!(c.kind, CellKind::Add | CellKind::Sub))
            .map(|(id, _)| id)
            .collect();
        let wide = |module: &Module, e: ExprId, width: u32| expr_width(module, e) == width;
        // The adder behind `e` when `e` is the whole of a net of `width` bits
        // that nothing else reads, and its operands are as wide.
        let inner = |module: &Module, e: ExprId, width: u32| -> Option<Arith> {
            let net = module.exprs.get(e).and_then(Expr::as_net)?;
            if uses.get(net.index()).copied() != Some(1) || net_width(module, net) != width {
                return None;
            }
            let id = *driver.get(&net)?;
            let c = &module.cells[id];
            let (x, z) = (c.input("a")?, c.input("b")?);
            (wide(module, x, width) && wide(module, z, width)).then_some((
                id,
                x,
                z,
                c.kind == CellKind::Sub,
            ))
        };
        let mut removed: Vec<CellId> = Vec::new();
        let mut fused = 0usize;
        for outer in outers {
            if removed.contains(&outer) {
                continue;
            }
            let cell = &module.cells[outer];
            let (Some(a), Some(b), Some(y)) = (cell.input("a"), cell.input("b"), cell.output("y"))
            else {
                continue;
            };
            let width = net_width(module, y);
            if !wide(module, a, width) || !wide(module, b, width) {
                continue;
            }
            let subtracts = cell.kind == CellKind::Sub;
            let (span, name) = (cell.span, cell.name.as_str().to_owned());
            // The three terms, each with whether it is subtracted: the inner
            // adder's two (both flipped when the outer subtracts it) and the
            // outer's other operand.
            let (found, terms) = if let Some(i) = inner(module, a, width) {
                (i.0, [(i.1, false), (i.2, i.3), (b, subtracts)])
            } else if let Some(i) = inner(module, b, width) {
                (i.0, [(i.1, subtracts), (i.2, i.3 != subtracts), (a, false)])
            } else {
                continue;
            };
            if found == outer || removed.contains(&found) {
                continue;
            }
            let constant = |e: ExprId| {
                const_operand(module, e).is_some()
                    || one_bit_operand(module, e)
                        .is_some_and(|b| const_operand(module, b).is_some())
            };
            if terms.iter().any(|(e, _)| constant(*e)) {
                continue;
            }
            let k = terms.iter().filter(|(_, sub)| *sub).count();
            // A one-bit term `k` takes into the carry in: added with nothing
            // else subtracted, or subtracted beside one other subtraction.
            let carried = terms.iter().enumerate().find_map(|(i, (e, sub))| {
                let bit = one_bit_operand(module, *e)?;
                ((!sub && k == 0) || (*sub && k == 2)).then_some((i, bit, *sub))
            });
            let narrow = terms
                .iter()
                .any(|(e, _)| one_bit_operand(module, *e).is_some());
            let least = if narrow || k == 1 {
                VIVADO_TERNARY_NARROWEST
            } else {
                VIVADO_TERNARY_NARROWEST + 1
            };
            if width < least.max(self.options.min_carry_width) {
                continue;
            }
            let mut fresh = 0usize;
            let mut gate =
                |module: &mut Module, kind: CellKind, inputs: Vec<(&str, ExprId)>, ty: Type| {
                    fresh += 1;
                    let label = format!("{name}$ternary${fresh}");
                    let net = add_net(module, &label, ty, span);
                    let inputs = inputs.into_iter().map(|(n, e)| (Name::new(n), e)).collect();
                    add_cell(
                        module,
                        &label,
                        kind,
                        inputs,
                        vec![(Name::new("y"), net)],
                        span,
                    );
                    net_expr(module, net, span)
                };
            let ty = Type::bits(width);
            // The two operands of the one adder, and its carry in.
            let (x, z, cin) = match carried {
                Some((index, bit, sub)) => {
                    // The other two terms, the subtracted one complemented.
                    let mut rest = Vec::with_capacity(2);
                    for (i, (e, s)) in terms.iter().enumerate() {
                        if i == index {
                            continue;
                        }
                        rest.push(if *s {
                            gate(module, CellKind::Not, vec![("a", *e)], ty.clone())
                        } else {
                            *e
                        });
                    }
                    let cin = if sub {
                        gate(module, CellKind::Not, vec![("a", bit)], Type::bit())
                    } else {
                        bit
                    };
                    (rest[0], rest[1], Some(cin))
                }
                None => {
                    let mut t = Vec::with_capacity(3);
                    for (e, s) in terms {
                        t.push(if s {
                            gate(module, CellKind::Not, vec![("a", e)], ty.clone())
                        } else {
                            e
                        });
                    }
                    let half = gate(
                        module,
                        CellKind::Xor,
                        vec![("a", t[0]), ("b", t[1])],
                        ty.clone(),
                    );
                    let xor = gate(
                        module,
                        CellKind::Xor,
                        vec![("a", half), ("b", t[2])],
                        ty.clone(),
                    );
                    let both = gate(
                        module,
                        CellKind::And,
                        vec![("a", t[0]), ("b", t[1])],
                        ty.clone(),
                    );
                    let either = gate(
                        module,
                        CellKind::Or,
                        vec![("a", t[0]), ("b", t[1])],
                        ty.clone(),
                    );
                    let third = gate(
                        module,
                        CellKind::And,
                        vec![("a", t[2]), ("b", either)],
                        ty.clone(),
                    );
                    let majority = gate(
                        module,
                        CellKind::Or,
                        vec![("a", both), ("b", third)],
                        ty.clone(),
                    );
                    // The majority shifted up a bit, `k`'s second one in the
                    // bit the shift leaves.
                    let low = const_expr(
                        module,
                        if k == 2 {
                            Const::ones(1)
                        } else {
                            Const::zero(1)
                        },
                        span,
                    );
                    let shifted = if width > 1 {
                        let kept = slice_expr(module, majority, width - 2, 0, span);
                        expr(module, ExprKind::Concat(vec![kept, low]), span)
                    } else {
                        low
                    };
                    let cin = (k > 0).then(|| const_expr(module, Const::ones(1), span));
                    (shifted, xor, cin)
                }
            };
            let (x, z, sum_width) = match cin {
                None => (x, z, width),
                Some(c) => (
                    expr(module, ExprKind::Concat(vec![x, c]), span),
                    expr(module, ExprKind::Concat(vec![z, c]), span),
                    width + 1,
                ),
            };
            let sum = gate(
                module,
                CellKind::Add,
                vec![("a", x), ("b", z)],
                Type::bits(sum_width),
            );
            let sum = slice_expr(module, sum, sum_width - 1, sum_width - width, span);
            add_assign(module, y, sum, span);
            removed.extend([outer, found]);
            fused += 1;
        }
        if fused > 0 {
            module.cells.retain(|id, _| !removed.contains(&id));
            self.note(format!(
                "{fused} sum(s) of three terms mapped onto one carry chain each"
            ));
        }
    }

    /// Rewrites each subtraction `a - b` the multiplexer sharing left as
    /// `({a, 1} + {~b, 1})` without its low bit, an adder, which the
    /// carry chain maps: `~b + 1` is `-b`, and the one rides in an extra
    /// low lane as it does in [`Self::share_muxed_adders`].
    ///
    /// Only an adder was ever mapped onto the chain, so every subtraction
    /// was a ripple of lookup tables: on the ChipWhisperer-Husky Plus the
    /// logic analyser's `capture_count == capture_depth - 1` was sixteen
    /// tables in a row, 9.2 ns of a 4.17 ns clock, and the analyser
    /// captured nothing at the 384 MHz NewAE's software runs it at. A
    /// 32-bit `b - 1` alone was 38 tables seven deep.
    ///
    /// Only for a wide carry element, as the sharing, only at
    /// [`MapOptions::min_subtract_carry_width`] bits and more, and only
    /// where both operands are as wide as the result; anything else stays
    /// as it is.
    fn subtract_on_the_chain(&mut self, module: &mut Module) {
        let subs: Vec<CellId> = module
            .cells
            .iter()
            .filter(|(_, c)| c.kind == CellKind::Sub)
            .map(|(id, _)| id)
            .collect();
        let mut removed: Vec<CellId> = Vec::new();
        for sub in subs {
            let cell = &module.cells[sub];
            let (Some(a), Some(b), Some(y)) = (cell.input("a"), cell.input("b"), cell.output("y"))
            else {
                continue;
            };
            let full = net_width(module, y);
            let wide = |e: ExprId| module.exprs.get(e).and_then(|e| e.ty.width()) == Some(full);
            if !wide(a) || !wide(b) {
                continue;
            }
            // Operands widened with zeros from at most `k` bits differ by
            // less than `2^k`, so the difference is `k + 1` bits and its
            // sign above them: the chain is that long and its top bit
            // copied up. `outside - take <= EXTRA` in the Husky Plus's
            // slow FIFO is six bits and one at the width of a 32-bit
            // parameter, and at its full width it was nine `CARRY4`s and
            // 5.2 ns in a row (2026-10-30).
            let (sa, ka, signed_a) = significant_operand(module, a);
            let (sb, kb, signed_b) = significant_operand(module, b);
            let narrow = if signed_a || signed_b {
                full
            } else {
                (ka.max(kb) + 1).min(full)
            };
            if narrow
                < self
                    .options
                    .min_carry_width
                    .max(self.options.min_subtract_carry_width)
            {
                continue;
            }
            let (span, name) = (cell.span, cell.name.as_str().to_owned());
            let (a, b, width) = if narrow < full {
                let resize = |module: &mut Module, e: ExprId| {
                    expr(
                        module,
                        ExprKind::Resize {
                            expr: e,
                            width: narrow,
                            signed: false,
                        },
                        span,
                    )
                };
                (resize(module, sa), resize(module, sb), narrow)
            } else {
                (a, b, full)
            };
            let not_b = {
                let label = format!("{name}$neg");
                let net = add_net(module, &label, Type::bits(width), span);
                add_cell(
                    module,
                    &label,
                    CellKind::Not,
                    vec![(Name::new("a"), b)],
                    vec![(Name::new("y"), net)],
                    span,
                );
                net_expr(module, net, span)
            };
            let one = const_expr(module, Const::ones(1), span);
            let x = expr(module, ExprKind::Concat(vec![a, one]), span);
            let z = expr(module, ExprKind::Concat(vec![not_b, one]), span);
            let label = format!("{name}$add");
            let sum_net = add_net(module, &label, Type::bits(width + 1), span);
            add_cell(
                module,
                &label,
                CellKind::Add,
                vec![(Name::new("a"), x), (Name::new("b"), z)],
                vec![(Name::new("y"), sum_net)],
                span,
            );
            let sum = net_expr(module, sum_net, span);
            let mut sum = slice_expr(module, sum, width, 1, span);
            if width < full {
                let sign = slice_expr(module, sum, width - 1, width - 1, span);
                let upper = expr(
                    module,
                    ExprKind::Replicate {
                        count: full - width,
                        expr: sign,
                    },
                    span,
                );
                sum = expr(module, ExprKind::Concat(vec![upper, sum]), span);
            }
            add_assign(module, y, sum, span);
            removed.push(sub);
        }
        if !removed.is_empty() {
            let count = removed.len();
            module.cells.retain(|id, _| !removed.contains(&id));
            self.note(format!(
                "{count} subtraction(s) mapped onto the carry chain as additions"
            ));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_carry(
        &mut self,
        module: &mut Module,
        bel: &BelKind,
        name: &str,
        a: ExprId,
        b: ExprId,
        y: NetId,
        width: u32,
        span: Span,
    ) {
        let (ci, i0, i1, co) = (
            bel.port("ci").unwrap_or("ci").to_owned(),
            bel.port("i0").unwrap_or("i0").to_owned(),
            bel.port("i1").unwrap_or("i1").to_owned(),
            bel.port("co").unwrap_or("co").to_owned(),
        );
        let mut carry = const_expr(module, Const::zero(1), span);
        let mut sums = Vec::with_capacity(usize::try_from(width).unwrap_or(0));
        for bit in 0..width {
            let a_bit = slice_expr(module, a, bit, bit, span);
            let b_bit = slice_expr(module, b, bit, bit, span);
            // sum = a ^ b ^ carry, in two XOR cells the LUT mapper folds.
            let half = self.add_net(module, &format!("{name}$h{bit}"), Type::bit(), span);
            self.add_cell(
                module,
                &format!("{name}$xor{bit}a"),
                CellKind::Xor,
                vec![(Name::new("a"), a_bit), (Name::new("b"), b_bit)],
                vec![(Name::new("y"), half)],
                span,
            );
            let half_expr = net_expr(module, half, span);
            let sum = self.add_net(module, &format!("{name}$s{bit}"), Type::bit(), span);
            self.add_cell(
                module,
                &format!("{name}$xor{bit}b"),
                CellKind::Xor,
                vec![(Name::new("a"), half_expr), (Name::new("b"), carry)],
                vec![(Name::new("y"), sum)],
                span,
            );
            sums.push(net_expr(module, sum, span));
            if bit + 1 < width {
                let next = self.add_net(module, &format!("{name}$c{bit}"), Type::bit(), span);
                self.add_cell(
                    module,
                    &format!("{name}$carry{bit}"),
                    CellKind::Blackbox(Name::new(bel.name.clone())),
                    vec![
                        (Name::new(ci.clone()), carry),
                        (Name::new(i0.clone()), a_bit),
                        (Name::new(i1.clone()), b_bit),
                    ],
                    vec![(Name::new(co.clone()), next)],
                    span,
                );
                carry = net_expr(module, next, span);
            }
        }
        sums.reverse();
        let value = expr(module, ExprKind::Concat(sums), span);
        add_assign(module, y, value, span);
    }

    /// The same adder onto a [`WideCarry`] element: a chain of instances,
    /// each covering `shape.width` bits.
    ///
    /// Per bit it emits one XOR — the propagate `a ^ b`, which becomes a
    /// LUT — and wires the generate source to `a`. The sums come out of
    /// the element itself, so unlike the one-bit path there is no second
    /// XOR. The instances chain top carry out to next carry in; the first
    /// one's carry in is the adder's, which is a constant zero, since the
    /// `add` cell has no carry-in port (a design that wants one widens
    /// the operands, and the extra bit falls out of this chain like any
    /// other).
    ///
    /// A width that is not a multiple of `shape.width` leaves the top
    /// lanes of the last instance over. They are tied to zero on both
    /// inputs and their outputs are not read: a lane with propagate 0 and
    /// generate 0 answers carry out 0, so nothing downstream sees them
    /// either.
    ///
    /// With [`MapOptions::carry_ends`], a constant low bit both operands
    /// share is no lane: its sum is zero, and its carry out is the bit
    /// itself, which goes on the first instance's carry in. Nor is a top bit
    /// both operands hold at zero: its sum is the carry into it, which is
    /// the carry out of the lane below. Returns the instances emitted.
    #[allow(clippy::too_many_arguments)]
    fn emit_wide_carry(
        &mut self,
        module: &mut Module,
        bel: &BelKind,
        shape: WideCarry<'_>,
        name: &str,
        a: ExprId,
        b: ExprId,
        y: NetId,
        width: u32,
        span: Span,
    ) -> u32 {
        let lanes = shape.width;
        // The carry in riding in the low bit, and whether the top bit is
        // the carry out; the chain's own lanes are the bits between.
        let carry_in = if self.options.carry_ends && width > 1 {
            shared_low_bit(module, a, b)
        } else {
            None
        };
        let low = u32::from(carry_in.is_some());
        let carry_out = self.options.carry_ends
            && width > low + 1
            && top_bit_zero(module, a, width)
            && top_bit_zero(module, b, width);
        let high = if carry_out { width - 1 } else { width };
        let blocks = (high - low).div_ceil(lanes);
        // Sum bits, least significant first; reversed into a concat at
        // the end, which is how the one-bit path builds its result too.
        let mut sums: Vec<ExprId> = Vec::with_capacity(usize::try_from(width).unwrap_or(0));
        if carry_in.is_some() {
            // `x + x` with nothing carried in is `x` carried and no sum.
            sums.push(const_expr(module, Const::zero(1), span));
        }
        // The carry into the next instance, from the one below it; into the
        // first, the shared low bit's.
        let mut chain: Option<ExprId> = None;
        for block in 0..blocks {
            // `Concat` is most significant first, so the lanes are walked
            // from the top of the instance down.
            let mut propagate = Vec::with_capacity(usize::try_from(lanes).unwrap_or(0));
            let mut data = Vec::with_capacity(usize::try_from(lanes).unwrap_or(0));
            for lane in (0..lanes).rev() {
                let bit = low + block * lanes + lane;
                if bit >= high {
                    propagate.push(const_expr(module, Const::zero(1), span));
                    data.push(const_expr(module, Const::zero(1), span));
                    continue;
                }
                let a_bit = slice_expr(module, a, bit, bit, span);
                let b_bit = slice_expr(module, b, bit, bit, span);
                let p = self.add_net(module, &format!("{name}$p{bit}"), Type::bit(), span);
                self.add_cell(
                    module,
                    &format!("{name}$xor{bit}"),
                    CellKind::Xor,
                    vec![(Name::new("a"), a_bit), (Name::new("b"), b_bit)],
                    vec![(Name::new("y"), p)],
                    span,
                );
                propagate.push(net_expr(module, p, span));
                data.push(slice_expr(module, a, bit, bit, span));
            }
            let propagate = expr(module, ExprKind::Concat(propagate), span);
            let data = expr(module, ExprKind::Concat(data), span);
            let sum_net =
                self.add_net(module, &format!("{name}$o{block}"), Type::bits(lanes), span);
            let carry_net = self.add_net(
                module,
                &format!("{name}$co{block}"),
                Type::bits(lanes),
                span,
            );
            let mut inputs = vec![
                (Name::new(shape.propagate), propagate),
                (Name::new(shape.data), data),
            ];
            // Which pin the carry into this instance goes on, and which
            // one has to be held at zero: the silicon ORs the two, so the
            // one not in use is a constant rather than left dangling.
            // The chain takes `ci` where the family has it, and the
            // constant carry in of the first instance takes `cyinit`.
            let (driven, tied) = match (shape.carry_in, shape.init) {
                (Some(ci), init) if chain.is_some() => (ci, init),
                (ci, Some(init)) => (init, ci),
                (Some(ci), None) => (ci, None),
                (None, None) => unreachable!("a wide carry has at least one carry input"),
            };
            let carry = chain
                .or(carry_in)
                .unwrap_or_else(|| const_expr(module, Const::zero(1), span));
            inputs.push((Name::new(driven), carry));
            if let Some(tied) = tied {
                let zero = const_expr(module, Const::zero(1), span);
                inputs.push((Name::new(tied), zero));
            }
            self.add_cell(
                module,
                &format!("{name}$carry{block}"),
                CellKind::Blackbox(Name::new(bel.name.clone())),
                inputs,
                vec![
                    (Name::new(shape.sum), sum_net),
                    (Name::new(shape.carry_out), carry_net),
                ],
                span,
            );
            let sum_expr = net_expr(module, sum_net, span);
            for lane in 0..lanes {
                if low + block * lanes + lane < high {
                    sums.push(slice_expr(module, sum_expr, lane, lane, span));
                }
            }
            let carry_expr = net_expr(module, carry_net, span);
            if carry_out && block + 1 == blocks {
                // The top lane's carry out is the top bit's sum.
                let last = (high - low - 1) % lanes;
                sums.push(slice_expr(module, carry_expr, last, last, span));
            }
            chain = Some(slice_expr(module, carry_expr, lanes - 1, lanes - 1, span));
        }
        sums.reverse();
        let value = expr(module, ExprKind::Concat(sums), span);
        add_assign(module, y, value, span);
        blocks
    }

    /// The same adder onto an [`OperandCarry`] element: a chain of
    /// instances, each covering `shape.width` bits, each handed the two
    /// operands and answering the sums.
    ///
    /// This path emits **no soft logic whatever** — no propagate XOR in
    /// front and no sum XOR behind — because the element's own lookup
    /// tables are the propagate and the generate. That is the whole
    /// difference between it and [`Mapper::emit_wide_carry`], and it is
    /// why an adder on an ECP5 stopped being twenty levels of LUT4.
    ///
    /// Two kinds of lane carry zeros on both operands, and both are
    /// deliberate:
    ///
    /// - the **entry lane**, for a family with no `init` pin. Propagate
    ///   zero makes the lane's carry out zero whatever reached its `ci`,
    ///   which is the only way to enter a chain whose carry in is
    ///   dedicated metal nothing can drive. The adder's bit 0 then lands
    ///   on lane 1.
    /// - the **leftover lanes** of the last instance, when the width is
    ///   not a multiple of `shape.width`. Propagate and generate zero
    ///   again, so nothing downstream sees them.
    ///
    /// The last instance's carry out is left driving a net nothing reads:
    /// an `add` cell is as wide as its result and the carry off the top
    /// is not part of it. A design that wants it widens the operands.
    #[allow(clippy::too_many_arguments)]
    fn emit_operand_carry(
        &mut self,
        module: &mut Module,
        bel: &BelKind,
        shape: OperandCarry<'_>,
        name: &str,
        a: ExprId,
        b: ExprId,
        y: NetId,
        width: u32,
        span: Span,
    ) {
        // The element's pins are one per lane and named individually —
        // `A0`, `A1` — rather than one bus per role the way a `CARRY4`'s
        // are, so every lane is its own port and its own one-bit net.
        let (first_pins, second_pins, sum_pins) = (
            bel.port_names("a"),
            bel.port_names("b"),
            bel.port_names("s"),
        );
        let lanes = shape.width.min(
            u32::try_from(first_pins.len().min(second_pins.len()).min(sum_pins.len())).unwrap_or(0),
        );
        if lanes == 0 {
            return;
        }
        // One lane is spent entering the chain where the family has no
        // pin for a carry in; see `OperandCarry`.
        let offset = u32::from(shape.init.is_none());
        let blocks = (width + offset).div_ceil(lanes);
        let mut sums: Vec<ExprId> = Vec::with_capacity(usize::try_from(width).unwrap_or(0));
        let mut chain: Option<ExprId> = None;
        for block in 0..blocks {
            let mut inputs = Vec::with_capacity(usize::try_from(lanes * 2 + 1).unwrap_or(0));
            let mut outputs = Vec::with_capacity(usize::try_from(lanes + 1).unwrap_or(0));
            let mut lane_sums: Vec<ExprId> = Vec::new();
            let mut zeroed: Vec<u32> = Vec::new();
            for lane in 0..lanes {
                let place = block * lanes + lane;
                let index = usize::try_from(lane).unwrap_or(0);
                let Some(bit) = place.checked_sub(offset).filter(|bit| *bit < width) else {
                    // A lane that is not an adder bit: nothing is
                    // connected to it at all and its `zero<lane>`
                    // parameters make it a zero of the chain, whatever
                    // its pins read. See `OperandCarry`.
                    zeroed.push(lane);
                    continue;
                };
                let first = slice_expr(module, a, bit, bit, span);
                let second = slice_expr(module, b, bit, bit, span);
                inputs.push((Name::new(first_pins[index]), first));
                inputs.push((Name::new(second_pins[index]), second));
                let sum = self.add_net(
                    module,
                    &format!("{name}$s{block}_{lane}"),
                    Type::bit(),
                    span,
                );
                outputs.push((Name::new(sum_pins[index]), sum));
                lane_sums.push(net_expr(module, sum, span));
            }
            let carry_net = self.add_net(module, &format!("{name}$co{block}"), Type::bit(), span);
            // The chain, and how it is entered. A family with an `init`
            // pin takes the adder's carry in there — a constant zero,
            // since an `add` cell has none — and the one below on `ci`;
            // a family without one leaves the first instance's `ci`
            // alone, because on that fabric nothing can drive it.
            match (chain, shape.init) {
                (Some(carry), _) => inputs.push((Name::new(shape.carry_in), carry)),
                (None, Some(init)) => {
                    let zero = const_expr(module, Const::zero(1), span);
                    inputs.push((Name::new(init), zero));
                }
                (None, None) => {}
            }
            outputs.push((Name::new(shape.carry_out), carry_net));
            let cell = self.add_cell(
                module,
                &format!("{name}$carry{block}"),
                CellKind::Blackbox(Name::new(bel.name.clone())),
                inputs,
                outputs,
                span,
            );
            for (key, value) in &bel.params {
                module.cells[cell]
                    .params
                    .set(Name::new(key.clone()), value.clone());
            }
            for lane in zeroed {
                for (key, value) in bel.params_when(&format!("zero{lane}")) {
                    module.cells[cell]
                        .params
                        .set(Name::new(key.clone()), value.clone());
                }
            }
            sums.extend(lane_sums);
            chain = Some(net_expr(module, carry_net, span));
        }
        sums.reverse();
        let value = expr(module, ExprKind::Concat(sums), span);
        add_assign(module, y, value, span);
    }

    // --- IO buffers ---------------------------------------------------------

    fn io_buffers(&mut self, module: &mut Module) {
        let Some(bel) = self.device.bel(BelRole::Io).cloned() else {
            self.note(format!(
                "`{}` describes no IO buffer, so the ports are left bare",
                self.device.name
            ));
            return;
        };
        if !bel.has_ports(&["pad"]) {
            self.note(format!(
                "the IO buffer `{}` of `{}` has no `pad` port, so the ports are left bare",
                bel.name, self.device.name
            ));
            return;
        }
        // The tri-state cells an `inout` port absorbed. Collected across
        // every port and dropped once at the end rather than inside the
        // loop, so no pass sees a module whose ports are half rebuilt.
        let mut absorbed: Vec<CellId> = Vec::new();
        for index in 0..module.ports.len() {
            self.io_buffer(module, index, &mut absorbed);
        }
        if !absorbed.is_empty() {
            module.cells.retain(|id, _| !absorbed.contains(&id));
        }
    }

    /// Whether `net` is driven by a cell output the device declares as a
    /// pad of its own (a role beginning with `pad`, on a primitive that is
    /// not the IO buffer).
    fn drives_its_own_pad(&self, module: &Module, net: NetId) -> bool {
        module.cells.iter().any(|(_, cell)| {
            let CellKind::Blackbox(primitive) = &cell.kind else {
                return false;
            };
            let Some(bel) = self.device.bel_named(primitive.as_str()) else {
                return false;
            };
            bel.role != BelRole::Io
                && cell.outputs.iter().any(|(port, out)| {
                    *out == net
                        && bel.ports.iter().any(|(role, names)| {
                            role.starts_with("pad") && names.split(',').any(|n| n == port.as_str())
                        })
                })
        })
    }

    /// The instance of an IO primitive the device declares, with its own
    /// `outputs` (so the design may name it), whose `pad` port is on `net`.
    fn named_buffer(&self, module: &Module, net: NetId) -> Option<CellId> {
        module
            .cells
            .iter()
            .find_map(|(id, cell)| self.pads_onto(module, cell, net).then_some(id))
    }

    /// Whether `cell` is an instance of a nameable IO primitive whose `pad`
    /// port is on `net`.
    fn pads_onto(&self, module: &Module, cell: &crate::ir::Cell, net: NetId) -> bool {
        {
            let CellKind::Blackbox(primitive) = &cell.kind else {
                return false;
            };
            let Some(bel) = self.device.bel_named(primitive.as_str()) else {
                return false;
            };
            let Some(pad) = bel.port("pad") else {
                return false;
            };
            bel.role == BelRole::Io
                && !bel.outputs.is_empty()
                && cell
                    .inputs
                    .iter()
                    .any(|(port, e)| port.as_str() == pad && module.expr(*e).as_net() == Some(net))
                || bel.role == BelRole::Io
                    && !bel.outputs.is_empty()
                    && cell
                        .outputs
                        .iter()
                        .any(|(port, out)| port.as_str() == pad && *out == net)
        }
    }

    /// One port's IO buffers. `absorbed` collects the cells this took over
    /// — a tri-state driver that became a bidirectional pad's enable — for
    /// the caller to drop once every port is done.
    fn io_buffer(&mut self, module: &mut Module, index: usize, absorbed: &mut Vec<CellId>) {
        let port = &module.ports[index];
        let name = port.name.as_str().to_owned();
        let mut dir = port.dir;
        // A pull cell on a port nothing drives, as Vivado builds it
        // (`buf_keeper_inout`, `keeper_probe`, `pullup_probe`): a `KEEPER` on an
        // `inout` is an input, and a `PULLUP` or `PULLDOWN` on one is an output
        // whose data is not connected at all; so is either on an `output`.
        let net = port.net;
        let lone_pull = module.nets[net].attrs.get("pull_cell").is_some()
            && dir != PortDir::In
            && !module
                .cells
                .iter()
                .any(|(_, c)| c.outputs.iter().any(|(_, out)| *out == net))
            && !module
                .assigns
                .iter()
                .any(|a| a.target.nets().contains(&net));
        if lone_pull {
            dir = if dir == PortDir::InOut && module.nets[net].attrs.get("keeper").is_some() {
                PortDir::In
            } else {
                PortDir::Out
            };
        }
        // A port a hard block drives as its own pad: an iCE40 UltraPlus
        // `SB_RGBA_DRV`'s `RGB0`..`RGB2` *are* the balls of pins 39 to 41,
        // with no IO buffer between them and nothing else that may be put
        // there. The device says so by giving such an output a role that
        // begins with `pad`, as an IO buffer's ball is `pad`.
        if dir == PortDir::Out && self.drives_its_own_pad(module, net) {
            return;
        }
        // A port the design already gave an IO buffer by name: an iCE40
        // UltraPlus's `SB_IO_OD` on an open-drain pad or `SB_IO_I3C` on an
        // I3C one, an instance of an IO primitive whose `pad` port is on
        // this port. That instance is the buffer.
        if let Some(cell) = self.named_buffer(module, net) {
            // It takes the port's pin as an inserted buffer would.
            let assignment = self.constraints.pin_of(&name, None);
            let attrs = &mut module.cells[cell].attrs;
            attrs.set("port", name.clone());
            if let Some(a) = assignment.filter(|a| !a.pin.is_empty()) {
                attrs.set("pin", a.pin.clone());
            }
            return;
        }
        // The second ball of a differential pair the design instantiated:
        // the buffer on the first configures it, and a buffer of its own
        // would drive or read it on its own. See `flow::primitive_instances`.
        if module.nets[port.net]
            .attrs
            .get("io_differential_n")
            .is_some()
        {
            return;
        }
        // Which buffer serves this direction. A family with one
        // configurable buffer answers the same primitive every time; a
        // family with one primitive per direction (Xilinx's IBUF, OBUF
        // and IOBUF) answers a different one, with its own pin names.
        let direction = match dir {
            PortDir::In => "in",
            PortDir::Out => "out",
            PortDir::InOut => "inout",
        };
        // A buffer the design named for its pins (`IBUF_INTERMDISABLE`), which
        // `flow::primitive_instances` left on the port.
        let named = module.nets[net]
            .attrs
            .get("io_buffer")
            .and_then(AttrValue::as_str)
            .and_then(|b| self.device.bel_named(b))
            .filter(|b| b.io_dirs.iter().any(|d| d == direction))
            .cloned();
        let Some(bel) = named.or_else(|| self.device.io_bel(direction).cloned()) else {
            self.note(format!(
                "`{}` describes no IO buffer for an `{direction}` port, so `{name}` is left bare",
                self.device.name
            ));
            return;
        };
        if !bel.has_ports(&["pad"]) {
            self.note(format!(
                "the IO buffer `{}` of `{}` has no `pad` port, so `{name}` is left bare",
                bel.name, self.device.name
            ));
            return;
        }
        let bel = &bel;
        let port = &module.ports[index];
        let core = port.net;
        let span = port.span;
        let Some(width) = module.nets.get(core).and_then(|n| n.ty.width()) else {
            self.note(format!(
                "port `{name}` is not a bit vector and gets no IO buffer"
            ));
            return;
        };
        if width == 0 {
            return;
        }
        let assignment = self.constraints.pin_of(&name, None);
        let io = assignment.map(|a| a.io.clone()).unwrap_or_default();
        let pin = assignment.map(|a| a.pin.clone()).filter(|p| !p.is_empty());
        // A double-data-rate register or a delay is a property of the
        // whole port, however it was stated: on the port, or on any one
        // of its bits.
        let stated = |pick: &dyn Fn(&IoAttrs) -> bool| {
            self.constraints
                .pins
                .iter()
                .filter(|p| p.port == name)
                .find(|p| pick(&p.io))
                .map(|p| p.io.clone())
        };
        let ddr_clock = stated(&|io| io.ddr.is_some()).and_then(|io| io.ddr);
        let delay_steps = stated(&|io| io.delay.is_some()).and_then(|io| io.delay);
        let ddr =
            ddr_clock.and_then(|clock| self.ddr_plan(module, bel, &name, dir, width, &clock, span));
        let delay = delay_steps.and_then(|steps| {
            // Zero steps is how a parameterised block says "no delay": it
            // has no other way to leave the attribute out. So it builds no
            // element and warns about nothing, rather than setting a delay
            // element to zero on every pin, or, on a family with none,
            // warning that a delay nobody wanted is not applied.
            if steps == 0 {
                return None;
            }
            if matches!(ddr, Some(DdrPlan::InBuffer { .. })) {
                self.io_warning(
                    &name,
                    span,
                    "a delay cannot sit between a pad and the IO buffer that registers it, so \
                     it is not applied",
                );
                return None;
            }
            self.delay_plan(&name, steps, span)
        });
        let pins = if ddr.is_some() { width / 2 } else { width };

        // A bidirectional port's enable, if the design states one. The
        // shape that says so is a `Tristate` cell — `bufif1`, a VHDL
        // conditional assignment to `'Z'`, or any frontend's spelling of
        // the same thing — driving the whole of the port's net. Its `a` is
        // what the pad drives and its `en` says when; this takes both over
        // and the cell goes away, because `din` becomes the net's driver
        // instead and a net cannot have two.
        //
        // Nothing else can be taken over. A port driven by an ordinary
        // expression has no enable to read, so it gets the old treatment:
        // a constant enable and no input path. Both are reported.
        //
        // An *output* a tri-state drives is taken over the same way, but
        // only where the family has a separate primitive for it: Xilinx's
        // `OBUFT`, declared `io for out` after `OBUF` so that an ordinary
        // output still gets the plain buffer. A family whose one buffer
        // already has an enable is left exactly as it was.
        let tristate_out = (dir == PortDir::Out && ddr.is_none() && bel.enable_port().is_none())
            .then(|| {
                self.device.bels.iter().find(|b| {
                    b.role == BelRole::Io
                        && b.io_dirs.iter().any(|d| d == "out")
                        && b.enable_port().is_some()
                        && b.has_ports(&["pad", "dout"])
                })
            })
            .flatten()
            .cloned();
        let tristate = match (dir, &ddr) {
            (PortDir::InOut, None) => self
                .absorbed_tristate(module, core)
                .map(|(cell, data, enable)| (vec![cell], data, vec![enable; pins as usize]))
                .or_else(|| self.absorbed_bitwise(module, core, width)),
            (PortDir::Out, None) if tristate_out.is_some() => self
                .absorbed_tristate(module, core)
                .map(|(cell, data, enable)| (vec![cell], data, vec![enable; pins as usize])),
            // A registered pad's data comes from the IO register, so the
            // tri-state driver is not what reaches the pin and absorbing
            // it would move the enable ahead of the register.
            _ => None,
        };
        let swapped;
        let bel = match (&tristate, &tristate_out) {
            (Some(_), Some(out)) if dir == PortDir::Out => {
                swapped = out.clone();
                &swapped
            }
            _ => bel,
        };
        // What the absorbed driver said, as two nets of this module rather
        // than as the expressions the cell carried. A black box's pin has
        // to be a net, a constant or a slice of one — `Netlist::build`
        // refuses an operator on a cell pin, since a placer has nowhere to
        // put it — and a tri-state's data and enable are arbitrary
        // expressions (`bufif1 (bus, data, ~oe_n)`). Naming them here puts
        // the logic in an assignment, which is what LUT mapping consumes.
        // An `ODDR` on the enable: the 7-series `OLOGIC` has that register,
        // the `TFF` that makes `TQ` from `T1` and `T2`, but this flow builds
        // an `ODDR` on its `OQ` path only, whose output reaches the pad's data
        // and nothing else. Said here, before placing, with the ball, rather
        // than by a router that finds no wire after it (`docs/fpga-xray.md`,
        // "An `ODDR` into a buffer's enable").
        if let Some((_, _, enables)) = &tristate {
            // Through inversions, as an expression or as a `not` cell: a
            // tri-state's enable is `~t` for `t ? 1'bz : d`.
            let ddr_driver = |e: ExprId| -> Option<String> {
                let mut e = e;
                for _ in 0..4 {
                    if let ExprKind::Unary {
                        op: UnaryOp::Not,
                        expr: inner,
                    } = module.exprs.get(e)?.kind
                    {
                        e = inner;
                        continue;
                    }
                    let net = module.exprs.get(e)?.as_net()?;
                    let cell = module
                        .cells
                        .values()
                        .find(|cell| cell.outputs.iter().any(|(_, n)| *n == net))?;
                    match &cell.kind {
                        CellKind::Blackbox(p) if p.as_str() == "ODDR" => {
                            return Some(cell.name.as_str().to_owned());
                        }
                        CellKind::Not => e = cell.input("a")?,
                        _ => return None,
                    }
                }
                None
            };
            if let Some(oddr) = enables.iter().find_map(|e| ddr_driver(*e)) {
                let ball = pin
                    .as_deref()
                    .map_or_else(String::new, |p| format!(" (ball {p})"));
                self.diags.push(
                    Diagnostic::error(format!(
                        "the three-state enable of port `{name}`{ball} is the output of the \
                         `ODDR` `{oddr}`, which this flow cannot build"
                    ))
                    .with_span(span)
                    .with_note(
                        "the pad's `OLOGIC` has that register (its `TFF`, `TQ` from `T1` and \
                         `T2`), but this flow places an `ODDR` only on the data path, whose \
                         output reaches nothing but the pad's data: nothing would join it to \
                         the enable",
                    )
                    .with_note("drive the enable from a flip-flop in the fabric instead"),
                );
            }
        }
        let tristate = tristate.map(|(cells, data, enables)| {
            let drive = add_net(module, &format!("{name}$drive"), Type::bits(width), span);
            add_assign(module, drive, data, span);
            // One enable for the bus when one cell said when it drives,
            // so one net; one per bit when each bit has its own.
            let mut named: Vec<(ExprId, ExprId)> = Vec::new();
            let oes: Vec<ExprId> = enables
                .iter()
                .enumerate()
                .map(|(bit, enable)| {
                    if let Some((_, oe)) = named.iter().find(|(e, _)| e == enable) {
                        return *oe;
                    }
                    let inverted = if let Some((_, true)) = bel.enable_port() {
                        expr(
                            module,
                            ExprKind::Unary {
                                op: UnaryOp::Not,
                                expr: *enable,
                            },
                            span,
                        )
                    } else {
                        *enable
                    };
                    let suffix = if named.is_empty() {
                        String::new()
                    } else {
                        bit.to_string()
                    };
                    let oe = add_net(module, &format!("{name}$oe{suffix}"), Type::bit(), span);
                    add_assign(module, oe, inverted, span);
                    let oe = net_expr(module, oe, span);
                    named.push((*enable, oe));
                    oe
                })
                .collect();
            (cells, net_expr(module, drive, span), oes)
        });
        if let Some((cells, data, _)) = &tristate {
            absorbed.extend(cells.iter().copied());
            // A tri-stated *output* has no way back in, so what the design
            // reads of its own port is what it drives. Without this the
            // net went undriven once its cell was taken over, and NewAE's
            // Husky reads `target_hs2`, which it drives that way.
            if dir == PortDir::Out {
                add_assign(module, core, *data, span);
            }
        }

        let pad = add_net(module, &format!("{name}$pad"), Type::bits(pins), span);
        module.ports[index].net = pad;
        let pad_value = net_expr(module, pad, span);
        let core_value = net_expr(module, core, span);

        let dir_key = match (dir, &ddr) {
            (PortDir::In, Some(DdrPlan::InBuffer { .. })) => "ddr_in",
            (PortDir::Out, Some(DdrPlan::InBuffer { .. })) => "ddr_out",
            (PortDir::In, _) => "in",
            (PortDir::Out, _) => "out",
            (PortDir::InOut, _) => "inout",
        };
        let site = IoSite {
            port: &name,
            net: core,
            pin: pin.as_deref(),
            io: &io,
            conditions: dir_key,
            span,
        };
        // What the fabric sees, least significant first: the rising-edge
        // half, then the falling-edge half for a DDR port.
        let mut low_bits = Vec::new();
        let mut high_bits = Vec::new();
        let mut pad_bits = Vec::new();
        for bit in 0..pins {
            let pad_bit = slice_expr(module, pad_value, bit, bit, span);
            let pad_port = Name::new(bel.port("pad").unwrap_or("pad"));
            match (dir, &ddr) {
                (PortDir::In, Some(DdrPlan::InBuffer { clk })) => {
                    let clk = net_expr(module, *clk, span);
                    let lo = add_net(module, &format!("{name}$in{bit}"), Type::bit(), span);
                    let hi = add_net(module, &format!("{name}$in{bit}_n"), Type::bit(), span);
                    let mut inputs = vec![(pad_port, pad_bit)];
                    inputs.push((Name::new(bel.port("iclk").unwrap_or("iclk")), clk));
                    if let Some(ce) = bel.port("ce") {
                        let one = const_expr(module, Const::ones(1), span);
                        inputs.push((Name::new(ce), one));
                    }
                    let outputs = vec![
                        (Name::new(bel.port("din").unwrap_or("din")), lo),
                        (Name::new(bel.port("din1").unwrap_or("din1")), hi),
                    ];
                    self.io_cell(module, bel, &site, bit, inputs, outputs);
                    low_bits.push(net_expr(module, lo, span));
                    high_bits.push(net_expr(module, hi, span));
                }
                (PortDir::Out, Some(DdrPlan::InBuffer { clk })) => {
                    let clk = net_expr(module, *clk, span);
                    let net = add_net(module, &format!("{name}$pin{bit}"), Type::bit(), span);
                    let lo = slice_expr(module, core_value, bit, bit, span);
                    let hi = slice_expr(module, core_value, bit + pins, bit + pins, span);
                    let mut inputs = vec![
                        (Name::new(bel.port("dout").unwrap_or("dout")), lo),
                        (Name::new(bel.port("dout1").unwrap_or("dout1")), hi),
                        (Name::new(bel.port("oclk").unwrap_or("oclk")), clk),
                    ];
                    if let Some(ce) = bel.port("ce") {
                        let one = const_expr(module, Const::ones(1), span);
                        inputs.push((Name::new(ce), one));
                    }
                    self.io_cell(module, bel, &site, bit, inputs, vec![(pad_port, net)]);
                    pad_bits.push(net_expr(module, net, span));
                }
                (PortDir::In, beside) => {
                    let mut outputs = Vec::new();
                    let mut from_pad = None;
                    if let Some(port_name) = bel.port("din") {
                        let net = add_net(module, &format!("{name}$in{bit}"), Type::bit(), span);
                        outputs.push((Name::new(port_name), net));
                        from_pad = Some(net_expr(module, net, span));
                    }
                    self.io_cell(module, bel, &site, bit, vec![(pad_port, pad_bit)], outputs);
                    let Some(value) = from_pad else { continue };
                    let value = match &delay {
                        Some(plan) => self.emit_delay(module, plan, value, &name, bit, span),
                        None => value,
                    };
                    match beside {
                        Some(DdrPlan::Beside { bel: reg, clk }) => {
                            let (lo, hi) =
                                self.emit_ddr_in(module, reg, *clk, value, &name, bit, span);
                            low_bits.push(lo);
                            high_bits.push(hi);
                        }
                        _ => low_bits.push(value),
                    }
                }
                (PortDir::Out | PortDir::InOut, beside) => {
                    let net = add_net(module, &format!("{name}$pin{bit}"), Type::bit(), span);
                    pad_bits.push(net_expr(module, net, span));
                    // What the pad drives. For a bidirectional port whose
                    // enable was absorbed that is the tri-state's data,
                    // which is *not* the port's net any more: the net now
                    // carries what the pad reads back.
                    let from = tristate.as_ref().map_or(core_value, |(_, data, _)| *data);
                    let mut value = match beside {
                        Some(DdrPlan::Beside { bel: reg, clk }) => {
                            let lo = slice_expr(module, from, bit, bit, span);
                            let hi = slice_expr(module, from, bit + pins, bit + pins, span);
                            self.emit_ddr_out(module, reg, *clk, (lo, hi), &name, bit, span)
                        }
                        _ => slice_expr(module, from, bit, bit, span),
                    };
                    if let Some(plan) = &delay {
                        value = self.emit_delay(module, plan, value, &name, bit, span);
                    }
                    let mut inputs = Vec::new();
                    if let Some(port_name) = bel.port("dout").filter(|_| !lone_pull) {
                        inputs.push((Name::new(port_name), value));
                    }
                    if (dir == PortDir::InOut || tristate.is_some())
                        && let Some((port_name, active_low)) = bel.enable_port()
                    {
                        let port_name = Name::new(port_name);
                        // One bit, whatever the port's width: an enable
                        // turns the whole bus around at once, which is what
                        // a ULPI bus and every other turnaround does.
                        let enable = match &tristate {
                            // Already in the sense this pin wants: the
                            // inversion, if the pin needed one, happened
                            // where the enable was named.
                            Some((_, _, enables)) => enables[bit as usize],
                            // No enable stated, so the pad drives always,
                            // which on a tri-state pin is a *zero* and on
                            // an output enable a one. Writing the same
                            // constant for both is the bug this role split
                            // exists to make impossible.
                            None if active_low => const_expr(module, Const::zero(1), span),
                            None => const_expr(module, Const::ones(1), span),
                        };
                        inputs.push((port_name, enable));
                    }
                    // The way back in. A bidirectional pad reads the pin,
                    // and that value is what the port's own net carries
                    // now that the tri-state driver is gone.
                    let mut outputs = vec![(pad_port, net)];
                    if tristate.is_some()
                        && let Some(port_name) = bel.port("din")
                    {
                        let read = add_net(module, &format!("{name}$in{bit}"), Type::bit(), span);
                        outputs.push((Name::new(port_name), read));
                        low_bits.push(net_expr(module, read, span));
                    }
                    self.io_cell(module, bel, &site, bit, inputs, outputs);
                }
            }
        }
        let mut fabric = low_bits;
        fabric.extend(high_bits);
        if !fabric.is_empty() {
            fabric.reverse();
            let value = if fabric.len() == 1 {
                fabric[0]
            } else {
                expr(module, ExprKind::Concat(fabric), span)
            };
            add_assign(module, core, value, span);
        }
        if !pad_bits.is_empty() {
            pad_bits.reverse();
            let value = if pad_bits.len() == 1 {
                pad_bits[0]
            } else {
                expr(module, ExprKind::Concat(pad_bits), span)
            };
            add_assign(module, pad, value, span);
        }
        if dir == PortDir::InOut && tristate.is_none() {
            self.diags.push(
                Diagnostic::warning(format!(
                    "inout port `{name}` gets an output-only buffer"
                ))
                .with_code(PARTIAL_IO)
                .with_span(span)
                .with_note(
                    "the pad drives at all times and the input path is left unconnected: an `inout` port becomes a bidirectional pad when a tri-state driver says when it drives — `bufif1 (port, data, enable);` in Verilog, or a conditional assignment to `'Z'` in VHDL",
                ),
            );
        }
        let ddr_report = ddr.as_ref().map(|plan| match plan {
            DdrPlan::InBuffer { clk } => {
                (module.nets[*clk].name.as_str().to_owned(), bel.name.clone())
            }
            DdrPlan::Beside { bel: reg, clk } => {
                (module.nets[*clk].name.as_str().to_owned(), reg.name.clone())
            }
        });
        // A bus constrained bit by bit has no whole-port pin; the report
        // lists the bits' pins instead, least significant first, so a
        // design whose pins went nowhere does not read like one that is
        // placed.
        let pin = pin.or_else(|| {
            let bits: Option<Vec<String>> = (0..pins)
                .map(|bit| {
                    self.constraints
                        .pins
                        .iter()
                        .find(|p| p.port == name && p.bit == Some(bit))
                        .map(|p| p.pin.clone())
                })
                .collect();
            bits.map(|b| b.join(","))
        });
        self.report.io_buffers.push(IoMapping {
            port: name,
            primitive: bel.name.clone(),
            bits: pins,
            pin,
            io_standard: io.io_standard,
            ddr: ddr_report,
            delay: delay.map(|plan| (plan.steps, plan.bel.name.clone())),
        });
    }

    /// The tri-state driver of `net`, as `(cell, data, enable)`, when
    /// exactly one cell drives the whole net and it is a
    /// [`CellKind::Tristate`] — directly, or through one assignment of the
    /// whole of another net that one tri-state drives, which is what
    /// flattening makes of a submodule's tri-stated `output` connected to
    /// a port. That assignment is turned round, so the inner net reads the
    /// port's: whatever read the inner net reads what the port carries.
    ///
    /// # Why the whole net and nothing less
    ///
    /// A bidirectional pad is one buffer per bit and one enable for the
    /// bus, and the enable has to be the *same* signal on every bit: a
    /// pad whose data comes from one place and whose enable comes from
    /// another is two half-turnarounds and not a bus. The IR's `Tristate`
    /// cell is exactly that shape — `y` and `a` the same width, `en` one
    /// bit — so requiring that one such cell drives the whole net is the
    /// same requirement, stated where it can be checked.
    ///
    /// Anything else answers `None`: a net two tri-states share (a real
    /// bus, resolved in the fabric, which no FPGA does), a net a tri-state
    /// drives only part of, or a port with an assignment beside its
    /// tri-state. An `inout` port then tries `absorbed_bitwise`, and failing
    /// that is buffered as an output with a warning saying so. None of those
    /// is refused, because refusing would make a design that used to build
    /// stop building; each is reported.
    fn absorbed_tristate(
        &mut self,
        module: &mut Module,
        net: NetId,
    ) -> Option<(CellId, ExprId, ExprId)> {
        let only = |module: &Module, net: NetId| -> Option<Option<CellId>> {
            let mut found = None;
            for (id, cell) in module.cells.iter() {
                if !cell.outputs.iter().any(|(_, out)| *out == net) {
                    continue;
                }
                // Two drivers, or one that is not a tri-state: a bus the
                // fabric would have to resolve, or no enable to read.
                if cell.kind != CellKind::Tristate || found.is_some() {
                    return None;
                }
                found = Some(id);
            }
            Some(found)
        };
        let tristate = |module: &Module, id: CellId| -> Option<(ExprId, ExprId)> {
            let cell = &module.cells[id];
            Some((cell.input("a")?, cell.input("en")?))
        };
        if let Some(id) = only(module, net)? {
            if module
                .assigns
                .iter()
                .any(|a| a.target.nets().contains(&net))
            {
                return None;
            }
            let (data, enable) = tristate(module, id)?;
            return Some((id, data, enable));
        }
        // No cell drives the port, so perhaps one assignment of a whole
        // net does, and a tri-state drives that: what flattening makes of
        // a submodule's tri-stated `output` connected to the port. The
        // assignment turns round, so the inner net reads the port's.
        let mut via = None;
        for (index, assign) in module.assigns.iter().enumerate() {
            if !assign.target.nets().contains(&net) {
                continue;
            }
            let (Lvalue::Net(_), Some(inner)) =
                (&assign.target, module.expr(assign.value).as_net())
            else {
                return None;
            };
            if via.is_some() {
                return None;
            }
            via = Some((index, inner));
        }
        let (index, inner) = via?;
        let id = only(module, inner)??;
        // A tri-state on a net an `inout` port is also assigned is that pad's,
        // and an output assigned the net reads what is on the pin: taking it
        // for the output's own enable drove the output and left the pad
        // undriven, on `IOBUF u(.IO(pad), .O(x)); assign r = x;`.
        let direction = |n: NetId| module.ports.iter().find(|p| p.net == n).map(|p| p.dir);
        if direction(net) != Some(PortDir::InOut)
            && (direction(inner) == Some(PortDir::InOut)
                || module.assigns.iter().any(|a| {
                    matches!(a.target, Lvalue::Net(other)
                    if other != net && direction(other) == Some(PortDir::InOut))
                        && module.expr(a.value).as_net() == Some(inner)
                }))
        {
            return None;
        }
        if module
            .assigns
            .iter()
            .any(|a| a.target.nets().contains(&inner))
            || module.nets[inner].ty.width() != module.nets[net].ty.width()
        {
            return None;
        }
        let (data, enable) = tristate(module, id)?;
        let span = module.assigns[index].span;
        module.assigns[index].target = Lvalue::Net(inner);
        module.assigns[index].value = net_expr(module, net, span);
        Some((id, data, enable))
    }

    /// An `inout` port's drivers bit by bit, as `(cells, data, enables)`,
    /// when no one tri-state drives the whole net but each bit is either
    /// one bit of a tri-state's output, driven by an ordinary assignment,
    /// or driven by nothing at all.
    ///
    /// A pin shared between functions has its own enable: NewAE's
    /// ChipWhisperer-Husky drives each of its eight USERIO pins from its own
    /// `assign d[i] = ... ? ... : 1'bz`, and reads `target_MISO` without
    /// ever driving it. Every IO buffer has its own enable pin, so nothing
    /// in the fabric asks for one enable per bus; `absorbed_tristate`'s
    /// rule is the right one for a bus a single driver turns around, and
    /// this is the case beside it. A bit nothing drives is an input: its
    /// enable is zero. A bit an ordinary assignment drives is driven
    /// always.
    ///
    /// The assignments that put a tri-state's output into the port are
    /// turned round, so the tri-state's net reads the pin back, as the
    /// port's own net does once the buffer is built: anything that read the
    /// net before reads what is on the pin now. A port with any other
    /// driver — a cell other than a tri-state, a variable index — answers
    /// `None`, and is buffered as it always was.
    fn absorbed_bitwise(
        &mut self,
        module: &mut Module,
        net: NetId,
        width: u32,
    ) -> Option<(Vec<CellId>, ExprId, Vec<ExprId>)> {
        if module
            .cells
            .iter()
            .any(|(_, c)| c.outputs.iter().any(|(_, out)| *out == net))
        {
            return None;
        }
        // Who drives each bit: a tri-state's output bit, a value bit, or
        // nothing.
        #[derive(Clone, Copy)]
        enum Bit {
            Free,
            Tri { cell: CellId, bit: u32 },
            Value { assign: usize, bit: u32 },
        }
        let mut bits = vec![Bit::Free; width as usize];
        let mut used_assigns = Vec::new();
        let tristate_of = |module: &Module, t: NetId| -> Option<CellId> {
            let mut found = None;
            for (id, cell) in module.cells.iter() {
                if cell.outputs.iter().any(|(_, out)| *out == t) {
                    if cell.kind != CellKind::Tristate || found.is_some() {
                        return None;
                    }
                    found = Some(id);
                }
            }
            found
        };
        for (index, assign) in module.assigns.iter().enumerate() {
            let (lo, hi) = match &assign.target {
                Lvalue::Net(n) if *n == net => (0, width - 1),
                Lvalue::Slice { net: n, hi, lo } if *n == net => (*lo, *hi),
                other if other.nets().contains(&net) => return None,
                _ => continue,
            };
            // The value: a tri-state's output, or a slice of one, or
            // anything else.
            let value = module.expr(assign.value);
            let source = match &value.kind {
                ExprKind::Net(t) => Some((*t, 0)),
                ExprKind::Slice { base, lo: from, .. } => {
                    module.expr(*base).as_net().map(|t| (t, *from))
                }
                _ => None,
            };
            let cell = source.and_then(|(t, from)| tristate_of(module, t).map(|c| (c, from)));
            for (k, bit) in (lo..=hi).enumerate() {
                let k = u32::try_from(k).unwrap_or(0);
                let slot = bits.get_mut(bit as usize)?;
                if !matches!(slot, Bit::Free) {
                    return None;
                }
                *slot = match cell {
                    Some((cell, from)) => Bit::Tri {
                        cell,
                        bit: from + k,
                    },
                    None => Bit::Value {
                        assign: index,
                        bit: k,
                    },
                };
            }
            used_assigns.push(index);
        }
        // Nothing to say beyond the plain output buffer: every bit an
        // ordinary value.
        if bits.iter().all(|b| matches!(b, Bit::Value { .. })) {
            return None;
        }
        let span = module.span;
        let mut data = Vec::with_capacity(width as usize);
        let mut enables = Vec::with_capacity(width as usize);
        let mut cells: Vec<CellId> = Vec::new();
        for bit in &bits {
            match *bit {
                Bit::Free => {
                    data.push(const_expr(module, Const::zero(1), span));
                    enables.push(const_expr(module, Const::zero(1), span));
                }
                Bit::Value { assign, bit } => {
                    let value = module.assigns[assign].value;
                    data.push(slice_expr(module, value, bit, bit, span));
                    enables.push(const_expr(module, Const::ones(1), span));
                }
                Bit::Tri { cell, bit } => {
                    let c = &module.cells[cell];
                    let (a, en) = (c.input("a")?, c.input("en")?);
                    data.push(slice_expr(module, a, bit, bit, span));
                    enables.push(en);
                    if !cells.contains(&cell) {
                        cells.push(cell);
                    }
                }
            }
        }
        // The assignments into the port turned round: each tri-state's
        // output reads the pin back. An ordinary value's assignment simply
        // goes, since the port's net is about to carry the pin.
        let mut back = Vec::new();
        for &index in &used_assigns {
            let assign = &module.assigns[index];
            let (lo, hi) = match &assign.target {
                Lvalue::Slice { lo, hi, .. } => (*lo, *hi),
                _ => (0, width - 1),
            };
            let value = module.expr(assign.value);
            let target = match &value.kind {
                ExprKind::Net(t) if tristate_of(module, *t).is_some() => Some(Lvalue::Net(*t)),
                ExprKind::Slice {
                    base,
                    lo: from,
                    hi: to,
                } if module
                    .expr(*base)
                    .as_net()
                    .is_some_and(|t| tristate_of(module, t).is_some()) =>
                {
                    module.expr(*base).as_net().map(|t| Lvalue::Slice {
                        net: t,
                        hi: *to,
                        lo: *from,
                    })
                }
                _ => None,
            };
            if let Some(target) = target {
                back.push((target, lo, hi));
            }
        }
        let mut index = 0usize;
        module.assigns.retain(|_| {
            let keep = !used_assigns.contains(&index);
            index += 1;
            keep
        });
        let pin = net_expr(module, net, span);
        for (target, lo, hi) in back {
            let value = slice_expr(module, pin, hi, lo, span);
            module.assigns.push(crate::ir::Assign {
                target,
                value,
                delay: None,
                attrs: crate::ir::Attrs::new(),
                span,
            });
        }
        data.reverse();
        let data = if data.len() == 1 {
            data[0]
        } else {
            expr(module, ExprKind::Concat(data), span)
        };
        Some((cells, data, enables))
    }

    /// One IO buffer cell, with the parameters its direction and options
    /// select and the constraints that produced it as attributes.
    fn io_cell(
        &mut self,
        module: &mut Module,
        bel: &BelKind,
        site: &IoSite<'_>,
        bit: u32,
        mut inputs: Vec<(Name, ExprId)>,
        mut outputs: Vec<(Name, NetId)>,
    ) -> CellId {
        // A `DIFF_OUT` buffer's complement, on the net `flow::primitive_instances`
        // kept for this bit.
        if let Some(port) = bel.port("din_n")
            && let Some(net) = module.nets[site.net]
                .attrs
                .get(&format!("io_diff_out{bit}"))
                .and_then(AttrValue::as_str)
                .and_then(|name| module.net_by_name(name))
        {
            outputs.push((Name::new(port), net));
        }
        // A receiver's disables, on the nets `flow::primitive_instances` kept.
        for (role, key) in [
            ("ibufdisable", "io_ibufdisable"),
            ("intermdisable", "io_intermdisable"),
        ] {
            let Some(port) = bel.port(role) else { continue };
            let Some(net) = module.nets[site.net]
                .attrs
                .get(key)
                .and_then(AttrValue::as_str)
                .and_then(|name| module.net_by_name(name))
            else {
                continue;
            };
            let width = module.nets[net].ty.width().unwrap_or(1);
            let value = net_expr(module, net, site.span);
            let value = if width > 1 {
                slice_expr(module, value, bit, bit, site.span)
            } else {
                value
            };
            inputs.push((Name::new(port), value));
        }
        let cell = add_cell(
            module,
            &format!("{}$io{bit}", site.port),
            CellKind::Blackbox(Name::new(bel.name.clone())),
            inputs,
            outputs,
            site.span,
        );
        for (key, value) in &bel.params {
            module.cells[cell].params.set(key.clone(), value.clone());
        }
        for (key, value) in bel.params_when(site.conditions) {
            module.cells[cell].params.set(key.clone(), value.clone());
        }
        // A bus is constrained bit by bit (`set_io key[2] C7`), so each
        // buffer takes its own bit's assignment; `pin_of` falls back to a
        // whole-port one. Without this every bit of a bus constrained that
        // way got no pin at all, and a placer that reads the attribute put
        // it on any pad.
        let constraints = self.constraints;
        let assignment = constraints.pin_of(site.port, Some(bit));
        let io = assignment.map_or(site.io, |a| &a.io);
        let pin = assignment
            .map(|a| a.pin.as_str())
            .filter(|p| !p.is_empty())
            .or(site.pin);
        if io.pullup == Some(true) {
            for (key, value) in bel.params_when("pullup") {
                module.cells[cell].params.set(key.clone(), value.clone());
            }
        }
        let attrs = &mut module.cells[cell].attrs;
        attrs.set("port", site.port.to_owned());
        if let Some(pin) = pin {
            attrs.set("pin", pin.to_owned());
        }
        if let Some(standard) = &io.io_standard {
            attrs.set("io_standard", standard.clone());
        }
        if let Some(drive) = io.drive {
            attrs.set("drive", i64::from(drive));
        }
        if let Some(slew) = &io.slew {
            attrs.set("slew", slew.clone());
        }
        if let Some(pullup) = io.pullup {
            attrs.set("pullup", i64::from(pullup));
        }
        if let Some(pulldown) = io.pulldown {
            attrs.set("pulldown", i64::from(pulldown));
        }
        if let Some(keeper) = io.keeper {
            attrs.set("keeper", i64::from(keeper));
        }
        if let Some(term) = &io.in_term {
            attrs.set("in_term", term.clone());
        }
        if let Some(term) = io.diff_term {
            attrs.set("diff_term", i64::from(term));
        }
        if let Some(low) = io.ibuf_low_pwr {
            attrs.set("ibuf_low_pwr", i64::from(low));
        }
        // What was stated of the pair's `_N` ball, which has no cell: Vivado
        // takes either ball's word for the pair (`nonly_term`, `nonly_pull`).
        // Only what the first does not say, and by the same bit: a pair
        // crossing bits of two vectors keeps its first ball's options alone.
        let partner = module.nets[site.net]
            .attrs
            .get("io_pair_n")
            .and_then(AttrValue::as_str)
            .map(str::to_owned);
        if let Some(n) = &partner
            && let Some(other) = constraints.pin_of(n, Some(bit)).map(|a| &a.io)
        {
            let ball = constraints.pin_of(n, Some(bit)).map(|a| a.pin.clone());
            let attrs = &mut module.cells[cell].attrs;
            if let Some(ball) = ball.filter(|b| !b.is_empty()) {
                attrs.set("io_pair_ball", ball);
            }
            if let (Some(p), Some(q)) = (&io.io_standard, &other.io_standard)
                && !p.eq_ignore_ascii_case(q)
            {
                attrs.set("io_pair_standard", q.clone());
            }
            if io.pullup.is_none() && other.pullup == Some(true) {
                attrs.set("pullup", 1i64);
            }
            if io.pulldown.is_none() && other.pulldown == Some(true) {
                attrs.set("pulldown", 1i64);
            }
            if io.keeper.is_none() && other.keeper == Some(true) {
                attrs.set("keeper", 1i64);
            }
            if let (None, Some(term)) = (&io.in_term, &other.in_term) {
                attrs.set("in_term", term.clone());
            }
            if let (None, Some(term)) = (io.diff_term, other.diff_term) {
                attrs.set("diff_term", i64::from(term));
            }
            if let (None, Some(low)) = (io.ibuf_low_pwr, other.ibuf_low_pwr) {
                attrs.set("ibuf_low_pwr", i64::from(low));
            }
        }
        if let Some(n) = partner {
            module.cells[cell].attrs.set("io_pair", 1i64);
            // And which port the second ball is, for what reads the mapped
            // netlist alone (`xray::vivado`'s differential buffer, whose `IB`
            // or `OB` is that port): the port's net keeps nothing of it.
            module.cells[cell].attrs.set("io_pair_port", n);
        }
        // What an instantiated buffer said of its pad, and a `PULLUP` or
        // `PULLDOWN` cell on the pad, carried on the port's net by
        // `flow::primitive_instances`. A constraint outranks it, as in Vivado
        // (`inst_std_conflict`).
        for key in [
            "ibuf_low_pwr",
            "pullup",
            "pulldown",
            "keeper",
            "pull_cell",
            "io_ibufdisable_one",
            "io_intermdisable_one",
            "io_read",
            "io_standard",
            "in_term",
            "diff_term",
            "drive",
            "slew",
        ] {
            if module.cells[cell].attrs.get(key).is_none()
                && let Some(value) = module.nets[site.net].attrs.get(key).cloned()
            {
                module.cells[cell].attrs.set(key, value);
            }
        }
        cell
    }

    /// A warning about an IO option that could not be honoured.
    fn io_warning(&mut self, port: &str, span: Span, why: &str) {
        self.diags.push(
            Diagnostic::warning(format!("port `{port}`: {why}"))
                .with_code(NO_IO_REGISTER)
                .with_span(span),
        );
        self.note(format!("port `{port}`: {why}"));
    }

    /// How a double-data-rate port is built on this device, or `None`
    /// (with an error saying why) when it cannot be, in which case the
    /// port is buffered as an ordinary one.
    #[allow(clippy::too_many_arguments)]
    fn ddr_plan(
        &mut self,
        module: &Module,
        bel: &BelKind,
        port: &str,
        dir: PortDir,
        width: u32,
        clock: &str,
        span: Span,
    ) -> Option<DdrPlan> {
        let refuse = |this: &mut Self, why: String| {
            this.diags.push(
                Diagnostic::error(format!(
                    "port `{port}` asks for double-data-rate registers, but {why}"
                ))
                .with_code(NO_IO_REGISTER)
                .with_span(span)
                .with_note("it is buffered as an ordinary port, one pin per bit"),
            );
            this.note(format!("port `{port}` is not double data rate: {why}"));
            None
        };
        if dir == PortDir::InOut {
            return refuse(self, "a bidirectional one is not supported".to_owned());
        }
        if !width.is_multiple_of(2) {
            return refuse(
                self,
                format!(
                    "it is {width} bits wide, and a DDR port carries two bits per pin: the \
                     rising-edge half, then the falling-edge half"
                ),
            );
        }
        let Some(clk) = module.net_by_name(clock) else {
            return refuse(self, format!("there is no clock net `{clock}`"));
        };
        let (own, conditions, beside_role, beside_ports): (&[&str], &str, BelRole, &[&str]) =
            if dir == PortDir::In {
                (
                    &["din", "din1", "iclk"],
                    "ddr_in",
                    BelRole::DdrIn,
                    &["d", "clk", "q0", "q1"],
                )
            } else {
                (
                    &["dout", "dout1", "oclk"],
                    "ddr_out",
                    BelRole::DdrOut,
                    &["d0", "d1", "clk", "q"],
                )
            };
        if bel.has_ports(own) && !bel.params_when(conditions).is_empty() {
            return Some(DdrPlan::InBuffer { clk });
        }
        if let Some(reg) = self.device.bel(beside_role)
            && reg.has_ports(beside_ports)
        {
            return Some(DdrPlan::Beside {
                bel: Box::new(reg.clone()),
                clk,
            });
        }
        refuse(
            self,
            format!(
                "`{}` declares neither an IO buffer that registers both edges nor a `{}` register",
                self.device.name,
                beside_role.keyword()
            ),
        )
    }

    /// The delay element for a port, or `None` (with a warning) when the
    /// device has none or cannot delay that far.
    fn delay_plan(&mut self, port: &str, steps: u32, span: Span) -> Option<DelayPlan> {
        let Some(bel) = self.device.bel(BelRole::IoDelay).cloned() else {
            self.io_warning(
                port,
                span,
                &format!(
                    "`{}` has no programmable IO delay, so the {steps}-step delay asked for is \
                     not applied",
                    self.device.name
                ),
            );
            return None;
        };
        let Some((param, max)) = bel
            .params_when("value")
            .first()
            .map(|(key, value)| (key.clone(), value.as_int().unwrap_or(0)))
        else {
            self.io_warning(
                port,
                span,
                &format!(
                    "the database does not say which parameter of `{}` carries the delay",
                    bel.name
                ),
            );
            return None;
        };
        if !bel.has_ports(&["i", "o"]) {
            self.io_warning(
                port,
                span,
                &format!("`{}` has no (i, o) port map", bel.name),
            );
            return None;
        }
        if i64::from(steps) > max {
            self.io_warning(
                port,
                span,
                &format!(
                    "`{}` delays at most {max} steps and {steps} were asked for, so the delay is \
                     not applied",
                    bel.name
                ),
            );
            return None;
        }
        Some(DelayPlan { bel, param, steps })
    }

    /// One delay element on `value`, returning the delayed signal.
    fn emit_delay(
        &mut self,
        module: &mut Module,
        plan: &DelayPlan,
        value: ExprId,
        port: &str,
        bit: u32,
        span: Span,
    ) -> ExprId {
        let out = add_net(module, &format!("{port}$dly{bit}"), Type::bit(), span);
        let cell = add_cell(
            module,
            &format!("{port}$delay{bit}"),
            CellKind::Blackbox(Name::new(plan.bel.name.clone())),
            vec![(Name::new(plan.bel.port("i").unwrap_or("i")), value)],
            vec![(Name::new(plan.bel.port("o").unwrap_or("o")), out)],
            span,
        );
        for (key, value) in &plan.bel.params {
            module.cells[cell].params.set(key.clone(), value.clone());
        }
        module.cells[cell]
            .params
            .set(plan.param.clone(), AttrValue::Int(i64::from(plan.steps)));
        net_expr(module, out, span)
    }

    /// A DDR input register beside the IO buffer, returning the bits
    /// captured on the rising and on the falling edge.
    #[allow(clippy::too_many_arguments)]
    fn emit_ddr_in(
        &mut self,
        module: &mut Module,
        reg: &BelKind,
        clk: NetId,
        value: ExprId,
        port: &str,
        bit: u32,
        span: Span,
    ) -> (ExprId, ExprId) {
        let clock = net_expr(module, clk, span);
        let lo = add_net(module, &format!("{port}$q{bit}"), Type::bit(), span);
        let hi = add_net(module, &format!("{port}$q{bit}_n"), Type::bit(), span);
        let mut inputs = vec![
            (Name::new(reg.port("d").unwrap_or("d")), value),
            (Name::new(reg.port("clk").unwrap_or("clk")), clock),
        ];
        if let Some(rst) = reg.port("rst") {
            let zero = const_expr(module, Const::zero(1), span);
            inputs.push((Name::new(rst), zero));
        }
        let cell = add_cell(
            module,
            &format!("{port}$iddr{bit}"),
            CellKind::Blackbox(Name::new(reg.name.clone())),
            inputs,
            vec![
                (Name::new(reg.port("q0").unwrap_or("q0")), lo),
                (Name::new(reg.port("q1").unwrap_or("q1")), hi),
            ],
            span,
        );
        for (key, value) in &reg.params {
            module.cells[cell].params.set(key.clone(), value.clone());
        }
        (net_expr(module, lo, span), net_expr(module, hi, span))
    }

    /// A DDR output register beside the IO buffer, launching `bits.0` on
    /// the rising edge and `bits.1` on the falling one.
    #[allow(clippy::too_many_arguments)]
    fn emit_ddr_out(
        &mut self,
        module: &mut Module,
        reg: &BelKind,
        clk: NetId,
        bits: (ExprId, ExprId),
        port: &str,
        bit: u32,
        span: Span,
    ) -> ExprId {
        let clock = net_expr(module, clk, span);
        let out = add_net(module, &format!("{port}$d{bit}"), Type::bit(), span);
        let mut inputs = vec![
            (Name::new(reg.port("d0").unwrap_or("d0")), bits.0),
            (Name::new(reg.port("d1").unwrap_or("d1")), bits.1),
            (Name::new(reg.port("clk").unwrap_or("clk")), clock),
        ];
        if let Some(rst) = reg.port("rst") {
            let zero = const_expr(module, Const::zero(1), span);
            inputs.push((Name::new(rst), zero));
        }
        let cell = add_cell(
            module,
            &format!("{port}$oddr{bit}"),
            CellKind::Blackbox(Name::new(reg.name.clone())),
            inputs,
            vec![(Name::new(reg.port("q").unwrap_or("q")), out)],
            span,
        );
        for (key, value) in &reg.params {
            module.cells[cell].params.set(key.clone(), value.clone());
        }
        net_expr(module, out, span)
    }

    // --- clock generators ---------------------------------------------------

    /// Instantiates a PLL for every clock constraint that names a net
    /// nothing drives, generating it from a clock constrained on an input
    /// port.
    ///
    /// That is how a design asks for a frequency: it declares the clock
    /// net, uses it, and constrains it to the period it wants, next to
    /// the constraint that states what the board's oscillator provides.
    /// A constrained net that *is* driven — by a divider in logic, say —
    /// is a description of a clock that already exists and is left
    /// alone.
    fn clock_generators(&mut self, module: &mut Module) {
        if self.constraints.clocks.is_empty() {
            return;
        }
        let driven = super::constraints::driven_nets(module);
        let mut sources: Vec<(String, NetId, f64)> = Vec::new();
        let mut wanted: Vec<(String, NetId, f64, Span)> = Vec::new();
        for clock in &self.constraints.clocks {
            let frequency = clock.frequency_mhz();
            if frequency <= 0.0 {
                continue;
            }
            // A clock constraint names either a net or a port. In reticle's
            // `$pad` IO model a port and its net carry different names
            // (`port clk in %clk$pad`), so a reference clock written on the
            // port's net (`clock_mhz`) arrives here as a net name `module.port`
            // cannot find, and one written on the port name (`create_clock`)
            // arrives as a name `net_by_name` cannot find. Prefer a net of
            // that name — the buffered clock, which is what a PLL takes its
            // reference from — and fall back to the port's own net, which
            // survives dead-code elimination because it is a port.
            let net = module
                .net_by_name(&clock.net)
                .or_else(|| module.port(&clock.net).map(|p| p.net));
            let Some(net) = net else {
                continue;
            };
            // An input either way: the name is an input port, or the net it
            // resolved to is one an input port exposes (`port_of_net`).
            let is_input = module
                .port(&clock.net)
                .or_else(|| module.port_of_net(net))
                .is_some_and(|p| p.dir == PortDir::In);
            if is_input {
                sources.push((clock.net.clone(), net, frequency));
            } else if !driven.get(net.index()).copied().unwrap_or(true) {
                wanted.push((clock.net.clone(), net, frequency, clock.span));
            }
        }
        if wanted.is_empty() {
            return;
        }
        let shapes: Vec<PllShape> = self
            .device
            .clock_resources
            .plls
            .iter()
            .filter(|p| p.is_configurable())
            .cloned()
            .collect();
        // Several lines may describe one physical block used different
        // ways, so the budget is the largest count, not their sum.
        let budget = shapes.iter().filter_map(|p| p.count).max();
        let mut used = 0u32;
        for (name, net, frequency, span) in wanted {
            let refuse = |this: &mut Self, why: String| {
                this.diags.push(
                    Diagnostic::error(format!(
                        "clock `{name}` asks for {frequency:.3} MHz and nothing drives it, but no \
                         PLL can be built for it: {why}"
                    ))
                    .with_code(NO_PLL)
                    .with_span(span),
                );
                this.note(format!("clock `{name}` gets no PLL: {why}"));
            };
            if shapes.is_empty() {
                refuse(
                    self,
                    format!(
                        "`{}` describes no PLL with its dividers and ports",
                        self.device.name
                    ),
                );
                continue;
            }
            if budget.is_some_and(|b| used >= b) {
                refuse(
                    self,
                    format!(
                        "`{}` has {} PLL(s) and they are all in use",
                        self.device.name,
                        budget.unwrap_or(0)
                    ),
                );
                continue;
            }
            let mut best: Option<(usize, usize, PllSolution)> = None;
            let mut reasons: Vec<String> = Vec::new();
            for (source_index, (_, source, input)) in sources.iter().enumerate() {
                if *source == net {
                    continue;
                }
                for (shape_index, shape) in shapes.iter().enumerate() {
                    match super::pll::solve(shape, *input, frequency) {
                        Ok(solution) => {
                            let better = best.as_ref().is_none_or(|(_, _, b)| {
                                solution.error_mhz().abs() < b.error_mhz().abs()
                            });
                            if better {
                                best = Some((source_index, shape_index, solution));
                            }
                        }
                        Err(why) => reasons.push(why),
                    }
                }
            }
            let Some((source_index, shape_index, solution)) = best else {
                let why = if sources.is_empty() {
                    "no clock is constrained on an input port to generate it from".to_owned()
                } else {
                    reasons.join("; ")
                };
                refuse(self, why);
                continue;
            };
            used += 1;
            let (source_name, source, _) = &sources[source_index];
            let shape = &shapes[shape_index];
            self.emit_pll(module, shape, &solution, *source, net, span);
            let mapping = PllMapping {
                net: name.clone(),
                source: source_name.clone(),
                primitive: shape.name.clone(),
                input_hz: super::pll::to_hz(solution.input_mhz),
                requested_hz: super::pll::to_hz(solution.requested_mhz),
                achieved_hz: super::pll::to_hz(solution.achieved_mhz),
                vco_hz: super::pll::to_hz(solution.vco_mhz),
                params: solution.params.clone(),
            };
            // A PLL a percent off is still a PLL, and whether that is
            // close enough is the designer's call; past that it deserves
            // to be said out loud rather than found in a report.
            if solution.error_ppm().abs() > 10_000.0 {
                self.diags.push(
                    Diagnostic::warning(format!(
                        "clock `{name}` asks for {frequency:.3} MHz and the nearest `{}` can make \
                         from `{source_name}` is {:.3} MHz ({:+.1} %)",
                        shape.name,
                        solution.achieved_mhz,
                        solution.error_ppm() / 1e4
                    ))
                    .with_code(NO_PLL)
                    .with_span(span),
                );
            }
            self.report.plls.push(mapping);
        }
    }

    /// Instantiates one PLL, configured by `solution`, from `source` to
    /// `out`.
    fn emit_pll(
        &mut self,
        module: &mut Module,
        shape: &PllShape,
        solution: &PllSolution,
        source: NetId,
        out: NetId,
        span: Span,
    ) {
        let name = module.nets[out].name.as_str().to_owned();
        let reference = net_expr(module, source, span);
        let mut inputs = vec![(Name::new(shape.port("ref").unwrap_or("REF")), reference)];
        let mut outputs = vec![(Name::new(shape.port("out").unwrap_or("OUT")), out)];
        match (shape.port("fbout"), shape.port("fb")) {
            // A block that brings its feedback tap out on a pin of its
            // own and expects the loop closed outside it: the Xilinx
            // `PLLE2_BASE`, whose `CLKFBOUT` has to reach `CLKFBIN` or
            // the phase detector sees nothing. The net between them is
            // the whole loop, and the dividers the solver chose already
            // assume it is a plain wire.
            (Some(fbout), Some(fbin)) => {
                let net = add_net(module, &format!("{name}$fb"), Type::bit(), span);
                outputs.push((Name::new(fbout), net));
                inputs.push((Name::new(fbin), net_expr(module, net, span)));
            }
            // Feedback taken from the output is wired back from the
            // output, which is what the formula the solver used assumes.
            (None, Some(port)) if shape.feedback == PllFeedback::Output => {
                let feedback = net_expr(module, out, span);
                inputs.push((Name::new(port), feedback));
            }
            _ => {}
        }
        for (port, level) in &shape.ties {
            let value = const_expr(module, Const::from_bool(*level), span);
            inputs.push((Name::new(port.clone()), value));
        }
        // The lock indicator, when the design asked for it: a net nothing
        // drives, carrying `clock_locked = "<this clock>"`. It is the same
        // shape of request as the clock itself — a net the design reads
        // and leaves to the flow to drive — and without it a PLL's LOCKED
        // has no name a design could use. A net something already drives
        // is left alone; the netlist check reports a second driver better
        // than this could.
        if let Some(lock) = shape.port("lock") {
            let driven = super::constraints::driven_nets(module);
            let asked: Vec<NetId> = module
                .nets
                .iter()
                .filter(|(id, net)| {
                    net.attrs.get("clock_locked").and_then(AttrValue::as_str) == Some(name.as_str())
                        && !driven.get(id.index()).copied().unwrap_or(true)
                })
                .map(|(id, _)| id)
                .collect();
            if let Some(net) = asked.first() {
                outputs.push((Name::new(lock), *net));
            }
        }
        let cell = add_cell(
            module,
            &format!("{name}$pll"),
            CellKind::Blackbox(Name::new(shape.name.clone())),
            inputs,
            outputs,
            span,
        );
        let target = &mut module.cells[cell];
        for (key, value) in &shape.params {
            target.params.set(Name::new(key.clone()), value.clone());
        }
        for (key, value) in &solution.params {
            target
                .params
                .set(Name::new(key.clone()), AttrValue::Int(*value));
        }
        target.attrs.set(
            "frequency_mhz",
            AttrValue::String(format!("{:.6}", solution.achieved_mhz)),
        );
    }

    // --- clock buffers ------------------------------------------------------

    fn clock_buffers(&mut self, module: &mut Module) {
        let Some(bel) = self.device.bel(BelRole::GlobalBuffer).cloned() else {
            return;
        };
        if !bel.has_ports(&["i", "o"]) {
            self.note(format!(
                "the global buffer `{}` of `{}` has no (i, o) port map",
                bel.name, self.device.name
            ));
            return;
        }
        // A distributed RAM is clocked, and by this point in the flow it is
        // no longer a `MemWrPort`: `block_rams` runs first and has already
        // turned it into the family's own primitive. So its write clock has
        // to be recognised by primitive name and rewired on its own port —
        // which is what was missing, and the symptom was a write clock that
        // reached its slice through **data wires** while every flip-flop of
        // the same design was on a global network. That is skew nobody has a
        // model for, and Lattice's own packer puts a write clock on the
        // network in all 111 distributed RAMs of this board's reference
        // bitstreams; see `docs/fpga-trellis.md`.
        // Every shape of one, since a 7-series `SLICEM` has nine of them and a
        // `RAM32M` is clocked just as a `RAM64X1D` is.
        let lutram_clocks: Vec<(String, String)> = self
            .device
            .bels
            .iter()
            .filter(|b| b.role == BelRole::LutRam)
            .filter_map(|ram| ram.port("wclk").map(|p| (ram.name.clone(), p.to_owned())))
            .collect();
        // A **block** RAM is the same case one size up, and it has a clock
        // per physical port rather than one: a `DP16KD` is `CLKA` and
        // `CLKB`, usually the same net, and both of them have to reach the
        // global network or the memory is clocked off data wires. Taken
        // from the `bram` line's own `port rw` entries, so nothing here
        // names a Lattice port.
        let bram_clocks: Vec<(String, String)> = self
            .device
            .block_rams
            .iter()
            .flat_map(|shape| {
                shape.port_map.iter().filter_map(|port| {
                    port.signal("clk")
                        .map(|name| (shape.name.clone(), name.to_owned()))
                })
            })
            // A `DSP48E1`'s, which until it had a site nothing needed to reach.
            // Left out, a block's registers were clocked over data wires while
            // the flip-flops around it were on the network, and every bit of
            // the block still matched Vivado's: only its clock's route differed.
            .chain(self.device.dsps.iter().filter_map(|shape| {
                shape
                    .port("clk")
                    .map(|name| (shape.name.clone(), name.to_owned()))
            }))
            .collect();
        // A clock manager's and the XADC's register port is clocked too,
        // `DCLK` (and a clock manager's phase shift, `PSCLK`), and they
        // moved with nothing: the Husky Plus's `clk_usb` went onto its
        // buffer for every flip-flop and stayed on the pad's own net for
        // its three MMCMs' and the XADC's ports, which then reached their
        // `DCLK` over general interconnect. One MMCM's port answered every
        // read with the one before; see `xray::clock_pin_roles`. A DDR
        // register beside a pad is clocked the same way, and on the Husky
        // Plus reached its clock over general interconnect. Taken from each
        // primitive's own port map, as the RAMs' are.
        let port_clocks: Vec<(String, String)> = self
            .device
            .bels
            .iter()
            .filter(|b| {
                matches!(
                    b.role,
                    BelRole::Mmcm
                        | BelRole::Pll
                        | BelRole::Sysmon
                        // A configuration primitive's `CLK`, which Vivado
                        // takes off the global network.
                        | BelRole::Icap
                        | BelRole::Capture
                        | BelRole::Dna
                        | BelRole::Startup
                        | BelRole::DdrIn
                        | BelRole::DdrOut
                        | BelRole::Srl32
                        | BelRole::Srl16
                        | BelRole::IoDelay
                        | BelRole::IoDelayControl // A 7-series FIFO by name, read and written on a clock each, as a
                                                  // block RAM's two ports are.
                ) || b.port("p0_clk").is_some()
            })
            // An input delay's `C` and its controller's `REFCLK` too, which
            // Vivado puts on a global buffer (`idelaye2_probe`).
            // A serialiser's other clocks too, `CLKDIV`, `CLKB`, `OCLK` and
            // the rest: left on the pad's net while `CLK` moved, an
            // `OSERDESE2` had its two clocks on two kinds of route, which
            // Vivado refuses (`REQP-1975`, `oserdese2_probe` under
            // `run_placed.sh`). A role whose port another role names already
            // (an `IDDR`'s `clkb` is its `C`) is that port once.
            //
            // A clock manager's reference input is a clock sink too: `ref`
            // (`CLKIN1`), the second input `clkin2` (`CLKIN2`) and the
            // feedback input `fb` (`CLKFBIN`). Vivado takes a clock-capable
            // pin into an MMCM or a PLL over the global clock network, not
            // on general interconnect, and an `MMCME2_BASE` fed straight
            // from the pin never raised `LOCKED` on an XC7A100T while the
            // same source through a `BUFG` did (issue #16). Left out, the
            // flow buffered the pin only when it also clocked flip-flops
            // and otherwise warned the net clocked nothing. The feedback
            // net the manager closes on itself (`CLKFBOUT` -> `CLKFBIN`)
            // must stay a plain wire, which `feedback_nets` below keeps off
            // a buffer; `fb` earns one only when a *pin* drives it.
            .flat_map(|b| {
                let mut ports: Vec<(String, String)> = [
                    "dclk", "psclk", "clk", "p0_clk", "p1_clk", "c", "refclk", "ref", "clkin2",
                    "fb",
                ]
                .into_iter()
                .filter_map(|role| b.port(role).map(|p| (b.name.clone(), p.to_owned())))
                .collect();
                for role in ["clkb", "clkdiv", "clkdivp", "oclk", "oclkb"] {
                    if let Some(p) = b.port(role)
                        && !ports.iter().any(|(_, q)| q == p)
                    {
                        ports.push((b.name.clone(), p.to_owned()));
                    }
                }
                ports
            })
            .collect();
        // The manager clock inputs that must be on the global network
        // whatever their fanout: `(primitive, port)` for each clock
        // manager's `ref` (`CLKIN1`), `clkin2` (`CLKIN2`) and `fb`
        // (`CLKFBIN`). See [`ClockFanout::forced`].
        let forced_ports: BTreeSet<(String, String)> = self
            .device
            .bels
            .iter()
            .filter(|b| matches!(b.role, BelRole::Mmcm | BelRole::Pll))
            .flat_map(|b| {
                ["ref", "clkin2", "fb"]
                    .into_iter()
                    .filter_map(|role| b.port(role).map(|p| (b.name.clone(), p.to_owned())))
            })
            .collect();
        // Which net each clock pin reads, how many pins that is, and which
        // cell port would move onto the buffer. A flip-flop cell is as many
        // clock pins as it is bits wide, since that is what it becomes
        // once it is mapped; a memory port is one.
        let mut fanout: BTreeMap<String, ClockFanout> = BTreeMap::new();
        // A latch's gate goes with a clock that has a buffer anyway and does
        // not ask for one: Vivado leaves a gate on general interconnect
        // unless the net is a clock of something else
        // (`testdata/fpga/vivado/slice_cells/ldce_gclk`, `ld`).
        let latch_gate = self
            .device
            .bels
            .iter()
            .filter(|b| b.role == BelRole::Latch)
            .find_map(|b| b.port("clk").map(|port| (b.name.clone(), port.to_owned())));
        let mut gates: Vec<(NetId, CellId, String)> = Vec::new();
        for (id, cell) in module.cells.iter() {
            let gate = match &cell.kind {
                CellKind::Dlatch => Some("en".to_owned()),
                CellKind::Blackbox(primitive) => latch_gate
                    .as_ref()
                    .filter(|_| {
                        self.device
                            .bels
                            .iter()
                            .any(|b| b.role == BelRole::Latch && b.name == primitive.as_str())
                    })
                    .map(|(_, port)| port.clone()),
                _ => None,
            };
            if let Some(port) = gate
                && let Some(net) = cell
                    .input(&port)
                    .and_then(|e| module.exprs.get(e))
                    .and_then(Expr::as_net)
            {
                gates.push((net, id, port));
            }
        }
        for (id, cell) in module.cells.iter() {
            // Each sink as `(clock pins, port, must-be-on-the-network)`.
            let ports: Vec<(usize, String, bool)> = match &cell.kind {
                CellKind::Dff { .. } => vec![(
                    cell.output("q").map_or(1, |q| {
                        usize::try_from(net_width(module, q)).unwrap_or(1).max(1)
                    }),
                    "clk".to_owned(),
                    false,
                )],
                CellKind::MemRdPort { clocked, .. } | CellKind::MemWrPort { clocked, .. }
                    if *clocked =>
                {
                    vec![(1, "clk".to_owned(), false)]
                }
                CellKind::Blackbox(primitive) => {
                    let mut found = Vec::new();
                    for (_, port) in lutram_clocks
                        .iter()
                        .chain(&bram_clocks)
                        .chain(&port_clocks)
                        .filter(|(name, _)| name == primitive.as_str())
                    {
                        let forced =
                            forced_ports.contains(&(primitive.as_str().to_owned(), port.clone()));
                        found.push((1, port.clone(), forced));
                    }
                    if found.is_empty() {
                        continue;
                    }
                    found
                }
                _ => continue,
            };
            for (pins, port, forced) in ports {
                let Some(clk) = cell.input(&port) else {
                    continue;
                };
                let Some(net) = module.exprs.get(clk).and_then(Expr::as_net) else {
                    continue;
                };
                let name = module.nets[net].name.as_str().to_owned();
                let entry = fanout.entry(name).or_insert_with(|| ClockFanout {
                    net,
                    sinks: Vec::new(),
                    pins: 0,
                    forced: false,
                });
                entry.sinks.push((id, port));
                entry.pins += pins;
                entry.forced |= forced;
            }
        }
        // A clock the design already buffers itself — the output of a
        // `BUFGMUX` or a `BUFGCE` it instantiated — is on the network, and
        // a second buffer behind the first would only take a site and a
        // track. Each one also counts against the device's supply.
        let global = |primitive: &str| {
            self.device.bels.iter().any(|b| {
                b.name == primitive
                    && matches!(
                        b.role,
                        BelRole::GlobalBuffer
                            | BelRole::HorizontalBuffer
                            | BelRole::RegionalBuffer
                            | BelRole::IoClockBuffer
                            | BelRole::MultiRegionBuffer
                    )
            })
        };
        let mut buffered_already: Vec<NetId> = Vec::new();
        for (_, cell) in module.cells.iter() {
            if let CellKind::Blackbox(primitive) = &cell.kind
                && global(primitive.as_str())
            {
                buffered_already.extend(cell.outputs.iter().map(|(_, net)| *net));
            }
            // An output its `bel` line says drives a global network itself
            // (`global_outputs`, an iCE40 oscillator's clock).
            if let CellKind::Blackbox(primitive) = &cell.kind
                && let Some(bel) = self
                    .device
                    .bels
                    .iter()
                    .find(|b| b.name == primitive.as_str() && !b.global_outputs.is_empty())
            {
                for (port, net) in &cell.outputs {
                    if bel.global_outputs.iter().any(|g| g == port.as_str()) {
                        buffered_already.push(*net);
                    }
                }
            }
            // A clock generator's output that its `pll` line says drives a
            // global network itself (`outglobal`, an iCE40 PLL's
            // `PLLOUTGLOBAL`) is on the network already, as a buffer's is.
            if let CellKind::Blackbox(primitive) = &cell.kind
                && let Some(pll) = self
                    .device
                    .clock_resources
                    .plls
                    .iter()
                    .find(|p| p.name == primitive.as_str())
            {
                for (port, net) in &cell.outputs {
                    if pll
                        .ports
                        .iter()
                        .any(|(role, p)| role.starts_with("outglobal") && p == port.as_str())
                    {
                        buffered_already.push(*net);
                    }
                }
            }
        }
        // The feedback a clock manager closes on itself: the net its
        // `fbout` output (`CLKFBOUT`) drives, which reaches its own
        // `CLKFBIN`. It is the whole feedback loop, and both the flow's own
        // PLL solver and Vivado assume it is a plain wire — a `BUFG`
        // dropped into it would add a delay the chosen dividers never
        // allowed for. So a feedback net stays off a global buffer even
        // though `CLKFBIN` is a clock sink; the sink earns a buffer only
        // when a *pin* drives it (external feedback), never the manager's
        // own output.
        let mut feedback_nets: Vec<NetId> = Vec::new();
        for (_, cell) in module.cells.iter() {
            if let CellKind::Blackbox(primitive) = &cell.kind
                && let Some(fbout) = self.device.bels.iter().find_map(|b| {
                    (b.name == primitive.as_str() && matches!(b.role, BelRole::Mmcm | BelRole::Pll))
                        .then(|| b.port("fbout"))
                        .flatten()
                })
            {
                for (port, net) in &cell.outputs {
                    if port.as_str() == fbout {
                        feedback_nets.push(*net);
                    }
                }
            }
        }
        fanout.retain(|_, entry| {
            !buffered_already.contains(&entry.net) && !feedback_nets.contains(&entry.net)
        });
        // A clock that must be on the network first, so a scarce buffer is
        // never spent on an ordinary clock while a manager's reference
        // input is left on general interconnect; then highest fanout, ties
        // broken by name so the choice is reproducible.
        let mut candidates: Vec<(String, ClockFanout)> = fanout.into_iter().collect();
        candidates.sort_by(|a, b| {
            b.1.forced
                .cmp(&a.1.forced)
                .then_with(|| b.1.pins.cmp(&a.1.pins))
                .then_with(|| a.0.cmp(&b.0))
        });

        let available = self.device.clock_resources.global_buffers;
        let mut used = u32::try_from(buffered_already.len()).unwrap_or(u32::MAX);
        for (
            name,
            ClockFanout {
                net,
                sinks: cells,
                pins: count,
                forced,
            },
        ) in candidates
        {
            if !forced && count < self.options.global_buffer_threshold {
                self.report.clocks.push(ClockMapping {
                    net: name,
                    fanout: count,
                    primitive: None,
                    reason: Some(format!(
                        "below the threshold of {}",
                        self.options.global_buffer_threshold
                    )),
                });
                continue;
            }
            if available > 0 && used >= available {
                self.diags.push(
                    Diagnostic::warning(format!(
                        "`{}` has only {available} global buffer(s), so clock `{name}` stays on local routing",
                        self.device.name
                    ))
                    .with_code(NO_GLOBAL_BUFFER)
                    .with_span(module.nets[net].span),
                );
                self.report.clocks.push(ClockMapping {
                    net: name,
                    fanout: count,
                    primitive: None,
                    reason: Some("no global buffer left".to_owned()),
                });
                continue;
            }
            used += 1;
            let span = module.nets[net].span;
            let buffered = add_net(
                module,
                &format!("{name}$gb"),
                module.nets[net].ty.clone(),
                span,
            );
            let source = net_expr(module, net, span);
            let mut inputs = vec![(Name::new(bel.port("i").unwrap_or("i")), source)];
            // A buffer with an enable (the ECP5's `DCCA` has a `CE`) is
            // always on: nothing gates a clock here, and leaving the pin
            // unconnected would let the tool decide what an unenabled
            // clock buffer does.
            if let Some(port) = bel.port("en") {
                let one = const_expr(module, Const::ones(1), span);
                inputs.push((Name::new(port), one));
            }
            add_cell(
                module,
                &format!("{name}$gbuf"),
                CellKind::Blackbox(Name::new(bel.name.clone())),
                inputs,
                vec![(Name::new(bel.port("o").unwrap_or("o")), buffered)],
                span,
            );
            let replacement = net_expr(module, buffered, span);
            let followers = gates
                .iter()
                .filter(|(on, _, _)| *on == net)
                .map(|(_, id, port)| (*id, port.clone()));
            for (id, port) in cells.into_iter().chain(followers) {
                if let Some(slot) = module.cells[id]
                    .inputs
                    .iter_mut()
                    .find(|(name, _)| name.as_str() == port)
                {
                    slot.1 = replacement;
                }
            }
            self.report.clocks.push(ClockMapping {
                net: name,
                fanout: count,
                primitive: Some(bel.name.clone()),
                reason: None,
            });
        }
    }
}

/// What one clock net would put on a global buffer.
///
/// A sink is a `(cell, port)` pair rather than a cell, because the port a
/// clock arrives on is not always called `clk`: a distributed RAM is already
/// the family's own primitive by the time
/// [`Mapper::clock_buffers`] runs, and its clock is `WCK` or whatever the
/// device file calls the `wclk` role.
struct ClockFanout {
    /// The net every sink reads.
    net: NetId,
    /// The `(cell, port)` pairs that move onto the buffer's output.
    sinks: Vec<(CellId, String)>,
    /// How many clock *pins* that is once the cells are mapped, which is
    /// what the threshold is measured against.
    pins: usize,
    /// At least one sink *must* be on the global network whatever its
    /// fanout: a clock manager's reference input (`CLKIN1`, `CLKIN2` or a
    /// pin-driven `CLKFBIN`). Vivado takes a clock-capable pin into an MMCM
    /// or a PLL over the clock network, and on the part the manager does
    /// not lock when the pin reaches it on general interconnect instead
    /// (issue #16). Such a net earns a buffer below the threshold.
    forced: bool,
}

/// Where one read port's muxing output goes, and what to call the cells
/// that build it.
struct ReadOutput<'a> {
    /// The memory's name, which the new nets and cells are named after.
    base: &'a str,
    /// Which read port of the memory this is.
    index: usize,
    /// Width of the net the muxing drives.
    width: u32,
    /// The span the new objects carry.
    span: Span,
}

/// Whether the register driving `q` starts at zero, as a block RAM's
/// output latch and register do: no initial value, or one of zeros.
fn starts_at_zero(module: &Module, q: NetId) -> bool {
    match module.nets.get(q).and_then(|n| n.attrs.get("init")) {
        None => true,
        Some(AttrValue::Const(c)) => (0..c.width()).all(|i| c.bit(i) == Bit::Zero),
        Some(other) => other.as_int() == Some(0),
    }
}

/// How one memory is laid out over blocks.
#[derive(Clone)]
struct BramPlan {
    /// The blocks side by side that carry the width, low bits first.
    columns: Vec<BramColumnPlan>,
    /// The words of one block, the same in every column.
    mode_depth: u32,
    /// How many blocks stacked carry the depth.
    deep: u32,
    /// Which physical port of the block each read port uses.
    read_slots: Vec<usize>,
    /// Which physical port of the block each write port uses.
    write_slots: Vec<usize>,
    /// Which copy of the contents this is.
    copy: usize,
    /// How many copies there are in all.
    copies: usize,
    /// Write the memory's initial contents into every block's
    /// initialisation parameters; decided, and any loss reported, by
    /// [`Mapper::bram_contents`].
    initialise: bool,
    /// The reads that share a physical port with a write, Vivado's single
    /// and true dual ports; empty but for Vivado's mapping.
    pairs: Vec<PortPair>,
    /// For each read port, the register after it the block takes as its
    /// output register; empty but for Vivado's mapping.
    out_regs: Vec<Option<OutReg>>,
    /// A port nothing uses gets widths of zero, as Vivado writes it.
    single_ports: bool,
    /// The memory's one port pair split over both ports of each block
    /// ([`vivado_split_port`]): this many of a word's bits on port A, at the
    /// lower half of the block's words, and the rest on port B at the upper.
    split: Option<u32>,
}

/// One column of a memory's blocks: a shape in a mode, holding bits
/// `lo..=hi` of every word.
#[derive(Clone)]
struct BramColumnPlan {
    /// The primitive.
    shape: BramShape,
    /// Its width mode, as `(data_width, depth)`.
    mode: (u32, u32),
    /// How the mode places a word on the pins and in the contents.
    layout: BramModeLayout,
    /// The parameters selecting the mode.
    params: Vec<(Name, AttrValue)>,
    /// The memory's lowest bit the column holds.
    lo: u32,
    /// The memory's highest bit the column holds.
    hi: u32,
    /// Simple dual port: read on port A, written on port B, a word's halves
    /// on both (`Mapper::sdp_wiring`).
    sdp: bool,
    /// Each row a pair of `RAMB36E1`s cascaded through `CASCADEOUT<x>` and
    /// `CASCADEIN<x>`, the lower holding the first 32,768 words and the upper
    /// the rest, read off the upper ([`vivado_columns`]).
    cascade: bool,
    /// For a memory written a byte lane at a time ([`vivado_lane_columns`]),
    /// the pin of the block's word, data pins then parity pins as the
    /// read's `{DOP, DO}`, that each of the column's bits `lo..=hi` is on:
    /// a lane's eight bits on the data pins its write enable covers and its
    /// ninth on the parity pin it covers. `None` for any other memory,
    /// whose bits are on the pins in order.
    pins: Option<Vec<u32>>,
}

/// What [`Mapper::sdp_wiring`] wires a simple-dual-port block to.
struct SdpPorts<'a> {
    /// The read port.
    read: Option<&'a PortWiring>,
    /// The write port.
    write: Option<&'a PortWiring>,
    /// The read's address as the block takes it.
    read_addr: Option<ExprId>,
    /// The write's address as the block takes it.
    write_addr: Option<ExprId>,
    /// The read's enable for this depth slice.
    read_en: Option<ExprId>,
    /// The write's enable for this depth slice.
    write_en: Option<ExprId>,
    /// The read's output register's clock enable, when the block has one.
    regce: Option<ExprId>,
    /// The span the new objects carry.
    span: Span,
}

/// A read and a write of one memory on one physical port: the same address
/// on the same clock, as Vivado builds a single port (`sp_rf_`, `sp_wf_`,
/// `sp_nc_` in `testdata/fpga/vivado/memarr/`) and each side of a true dual
/// port (`tdp_`).
#[derive(Clone, Debug, PartialEq, Eq)]
struct PortPair {
    /// The read, by its index among the copy's reads.
    read: usize,
    /// The write, by its index among the memory's writes.
    write: usize,
    /// What the port reads while it writes.
    mode: PairMode,
    /// For a read written first, the register it is read into, which the
    /// block's own read becomes.
    out: Option<NetId>,
}

/// What a port that both reads and writes reads on a write, as the
/// description says it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PairMode {
    /// The word before the write: `q <= mem[a]` beside `mem[a] <= d`.
    ReadFirst,
    /// The word written: `q <= d` when writing, else `q <= mem[a]`.
    WriteFirst,
    /// Nothing; the output holds: `q <= mem[a]` only when not writing.
    NoChange,
}

impl PairMode {
    /// The block's `WRITE_MODE_<x>` for it.
    fn param(self) -> &'static str {
        match self {
            PairMode::ReadFirst => "READ_FIRST",
            PairMode::WriteFirst => "WRITE_FIRST",
            PairMode::NoChange => "NO_CHANGE",
        }
    }
}

/// A register after a read that a block takes as its output register
/// (`DO<x>_REG`), as Vivado does (`reg_*` in `testdata/fpga/vivado/memarr/`).
#[derive(Clone, Debug, PartialEq, Eq)]
struct OutReg {
    /// The register's output, which the block now drives.
    q: NetId,
    /// Its enable, which becomes the block's `REGCE`.
    en: Option<ExprId>,
}

impl BramPlan {
    /// The prefix a cell or net of this copy is named with.
    fn tag(&self, base: &str) -> String {
        if self.copies > 1 {
            format!("{base}$c{}", self.copy)
        } else {
            base.to_owned()
        }
    }
}

/// One copy of a memory's contents, with the read ports it serves.
///
/// There is one of these unless the memory wants more ports than a block
/// has, in which case there is one per read port; see
/// [`Mapper::block_ram`].
struct BramCopy {
    /// The memory's read port cells this copy answers.
    reads: Vec<CellId>,
    /// Which physical port of the block each of `reads` uses.
    read_slots: Vec<usize>,
    /// Which physical port of the block each write port uses.
    write_slots: Vec<usize>,
    /// Which copy this is.
    index: usize,
}

/// Bits `lo..=hi` of `data` placed on the data pins a mode spreads them
/// over ([`BramModeLayout::data_bits`]), `pins` wide, with every pin the
/// mode does not use tied to 0.
fn spread_data(
    module: &mut Module,
    data: ExprId,
    layout: &BramModeLayout,
    lo: u32,
    hi: u32,
    pins: u32,
    span: Span,
) -> ExprId {
    // Most significant pin first, runs of unused pins as one constant.
    let mut parts: Vec<ExprId> = Vec::new();
    let mut zeros = 0u32;
    for pin in (0..pins).rev() {
        let bit = layout
            .data_bits
            .iter()
            .position(|p| *p == pin)
            .and_then(|j| u32::try_from(j).ok())
            .and_then(|j| lo.checked_add(j))
            .filter(|bit| *bit <= hi);
        match bit {
            Some(bit) => {
                if zeros > 0 {
                    parts.push(const_expr(module, Const::zero(zeros), span));
                    zeros = 0;
                }
                parts.push(slice_expr(module, data, bit, bit, span));
            }
            None => zeros += 1,
        }
    }
    if zeros > 0 {
        parts.push(const_expr(module, Const::zero(zeros), span));
    }
    if parts.len() == 1 {
        parts[0]
    } else {
        expr(module, ExprKind::Concat(parts), span)
    }
}

/// Why a mode's contents layout cannot be used with `params`, or `None`
/// when it can: the words of a row times the rows must be the mode's
/// depth, and every row bit must fall inside a slot.
fn init_layout_problem(
    params: &BramInitParams,
    layout: &BramInitLayout,
    mode: (u32, u32),
) -> Option<String> {
    let (mode_width, mode_depth) = mode;
    let per_row = u64::try_from(layout.words.len()).unwrap_or(u64::MAX);
    let rows = params.total_rows();
    if per_row.saturating_mul(rows) != u64::from(mode_depth) {
        return Some(format!(
            "{per_row} word(s) per row over {rows} rows is not {mode_depth} words"
        ));
    }
    for word in &layout.words {
        if u32::try_from(word.len()).ok() != Some(mode_width) {
            return Some(format!(
                "a word lists {} bits, not {mode_width}",
                word.len()
            ));
        }
        if let Some(bit) = word.iter().find(|bit| **bit >= params.slot) {
            return Some(format!(
                "row bit {bit} is outside a {}-bit row",
                params.slot
            ));
        }
    }
    None
}

/// The initialisation parameters of the block that holds bits
/// `w * mode_width ..` of words `d * mode_depth ..` of a memory `width`
/// bits wide with initial contents `init`.
///
/// Word `a` of the block (counted from its first) keeps its data bit `j`
/// where [`BramInitLayout::locate`] says; a bit that is not a known `1`,
/// and every word past the end of `init`, is 0. Every parameter is
/// written, so the block's contents are stated in full.
fn block_contents(
    init: &[Const],
    width: u32,
    params: &BramInitParams,
    layout: &BramInitLayout,
    mode: (u32, u32),
    w: u32,
    d: u32,
) -> Vec<(Name, AttrValue)> {
    let (mode_width, mode_depth) = mode;
    let rows = params.total_rows();
    let rows_per_param = u64::from(params.rows.max(1));
    let mut values: Vec<Const> = (0..params.count)
        .map(|_| Const::zero(params.param_width()))
        .collect();
    let first = u64::from(d) * u64::from(mode_depth);
    for local in 0..u64::from(mode_depth) {
        let Some(word) = usize::try_from(first + local)
            .ok()
            .and_then(|index| init.get(index))
        else {
            break;
        };
        for j in 0..mode_width {
            let Some(bit) = w
                .checked_mul(mode_width)
                .and_then(|base| base.checked_add(j))
                .filter(|bit| *bit < width)
            else {
                break;
            };
            if word.get(bit) != Some(Bit::One) {
                continue;
            }
            let Some((row, at)) = layout.locate(local, j, rows) else {
                continue;
            };
            let within = u32::try_from(row % rows_per_param).unwrap_or(0);
            let Some(value) = usize::try_from(row / rows_per_param)
                .ok()
                .and_then(|index| values.get_mut(index))
            else {
                continue;
            };
            let position = within * params.slot + at;
            if position < value.width() {
                value.set_bit(position, Bit::One);
            }
        }
    }
    values
        .into_iter()
        .zip(0u32..)
        .map(|(value, index)| (Name::new(params.name(index)), AttrValue::Const(value)))
        .collect()
}

/// A split port's contents as its block's words hold them
/// ([`Mapper::split_ports`]): word `a`'s first `bits` bits at `{0, 1.., a}`
/// and the rest at `{1, 1.., a}` of `mode_depth` words, the others zero.
fn split_contents(init: &[Const], bits: u32, mode_depth: u32, total_bits: u32) -> Vec<Const> {
    let mut words = vec![Const::zero(bits); mode_depth as usize];
    let half = u64::from(mode_depth / 2);
    let pad = half - (1u64 << total_bits);
    let mut put = |at: u64, value: Const| {
        if let Some(slot) = usize::try_from(at).ok().and_then(|i| words.get_mut(i)) {
            *slot = value;
        }
    };
    for (a, word) in init.iter().enumerate() {
        let width = word.width();
        let a = a as u64;
        put(pad + a, word.clone().resize(bits));
        if width > bits {
            put(half + pad + a, word.slice(width - 1, bits).resize(bits));
        }
    }
    words
}

/// The contents of the block of `column` at depth slice `d`, written as a
/// 7-series block RAM holds them in any mode: data bit `j` of local word
/// `a` at bit `a * data + j` of the `INIT_` parameters taken as one vector,
/// `INIT_00` bit 0 first, and parity bit `j` at `a * parity + j` of the
/// `INITP_` ones, the mode's top bits being its parity bits (UG473,
/// **quoted**; the layouts of the database's modes without parity are the
/// same, and `ib_*` and `memarr`'s initial contents decoded from Vivado's
/// bitstreams are the check). Every `INIT_` parameter is written, and every
/// `INITP_` one of a mode with parity, so the contents are stated in full.
fn linear_contents(
    init: &[Const],
    params: &BramInitParams,
    column: &BramColumnPlan,
    mode_depth: u32,
    d: u32,
) -> Vec<(Name, AttrValue)> {
    let (mode_width, _) = column.mode;
    let parity = column.layout.parity.min(mode_width);
    let data = mode_width - parity;
    let param_width = params.param_width().max(1);
    let mut words: Vec<Const> = (0..params.count)
        .map(|_| Const::zero(param_width))
        .collect();
    // A block's parity holds an eighth of what its data does.
    let parity_count = if parity > 0 {
        params.count.div_ceil(8)
    } else {
        0
    };
    let mut parities: Vec<Const> = (0..parity_count)
        .map(|_| Const::zero(param_width))
        .collect();
    let first = u64::from(d) * u64::from(mode_depth);
    let bits = column.hi.saturating_sub(column.lo) + 1;
    for local in 0..u64::from(mode_depth) {
        let Some(word) = usize::try_from(first + local)
            .ok()
            .and_then(|index| init.get(index))
        else {
            break;
        };
        for j in 0..bits.min(mode_width) {
            if word.get(column.lo + j) != Some(Bit::One) {
                continue;
            }
            let (target, at) = if j < data {
                (&mut words, local * u64::from(data) + u64::from(j))
            } else {
                (
                    &mut parities,
                    local * u64::from(parity) + u64::from(j - data),
                )
            };
            let (index, bit) = (at / u64::from(param_width), at % u64::from(param_width));
            if let (Some(value), Ok(bit)) = (
                usize::try_from(index).ok().and_then(|i| target.get_mut(i)),
                u32::try_from(bit),
            ) {
                value.set_bit(bit, Bit::One);
            }
        }
    }
    let digits = usize::try_from(params.digits).unwrap_or(2);
    let mut out: Vec<(Name, AttrValue)> = words
        .into_iter()
        .zip(0u32..)
        .map(|(value, index)| (Name::new(params.name(index)), AttrValue::Const(value)))
        .collect();
    out.extend(parities.into_iter().zip(0u32..).map(|(value, index)| {
        (
            Name::new(format!("INITP_{index:0digits$X}")),
            AttrValue::Const(value),
        )
    }));
    out
}

/// One column of a memory's blocks as Vivado 2026.1 arranges an inferred
/// memory on a 7-series part ([`vivado_columns`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct VivadoColumn {
    /// A `RAMB36E1`; otherwise a `RAMB18E1`.
    big: bool,
    /// The port's width as Vivado's parameters name it: `READ_WIDTH_B`, or
    /// `READ_WIDTH_A` in simple dual port.
    width: u32,
    /// The words each block of the column holds.
    depth: u32,
    /// Simple dual port, 512 words of 72 or 36.
    sdp: bool,
    /// Two `RAMB36E1`s of 32,768 by 1 cascaded as one of 65,536
    /// (`RAM_EXTENSION_<x>`), each `depth` words: a row of the column is the
    /// pair.
    cascade: bool,
    /// The memory's lowest bit the column holds.
    lo: u32,
    /// The memory's highest bit the column holds.
    hi: u32,
}

/// How Vivado 2026.1 arranges a memory of `width` bits by `depth` words in
/// block RAM on a 7-series part, and how many such rows of blocks stack to
/// hold its depth: **measured**, read off its own netlists of the 91 designs
/// of `testdata/fpga/vivado/memarr/` (`tools/vivado-parity/gen_memarr.py`).
///
/// - **Every block holds the whole depth** where one can: the depth, rounded
///   up to a power of two, is each block's, from 1,024 words (a `RAMB18E1`
///   18 bits wide, a `RAMB36E1` 36) to 32,768 (a `RAMB36E1` one bit wide).
///   Nothing is stacked and nothing multiplexed on the read: `sdp_16384x18`
///   is nine `RAMB36E1` of 16,384 by 2, where cost by capacity alone, as this
///   flow chose before, is eight of 4,096 by 9 four deep and a multiplexer
///   (`qor/analyser_fifo`'s memory).
/// - **The width is `RAMB36E1`s, low bits first, and a `RAMB18E1` for the
///   rest when it fits one** at that depth: `sdp_1024x40` is a `RAMB36E1` of
///   36 and a `RAMB18E1` holding 4, `sdp_16384x9` four `RAMB36E1` of 2 and a
///   `RAMB18E1` of 1, `sdp_1024x20` one `RAMB36E1`. A width with parity is
///   filled to it: `sdp_4096x16` is 9 bits and 7.
/// - **512 words or fewer, written by one port and read by another, are
///   simple dual port**, a `RAMB36E1` 72 wide or a `RAMB18E1` 36 wide
///   (`sdp_512x64`, `sdp_512x36`, `sdp_32x32`), but for what fits 18 bits,
///   which is a `RAMB18E1` of 1,024 by 18 in true dual port (`sdp_512x18`,
///   `sdp_256x4`). `sdp` says whether the ports allow it.
/// - **Deeper than 32,768, a bit is two `RAMB36E1`s of 32,768 by 1
///   cascaded** (`RAM_EXTENSION_<x>` `LOWER` and `UPPER`, `CASCADEOUT<x>` to
///   `CASCADEIN<x>`), one pair a bit: `sdp_40000x1` and `sdp_65536x1` are a
///   pair, `sdp_65536x4` four, `bw_sdp_65536x16_b8` sixteen. Deeper than
///   65,536, rows of pairs are stacked and the read multiplexed
///   (`sdp_131072x1`, two pairs).
fn vivado_columns(width: u32, depth: u64, sdp: bool) -> (Vec<VivadoColumn>, u32) {
    let rounded = depth.max(1).next_power_of_two();
    let mut columns = Vec::new();
    let mut lo = 0u32;
    let mut add = |big: bool, port: u32, words: u32, sdp: bool, bits: u32| {
        columns.push(VivadoColumn {
            big,
            width: port,
            depth: words,
            sdp,
            cascade: false,
            lo,
            hi: lo + bits - 1,
        });
        lo += bits;
    };
    if rounded > 32768 {
        for _ in 0..width {
            add(true, 1, 32768, false, 1);
        }
        for column in &mut columns {
            column.cascade = true;
        }
        let deep = u32::try_from(depth.div_ceil(65536)).unwrap_or(u32::MAX);
        return (columns, deep.max(1));
    }
    if sdp && rounded <= 512 {
        let (full, rest) = (width / 72, width % 72);
        for _ in 0..full {
            add(true, 72, 512, true, 72);
        }
        match rest {
            0 => {}
            1..=18 => add(false, 18, 1024, false, rest),
            19..=36 => add(false, 36, 512, true, rest),
            _ => add(true, 72, 512, true, rest),
        }
        return (columns, 1);
    }
    let words = u32::try_from(rounded.clamp(1024, 32768)).unwrap_or(32768);
    let big = 36 * 1024 / words;
    // A `RAMB18E1` is half a `RAMB36E1` at every depth it has: 18 at 1,024
    // to 1 at 16,384, 9 being half of 18 and 4 of 9 as the widths go.
    let small = if words <= 16384 { big / 2 } else { 0 };
    let (full, rest) = (width / big.max(1), width % big.max(1));
    for _ in 0..full {
        add(true, big, words, false, big);
    }
    if rest > 0 {
        if rest <= small {
            add(false, small, words, false, rest);
        } else {
            add(true, big, words, false, rest);
        }
    }
    let deep = u32::try_from(depth.div_ceil(u64::from(words))).unwrap_or(u32::MAX);
    (columns, deep.max(1))
}

/// How many of a word's bits Vivado 2026.1 puts on port A of a block when
/// it splits a **single port** over both of the block's ports, port A
/// reading and writing the word's low bits at the lower half of the block's
/// words and port B the rest at the upper: `None` when it does not.
/// **Measured**, its netlists of `testdata/fpga/vivado/memarr/`:
///
/// - 512 words or fewer, 19 to 36 bits wide, are a `RAMB18E1` in true dual
///   port 18 bits a side, bits 0 to 17 on A (16 data, 2 parity) and the rest
///   on B (`sp_rf_32x32`, `sp_rf_256x24` with 6 bits on B, `sp_rf_512x36`,
///   `sp_wf_512x36` and `sp_nc_512x36` in their write modes on both ports);
///   37 to 72 a `RAMB36E1` 36 a side (`sp_rf_512x64`, `sp_rf_512x72`).
/// - The block's top address bit is 0 on A and 1 on B, and the bits between
///   it and the word's address are ones (`ADDRARDADDR[13]` `<const0>`,
///   `ADDRBWRADDR[13]` `<const1>`, `[12:9]` both `<const1>` for 32 words).
/// - Written a byte lane at a time, a side holds two lanes of a `RAMB18E1` or
///   four of a `RAMB36E1`, a lane's enable on its side's write enable
///   (`bw_sp_rf_32x32_b8`, `bw_sp_rf_512x32_b8`: `WEA` lanes 0 and 1,
///   `WEBWE[1:0]` lanes 2 and 3).
/// - What fits one port is not split (`sp_rf_512x18` is port A alone), nor is
///   a deeper memory (`sp_rf_1024x32` is a `RAMB36E1` on port A).
///
/// Wider than 72 bits, or than eight lanes, is not measured and not split.
fn vivado_split_port(width: u32, depth: u64, lane: Option<u32>) -> Option<u32> {
    if !(2..=512).contains(&depth) {
        return None;
    }
    match lane {
        Some(lane) => match width / lane.max(1) {
            3..=4 => Some(2 * lane),
            5..=8 => Some(4 * lane),
            _ => None,
        },
        None => match width {
            19..=36 => Some(18),
            37..=72 => Some(36),
            _ => None,
        },
    }
}

/// A column of [`vivado_columns`] or [`vivado_lane_columns`], with the pins
/// of its bits when its memory is written a lane at a time.
type PlannedColumn = (VivadoColumn, Option<Vec<u32>>);

/// How Vivado 2026.1 arranges a memory written `lane` bits at a time, each
/// lane under its own enable (`lane` 8 or 9), with the pin of each column's
/// bits ([`BramColumnPlan::pins`]); the columns' `lo..=hi` are the memory's
/// bits. **Measured**, read off its netlists of the `bw_` designs of
/// `testdata/fpga/vivado/memarr/`:
///
/// - **Where a block at the memory's depth is 9 bits wide or more, a lane
///   is 9 bits of it and the arrangement is [`vivado_columns`]'s of nine
///   bits a lane**: a byte's eight bits on the eight data pins one write
///   enable covers, its ninth, when it has one, on the parity pin that
///   enable covers, a lane of eight leaving that pin unused.
///   `bw_sdp_1024x32_b8` is one `RAMB36E1` 36 wide, as `sdp_1024x32`;
///   `bw_sdp_4096x16_b8` two `RAMB36E1` of 9 a byte each, where `sdp_4096x16`
///   is 9 bits and 7; `bw_sdp_2048x24_b8` a `RAMB36E1` of 18 and a `RAMB18E1`
///   of 9, a byte in each 9; `bw_sdp_1024x72_b8` two `RAMB36E1` of 36 and a
///   `RAMB18E1` of 18 for the ninth byte, where `sdp_1024x72` is two
///   `RAMB36E1`; and simple dual port at 512 words as before, a lane a byte
///   of `WEBWE` (`bw_sdp_512x64_b8`, `bw_sdp_512x72_b9`). A lane of nine
///   is bits 0 to 7 on `DIADI[8k+7:8k]` and bit 8 on `DIPADIP[k]`
///   (`bw_sdp_1024x36_b9`'s netlist).
/// - **Deeper, each lane is [`vivado_columns`]'s arrangement of one lane**:
///   `bw_sdp_8192x16_b8` four `RAMB36E1` of 4, two a lane;
///   `bw_sdp_16384x16_b8` eight of 2.
fn vivado_lane_columns(
    width: u32,
    depth: u64,
    sdp: bool,
    lane: u32,
) -> (Vec<(VivadoColumn, Vec<u32>)>, u32) {
    let lanes = width / lane;
    let (probe, _) = vivado_columns(9, depth, sdp);
    let whole = probe.first().is_some_and(|c| c.width >= 9);
    let mut out = Vec::new();
    if whole {
        let (plan, deep) = vivado_columns(9 * lanes, depth, sdp);
        for column in plan {
            let (first, end) = (column.lo / 9, column.hi / 9 + 1);
            let parity = column.width / 9;
            let data = column.width - parity;
            let mut pins = Vec::new();
            for j in 0..end - first {
                for t in 0..lane {
                    pins.push(if t < 8 { 8 * j + t } else { data + j });
                }
            }
            out.push((
                VivadoColumn {
                    lo: first * lane,
                    hi: end * lane - 1,
                    ..column
                },
                pins,
            ));
        }
        return (out, deep);
    }
    let (plan, deep) = vivado_columns(lane, depth, false);
    for at in 0..lanes {
        for column in &plan {
            let base = at * lane;
            out.push((
                VivadoColumn {
                    lo: base + column.lo,
                    hi: base + column.hi,
                    ..*column
                },
                (0..=column.hi - column.lo).collect(),
            ));
        }
    }
    (out, deep)
}

/// Bits `lo + j` of `value` on pin `pins[j]` of a word `width` bits wide,
/// the other pins zero: what a column with [`BramColumnPlan::pins`] is
/// written.
fn pin_word(
    module: &mut Module,
    value: ExprId,
    lo: u32,
    pins: &[u32],
    width: u32,
    span: Span,
) -> ExprId {
    let mut on: Vec<Option<u32>> = vec![None; width as usize];
    for (j, pin) in pins.iter().enumerate() {
        if let Some(slot) = on.get_mut(*pin as usize) {
            *slot = Some(u32::try_from(j).unwrap_or(0));
        }
    }
    // Most significant pin first, runs of consecutive bits as one slice.
    let mut parts = Vec::new();
    let mut pin = width;
    while pin > 0 {
        let top = pin - 1;
        let mut low = top;
        match on[top as usize] {
            Some(j) => {
                while low > 0
                    && j.checked_sub(top - low + 1).is_some()
                    && on[(low - 1) as usize] == j.checked_sub(top - low + 1)
                {
                    low -= 1;
                }
                let bottom = j - (top - low);
                parts.push(slice_expr(module, value, lo + j, lo + bottom, span));
            }
            None => {
                while low > 0 && on[(low - 1) as usize].is_none() {
                    low -= 1;
                }
                parts.push(const_expr(module, Const::zero(top - low + 1), span));
            }
        }
        pin = low;
    }
    if parts.len() == 1 {
        parts[0]
    } else {
        expr(module, ExprKind::Concat(parts), span)
    }
}

/// A column's bits read off the block's word `value` (`{DOP, DO}`), bit
/// `j` from pin `pins[j]`, most significant first.
fn from_pins(module: &mut Module, value: ExprId, pins: &[u32], span: Span) -> ExprId {
    let mut parts = Vec::new();
    let mut j = pins.len();
    while j > 0 {
        let top = j - 1;
        let mut low = top;
        while low > 0 && pins[low - 1] + 1 == pins[low] {
            low -= 1;
        }
        parts.push(slice_expr(module, value, pins[top], pins[low], span));
        j = low;
    }
    if parts.len() == 1 {
        parts[0]
    } else {
        expr(module, ExprKind::Concat(parts), span)
    }
}

/// The write enables of a block holding a column with
/// [`BramColumnPlan::pins`], `count` of them: enable `k` covers the data
/// pins `8k..8k+8` and the parity pin `k` of a mode 9 bits wide or more,
/// and is the enable of the column's bit on one of them; a narrower mode
/// has one lane and the first enable alone, the others low, as Vivado ties
/// them (`bw_sdp_16384x16_b8`). The block's enable is what holds a depth
/// slice's address (`bw_sdp_65536x16_b8`).
fn lane_write_enables(
    module: &mut Module,
    lanes_en: ExprId,
    column: &BramColumnPlan,
    pins: &[u32],
    count: u32,
    span: Span,
) -> ExprId {
    let (width, _) = column.mode;
    let parity = column.layout.parity.min(width);
    let data = width - parity;
    let mut bits = Vec::with_capacity(count as usize);
    for k in (0..count).rev() {
        let at = if width >= 9 {
            pins.iter()
                .position(|p| (*p < data && *p / 8 == k) || *p == data + k)
        } else if k == 0 {
            Some(0)
        } else {
            None
        };
        let bit = match at {
            Some(j) => {
                let b = column.lo + u32::try_from(j).unwrap_or(0);
                slice_expr(module, lanes_en, b, b, span)
            }
            None => const_expr(module, Const::zero(1), span),
        };
        bits.push(bit);
    }
    if bits.len() == 1 {
        bits[0]
    } else {
        expr(module, ExprKind::Concat(bits), span)
    }
}

/// `init`'s words as the pins of a column with [`BramColumnPlan::pins`]
/// hold them, a word of the mode's width each, for [`linear_contents`] to
/// lay out as a column of the whole word.
fn pin_contents(init: &[Const], column: &BramColumnPlan, pins: &[u32]) -> Vec<Const> {
    let (width, _) = column.mode;
    init.iter()
        .map(|word| {
            let mut out = Const::zero(width);
            for (j, pin) in pins.iter().enumerate() {
                let b = column.lo + u32::try_from(j).unwrap_or(0);
                if let Some(bit) = word.get(b) {
                    out.set_bit(*pin, bit);
                }
            }
            out
        })
        .collect()
}

/// Why a block RAM shape cannot serve a memory's ports.
///
/// A port serves one access, read or write, so the constraint is the
/// total, not the read and write counts separately. Reporting those
/// separately produced a message where both halves looked satisfiable: a
/// 2-read, 1-write register file against a shape with 2 readable and 2
/// writable ports reads as though it fits, when in fact it wants three.
fn port_shortfall(shape: &BramShape, reads: usize, writes: usize) -> String {
    let usable = shape
        .port_map
        .iter()
        .filter(|p| !p.signals.is_empty())
        .count();
    format!(
        "`{}` has {usable} port(s) and each serves either a read or a write, but the memory \
         needs {} ({reads} read, {writes} write)",
        shape.name,
        reads + writes
    )
}

/// Gives every read and every write port of a memory a physical port of
/// the block, or `None` when the block does not have enough.
///
/// A port is used once: a true dual-port block serves one reader and one
/// writer with its two independent ports rather than piling both onto the
/// first one. Readers are placed first because a block is more often
/// short of read ports than of write ports.
fn allocate_ports(
    shape: &BramShape,
    reads: usize,
    writes: usize,
    writes_first: bool,
) -> Option<(Vec<usize>, Vec<usize>)> {
    let mut taken = vec![false; shape.port_map.len()];
    let pick = |wants_read: bool, taken: &mut Vec<bool>| {
        let found = shape
            .port_map
            .iter()
            .enumerate()
            .position(|(index, port)| {
                !taken[index]
                    && !port.signals.is_empty()
                    && if wants_read {
                        port.role.reads()
                    } else {
                        port.role.writes()
                    }
            })?;
        taken[found] = true;
        Some(found)
    };
    let mut read_slots = Vec::with_capacity(reads);
    let mut write_slots = Vec::with_capacity(writes);
    if writes_first {
        for _ in 0..writes {
            write_slots.push(pick(false, &mut taken)?);
        }
    }
    for _ in 0..reads {
        read_slots.push(pick(true, &mut taken)?);
    }
    if !writes_first {
        for _ in 0..writes {
            write_slots.push(pick(false, &mut taken)?);
        }
    }
    Some((read_slots, write_slots))
}

/// How one double-data-rate port is built.
enum DdrPlan {
    /// The IO buffer registers both edges itself (iCE40 `SB_IO`), on
    /// this clock.
    InBuffer {
        /// The clock net.
        clk: NetId,
    },
    /// A register beside the buffer does (ECP5 `IDDRX1F` / `ODDRX1F`).
    Beside {
        /// The register primitive, boxed since a `BelKind` is many times the
        /// other variant.
        bel: Box<BelKind>,
        /// The clock net.
        clk: NetId,
    },
}

/// The delay element one port gets.
struct DelayPlan {
    /// The primitive.
    bel: BelKind,
    /// The parameter carrying the number of steps.
    param: String,
    /// How many steps.
    steps: u32,
}

/// What every IO buffer cell of one port shares.
struct IoSite<'a> {
    /// The port's name, which the cells are named after.
    port: &'a str,
    /// The port's net, whose attributes carry what an instantiated
    /// buffer said of the pad.
    net: NetId,
    /// The package pin, if one is assigned.
    pin: Option<&'a str>,
    /// The electrical options.
    io: &'a IoAttrs,
    /// The condition selecting the buffer's direction parameters (`in`,
    /// `out`, `inout`, `ddr_in`, `ddr_out`).
    conditions: &'a str,
    /// The span the new objects carry.
    span: Span,
}

/// The smallest memory Vivado 2026.1 puts in a block RAM, counted as
/// `Mapper::vivado_bram_bits` counts it, when its read is registered.
///
/// **Measured**, with `tools/vivado-parity/lutram_sweep.tcl` over 300 memories
/// of one write port and one read whose address is a register, depth 2 to
/// 16,384 by width 1 to 72, with the read registered again or not
/// (`testdata/fpga/vivado/lutram/sweep.txt`): every one of 1,024 bits or more
/// went to block RAM and every one below to distributed RAM, and so did the
/// 19 written to lie near the line. The count rounds the depth up to a power
/// of two (31 words of 32 bits is 1,024 and block RAM; 32 words of 31 is 992
/// and not) and leaves out a data bit every write sets to zero:
/// `testdata/fpga/vivado/qor/lutram32.v` declares 32 bits and writes 31, and
/// Vivado gave it 5 `RAM32M` and 2 `RAM32X1D`, all 32 bits wide, where the
/// same memory written 32 bits wide is a `RAMB18E1`.
///
/// **Not the same as Vivado:** its block RAM takes the address register of a
/// read that is not otherwise registered, and this flow's does not, so such a
/// memory is distributed RAM here at any size (`sweep.txt`'s `s_async_`).
pub const VIVADO_MIN_BRAM_BITS: u64 = 1024;

/// Whether Vivado 2026.1 takes a memory of `depth` words, `width` of them
/// written, to block RAM when its read is registered: see
/// [`VIVADO_MIN_BRAM_BITS`].
///
/// ```
/// use reticle::fpga::primitives::vivado_prefers_block_ram;
/// assert!(vivado_prefers_block_ram(31, 32));
/// assert!(!vivado_prefers_block_ram(32, 31));
/// ```
#[must_use]
pub fn vivado_prefers_block_ram(depth: u64, width: u32) -> bool {
    depth.next_power_of_two() * u64::from(width) >= VIVADO_MIN_BRAM_BITS
}

/// One distributed RAM of a word, as Vivado builds a memory of one write and
/// one read port.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LutRamPiece {
    /// A `RAM32M`'s three read ports, six bits of 32 words.
    M32,
    /// A `RAM32X1D`, one bit of 32 words.
    D32,
    /// A `RAM64M`'s three read ports, three bits of 64 words.
    M64,
    /// A `RAM64X1D`, one bit of 64 words.
    D64,
    /// A `RAM128X1D`, one bit of 128 words.
    D128,
}

impl LutRamPiece {
    fn primitive(self) -> &'static str {
        match self {
            LutRamPiece::M32 => "RAM32M",
            LutRamPiece::D32 => "RAM32X1D",
            LutRamPiece::M64 => "RAM64M",
            LutRamPiece::D64 => "RAM64X1D",
            LutRamPiece::D128 => "RAM128X1D",
        }
    }

    /// The address bits it takes.
    fn addr_bits(self) -> u32 {
        match self {
            LutRamPiece::M32 | LutRamPiece::D32 => 5,
            LutRamPiece::M64 | LutRamPiece::D64 => 6,
            LutRamPiece::D128 => 7,
        }
    }
}

/// How Vivado builds one read port's copy of a memory of `width` bits and
/// `depth` words: the words one bank holds, and the pieces of a word with the
/// first bit each holds. Deeper memories are banks of that many words with a
/// multiplexer after them.
///
/// **Vivado's rule, read off its own netlists** of
/// `testdata/fpga/vivado/lutram/` and the sweep (`sweep.txt`): up to 32 words,
/// `RAM32M`s of six bits and the rest in one more when three or more are left,
/// in `RAM32X1D`s when one or two are (32 by 8 is a `RAM32M` and two
/// `RAM32X1D`, 32 by 7 one of each); up to 64, `RAM64M`s of three bits and a
/// `RAM64X1D` for one left over (64 by 8 is three `RAM64M`); deeper, banks of 64
/// words the same way, except a memory one or two bits wide, which is
/// `RAM128X1D`s (128 by 2 is two of them, 256 by 1 two and a table). Every
/// read port gets a copy of its own, as Vivado's three-port 32 by 8 has three
/// `RAM32M`s and six `RAM32X1D`s. Which of those Vivado would pick for a
/// shape not in the sweep is this rule's guess.
///
/// A `lane` of a memory written part of a word at a time is a `RAM32X1D` a
/// bit up to 32 words, where the same lane written a word at a time would
/// be `RAM32M`s: Vivado's `bw_sdp_16x32_b8`, `bw_sdp_32x16_b8` and
/// `bw_sdp_32x24_b8` of `testdata/fpga/vivado/memarr/` are one `RAM32X1D`
/// per bit, **measured**. Deeper, a lane is built by the rule above, which
/// is not measured for one: the byte-write memories there are 1,024 bits
/// or more, Vivado's block RAM.
fn vivado_lutram_plan(width: u32, depth: u64, lane: bool) -> (u64, Vec<(LutRamPiece, u32)>) {
    let mut pieces = Vec::new();
    let mut at = 0u32;
    if lane && depth <= 32 {
        for bit in 0..width {
            pieces.push((LutRamPiece::D32, bit));
        }
        return (32, pieces);
    }
    if depth <= 32 {
        while width - at >= 6 {
            pieces.push((LutRamPiece::M32, at));
            at += 6;
        }
        if width - at >= 3 {
            pieces.push((LutRamPiece::M32, at));
        } else {
            for bit in at..width {
                pieces.push((LutRamPiece::D32, bit));
            }
        }
        return (32, pieces);
    }
    if depth > 64 && width <= 2 {
        for bit in 0..width {
            pieces.push((LutRamPiece::D128, bit));
        }
        return (128, pieces);
    }
    while width - at >= 3 {
        pieces.push((LutRamPiece::M64, at));
        at += 3;
    }
    match width - at {
        2 => pieces.push((LutRamPiece::M64, at)),
        1 => pieces.push((LutRamPiece::D64, at)),
        _ => {}
    }
    (64, pieces)
}

/// The words of each single-port distributed RAM Vivado 2026.1 builds a single
/// port of `depth` words of (read on no clock at the address written, or on
/// the clock, registered after), and its primitive: **one bit each**, a
/// `RAM32X1S` up to 32 words, a `RAM64X1S` to 64, a `RAM128X1S` to 128, and
/// `RAM256X1S`s deeper, in banks of 256 with a multiplexer after them.
/// **Measured**, its netlists of `testdata/fpga/vivado/memarr/`'s `sp_as_*`
/// (16 by 8 is eight `RAM32X1S`, 64 by 8 eight `RAM64X1S`, 128 by 4 four
/// `RAM128X1S`, 512 by 1 two `RAM256X1S`), `sp_rf_64x8`, `sp_wf_32x8`,
/// `sp_nc_64x8`, and `bw_sp_wf_1024x32_b8`'s 128 `RAM256X1S`, four banks of a
/// lane's bits. Not one of the multi-bit shapes (`RAM32M`, `RAM64M`) a memory
/// of two addresses gets: the same 64 by 8 read at another address is three
/// `RAM64M`s, twelve tables to these eight.
fn vivado_single_lutram_words(depth: u64) -> (u64, &'static str) {
    match depth.max(1).next_power_of_two() {
        0..=32 => (32, "RAM32X1S"),
        64 => (64, "RAM64X1S"),
        128 => (128, "RAM128X1S"),
        _ => (256, "RAM256X1S"),
    }
}

/// The primitives [`vivado_lutram_plan`] uses, for the report: `RAM32M+RAM32X1D`.
fn vivado_lutram_names(width: u32, depth: u64, lane: bool) -> String {
    let (_, pieces) = vivado_lutram_plan(width, depth, lane);
    let mut names: Vec<&str> = Vec::new();
    for (piece, _) in pieces {
        if !names.contains(&piece.primitive()) {
            names.push(piece.primitive());
        }
    }
    names.join("+")
}

/// What the database says the device's distributed RAM primitive is.
///
/// Read off its port map rather than declared: `width` is how many
/// `dout` pins it has, `addr_bits` how many `raddr` pins, and `depth`
/// what those address.
struct LutRamShape {
    /// The primitive.
    bel: BelKind,
    /// Bits per word.
    width: u32,
    /// Address bits one block takes, so it holds `2^addr_bits` words.
    addr_bits: u32,
}

/// The shape of one memory being built out of logic.
struct LogicPlan {
    /// The memory's name, which the new nets and cells are named after.
    name: String,
    /// The span the new objects carry.
    span: Span,
    /// Bits per word.
    width: u32,
    /// Words.
    rows_wanted: usize,
    /// The initial contents, element 0 first; empty when there are none.
    init: Vec<Const>,
    /// A lane of a memory written part of a word at a time
    /// (`super::lanes`), which Vivado builds of distributed RAM a bit at a
    /// time ([`vivado_lutram_plan`]).
    lane: bool,
}

impl LogicPlan {
    /// Word `row` of the initial contents as a constant, or an `x` word
    /// when the memory does not state one, which is what reading an
    /// uninitialised memory gives.
    fn constant_row(&self, module: &mut Module, row: usize, span: Span) -> ExprId {
        match self.init.get(row) {
            Some(value) => {
                let value = value.clone().resize(self.width);
                const_expr(module, value, span)
            }
            None => const_expr(module, Const::x(self.width), span),
        }
    }
}

/// The signals of one memory port, for the logic fallback.
struct LogicPort {
    /// The address.
    addr: Option<ExprId>,
    /// The clock, for a clocked port.
    clk: Option<ExprId>,
    /// The enable, if the port has one.
    en: Option<ExprId>,
    /// The data written, for a write port.
    data: Option<ExprId>,
    /// The net read, for a read port.
    out: Option<NetId>,
}

/// The signals of one memory port, resolved for the block wiring.
struct PortWiring {
    /// The address bits inside one block.
    low: Option<ExprId>,
    /// The address bits selecting which block.
    high: Option<ExprId>,
    /// How many bits `high` has.
    high_bits: u32,
    /// The clock, for a clocked port.
    clk: Option<ExprId>,
    /// The enable, if the port has one: for a write port with an enable
    /// per bit, whether any bit is enabled.
    en: Option<ExprId>,
    /// A write port's enable per bit, when it has one (a write of part of
    /// an element): the block's write enables are read off it.
    lanes_en: Option<ExprId>,
    /// The data written, for a write port.
    data: Option<ExprId>,
    /// The net read, for a read port.
    out: Option<NetId>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fpga::target;
    use crate::ir::builder::ModuleBuilder;
    use crate::ir::validate::validate;
    use crate::ir::{ProcessKind, Reset};
    use crate::source::{SourceMap, Span};

    fn span() -> (SourceMap, Span) {
        let mut map = SourceMap::new();
        let file = map.add("top.v", "").unwrap();
        let span = Span::new(file, 0, 0);
        (map, span)
    }

    /// **An index of a module's names picks the names a scan of them picks**,
    /// over a run of additions to the same bases and to names that read as
    /// suffixes only to the scan's own reading: `a$01` and `a$+2` are suffixes
    /// 1 and 2 of `a` (`u32`'s parse takes a leading zero and a plus), `a$1$2`
    /// is suffix 2 of `a$1` and none of `a`, and `a$` none at all. Would catch
    /// an index that matched the suffix as text, split a name at its first
    /// `$`, or did not file a name it handed out; would not catch a caller
    /// that added a name behind the index's back, which `Names` says it must
    /// not.
    #[test]
    fn an_index_of_names_picks_what_a_scan_picks() {
        let (_map, span) = span();
        let mut module = Module::new("top", span);
        for name in ["a", "a$01", "a$+2", "a$1$2", "a$", "b$3", "c"] {
            push_net(&mut module, Name::new(name), Type::bit(), span);
        }
        let mut names = Names::of(&module);
        for base in ["a", "a", "a$1", "b", "b", "b$3", "c", "a$1", "d", "d", "a"] {
            let scanned = unique_name(&module, base);
            assert_eq!(names.fresh(base), scanned, "base {base}");
            if module.nets.len().is_multiple_of(2) {
                push_net(&mut module, scanned, Type::bit(), span);
            } else {
                push_cell(
                    &mut module,
                    scanned,
                    CellKind::Buf,
                    Vec::new(),
                    Vec::new(),
                    span,
                );
            }
        }
    }

    /// A design with one memory of `depth` elements of `width` bits, one
    /// clocked write port and one clocked read port.
    fn memory_design(width: u32, depth: u64) -> (Design, ModuleId, SourceMap) {
        let (map, span) = span();
        let mut b = ModuleBuilder::new("top", span);
        let clk = b.input("clk", Type::bit());
        let we = b.input("we", Type::bit());
        let addr_width = addr_bits(depth).max(1);
        let waddr = b.input("waddr", Type::bits(addr_width));
        let raddr = b.input("raddr", Type::bits(addr_width));
        let wdata = b.input("wdata", Type::bits(width));
        let rdata = b.output("rdata", Type::bits(width));
        let mem = b.memory("ram", Type::bits(width), depth);
        let (clk_e, we_e) = (b.net(clk), b.net(we));
        let (waddr_e, wdata_e) = (b.net(waddr), b.net(wdata));
        let raddr_e = b.net(raddr);
        let one = b.const_bit(true);
        b.cell(
            "wr",
            CellKind::MemWrPort { mem, clocked: true },
            vec![
                (Name::new("addr"), waddr_e),
                (Name::new("data"), wdata_e),
                (Name::new("en"), we_e),
                (Name::new("clk"), clk_e),
            ],
            vec![],
        );
        b.cell(
            "rd",
            CellKind::MemRdPort { mem, clocked: true },
            vec![
                (Name::new("addr"), raddr_e),
                (Name::new("clk"), clk_e),
                (Name::new("en"), one),
            ],
            vec![(Name::new("data"), rdata)],
        );
        let mut design = Design::new();
        let top = design.add_module(b.finish());
        design.top = Some(top);
        (design, top, map)
    }

    fn run(design: &mut Design, top: ModuleId, device: &str, options: &MapOptions) -> MapReport {
        let mut diags = Diagnostics::new();
        let report = map(
            design,
            top,
            target(device).unwrap(),
            &Constraints::new(),
            options,
            &mut diags,
        );
        let problems = validate(design);
        assert!(
            !problems.has_errors(),
            "mapped design is invalid:\n{:?}",
            problems.iter().map(|d| &d.message).collect::<Vec<_>>()
        );
        report
    }

    fn cells_named(design: &Design, top: ModuleId, primitive: &str) -> usize {
        design
            .module(top)
            .cells
            .iter()
            .filter(|(_, c)| matches!(&c.kind, CellKind::Blackbox(n) if n.as_str() == primitive))
            .count()
    }

    #[test]
    fn splits_a_wide_memory_across_blocks() {
        // 1024 x 32 bits is 32 kbit: eight 4 kbit blocks, two wide and
        // four deep in the 16-bit mode.
        let (mut design, top, _map) = memory_design(32, 1024);
        let options = MapOptions {
            insert_io_buffers: false,
            insert_clock_buffers: false,
            ..MapOptions::default()
        };
        let report = run(&mut design, top, "ice40-hx1k-tq144", &options);
        let item = &report.block_rams[0];
        assert_eq!(item.primitive, "SB_RAM40_4K");
        assert_eq!(item.mode, (16, 256));
        assert_eq!((item.wide, item.deep), (2, 4));
        assert_eq!(item.blocks(), 8);
        assert_eq!(cells_named(&design, top, "SB_RAM40_4K"), 8);
        // Four depth slices need two select bits, so three mux cells and
        // one register for the read address.
        let module = design.module(top);
        assert_eq!(
            module
                .cells
                .iter()
                .filter(|(_, c)| c.kind == CellKind::Mux)
                .count(),
            3
        );
        assert_eq!(
            module
                .cells
                .iter()
                .filter(|(_, c)| c.kind == CellKind::Eq)
                .count(),
            8,
            "one address comparison per block row and port"
        );
        assert!(
            module
                .memories
                .iter()
                .all(|(_, m)| m.attrs.contains("mapped_to"))
        );
        assert!(report.to_text().contains("2 wide, 4 deep"));
    }

    #[test]
    fn a_small_memory_fits_one_block() {
        let (mut design, top, _map) = memory_design(8, 64);
        let options = MapOptions {
            insert_io_buffers: false,
            insert_clock_buffers: false,
            min_bram_bits: 256,
            ..MapOptions::default()
        };
        let report = run(&mut design, top, "ice40-hx1k-tq144", &options);
        let item = &report.block_rams[0];
        assert_eq!(item.blocks(), 1);
        assert_eq!(item.mode, (16, 256), "the widest mode that fits wins");
        assert_eq!(cells_named(&design, top, "SB_RAM40_4K"), 1);
        // One block needs no decoding and no muxing.
        let module = design.module(top);
        assert_eq!(
            module
                .cells
                .iter()
                .filter(|(_, c)| matches!(c.kind, CellKind::Mux | CellKind::Eq))
                .count(),
            0
        );
    }

    #[test]
    fn a_deep_memory_splits_by_address() {
        // 4096 x 1 is 4 kbit: one block in the 2048x2 mode would waste
        // half of it, so it takes two blocks stacked.
        let (mut design, top, _map) = memory_design(1, 4096);
        let options = MapOptions {
            insert_io_buffers: false,
            insert_clock_buffers: false,
            ..MapOptions::default()
        };
        let report = run(&mut design, top, "ice40-hx1k-tq144", &options);
        let item = &report.block_rams[0];
        assert_eq!(item.mode, (2, 2048));
        assert_eq!((item.wide, item.deep), (1, 2));
        assert_eq!(cells_named(&design, top, "SB_RAM40_4K"), 2);
        // The 2x2048 mode reads and writes on data pins 3 and 11, which
        // the database says, so there is nothing left to warn about.
        assert!(
            !report.notes.iter().any(|n| n.contains("narrow")),
            "{:?}",
            report.notes
        );
        // One select bit: one mux and one address register.
        let module = design.module(top);
        assert_eq!(
            module
                .cells
                .iter()
                .filter(|(_, c)| c.kind == CellKind::Mux)
                .count(),
            1
        );
        assert_eq!(
            module
                .cells
                .iter()
                .filter(|(_, c)| matches!(c.kind, CellKind::Dff { .. }))
                .count(),
            1
        );
    }

    #[test]
    fn small_memories_and_unknown_devices_fall_back() {
        let (mut design, top, _map) = memory_design(4, 16);
        let options = MapOptions {
            insert_io_buffers: false,
            insert_clock_buffers: false,
            ..MapOptions::default()
        };
        let report = run(&mut design, top, "ice40-hx1k-tq144", &options);
        assert!(report.block_rams.is_empty());
        let fallback = &report.bram_fallbacks[0];
        assert!(fallback.reason.contains("below the 256 bit threshold"));
        assert_eq!(fallback.style, "flip-flops");
        assert!(report.to_text().contains("ram -> flip-flops"));

        // `ram_style = "block"` overrides the threshold.
        let (mut design, top, _map) = memory_design(4, 16);
        let mem = design.module(top).memories.ids().next().unwrap();
        design.module_mut(top).memories[mem]
            .attrs
            .set("ram_style", "block");
        let report = run(&mut design, top, "ice40-hx1k-tq144", &options);
        assert_eq!(report.block_rams.len(), 1);

        // `ram_style = "distributed"` keeps it in logic, silently.
        let (mut design, top, _map) = memory_design(32, 1024);
        let mem = design.module(top).memories.ids().next().unwrap();
        design.module_mut(top).memories[mem]
            .attrs
            .set("ram_style", "distributed");
        let report = run(&mut design, top, "ecp5-25f-CABGA381", &options);
        assert!(report.block_rams.is_empty());
        assert_eq!(report.bram_fallbacks[0].style, "distributed LUT RAM");
    }

    #[test]
    fn a_small_memory_becomes_flip_flops_on_a_family_without_lut_ram() {
        // 16 x 4 is 64 bits, under the threshold, and the iCE40 database
        // declares no distributed RAM: one flip-flop per bit, a decoded
        // write enable and a read multiplexer.
        let (mut design, top, _map) = memory_design(4, 16);
        let options = MapOptions {
            insert_io_buffers: false,
            insert_clock_buffers: false,
            ..MapOptions::default()
        };
        let report = run(&mut design, top, "ice40-hx1k-tq144", &options);
        let fallback = &report.bram_fallbacks[0];
        assert_eq!(fallback.style, "flip-flops");
        assert!(fallback.built);
        assert_eq!(fallback.cells, 64);
        assert_eq!(fallback.primitive, None);
        assert!(
            report
                .to_text()
                .contains("ram -> flip-flops, 64 flip-flop(s)")
        );

        // Nothing is left of the memory for the netlist check to find.
        let module = design.module(top);
        assert_eq!(module.memories.len(), 0);
        assert!(module.cells.iter().all(|(_, c)| !matches!(
            c.kind,
            CellKind::MemRdPort { .. } | CellKind::MemWrPort { .. }
        )));
        // Sixteen word registers plus the clocked read port's own.
        assert_eq!(
            module
                .cells
                .iter()
                .filter(|(_, c)| matches!(c.kind, CellKind::Dff { .. }))
                .count(),
            17
        );
        // A 16:1 multiplexer is fifteen two-input ones.
        assert_eq!(
            module
                .cells
                .iter()
                .filter(|(_, c)| c.kind == CellKind::Mux)
                .count(),
            15 + 16,
            "fifteen to select the word, one per word for the write"
        );
        assert!(!validate(&design).has_errors());
    }

    #[test]
    fn a_small_memory_becomes_lut_ram_where_the_device_has_one() {
        // The ECP5 declares TRELLIS_DPR16X4, four bits by sixteen words,
        // so a 16 x 8 memory is two of them side by side and no
        // multiplexer at all.
        let (mut design, top, _map) = memory_design(8, 16);
        let options = MapOptions {
            insert_io_buffers: false,
            insert_clock_buffers: false,
            ..MapOptions::default()
        };
        let report = run(&mut design, top, "ecp5-45f-CABGA381", &options);
        let fallback = &report.bram_fallbacks[0];
        assert_eq!(fallback.style, "distributed LUT RAM");
        assert_eq!(fallback.primitive.as_deref(), Some("TRELLIS_DPR16X4"));
        assert_eq!(fallback.cells, 2);
        assert!(fallback.built);
        assert_eq!(cells_named(&design, top, "TRELLIS_DPR16X4"), 2);
        assert_eq!(design.module(top).memories.len(), 0);
        assert!(!validate(&design).has_errors());

        // Every pin the cells connect is one the device declares; the
        // whole netlist is checked by `tests/fpga_flow.rs`, which runs
        // the rest of the flow too.
        let device = target("ecp5-45f-CABGA381").unwrap();
        let declared = device.primitive_ports("TRELLIS_DPR16X4").unwrap();
        for (_, cell) in design.module(top).cells.iter() {
            if !matches!(&cell.kind, CellKind::Blackbox(n) if n.as_str() == "TRELLIS_DPR16X4") {
                continue;
            }
            // Sixteen pins wired: WCK, WRE, four each of WAD, DI, RAD
            // and DO.
            assert_eq!(cell.inputs.len() + cell.outputs.len(), 18);
            let connected = cell
                .inputs
                .iter()
                .map(|(port, _)| port)
                .chain(cell.outputs.iter().map(|(port, _)| port));
            for port in connected {
                assert!(
                    declared.iter().any(|p| p == port.as_str()),
                    "`{port}` is not a TRELLIS_DPR16X4 pin"
                );
            }
        }
    }

    #[test]
    fn a_memory_too_big_for_logic_is_reported_rather_than_built() {
        // Eight kilobits of flip-flops is not what anyone meant, so the
        // memory stays and the report says why.
        let (mut design, top, sources) = memory_design(8, 1024);
        let options = MapOptions {
            insert_io_buffers: false,
            insert_clock_buffers: false,
            // No block RAM to fall into.
            infer_block_ram: true,
            max_logic_bits: 256,
            ..MapOptions::default()
        };
        let mut device = target("ice40-hx1k-tq144").unwrap().clone();
        device.block_rams.clear();
        let mut diags = Diagnostics::new();
        let report = map(
            &mut design,
            top,
            &device,
            &Constraints::new(),
            &options,
            &mut diags,
        );
        let fallback = &report.bram_fallbacks[0];
        assert!(!fallback.built);
        assert_eq!(fallback.style, "a memory");
        assert!(
            fallback.reason.contains("over the 256 bit limit"),
            "{fallback:?}"
        );
        assert_eq!(design.module(top).memories.len(), 1);
        let text = diags.render(&sources);
        assert!(text.contains("is left as a memory"), "{text}");
    }

    /// **The limit counts what would be built.** 6 x 1024 is 6144 bits,
    /// over the default 4096, and on a family without distributed RAM
    /// (the test above) that many flip-flops is refused. The 7 series
    /// stores it in 96 `RAM64X1D`, sixteen deep blocks of 64 words per
    /// bit — NewAE's Husky Plus has exactly this memory, in `hw_bb_trig`'s
    /// pattern FIFO, with an asynchronous read no block RAM can take.
    /// Would catch the limit counted in bits again (the memory is left
    /// and `built` is false); would not catch a wrong block count that
    /// stays under the limit, which `cells` below pins.
    #[test]
    fn a_memory_over_the_bit_limit_is_built_when_lut_ram_holds_it_in_few_blocks() {
        let (mut design, top, _map) = memory_design(6, 1024);
        let options = MapOptions {
            insert_io_buffers: false,
            insert_clock_buffers: false,
            ..MapOptions::default()
        };
        let mut device = target("xc7a35t-cpg236").unwrap().clone();
        device.block_rams.clear();
        let mut diags = Diagnostics::new();
        let report = map(
            &mut design,
            top,
            &device,
            &Constraints::new(),
            &options,
            &mut diags,
        );
        let fallback = &report.bram_fallbacks[0];
        assert!(fallback.built, "{fallback:?}");
        assert_eq!(fallback.style, "distributed LUT RAM");
        assert_eq!(fallback.primitive.as_deref(), Some("RAM64X1D"));
        assert_eq!(fallback.cells, 96);
        assert_eq!(design.module(top).memories.len(), 0);
    }

    /// A continuous assignment to an element writes the memory as a port
    /// does, and neither the block RAM nor the logic fallback reads it:
    /// building this one would make word 0 whatever the port last wrote,
    /// where the assignment holds it at `wdata`. It is left as a memory
    /// and said so instead. Without the check the fallback builds it, and
    /// the memory count below is 0.
    #[test]
    fn a_memory_an_assignment_writes_is_reported_rather_than_built() {
        let (mut design, top, sources) = memory_design(8, 4);
        let module = design.module_mut(top);
        let mem = module.memories.ids().next().unwrap();
        let span = module.span;
        let wdata = module.nets.find(|n| n.name.as_str() == "wdata").unwrap();
        let value = net_expr(module, wdata, span);
        let addr = const_expr(module, Const::zero(2), span);
        module.assigns.push(Assign {
            target: Lvalue::MemElem { mem, addr },
            value,
            delay: None,
            attrs: Attrs::new(),
            span,
        });
        let options = MapOptions {
            insert_io_buffers: false,
            insert_clock_buffers: false,
            ..MapOptions::default()
        };
        let device = target("ice40-hx1k-tq144").unwrap();
        let mut diags = Diagnostics::new();
        map(
            &mut design,
            top,
            device,
            &Constraints::new(),
            &options,
            &mut diags,
        );
        assert_eq!(design.module(top).memories.len(), 1);
        let text = diags.render(&sources);
        assert!(
            text.contains("a continuous assignment writes an element of it"),
            "{text}"
        );
    }

    /// Adds a second read port to the memory of [`memory_design`].
    fn add_second_read(design: &mut Design, top: ModuleId, clocked: bool) {
        let module = design.module_mut(top);
        let mem = module.memories.ids().next().unwrap();
        let span = module.span;
        let addr = module.nets.find(|n| n.name.as_str() == "raddr").unwrap();
        let clk = module.nets.find(|n| n.name.as_str() == "clk").unwrap();
        let out = add_net(module, "rdata2", Type::bits(8), span);
        let addr_e = net_expr(module, addr, span);
        let mut inputs = vec![(Name::new("addr"), addr_e)];
        if clocked {
            let clk_e = net_expr(module, clk, span);
            let one = const_expr(module, Const::ones(1), span);
            inputs.push((Name::new("clk"), clk_e));
            inputs.push((Name::new("en"), one));
        }
        add_cell(
            module,
            "rd2",
            CellKind::MemRdPort { mem, clocked },
            inputs,
            vec![(Name::new("data"), out)],
            span,
        );
    }

    /// A net read through a node shared sixty levels deep counts as read
    /// twice, not 2^60 times, and the count comes back. Counting every path
    /// made the DSP step run for over half an hour on the flattened
    /// ChipWhisperer-Husky. Would catch the walk going back to following
    /// paths (at depth 24 the old count was 2^24); would not catch a count
    /// of one where the truth is two, which nothing here constructs.
    #[test]
    fn a_shared_read_is_counted_without_walking_every_path() {
        let mut map = SourceMap::new();
        let file = map.add("t", "").unwrap();
        let mut b = ModuleBuilder::new("shared", Span::new(file, 0, 0));
        let a = b.input("a", Type::bit());
        let y = b.output("y", Type::bit());
        let mut e = b.net(a);
        for _ in 0..60 {
            e = b.and(e, e);
        }
        b.assign(y, e);
        let m = b.finish();
        assert_eq!(net_use_counts(&m)[a.index()], 2);
    }

    #[test]
    fn a_second_read_port_duplicates_the_block_ram() {
        // One `SB_RAM40_4K` has one read port and one write port, and
        // this memory wants two reads and a write. The answer a real
        // flow gives a register file is duplication: two blocks holding
        // the same contents, each serving one reader, both written
        // together from the one writer.
        let (mut design, top, _sources) = memory_design(8, 512);
        add_second_read(&mut design, top, true);
        let mut diags = Diagnostics::new();
        let report = map(
            &mut design,
            top,
            target("ice40-hx1k-tq144").unwrap(),
            &Constraints::new(),
            &MapOptions::default(),
            &mut diags,
        );
        assert!(report.bram_fallbacks.is_empty(), "{report:?}");
        let item = &report.block_rams[0];
        assert_eq!(item.copies, 2);
        assert_eq!(item.blocks(), 2);
        assert_eq!(cells_named(&design, top, "SB_RAM40_4K"), 2);
        assert!(report.to_text().contains("2 copies, one per read port"));
        assert!(
            report
                .notes
                .iter()
                .any(|n| n.contains("held in 2 copies written together")),
            "{:?}",
            report.notes
        );
        // Both copies see the same write, and each answers one reader.
        let module = design.module(top);
        for name in ["rdata", "rdata2"] {
            let net = module.nets.find(|n| n.name.as_str() == name).unwrap();
            assert!(
                module.assigns.iter().any(|a| a.target == Lvalue::Net(net)),
                "`{name}` is not driven"
            );
        }
        assert!(!validate(&design).has_errors());
    }

    #[test]
    fn a_memory_with_too_many_ports_falls_back() {
        // Two readers and two writers: duplication cannot help, since
        // the copies would have to be kept in step between them.
        let (mut design, top, sources) = memory_design(8, 512);
        add_second_read(&mut design, top, true);
        let module = design.module_mut(top);
        let mem = module.memories.ids().next().unwrap();
        let span = module.span;
        let addr = module.nets.find(|n| n.name.as_str() == "waddr").unwrap();
        let data = module.nets.find(|n| n.name.as_str() == "wdata").unwrap();
        let clk = module.nets.find(|n| n.name.as_str() == "clk").unwrap();
        let (addr_e, data_e, clk_e) = (
            net_expr(module, addr, span),
            net_expr(module, data, span),
            net_expr(module, clk, span),
        );
        let one = const_expr(module, Const::ones(1), span);
        add_cell(
            module,
            "wr2",
            CellKind::MemWrPort { mem, clocked: true },
            vec![
                (Name::new("addr"), addr_e),
                (Name::new("data"), data_e),
                (Name::new("en"), one),
                (Name::new("clk"), clk_e),
            ],
            vec![],
            span,
        );
        // The logic fallback is switched off here: what this test is
        // about is the reason, and four thousand flip-flops take a
        // while to build.
        let options = MapOptions {
            max_logic_bits: 0,
            insert_io_buffers: false,
            insert_clock_buffers: false,
            ..MapOptions::default()
        };
        let mut diags = Diagnostics::new();
        let report = map(
            &mut design,
            top,
            target("ice40-hx1k-tq144").unwrap(),
            &Constraints::new(),
            &options,
            &mut diags,
        );
        assert!(report.block_rams.is_empty());
        // The reason names the constraint that applies: a port serves one
        // access, so two reads and two writes want four of them.
        assert!(
            report.bram_fallbacks[0]
                .reason
                .contains("each serves either a read or a write"),
            "{:?}",
            report.bram_fallbacks
        );
        assert!(
            report.bram_fallbacks[0]
                .reason
                .contains("needs 4 (2 read, 2 write)"),
            "{:?}",
            report.bram_fallbacks
        );
        let text = diags.render(&sources);
        assert!(text.contains("does not fit a block RAM"), "{text}");
    }

    #[test]
    fn an_asynchronous_read_port_never_becomes_a_block_ram() {
        // A block RAM reads on a clock edge. A memory read
        // combinationally is a different circuit, so it goes to logic
        // however well it would otherwise fit.
        let (mut design, top, _sources) = memory_design(8, 512);
        add_second_read(&mut design, top, false);
        let options = MapOptions {
            max_logic_bits: 0,
            insert_io_buffers: false,
            insert_clock_buffers: false,
            ..MapOptions::default()
        };
        let mut diags = Diagnostics::new();
        let report = map(
            &mut design,
            top,
            target("ice40-hx1k-tq144").unwrap(),
            &Constraints::new(),
            &options,
            &mut diags,
        );
        assert!(report.block_rams.is_empty());
        assert!(
            report.bram_fallbacks[0]
                .reason
                .contains("asynchronous read port"),
            "{:?}",
            report.bram_fallbacks
        );
    }

    /// Gives the memory of a [`memory_design`] the contents `word(a)`.
    fn preload(design: &mut Design, top: ModuleId, word: impl Fn(u64) -> u64) {
        let module = design.module_mut(top);
        let mem = module.memories.ids().next().unwrap();
        let memory = &mut module.memories[mem];
        let width = memory.elem.width().unwrap();
        memory.init = Some(
            (0..memory.size)
                .map(|a| Const::from_u64(word(a) & ((1 << width) - 1), width))
                .collect(),
        );
    }

    /// The block RAM cell called `name`.
    fn bram_cell<'a>(design: &'a Design, top: ModuleId, name: &str) -> &'a Cell {
        design
            .module(top)
            .cells
            .iter()
            .map(|(_, c)| c)
            .find(|c| c.name.as_str() == name)
            .unwrap_or_else(|| panic!("no cell {name}"))
    }

    /// Bit `bit` of initialisation parameter `param` of `cell`.
    fn init_bit(cell: &Cell, param: &str, bit: u32) -> bool {
        match cell.params.get(param) {
            Some(AttrValue::Const(c)) => c.bit(bit) == Bit::One,
            other => panic!("{param} of {} is {other:?}", cell.name),
        }
    }

    #[test]
    fn ice40_narrow_modes_spread_their_bits_and_their_contents() {
        // 512x8 on SB_RAM40_4K: the row is address bits 7..0, address
        // bit 8 picks the even or the odd bits of the row, and data bit
        // j is on data pin 2j.
        let (mut design, top, _map) = memory_design(8, 512);
        preload(&mut design, top, |a| a * 37 + 11);
        let options = MapOptions {
            insert_io_buffers: false,
            insert_clock_buffers: false,
            ..MapOptions::default()
        };
        let report = run(&mut design, top, "ice40-hx1k-tq144", &options);
        let item = &report.block_rams[0];
        assert_eq!(item.mode, (8, 512));
        assert!(item.initialised);
        let cell = bram_cell(&design, top, "ram$ram_w0_d0");
        for a in 0..512u32 {
            let word = (u64::from(a) * 37 + 11) & 0xff;
            let (row, sub) = (a % 256, a / 256);
            for j in 0..8 {
                let param = format!("INIT_{:X}", row / 16);
                let at = (row % 16) * 16 + 2 * j + sub;
                assert_eq!(init_bit(cell, &param, at), (word >> j) & 1 == 1, "{a}.{j}");
            }
        }
        // Pins 0, 2, .., 14 carry the data both ways, the odd ones
        // written as 0.
        let module = design.module(top);
        let wdata = cell.input("WDATA").unwrap();
        assert_eq!(expr_width(module, wdata), 15);
        let rdata = cell.output("RDATA").unwrap();
        assert_eq!(net_width(module, rdata), 15);
        let text = design.to_text();
        assert!(
            text.contains(
                "WDATA={%wdata[7:7], 1'd0, %wdata[6:6], 1'd0, %wdata[5:5], 1'd0, %wdata[4:4], \
                 1'd0, %wdata[3:3], 1'd0, %wdata[2:2], 1'd0, %wdata[1:1], 1'd0, %wdata[0:0]}"
            ),
            "{text}"
        );
        assert!(
            text.contains("{%ram$rd0_w0_d0[14:14], %ram$rd0_w0_d0[12:12]"),
            "{text}"
        );

        // 4096x1 in the 2048x2 mode, two blocks deep: the second holds
        // words 2048 and up, word `l` of a block in row l % 256, row bit
        // l / 256.
        let (mut design, top, _map) = memory_design(1, 4096);
        preload(&mut design, top, |a| u64::from(a % 3 == 0));
        let report = run(&mut design, top, "ice40-hx1k-tq144", &options);
        assert_eq!(report.block_rams[0].mode, (2, 2048));
        for d in 0..2u32 {
            let cell = bram_cell(&design, top, &format!("ram$ram_w0_d{d}"));
            for local in 0..2048u32 {
                let a = d * 2048 + local;
                let (row, sub) = (local % 256, local / 256);
                let param = format!("INIT_{:X}", row / 16);
                let at = (row % 16) * 16 + sub;
                assert_eq!(init_bit(cell, &param, at), a % 3 == 0, "word {a}");
            }
        }
    }

    #[test]
    fn ecp5_addresses_and_contents_follow_the_database() {
        // 2048x9 on DP16KD: the word address starts at address pin 3,
        // two words share a row (bits 8..0 and 17..9), and each
        // INITVAL_nn holds sixteen rows in 20-bit slots.
        let (mut design, top, _map) = memory_design(9, 2048);
        preload(&mut design, top, |a| a ^ (a >> 3));
        let options = MapOptions {
            insert_io_buffers: false,
            insert_clock_buffers: false,
            ..MapOptions::default()
        };
        let report = run(&mut design, top, "ecp5-45f-CABGA381", &options);
        let item = &report.block_rams[0];
        assert_eq!((item.mode, item.blocks()), ((9, 2048), 1));
        assert!(item.initialised);
        let cell = bram_cell(&design, top, "ram$ram_w0_d0");
        match cell.params.get("INITVAL_3F") {
            Some(AttrValue::Const(c)) => assert_eq!(c.width(), 320),
            other => panic!("{other:?}"),
        }
        for a in 0..2048u32 {
            let word = (u64::from(a) ^ (u64::from(a) >> 3)) & 0x1ff;
            let (row, sub) = (a / 2, a % 2);
            for j in 0..9 {
                let param = format!("INITVAL_{:02X}", row / 16);
                let at = (row % 16) * 20 + 9 * sub + j;
                assert_eq!(init_bit(cell, &param, at), (word >> j) & 1 == 1, "{a}.{j}");
            }
        }
        // The **read** is on port B and the **write** on port A, which is
        // the other way round from what this test asserted until the
        // Trellis backend learned to configure a `DP16KD`. It is not a
        // cosmetic change: `src/fpga/devices/ecp5.dev` lists the B side
        // first on purpose, because the mapper gives a read port the
        // earliest port line, and Project Trellis' `EBR<n>.MODE` record
        // claims `WEAMUX`'s own bit as one that `DP16KD` wants clear — so
        // a flow that read on port A and held `WEA` low with its
        // inverting mux wrote a bitstream whose mode bit no longer
        // decoded. `ecppack` reads on port B too, in all 53 block RAMs of
        // this board's reference bitstreams.
        let text = design.to_text();
        assert!(text.contains("ADB={%raddr, 3'd0}"), "{text}");
        assert!(text.contains("ADA={%waddr, 3'd0}"), "{text}");
        // And the read port's write enable is **not** connected, which is
        // what `TrellisFabric::configure_bram` turns into `WEBMUX = INV`:
        // an unrouted input of this fabric reads as a one, and a read port
        // whose write enable floats high writes at every address it reads.
        assert!(!text.contains("WEB="), "{text}");
        assert!(text.contains("WEA=%we"), "{text}");

        // 1024x18 ties the two pins below the address, the write byte
        // enables, high.
        let (mut design, top, _map) = memory_design(18, 1024);
        run(&mut design, top, "ecp5-45f-CABGA381", &options);
        let text = design.to_text();
        assert!(text.contains("ADA={%waddr, 4'd3}"), "{text}");
    }

    #[test]
    fn contents_a_block_cannot_hold_are_reported() {
        // The generic RAMB says it can be initialised and not how: the
        // memory still becomes block RAM, blank, and the loss is a
        // warning rather than a silence.
        let (mut design, top, _map) = memory_design(8, 512);
        preload(&mut design, top, |a| a);
        let mut diags = Diagnostics::new();
        let report = map(
            &mut design,
            top,
            target("generic").unwrap(),
            &Constraints::new(),
            &MapOptions {
                insert_io_buffers: false,
                ..MapOptions::default()
            },
            &mut diags,
        );
        assert_eq!(report.block_rams.len(), 1);
        assert!(!report.block_rams[0].initialised);
        let lost: Vec<_> = diags
            .iter()
            .filter(|d| d.code == Some(NO_BRAM_INIT))
            .collect();
        assert_eq!(lost.len(), 1);
        assert_eq!(lost[0].severity, crate::diag::Severity::Warning);
        assert!(
            lost[0].message.contains("no `init_params`"),
            "{}",
            lost[0].message
        );
        assert!(cells_named(&design, top, "RAMB") == 1);
        let cell = design
            .module(top)
            .cells
            .iter()
            .map(|(_, c)| c)
            .find(|c| matches!(&c.kind, CellKind::Blackbox(n) if n.as_str() == "RAMB"))
            .unwrap();
        assert!(
            cell.params
                .iter()
                .all(|(k, _)| !k.as_str().starts_with("INIT"))
        );
    }

    #[test]
    fn a_rom_read_twice_gets_one_initialised_copy_per_read() {
        // No write port, two read ports, one read port per SB_RAM40_4K:
        // two copies, each holding every word.
        let (mut design, top, _map) = memory_design(8, 256);
        {
            let module = design.module_mut(top);
            let wr = module
                .cells
                .iter()
                .find(|(_, c)| c.name.as_str() == "wr")
                .map(|(id, _)| id)
                .unwrap();
            module.cells.retain(|id, _| id != wr);
        }
        add_second_read(&mut design, top, true);
        preload(&mut design, top, |a| 255 - a);
        let options = MapOptions {
            insert_io_buffers: false,
            insert_clock_buffers: false,
            ..MapOptions::default()
        };
        let report = run(&mut design, top, "ice40-hx1k-tq144", &options);
        let item = &report.block_rams[0];
        assert_eq!((item.copies, item.blocks()), (2, 2));
        assert!(item.initialised);
        assert!(
            report
                .notes
                .iter()
                .any(|n| n.contains("same initial contents")),
            "{:?}",
            report.notes
        );
        for copy in 0..2 {
            let cell = bram_cell(&design, top, &format!("ram$c{copy}$ram_w0_d0"));
            assert!(cell.input("WE").is_none() && cell.input("WDATA").is_none());
            for a in 0..256u32 {
                let param = format!("INIT_{:X}", a / 16);
                for j in 0..8 {
                    let at = (a % 16) * 16 + j;
                    let want = ((255 - a) >> j) & 1 == 1;
                    assert_eq!(init_bit(cell, &param, at), want, "copy {copy} word {a}");
                }
            }
        }
    }

    /// A design with `q = a * b` and, optionally, an accumulator.
    fn multiplier_design(width: u32, accumulate: bool) -> (Design, ModuleId, SourceMap) {
        let (map, span) = span();
        let mut b = ModuleBuilder::new("top", span);
        let clk = b.input("clk", Type::bit());
        let x = b.input("x", Type::bits(width));
        let y = b.input("y", Type::bits(width));
        let q = b.output("q", Type::bits(width * 2));
        let product = b.add_net("product", Type::bits(width * 2));
        let (x_e, y_e) = (b.net(x), b.net(y));
        let x_r = b.zext(x_e, width * 2);
        let y_r = b.zext(y_e, width * 2);
        b.cell2("mul", CellKind::Mul, x_r, y_r, product);
        if accumulate {
            let sum = b.add_net("sum", Type::bits(width * 2));
            let (p_e, q_e) = (b.net(product), b.net(q));
            b.cell2("acc", CellKind::Add, p_e, q_e, sum);
            let (clk_e, sum_e) = (b.net(clk), b.net(sum));
            b.cell(
                "areg",
                CellKind::Dff {
                    clk_pos: true,
                    has_enable: false,
                    reset: None,
                },
                vec![(Name::new("clk"), clk_e), (Name::new("d"), sum_e)],
                vec![(Name::new("q"), q)],
            );
        } else {
            let p_e = b.net(product);
            b.assign(q, p_e);
        }
        let mut design = Design::new();
        let top = design.add_module(b.finish());
        design.top = Some(top);
        (design, top, map)
    }

    #[test]
    fn recognises_multipliers_and_accumulators() {
        let options = MapOptions {
            insert_io_buffers: false,
            insert_clock_buffers: false,
            map_carry: false,
            ..MapOptions::default()
        };
        let (mut design, top, _map) = multiplier_design(8, false);
        let report = run(&mut design, top, "ecp5-25f-CABGA381", &options);
        let item = &report.dsps[0];
        assert_eq!(item.primitive, "MULT18X18D");
        assert!(!item.multiply_add && !item.accumulate);
        assert_eq!(cells_named(&design, top, "MULT18X18D"), 1);
        assert!(report.to_text().contains("MULT18X18D multiply\n"));

        let (mut design, top, _map) = multiplier_design(8, true);
        let report = run(&mut design, top, "ecp5-25f-CABGA381", &options);
        let item = &report.dsps[0];
        assert!(item.multiply_add && item.accumulate);
        assert_eq!(
            design
                .module(top)
                .cells
                .iter()
                .filter(|(_, c)| c.kind == CellKind::Add)
                .count(),
            0,
            "the adder is folded into the block"
        );
        assert!(report.to_text().contains("multiply-accumulate"));
    }

    #[test]
    fn declines_multipliers_that_do_not_fit() {
        let options = MapOptions {
            insert_io_buffers: false,
            insert_clock_buffers: false,
            map_carry: false,
            ..MapOptions::default()
        };
        // 24x24 is wider than an 18x18 block.
        let (mut design, top, _map) = multiplier_design(24, false);
        let report = run(&mut design, top, "ecp5-25f-CABGA381", &options);
        assert!(report.dsps.is_empty());
        assert!(
            report.notes[0].contains("fits no DSP block"),
            "{:?}",
            report.notes
        );
        // A device without DSP blocks says nothing at all.
        let (mut design, top, _map) = multiplier_design(8, false);
        let report = run(&mut design, top, "ice40-hx1k-tq144", &options);
        assert!(report.dsps.is_empty() && report.notes.is_empty());
    }

    /// A design with one `Add` of the given width.
    fn adder_design(width: u32) -> (Design, ModuleId, SourceMap) {
        let (map, span) = span();
        let mut b = ModuleBuilder::new("top", span);
        let x = b.input("x", Type::bits(width));
        let y = b.input("y", Type::bits(width));
        let q = b.output("q", Type::bits(width));
        let (x_e, y_e) = (b.net(x), b.net(y));
        b.cell2("sum", CellKind::Add, x_e, y_e, q);
        let mut design = Design::new();
        let top = design.add_module(b.finish());
        design.top = Some(top);
        (design, top, map)
    }

    #[test]
    fn maps_adders_onto_the_carry_chain() {
        let options = MapOptions {
            insert_io_buffers: false,
            insert_clock_buffers: false,
            ..MapOptions::default()
        };
        let (mut design, top, _map) = adder_design(8);
        let report = run(&mut design, top, "ice40-hx1k-tq144", &options);
        assert_eq!(report.carry_chains[0].primitive, "SB_CARRY");
        assert_eq!(report.carry_chains[0].width, 8);
        assert_eq!(report.carry_chains[0].primitives, 7);
        // Seven carries (the top bit needs none) and two XORs per bit.
        assert_eq!(cells_named(&design, top, "SB_CARRY"), 7);
        assert_eq!(
            design
                .module(top)
                .cells
                .iter()
                .filter(|(_, c)| c.kind == CellKind::Xor)
                .count(),
            16
        );
        assert!(report.to_text().contains("(8 bits) -> 7 x SB_CARRY"));

        // A narrow adder is left alone.
        let (mut design, top, _map) = adder_design(2);
        let report = run(&mut design, top, "ice40-hx1k-tq144", &options);
        assert!(report.carry_chains.is_empty());
        assert_eq!(cells_named(&design, top, "SB_CARRY"), 0);

        // The ECP5's `CCU2C` is the third shape: two bits an instance,
        // the operands straight in and the sums straight out, so no
        // soft logic at all. An eight-bit add is nine lanes — one spent
        // entering the chain, which that fabric has no pin for — and so
        // five instances, the last of which has a lane over.
        let (mut design, top, _map) = adder_design(8);
        let report = run(&mut design, top, "ecp5-25f-CABGA381", &options);
        assert_eq!(report.carry_chains[0].primitive, "CCU2C");
        assert_eq!(report.carry_chains[0].width, 8);
        assert_eq!(report.carry_chains[0].primitives, 5);
        assert_eq!(cells_named(&design, top, "CCU2C"), 5);
        assert_eq!(
            design
                .module(top)
                .cells
                .iter()
                .filter(|(_, c)| matches!(c.kind, CellKind::Xor))
                .count(),
            0,
            "no propagate XOR in front and no sum XOR behind: the element is both"
        );
        // The lanes that are not adder bits are the ones whose `INIT` is
        // zero, and they are the first and the last.
        let inits: Vec<(Option<i64>, Option<i64>)> = design
            .module(top)
            .cells
            .iter()
            .filter(|(_, c)| c.kind == CellKind::Blackbox(Name::new("CCU2C")))
            .map(|(_, c)| {
                let get = |k: &str| match c.params.get(k) {
                    Some(AttrValue::Const(v)) => v.to_u64().map(|v| v as i64),
                    _ => None,
                };
                (get("INIT0"), get("INIT1"))
            })
            .collect();
        assert_eq!(
            inits,
            vec![
                (Some(0x0000), Some(0x666A)),
                (Some(0x666A), Some(0x666A)),
                (Some(0x666A), Some(0x666A)),
                (Some(0x666A), Some(0x666A)),
                (Some(0x666A), Some(0x0000)),
            ]
        );
    }

    /// The chain of `CCU2C`s really does compute `a + b`, checked
    /// exhaustively against the element's own equation.
    ///
    /// This is the check the equivalence proof cannot be: a carry cell is
    /// emitted by *this* module, before the technology mapper runs, so
    /// `every_block_maps_to_the_logic_it_was_mapped_from` never sees one
    /// — its AIG contains no blackboxes. Nothing else in the tree would
    /// notice an `INIT` nibble one place out, and that is precisely the
    /// kind of mistake that places, routes, decodes and computes the
    /// wrong number.
    ///
    /// The equation is the one `docs/fpga-trellis.md` reads out of
    /// `ecppack`'s own bitstreams:
    ///
    /// ```text
    /// propagate = INIT[12 + 2b + a]      (the lookup table, C and D high)
    /// generate  = INIT[2b + a]           (its low nibble, a table of its own)
    /// sum       = propagate ^ carry in
    /// carry out = propagate ? carry in : generate
    /// ```
    ///
    /// Two things are varied besides the operands, and both are
    /// properties the fabric forces rather than niceties:
    ///
    /// - **the first instance's `CIN`, which nothing drives.** On an ECP5
    ///   the chain is dedicated metal and the bottom of it is whatever
    ///   the cell to the west left there, so the answer has to be the
    ///   same for a zero and a one. It is, because the entry lane's
    ///   propagate is zero.
    /// - **an unconnected operand pin, which reads as a *one* on this
    ///   family.** The zero lanes have no pins connected at all, so the
    ///   test evaluates them both ways and insists on the same answer.
    #[test]
    fn a_carry_chain_adds_what_it_was_asked_to_add() {
        use crate::ir::emit::{BitView, SigBit};
        use crate::logic::Bit;

        const WIDTH: u32 = 6;
        let options = MapOptions {
            insert_io_buffers: false,
            insert_clock_buffers: false,
            ..MapOptions::default()
        };
        let (mut design, top, _map) = adder_design(WIDTH);
        let report = run(&mut design, top, "ecp5-25f-CABGA381", &options);
        assert_eq!(report.carry_chains.len(), 1);
        let module = design.module(top);
        let view = BitView::new(module).expect("the mapped module is structural");
        let here = module
            .cells
            .iter()
            .next()
            .map_or_else(|| module.ports[0].span, |(_, cell)| cell.span);
        let bits = |expr: ExprId| view.expr_bits(expr).expect("a structural pin");
        let net = |net: NetId| view.net_bits(net, here).expect("a bit vector");
        // Every carry cell, as its lanes: the two operand bits and the
        // sum bit of each, plus the two ends of the chain.
        struct Lane {
            a: Option<SigBit>,
            b: Option<SigBit>,
            s: Option<SigBit>,
            init: u32,
        }
        let mut cells: Vec<(Option<SigBit>, SigBit, Vec<Lane>)> = Vec::new();
        for (_, cell) in module.cells.iter() {
            if cell.kind != CellKind::Blackbox(Name::new("CCU2C")) {
                continue;
            }
            let init = |name: &str| match cell.params.get(name) {
                Some(AttrValue::Const(v)) => u32::try_from(v.to_u64().unwrap()).unwrap(),
                other => panic!("{name} is {other:?}"),
            };
            let lanes = (0..2)
                .map(|lane| Lane {
                    a: cell.input(&format!("A{lane}")).map(|e| bits(e)[0]),
                    b: cell.input(&format!("B{lane}")).map(|e| bits(e)[0]),
                    s: cell.output(&format!("S{lane}")).map(|n| net(n)[0]),
                    init: init(&format!("INIT{lane}")),
                })
                .collect();
            cells.push((
                cell.input("CIN").map(|e| bits(e)[0]),
                net(cell.output("COUT").expect("a carry out"))[0],
                lanes,
            ));
        }
        assert_eq!(cells.len(), 4, "six bits is seven lanes is four instances");
        let x = net(module.ports[0].net);
        let y = net(module.ports[1].net);
        let q = net(module.ports[2].net);
        for dangling in [false, true] {
            for pattern in 0..(1u32 << (WIDTH * 2)) {
                let (lhs, rhs) = (pattern & 0x3F, pattern >> WIDTH);
                let mut known: BTreeMap<usize, bool> = BTreeMap::new();
                for (index, bit) in x.iter().enumerate() {
                    if let SigBit::Slot(slot) = bit {
                        known.insert(*slot, lhs >> index & 1 == 1);
                    }
                }
                for (index, bit) in y.iter().enumerate() {
                    if let SigBit::Slot(slot) = bit {
                        known.insert(*slot, rhs >> index & 1 == 1);
                    }
                }
                // An unconnected pin is the fabric's own value, which on
                // this family is a one; `dangling` tries both.
                let value = |bit: Option<SigBit>, known: &BTreeMap<usize, bool>| -> bool {
                    match bit {
                        None => dangling,
                        Some(SigBit::Const(Bit::One)) => true,
                        Some(SigBit::Const(_)) => false,
                        Some(SigBit::Slot(slot)) => *known
                            .get(&slot)
                            .unwrap_or_else(|| panic!("slot {slot} is not resolved yet")),
                    }
                };
                for (cin, cout, lanes) in &cells {
                    let mut carry = value(*cin, &known);
                    for lane in lanes {
                        let index = usize::from(value(lane.b, &known)) * 2
                            + usize::from(value(lane.a, &known));
                        let propagate = lane.init >> (12 + index) & 1 == 1;
                        let generate = lane.init >> index & 1 == 1;
                        if let Some(SigBit::Slot(slot)) = lane.s {
                            known.insert(slot, propagate ^ carry);
                        }
                        carry = if propagate { carry } else { generate };
                    }
                    if let SigBit::Slot(slot) = cout {
                        known.insert(*slot, carry);
                    }
                }
                let got: u32 = q
                    .iter()
                    .enumerate()
                    .map(|(index, bit)| u32::from(value(Some(*bit), &known)) << index)
                    .sum();
                assert_eq!(
                    got,
                    lhs.wrapping_add(rhs) & 0x3F,
                    "{lhs} + {rhs} with a dangling pin reading {dangling}"
                );
            }
        }
    }

    /// No pin of a carry cell is left holding a constant, because on this
    /// family an unrouted pin is not the constant it was given.
    ///
    /// **This is the check the round that inferred the chain did not have,
    /// and a board found what it was missing.** `cnt + 1` is an adder with
    /// a constant second operand, so thirty-one of its thirty-two `b` pins
    /// were a constant zero; a constant is not a wire the router routes,
    /// and an unrouted slice input on an ECP5 reads as a **one**, so the
    /// chain computed `cnt - 1`. The design placed, routed and decoded
    /// perfectly, and `testdata/fpga/cynthion/usb_ulpi_device.v` stopped
    /// enumerating.
    ///
    /// Every exhaustive and formal check in this tree passed through it,
    /// including the ones in this file and the SAT proof in
    /// `tests/fpga_carry.rs` over `Shape::Constant`, because **a constant
    /// pin evaluates to the constant in a netlist**. So the assertion has
    /// to be structural: after the whole flow, no input pin of a carry
    /// cell may be a constant. `techcells::drive_constant_data` is what
    /// makes that true.
    ///
    /// **The general form of this test is
    /// `no_primitive_input_is_left_holding_a_constant` in
    /// `tests/fpga_constants.rs`**, which asks it of every bel role on
    /// every device this tree ships and carries the list of pins a family
    /// designs to take a constant. It exists because the same fault then
    /// turned up on a block RAM's address and on an output buffer's data,
    /// two pins this test says nothing about. This one is kept because it
    /// is the one a board paid for, and because it pins the *count* — 40
    /// pins over 9 cells for a sixteen-bit counter — which the general
    /// one does not.
    #[test]
    fn no_carry_pin_is_left_holding_a_constant() {
        use crate::ir::emit::{BitView, SigBit};

        // An adder with a constant operand, which is what a counter is:
        // the shape that was wrong on silicon.
        let (map, span) = span();
        let mut b = ModuleBuilder::new("top", span);
        let x = b.input("x", Type::bits(16));
        let q = b.output("q", Type::bits(16));
        let x_e = b.net(x);
        let one = b.constant(Const::from_u64(1, 16));
        b.cell2("inc", CellKind::Add, x_e, one, q);
        let mut design = Design::new();
        let top = design.add_module(b.finish());
        design.top = Some(top);
        let _ = map;

        // The whole flow, because the driver is put in by the *last* pass:
        // `fpga::techcells::map_cells`, which `synthesize_for` runs and
        // `primitives::map` on its own does not.
        let device = target("ecp5-25f-CABGA381").unwrap();
        let mut diags = Diagnostics::new();
        let options = super::super::FpgaOptions {
            map: MapOptions {
                insert_io_buffers: false,
                insert_clock_buffers: false,
                ..MapOptions::default()
            },
            ..super::super::FpgaOptions::default()
        };
        super::super::synthesize_for(
            &mut design,
            top,
            device,
            &Constraints::new(),
            &options,
            &mut diags,
        )
        .expect("the flow");
        assert!(!diags.has_errors(), "{:?}", diags.iter().count());

        let module = design.module(top);
        let view = BitView::new(module).expect("structural");
        let mut carries = 0usize;
        let mut pins = 0usize;
        for (_, cell) in module.cells.iter() {
            if cell.kind != CellKind::Blackbox(Name::new("CCU2C")) {
                continue;
            }
            carries += 1;
            for (port, expr) in &cell.inputs {
                for bit in view.expr_bits(*expr).expect("structural") {
                    assert!(
                        matches!(view.canonical(bit), SigBit::Slot(_)),
                        "`{}`.{port} is a constant, and an unrouted slice input on this family                          reads as a one",
                        cell.name
                    );
                    pins += 1;
                }
            }
        }
        assert_eq!(carries, 9, "sixteen bits is seventeen lanes");
        assert_eq!(
            pins, 40,
            "thirty-two operand pins of sixteen adder bits, all of them driven, and the eight \
             `CIN`s of the chain — the lane that enters it has no pins at all and the ninth \
             cell's `CIN` is the one nothing may drive"
        );
    }

    /// A family that declares a carry element without a port map of any
    /// of the three shapes still declines, loudly.
    ///
    /// Every device file in the tree now describes one of the three, so
    /// this is the one case no shipped `.dev` can exercise and the
    /// device is built by hand. The path is worth keeping tested: it is
    /// what `src/fpga/devices/ecp5.dev` was on until this round, and an
    /// approximate mapping would be worse than none.
    #[test]
    fn a_carry_element_with_no_port_map_declines_with_a_note() {
        let mut device = super::super::target("ice40-hx1k-tq144").unwrap().clone();
        for bel in &mut device.bels {
            if bel.role == BelRole::Carry {
                bel.ports.clear();
                bel.carry_width = None;
            }
        }
        let options = MapOptions {
            insert_io_buffers: false,
            insert_clock_buffers: false,
            ..MapOptions::default()
        };
        let (mut design, top, _map) = adder_design(8);
        let mut diags = Diagnostics::new();
        let report = map(
            &mut design,
            top,
            &device,
            &Constraints::new(),
            &options,
            &mut diags,
        );
        assert!(report.carry_chains.is_empty());
        assert!(
            report.notes[0].contains("without a (ci, i0, i1, co) port map"),
            "{:?}",
            report.notes
        );
    }

    /// The four-bit shape: one instance per four bits, one XOR per bit
    /// for the propagate, and nothing left over.
    ///
    /// What the chain computes is checked against `CARRY4`'s own model
    /// in `tests/fpga_carry.rs`, exhaustively and by SAT proof; this is
    /// only its shape.
    #[test]
    fn maps_adders_onto_a_wide_carry_element() {
        let options = MapOptions {
            insert_io_buffers: false,
            insert_clock_buffers: false,
            ..MapOptions::default()
        };
        for (width, instances) in [(4u32, 1usize), (8, 2), (9, 3), (12, 3)] {
            let (mut design, top, _map) = adder_design(width);
            let report = run(&mut design, top, "xc7a35t-cpg236", &options);
            assert_eq!(report.carry_chains[0].primitive, "CARRY4");
            assert_eq!(report.carry_chains[0].width, width);
            assert_eq!(
                report.carry_chains[0].primitives,
                u32::try_from(instances).unwrap()
            );
            assert_eq!(cells_named(&design, top, "CARRY4"), instances);
            // One XOR per bit, not two: the element computes the sums.
            assert_eq!(
                design
                    .module(top)
                    .cells
                    .iter()
                    .filter(|(_, c)| c.kind == CellKind::Xor)
                    .count(),
                usize::try_from(width).unwrap()
            );
            assert!(report.notes.is_empty(), "{:?}", report.notes);
            assert!(
                report
                    .to_text()
                    .contains(&format!("({width} bits) -> {instances} x CARRY4"))
            );
        }

        // Below the threshold — which is one whole instance — the adder
        // is left generic, with nothing said about it.
        let (mut design, top, _map) = adder_design(3);
        let report = run(&mut design, top, "xc7a35t-cpg236", &options);
        assert!(report.carry_chains.is_empty());
        assert_eq!(cells_named(&design, top, "CARRY4"), 0);
        assert!(report.notes.is_empty(), "{:?}", report.notes);
    }

    #[test]
    fn ddr_ports_that_cannot_be_built_are_named() {
        // A three-bit DDR port has no pin for its odd bit; a clock that
        // does not exist cannot clock anything; the iCE40 has no IO
        // delay; and the ECP5's goes to 127 steps, not 500.
        let (mut sources, span) = span();
        let mut b = ModuleBuilder::new("top", span);
        let _clk = b.input("clk", Type::bit());
        let odd = b.input("odd", Type::bits(3));
        let lost = b.input("lost", Type::bits(2));
        let slow = b.input("slow", Type::bits(1));
        let q = b.output("q", Type::bits(6));
        let parts = vec![b.net(odd), b.net(lost), b.net(slow)];
        let all = b.concat(parts);
        b.assign(q, all);
        let mut design = Design::new();
        let top = design.add_module(b.finish());
        design.top = Some(top);
        let rcf = concat!(
            "set_io -ddr clk odd 8\n",
            "set_io -ddr nowhere lost 9\n",
            "set_io -delay 500 slow 78\n",
        );
        let file = sources.add("top.rcf", rcf).unwrap();
        let mut diags = Diagnostics::new();
        let constraints = Constraints::parse(rcf, file, &mut diags);
        assert!(!diags.has_errors(), "{}", diags.render(&sources));
        let report = map_with(
            &mut design,
            top,
            "ice40-hx1k-tq144",
            &constraints,
            &mut diags,
        );
        let text = diags.render(&sources);
        assert!(text.contains("it is 3 bits wide"), "{text}");
        assert!(text.contains("there is no clock net `nowhere`"), "{text}");
        assert!(text.contains("has no programmable IO delay"), "{text}");
        // Every one of them is still buffered, as an ordinary port.
        for port in ["odd", "lost", "slow"] {
            let item = report.io_buffers.iter().find(|i| i.port == port).unwrap();
            assert_eq!(item.ddr, None, "{port}");
            assert_eq!(item.delay, None, "{port}");
        }
        assert!(!validate(&design).has_errors());

        let (mut design, top, _) = generated_clocks(&[]);
        let rcf = "set_io -delay 500 d G2\n";
        let file = sources.add("ecp5.rcf", rcf).unwrap();
        let mut diags = Diagnostics::new();
        let constraints = Constraints::parse(rcf, file, &mut diags);
        map_with(
            &mut design,
            top,
            "ecp5-45f-CABGA381",
            &constraints,
            &mut diags,
        );
        let text = diags.render(&sources);
        assert!(text.contains("delays at most 127 steps"), "{text}");
    }

    /// An `inout` port whose net a tri-state cell drives becomes a real
    /// bidirectional buffer: the cell's data on `dout`, its enable on the
    /// buffer's enable pin **in that pin's own sense**, and the port's net
    /// re-driven from `din` so the design reads the pin back.
    ///
    /// The sense is the part worth a test. A `TRELLIS_IO`'s `T` and an
    /// `IOBUF`'s `T` are *tristates* — a one releases the pad — where an
    /// `SB_IO`'s `OUTPUT_ENABLE` is an *output enable* and a one drives it.
    /// The `.dev` files say which with `oen=` or `oe=`, and this asserts
    /// that the same source produces opposite pin polarities on the two
    /// families. Getting it backwards is a bus that drives when it should
    /// listen, and nothing structural notices: the pin is connected either
    /// way.
    #[test]
    fn an_inout_port_with_a_tristate_driver_becomes_a_bidirectional_buffer() {
        for (device, primitive, enable, inverted) in [
            ("ecp5-12f-CABGA256", "TRELLIS_IO", "T", true),
            ("ice40-hx1k-tq144", "SB_IO", "OUTPUT_ENABLE", false),
        ] {
            let (sources, span) = span();
            let mut b = ModuleBuilder::new("top", span);
            let data = b.input("data", Type::bits(2));
            let oe = b.input("oe", Type::bit());
            let bus = b.inout("bus", Type::bits(2));
            let seen = b.output("seen", Type::bits(2));
            let data_e = b.net(data);
            let oe_e = b.net(oe);
            b.cell(
                "tri",
                CellKind::Tristate,
                vec![(Name::new("a"), data_e), (Name::new("en"), oe_e)],
                vec![(Name::new("y"), bus)],
            );
            let bus_e = b.net(bus);
            b.assign(seen, bus_e);
            let mut design = Design::new();
            let top = design.add_module(b.finish());
            design.top = Some(top);

            let mut diags = Diagnostics::new();
            let constraints = Constraints::default();
            let report = map_with(&mut design, top, device, &constraints, &mut diags);
            let _ = &sources;
            assert!(!diags.has_errors(), "{device}: {}", diags.render(&sources));
            // No warning: this is a bidirectional pad and not a port that
            // had to be approximated by an output.
            assert!(
                diags.render(&sources).is_empty(),
                "{device}: {}",
                diags.render(&sources)
            );
            assert!(
                report.io_buffers.iter().any(|i| i.port == "bus"),
                "{device}"
            );

            // The tri-state cell is gone: `din` drives the port's net now,
            // and a net cannot have two drivers.
            let module = design.module(top);
            assert!(
                module
                    .cells
                    .iter()
                    .all(|(_, c)| c.kind != CellKind::Tristate),
                "{device}: the tri-state cell is still there"
            );
            assert_eq!(
                cells_named(&design, top, primitive),
                2 + 1 + 2 + 2,
                "{device}"
            );
            assert!(
                validate(&design).is_empty(),
                "{device}: {:?}",
                validate(&design)
            );

            // Bit 0's buffer: every one of the four pins wired, and the
            // enable driven by a net rather than by a constant.
            let module = design.module(top);
            let cell = module.cell_by_name("bus$io0").unwrap();
            let cell = &module.cells[cell];
            for port in ["I", "O", "B", "T"]
                .iter()
                .filter(|_| primitive == "TRELLIS_IO")
            {
                assert!(
                    cell.inputs.iter().any(|(p, _)| p.as_str() == *port)
                        || cell.outputs.iter().any(|(p, _)| p.as_str() == *port),
                    "{device}: no `{port}`"
                );
            }
            let (_, driven) = cell
                .inputs
                .iter()
                .find(|(p, _)| p.as_str() == enable)
                .unwrap_or_else(|| panic!("{device}: no `{enable}` pin"));
            // `bus$oe` is the net the pass names the enable, and it carries
            // `oe` or `!oe` depending on the pin's sense.
            let net = module
                .net_by_name("bus$oe")
                .unwrap_or_else(|| panic!("{device}: no enable net"));
            assert_eq!(
                module.expr(*driven).as_net(),
                Some(net),
                "{device}: the enable pin is not the named enable net"
            );
            let assign = module
                .assigns
                .iter()
                .find(|a| matches!(a.target, Lvalue::Net(n) if n == net))
                .unwrap_or_else(|| panic!("{device}: the enable net is not assigned"));
            let inverts = matches!(
                module.expr(assign.value).kind,
                ExprKind::Unary {
                    op: UnaryOp::LogicNot | UnaryOp::Not,
                    ..
                }
            );
            assert_eq!(
                inverts,
                inverted,
                "{device}: `{enable}` is {}inverted and should be {}inverted",
                if inverts { "" } else { "not " },
                if inverted { "" } else { "not " }
            );

            // And the port's net is driven from the buffers' `din`.
            let core = module.net_by_name("bus").expect("the core net");
            assert!(
                module
                    .assigns
                    .iter()
                    .any(|a| matches!(a.target, Lvalue::Net(n) if n == core)),
                "{device}: nothing drives the port's net, so the pin is not read back"
            );
        }
    }

    /// An `output` port a tri-state drives becomes Xilinx's `OBUFT` — the
    /// family's separate tristate output — with the enable inverted for its
    /// `T` and the tri-state cell taken over; on a family whose one buffer
    /// already has an enable nothing about such a port changes.
    ///
    /// What this catches: the port falling back to a plain `OBUF` (which
    /// used to leave the `$tristate` cell behind for the netlist check to
    /// refuse as "a generic cell, not a primitive"), the enable reaching
    /// `T` the wrong way round, and the takeover leaking into ECP5, whose
    /// behaviour for this shape is not what this change is about. It
    /// cannot catch that `T` is the right way round on silicon; see
    /// `tests/fpga_xray_tristate.rs`.
    #[test]
    fn a_tristated_output_becomes_an_obuft_where_the_family_has_one() {
        for (device, takes_over) in [("xc7a35t-cpg236", true), ("ecp5-12f-CABGA256", false)] {
            let (sources, span) = span();
            let mut b = ModuleBuilder::new("top", span);
            let data = b.input("data", Type::bit());
            let en = b.input("en", Type::bit());
            let pin = b.output("pin", Type::bit());
            let data_e = b.net(data);
            let en_e = b.net(en);
            b.cell(
                "tri",
                CellKind::Tristate,
                vec![(Name::new("a"), data_e), (Name::new("en"), en_e)],
                vec![(Name::new("y"), pin)],
            );
            let mut design = Design::new();
            let top = design.add_module(b.finish());
            design.top = Some(top);

            let mut diags = Diagnostics::new();
            let constraints = Constraints::default();
            let report = map_with(&mut design, top, device, &constraints, &mut diags);
            let _ = &sources;
            let module = design.module(top);
            let tristates = module
                .cells
                .iter()
                .filter(|(_, c)| c.kind == CellKind::Tristate)
                .count();
            if !takes_over {
                assert_eq!(tristates, 1, "{device}: the tri-state was taken over");
                continue;
            }
            assert!(!diags.has_errors(), "{device}: {}", diags.render(&sources));
            assert_eq!(tristates, 0, "{device}: the tri-state cell is still there");
            let mapping = report.io_buffers.iter().find(|i| i.port == "pin").unwrap();
            assert_eq!(mapping.primitive, "OBUFT");
            assert_eq!(cells_named(&design, top, "OBUFT"), 1);
            assert_eq!(cells_named(&design, top, "OBUF"), 0);

            let module = design.module(top);
            let cell = &module.cells[module.cell_by_name("pin$io0").unwrap()];
            let (_, driven) = cell
                .inputs
                .iter()
                .find(|(p, _)| p.as_str() == "T")
                .expect("the OBUFT's T is connected");
            let net = module.net_by_name("pin$oe").expect("the enable net");
            assert_eq!(module.expr(*driven).as_net(), Some(net));
            let assign = module
                .assigns
                .iter()
                .find(|a| matches!(a.target, Lvalue::Net(n) if n == net))
                .expect("the enable net is assigned");
            assert!(
                matches!(
                    module.expr(assign.value).kind,
                    ExprKind::Unary {
                        op: UnaryOp::LogicNot | UnaryOp::Not,
                        ..
                    }
                ),
                "`T` releases on a one, so the enable must reach it inverted"
            );
        }
    }

    /// An `inout` port with no tri-state driver is still buffered as an
    /// output, with a warning — and its enable is the constant that makes
    /// the pad **drive**, which is a zero on a tristate pin and a one on an
    /// output-enable pin.
    ///
    /// Writing the same constant for both is the bug the two roles exist to
    /// make impossible: before they were split, every family said `oe` and
    /// two of the four meant `oen`, so this port got a permanently released
    /// pad on Xilinx and Lattice while the warning said the enable was
    /// "tied active".
    #[test]
    fn an_inout_port_with_no_tristate_driver_is_told_to_drive() {
        for (device, enable, drives) in [
            ("ecp5-12f-CABGA256", "T", false),
            ("ice40-hx1k-tq144", "OUTPUT_ENABLE", true),
        ] {
            let (sources, span) = span();
            let mut b = ModuleBuilder::new("top", span);
            let data = b.input("data", Type::bit());
            let bus = b.inout("bus", Type::bit());
            let data_e = b.net(data);
            b.assign(bus, data_e);
            let mut design = Design::new();
            let top = design.add_module(b.finish());
            design.top = Some(top);

            let mut diags = Diagnostics::new();
            let constraints = Constraints::default();
            let _ = map_with(&mut design, top, device, &constraints, &mut diags);
            let text = diags.render(&sources);
            assert!(
                text.contains("gets an output-only buffer"),
                "{device}: {text}"
            );
            let module = design.module(top);
            let cell = module.cell_by_name("bus$io0").unwrap();
            let cell = &module.cells[cell];
            let (_, driven) = cell
                .inputs
                .iter()
                .find(|(p, _)| p.as_str() == enable)
                .unwrap_or_else(|| panic!("{device}: no `{enable}` pin"));
            let value = module.expr(*driven).as_const().cloned();
            assert_eq!(
                value,
                Some(if drives {
                    crate::logic::Logic::ones(1)
                } else {
                    crate::logic::Logic::zero(1)
                }),
                "{device}: `{enable}` does not hold the pad driving"
            );
        }
    }

    /// An `inout` port whose bits each have their own driver: bit 0 one
    /// bit of a tri-state's output, through an assignment, as a Verilog
    /// `assign d[i] = c ? v : 1'bz` in a `generate` loop leaves it, and
    /// bit 1 driven by nothing, as NewAE's Husky leaves `target_MISO`.
    /// Each bit's buffer gets its own enable, the bit nothing drives is an
    /// input (its `T` holds the pad off), the tri-state's own net reads
    /// the pin back, and no warning is given.
    ///
    /// What this catches: the port falling back to an output-only buffer
    /// (the warning, and on the undriven bit a read of a net nothing
    /// drives), one enable shared by both bits, and the tri-state's net
    /// left without a driver once its cell is gone. It cannot catch `T`'s
    /// sense on silicon; `tests/fpga_xray_tristate.rs` is about that.
    #[test]
    fn an_inout_port_takes_its_drivers_bit_by_bit() {
        let (sources, span) = span();
        let mut b = ModuleBuilder::new("top", span);
        let data = b.input("data", Type::bit());
        let oe = b.input("oe", Type::bit());
        let bus = b.inout("bus", Type::bits(2));
        let seen = b.output("seen", Type::bits(2));
        let back = b.output("back", Type::bit());
        let t = b.add_net("t", Type::bit());
        let (data_e, oe_e) = (b.net(data), b.net(oe));
        b.cell(
            "tri",
            CellKind::Tristate,
            vec![(Name::new("a"), data_e), (Name::new("en"), oe_e)],
            vec![(Name::new("y"), t)],
        );
        let t_e = b.net(t);
        b.assign(
            Lvalue::Slice {
                net: bus,
                hi: 0,
                lo: 0,
            },
            t_e,
        );
        let bus_e = b.net(bus);
        b.assign(seen, bus_e);
        let t_read = b.net(t);
        b.assign(back, t_read);
        let mut design = Design::new();
        let top = design.add_module(b.finish());
        design.top = Some(top);

        let mut diags = Diagnostics::new();
        let constraints = Constraints::default();
        let _ = map_with(&mut design, top, "xc7a35t-ftg256", &constraints, &mut diags);
        let text = diags.render(&sources);
        assert!(!diags.has_errors(), "{text}");
        assert!(!text.contains("output-only"), "{text}");
        let module = design.module(top);
        assert!(
            module
                .cells
                .iter()
                .all(|(_, c)| c.kind != CellKind::Tristate),
            "the tri-state cell is still there"
        );
        // Two buffers, two different enables.
        let enable_of = |name: &str| {
            let cell = &module.cells[module.cell_by_name(name).unwrap()];
            let (_, e) = cell.inputs.iter().find(|(p, _)| p.as_str() == "T").unwrap();
            *e
        };
        let (t0, t1) = (enable_of("bus$io0"), enable_of("bus$io1"));
        assert_ne!(module.expr(t0).as_net(), module.expr(t1).as_net());
        // The undriven bit's enable is "never": `T` is active low, so the
        // net carries the inverse of a constant zero.
        let t1_net = module.expr(t1).as_net().expect("an enable net");
        let assign = module
            .assigns
            .iter()
            .find(|a| matches!(a.target, Lvalue::Net(n) if n == t1_net))
            .expect("the enable net is assigned");
        let ExprKind::Unary { expr: inner, .. } = module.expr(assign.value).kind else {
            panic!("`T` is not the inverse of the enable");
        };
        assert_eq!(
            module.expr(inner).as_const(),
            Some(&crate::logic::Logic::zero(1))
        );
        // The tri-state's net reads the pin back.
        assert!(
            module
                .assigns
                .iter()
                .any(|a| matches!(a.target, Lvalue::Net(n) if n == t)),
            "nothing drives the tri-state's net now"
        );
        assert!(validate(&design).is_empty(), "{:?}", validate(&design));
    }

    /// A tri-stated `output` that a submodule drives and the design reads:
    /// flattening leaves `port = inner` and the tri-state on `inner`, as
    /// NewAE's Husky does with `target_hs2`, which `reg_la` reads. The port
    /// becomes an `OBUFT`, the tri-state goes, the inner net reads the
    /// port's, and the port's net carries what is driven, so the reader is
    /// not left on a net nothing drives.
    ///
    /// What this catches: the assignment not being followed (a `$tristate`
    /// left for the netlist check to refuse), and the port's net going
    /// undriven once the cell is taken over. It cannot catch `T`'s sense on
    /// silicon.
    #[test]
    fn a_tristated_output_behind_an_assignment_is_followed_and_still_read() {
        let (sources, span) = span();
        let mut b = ModuleBuilder::new("top", span);
        let data = b.input("data", Type::bit());
        let oe = b.input("oe", Type::bit());
        let hs2 = b.output("hs2", Type::bit());
        let seen = b.output("seen", Type::bit());
        let inner = b.add_net("inner", Type::bit());
        let (data_e, oe_e) = (b.net(data), b.net(oe));
        b.cell(
            "tri",
            CellKind::Tristate,
            vec![(Name::new("a"), data_e), (Name::new("en"), oe_e)],
            vec![(Name::new("y"), inner)],
        );
        let inner_e = b.net(inner);
        b.assign(hs2, inner_e);
        let hs2_e = b.net(hs2);
        b.assign(seen, hs2_e);
        let mut design = Design::new();
        let top = design.add_module(b.finish());
        design.top = Some(top);

        let mut diags = Diagnostics::new();
        let constraints = Constraints::default();
        let _ = map_with(&mut design, top, "xc7a35t-ftg256", &constraints, &mut diags);
        let text = diags.render(&sources);
        assert!(!diags.has_errors(), "{text}");
        assert_eq!(cells_named(&design, top, "OBUFT"), 1, "{text}");
        let module = design.module(top);
        assert!(
            module
                .cells
                .iter()
                .all(|(_, c)| c.kind != CellKind::Tristate),
            "the tri-state cell is still there"
        );
        let driven = |net: NetId| {
            module
                .assigns
                .iter()
                .any(|a| matches!(a.target, Lvalue::Net(n) if n == net))
        };
        assert!(driven(inner), "the inner net reads nothing");
        let core = module.net_by_name("hs2").expect("the port's net");
        assert!(driven(core), "the port's net carries nothing");
        assert!(validate(&design).is_empty(), "{:?}", validate(&design));
    }

    #[test]
    fn inserts_io_buffers_with_constraints() {
        let (mut sources, span) = span();
        let mut b = ModuleBuilder::new("top", span);
        let d = b.input("d", Type::bits(2));
        let q = b.output("q", Type::bit());
        let d_e = b.net(d);
        let bit = b.slice(d_e, 0, 0);
        b.assign(q, bit);
        let mut design = Design::new();
        let top = design.add_module(b.finish());
        design.top = Some(top);

        let rcf = "set_io -io_standard LVCMOS33 -pullup yes q 99\n";
        let file = sources.add("top.rcf", rcf).unwrap();
        let mut diags = Diagnostics::new();
        let constraints = Constraints::parse(rcf, file, &mut diags);
        let report = map_with(
            &mut design,
            top,
            "ice40-hx1k-tq144",
            &constraints,
            &mut diags,
        );
        let _ = &sources;
        assert!(!diags.has_errors());
        assert_eq!(cells_named(&design, top, "SB_IO"), 3);
        let module = design.module(top);
        // The port now points at the pad net, and the core net is driven
        // by the buffers.
        assert_eq!(module.port("d").map(|p| p.net), module.net_by_name("d$pad"));
        assert!(
            validate(&design).is_empty(),
            "{:?}",
            validate(&design).len()
        );

        let item = report.io_buffers.iter().find(|i| i.port == "q").unwrap();
        assert_eq!(item.pin.as_deref(), Some("99"));
        assert_eq!(item.io_standard.as_deref(), Some("LVCMOS33"));
        let module = design.module(top);
        let cell = module.cell_by_name("q$io0").unwrap();
        let cell = &module.cells[cell];
        assert_eq!(
            cell.params.get("PIN_TYPE").and_then(AttrValue::as_int),
            Some(0b011001)
        );
        assert_eq!(
            cell.params.get("PULLUP").and_then(AttrValue::as_int),
            Some(1)
        );
        assert_eq!(
            cell.attrs.get("io_standard").and_then(AttrValue::as_str),
            Some("LVCMOS33")
        );
        let d_cell = module.cell_by_name("d$io1").unwrap();
        assert_eq!(
            module.cells[d_cell]
                .params
                .get("PIN_TYPE")
                .and_then(AttrValue::as_int),
            Some(0b000001)
        );
        assert!(
            report
                .to_text()
                .contains("q (1 bits) -> SB_IO at pin 99 as LVCMOS33")
        );
    }

    fn map_with(
        design: &mut Design,
        top: ModuleId,
        device: &str,
        constraints: &Constraints,
        diags: &mut Diagnostics,
    ) -> MapReport {
        map(
            design,
            top,
            target(device).unwrap(),
            constraints,
            &MapOptions::default(),
            diags,
        )
    }

    /// A design with `count` flip-flops on one clock.
    fn flops(count: u32) -> (Design, ModuleId, SourceMap) {
        let (map, span) = span();
        let mut b = ModuleBuilder::new("top", span);
        let clk = b.input("clk", Type::bit());
        let d = b.input("d", Type::bit());
        let (clk_e, d_e) = (b.net(clk), b.net(d));
        for i in 0..count {
            let q = b.add_net(format!("q{i}"), Type::bit());
            b.cell(
                format!("ff{i}"),
                CellKind::Dff {
                    clk_pos: true,
                    has_enable: false,
                    reset: Some(Reset {
                        asynchronous: false,
                        active_high: true,
                        value: Const::zero(1),
                    }),
                },
                vec![
                    (Name::new("clk"), clk_e),
                    (Name::new("d"), d_e),
                    (Name::new("rst"), d_e),
                ],
                vec![(Name::new("q"), q)],
            );
        }
        let mut design = Design::new();
        let top = design.add_module(b.finish());
        design.top = Some(top);
        (design, top, map)
    }

    /// A design with an input clock `clk` and one flip-flop on each of
    /// `generated`, internal nets that nothing drives.
    fn generated_clocks(generated: &[&str]) -> (Design, ModuleId, SourceMap) {
        let (map, span) = span();
        let mut b = ModuleBuilder::new("top", span);
        let _clk = b.input("clk", Type::bit());
        let d = b.input("d", Type::bit());
        let d_e = b.net(d);
        for (i, name) in generated.iter().enumerate() {
            let net = b.add_net(*name, Type::bit());
            let net_e = b.net(net);
            let q = b.add_net(format!("q{i}"), Type::bit());
            b.cell(
                format!("ff{i}"),
                CellKind::Dff {
                    clk_pos: true,
                    has_enable: false,
                    reset: None,
                },
                vec![(Name::new("clk"), net_e), (Name::new("d"), d_e)],
                vec![(Name::new("q"), q)],
            );
        }
        let mut design = Design::new();
        let top = design.add_module(b.finish());
        design.top = Some(top);
        (design, top, map)
    }

    /// Clock constraints, each `(net, MHz)`.
    fn clocks(clocks: &[(&str, f64)]) -> Constraints {
        let (_map, span) = span();
        let mut constraints = Constraints::new();
        for (net, mhz) in clocks {
            constraints
                .clocks
                .push(super::super::constraints::ClockDef {
                    name: (*net).to_owned(),
                    net: (*net).to_owned(),
                    period_ns: 1000.0 / mhz,
                    high_ns: None,
                    span,
                    origin: super::super::constraints::Origin::File,
                });
        }
        constraints
    }

    fn pll_options() -> MapOptions {
        MapOptions {
            insert_io_buffers: false,
            insert_clock_buffers: false,
            ..MapOptions::default()
        }
    }

    #[test]
    fn a_clock_constraint_on_an_undriven_net_instantiates_a_pll() {
        let (mut design, top, _map) = generated_clocks(&["sys"]);
        let constraints = clocks(&[("clk", 12.0), ("sys", 48.0)]);
        let mut diags = Diagnostics::new();
        let report = map(
            &mut design,
            top,
            target("ice40-hx1k-tq144").unwrap(),
            &constraints,
            &pll_options(),
            &mut diags,
        );
        assert_eq!(diags.len(), 0, "{:?}", diags.iter().next());
        let pll = &report.plls[0];
        assert_eq!(pll.net, "sys");
        assert_eq!(pll.source, "clk");
        assert_eq!(pll.primitive, "SB_PLL40_CORE");
        assert_eq!(pll.achieved_hz, 48_000_000);
        assert_eq!(pll.error_ppm(), 0.0);
        assert_eq!(cells_named(&design, top, "SB_PLL40_CORE"), 1);
        assert!(report.to_text().contains("sys -> SB_PLL40_CORE from clk"));
        assert!(!validate(&design).has_errors());
    }

    /// Like [`generated_clocks`], but in reticle's `$pad` IO model, where a
    /// port and its net carry different names (`port clk in %clk$pad`). The
    /// source clock `clk` is thus a port whose net is `clk$pad`.
    fn generated_clocks_pad(generated: &[&str]) -> (Design, ModuleId, SourceMap) {
        let (map, span) = span();
        let mut b = ModuleBuilder::new("top", span);
        let clk_pad = b.add_net("clk$pad", Type::bit());
        b.add_port("clk", PortDir::In, clk_pad);
        let d_pad = b.add_net("d$pad", Type::bit());
        b.add_port("d", PortDir::In, d_pad);
        let d_e = b.net(d_pad);
        for (i, name) in generated.iter().enumerate() {
            let net = b.add_net(*name, Type::bit());
            let net_e = b.net(net);
            let q = b.add_net(format!("q{i}"), Type::bit());
            b.cell(
                format!("ff{i}"),
                CellKind::Dff {
                    clk_pos: true,
                    has_enable: false,
                    reset: None,
                },
                vec![(Name::new("clk"), net_e), (Name::new("d"), d_e)],
                vec![(Name::new("q"), q)],
            );
        }
        let mut design = Design::new();
        let top = design.add_module(b.finish());
        design.top = Some(top);
        (design, top, map)
    }

    #[test]
    fn a_pad_model_source_clock_is_found_by_port_or_net_name() {
        // Root cause: in the `$pad` IO model (`port clk in %clk$pad`) the
        // source clock's port name (`clk`) and net name (`clk$pad`) differ.
        // A reference written on the port (`create_clock clk`) arrives as a
        // name `net_by_name` cannot find; one written on the port's net
        // (`clock_mhz` on `clk$pad`) arrives as a name `module.port` cannot
        // find. Both must resolve to the same input and build the PLL that
        // makes the requested clock. Before the `port_of_net`/`net_of_port`
        // resolution this reported `no clock is constrained on an input
        // port to generate it from` (F0303) and built nothing, for every
        // frequency request in this model. Would catch either half of the
        // resolution being dropped; would not catch a wrong divider, which
        // the solver's own tests pin.
        for source in ["clk", "clk$pad"] {
            let (mut design, top, sources) = generated_clocks_pad(&["sys"]);
            let mut diags = Diagnostics::new();
            let report = map(
                &mut design,
                top,
                target("ice40-hx1k-tq144").unwrap(),
                &clocks(&[(source, 12.0), ("sys", 48.0)]),
                &pll_options(),
                &mut diags,
            );
            assert_eq!(
                diags.len(),
                0,
                "source `{source}`: {}",
                diags.render(&sources)
            );
            assert_eq!(report.plls.len(), 1, "source `{source}`");
            let pll = &report.plls[0];
            assert_eq!(pll.net, "sys", "source `{source}`");
            assert_eq!(pll.source, source);
            assert_eq!(pll.achieved_hz, 48_000_000, "source `{source}`");
            assert_eq!(cells_named(&design, top, "SB_PLL40_CORE"), 1);
            assert!(!validate(&design).has_errors(), "source `{source}`");
        }
    }

    #[test]
    fn a_driven_clock_is_described_not_generated() {
        // `sys` is driven here, by an assignment from `clk`: the
        // constraint describes a clock that exists, so no PLL.
        let (mut design, top, _map) = generated_clocks(&["sys"]);
        let module = design.module_mut(top);
        let span = module.span;
        let (clk, sys) = (
            module.net_by_name("clk").unwrap(),
            module.net_by_name("sys").unwrap(),
        );
        let value = net_expr(module, clk, span);
        add_assign(module, sys, value, span);
        let constraints = clocks(&[("clk", 12.0), ("sys", 48.0)]);
        let mut diags = Diagnostics::new();
        let report = map(
            &mut design,
            top,
            target("ice40-hx1k-tq144").unwrap(),
            &constraints,
            &pll_options(),
            &mut diags,
        );
        assert!(report.plls.is_empty());
        assert_eq!(diags.len(), 0);
    }

    #[test]
    fn a_pll_that_cannot_be_built_is_reported() {
        // No input clock to generate it from.
        let (mut design, top, sources) = generated_clocks(&["sys"]);
        let mut diags = Diagnostics::new();
        let report = map(
            &mut design,
            top,
            target("ice40-hx1k-tq144").unwrap(),
            &clocks(&[("sys", 48.0)]),
            &pll_options(),
            &mut diags,
        );
        assert!(report.plls.is_empty());
        let text = diags.render(&sources);
        assert!(
            text.contains("no clock is constrained on an input port"),
            "{text}"
        );
        assert!(text.contains(NO_PLL), "{text}");

        // A device that describes no PLL.
        let (mut design, top, sources) = generated_clocks(&["sys"]);
        let mut diags = Diagnostics::new();
        map(
            &mut design,
            top,
            target("generic").unwrap(),
            &clocks(&[("clk", 12.0), ("sys", 48.0)]),
            &pll_options(),
            &mut diags,
        );
        let text = diags.render(&sources);
        assert!(text.contains("describes no PLL"), "{text}");

        // An HX1K has one PLL, so the second generated clock is refused.
        let (mut design, top, sources) = generated_clocks(&["a", "b"]);
        let mut diags = Diagnostics::new();
        let report = map(
            &mut design,
            top,
            target("ice40-hx1k-tq144").unwrap(),
            &clocks(&[("clk", 12.0), ("a", 48.0), ("b", 36.0)]),
            &pll_options(),
            &mut diags,
        );
        assert_eq!(report.plls.len(), 1);
        let text = diags.render(&sources);
        assert!(
            text.contains("has 1 PLL(s) and they are all in use"),
            "{text}"
        );
    }

    #[test]
    fn a_pll_far_off_the_request_is_warned_about() {
        // 25 MHz to 74.25 MHz on the ECP5 comes out at 75 MHz, one per
        // cent off: built, and said out loud.
        let (mut design, top, sources) = generated_clocks(&["pix"]);
        let mut diags = Diagnostics::new();
        let report = map(
            &mut design,
            top,
            target("ecp5-45f-CABGA381").unwrap(),
            &clocks(&[("clk", 25.0), ("pix", 74.25)]),
            &pll_options(),
            &mut diags,
        );
        assert_eq!(report.plls[0].achieved_hz, 75_000_000);
        let text = diags.render(&sources);
        assert!(text.contains("the nearest `EHXPLLL` can make"), "{text}");
        // The feedback is wired from the output, as FEEDBK_PATH says.
        let module = design.module(top);
        let (_, cell) = module
            .cells
            .iter()
            .find(|(_, c)| matches!(&c.kind, CellKind::Blackbox(n) if n.as_str() == "EHXPLLL"))
            .unwrap();
        let fb = cell.input("CLKFB").unwrap();
        assert_eq!(
            module.exprs[fb].as_net(),
            module.net_by_name("pix"),
            "CLKFB is wired to CLKOP"
        );
    }

    #[test]
    fn promotes_busy_clocks_onto_a_global_buffer() {
        let options = MapOptions {
            insert_io_buffers: false,
            global_buffer_threshold: 4,
            ..MapOptions::default()
        };
        let (mut design, top, _map) = flops(6);
        let report = run(&mut design, top, "ice40-hx1k-tq144", &options);
        assert_eq!(cells_named(&design, top, "SB_GB"), 1);
        let item = &report.clocks[0];
        assert_eq!(item.fanout, 6);
        assert_eq!(item.primitive.as_deref(), Some("SB_GB"));
        // Every flip-flop now reads the buffered net.
        let module = design.module(top);
        let buffered = module.net_by_name("clk$gb").unwrap();
        for (_, cell) in module.cells.iter() {
            if matches!(cell.kind, CellKind::Dff { .. }) {
                let clk = cell.input("clk").unwrap();
                assert_eq!(module.exprs[clk].as_net(), Some(buffered));
            }
        }
        assert!(report.to_text().contains("clk (6 clock pins) -> SB_GB"));

        // Below the threshold the clock stays put.
        let (mut design, top, _map) = flops(2);
        let report = run(&mut design, top, "ice40-hx1k-tq144", &options);
        assert_eq!(cells_named(&design, top, "SB_GB"), 0);
        assert_eq!(report.clocks[0].primitive, None);
        assert!(
            report.clocks[0]
                .reason
                .as_deref()
                .unwrap()
                .contains("threshold")
        );
    }

    #[test]
    fn respects_the_number_of_global_buffers() {
        // A device with a single global buffer and two busy clocks.
        let (mut sources, span) = span();
        let mut b = ModuleBuilder::new("top", span);
        let clk_a = b.input("clk_a", Type::bit());
        let clk_b = b.input("clk_b", Type::bit());
        let d = b.input("d", Type::bit());
        let d_e = b.net(d);
        for (index, clk) in [clk_a, clk_b].into_iter().enumerate() {
            let clk_e = b.net(clk);
            for i in 0..4 {
                let q = b.add_net(format!("q{index}_{i}"), Type::bit());
                b.cell(
                    format!("ff{index}_{i}"),
                    CellKind::Dff {
                        clk_pos: true,
                        has_enable: false,
                        reset: None,
                    },
                    vec![(Name::new("clk"), clk_e), (Name::new("d"), d_e)],
                    vec![(Name::new("q"), q)],
                );
            }
        }
        let mut design = Design::new();
        let top = design.add_module(b.finish());
        design.top = Some(top);

        let mut device = target("ice40-hx1k-tq144").unwrap().clone();
        device.clock_resources.global_buffers = 1;
        let _ = &mut sources;
        let mut diags = Diagnostics::new();
        let options = MapOptions {
            insert_io_buffers: false,
            global_buffer_threshold: 2,
            ..MapOptions::default()
        };
        let report = map(
            &mut design,
            top,
            &device,
            &Constraints::new(),
            &options,
            &mut diags,
        );
        assert_eq!(cells_named(&design, top, "SB_GB"), 1);
        assert_eq!(report.clocks[0].primitive.as_deref(), Some("SB_GB"));
        assert_eq!(report.clocks[1].primitive, None);
        let text = diags.render(&sources);
        assert!(text.contains("has only 1 global buffer(s)"), "{text}");
    }

    #[test]
    fn a_module_without_a_device_feature_is_left_alone() {
        let mut device = Device::new("bare", "bare");
        device.lut_size = 4;
        let (mut design, top, _map) = adder_design(8);
        let mut diags = Diagnostics::new();
        let report = map(
            &mut design,
            top,
            &device,
            &Constraints::new(),
            &MapOptions::default(),
            &mut diags,
        );
        assert!(report.carry_chains.is_empty());
        assert!(report.io_buffers.is_empty());
        assert!(
            report
                .notes
                .iter()
                .any(|n| n.contains("describes no IO buffer"))
        );
        assert!(!report.is_empty());
        assert!(MapReport::default().is_empty());
    }

    #[test]
    fn options_switch_every_step_off() {
        let options = MapOptions {
            infer_block_ram: false,
            infer_dsp: false,
            insert_io_buffers: false,
            insert_clock_buffers: false,
            map_carry: false,
            ..MapOptions::default()
        };
        let (mut design, top, _map) = memory_design(8, 512);
        let report = run(&mut design, top, "ice40-hx1k-tq144", &options);
        assert!(report.is_empty());
        assert_eq!(design.module(top).memories.len(), 1);
    }

    #[test]
    fn processes_are_not_disturbed() {
        // A module still in process form keeps its process; only the ports
        // gain buffers.
        let (sources, span) = span();
        let mut b = ModuleBuilder::new("top", span);
        let clk = b.input("clk", Type::bit());
        let q = b.output_reg("q", Type::bit());
        let one = b.const_bit(true);
        let mut p = b.process(None, ProcessKind::posedge(clk));
        p.nonblocking(q, one);
        b.end_process(p);
        let mut design = Design::new();
        let top = design.add_module(b.finish());
        design.top = Some(top);
        let mut diags = Diagnostics::new();
        let report = map_with(
            &mut design,
            top,
            "ice40-hx1k-tq144",
            &Constraints::new(),
            &mut diags,
        );
        assert_eq!(design.module(top).processes.len(), 1);
        assert_eq!(report.io_buffers.len(), 2);
        let _ = sources;
    }

    #[test]
    fn helpers_do_their_arithmetic() {
        assert_eq!(addr_bits(0), 0);
        assert_eq!(addr_bits(1), 0);
        assert_eq!(addr_bits(2), 1);
        assert_eq!(addr_bits(256), 8);
        assert_eq!(addr_bits(257), 9);
        assert_eq!(div_ceil_u32(7, 4), 2);
        assert_eq!(div_ceil_u32(8, 4), 2);
    }

    /// **`vivado_lane_columns` is Vivado's arrangement of byte lanes**, one
    /// case per rule, as its netlists of the `bw_` designs of
    /// `testdata/fpga/vivado/memarr/` have them: each column as `(RAMB36E1,
    /// width, simple dual port, lo, hi)` of the memory's bits, and where a
    /// lane's bits go. Would catch a lane split over two blocks where a
    /// block holds whole lanes (`bw_sdp_4096x16_b8` as `sdp_4096x16`'s 9 and
    /// 7), the ninth byte of 72 put beside rather than in a `RAMB18E1`, a
    /// ninth bit on a data pin rather than its lane's parity pin, and a deep
    /// memory's lanes not each arranged alone. The tiles and the simulation
    /// of `tests/fpga_xray_memarr_vivado.rs` hold the rest.
    #[test]
    fn vivado_arranges_byte_lanes_as_its_netlists_say() {
        type Col = (bool, u32, bool, u32, u32);
        let cols = |width: u32, depth: u64, sdp: bool, lane: u32| -> Vec<Col> {
            vivado_lane_columns(width, depth, sdp, lane)
                .0
                .iter()
                .map(|(c, _)| (c.big, c.width, c.sdp, c.lo, c.hi))
                .collect()
        };
        // `bw_sdp_1024x32_b8`: one block 36 wide, as `sdp_1024x32`.
        assert_eq!(cols(32, 1024, true, 8), vec![(true, 36, false, 0, 31)]);
        // `bw_sdp_4096x16_b8`: a byte a block, 9 wide each.
        assert_eq!(
            cols(16, 4096, true, 8),
            vec![(true, 9, false, 0, 7), (true, 9, false, 8, 15)]
        );
        // `bw_sdp_2048x24_b8`: two bytes in 18 and the third in a `RAMB18E1`.
        assert_eq!(
            cols(24, 2048, true, 8),
            vec![(true, 18, false, 0, 15), (false, 9, false, 16, 23)]
        );
        // `bw_sdp_1024x72_b8`: four bytes a `RAMB36E1`, the ninth a `RAMB18E1`.
        assert_eq!(
            cols(72, 1024, true, 8),
            vec![
                (true, 36, false, 0, 31),
                (true, 36, false, 32, 63),
                (false, 18, false, 64, 71)
            ]
        );
        // `bw_sdp_512x64_b8` and `bw_sdp_512x16_b8`: simple dual port 72,
        // and what fits 18 bits a `RAMB18E1` in true dual port.
        assert_eq!(cols(64, 512, true, 8), vec![(true, 72, true, 0, 63)]);
        assert_eq!(cols(16, 512, true, 8), vec![(false, 18, false, 0, 15)]);
        // `bw_sdp_16384x16_b8`: each lane four blocks of 2 bits.
        let deep = cols(16, 16384, true, 8);
        assert_eq!(deep.len(), 8);
        assert_eq!(deep[3], (true, 2, false, 6, 7));
        assert_eq!(deep[4], (true, 2, false, 8, 9));
        // Lanes of nine: bit 8 of each on the parity pin its enable covers,
        // after the data pins (`bw_sdp_1024x36_b9`'s `DIPADIP[k]`), and in a
        // simple dual port of 72 after its 64 (`bw_sdp_512x72_b9`).
        let (plan, _) = vivado_lane_columns(36, 1024, true, 9);
        let pins = &plan[0].1;
        assert_eq!(&pins[..9], &[0, 1, 2, 3, 4, 5, 6, 7, 32]);
        assert_eq!(&pins[27..], &[24, 25, 26, 27, 28, 29, 30, 31, 35]);
        let (plan, _) = vivado_lane_columns(72, 512, true, 9);
        assert_eq!(plan[0].1[17], 65);
        assert_eq!(plan[0].1[71], 71);
        // A lane of eight in a column of 18 leaves the parity pins alone.
        let (plan, _) = vivado_lane_columns(24, 2048, true, 8);
        assert_eq!(plan[0].1, (0..16).collect::<Vec<u32>>());
        assert_eq!(plan[1].1, (0..8).collect::<Vec<u32>>());
    }

    /// **`vivado_columns` is Vivado's arrangement**, one case per rule, as
    /// Vivado's own netlists of `testdata/fpga/vivado/memarr/` have them
    /// (`vivado.txt`'s `params`): each column as `(RAMB36E1, width, depth,
    /// simple dual port, bits held)`, and the rows stacked. Would catch a
    /// depth stacked rather than covered, a `RAMB18E1` not put beside for
    /// what the `RAMB36E1`s leave or put where a `RAMB36E1` is needed, a
    /// width with parity not filled, simple dual port taken where the ports
    /// do not allow it or for what fits 18 bits, and the cascade's depth.
    #[test]
    fn vivado_arranges_a_memory_as_its_netlists_say() {
        type Col = (bool, u32, u32, bool, u32);
        let big = |w: u32, d: u32, bits: u32| -> Col { (true, w, d, false, bits) };
        let small = |w: u32, d: u32, bits: u32| -> Col { (false, w, d, false, bits) };
        let cases: Vec<(u32, u64, bool, Vec<Col>, u32)> = vec![
            // `sdp_16384x18`, `qor/analyser_fifo`'s memory.
            (18, 16384, true, vec![big(2, 16384, 2); 9], 1),
            (
                9,
                16384,
                true,
                [vec![big(2, 16384, 2); 4], vec![small(1, 16384, 1)]].concat(),
                1,
            ),
            (
                40,
                1024,
                true,
                vec![big(36, 1024, 36), small(18, 1024, 4)],
                1,
            ),
            (
                24,
                2048,
                true,
                vec![big(18, 2048, 18), small(9, 2048, 6)],
                1,
            ),
            (16, 4096, true, vec![big(9, 4096, 9), big(9, 4096, 7)], 1),
            (
                9,
                8192,
                true,
                vec![big(4, 8192, 4), big(4, 8192, 4), small(2, 8192, 1)],
                1,
            ),
            (12, 3000, true, vec![big(9, 4096, 9), small(4, 4096, 3)], 1),
            (20, 1024, true, vec![big(36, 1024, 20)], 1),
            (9, 1024, true, vec![small(18, 1024, 9)], 1),
            (1, 1024, true, vec![small(18, 1024, 1)], 1),
            (2, 20000, true, vec![big(1, 32768, 1); 2], 1),
            (36, 512, true, vec![(false, 36, 512, true, 36)], 1),
            (32, 32, true, vec![(false, 36, 512, true, 32)], 1),
            (64, 512, true, vec![(true, 72, 512, true, 64)], 1),
            (18, 512, true, vec![small(18, 1024, 18)], 1),
            // Read only, or a single port: no simple dual port.
            (36, 512, false, vec![big(36, 1024, 36)], 1),
            // Deeper than 32,768: a cascaded pair a bit, rows of pairs deeper
            // than 65,536 (`sdp_40000x1`, `sdp_65536x4`, `sdp_131072x1`).
            (1, 40000, true, vec![big(1, 32768, 1)], 1),
            (1, 65536, true, vec![big(1, 32768, 1)], 1),
            (4, 65536, true, vec![big(1, 32768, 1); 4], 1),
            (1, 131072, true, vec![big(1, 32768, 1)], 2),
        ];
        for (width, depth, sdp, want, deep) in cases {
            let (columns, rows) = vivado_columns(width, depth, sdp);
            let got: Vec<Col> = columns
                .iter()
                .map(|c| (c.big, c.width, c.depth, c.sdp, c.hi - c.lo + 1))
                .collect();
            assert_eq!(got, want, "{depth}x{width}");
            assert_eq!(rows, deep, "{depth}x{width}");
            // The columns hold every bit once, low bits first.
            let mut next = 0;
            for c in &columns {
                assert_eq!(c.lo, next, "{depth}x{width}");
                next = c.hi + 1;
            }
            assert_eq!(next, width, "{depth}x{width}");
            // A cascade is a pair of blocks of 32,768 a bit, and only there.
            for c in &columns {
                assert_eq!(c.cascade, depth > 32768, "{depth}x{width}");
            }
        }
    }

    /// **A single port Vivado splits over both ports of a block, and how**
    /// (`vivado_split_port`), one case per measured design: 19 to 36 bits of
    /// up to 512 words on a `RAMB18E1`'s 18 a side, 37 to 72 on a `RAMB36E1`'s
    /// 36, two or four byte lanes a side; and none for what one port holds, a
    /// deeper memory, or what was not measured. Would catch the line moved, or
    /// a split asked for of a memory Vivado does not split.
    #[test]
    fn vivado_splits_a_single_port_as_its_netlists_say() {
        for (width, depth, lane, want) in [
            (32, 32, None, Some(18)),
            (24, 256, None, Some(18)),
            (36, 512, None, Some(18)),
            (64, 512, None, Some(36)),
            (72, 512, None, Some(36)),
            (18, 512, None, None),
            (32, 1024, None, None),
            (80, 512, None, None),
            (32, 32, Some(8), Some(16)),
            (32, 512, Some(8), Some(16)),
            (16, 512, Some(8), None),
            (64, 256, Some(8), Some(32)),
        ] {
            assert_eq!(
                vivado_split_port(width, depth, lane),
                want,
                "{depth}x{width} {lane:?}"
            );
        }
    }

    /// **A single port in distributed RAM is a primitive a bit**, by depth,
    /// as Vivado's `sp_as_*` are. Would catch a depth given the wrong
    /// primitive.
    #[test]
    fn a_single_port_in_distributed_ram_is_a_bit_a_primitive() {
        for (depth, words, primitive) in [
            (16, 32, "RAM32X1S"),
            (32, 32, "RAM32X1S"),
            (33, 64, "RAM64X1S"),
            (64, 64, "RAM64X1S"),
            (128, 128, "RAM128X1S"),
            (256, 256, "RAM256X1S"),
            (512, 256, "RAM256X1S"),
            (2048, 256, "RAM256X1S"),
        ] {
            assert_eq!(
                vivado_single_lutram_words(depth),
                (words, primitive),
                "{depth}"
            );
        }
    }

    /// **Contents laid out by rule are the database's layouts**, in every
    /// mode of a 7-series block RAM that has one: `linear_contents` and
    /// `block_contents` give the same parameters bit for bit for random
    /// words, so moving Vivado's mapping to the rule changed no block
    /// without parity; and a mode with parity puts its top bits in
    /// `INITP_`, word `a`'s bit `j` at `a * parity + j`. Would catch a word's
    /// data bits counted with its parity, a depth slice's words started at
    /// the wrong place, and parity bits in `INIT_`.
    #[test]
    fn contents_by_rule_are_the_databases_layouts() {
        let device = target("xc7a100t-ftg256").unwrap();
        let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for shape in &device.block_rams {
            let params = shape.init_params.clone().unwrap();
            for (index, mode) in shape.width_modes.iter().enumerate() {
                let layout = shape.mode_layouts[index].clone();
                let (mode_width, mode_depth) = *mode;
                let width = mode_width * 2 + 1;
                let depth = u64::from(mode_depth) * 2;
                let init: Vec<Const> = (0..depth)
                    .map(|_| {
                        let low = Const::from_u64(next(), 64);
                        let high = Const::from_u64(next(), 64);
                        high.concat(&low).slice(width - 1, 0)
                    })
                    .collect();
                for (w, d) in [(0, 0), (1, 1), (2, 0)] {
                    let lo = w * mode_width;
                    let column = BramColumnPlan {
                        shape: shape.clone(),
                        mode: *mode,
                        layout: layout.clone(),
                        params: Vec::new(),
                        lo,
                        hi: (lo + mode_width - 1).min(width - 1),
                        sdp: false,
                        cascade: false,
                        pins: None,
                    };
                    let ruled = linear_contents(&init, &params, &column, mode_depth, d);
                    match &layout.init {
                        Some(words) => {
                            let laid = block_contents(&init, width, &params, words, *mode, w, d);
                            assert_eq!(ruled, laid, "{} {mode:?} w{w} d{d}", shape.name);
                        }
                        None => {
                            // Parity: bit `j` of the top bits of word `a`.
                            let parity = layout.parity;
                            let data = mode_width - parity;
                            let value = |name: &str| {
                                ruled
                                    .iter()
                                    .find(|(n, _)| n.as_str() == name)
                                    .map(|(_, v)| v.clone())
                            };
                            for a in [0u64, 1, u64::from(mode_depth) - 1] {
                                let word = &init[usize::try_from(
                                    u64::from(d) * u64::from(mode_depth) + a,
                                )
                                .unwrap()];
                                for j in 0..mode_width.min(width - lo) {
                                    let (prefix, at) = if j < data {
                                        ("INIT_", a * u64::from(data) + u64::from(j))
                                    } else {
                                        ("INITP_", a * u64::from(parity) + u64::from(j - data))
                                    };
                                    let name = format!("{prefix}{:02X}", at / 256);
                                    let Some(AttrValue::Const(v)) = value(&name) else {
                                        panic!("{} {mode:?}: no {name}", shape.name);
                                    };
                                    let bit = u32::try_from(at % 256).unwrap();
                                    assert_eq!(
                                        v.bit(bit),
                                        word.bit(lo + j),
                                        "{} {mode:?} word {a} bit {j}",
                                        shape.name
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
