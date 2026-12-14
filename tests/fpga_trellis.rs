//! Project Trellis' Lattice ECP5 database, and the `.bit` container that
//! goes with it.
//!
//! # What needs what, and what skips
//!
//! **A missing database must never fail the build**, and a test here never
//! downloads one. Two things can be missing and each skips separately,
//! with a line saying what to do about it:
//!
//! - the **database**, `reticle fetch prjtrellis-db` or `RETICLE_TRELLISDB`;
//! - the **reference bitstreams**, `RETICLE_ECP5_REF` pointing at a
//!   directory holding `analyzer.bit`, `selftest.bit` and
//!   `facedancer.bit` — the three Great Scott Gadgets build for a Cynthion
//!   r1.4 and ship in their `cynthion` Python package. They are not in
//!   this repository: they are 750 kB of somebody else's build output, and
//!   what they are for here is a cross-check, not an input.
//!
//! A database that is *present and will not open* panics rather than
//! skipping, the same way `tests/fpga_gowin.rs` and `tests/fpga_xray.rs`
//! treat theirs: a broken copy is a bug, not an absence.
//!
//! # What the reference bitstreams settle
//!
//! Two different things, and it is worth keeping them apart.
//!
//! They settle the **container**, by round-tripping: each file is read by
//! `Ecp5Stream::parse` and written back by `to_bytes` identical byte for
//! byte, which covers the metadata header, the preamble, every command,
//! the compression dictionary and the rule that picks it, all 7562
//! per-frame check words, the reversed frame order and the bit packing
//! inside a frame.
//!
//! And they settle **where a pad's bits are**, which no amount of reading
//! a database can. All six of a Cynthion's FPGA LEDs are outputs in its
//! own analyzer gateware, so the bits this crate would set to make one an
//! output can be compared, at absolute frame positions, with the bits
//! Lattice's own packer set for the same ball. That comparison is
//! `the_led_pads_are_where_this_boards_own_gateware_has_them`, and it is
//! what turns nextpnr's tile rule from something read into something
//! checked.

#![cfg(feature = "fpga")]

use std::path::Path;

// Named by the reference-bitstream comparisons as well as by the designs,
// so the gate is `verilog` and not `verilog` plus `synth`.
#[cfg(feature = "verilog")]
use reticle::fpga::arch::ConfigBit;
use reticle::fpga::ecp5::{Ecp5Stream, FrameFormat};
use reticle::fpga::trellis::{self, TrellisOptions};
use reticle::ir::memfile::FileProvider;

/// The part, as Project Trellis names it, and as the device file does.
const PART: &str = "LFE5U-12F";
#[cfg(all(feature = "verilog", feature = "synth"))]
const DEVICE: &str = "ecp5-12f-CABGA256";

/// The identifier a Cynthion's ECP5 answers, read from the part by
/// `tests/program_apollo.rs`.
const IDCODE: u32 = 0x2111_1043;

/// The shape of the LFE5U-12F's configuration memory, as `devices.json`
/// gives it. Written out here so a reader of a `.bit` does not need the
/// database; the test below checks the two agree.
const FRAMES: u32 = 7562;
const BITS_PER_FRAME: u32 = 592;

/// The USER button's ball, from Great Scott Gadgets' own platform file.
/// Unlike the LEDs it is on the **right** edge of the die, in bank 3.
const BUTTON: &str = "M14";

/// The six FPGA LEDs of a Cynthion r1.4, in the order the platform file
/// lists them, so index 0 is the one silkscreened `0`.
const LEDS: [(u32, &str); 6] = [
    (0, "E13"),
    (1, "C13"),
    (2, "B14"),
    (3, "A15"),
    (4, "D12"),
    (5, "C11"),
];

/// A [`FileProvider`] over a directory.
struct Disk(String);

impl FileProvider for Disk {
    fn read_file(&self, path: &str) -> Option<String> {
        std::fs::read_to_string(Path::new(&self.0).join(path)).ok()
    }
}

/// Where `reticle fetch <name>` puts the pinned copy, if it is there.
///
/// The name and version are spelled out because a test cannot see the
/// binary's `datadir` module; a unit test there checks that this file
/// asks for the version it pins.
fn fetched(name: &str, version: &str, probe: &str) -> Option<String> {
    let var = |v| std::env::var(v).ok().filter(|s: &String| !s.is_empty());
    let root = var("XDG_CACHE_HOME")
        .or_else(|| var("LOCALAPPDATA").filter(|_| cfg!(windows)))
        .map(|d| format!("{d}/reticle"))
        .or_else(|| var("HOME").map(|h| format!("{h}/.cache/reticle")))?;
    let dir = format!("{root}/{name}/{version}");
    Path::new(&format!("{dir}/{probe}"))
        .is_file()
        .then_some(dir)
}

/// The database directory, or `None` with a line saying what is missing.
fn chipdb() -> Option<String> {
    let probe = "ECP5/LFE5U-12F/tilegrid.json";
    let Ok(root) = std::env::var("RETICLE_TRELLISDB") else {
        let pinned = fetched(
            "prjtrellis-db",
            "015e0330630d7c238c0e4f2cdd9c8157eb78c54a",
            probe,
        );
        if pinned.is_none() {
            eprintln!(
                "skipped: needs a Project Trellis database; run `reticle fetch prjtrellis-db` \
                 or set RETICLE_TRELLISDB to a prjtrellis-db checkout"
            );
        }
        return pinned;
    };
    let full = format!("{root}/{probe}");
    if !Path::new(&full).exists() {
        eprintln!("skipped: RETICLE_TRELLISDB is `{root}` but `{full}` is not there");
        return None;
    }
    Some(root)
}

/// The fabric, loaded, or `None` having said why not.
///
/// A database that is there and will not load panics: an absent database
/// is somebody's machine, a broken one is a bug.
fn open() -> Option<trellis::TrellisFabric> {
    let root = chipdb()?;
    let db = match trellis::open(&Disk(root), "", PART) {
        Ok(db) => db,
        Err(err) => panic!("the database is there and would not open: {err}"),
    };
    match db.load(&TrellisOptions::new()) {
        Ok(fabric) => Some(fabric),
        Err(err) => panic!("the database is there and would not load: {err}"),
    }
}

/// One of Great Scott Gadgets' own bitstreams for a Cynthion r1.4, or
/// `None` having said where to get it.
fn reference(name: &str) -> Option<Vec<u8>> {
    let Ok(dir) = std::env::var("RETICLE_ECP5_REF") else {
        eprintln!(
            "skipped: needs Great Scott Gadgets' own bitstreams for a Cynthion r1.4; set \
             RETICLE_ECP5_REF to a directory holding analyzer.bit, selftest.bit and \
             facedancer.bit (the `cynthion` Python package ships them under \
             `cynthion/assets/CynthionPlatformRev1D4/`). See docs/fpga-trellis.md"
        );
        return None;
    };
    let path = Path::new(&dir).join(format!("{name}.bit"));
    match std::fs::read(&path) {
        Ok(bytes) => Some(bytes),
        Err(err) => {
            eprintln!("skipped: `{}` would not read: {err}", path.display());
            None
        }
    }
}

/// The frame shape of the one part this file knows, for
/// [`Ecp5Stream::parse`], which reads no database of its own.
fn formats(idcode: u32) -> Option<FrameFormat> {
    (idcode == IDCODE).then(|| FrameFormat::new(FRAMES, BITS_PER_FRAME))
}

/// Compiles a Verilog design against the ECP5 fabric, all the way to a
/// bitmap and a stream, and returns both.
///
/// Behind `verilog` and `synth` because a build with only `fpga` on has no
/// frontend to read a design with. The tests above it need neither and run
/// in that build; the three below it are skipped by the feature and not by
/// a missing database, which is a different kind of absence.
#[cfg(all(feature = "verilog", feature = "synth"))]
fn compile(
    fabric: &trellis::TrellisFabric,
    verilog_path: &str,
    rcf_path: &str,
) -> (
    reticle::fpga::bitstream::Bitstream,
    Ecp5Stream,
    usize,
    reticle::fpga::route::RoutingReport,
    reticle::fpga::bitstream::Bitstream,
    Routed,
) {
    compile_all(fabric, &[verilog_path], rcf_path)
}

/// The same, for a design whose sources are several files: a top level and
/// the library blocks it instantiates. There is no search path, so they are
/// named, exactly as `reticle fpga` wants them on its command line.
#[cfg(all(feature = "verilog", feature = "synth"))]
fn compile_all(
    fabric: &trellis::TrellisFabric,
    verilog_paths: &[&str],
    rcf_path: &str,
) -> (
    reticle::fpga::bitstream::Bitstream,
    Ecp5Stream,
    usize,
    reticle::fpga::route::RoutingReport,
    reticle::fpga::bitstream::Bitstream,
    Routed,
) {
    compile_placed(fabric, verilog_paths, rcf_path, &trellis::place_options())
}

/// [`compile_all`] placed by `place_options` rather than by the flow's own
/// (`trellis::place_options`, which no seed chooses): for a test that pins
/// a count one placement gives, made before that default.
#[cfg(all(feature = "verilog", feature = "synth"))]
fn compile_placed(
    fabric: &trellis::TrellisFabric,
    verilog_paths: &[&str],
    rcf_path: &str,
    place_options: &reticle::fpga::place::PlaceOptions,
) -> (
    reticle::fpga::bitstream::Bitstream,
    Ecp5Stream,
    usize,
    reticle::fpga::route::RoutingReport,
    reticle::fpga::bitstream::Bitstream,
    Routed,
) {
    use reticle::diag::Diagnostics;
    use reticle::fpga::place::{Netlist, place};
    use reticle::fpga::route::{RouteOptions, route};
    use reticle::fpga::{Constraints, FpgaOptions, bitstream, synthesize_for, target};
    use reticle::source::SourceMap;

    let rcf = std::fs::read_to_string(rcf_path).expect("the constraints");
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let mut asts = Vec::new();
    for path in verilog_paths {
        let text = std::fs::read_to_string(path).expect("the design");
        let source = map.add(*path, &text).unwrap();
        asts.push(reticle::verilog::parse_source(
            &mut map,
            source,
            reticle::verilog::Dialect::Verilog2005,
            &mut reticle::verilog::NoIncludes,
            &mut diags,
        ));
    }
    let rcf_file = map.add(rcf_path, &rcf).unwrap();
    let refs: Vec<_> = asts.iter().collect();
    let mut design =
        reticle::verilog::elaborate(&refs, &reticle::verilog::ElabOptions::default(), &mut diags)
            .unwrap();
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    let top = design.top.unwrap();

    let device = target(DEVICE).expect("the device file describes this part");
    assert_eq!(device.idcode, Some(IDCODE), "the device file states it");
    let mut constraints = Constraints::parse(&rcf, rcf_file, &mut diags);
    constraints.merge_attrs(&design, top, &mut diags);
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    synthesize_for(
        &mut design,
        top,
        device,
        &constraints,
        &FpgaOptions::default(),
        &mut diags,
    )
    .unwrap();
    assert!(!diags.has_errors(), "{}", diags.render(&map));

    let graph = fabric.arch.build_graph();
    let netlist = Netlist::build(&design, top, device, &graph).unwrap();
    let (placement, report) =
        place(&netlist, &fabric.arch, &graph, &constraints, place_options).unwrap();
    assert_eq!(
        report.fixed,
        netlist.instances.iter().filter(|i| i.pin.is_some()).count(),
        "every constrained pin is held at the site the ball map gives it"
    );
    // The same options `reticle fpga --bitstream` uses, because the one
    // knob this family needs changes where a clock goes: without it the
    // shortest path from a pad to a flip-flop's clock pin is through data
    // wires. See `TrellisFabric::clock_node_costs`.
    let options = RouteOptions {
        node_base: fabric.clock_node_costs(&graph, trellis::CLOCK_PREFERENCE),
        ..RouteOptions::default()
    };
    let (routing, route_report) = route(&netlist, &graph, &placement, &options).unwrap();
    // Every signal that has one, and every sink walked back to its driver
    // rather than taken on the router's word.
    assert_eq!(route_report.signals, netlist.routable().len());
    let problems = routing.verify(&netlist, &graph, &placement);
    assert!(problems.is_empty(), "{problems:?}");

    let mut bits = bitstream::generate(
        &design,
        top,
        &fabric.arch,
        &graph,
        &netlist,
        &placement,
        &routing,
    )
    .unwrap();
    let pads = fabric
        .configure_io(&design, top, &netlist, &placement, &graph, &mut bits)
        .unwrap();
    fabric
        .configure_logic(&design, top, &netlist, &placement, &graph, &mut bits)
        .unwrap();
    let ffs = fabric
        .configure_registers(
            &design, top, &netlist, &placement, &graph, &routing, &mut bits,
        )
        .unwrap();
    let carries = fabric
        .configure_carry(&design, top, &netlist, &placement, &graph, &mut bits)
        .unwrap();
    let mut carry_only =
        bitstream::Bitstream::empty(bitstream::BitstreamFormat::from_arch(&fabric.arch));
    fabric
        .configure_carry(&design, top, &netlist, &placement, &graph, &mut carry_only)
        .unwrap();
    let rams = fabric
        .configure_lutram(&design, top, &netlist, &placement, &graph, &mut bits)
        .unwrap();
    let mut ram_only =
        bitstream::Bitstream::empty(bitstream::BitstreamFormat::from_arch(&fabric.arch));
    fabric
        .configure_lutram(&design, top, &netlist, &placement, &graph, &mut ram_only)
        .unwrap();
    // A block RAM's settings go into three positions and its *contents*
    // go into the stream rather than the configuration memory, which is
    // why this returns something instead of a count.
    let brams = fabric
        .configure_bram(
            &design, top, device, &netlist, &placement, &graph, &mut bits,
        )
        .unwrap();
    let mut bram_only =
        bitstream::Bitstream::empty(bitstream::BitstreamFormat::from_arch(&fabric.arch));
    fabric
        .configure_bram(
            &design,
            top,
            device,
            &netlist,
            &placement,
            &graph,
            &mut bram_only,
        )
        .unwrap();
    let clocks = fabric.clock_network_use(&netlist, &placement, &graph, &routing);
    let dropped = fabric.dropped_clear_bits(&graph, &routing, &bits);
    // The same pass on its own, into an empty bitmap. A `CIB`'s constant
    // mux and its routing mux are the *same* mux, so the bits that tie a
    // wire and the bits that route into it share bit space and "is this pad
    // tied?" cannot be read off a finished bitstream. Asking the pass
    // directly can.
    let mut io_only =
        bitstream::Bitstream::empty(bitstream::BitstreamFormat::from_arch(&fabric.arch));
    fabric
        .configure_io(&design, top, &netlist, &placement, &graph, &mut io_only)
        .unwrap();
    let mut stream = fabric.stream(&bits, "8").unwrap();
    stream.bram = brams.blocks;
    let wires = routing
        .routes()
        .flat_map(|route| route.pips.iter())
        .filter(|pip| !graph.pip_bits(**pip).is_empty())
        .map(|pip| {
            let pip = graph.pip(*pip);
            let from = graph.wire(pip.from);
            let to = graph.wire(pip.to);
            ((to.name.clone(), to.tile), (from.name.clone(), from.tile))
        })
        .collect();
    (
        bits,
        stream,
        pads,
        route_report,
        io_only,
        Routed {
            wires,
            ffs,
            carries,
            carry_only,
            rams,
            ram_only,
            overlaps: brams.overlaps,
            bram_only,
            placement,
            place_report: report,
            clocks,
            dropped,
            graph,
            routing,
            netlist,
        },
    )
}

/// The arcs a routing used, as `(sink, source)` in the graph's own names and
/// positions, for comparing with a decoding of the bitstream.
///
/// Only the arcs that *cost bits* are here. A pip with an empty bit pattern
/// leaves no trace in a bitstream, so nothing can be said about it this way;
/// `Routing::verify` is what checks those.
#[cfg(all(feature = "verilog", feature = "synth"))]
struct Routed {
    wires: std::collections::BTreeSet<(Wire, Wire)>,
    /// How many flip-flops `configure_registers` wrote settings for.
    ffs: usize,
    /// What `configure_carry` wrote, and the sum arcs it claimed: a carry
    /// cell's `INJECT1_<n> = NO` is the same bit as the pip that takes
    /// its sum out of the slice, so a decoding reports that pip whether
    /// the router asked for it or not.
    carries: reticle::fpga::trellis::CarryConfig,
    /// That pass on its own, into an empty bitmap, for the same reason
    /// `ram_only` exists.
    carry_only: reticle::fpga::bitstream::Bitstream,
    /// How many distributed RAMs `configure_lutram` wrote settings for.
    rams: usize,
    /// That pass on its own, into an empty bitmap, for the same reason
    /// `io_only` exists: what a feature costs is a question about the pass,
    /// not about the finished image, where several features share bit space.
    ram_only: reticle::fpga::bitstream::Bitstream,
    /// Pairs of block RAMs that cannot both be used. Empty is the only
    /// acceptable answer; see `TrellisFabric::configure_bram`.
    overlaps: Vec<String>,
    /// `configure_bram` on its own, into an empty bitmap, for the same
    /// reason `ram_only` exists.
    bram_only: reticle::fpga::bitstream::Bitstream,
    /// Where every instance ended up, so a test can ask which tile holds
    /// what. A distributed RAM is exactly the case where that is the
    /// question: it takes six of its tile's eight lookup tables, so nothing
    /// else may be in there.
    placement: reticle::fpga::place::Placement,
    /// What the placer did, so a test can ask which sites a cell was *not*
    /// allowed to take. A clock buffer is the case where that is the
    /// question: see `PlacementReport::reach`.
    place_report: reticle::fpga::place::PlacementReport,
    /// Which global clock network each of their clocks arrived on.
    clocks: trellis::ClockUse,
    /// Bits an arc of the design needs **clear** that something else set.
    /// Empty is the only acceptable answer; see
    /// `TrellisFabric::dropped_clear_bits`.
    dropped: Vec<String>,
    /// The graph the routing is over, so a test can ask the routing a
    /// question of its own rather than only read what `compile` measured.
    graph: reticle::fpga::arch::RoutingGraph,
    /// The routing itself, for the same reason.
    routing: reticle::fpga::Routing,
    /// The netlist the placer and the router worked on, so a test can ask
    /// which of a pad's three wires carry a signal rather than only which
    /// bits came out. A bidirectional pad is exactly the case where that
    /// is the question: its tristate has to be *routed*, and the bits that
    /// would tie it are the same bits a route into it sets.
    netlist: reticle::fpga::place::Netlist,
}

/// One wire of the routing graph: its name and the position it starts in.
#[cfg(all(feature = "verilog", feature = "synth"))]
type Wire = (String, (u32, u32));

/// The arcs a decoding of this design's bitstream must select: the ones
/// the router chose, plus the ones a carry cell's own settings claim.
///
/// A `CCU2C`'s `CCU2.INJECT1_<n> = NO` and the pip that takes its sum out
/// of the slice (`F<z> <- F5<l>_SLICE`) are **the same bit** — `F8B10` in
/// slice A — so a decoding reports that pip whether the router asked for
/// it or not. The lane a chain spends entering itself and the lane left
/// over at the top of an odd-width adder both have sums nothing reads,
/// and both leave that bit set.
///
/// This is an addition and not a relaxation: every one of these arcs is
/// named, from the placement, by `configure_carry`, and the comparison is
/// still an equality. A bit no carry cell accounts for still fails.
/// `docs/fpga-trellis.md` has the measurement.
#[cfg(all(feature = "verilog", feature = "synth"))]
fn chosen_with_carry(
    fabric: &trellis::TrellisFabric,
    routed: &Routed,
) -> std::collections::BTreeSet<(trellis::ResolvedWire, trellis::ResolvedWire)> {
    let mut out = fabric.routed_arcs(&routed.graph, &routed.routing);
    out.extend(routed.carries.sums.iter().cloned());
    out
}

/// Whether Lattice's own bitstreams for this board contain a distributed
/// RAM at all, asked because the answer decides how strong the claim in
/// `TrellisFabric::configure_lutram` is allowed to be.
///
/// **They do not.** Not one slice of `analyzer.bit`, `selftest.bit` or
/// `facedancer.bit` is in `DPRAM` or `RAMW` mode. All three use block RAM
/// for their memories — nine, none and forty-four `DP16KD` blocks — and
/// their `MODE` fields are `LOGIC` and `CCU2` and nothing else.
///
/// So the distributed RAM this backend writes is measured against the
/// database and against nextpnr's stated intent, and **not** against a
/// vendor artefact, which is a weaker kind of evidence than
/// `what_lattices_own_packer_writes_for_a_slew_rate` or
/// `what_lattices_own_packer_writes_for_a_constant` rest on. This test is
/// the thing that keeps that distinction honest: it is an assertion that
/// the stronger evidence is *absent*, so a future reference bitstream that
/// did contain one would fail here and say so, which is exactly when the
/// claim could be upgraded. `docs/fpga-trellis.md` states the gap in the
/// same words.
/// Everything Lattice's own packer writes for a distributed RAM, asked in
/// full and answered out of their own bitstreams for this very board.
///
/// This was expected to be the weak case. `docs/fpga-trellis.md`
/// distinguishes what a vendor artefact proves from what the database plus
/// nextpnr's intent merely suggest, and a distributed RAM looked like the
/// second kind. It is not: **`analyzer.bit` has 22 of them and
/// `facedancer.bit` 89**, and every detail of what this backend writes is
/// in their files at the absolute frame positions it would write them.
///
/// | | |
/// |---|---|
/// | How many | 22 in `analyzer.bit`, **none** in `selftest.bit`, 89 in `facedancer.bit` |
/// | `SLICEA.MODE`, `SLICEB.MODE`, `SLICEC.MODE` | `DPRAM`, `DPRAM`, `RAMW` — and in all 111 tiles **all three or none**, because they are the same bit |
/// | Which bit | `F50B11` of the `PLC2`, one bit for the whole RAM, set in their files at the frame this flow computes |
/// | `SLICEC.K0.INIT`, `SLICEC.K1.INIT` | sixteen zeros each, in all 111. The `RAMW` slice's two lookup tables hold nothing and are written anyway |
/// | `SLICEA.K0/K1.INIT`, `SLICEB.K0/K1.INIT` | sixteen zeros each, in all 111: **every distributed RAM on this board starts empty**, which is the only case this flow can produce |
/// | `SLICEA.WREMUX` | never written, in any of the three files. `WRE` is the default |
/// | `CLK1.CLKMUX` | never written either. `CLK` is the default, and the write clock's polarity is the only thing it could say |
/// | The write clock | `CLK1` of the tile, and it arrives on a **global clock network** (`G_HPBX<n>00`) in all 111 |
/// | The write enable | `LSR1` of the tile, and it arrives on **general routing** in all 111 |
/// | Slice D | still used, for ordinary logic, in 18 of analyzer's 22 and 82 of facedancer's 89. A RAM costs six lookup tables of eight, not eight |
/// | A flip-flop in a RAM's own slice | used in 8 of analyzer's tiles and 60 of facedancer's. `DPRAM` mode takes a slice's lookup tables, **not** its registers |
///
/// So a distributed RAM costs 97 bits in their bitstreams too: one for the
/// mode, 64 for the four zeroed content words and 32 for the `RAMW`
/// slice's two. That is the number
/// `a_distributed_ram_places_routes_and_every_bit_of_it_decodes` measures
/// on this flow's own output.
///
/// The last two rows are the ones that decided code rather than
/// documentation. Slice D being in use is why
/// [`trellis::DPRAM_BLOCKS`] names six bels and not eight, and a
/// flip-flop sharing a slice with the RAM is why it names no flip-flop at
/// all — a model that blocked the whole tile would have been wrong in a way
/// no test of this flow's own output could have caught.
///
/// # What those flip-flops' control wires are, which decided code too
///
/// A RAM's write enable is on `LSR1` and its write clock on `CLK1`, and a
/// tile has only `LSR0`/`LSR1` and `CLK0`/`CLK1` for its four slices. So
/// the question the placer needed answering was not "does a RAM share a
/// tile with a flip-flop" — it plainly does — but **what those flip-flops
/// do with the two wires the RAM did not leave them**. Their own
/// `MUXLSR<s>` and `MUXCLK<s>` settings say, and the two answers are
/// opposite:
///
/// | | |
/// |---|---|
/// | Slices of a RAM tile driving a reset | 51: one in `analyzer.bit`, fifty in `facedancer.bit` |
/// | …of those taking `LSR0` | **all 51** |
/// | …of those taking `LSR1`, the wire the RAM spent | **none** |
/// | Slices of a RAM tile taking a clock | 166 |
/// | …of those taking `CLK1`, the RAM's own write-clock wire | **158** |
/// | …of those taking `CLK0` | 8 |
/// | Slices of a RAM tile with a clock enable | 114, and `CE0`..`CE3` are four wires for four slices, so a RAM contends for none of them |
///
/// A reset is a signal of its own and so it takes the free wire; a clock
/// is usually the *same* net as the write clock, and a wire that already
/// carries a signal is free to the signal it carries. That is why
/// `SiteRules` in `src/fpga/place.rs` models a control wire as a budget
/// with a matching over signals rather than as an exclusion: the weak rule
/// is what the vendor's own output does, and a rule stricter than that
/// would be a wrong rule.
#[test]
fn what_lattices_own_packer_writes_for_a_distributed_ram() {
    let Some(root) = chipdb() else { return };
    let db = trellis::open(&Disk(root), "", PART).unwrap();
    let fabric = db.load(&TrellisOptions::new()).unwrap();
    let expected: [(&str, usize, usize, usize); 3] = [
        // file, distributed RAMs, of those with slice D in use, of those
        // with a flip-flop in slice A, B or C.
        ("analyzer", 22, 18, 8),
        ("selftest", 0, 0, 0),
        ("facedancer", 89, 82, 60),
    ];
    // Across all three: slices of a RAM's tile taking their reset from
    // `LSR0` and from `LSR1`, their clock from `CLK0` and from `CLK1`, and
    // slices with a clock enable at all.
    let mut lsr = [0usize; 2];
    let mut clk = [0usize; 2];
    let mut enables = 0usize;
    let mut total = 0usize;
    for (name, rams, with_slice_d, with_a_flop) in expected {
        let Some(bytes) = reference(name) else {
            return;
        };
        let stream = Ecp5Stream::parse(&bytes, &formats).unwrap();
        let decoded = db.decode(&stream.cram);
        let mut modes: std::collections::BTreeMap<(u32, u32), Vec<String>> = Default::default();
        for (at, field, value) in &decoded.enums {
            if field.ends_with(".MODE") && (value == "DPRAM" || value == "RAMW") {
                modes
                    .entry(*at)
                    .or_default()
                    .push(format!("{field}={value}"));
            }
        }
        assert_eq!(
            modes.len(),
            rams,
            "{name}.bit: distributed RAMs. `selftest.bit` having none is asserted rather than \
             skipped, for the same reason it is in \
             `what_lattices_own_packer_writes_for_a_constant`: a design that needs none is the \
             case this flow must not change"
        );
        let mut slice_d = 0usize;
        let mut flops = 0usize;
        for (at, fields) in &modes {
            // The fixed relationship between the three slices, in a file
            // `ecppack` wrote: all three or none, never one of them.
            let mut sorted = fields.clone();
            sorted.sort();
            assert_eq!(
                sorted,
                ["SLICEA.MODE=DPRAM", "SLICEB.MODE=DPRAM", "SLICEC.MODE=RAMW"],
                "{name}.bit at X{}Y{}: a slice in one of the two modes without the other two",
                at.0,
                at.1
            );
            // And it is one bit, at the absolute frame position this flow
            // would write it.
            let ty = fabric
                .arch
                .tile_index_at(at.0, at.1)
                .expect("a tile the decoder named");
            let dpram = fabric
                .dprams
                .get(&ty)
                .unwrap_or_else(|| panic!("{name}.bit: X{}Y{} holds no `lutram` bel", at.0, at.1));
            assert_eq!(dpram.mode.len(), 1, "one bit for three slices");
            for bit in &dpram.mode {
                let (frame, index) = fabric
                    .frames
                    .locate(*at, *bit)
                    .unwrap_or_else(|| panic!("{bit:?} is outside X{}Y{}", at.0, at.1));
                assert!(
                    stream.cram.get(frame, index),
                    "F{frame}B{index}, which is the DPRAM/RAMW mode bit of X{}Y{}, is clear in \
                     {name}.bit — whose decoding says that tile holds a distributed RAM",
                    at.0,
                    at.1
                );
            }
            let word = |what: &str| -> Option<&str> {
                decoded
                    .words
                    .iter()
                    .find(|(p, w, _)| p == at && w == what)
                    .map(|(_, _, v)| v.as_str())
            };
            // The contents, and the `RAMW` slice's two words that hold
            // nothing. All six are sixteen zeros, in every one of them.
            for bel in trellis::DPRAM_DATA_LUTS
                .iter()
                .chain(trellis::DPRAM_RAMW_LUTS.iter())
            {
                let field = format!("{bel}.INIT");
                assert_eq!(
                    word(&field),
                    Some("0000000000000000"),
                    "{name}.bit at X{}Y{}: {field}",
                    at.0,
                    at.1
                );
            }
            // Two settings the database has and their packer never writes.
            for field in ["SLICEA.WREMUX", "CLK1.CLKMUX"] {
                assert!(
                    !decoded.enums.iter().any(|(p, f, _)| p == at && f == field),
                    "{name}.bit at X{}Y{}: {field} is written after all",
                    at.0,
                    at.1
                );
            }
            // Where the write clock and the write enable come from, which
            // is what `trellis::DPRAM_PINS` bets its `wclk` and `we` on.
            let source = |sink: &str| -> Option<&str> {
                decoded
                    .arcs
                    .iter()
                    .find(|(p, to, _)| p == at && to == sink)
                    .map(|(_, _, from)| from.as_str())
            };
            let wck = source("CLK1").unwrap_or_else(|| {
                panic!(
                    "{name}.bit at X{}Y{}: nothing drives CLK1, which is every DPRAM slice's \
                     write clock",
                    at.0, at.1
                )
            });
            assert!(
                wck.starts_with("G_HPBX"),
                "{name}.bit at X{}Y{}: the write clock came from {wck} rather than a global \
                 clock network",
                at.0,
                at.1
            );
            assert!(
                source("LSR1").is_some(),
                "{name}.bit at X{}Y{}: nothing drives LSR1, which is every DPRAM slice's write \
                 enable",
                at.0,
                at.1
            );
            // And what the tile's four slices do with the two reset wires
            // and the two clock wires the RAM left them one of. This is
            // the ground truth `SiteRules`' control-wire budget is built
            // on: a reset takes the wire the RAM did not spend, a clock
            // takes the RAM's own because it is the same net.
            for slice in 0..4u32 {
                match source(&format!("MUXLSR{slice}")) {
                    Some("LSR0") => lsr[0] += 1,
                    Some("LSR1") => lsr[1] += 1,
                    Some(other) => panic!("{name}.bit: MUXLSR{slice} <- {other}"),
                    None => {}
                }
                match source(&format!("MUXCLK{slice}")) {
                    Some("CLK0") => clk[0] += 1,
                    Some("CLK1") => clk[1] += 1,
                    Some(other) => panic!("{name}.bit: MUXCLK{slice} <- {other}"),
                    None => {}
                }
                if source(&format!("CE{slice}")).is_some() {
                    enables += 1;
                }
            }
            // And what the tile still does besides holding a RAM.
            if decoded
                .words
                .iter()
                .any(|(p, w, _)| p == at && w.starts_with("SLICED."))
                || decoded
                    .enums
                    .iter()
                    .any(|(p, f, _)| p == at && f.starts_with("SLICED."))
            {
                slice_d += 1;
            }
            if decoded.enums.iter().any(|(p, f, _)| {
                p == at
                    && f.contains(".REG")
                    && (f.starts_with("SLICEA")
                        || f.starts_with("SLICEB")
                        || f.starts_with("SLICEC"))
            }) {
                flops += 1;
            }
        }
        assert_eq!(
            slice_d, with_slice_d,
            "{name}.bit: RAM tiles whose slice D is still doing ordinary logic, which is why \
             `DPRAM_BLOCKS` names six bels and not eight"
        );
        assert_eq!(
            flops, with_a_flop,
            "{name}.bit: RAM tiles with a flip-flop in slice A, B or C, which is why \
             `DPRAM_BLOCKS` names no flip-flop"
        );
        total += modes.len();
    }
    assert_eq!(total, 111, "distributed RAMs across the three files");
    assert_eq!(
        lsr,
        [51, 0],
        "slices of a RAM's tile taking their reset from LSR0 and from LSR1. **Not one takes \
         LSR1**, which is the wire the RAM's write enable is joined to, and that is why a \
         distributed RAM must be modelled as spending one of the tile's two reset wires"
    );
    assert_eq!(
        clk,
        [8, 158],
        "slices of a RAM's tile taking their clock from CLK0 and from CLK1. Most take CLK1, the \
         RAM's **own** write-clock wire, because a write clock and a flip-flop's clock are \
         usually the same net — which is why the rule the placer needs is the weak one, `a \
         different signal may not share`, and not `a flip-flop may not share`"
    );
    assert_eq!(
        enables, 114,
        "slices of a RAM's tile with a clock enable. `CE0`..`CE3` are four wires for four slices \
         and a `TRELLIS_DPR16X4` has no enable pin at all, so a RAM contends for none of them and \
         the clock enable needs no rule"
    );
}

/// Everything `ecppack` writes for a **block** RAM, asked in full and
/// answered out of this board's own bitstreams.
///
/// A `DP16KD` is where the distributed RAM's lesson does not transfer, and
/// that is the point of this test. A distributed RAM is one tile, one bit
/// and three slices; a block RAM's bits are spread over **three tiles**,
/// and the model had to be read out of the database rather than guessed by
/// analogy — the round that modelled the slice learned that a mirrored
/// guess "decodes perfectly against itself and drives the wrong pin".
///
/// # What the files say the tile rule is
///
/// The EBR row of this die is nine tile types repeating — `MIB_EBR0` to
/// `MIB_EBR8` — and they hold **four** blocks between them. Exactly four of
/// the nine carry a block's 116 `.fixed_conn` records and those four own a
/// block; the others hold some of its *bits* and no pins at all. A block's
/// fields live in its own tile and the two east of it, and a single field
/// straddles the boundary: `EBR1.DP16KD.DATA_WIDTH_B` is three bits of
/// `MIB_EBR2` and a fourth of `MIB_EBR4`, and without that fourth bit the
/// 9-bit and the 18-bit mode are the same pattern.
///
/// **That rule is what this test checks, and it checks it the hard way.**
/// Reading `MODE` back through the model finds **nine** blocks in use in
/// `analyzer.bit`, **none** in `selftest.bit` and **forty-four** in
/// `facedancer.bit` — the same counts
/// `what_lattices_own_packer_writes_for_a_distributed_ram`'s header records
/// from a different route, the per-tile field decoder. A wrong tile rule
/// would not produce the same numbers, because four of each block's five
/// mode bits are in a tile that is not the block's own.
///
/// **One correction to the record.** That header calls all 53 of them
/// `DP16KD`. They are not: **two are `PDPW16KD`**, the pseudo dual-port
/// mode that reads 36 bits, and `PDPW16KD`'s bit pattern is a superset of
/// `DP16KD`'s, which is why counting by "are `DP16KD`'s bits set" gets 53
/// and counting the mode itself gets 51 and 2. This flow builds no
/// `PDPW16KD`.
///
/// # Everything their packer sets, per block
///
/// | | How many of the 53 |
/// |---|---|
/// | `EBR<n>.MODE = DP16KD` | 51; the other two are `PDPW16KD` |
/// | `EBR<n>.GSR = DISABLED` | 53 |
/// | `EBR<n>.RESETMODE = ASYNC`, `ASYNC_RESET_RELEASE = ASYNC` | 53 each |
/// | `EBR<n>.RSTAMUX = INV`, `RSTBMUX = INV` | 53 each — the reset has to be held **low**, and an unrouted wire of this fabric reads as a **one** |
/// | `EBR<n>.WEBMUX = INV` | 51, which is exactly the `DP16KD` ones: their mapping **writes on port A and reads on port B** |
/// | `EBR<n>.WEAMUX = INV` | **2**, which are exactly the two `PDPW16KD` ones. For a true dual-port block their packer never writes it |
/// | `EBR<n>.CEBMUX = INV` (with `CLKBMUX = INV`) | 32, which are the blocks whose B port is idle. A port whose enable is held low can neither read nor write |
/// | `EBR<n>.DP16KD.WRITEMODE_A`, `..._B` | `READBEFOREWRITE` for all 51 |
/// | `EBR<n>.WID` | 53: nine bits, and the number they spell is an initialisation block the same file carries |
/// | `CSDECODE_A`, `CSDECODE_B`, `CEAMUX`, `OCEBMUX`, `CLKAMUX`, every `AD<x>MUX`, `REGMODE_A`, `REGMODE_B` | **0** — never written, in any of the 53 |
///
/// Two of those rows decided code, and both are about a pin nothing drives
/// reading as a **one** on this fabric. `RSTAMUX = INV` and `WEBMUX = INV`
/// are how their packer holds a reset and an unused write enable **low**,
/// and `CEAMUX` and `OCEBMUX` being absent is how it holds an enable
/// **high** — it does nothing, because an unrouted wire is already a one.
/// The chip selects say the same from the other side: all six are unrouted
/// and `CSDECODE_A` and `CSDECODE_B` are left at `111`, which is what three
/// unrouted wires read. So this flow leaves the same six pins off its bel
/// and ties the same pins with the same muxes.
///
/// And `WEAMUX` being written for **no** `DP16KD` is why
/// `src/fpga/devices/ecp5.dev` lists the B port first. Project Trellis'
/// `EBR<n>.MODE` record claims `WEAMUX`'s own bit as one that `DP16KD`
/// wants *clear*, so a flow that read on port A and held `WEA` low with
/// that mux writes a bitstream in which the mode bit no longer decodes —
/// which is exactly what happened on the first run, and what the "every bit
/// decodes" check said. Reading on port B, as their packer does, writes no
/// bit any other field of the block disagrees about.
///
/// # The widths, and the one thing they settle about the overlap
///
/// Port A: **32** blocks 1 bit wide, 4 of 4 bits, 14 of 9 bits, and 3 whose
/// `DATA_WIDTH_A` bits are all clear, which is the field's default of 18 —
/// two of those three are the `PDPW16KD`s, for which the field means
/// nothing. So **one** of the 51 `DP16KD` blocks is 18 bits wide, and the
/// block two columns east of it is **not in use**.
///
/// That matters because the two top data bits of each of a block's ports
/// are, in this model, the same interconnect wires as the two bottom bits
/// of the block two columns east — so an 18-bit block and its eastern
/// neighbour cannot both be used, and `configure_bram` refuses the
/// arrangement. Their one 18-bit `DP16KD` agrees. **Their two `PDPW16KD`s
/// do not**: both read 36 bits and both have an in-use block two columns
/// east, which either means the overlap is not what this model says or
/// means those designs rely on something it does not express. This flow
/// builds no `PDPW16KD` and the refusal is the conservative direction, so
/// the disagreement is recorded rather than resolved; `docs/fpga-trellis.md`
/// names the experiment.
///
/// # What settles the contents' identifier, and what does not
///
/// A block RAM's contents are **not in the configuration memory**: they
/// arrive as their own `LSC_EBR_ADDRESS`/`LSC_EBR_WRITE` commands, and the
/// nine-bit `WID` field ties a block to its data. This test reads those
/// nine bits of every block out of the CRAM and asserts that the numbers
/// are exactly the set of initialisation-block indices the same file
/// carries: **3 to 11** for analyzer's nine and **3 to 46** for
/// facedancer's forty-four. That settles three things at once from a vendor
/// artefact — that row 0 of the `.config` record is the most significant
/// bit, that `WID` *is* the block index, and that `ecppack` numbers from 3.
///
/// **What it does not settle is the ordering of the contents themselves.**
/// All 53 initialisation blocks are zero, exactly as all 111 of their
/// distributed RAMs are empty, so they cannot tell a right ordering from a
/// wrong one. This test asserts the zeros rather than skipping them, so a
/// future reference bitstream with contents would fail here and say so —
/// which is the moment the claim could be upgraded.
#[test]
#[cfg(feature = "verilog")]
fn what_lattices_own_packer_writes_for_a_block_ram() {
    let Some(root) = chipdb() else { return };
    let db = trellis::open(&Disk(root), "", PART).unwrap();
    let fabric = db.load(&TrellisOptions::new()).unwrap();
    assert_eq!(
        fabric.brams.len(),
        56,
        "block RAMs on this die, which is the number the datasheet gives the 25F — the same \
         silicon. Seven groups of nine tiles along each of the two EBR rows, four blocks a group"
    );
    // The bel is on the tile that owns the block's wires and the bits reach
    // two tiles east of it. Both halves asserted, because the second is the
    // one no analogy with a slice would have produced.
    for site in &fabric.brams {
        let mode = site
            .enum_bits(trellis::BRAM_MODE.0, trellis::BRAM_MODE.1)
            .unwrap_or_default();
        assert_eq!(
            mode.len(),
            5,
            "{} at X{}Y{}: bits in `MODE = DP16KD`",
            site.bel,
            site.at.0,
            site.at.1
        );
        let spread: std::collections::BTreeSet<(u32, u32)> =
            mode.iter().map(|(at, _)| *at).collect();
        assert_eq!(
            spread.len(),
            2,
            "{} at X{}Y{}: positions its mode's five bits are spread over",
            site.bel,
            site.at.0,
            site.at.1
        );
        assert!(
            mode.iter().filter(|(at, _)| *at != site.at).count() >= 4,
            "{} at X{}Y{}: at least four of the five bits of its mode are in a tile that is not \
             its own — for the first block of a group it is four of five and for the third it is \
             all five, and a model that wrote only its own tile would leave the mode barely set",
            site.bel,
            site.at.0,
            site.at.1
        );
        assert!(
            spread
                .iter()
                .all(|at| at.1 == site.at.1 && at.0 >= site.at.0 && at.0 < site.at.0 + 3),
            "{} at X{}Y{}: every bit of its mode is in its own tile or one of the two east of \
             it, which is what `trellis::BRAM_SPAN` is",
            site.bel,
            site.at.0,
            site.at.1
        );
        assert_eq!(site.bel, format!("EBR{}", site.index));
        assert!(site.index < 4, "{} is one of its group's four", site.bel);
    }

    let expected: [(&str, usize); 3] = [("analyzer", 9), ("selftest", 0), ("facedancer", 44)];
    // Over all three files: how many blocks have each field written at all,
    // and the census of port-A widths.
    let mut written: std::collections::BTreeMap<&str, usize> = Default::default();
    let mut widths: std::collections::BTreeMap<String, usize> = Default::default();
    // 18-bit blocks, and how many of those have an in-use block two columns
    // east of them.
    let mut wide = (0usize, 0usize);
    let mut total = 0usize;
    for (name, blocks) in expected {
        let Some(bytes) = reference(name) else {
            return;
        };
        let stream = Ecp5Stream::parse(&bytes, &formats).unwrap();
        let set = |bits: &[trellis::PlacedBit]| -> bool {
            !bits.is_empty()
                && bits.iter().all(|(at, bit)| {
                    fabric
                        .frames
                        .locate(*at, *bit)
                        .is_some_and(|(frame, index)| stream.cram.get(frame, index))
                })
        };
        let value = |site: &trellis::BramSite, field: &str| -> Option<String> {
            // A narrow value's bits are a subset of a narrower one's, so
            // the widest fully-set pattern is the value.
            site.enums
                .iter()
                .filter(|(f, _, bits)| f == field && set(bits))
                .max_by_key(|(_, _, bits)| bits.len())
                .map(|(_, v, _)| v.clone())
        };
        let found: Vec<&trellis::BramSite> = fabric
            .brams
            .iter()
            .filter(|site| {
                set(site
                    .enum_bits(trellis::BRAM_MODE.0, trellis::BRAM_MODE.1)
                    .unwrap_or_default())
            })
            .collect();
        assert_eq!(
            found.len(),
            blocks,
            "{name}.bit: block RAMs in use. `selftest.bit` having none is asserted rather than \
             skipped, for the same reason it is in \
             `what_lattices_own_packer_writes_for_a_constant`: a design that needs none is the \
             case this flow must not change"
        );
        // The identifier, most significant bit first, against the
        // initialisation blocks the same file carries.
        let mut wids: Vec<u32> = found
            .iter()
            .map(|site| {
                let mut wid = 0u32;
                for group in site
                    .word(trellis::BRAM_WID)
                    .expect("the database has `WID`")
                {
                    wid = wid << 1 | u32::from(set(group));
                }
                wid
            })
            .collect();
        wids.sort_unstable();
        let mut indices: Vec<u32> = stream.bram.iter().map(|block| block.index).collect();
        indices.sort_unstable();
        assert_eq!(
            wids,
            indices,
            "{name}.bit: the `WID` field of every block RAM against the indices of the \
             initialisation blocks the same file carries. They are equal, which settles that row \
             0 of the `.config` record is the **most significant** bit, that `WID` is the block \
             index, and that `ecppack` numbers from {}",
            trellis::BRAM_FIRST_WID
        );
        // And every one of them is empty, which is why the ordering of a
        // block RAM's contents is the one thing in this round that no
        // vendor artefact settles.
        for block in &stream.bram {
            assert_eq!(
                block.words.len(),
                reticle::fpga::ecp5::BRAM_WORDS,
                "{name}.bit: words in initialisation block {}",
                block.index
            );
            assert!(
                block.words.iter().all(|word| *word == 0),
                "{name}.bit: initialisation block {} is not empty after all, which is the \
                 artefact `trellis::bram_init_words`' ordering has been waiting for",
                block.index
            );
        }
        for site in &found {
            for field in [
                "MODE=DP16KD",
                "MODE=PDPW16KD",
                "GSR=DISABLED",
                "RESETMODE=ASYNC",
                "ASYNC_RESET_RELEASE=ASYNC",
                "RSTAMUX=INV",
                "RSTBMUX=INV",
                "WEAMUX=INV",
                "WEBMUX=INV",
                "CEAMUX=INV",
                "CEBMUX=INV",
                "CLKAMUX=INV",
                "CLKBMUX=INV",
                "OCEAMUX=INV",
                "OCEBMUX=INV",
                "REGMODE_A=OUTREG",
                "REGMODE_B=OUTREG",
                "ADA0MUX=INV",
                "ADB0MUX=INV",
                "DP16KD.WRITEMODE_A=READBEFOREWRITE",
                "DP16KD.WRITEMODE_B=READBEFOREWRITE",
            ] {
                let (name, want) = field.split_once('=').expect("a field and a value");
                // `MODE = PDPW16KD` sets every bit `DP16KD` sets and more,
                // so the mode is the widest pattern that matches.
                let hit = if name == "MODE" {
                    value(site, name).as_deref() == Some(want)
                } else {
                    set(site.enum_bits(name, want).unwrap_or_default())
                };
                if hit {
                    *written.entry(field).or_default() += 1;
                }
            }
            let a = value(site, trellis::BRAM_WIDTH[0]).unwrap_or_else(|| "18".to_owned());
            if a == trellis::BRAM_DATA_PINS.to_string() {
                wide.0 += 1;
                if found.iter().any(|o| o.at == (site.at.0 + 2, site.at.1)) {
                    wide.1 += 1;
                }
            }
            *widths.entry(a).or_default() += 1;
        }
        total += blocks;
    }
    assert_eq!(total, 53, "block RAMs in use across the three files");
    let mut names: Vec<(&str, usize)> = written.into_iter().collect();
    names.sort();
    assert_eq!(
        names,
        vec![
            ("ASYNC_RESET_RELEASE=ASYNC", 53),
            ("CEBMUX=INV", 32),
            ("CLKBMUX=INV", 32),
            ("DP16KD.WRITEMODE_A=READBEFOREWRITE", 51),
            ("DP16KD.WRITEMODE_B=READBEFOREWRITE", 51),
            ("GSR=DISABLED", 53),
            ("MODE=DP16KD", 51),
            ("MODE=PDPW16KD", 2),
            ("OCEAMUX=INV", 2),
            ("RESETMODE=ASYNC", 53),
            ("RSTAMUX=INV", 53),
            ("RSTBMUX=INV", 53),
            ("WEAMUX=INV", 2),
            ("WEBMUX=INV", 51),
        ],
        "every field `ecppack` writes for a block RAM, and for how many of the 53. A field absent \
         from this list it never writes: `CSDECODE_A`, `CSDECODE_B`, `CEAMUX`, `CLKAMUX`, \
         `OCEBMUX`, every `AD<x>MUX`, `REGMODE_A` and `REGMODE_B` — and `WEAMUX` for anything \
         that is not a `PDPW16KD`, which is the measurement that decided which physical port \
         this flow reads on"
    );
    assert_eq!(
        widths.into_iter().collect::<Vec<_>>(),
        vec![
            ("1".to_owned(), 32),
            ("18".to_owned(), 3),
            ("4".to_owned(), 4),
            ("9".to_owned(), 14)
        ],
        "the port-A width of all 53. `18` is the field's default — every bit clear — so the three \
         are blocks whose `DATA_WIDTH_A` their packer never wrote, two of which are the \
         `PDPW16KD`s for which it means nothing"
    );
    assert_eq!(
        wide,
        (3, 2),
        "blocks whose port A is 18 bits wide, and how many of those have an in-use block two \
         columns east. The two are the `PDPW16KD`s, which read 36 bits and which this flow does \
         not build; the one true `DP16KD` at 18 bits has no such neighbour, which is what \
         `configure_bram`'s refusal expects. The disagreement is recorded rather than resolved — \
         see the header"
    );
}

/// `testdata/fpga/ecp5/block_ram_2048.v` on a part: a 2 KiB writable
/// memory and a 2 KiB ROM, which is what a block RAM was needed for.
///
/// Until `src/fpga/trellis` modelled a `DP16KD` neither could be placed —
/// *"the design needs 2 `bram` site(s) and the part has 0"* — while
/// `synthesize_for` succeeded, which is the same shape of failure the
/// distributed RAM had. What it takes now, measured:
///
/// | | |
/// |---|---|
/// | `DP16KD` | 2, both in the **9-bit** mode, which is the mode `ecppack` used for 14 of the 53 blocks in this board's bitstreams and the widest it used that needs no wire of the block two columns east |
/// | Configuration bits | 1274 in all, of which 33 are the two block RAMs' own |
/// | Initialisation blocks | 2, numbered 3 and 4, of 2048 nine-bit words each |
/// | Clock pins on a global network | 19 — `CLKA` and `CLKB` of the writable memory, `CLKB` of the ROM, and the sixteen pipeline registers the design has so that its clock earns a buffer at all |
///
/// Three things carry the weight. **Every bit decodes**: every set bit of
/// the image resolves through the database into a feature it names with
/// nothing left over, and the arcs those bits select are exactly the arcs
/// the router chose. **The contents are in the stream**: a block RAM's
/// words are not in the configuration memory at all, and the ROM's 2048
/// bytes are read back out of the initialisation block and compared with
/// the function the Verilog computes. And **the clock is on a global
/// network**, for both ports of both blocks, which `ecppack` does in all 53
/// of its blocks and which this flow refuses to do without.
///
/// What this test cannot catch is the one thing `docs/fpga-trellis.md`
/// names as open: whether word *n* of the initialisation block is address
/// *n* of the memory the part reads. The check below is of this flow
/// against itself — it reads back what `bram_init_words` wrote — so a
/// permutation that was wrong in a self-consistent way would pass. Only a
/// part can settle it.
#[test]
#[cfg(all(feature = "verilog", feature = "synth"))]
fn a_block_ram_places_routes_and_every_bit_of_it_decodes() {
    let Some(fabric) = open() else { return };
    // Placed by the seeded anneal, the flow's default before 2026-12-14,
    // because the counts below are that placement's: `trellis::place_options`
    // places it differently (1331 set bits, not 1333). See `docs/fpga-placement.md`, "The other
    // fabrics".
    let (bits, stream, pads, _report, _io, routed) = compile_placed(
        &fabric,
        &["testdata/fpga/ecp5/block_ram_2048.v"],
        "testdata/fpga/ecp5/block_ram_2048.rcf",
        &reticle::fpga::place::PlaceOptions::default(),
    );
    assert_eq!(pads, 37, "every port of the design is on a ball");
    assert!(
        routed.overlaps.is_empty(),
        "block RAMs that cannot both be used: {:?}",
        routed.overlaps
    );
    // Two block RAMs, each on a tile that owns one, each with the 108 pins
    // a `DP16KD` has.
    let mut placed = 0usize;
    for (index, instance) in routed
        .netlist
        .instances
        .iter()
        .enumerate()
        .filter(|(_, i)| i.kind == "bram")
    {
        placed += 1;
        let site = &routed.graph.sites[routed.placement.site_of(index).expect("placed")];
        let bram = fabric
            .brams
            .iter()
            .find(|b| b.at == site.tile)
            .unwrap_or_else(|| {
                panic!(
                    "{} is on {}, whose position holds no block RAM",
                    instance.name, site.name
                )
            });
        assert_eq!(site.bel, bram.bel);
        assert_eq!(
            site.pins.len(),
            108,
            "{}: pins of a `DP16KD` — per port a clock, an enable, a write enable, a reset, \
             fourteen address and eighteen each way of data",
            site.name
        );
    }
    assert_eq!(placed, 2, "`DP16KD` cells");
    // What the two of them cost, asked of the pass rather than of the
    // finished image, where several features share bit space.
    assert_eq!(
        routed.bram_only.ones(),
        33,
        "bits the two block RAMs cost. Twelve each are the settings every block gets — five for \
         the mode, one for each port's 9-bit width, one for each port's write mode, one for \
         `GSR` and one for each of the two reset fields — and the rest are the ties and the \
         `WID`: a reset mux per port, a write-enable mux per port that is in use and does not \
         write, a clock-enable mux per port the design does not use at all, and one bit per set \
         bit of the block's own number"
    );
    assert_eq!(
        bits.ones(),
        1333,
        "set bits in the whole image, pads, pipeline registers and routing included. This was \
         1274 when the block RAM was written, against the fixed-schedule annealer; the adaptive \
         one placed the same design better and brought it to 1259; and it is 1352 now because a \
         `DP16KD`'s **address** gets a driver. `src/fpga/devices/ecp5.dev` says `addr 4 pad \
         4'b0011` for the 18-bit mode — the block reads `AD[3:0]` and they must be `0011` — and \
         two of those four bits are a constant zero that nothing routed, which on this family \
         reads as a **one**. So every 18-bit block RAM this flow built addressed its contents \
         through `1111`, and no test of this flow's own output could have seen it: the netlist \
         has the zeros, and every bit of the old image decoded. The extra bits are one constant \
         lookup table and the arcs that carry it to eight address pins over two blocks. The two \
         assertions above are what say the blocks' own settings did not change — two cells, and \
         the same thirty-three bits. It is 1335 now, seventeen fewer, and the **placer** is why: \
         the two assertions above still read the same thirty-three bits, so nothing about the \
         blocks moved, and the image shrank because `feat(place): the legaliser joins a slice \
         before it opens one` and `perf(place): a large net is a star` place this netlist \
         differently and the routing that follows is shorter. Attributed by measurement and not \
         by reading: the count is 1335 with `synth::proc`'s balanced case enable switched off as \
         well as on, so the synthesiser is not what moved it. **18 October 2026:** \
         the placer and the router moved it again, to 1333, on `perf(place): the anneal starts as wide as legalisation moved a cell`, `perf(route): a free first pass, a box from the second, and a charge of two a tile` and `perf(xray): a wire costs the router one, not one per tile it crosses`. Attributed by running these three tests on `origin/master` alone in a worktree, where they fail with the same numbers."
    );
    // The buffer is on a site the clock's own pad can drive, and the
    // placer is what knows that rather than the constraints file. Ball A2
    // is on the top edge, and seven of this part's fifty-six `DCC`s have
    // no path from it: `LDCC3`, `LDCC4`, `LDCC8`, `LDCC11` and `LDCC13` at
    // `X3Y25`, and `RDCC11` and `RDCC13` at `X69Y25`. All fourteen `LDCC`s
    // are in one tile, so a placer that judges a site by distance treats
    // them as interchangeable and the annealer swaps between them for
    // nothing — which is how `block_ram_2048.rcf` came to pin the buffer
    // to the top edge by hand. It does not any more; see
    // `fpga::place::confine_to_reachable`.
    assert_eq!(
        routed.place_report.reach,
        vec![("clk$gbuf".to_owned(), 49, 56)],
        "the clock buffer keeps the 49 of 56 `DCC` sites ball A2 can drive"
    );
    let buffer = routed
        .netlist
        .instances
        .iter()
        .position(|instance| instance.kind == "gb")
        .expect("a clock buffer");
    let site = &routed.graph.sites[routed.placement.site_of(buffer).expect("placed")];
    for unreachable in [
        "X3Y25/LDCC3",
        "X3Y25/LDCC4",
        "X3Y25/LDCC8",
        "X3Y25/LDCC11",
        "X3Y25/LDCC13",
        "X69Y25/RDCC11",
        "X69Y25/RDCC13",
    ] {
        assert_ne!(site.name, unreachable, "the pad cannot drive this buffer");
    }
    // Every clock pin of every block on a global network, which is what
    // `ecppack` does in all 53 of its blocks and what this flow refuses to
    // do without.
    assert!(
        routed.clocks.off_network.is_empty(),
        "clock pins that came through general routing: {:?}",
        routed.clocks.off_network
    );
    assert_eq!(
        routed.clocks.networks.values().sum::<usize>(),
        19,
        "clock pins examined: both ports of the writable memory, the ROM's read port and the \
         sixteen pipeline registers — which are there to take the count over the global-buffer \
         threshold, since three pins would leave the clock on local routing and this flow then \
         refuses to write a memory's clock at all. See the design's own header"
    );
    assert_eq!(routed.ffs, 16, "the two output pipeline registers");
    assert!(routed.dropped.is_empty(), "{:?}", routed.dropped);

    // The contents, which are in the stream and not in the configuration
    // memory. Two blocks numbered from `BRAM_FIRST_WID`, of 2048 nine-bit
    // words; one is the ROM and holds `(a ^ 0x5a) | 1`.
    assert_eq!(stream.bram.len(), 2, "initialisation blocks, one per block");
    assert_eq!(
        stream.bram.iter().map(|b| b.index).collect::<Vec<_>>(),
        vec![trellis::BRAM_FIRST_WID, trellis::BRAM_FIRST_WID + 1],
        "block identifiers, numbered from the first one `ecppack` uses"
    );
    let rom = stream
        .bram
        .iter()
        .find(|b| b.words.iter().any(|w| *w != 0))
        .expect("the ROM's contents reached the stream");
    for (address, word) in rom.words.iter().enumerate().take(2048) {
        let want = u16::from((u8::try_from(address & 0xff).expect("masked") ^ 0x5a) | 0x01);
        assert_eq!(
            *word, want,
            "word {address} of the ROM's initialisation block"
        );
    }
    let blank = stream
        .bram
        .iter()
        .find(|b| b.index != rom.index)
        .expect("the writable memory's block");
    assert!(
        blank.words.iter().all(|w| *w == 0),
        "the writable memory has no initial contents, so its block is all zeros — and `ecppack` \
         writes one for every block too"
    );

    // And every bit decodes: the check that has found six real defects in
    // this backend, including the one this round's first run hit, where
    // `WEAMUX = INV` and `MODE = DP16KD` disagreed about a bit.
    let db = trellis::open(&Disk(chipdb().expect("checked above")), "", PART).unwrap();
    let decoded = db.decode(&stream.cram);
    assert_eq!(
        decoded.unexplained, 0,
        "bits belonging to no feature the database names: {:?}",
        decoded.leftovers
    );
    assert_eq!(
        decoded.bits,
        bits.ones(),
        "the image the decoder read is the image this flow wrote"
    );
    let (selected, unresolved) = db.resolved_arcs(&decoded);
    assert!(unresolved.is_empty(), "{unresolved:?}");
    assert_eq!(
        selected,
        chosen_with_carry(&fabric, &routed),
        "the bits select connections the router did not choose, or miss ones it did"
    );
    // And the decoding says a block RAM is in `DP16KD` mode, in each of the
    // tiles the rule spreads the field over.
    let modes: Vec<(u32, u32)> = decoded
        .enums
        .iter()
        .filter(|(_, field, value)| field.ends_with(".MODE") && value == "DP16KD")
        .map(|(at, _, _)| *at)
        .collect();
    assert_eq!(
        modes.len(),
        4,
        "positions whose decoding says a block RAM is in `DP16KD` mode: two tiles per block, \
         because the five bits of the field are spread over them. {modes:?}"
    );
}

/// `testdata/fpga/ecp5/block_ram_never_written.v`: a memory whose write
/// enable the design ties to zero, so its write port has a clock and
/// nothing else.
///
/// `configure_bram` took a clocked port as one in use and held its undriven
/// write enable low with `WEAMUX = INV`, a bit `EBR<n>.MODE` wants clear for
/// `DP16KD`. Found building `testdata/fpga/cynthion/nanos_seph_usb.v`, whose
/// `seph_mcu` injection buffer is never written, when the block landed on
/// `EBR0` and the leftover-bit check refused the image.
///
/// This design lands on an `EBR2` or `EBR3`, where the same fault leaves
/// **no** bit unexplained: the clashing tile's `DP16KD` pattern is all clear
/// bits, so the stray bit reads as `WEAMUX = INV` and the mode simply stops
/// matching there. So the leftover count would not catch it here. What
/// does is asking whether the mode reads `DP16KD` in both of the block's
/// tiles and whether any `WEAMUX` is read at all. Both assertions fail on
/// the code before the fix (one tile, and `WEAMUX = INV`).
#[test]
#[cfg(all(feature = "verilog", feature = "synth"))]
fn a_block_ram_whose_write_enable_is_tied_low_keeps_its_mode() {
    let Some(fabric) = open() else { return };
    let (bits, stream, _pads, _report, _io, routed) = compile_all(
        &fabric,
        &["testdata/fpga/ecp5/block_ram_never_written.v"],
        "testdata/fpga/ecp5/block_ram_never_written.rcf",
    );
    assert!(routed.overlaps.is_empty(), "{:?}", routed.overlaps);
    assert_eq!(stream.bram.len(), 1, "the memory is one block RAM");
    let db = trellis::open(&Disk(chipdb().expect("checked above")), "", PART).unwrap();
    let decoded = db.decode(&stream.cram);
    assert_eq!(
        decoded.unexplained, 0,
        "bits belonging to no feature the database names: {:?}",
        decoded.leftovers
    );
    assert_eq!(decoded.bits, bits.ones());
    let modes = decoded
        .enums
        .iter()
        .filter(|(_, field, value)| field.ends_with(".MODE") && value == "DP16KD")
        .count();
    assert_eq!(
        modes, 2,
        "tiles whose decoding says the block is in `DP16KD` mode; the field is spread over two"
    );
    let weamux: Vec<_> = decoded
        .enums
        .iter()
        .filter(|(_, field, _)| field.ends_with(".WEAMUX"))
        .collect();
    assert!(
        weamux.is_empty(),
        "a port that writes nothing is tied off by its enable, not its write enable: {weamux:?}"
    );
}

/// # The narrowest memory takes one block, in a mode a part has been read
/// back in
///
/// 16384 words of one bit is **one** `DP16KD` in the 1-bit mode and eight
/// in the 9-bit mode, and `Mapper::choose_bram` takes the one.
///
/// That is worth a test because for a day it took the eight. The 4-, 2-
/// and 1-bit modes were marked `unverified` and ordered behind every other
/// mode, on the strength of a comparison that did not hold: the 4-bit
/// build of `ip/compress/inflate` was measured on a part that had just run
/// a 123-case corpus and the 9-bit build on a fresh load, and that design's
/// failures depend on what decoded before them.
/// `testdata/fpga/cynthion/bram_probe.v` then read all three modes back
/// off a Cynthion at full depth -- 16384 x 1, 8192 x 2, 4096 x 4 -- and
/// every address and every value was right, so the marker is gone and this
/// asserts the block count it should always have had.
///
/// It also asserts `Netlist::driverless`, which costs nothing here and is
/// the only thing that would have caught what this design was first
/// written for. In the 1-bit mode a block's data ports are one bit wide,
/// and a one-bit port's pin role had its bit index dropped -- right for a
/// flip-flop's `d`, wrong for `DOB`, whose pin is `p0_dout0` -- so the
/// role named no wire and the read data net had no driver. Nothing
/// downstream objected: the router is handed only the signals with both a
/// driver and a sink, so the routing verified, every set bit decoded, and
/// the arcs were exactly the arcs the router chose. The part read
/// **ones**, 32768 of them, through `testdata/fpga/cynthion/bram_echo.v`.
/// Since this design reaches a one-bit port again, that fix is back under
/// test here as well as in
/// `tests/fpga_xray_bram.rs::a_one_bit_wide_memorys_data_pin_reaches_the_fabric`.
///
/// What this would not catch: where a word sits in a row of the *initial*
/// contents in a narrow mode. `bram_probe.v` writes at run time and never
/// reads `init low`; only a ROM in a narrow mode would, and nothing builds
/// one.
#[test]
#[cfg(all(feature = "verilog", feature = "synth"))]
fn the_narrowest_memory_takes_one_block_in_the_narrowest_mode() {
    let Some(fabric) = open() else { return };
    let (_bits, _stream, pads, _report, _io, routed) = compile(
        &fabric,
        "testdata/fpga/ecp5/block_ram_1bit.v",
        "testdata/fpga/ecp5/block_ram_1bit.rcf",
    );
    assert_eq!(pads, 18, "every port of the design is on a ball");
    let driverless = routed.netlist.driverless();
    assert!(
        driverless.is_empty(),
        "a pin reads a signal nothing drives, which on this family reads as a one: {}",
        driverless.join("; ")
    );
    // One block is the 1-bit mode; eight would be the 9-bit one, which is
    // what this took while the mode was quarantined.
    let brams: Vec<usize> = routed
        .netlist
        .instances
        .iter()
        .enumerate()
        .filter(|(_, i)| i.kind == "bram")
        .map(|(index, _)| index)
        .collect();
    assert_eq!(
        brams.len(),
        1,
        "`DP16KD` cells: 16384 one-bit words is one block in the 1-bit mode"
    );
    // And its read data pin is the indexed role, carrying a signal. The
    // bare `p0_dout` is what the old code asked for and what the fabric
    // does not have, so its absence is half the assertion.
    let pins: Vec<&reticle::fpga::place::NetPin> = routed.netlist.instances[brams[0]]
        .pins
        .iter()
        .map(|pin| &routed.netlist.pins[*pin])
        .collect();
    let dout = pins
        .iter()
        .find(|pin| pin.role == "p0_dout0")
        .expect("the block's port B read data pin is `p0_dout0`");
    assert!(dout.output, "it is the block that drives it");
    assert!(
        dout.signal.is_some(),
        "and it carries the memory's read data rather than a constant"
    );
    assert!(
        !pins.iter().any(|pin| pin.role == "p0_dout"),
        "no pin asks for a role the fabric has no wire for"
    );
    assert!(
        routed.overlaps.is_empty(),
        "block RAMs that cannot both be used: {:?}",
        routed.overlaps
    );
}

/// **Two 18-bit blocks are not placed two columns apart**, which is the
/// one arrangement `configure_bram` refuses.
///
/// An 18-bit `DP16KD` takes the two top data bits of each port off the
/// interconnect column two east, which is the next block's own column, so
/// the two cannot both be used. That refusal has existed for as long as
/// the mode has, and `docs/fpga-trellis.md` said plainly that it had
/// never been shown refusing: "no test builds an 18-bit block beside
/// another, because nothing this flow maps chooses the 18-bit mode at a
/// depth where two blocks land two columns apart".
///
/// Something did. `testdata/fpga/cynthion/usb_mjpeg.v` has two of
/// `ip/video/mjpeg_enc`'s memories in the 18-bit mode — a 64x13 and a
/// 64x12 — and at the default seed it placed, routed, and then wrote no
/// bitstream: *"X15Y25 is 18 bits wide and X17Y25 is in use"*, after
/// twenty-eight minutes. The mapper priced the mode and the writer
/// refused the result, and **nothing told the placer**, so the offset
/// lived as a literal `at.0 + 2` in `src/fpga/trellis` while the count
/// lived in `src/fpga/devices/ecp5.dev`: the same fact written twice,
/// with the one part of the flow that could act on it told neither half.
/// It is `sterilises 2,0` in the device file now, and `fpga::place`
/// leaves those tiles empty.
///
/// What this checks, in the order that matters:
///
///   * both memories really took the 18-bit mode, which the netlist says
///     by carrying the offset the mode sterilises. Without this the rest
///     would pass vacuously the moment the mapper's tie-break moved;
///   * the two blocks are not two columns apart on one row;
///   * and `configure_bram` agrees, which is the check that was already
///     there and that this design is the first to be able to fail.
///
/// What it would not catch: whether the overlap is real. The reading says
/// an 18-bit block sterilises its eastern neighbour, the vendor's one
/// 18-bit block is consistent with it and their two 36-bit blocks are
/// not; `docs/fpga-trellis.md` records that as unresolved and names the
/// experiment. This test pins the flow against the reading, not the
/// reading against the part.
#[test]
#[cfg(all(feature = "verilog", feature = "synth"))]
fn two_eighteen_bit_blocks_are_not_placed_two_columns_apart() {
    let Some(fabric) = open() else { return };
    let (_bits, _stream, pads, _report, _io, routed) = compile(
        &fabric,
        "testdata/fpga/ecp5/block_ram_18bit_pair.v",
        "testdata/fpga/ecp5/block_ram_18bit_pair.rcf",
    );
    assert_eq!(pads, 21, "every port of the design is on a ball");

    let brams: Vec<usize> = routed
        .netlist
        .instances
        .iter()
        .enumerate()
        .filter(|(_, i)| i.kind == "bram")
        .map(|(index, _)| index)
        .collect();
    assert_eq!(
        brams.len(),
        2,
        "1024 words of 18 bits is one block each in the 18-bit mode"
    );

    // The design is only a test of anything while it reaches that mode.
    for index in &brams {
        assert_eq!(
            routed.netlist.sterilises[*index],
            vec![(2, 0)],
            "`{}` is not in the 18-bit mode any more, so this design has \
             stopped testing the rule it was written for",
            routed.netlist.instances[*index].name
        );
    }

    let tiles: Vec<(u32, u32)> = brams
        .iter()
        .map(|index| {
            let site = routed
                .placement
                .site_of(*index)
                .expect("every cell is placed");
            routed.graph.sites[site].tile
        })
        .collect();
    println!("the two 18-bit blocks are at {tiles:?}");
    for a in &tiles {
        for b in &tiles {
            assert!(
                !(b.1 == a.1 && b.0 == a.0 + 2),
                "X{}Y{} is 18 bits wide and X{}Y{} is in use: the placer put \
                 them where the bitstream cannot have them",
                a.0,
                a.1,
                b.0,
                b.1
            );
        }
    }

    assert!(
        routed.overlaps.is_empty(),
        "block RAMs that cannot both be used: {:?}",
        routed.overlaps
    );
}

/// `ip/memory/fifo_sync` on a part, at three depths, which is the thing a
/// distributed RAM was needed for.
///
/// Until the `lutram` bel existed this design could not be placed at all —
/// `the design needs 2 lutram site(s) and the part has 0`, at every depth,
/// while `synthesize_for` succeeded, which is why the library test passed
/// and nobody noticed. What it takes now, measured:
///
/// | Depth | `TRELLIS_DPR16X4` | Logic tiles they take | Bits they cost |
/// |---|---|---|---|
/// | 16 | 2 | 2 | 194 |
/// | 32 | 4 | 4 | 388 |
/// | 64 | 8 | 8 | 776 |
///
/// 97 bits each, and that number is not this flow's invention: it is what
/// `ecppack` writes for all 111 distributed RAMs in this board's own
/// bitstreams, measured by
/// `what_lattices_own_packer_writes_for_a_distributed_ram`. One `MODE` bit
/// for three slices, four zeroed 16-bit content words, and the `RAMW`
/// slice's two zeroed words that nothing ever reads.
///
/// Two assertions carry the weight. The **slice relationship**: a RAM is
/// slices A, B and C of one logic tile, so no lookup table may share a tile
/// with one, and a placement that broke that would produce a bitstream
/// which loads, asserts `DONE` and computes nothing — the lookup table's
/// truth table and the RAM's contents are the same `INIT` words. And
/// **every bit decodes**: every set bit of the finished image resolves
/// through the database into a feature it names, with nothing left over,
/// and the arcs those bits select are exactly the arcs the router chose.
#[test]
#[cfg(all(feature = "verilog", feature = "synth"))]
fn a_distributed_ram_places_routes_and_every_bit_of_it_decodes() {
    let Some(root) = chipdb() else { return };
    let db = trellis::open(&Disk(root), "", PART).unwrap();
    let fabric = db.load(&TrellisOptions::new()).unwrap();
    // Two compositions of this die hold a `PLC2` — the plain one, 2860
    // positions of it, and `PLC2+TAP_DRIVE`, 176 — and each declares one
    // distributed RAM, which is the 3036 `lutram` sites
    // `the_database_describes_one_part_of_the_ecp5_family` counts.
    assert_eq!(
        fabric.stats.dprams,
        2,
        "every composition that holds a `PLC2` holds one `{}`",
        trellis::DPRAM_BEL
    );

    // The fixed relationship between the three slices, read out of the
    // database rather than believed: `SLICEA.MODE = DPRAM`,
    // `SLICEB.MODE = DPRAM` and `SLICEC.MODE = RAMW` are the **same single
    // bit** of a `PLC2`, and slice D has no such mode at all. That is why a
    // logic tile holds exactly one distributed RAM and why it costs six of
    // the tile's eight lookup tables.
    let plc2 = db.tile_database("PLC2").expect("the logic tile");
    let a = plc2
        .enum_bits("SLICEA.MODE", "DPRAM")
        .expect("SLICEA DPRAM");
    let b = plc2
        .enum_bits("SLICEB.MODE", "DPRAM")
        .expect("SLICEB DPRAM");
    let c = plc2.enum_bits("SLICEC.MODE", "RAMW").expect("SLICEC RAMW");
    assert_eq!(a, b, "slices A and B enter DPRAM mode together");
    assert_eq!(a, c, "and slice C enters RAMW mode with them");
    assert_eq!(a.len(), 1, "and it is one bit: {a:?}");
    assert_eq!(
        (a[0].frame, a[0].bit, a[0].inverted),
        (50, 11, false),
        "F50B11"
    );
    assert!(
        plc2.enum_bits("SLICED.MODE", "DPRAM").is_none()
            && plc2.enum_bits("SLICED.MODE", "RAMW").is_none(),
        "slice D has neither mode, so it stays available"
    );

    for (depth, rams) in [(16u32, 2usize), (32, 4), (64, 8)] {
        let top = format!("testdata/fpga/ecp5/fifo_sync_{depth}.v");
        let rcf = format!("testdata/fpga/ecp5/fifo_sync_{depth}.rcf");
        let (bits, stream, pads, routing, _, routed) = compile_all(
            &fabric,
            &[&top, "ip/memory/fifo_sync/rtl/fifo_sync.v"],
            &rcf,
        );

        // ---- what was placed ----
        let lutrams: Vec<usize> = routed
            .netlist
            .instances
            .iter()
            .enumerate()
            .filter(|(_, i)| i.kind == "lutram")
            .map(|(index, _)| index)
            .collect();
        assert_eq!(
            lutrams.len(),
            rams,
            "depth {depth}: {rams} distributed RAM(s) of 16 words by 4 bits"
        );
        for index in &lutrams {
            assert_eq!(
                routed.netlist.instances[*index].primitive,
                "TRELLIS_DPR16X4"
            );
        }
        assert_eq!(
            routed.rams, rams,
            "depth {depth}: every one of them got its mode and its contents written"
        );

        // ---- the slice relationship, honoured ----
        let mut ram_tiles = std::collections::BTreeSet::new();
        for index in &lutrams {
            let site = routed.placement.site_of(*index).expect("placed");
            ram_tiles.insert(routed.graph.sites[site].tile);
        }
        assert_eq!(
            ram_tiles.len(),
            rams,
            "depth {depth}: one distributed RAM per logic tile, never two"
        );
        // Six of the eight, and exactly those six: slice D stays available,
        // which is what nextpnr's `pack_dram` leaves free too. A lookup
        // table in a RAM's tile is legal on `SLICED.K0` or `SLICED.K1` and
        // on nothing else.
        for (index, instance) in routed.netlist.instances.iter().enumerate() {
            if instance.kind != "lut" {
                continue;
            }
            let site = routed.placement.site_of(index).expect("placed");
            let site = &routed.graph.sites[site];
            if !ram_tiles.contains(&site.tile) {
                continue;
            }
            assert!(
                !trellis::DPRAM_BLOCKS.contains(&site.bel.as_str()),
                "depth {depth}: `{}` is a lookup table at {}, which a distributed RAM in that \
                 tile *is*",
                instance.name,
                site.name
            );
            assert!(
                site.bel.starts_with("SLICED."),
                "depth {depth}: `{}` at {} — only slice D is left of a tile with a RAM in it",
                instance.name,
                site.name
            );
        }
        // Said the other way round, which is the assertion that would catch
        // a legaliser that simply never looked: every one of the six bels a
        // RAM consumes is empty in every tile that holds one.
        for (index, site) in routed.graph.sites.iter().enumerate() {
            if !ram_tiles.contains(&site.tile)
                || !trellis::DPRAM_BLOCKS.contains(&site.bel.as_str())
            {
                continue;
            }
            assert!(
                routed.placement.instance_at(index).is_none(),
                "depth {depth}: {} holds `{}` and its tile holds a distributed RAM",
                site.name,
                routed.netlist.instances[routed.placement.instance_at(index).unwrap()].name
            );
        }

        // ---- it routed, and the clock went where a clock goes ----
        let io = routed
            .netlist
            .instances
            .iter()
            .filter(|i| i.kind == "io")
            .count();
        assert_eq!(pads, io, "depth {depth}: every pad configured");
        assert!(
            routed.clocks.off_network.is_empty(),
            "depth {depth}: {:?}",
            routed.clocks.off_network
        );
        assert!(
            routed.dropped.is_empty(),
            "depth {depth}: {:?}",
            routed.dropped
        );
        assert_eq!(routing.signals, routed.netlist.routable().len());

        // ---- what the RAMs cost, to the bit ----
        assert_eq!(
            routed.ram_only.ones(),
            97 * rams,
            "depth {depth}: 97 bit(s) per distributed RAM — one MODE bit, four zeroed content \
             words and the RAMW slice's two"
        );
        assert!(
            bits.ones() > routed.ram_only.ones(),
            "depth {depth}: and they are a part of the design's image, not all of it"
        );

        // ---- every bit decodes, and nothing is unexplained ----
        let decoded = db.decode(&stream.cram);
        assert_eq!(
            decoded.bits,
            stream.cram.count_ones(),
            "depth {depth}: the decoder and the writer disagree about how many bits are set"
        );
        assert_eq!(
            decoded.unexplained,
            0,
            "depth {depth}: {} of {} bit(s) belong to no feature the database names:\n{}",
            decoded.unexplained,
            decoded.bits,
            decoded.to_text()
        );
        let (selected, unresolved) = db.resolved_arcs(&decoded);
        assert!(unresolved.is_empty(), "depth {depth}: {unresolved:?}");
        assert_eq!(
            selected,
            chosen_with_carry(&fabric, &routed),
            "depth {depth}: the bits select connections the router did not choose, or miss ones \
             it did"
        );
        // And the decoding names the RAM itself: three `MODE` fields per
        // tile that holds one, which the database reports as the one bit
        // they share.
        let modes = decoded
            .enums
            .iter()
            .filter(|(at, field, value)| {
                ram_tiles.contains(at) && field.ends_with(".MODE") && value != "LOGIC"
            })
            .count();
        assert_eq!(
            modes,
            3 * rams,
            "depth {depth}: SLICEA.MODE, SLICEB.MODE and SLICEC.MODE in each RAM's tile"
        );
    }
}

/// A design whose distributed RAMs and whose flip-flops want the same
/// tile's set/reset wires, which the router used to refuse.
///
/// `testdata/fpga/ecp5/lutram_reset_64.v` is four 64-word FIFOs — 32
/// `TRELLIS_DPR16X4` and about ninety flip-flops — with **two** reset
/// nets. Before the placer knew what a distributed RAM does to a tile's
/// control wires this design did not build at all:
///
/// ```text
/// routing did not converge: 1 node(s) are still oversubscribed after
/// 40 iteration(s), worst at X24Y3/LSR1 (2 signals)
/// ```
///
/// `LSR1` is one of a logic tile's two set/reset wires and a distributed
/// RAM's write enable is *joined* to it — `WRE0_SLICE` and `WRE1_SLICE`
/// are `.fixed_conn`s off `LSR1`, with no mux to choose with — so a tile
/// holding a RAM has one reset wire left and can carry one reset net. The
/// placer put flip-flops of both domains in one such tile and the router
/// was then asked to do something the fabric cannot.
///
/// What this test pins is the **weak** rule and not the strong one. It
/// asserts that a RAM's tile still holds flip-flops, that they may share
/// the RAM's own write clock, and that what is bounded is the number of
/// *distinct* signals wanting one pool of wires — which is what
/// `what_lattices_own_packer_writes_for_a_distributed_ram` measured in
/// `ecppack`'s own output.
///
/// # What it would not catch
///
/// It would not catch a placer that solved this by simply refusing to put
/// anything in a RAM's tile: that also routes, and it is the wrong answer.
/// The `flops_in_ram_tiles` assertion below is there for exactly that, and
/// it is why the number is asserted to be large rather than merely
/// non-zero — 41 of the design's 88 flip-flops are in a RAM's tile here,
/// and all 41 of them have a reset.
///
/// The strong rule was measured on this very design rather than argued
/// about: with a RAM blocking its tile's eight flip-flops as well as its
/// six lookup tables, the design still builds, on **the same 57 tiles**
/// and with 6698 pips against 6790. So on this design the weak rule buys
/// nothing, and that is worth saying plainly: what it buys is flip-flop
/// *capacity*, eight sites per RAM tile, which a design bound by its
/// lookup tables — as this one is, with 226 of them — never spends.
#[test]
#[cfg(all(feature = "verilog", feature = "synth"))]
fn a_distributed_ram_and_two_reset_domains_share_a_die() {
    let Some(root) = chipdb() else { return };
    let db = trellis::open(&Disk(root), "", PART).unwrap();
    let fabric = db.load(&TrellisOptions::new()).unwrap();
    // Placed by the seeded anneal, the flow's default before 2026-12-14,
    // because the counts below are that placement's: `trellis::place_options`
    // places it differently (7 flip-flops in a RAM's tile, under the bound of 8). See `docs/fpga-placement.md`, "The other
    // fabrics".
    let (_, stream, _, routing, _, routed) = compile_placed(
        &fabric,
        &[
            "testdata/fpga/ecp5/lutram_reset_64.v",
            "ip/memory/fifo_sync/rtl/fifo_sync.v",
        ],
        "testdata/fpga/ecp5/lutram_reset_64.rcf",
        &reticle::fpga::place::PlaceOptions::default(),
    );
    // That `compile_all` returned at all is the headline: it unwraps
    // `route`, and this is the design that did not converge.
    assert_eq!(routing.signals, routed.netlist.routable().len());

    let site_of =
        |index: usize| &routed.graph.sites[routed.placement.site_of(index).expect("placed")];
    let signal_of = |index: usize, role: &str| -> Option<usize> {
        routed
            .netlist
            .pins
            .iter()
            .find(|pin| pin.instance == index && pin.role == role)
            .and_then(|pin| pin.signal)
    };

    // The RAMs, and the write-enable signal each one puts on its tile's
    // `LSR1`.
    let mut rams: std::collections::BTreeMap<(u32, u32), usize> = Default::default();
    for (index, instance) in routed.netlist.instances.iter().enumerate() {
        if instance.kind != "lutram" {
            continue;
        }
        let we = signal_of(index, "we").expect("a distributed RAM's write enable is a signal");
        assert!(
            rams.insert(site_of(index).tile, we).is_none(),
            "one distributed RAM per logic tile"
        );
    }
    assert_eq!(rams.len(), 32, "four 64-word FIFOs of eight RAMs each");

    // Every flip-flop of a RAM's tile, and what it wants on the two wires
    // the RAM left it one of.
    let mut flops_in_ram_tiles = 0usize;
    let mut with_a_reset = 0usize;
    let mut sharing_the_write_clock = 0usize;
    let mut resets: std::collections::BTreeMap<(u32, u32), std::collections::BTreeSet<usize>> =
        Default::default();
    for (index, instance) in routed.netlist.instances.iter().enumerate() {
        if instance.kind != "ff" {
            continue;
        }
        let tile = site_of(index).tile;
        let Some(we) = rams.get(&tile) else { continue };
        flops_in_ram_tiles += 1;
        if let Some(reset) = signal_of(index, "rst") {
            with_a_reset += 1;
            resets.entry(tile).or_default().insert(reset);
        }
        if signal_of(index, "clk") == Some(*we) {
            // Not expected here — a write enable is not a clock — but the
            // question is asked of the clock the same way below.
            sharing_the_write_clock += 1;
        }
    }
    assert_eq!(sharing_the_write_clock, 0);
    // The point of the weak rule: a RAM's tile keeps its flip-flops.
    //
    // The bound was 16 until the ECP5 learnt its carry chain, and it is 8
    // now because **this design got smaller**: its four FIFOs' pointers
    // used to be lookup tables and flip-flops spread through the RAM
    // tiles and are a `CCU2C` chain of their own now, so the annealer has
    // less to pack in beside a RAM. 13 land there as this is written.
    // What the assertion is for has not changed and is not weakened: a
    // rule that emptied a RAM's tile would route too and would be the
    // wrong rule.
    assert!(
        flops_in_ram_tiles >= 8,
        "only {flops_in_ram_tiles} flip-flop(s) landed in a RAM's tile. A rule that emptied a \
         RAM's tile would route too, and it would be the wrong rule: `ecppack` puts a flip-flop \
         in 79 of the 111 RAM tiles of this board's own bitstreams"
    );
    assert!(
        with_a_reset > 0,
        "no flip-flop with a reset shares a RAM's tile, so this design no longer exercises the \
         thing it was written for"
    );
    // And the constraint itself, said as the fabric says it: a tile's two
    // set/reset wires carry at most two signals, and a distributed RAM has
    // already spent one of them.
    for (tile, mut wanted) in resets {
        let we = rams[&tile];
        wanted.insert(we);
        assert!(
            wanted.len() <= 2,
            "X{}Y{} wants {} distinct signal(s) on LSR0 and LSR1, which are two wires: {:?}",
            tile.0,
            tile.1,
            wanted.len(),
            wanted
                .iter()
                .map(|s| routed.netlist.signals[*s].name.as_str())
                .collect::<Vec<_>>()
        );
        assert_eq!(
            wanted.len(),
            2,
            "X{}Y{} holds a RAM and a resettable flip-flop, so both wires are spoken for",
            tile.0,
            tile.1
        );
    }

    // ---- placement quality ----
    let tiles: std::collections::BTreeSet<(u32, u32)> = (0..routed.netlist.instances.len())
        .filter(|index| routed.netlist.instances[*index].kind != "io")
        .map(|index| site_of(index).tile)
        .collect();
    assert_eq!(
        tiles.len(),
        76,
        "logic tiles the design occupies. **This was 65 before the ECP5 inferred a carry chain**, \
         and the eight it lost are the four FIFOs' pointers: a `cnt + 1` used to be lookup tables \
         and an XOR per bit and is three `CCU2C` plus a share of two constant lookup tables now, \
         so the design has fewer cells to pack. \
         \
         It read 58 while the carry chain had a placer mechanism of its own, which anchored a \
         chain on its first *site* and walked the fabric's links from there. The mechanism it \
         has now is `fpga::place`'s `build_clusters`, which was written for the 7-series \
         `CARRY4`, covers this fabric unmodified, and anchors a rigid group on a *tile* and \
         tries every slice of it — and on this design that finds a placement one tile tighter. \
         Measured both ways on this test; neither number is a budget. \
         \
         Before any of that it was 57 under the die-wide annealing schedule — the same count \
         for a different reason, and the paragraph below is still about that comparison, \
         and the eight extra tiles are a gain and not a loss: the same design's wirelength went \
         from 2668 to 1289 and its routing from 6790 pips to 6396, because the old annealer \
         improved nothing at all on this design and the placement it kept was the legaliser's, \
         which packs tightly and wires long. See `docs/fpga-placement.md`. \
         \
         The comparison this number was first written for is about the RAM rule and not about \
         the schedule, and it still reads: the strong rule — a distributed RAM blocks its tile's \
         eight flip-flops as well as its six lookup tables — needed the **same** 57 tiles and \
         6698 pips against the weak rule's 6790, measured on this design under that schedule. So \
         the weak rule bought nothing in tiles here, and saying so is the honest answer: this \
         design is bound by its 226 lookup tables and not by its flip-flops, and a RAM's tile \
         keeps two lookup tables either way. What the weak rule buys is **capacity** — the eight \
         flip-flop sites of every tile that holds a RAM, 24288 of them on this part — which is \
         what a design with 530 RAMs and a thousand flip-flops spends and this one does not. \
         **It is 63 now, six more, and the placer is why.** `feat(place): the legaliser joins a \
         slice before it opens one` and `perf(place): a large net is a star` changed how this \
         netlist packs. Attributed by measurement and not by reading: the count is 63 with \
         `synth::proc`'s balanced case enable switched off as well as on, so the synthesiser is \
         not what moved it. Six tiles wider is the opposite direction to the paragraph above and \
         is recorded, not defended — nothing here has measured whether the wirelength and the \
         pip count paid for them, and until something does this is a number that moved and not a \
         number that improved. **18 October 2026:** the placer and the router moved it again, to 74, on `perf(place): the anneal starts as wide as legalisation moved a cell`, `perf(route): a free first pass, a box from the second, and a charge of two a tile` and `perf(xray): a wire costs the router one, not one per tile it crosses`. Attributed by running these three tests on `origin/master` alone in a worktree, where they fail with the same numbers. Eleven tiles wider \
         again, and the same caveat stands: nothing here has measured what it bought. \
         **1 November 2026:** 80, six wider again, and this one was found by a gate rather \
         than by the change that caused it -- it was already failing on `d3ac709` before \
         anything in this round was written, and CI had not seen it because CI has no \
         prjtrellis database and the test skips. Attributed to the placer and router work \
         between `589cbe0` and `d3ac709` by running this test in a worktree at `d3ac709`, \
         where it fails with the same 80 against the same 74. Not attributed to any one of \
         those commits, and not defended: the caveat above has not moved either, and nothing \
         here has measured what any of the six bought \
         **14 November 2026:** 76, four tighter, found again by a gate and not by the \
         change: it fails the same way on `origin/master` at `0791b357` alone, in a worktree, and \
         the database was only fetched on this machine that day, so it had been skipping here as \
         well as on CI. Attributed to the placer, router and timing work between `d3ac709` and \
         `0791b357` -- the Vivado-parity rounds, which change the shared placer -- and not to any \
         one commit. Narrower for once, and the same caveat: nothing here has measured what the \
         four tiles cost or bought"
    );

    // ---- every bit decodes, and nothing is unexplained ----
    let decoded = db.decode(&stream.cram);
    assert_eq!(decoded.bits, stream.cram.count_ones());
    assert_eq!(
        decoded.unexplained, 0,
        "{} of {} bit(s) belong to no feature the database names",
        decoded.unexplained, decoded.bits
    );
    let (selected, unresolved) = db.resolved_arcs(&decoded);
    assert!(unresolved.is_empty(), "{unresolved:?}");
    assert_eq!(
        selected,
        chosen_with_carry(&fabric, &routed),
        "the bits select connections the router did not choose, or miss ones it did"
    );
    assert!(routed.dropped.is_empty(), "{:?}", routed.dropped);
    assert!(
        routed.clocks.off_network.is_empty(),
        "{:?}",
        routed.clocks.off_network
    );
}

/// What the database describes, measured rather than believed. These are
/// the numbers `docs/fpga-trellis.md` quotes.
#[test]
fn the_database_describes_one_part_of_the_ecp5_family() {
    let Some(root) = chipdb() else { return };
    let db = trellis::open(&Disk(root), "", PART).unwrap();
    assert_eq!(db.device().name, PART);
    assert_eq!(db.device().idcode, IDCODE);
    assert_eq!(db.device().format.frames, FRAMES);
    assert_eq!(db.device().format.bits_per_frame, BITS_PER_FRAME);
    assert_eq!(db.device().format.bytes_per_frame(), 74);
    // 73 columns by 51 rows, from `max_col` and `max_row`.
    assert_eq!((db.device().width(), db.device().height()), (73, 51));
    // Three packages, and the one a Cynthion has.
    assert_eq!(
        db.packages(),
        vec!["CABGA256", "CABGA381", "CSFBGA285", "TQFP144"],
        "the package names are upper case and have no hyphen, unlike `devices.json`'s"
    );
    // 4312 tiles of 134 distinct types. The family ships 185 `bits.db`
    // files; this part's grid uses 134 of them.
    assert_eq!(db.size(), (4312, 134));

    let fabric = db.load(&TrellisOptions::new()).unwrap();
    let stats = fabric.stats;
    assert_eq!(stats.tiles, 4312);
    // Every position of the 73x51 grid holds at least one tile.
    assert_eq!(stats.positions, 73 * 51);
    assert_eq!(stats.shared_positions, 480);
    assert_eq!(
        stats.most_windows, 6,
        "the most tiles Project Trellis puts at one position"
    );
    assert_eq!(stats.tile_types, 129, "one per composition of a position");
    assert_eq!(
        u64::from(stats.frames) * u64::from(stats.bits_per_frame),
        4_476_704,
        "the measured size of the fabric"
    );
    assert_eq!(stats.balls, 197, "balls the caBGA-256 map names");
    assert_eq!(
        stats.pads, 197,
        "56 on the top edge, 64 each on the left and the right, 13 on the bottom"
    );
    // **Nothing is left out any more**, and that is worth an assertion of
    // its own rather than a zero nobody reads: every ball `iodb.json` names
    // for this package is on one of the four edges, every one of them has
    // its tiles where its edge's rule says, and every one has a bank in
    // `pio_metadata`. Before the left and bottom edges were described, 77
    // balls — every pin of the TARGET USB transceiver, the HyperRAM, the
    // three VBUS switches and the SPI flash among them — were in the
    // package's map and in no fabric.
    assert_eq!(stats.pads_skipped, 0, "no ball of this package is left out");

    // ---- the interconnect, measured ----
    //
    // These are the numbers `docs/fpga-trellis.md` quotes for the size of
    // the routing graph, and they are all `bits.db` arithmetic: 171 632
    // `.mux` sources and 14 614 `.fixed_conn`s declared over 129 tile
    // types, which expand to one graph edge per tile of each type.
    assert_eq!(stats.globals, 467, "wires that reach the whole die");
    assert_eq!(stats.wires, 1_095_958);
    assert_eq!(stats.arcs, 171_632);
    assert_eq!(stats.fixed, 14_614);
    // The clock network's own numbers. The joins are the connections
    // `bits.db` states nowhere because the network's wires carry the same
    // name in every tile they cross, so they come out of `globals.json`'s
    // geometry instead; `trellis::ClockNetwork` says which three hops they
    // are and why there is no fourth.
    assert_eq!(stats.clock_networks, 16, "G_HPBX0000 to G_HPBX1500");
    assert_eq!(stats.joins, 58_928);
    assert_eq!(
        stats.buffers, 56,
        "twelve at the top, fourteen on each side, sixteen at the bottom"
    );
    assert_eq!(
        stats.clears, 4425,
        "`.mux` sources of this die's tile types that want a bit clear"
    );
    assert_eq!(
        stats.clear_collisions, 6,
        "six of them share their set bits with another source of the same tile type that wants \
         different bits clear. Those are indistinguishable in a finished bitstream whatever is \
         recorded, so only what the two agree about is kept and the number is pinned here rather \
         than hidden: it is what the check in `dropped_clear_bits` cannot see"
    );
    assert_eq!(stats.luts, 16, "eight per composition that has a PLC2");
    assert_eq!(stats.ffs, 16, "and eight flip-flops beside them");
    assert_eq!(
        stats.references_off_the_grid, 3840,
        "a neighbour's wire beyond the edge of the die, which is not an error"
    );
    // The text form is what a document quotes, so it has to hold the
    // numbers rather than a summary of them.
    let text = stats.to_text();
    assert!(text.contains("configuration bits: 4476704"), "{text}");
    assert!(text.contains("tiles: 4312"), "{text}");
    assert!(text.contains("programmable connections: 171632"), "{text}");
    assert!(text.contains("clock networks: 16"), "{text}");

    // And what the graph costs, which is what decides whether a whole die
    // fits. It does, comfortably, which is the surprise: the 7-series
    // fabric needed a region and a pip limit to be loadable at all and this
    // one is a third of a gigabyte.
    let graph = fabric.arch.build_graph();
    assert_eq!(
        graph.nodes.len(),
        1_096_425,
        "467 globals and the rest tile wires"
    );
    assert_eq!(
        graph.pips.len(),
        8_211_900 + 58_928,
        "the declared connections, plus the clock network's implicit joins"
    );
    assert_eq!(
        graph.dangling, 53_632,
        "edges that leave the grid, which happens at all four edges — and not one of the clock \
         network's joins, every one of which was checked against the grid before it was declared"
    );
    assert_eq!(
        graph.bit_patterns(),
        3536,
        "distinct bit patterns, interned once for the whole die"
    );
    assert_eq!(
        graph.site_counts(),
        vec![
            // One block RAM per `DP16KD` of the part, which is what the
            // datasheet says the 25F — the same die — has. Nine tile types
            // repeat along each of the two EBR rows and hold four blocks
            // between them, and only the four that carry a block's 116
            // `.fixed_conn`s get a bel; see `trellis::BramSite`.
            ("bram".to_owned(), 56),
            // Four carry cells per logic tile, one per slice, and 3036
            // tiles: a `CCU2C` is **one** slice, where a distributed RAM
            // is three, because `SLICE<l>.MODE = CCU2` is four separate
            // two-bit fields where `DPRAM`/`RAMW` is one shared bit. All
            // three of the vendor's own bitstreams put one, two, three or
            // four of them in a tile. See `trellis::CARRY_MODE`.
            ("carry".to_owned(), 12_144),
            ("ff".to_owned(), 24_288),
            ("gb".to_owned(), 56),
            // One `io` site per ball the package names, now that all four
            // edges are described.
            ("io".to_owned(), 197),
            ("lut".to_owned(), 24_288),
            // One distributed RAM per logic tile, and 24288 / 8 is 3036 of
            // them: a `TRELLIS_DPR16X4` is three slices of one tile, so a
            // tile can hold exactly one. See `trellis::DPRAM_PINS`.
            ("lutram".to_owned(), 3036)
        ]
    );
    // ---- and what the *part number* is specified to have ----
    //
    // **These two sets of numbers disagree on purpose, and this is where
    // they meet.** Everything above is the die; Lattice's Table 1.1
    // (`FPGA-DS-02012-3.4`) gives the LFE5U-12 half of it for logic —
    // 12k LUTs against the LFE5U-25's 24k — and 32 of its 56 sysMEM
    // blocks. The 12F and the 25F are one die and Project Trellis carries
    // one database for both (see
    // `the_same_die_serves_two_parts_and_only_the_idcode_differs`), so a
    // 12F build is placed on all of it.
    //
    // A build that crosses the specified figure is `F0400`, a warning,
    // because the sites exist and *which* of them the part number covers
    // is stated in no database here. `tests/fpga_flow.rs`'s
    // `the_ecp5_12f_is_specified_at_half_the_die_it_shares_with_the_25f`
    // pins the data sheet's side on its own, with no database needed; this
    // is the assertion that the two sides are the factors apart they
    // should be.
    let part = reticle::fpga::target("ecp5-12f-CABGA256").expect("the 12F");
    let specified = |name: &str| part.specified_count(name).expect(name) as usize;
    let enumerated = |kind: &str| {
        graph
            .site_counts()
            .into_iter()
            .find(|(k, _)| k == kind)
            .expect(kind)
            .1
    };
    assert_eq!((specified("LUT4"), enumerated("lut")), (12_144, 24_288));
    assert_eq!(
        (specified("TRELLIS_FF"), enumerated("ff")),
        (12_144, 24_288)
    );
    assert_eq!(
        (specified("TRELLIS_DPR16X4"), enumerated("lutram")),
        (1518, 3036)
    );
    // Block RAM is the one that is not a factor of two, which is why the
    // uncovered part of the die cannot be a geometric half of it.
    assert_eq!((specified("DP16KD"), enumerated("bram")), (32, 56));
    // A ratio between two sizes in one process, not a wall clock: the
    // whole-die graph is under a kilobyte per node, which is what makes it
    // fit at all.
    assert!(
        graph.heap_bytes() / graph.nodes.len() < 1024,
        "{} bytes for {} nodes",
        graph.heap_bytes(),
        graph.nodes.len()
    );
}

/// The identifier check, which on this family is not a nicety: the
/// LFE5U-12F and the LFE5U-25F are the same die, and only the identifier
/// tells them apart.
///
/// `devices.json` is where that is visible: the two entries differ in the
/// `idcode` field and in nothing else. Only the 12F's per-part files are
/// in the pinned download — they would be a second copy of the same bytes
/// — so this reads the shared file rather than opening both parts.
#[test]
fn the_same_die_serves_two_parts_and_only_the_idcode_differs() {
    let Some(root) = chipdb() else { return };
    let text = std::fs::read_to_string(format!("{root}/devices.json")).unwrap();
    let parts = trellis::parse::devices(&text).unwrap();
    let find = |name: &str| {
        parts
            .iter()
            .find(|d| d.name == name)
            .unwrap_or_else(|| panic!("no {name} in devices.json"))
            .clone()
    };
    let twelve = find("LFE5U-12F");
    let twenty_five = find("LFE5U-25F");
    assert_eq!(twelve.idcode, 0x2111_1043);
    assert_eq!(twenty_five.idcode, 0x4111_1043);
    // Everything else about them is the same, which is the point.
    assert_eq!(twelve.format, twenty_five.format);
    assert_eq!(twelve.max_row, twenty_five.max_row);
    assert_eq!(twelve.max_col, twenty_five.max_col);
    assert_eq!(twelve.packages, twenty_five.packages);
    // And the prefix that picks out the wires only some dice have is the
    // same for both, because it is a property of the die.
    assert_eq!(twelve.chip_prefix(), "25K_");
    assert_eq!(twenty_five.chip_prefix(), "25K_");
    // The 45F is a different die and says so.
    assert_eq!(find("LFE5U-45F").chip_prefix(), "45K_");

    let Some(fabric) = open() else { return };
    fabric.check_idcode(0x2111_1043).unwrap();
    let err = fabric.check_idcode(0x4111_1043).unwrap_err();
    assert!(err.to_string().contains("0x41111043"), "{err}");
}

/// Each of Great Scott Gadgets' three bitstreams for this board is read
/// and written back **identical byte for byte**.
///
/// That is the whole check on the container, and it is a strong one: a
/// wrong compression dictionary, a wrong frame order, a wrong bit packing
/// or one wrong check word out of 7562 all fail it.
#[test]
fn the_reference_bitstreams_round_trip_byte_for_byte() {
    let Some(analyzer) = reference("analyzer") else {
        return;
    };
    // The measurements, so the module header's table cannot drift.
    let expected = [
        ("analyzer", 238_282usize, 250_001usize, 9usize),
        ("selftest", 112_303, 27_006, 0),
        ("facedancer", 399_402, 424_160, 44),
    ];
    for (name, bytes, ones, brams) in expected {
        let Some(file) = (if name == "analyzer" {
            Some(analyzer.clone())
        } else {
            reference(name)
        }) else {
            continue;
        };
        assert_eq!(file.len(), bytes, "{name} is not the file this pins");
        let stream =
            Ecp5Stream::parse(&file, &formats).unwrap_or_else(|err| panic!("{name}.bit: {err}"));
        assert_eq!(stream.idcode, IDCODE, "{name} is for another part");
        assert!(stream.was_compressed, "{name} is compressed");
        assert_eq!(stream.cram.count_ones(), ones, "{name}: set bits");
        assert_eq!(stream.bram.len(), brams, "{name}: block RAM blocks");
        assert_eq!(
            stream.metadata,
            vec!["Part: LFE5U-12F-8CABGA256".to_owned()]
        );
        assert_eq!(
            stream.to_bytes(true),
            file,
            "{name}.bit does not come back out the way it went in"
        );
    }
}

/// **The check that turns a rule into a measurement.** All six of a
/// Cynthion's FPGA LEDs are outputs in the board's own analyzer gateware,
/// so every bit this crate would set to make one an output must already be
/// set, at the same absolute frame, in a bitstream Lattice's own packer
/// wrote.
///
/// What that settles is the part nothing else could: which tile at which
/// position holds a pad's configuration. It is nextpnr's rule — side A's
/// tiles at the ball's column, side B's one column east — and it is the
/// kind of rule that is easy to get one column wrong and impossible to
/// notice, because a bitstream with a pad configured next door still
/// loads and still asserts `DONE`.
#[test]
fn the_led_pads_are_where_this_boards_own_gateware_has_them() {
    let Some(fabric) = open() else { return };
    let Some(file) = reference("analyzer") else {
        return;
    };
    let gateware = Ecp5Stream::parse(&file, &formats).unwrap();

    for (led, ball) in LEDS {
        let pad = fabric
            .pad(ball)
            .unwrap_or_else(|| panic!("no pad at {ball}"));
        // Six bits in the pad tile and two in the tile one row south.
        assert_eq!(pad.output_pad_bits.len(), 6, "LED{led} {ball}");
        assert_eq!(pad.output_pic_bits.len(), 2, "LED{led} {ball}");
        for (what, at, bits) in [
            ("the pad tile", pad.pad_at, &pad.output_pad_bits),
            ("the tile one row south", pad.pic_at, &pad.output_pic_bits),
        ] {
            for bit in bits {
                let (frame, index) = fabric
                    .frames
                    .locate(at, *bit)
                    .unwrap_or_else(|| panic!("LED{led}: {bit:?} is outside {at:?}"));
                assert!(
                    gateware.cram.get(frame, index),
                    "LED{led} ({ball}, side {}, bel {:?}): F{frame}B{index} of {what} is set by \
                     this crate for an output and is clear in the board's own gateware, which \
                     drives this LED. The tile rule is wrong.",
                    pad.side,
                    pad.bel
                );
            }
        }
        // The ties are *not* expected to agree: the gateware routes a
        // signal into the data wire where this crate ties a constant, so
        // both of its constant-mux bits are clear there. Asserting that
        // keeps the comparison above honest about what it covers.
        for bit in pad.low_bits.iter().chain(&pad.high_bits) {
            let (frame, index) = fabric.frames.locate(pad.cib_at, *bit).unwrap();
            assert!(
                !gateware.cram.get(frame, index),
                "the gateware drives LED{led} from logic, so it ties nothing"
            );
        }
        // Tying high and tying low are different bits.
        assert_ne!(pad.low_bits, pad.high_bits);
    }
}

/// Every pad lands at a distinct site, its bits are where its edge's rule
/// says, and the tile it sits in owns the three wires its buffer presents.
///
/// That last clause is what a routed design added. A pad's *bits* and a
/// pad's *bel* are at different positions on both of these edges, and while
/// nothing routed only the bits mattered.
#[test]
fn a_pads_bel_is_at_its_ball_and_its_bits_are_where_the_edge_rule_says() {
    let Some(fabric) = open() else { return };
    let graph = fabric.arch.build_graph();
    let mut seen: Vec<(u32, u32, char)> = Vec::new();
    let mut top = 0usize;
    let mut right = 0usize;
    let mut left = 0usize;
    let mut bottom = 0usize;
    for pad in &fabric.io {
        assert!(
            !seen.contains(&(pad.bel.0, pad.bel.1, pad.side)),
            "two balls claim {}",
            pad.site_name()
        );
        seen.push((pad.bel.0, pad.bel.1, pad.side));
        // Every pad's own site name round trips through the ball map.
        let name = pad.site_name();
        assert_eq!(fabric.arch.site_of_pin(&pad.ball), Some(name.as_str()));
        assert_eq!(fabric.pad_of_site(&name).map(|p| &p.ball), Some(&pad.ball));
        // The tiles it needs really exist at those positions.
        for at in [pad.bel, pad.pad_at, pad.pic_at, pad.cib_at] {
            assert!(
                fabric.arch.tile_at(at.0, at.1).is_some(),
                "{} wants a tile at {at:?}",
                pad.ball
            );
        }
        // And the bel really is a site, with all three of its pins wired.
        let site = graph.site(&name).expect("the bel becomes a site");
        for role in ["dout", "oe", "din"] {
            assert!(site.pin(role).is_some(), "{} has no {role}", pad.ball);
        }
        assert!(site.pin("pad").is_none(), "a ball is not a wire");
        match pad.edge {
            trellis::Edge::Top => {
                top += 1;
                assert_eq!(pad.bel.1, 0);
                assert_eq!(pad.pad_at, (pad.bel.0 + u32::from(pad.side == 'B'), 0));
                assert_eq!(pad.pic_at, (pad.pad_at.0, 1));
            }
            trellis::Edge::Right => {
                right += 1;
                assert_eq!(pad.bel.0, fabric.arch.width - 1);
                assert_eq!(pad.pad_at, (pad.bel.0, pad.bel.1 + 1));
                let south = if matches!(pad.side, 'A' | 'B') { 0 } else { 2 };
                assert_eq!(pad.pic_at, (pad.bel.0, pad.bel.1 + south));
            }
            // The left edge takes the right edge's rows unchanged — not
            // mirrored, which is the thing a reader will expect and which
            // would have been wrong. Only the column differs.
            trellis::Edge::Left => {
                left += 1;
                assert_eq!(pad.bel.0, 0);
                assert_eq!(pad.pad_at, (0, pad.bel.1 + 1));
                let south = if matches!(pad.side, 'A' | 'B') { 0 } else { 2 };
                assert_eq!(pad.pic_at, (0, pad.bel.1 + south));
                // And its `CIB` is one column *east*, from the buffer's own
                // `JPADDO<s> <- E1_JA0`, where the right edge's is west.
                assert_eq!(pad.cib_at.0, 1, "{}: the CIB is at column 1", pad.ball);
            }
            // The bottom edge is the top edge's column rule with the two
            // tiles collapsed into one, so there is no second copy.
            trellis::Edge::Bottom => {
                bottom += 1;
                assert_eq!(pad.bel.1, fabric.arch.height - 1);
                assert_eq!(
                    pad.pad_at,
                    (pad.bel.0 + u32::from(pad.side == 'B'), pad.bel.1)
                );
                assert_eq!(
                    pad.pic_at, pad.pad_at,
                    "{}: `PICB<n>` is the only tile of this edge",
                    pad.ball
                );
                assert_eq!(pad.output_pic_bits, pad.output_pad_bits);
                // The `CIB` is one row *north*, from `JPADDO<s> <- N1_JA0`.
                assert_eq!(pad.cib_at, (pad.pad_at.0, pad.bel.1 - 1), "{}", pad.ball);
            }
        }
    }
    // Every ball of the package that is a PIO, on all four edges: 56 on the
    // top, 64 each on the left and the right, and 13 on the bottom, which
    // on a caBGA-256 is bank 8's configuration pins and nothing else.
    assert_eq!(top, 56);
    assert_eq!(right, 64);
    assert_eq!(left, 64);
    assert_eq!(bottom, 13);
    assert_eq!(seen.len(), 197);

    // A ball that is not a PIO is not in the map at all, rather than being
    // in it and configured nowhere. `T17` is a corner ball of this package.
    assert!(fabric.pad("T17").is_none());
    assert!(fabric.arch.site_of_pin("no-such-ball").is_none());
    // And the left-edge ball this whole edge was described for is in it:
    // `R2` is `target_phy.data[0]` in Great Scott Gadgets' own platform
    // file, PIO C of (col 0, row 38), bank 6.
    let r2 = fabric.pad("R2").expect("the left edge is described now");
    assert_eq!(
        (r2.bel, r2.side, r2.edge),
        ((0, 38), 'C', trellis::Edge::Left)
    );
    assert_eq!((r2.pad_at, r2.pic_at, r2.bank), ((0, 39), (0, 40), 6));
}

/// The whole flow, from Verilog to a `.bit`: the design that lights all
/// six LEDs, which is the one that has been loaded into a part.
#[test]
#[cfg(all(feature = "verilog", feature = "synth"))]
fn the_all_on_design_compiles_to_a_bitstream_the_container_reads_back() {
    let Some(fabric) = open() else { return };
    let (bits, stream, pads, routing, _, _) = compile(
        &fabric,
        "testdata/fpga/cynthion/leds.v",
        "testdata/fpga/cynthion/leds.rcf",
    );
    assert_eq!(pads, 6, "one pad per LED");
    assert_eq!(routing.pips, 0, "this design still has nothing to route");
    // Six pads, each: six pad-tile bits, two in the tile south, one
    // output enable tied low, one data wire tied low. Plus **one** for
    // the bank: all six LEDs are in bank 1, so `BANK.VCCIO` is written
    // once, in a tile none of the pads owns.
    assert_eq!(bits.ones(), 6 * 10 + 1);
    assert_eq!(stream.cram.count_ones(), 6 * 10 + 1);
    assert_eq!(stream.idcode, IDCODE);
    assert_eq!(
        stream.metadata,
        vec!["Part: LFE5U-12F-8CABGA256".to_owned()]
    );

    // Every LED's data wire is tied **low**, which is what lights an
    // active-low LED, and none is tied high.
    for (led, ball) in LEDS {
        let pad = fabric.pad(ball).unwrap();
        for bit in &pad.low_bits {
            let (f, b) = fabric.frames.locate(pad.cib_at, *bit).unwrap();
            assert!(stream.cram.get(f, b), "LED{led} is not tied low");
        }
        for bit in &pad.high_bits {
            let (f, b) = fabric.frames.locate(pad.cib_at, *bit).unwrap();
            assert!(!stream.cram.get(f, b), "LED{led} is also tied high");
        }
    }

    // The file comes back out the way it went in, which is the only check
    // that the writer and the frame map agree.
    let bytes = stream.to_bytes(true);
    let back = Ecp5Stream::parse(&bytes, &formats).unwrap();
    assert_eq!(back.cram, stream.cram);
    assert_eq!(back.idcode, stream.idcode);
    assert_eq!(back.metadata, stream.metadata);
    // And compression is worth having: 4.5 million configuration bits in
    // under 150 kB.
    assert!(bytes.len() < 150_000, "{} bytes", bytes.len());
}

/// The same flow with a different constant: **each pad carries the value
/// its own pin was given**, which is the property the all-on design
/// cannot demonstrate on its own.
///
/// This is how a real bug was found. Before the pad bel declared its
/// pins, `Netlist::build` recorded no pin for an output's data input at
/// all, so the constant never reached the bitstream and both designs
/// produced the same 60 bits. Now they differ, and they differ in exactly
/// the right places.
#[test]
#[cfg(all(feature = "verilog", feature = "synth"))]
fn each_pad_carries_the_constant_its_own_pin_was_given() {
    let Some(fabric) = open() else { return };
    let (_, stream, pads, _, _, _) = compile(
        &fabric,
        "testdata/fpga/cynthion/leds_alternate.v",
        "testdata/fpga/cynthion/leds.rcf",
    );
    assert_eq!(pads, 6);
    // Three pads tied low (one bit each) and three tied high (two bits
    // each), on top of the 54 that do not depend on the value and the one
    // that is the bank's.
    assert_eq!(stream.cram.count_ones(), 54 + 1 + 3 + 6);

    for (led, ball) in LEDS {
        // `6'b101010`: bit 0 is zero, so LED 0 is lit, and so on.
        let lit = led % 2 == 0;
        let pad = fabric.pad(ball).unwrap();
        let set = |bits: &[ConfigBit]| {
            bits.iter().all(|bit| {
                let (f, b) = fabric.frames.locate(pad.cib_at, *bit).unwrap();
                stream.cram.get(f, b)
            })
        };
        assert_eq!(
            set(&pad.low_bits),
            lit,
            "LED{led} ({ball}) should be {}",
            if lit {
                "lit (tied low)"
            } else {
                "dark (tied high)"
            }
        );
        assert_eq!(set(&pad.high_bits), !lit, "LED{led} ({ball})");
    }
}

/// **The bank setting no pad's tiles hold.** All six LEDs are in bank 1,
/// whose reference tile sits at the far end of the top edge, and the bit
/// that says the rail is 3.3 V is the one thing `configure_io` was missing
/// when the first `.bit` this project built went into a part.
///
/// It is checked the only way it can be: against what Lattice's own packer
/// wrote for the same board. All three of Great Scott Gadgets' bitstreams
/// set it, and what this crate sets for `leds.v` must be among what each
/// of them sets — among, and not equal to, because their designs use IOs
/// on all four edges and this one uses six pads on one.
#[test]
#[cfg(all(feature = "verilog", feature = "synth"))]
fn the_bank_rail_is_the_bit_lattices_own_packer_sets_for_this_board() {
    let Some(fabric) = open() else { return };
    // Every LED is in bank 1, from `iodb.json`'s own `pio_metadata`.
    for (led, ball) in LEDS {
        assert_eq!(fabric.pad(ball).unwrap().bank, 1, "LED{led} ({ball})");
    }
    // The top edge is two banks, and the value is the one the RCF's
    // `LVCMOS33` implies.
    assert_eq!(fabric.voltage, "3V3");
    // **Seven banks, which is every bank this die has a `BANKREF` for**,
    // because the fabric declares pads on all four edges now: 0 and 1 are
    // the top edge, 2 and 3 the right, 6 and 7 the left, and 8 the bottom —
    // which on a caBGA-256 is bank 8's thirteen configuration pins and is
    // also where the part's sysconfig settings live. Note that 2 and 7 are
    // spelled `BANKREF2A` and `BANKREF7A` by Lattice, which is why the
    // lookup tries both spellings. There is no bank 4 or 5 on this die.
    assert_eq!(
        fabric.bank_bits.keys().copied().collect::<Vec<_>>(),
        vec![0, 1, 2, 3, 6, 7, 8]
    );
    let (at, bank1) = fabric.bank_bits.get(&1).unwrap();
    assert_eq!(bank1.len(), 1, "one bit says the rail");

    let (_, stream, _, _, _, _) = compile(
        &fabric,
        "testdata/fpga/cynthion/leds.v",
        "testdata/fpga/cynthion/leds.rcf",
    );
    for bit in bank1 {
        let (frame, index) = fabric.frames.locate(*at, *bit).unwrap();
        assert!(
            stream.cram.get(frame, index),
            "the bitstream does not set bank 1's rail at F{frame}B{index}"
        );
        for name in ["analyzer", "selftest", "facedancer"] {
            let Some(file) = reference(name) else { return };
            let theirs = Ecp5Stream::parse(&file, &formats).unwrap();
            assert!(
                theirs.cram.get(frame, index),
                "{name}.bit does not set F{frame}B{index}, so this is not BANK.VCCIO"
            );
        }
    }
    // Bank 0 is the other half of the top edge and has no pad in this
    // design, so its rail is **not** written. That is what Lattice's own
    // packer does: the banks a design uses, and no others.
    let (at0, bank0) = fabric.bank_bits.get(&0).unwrap();
    assert_ne!(at0, at, "the two banks' tiles are different positions");
    for bit in bank0 {
        let (frame, index) = fabric.frames.locate(*at0, *bit).unwrap();
        assert!(
            !stream.cram.get(frame, index),
            "bank 0 has no pad in this design and should not be written"
        );
    }
}

/// A wire from one pad to another **routes**, where it used to be refused.
///
/// This test used to be the guard: the fabric declared no interconnect, so
/// a design that needed some was named and rejected before a file was
/// written. It is rewritten rather than deleted because what it pins is the
/// same question with the opposite answer, and the answer is the milestone.
#[test]
#[cfg(all(feature = "verilog", feature = "synth"))]
fn a_wire_from_one_pad_to_another_now_routes() {
    use reticle::diag::Diagnostics;
    use reticle::fpga::place::{Netlist, PlaceOptions, place};
    use reticle::fpga::route::{RouteOptions, route};
    use reticle::fpga::{Constraints, FpgaOptions, synthesize_for, target};
    use reticle::source::SourceMap;

    let Some(fabric) = open() else { return };
    let verilog = "module wire_through(input a, output y); assign y = a; endmodule\n";
    let rcf = "set_io -io_standard LVCMOS33 a B14\nset_io -io_standard LVCMOS33 y E13\n";
    let mut map = SourceMap::new();
    let source = map.add("wire_through.v", verilog).unwrap();
    let rcf_file = map.add("wire_through.rcf", rcf).unwrap();
    let mut diags = Diagnostics::new();
    let ast = reticle::verilog::parse_source(
        &mut map,
        source,
        reticle::verilog::Dialect::Verilog2005,
        &mut reticle::verilog::NoIncludes,
        &mut diags,
    );
    let mut design = reticle::verilog::elaborate_file(
        &ast,
        &reticle::verilog::ElabOptions::default(),
        &mut diags,
    )
    .unwrap();
    let top = design.top.unwrap();
    let device = target(DEVICE).unwrap();
    let mut constraints = Constraints::parse(rcf, rcf_file, &mut diags);
    constraints.merge_attrs(&design, top, &mut diags);
    synthesize_for(
        &mut design,
        top,
        device,
        &constraints,
        &FpgaOptions::default(),
        &mut diags,
    )
    .unwrap();
    assert!(!diags.has_errors(), "{}", diags.render(&map));

    let graph = fabric.arch.build_graph();
    let netlist = Netlist::build(&design, top, device, &graph).unwrap();
    // One signal: the input buffer's `O` to the output buffer's `I`. Two
    // pads on the top edge, four columns apart.
    assert_eq!(netlist.routable().len(), 1);
    let (placement, _) = place(
        &netlist,
        &fabric.arch,
        &graph,
        &constraints,
        &PlaceOptions::default(),
    )
    .unwrap();
    let (routing, report) = route(&netlist, &graph, &placement, &RouteOptions::default()).unwrap();
    assert_eq!(report.signals, 1);
    assert!(report.pips > 0, "a route with no pips is not a route");
    assert!(
        routing.verify(&netlist, &graph, &placement).is_empty(),
        "the route does not join the driver to the sink"
    );
    // And every pip it took has a home: a bit pattern, empty or not, in a
    // tile the bitstream has.
    for route in routing.routes() {
        for pip in &route.pips {
            let at = graph.pip(*pip).tile;
            assert!(fabric.arch.tile_at(at.0, at.1).is_some());
        }
    }
}

/// **Where the USER button's bits are, checked against Lattice's own
/// packer.** This is the right edge's version of the LED comparison, and
/// the reason the right edge could be described at all.
///
/// Of Great Scott Gadgets' three bitstreams for this board exactly one
/// reads the button — `facedancer.bit`, whose gateware asks for
/// `button_user` through its `ButtonProvider` — so it is the one that says
/// where an input on the right edge is configured. Every bit this crate
/// sets to make M14 an input must already be set, at the same absolute
/// frame, in that file; and the two that must be *clear* must be clear.
///
/// What it settles is the part nothing else could: that a right-edge PIO's
/// `BASE_TYPE` is one row south of its ball, that a `PIOD`'s second copy is
/// two rows south rather than at the ball's own row, and that an input
/// costs `HYSTERESIS` and `PULLMODE` on top of the base type. Getting any
/// of those wrong gives a bitstream that loads, asserts `DONE`, and reads
/// a pin nobody is pressing.
#[test]
fn the_user_buttons_pad_is_where_this_boards_own_gateware_has_it() {
    let Some(fabric) = open() else { return };
    let Some(file) = reference("facedancer") else {
        return;
    };
    let gateware = Ecp5Stream::parse(&file, &formats).unwrap();
    let pad = fabric.pad(BUTTON).expect("the USER button is a pad");

    // The right edge, PIO D of the last column, in bank 3.
    assert_eq!(pad.edge, trellis::Edge::Right);
    assert_eq!((pad.side, pad.bel), ('D', (72, 32)));
    assert_eq!(pad.pad_at, (72, 33));
    assert_eq!(
        pad.pic_at,
        (72, 34),
        "a PIOD's second copy is two rows south"
    );
    assert_eq!(pad.bank, 3);
    // Five bits say the base type and one of them is also the hysteresis;
    // the second copy costs nothing at all, which is why `PICR2` shows no
    // bits for this pad in either bitstream.
    assert_eq!(pad.input_pad_bits.len(), 5);
    assert_eq!(pad.input_pic_bits.len(), 0);
    assert_eq!(pad.hysteresis_bits.len(), 1);
    assert_eq!(pad.pull_bits(trellis::PULL_NONE).len(), 1);

    for (what, bits) in [
        ("the base type", &pad.input_pad_bits[..]),
        ("hysteresis", &pad.hysteresis_bits[..]),
        ("the pull mode", pad.pull_bits(trellis::PULL_NONE)),
    ] {
        for bit in bits {
            let (frame, index) = fabric
                .frames
                .locate(pad.pad_at, *bit)
                .unwrap_or_else(|| panic!("{bit:?} is outside {:?}", pad.pad_at));
            assert!(
                gateware.cram.get(frame, index),
                "F{frame}B{index}, which this crate sets for {what} of an input on {BUTTON}, is \
                 clear in facedancer.bit, whose gateware reads that very button. The right \
                 edge's tile rule is wrong."
            );
        }
    }
    // An input ties nothing: no tristate and no constant. Lattice's own
    // packer does not write those for an input either, and the bits are in
    // a tile a route would use, so writing them would be worse than
    // useless.
    for bit in pad
        .enable_bits
        .iter()
        .chain(&pad.low_bits)
        .chain(&pad.high_bits)
    {
        let (frame, index) = fabric.frames.locate(pad.cib_at, *bit).unwrap();
        assert!(
            !gateware.cram.get(frame, index),
            "facedancer.bit ties {BUTTON}'s CIB wires, which an input should not"
        );
    }
}

/// The milestone design: the USER button through the fabric and a lookup
/// table to two LEDs.
///
/// What it pins is every claim `button_led.v`'s header makes about the
/// bitstream, at absolute frame positions: the button configured as an
/// input with the three settings an input needs, two signals routed, one
/// lookup table holding the inverting truth table, LED 0 driven by the
/// route rather than tied, and LEDs 2 to 5 tied high.
#[test]
#[cfg(all(feature = "verilog", feature = "synth"))]
fn the_button_design_routes_and_configures_what_its_header_promises() {
    let Some(fabric) = open() else { return };
    let (bits, stream, pads, routing, io_only, _) = compile(
        &fabric,
        "testdata/fpga/cynthion/button_led.v",
        "testdata/fpga/cynthion/button_led.rcf",
    );
    assert_eq!(pads, 7, "six LEDs and the button");
    // Two signals: the button's, which fans out to LED 0 and to the lookup
    // table, and the table's output.
    assert_eq!(routing.signals, 2);
    assert!(routing.pips >= 10, "{} pips", routing.pips);

    let set = |at: (u32, u32), bit: &ConfigBit| {
        let (frame, index) = fabric
            .frames
            .locate(at, *bit)
            .unwrap_or_else(|| panic!("{bit:?} is outside {at:?}"));
        stream.cram.get(frame, index)
    };

    // The button: an input, with hysteresis and no pull.
    let button = fabric.pad(BUTTON).unwrap();
    for bit in button
        .input_pad_bits
        .iter()
        .chain(&button.hysteresis_bits)
        .chain(button.pull_bits(trellis::PULL_NONE))
    {
        assert!(set(button.pad_at, bit), "the button is not an input");
    }
    // And it is not also an output: the one bit `OUTPUT_LVCMOS33` needs
    // that `INPUT_LVCMOS33` does not is clear.
    let only_output: Vec<_> = button
        .output_pad_bits
        .iter()
        .filter(|bit| !button.input_pad_bits.contains(bit))
        .collect();
    assert!(!only_output.is_empty());
    assert!(
        only_output.iter().any(|bit| !set(button.pad_at, bit)),
        "the button is configured as an output as well"
    );

    // LED 0 and LED 1 are driven by the routing, so `configure_io` ties
    // neither of them. It has to be asked directly: the constant mux and
    // the routing mux of a `CIB` wire are one mux, so a tie's bits and a
    // route's bits overlap and the finished bitstream cannot tell them
    // apart. That overlap is the whole reason this pass has to know.
    for ball in ["E13", "C13"] {
        let pad = fabric.pad(ball).unwrap();
        for bit in pad.low_bits.iter().chain(&pad.high_bits) {
            assert_eq!(
                io_only.get(pad.cib_at, *bit),
                Some(false),
                "{ball} is driven by a route and tied as well"
            );
        }
        // Its tristate is still tied low, which is what makes it drive.
        for bit in &pad.enable_bits {
            assert!(set(pad.cib_at, bit), "{ball} does not drive");
            assert_eq!(io_only.get(pad.cib_at, *bit), Some(true));
        }
    }
    // LEDs 2 to 5 are tied **high**, which is dark.
    for ball in ["B14", "A15", "D12", "C11"] {
        let pad = fabric.pad(ball).unwrap();
        assert!(!pad.high_bits.is_empty());
        for bit in &pad.high_bits {
            assert!(set(pad.cib_at, bit), "{ball} is not tied high");
            assert_eq!(io_only.get(pad.cib_at, *bit), Some(true));
        }
        for bit in &pad.low_bits {
            assert_eq!(
                io_only.get(pad.cib_at, *bit),
                Some(false),
                "{ball} is also tied low"
            );
        }
    }
    // And nothing at all was written into the button's `CIB`: an input ties
    // neither its data nor its tristate.
    for bit in button
        .enable_bits
        .iter()
        .chain(&button.low_bits)
        .chain(&button.high_bits)
    {
        assert_eq!(io_only.get(button.cib_at, *bit), Some(false));
    }

    // Two banks are used — 1 for the LEDs and 3 for the button — and both
    // rails are written. Banks 0 and 2 have no pad in this design and are
    // left alone, which is what Lattice's own packer does.
    for (bank, wanted) in [(1u32, true), (3, true), (0, false), (2, false)] {
        let (at, rail) = fabric.bank_bits.get(&bank).unwrap();
        for bit in rail {
            assert_eq!(set(*at, bit), wanted, "bank {bank}'s rail");
        }
    }

    // Exactly one lookup table, holding `~A`: `INIT` is `0x5555`, and the
    // word is stored inverted, so the bits that are *set* are the ones
    // where the truth table is zero — the odd addresses.
    let luts: Vec<_> = bits
        .used_tiles()
        .into_iter()
        .filter(|(format, _)| {
            fabric
                .arch
                .tile_at(format.tile.0, format.tile.1)
                .is_some_and(|ty| ty.name.split('+').any(|t| t == trellis::LOGIC_TILE))
        })
        .collect();
    let holding_a_table: Vec<_> = luts
        .iter()
        .filter(|(format, set)| {
            let index = fabric
                .arch
                .tile_index_at(format.tile.0, format.tile.1)
                .unwrap();
            fabric.luts.iter().any(|((ti, _), lut)| {
                *ti == index && lut.init_zero.iter().flatten().any(|b| set.contains(b))
            })
        })
        .collect();
    assert_eq!(holding_a_table.len(), 1, "one lookup table");
    let (format, _) = holding_a_table[0];
    let index = fabric
        .arch
        .tile_index_at(format.tile.0, format.tile.1)
        .unwrap();
    let (_, lut) = fabric
        .luts
        .iter()
        .find(|((ti, _), lut)| {
            *ti == index
                && lut
                    .init_zero
                    .iter()
                    .flatten()
                    .any(|b| bits.get(format.tile, *b) == Some(true))
        })
        .unwrap();
    for (bit, groups) in lut.init_zero.iter().enumerate() {
        // `~A` with A the lowest address bit: the table is one at every
        // even address and zero at every odd one, and a zero is a set bit.
        let odd = bit % 2 == 1;
        for at in groups {
            assert_eq!(
                bits.get(format.tile, *at),
                Some(odd),
                "bit {bit} of the truth table"
            );
        }
    }
    // Three of its four inputs are tied high, and the routed one is not.
    let tied = lut
        .tie_high
        .iter()
        .filter(|group| {
            group
                .iter()
                .all(|at| bits.get(format.tile, *at) == Some(true))
        })
        .count();
    assert_eq!(tied, 3, "B, C and D are tied and A is routed");

    // The file round trips, which is the only check that the writer and the
    // frame map agree about a bitstream this dense.
    let bytes = stream.to_bytes(true);
    let back = Ecp5Stream::parse(&bytes, &formats).unwrap();
    assert_eq!(back.cram, stream.cram);
}

/// **The one place a `.mux` source wants a bit *clear*, and why it does not
/// reach the interconnect.**
///
/// `locate_field` and the pip writer both drop the bits a feature wants
/// clear, because a bitstream is assembled from zero. That is only sound
/// while no two features written into one tile disagree about a bit, and a
/// `.mux` source with an inverted bit is exactly a feature that could
/// disagree: taking such an arc leaves a bit set that some other arc of the
/// same mux wanted clear.
///
/// So it is worth knowing where those are, and the answer is a clean one:
/// **every one of them is in the clock network's own tiles**, and this
/// asserts it from the database rather than believing it. The general
/// interconnect — the `CIB*` tiles, the `PLC2`s and the `PIC*`s a pad or a
/// lookup table routes through — has none, so a combinational design cannot
/// reach one. A clocked design could, and that is one of the things
/// `docs/fpga-trellis.md` lists as remaining.
#[test]
fn an_inverted_mux_bit_only_happens_in_the_clock_network() {
    let Some(root) = chipdb() else { return };
    let db = trellis::open(&Disk(root), "", PART).unwrap();
    let mut sources = 0usize;
    let mut inverted = 0usize;
    let mut culprits: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for tile in [
        "PLC2",
        "CIB",
        "CIB_LR",
        "CIB_LR_S",
        "PIOT0",
        "PIOT1",
        "PICT0",
        "PICT1",
        "PICR0",
        "PICR0_DQS2",
        "PICR1",
        "PICR1_DQS3",
        "PICR2",
        "TAP_DRIVE",
    ] {
        let Some(data) = db.tile_database(tile) else {
            continue;
        };
        for (_, _, bits) in data.arcs() {
            sources += 1;
            if bits.iter().any(|bit| bit.inverted) {
                inverted += 1;
                culprits.insert(tile.to_owned());
            }
        }
    }
    assert!(sources > 8_000, "{sources} sources looked at");
    assert_eq!(
        inverted, 0,
        "the general interconnect has {inverted} mux source(s) wanting a bit clear, in {culprits:?}"
    );

    // And the clock network does have them, so the check above is not
    // vacuous: `CMUX_*` is where the quadrant clock muxes live.
    let clock = db
        .tile_database("CMUX_UL_0")
        .expect("the database has the clock multiplexers");
    let clocked = clock
        .arcs()
        .filter(|(_, _, bits)| bits.iter().any(|bit| bit.inverted))
        .count();
    assert!(clocked > 100, "{clocked} inverted sources in CMUX_UL_0");
}

/// **The bitstream read back through the database, and it says what the
/// router said.**
///
/// This is the only check there is on an arc, and it is a real one. The
/// reference bitstreams route other designs, so there is nothing to compare
/// a route against; what can be done is to decode this flow's own output
/// through the same `.mux` records the router read and ask two questions.
///
/// **Does every set bit belong to something?** All of them, in this
/// bitstream: no bit is left over once every feature the database names has
/// claimed the bits it needs. A leftover bit would be a bit this crate set
/// for a reason the database does not know, which is how a wrong tile rule
/// looks from the inside.
///
/// **Do the arcs come back the same?** The bits of one tile are shared
/// between features — `CIB.JA0MUX` and the `.mux JA0` that routes into the
/// same wire are literally one mux, and the bits a feature wants *clear* are
/// dropped rather than written — so a second feature written into a tile can
/// change what a first one selects. Nothing structural would notice. This
/// notices: the set of connections the bits select must be exactly the set
/// the router chose, in the same tiles, under the same names.
#[test]
#[cfg(all(feature = "verilog", feature = "synth"))]
fn the_bitstream_decodes_back_to_the_arcs_the_router_chose() {
    let Some(root) = chipdb() else { return };
    let db = trellis::open(&Disk(root), "", PART).unwrap();
    let fabric = db.load(&TrellisOptions::new()).unwrap();
    let (_, stream, _, routing, _, routed) = compile(
        &fabric,
        "testdata/fpga/cynthion/button_led.v",
        "testdata/fpga/cynthion/button_led.rcf",
    );

    let decoded = db.decode(&stream.cram);
    assert_eq!(
        decoded.bits,
        stream.cram.count_ones(),
        "the decoder and the writer disagree about how many bits are set"
    );
    assert_eq!(
        decoded.unexplained,
        0,
        "{} of {} bit(s) belong to no feature the database names:\n{}",
        decoded.unexplained,
        decoded.bits,
        decoded.to_text()
    );

    // Every decoded arc, resolved from the `bits.db` spelling into the same
    // `(name, tile)` pairs the graph uses. `S1E1_JA0` at (62, 0) is the
    // `JA0` of (63, 1), and a wire of another die does not exist here.
    let prefix = db.device().chip_prefix();
    let resolve = |at: (u32, u32), name: &str| -> Option<(String, (u32, u32))> {
        match trellis::parse::globalise(name, prefix)? {
            trellis::parse::WireTarget::Global { name } => Some((name, (0, 0))),
            trellis::parse::WireTarget::Tile { dx, dy, name } => {
                let x = u32::try_from(i64::from(at.0) + i64::from(dx)).ok()?;
                let y = u32::try_from(i64::from(at.1) + i64::from(dy)).ok()?;
                Some((name, (x, y)))
            }
        }
    };
    let mut selected = std::collections::BTreeSet::new();
    for (at, sink, source) in &decoded.arcs {
        let (Some(to), Some(from)) = (resolve(*at, sink), resolve(*at, source)) else {
            panic!("`{sink} <- {source}` at {at:?} names a wire of another die");
        };
        selected.insert((to, from));
    }

    assert_eq!(
        selected.len(),
        decoded.arcs.len(),
        "two arcs of the bitstream resolve to the same pair of wires"
    );
    assert_eq!(
        selected,
        routed.wires,
        "the bits select connections the router did not choose, or fail to \
         select ones it did.\nthe router took {} arc(s) that cost bits, the \
         bitstream says {}:\n{}",
        routed.wires.len(),
        selected.len(),
        decoded.to_text()
    );
    // And the milestone's shape, so this test fails loudly if the design
    // changes rather than quietly comparing an empty set with an empty set.
    assert_eq!(routing.signals, 2);
    assert!(
        selected.len() >= 10,
        "{} arcs cost bits out of {} pips",
        selected.len(),
        routing.pips
    );

    // The rest of the decoding, for the record: the button as an input, the
    // pads as outputs, two bank rails, and one truth table.
    let fields: Vec<&str> = decoded
        .enums
        .iter()
        .map(|(_, field, _)| field.as_str())
        .collect();
    for wanted in [
        "PIOD.BASE_TYPE",
        "PIOD.HYSTERESIS",
        "PIOD.PULLMODE",
        "BANK.VCCIO",
    ] {
        assert!(fields.contains(&wanted), "{wanted} is not in {fields:?}");
    }
    // And the lookup table's input, reached through one of its slice's
    // input muxes. *Which* one is the placer's choice and not this test's
    // business: it was `SLICED.B0MUX` under the die-wide annealing
    // schedule and the range-limited one puts the truth table in the other
    // half of the same slice. Pinning the letter and the half pinned a
    // placement, which is what the `.place` goldens are for.
    assert!(
        fields
            .iter()
            .any(|f| f.starts_with("SLICE") && f.ends_with("MUX")),
        "no slice input mux carries the lookup table's input: {fields:?}"
    );
    let truth: Vec<(&str, &str)> = decoded
        .words
        .iter()
        .map(|(_, field, value)| (field.as_str(), value.as_str()))
        .collect();
    assert_eq!(
        truth.len(),
        1,
        "one truth table and no other word: {truth:?}"
    );
    assert!(
        truth[0].0.ends_with(".INIT"),
        "the one word is a truth table: {truth:?}"
    );
    assert_eq!(
        truth[0].1, "1010101010101010",
        "one truth table, `~A` read bit 0 first"
    );
    assert_eq!(
        decoded
            .enums
            .iter()
            .filter(|(_, field, _)| field == "BANK.VCCIO")
            .map(|(_, _, value)| value.as_str())
            .collect::<Vec<_>>(),
        vec!["3V3", "3V3"],
        "bank 1 for the LEDs and bank 3 for the button"
    );
}

/// The clock network's geometry, as `globals.json` states it, and what a
/// position resolves to through it.
///
/// This is the one file of the database whose contents cannot be checked
/// against anything else, because it says the thing `bits.db` leaves out:
/// which tile a clock's wires belong to. So the numbers are written down
/// here, and `what_lattices_own_packer_writes_for_a_clock` checks them
/// against a bitstream Lattice's own packer wrote, which is the only
/// independent evidence there is.
#[test]
fn the_clock_network_is_the_geometry_globals_json_states() {
    let Some(fabric) = open() else { return };
    let clocks = &fabric.clocks;

    // Sixteen networks, read from the database rather than assumed: the set
    // of `n` for which every quadrant offers a `G_<quadrant>PCLK<n>`.
    assert_eq!(clocks.indices, (0..16).collect::<Vec<u32>>());

    // Four quadrants, splitting the 73 x 51 grid at column 32 and row 26.
    assert_eq!(
        clocks.quadrants,
        vec![
            ("LL".to_owned(), (0, 26, 31, 50)),
            ("LR".to_owned(), (32, 26, 72, 50)),
            ("UL".to_owned(), (0, 0, 31, 25)),
            ("UR".to_owned(), (32, 0, 72, 25)),
        ]
    );

    // Four tap columns, each driving a run of columns to its left and a run
    // to its right. The two runs of one tap are adjacent and no tap crosses
    // a quadrant boundary, which is what lets a position resolve to exactly
    // one tap and one quadrant.
    assert_eq!(
        clocks.taps,
        vec![
            (4, (0, 3, 4, 12)),
            (22, (13, 21, 22, 31)),
            (42, (32, 41, 42, 50)),
            (60, (51, 59, 60, 72)),
        ]
    );

    // Eight spines, one per (quadrant, tap column), each one column west of
    // its tap and on the quadrant's middle row.
    assert_eq!(
        clocks.spines,
        vec![
            ("LL".to_owned(), 4, (3, 37)),
            ("LL".to_owned(), 22, (21, 37)),
            ("LR".to_owned(), 42, (41, 37)),
            ("LR".to_owned(), 60, (59, 37)),
            ("UL".to_owned(), 4, (3, 13)),
            ("UL".to_owned(), 22, (21, 13)),
            ("UR".to_owned(), 42, (41, 13)),
            ("UR".to_owned(), 60, (59, 13)),
        ]
    );

    // Every column of the die resolves to one tap and one side, and every
    // position to one quadrant. That is not a property the file states —
    // two runs could overlap, or a column could fall outside all four — so
    // it is checked rather than read.
    for x in 0..73 {
        assert!(clocks.tap_of(x).is_some(), "column {x} has no tap");
        for y in 0..51 {
            assert!(
                clocks.quadrant_of(x, y).is_some(),
                "(col {x}, row {y}) is in no quadrant"
            );
        }
    }
    // And the answers for the columns the clocked design's flip-flops are
    // in, which is where a wrong tap would put the branch bits.
    assert_eq!(clocks.tap_of(50), Some((42, 'R')));
    assert_eq!(clocks.tap_of(51), Some((60, 'L')));
    assert_eq!(clocks.tap_of(4), Some((4, 'R')));
    assert_eq!(clocks.tap_of(3), Some((4, 'L')));
    assert_eq!(clocks.quadrant_of(50, 5), Some("UR"));
    assert_eq!(clocks.quadrant_of(3, 40), Some("LL"));

    // The network index a branch wire names, which is what says which of
    // the sixteen a clock ended up on.
    assert_eq!(trellis::ClockNetwork::branch_index("G_HPBX0000"), Some(0));
    assert_eq!(trellis::ClockNetwork::branch_index("R_HPBX1500"), Some(15));
    assert_eq!(trellis::ClockNetwork::branch_index("V02N0701"), None);
    assert_eq!(trellis::ClockNetwork::branch_index("G_HPRX0000"), None);
}

/// **What Lattice's own packer writes for a clock, asked in full.**
///
/// This is the question that found `BANK.VCCIO` and `PULLMODE`, asked again
/// for the clock network: not "what differs between our bitstream and the
/// reference" but "what does `ecppack` write, in full, for a clock arriving
/// on a pad, reaching a global network and clocking a flip-flop, and do we
/// write all of it?" A diff only finds disagreements about things already
/// emitted; it is silent about things never emitted at all, and both
/// previous misses were of the second kind.
///
/// `analyzer.bit` is the one of Great Scott Gadgets' three bitstreams that
/// is clocked, and it uses **two** globals. Per global it writes:
///
/// | | |
/// |---|---|
/// | the buffer's input mux | `G_LDCC<n>CLKI <- …`, one arc in `LMID_0` |
/// | the centre mux | `G_<quadrant>PCLK<g> <- G_HPFE<n>00`, in **all four** quadrants |
/// | the spine | `G_VPTX<g>00 <- G_HPRX<g>00`, per spine it reaches |
/// | the tap | `L_`/`R_HPBX<g>00 <- G_VPTX<g>00`, per row with a sink |
/// | the tile | `CLK<c> <- G_HPBX<g>00`, per logic tile |
///
/// and — the part a diff could never have produced — **nothing for the
/// buffer itself.** There is no `DCC_*.MODE` anywhere in the file. nextpnr's
/// `write_dcc` writes `DCC_<x><n>.MODE = DCCA` only when the cell has a
/// clock enable; `NONE` is the field's default and costs no bits, so an
/// ungated buffer is a wire. That is why `trellis` declares one as a bel
/// with no configuration rather than hunting for a bit to set.
#[test]
fn what_lattices_own_packer_writes_for_a_clock() {
    let Some(root) = chipdb() else { return };
    let Some(bytes) = reference("analyzer") else {
        return;
    };
    let db = trellis::open(&Disk(root), "", PART).unwrap();
    let stream = Ecp5Stream::parse(&bytes, &formats).unwrap();
    let decoded = db.decode(&stream.cram);
    let fabric = db.load(&TrellisOptions::new()).unwrap();

    // Two globals, and each one reaches all four quadrants' centre muxes.
    // nextpnr's `route_onto_global` loops over the quadrants deliberately,
    // whether the design needs them or not.
    let centres: Vec<((u32, u32), &str, &str)> = decoded
        .arcs
        .iter()
        .filter(|(_, to, _)| to.contains("PCLK") && !to.contains("CIB"))
        .map(|(at, to, from)| (*at, to.as_str(), from.as_str()))
        .collect();
    assert_eq!(
        centres,
        vec![
            ((31, 13), "G_ULPCLK0", "G_HPFE0600"),
            ((31, 13), "G_ULPCLK1", "G_HPFE0000"),
            ((31, 37), "G_LLPCLK0", "G_HPFE0600"),
            ((31, 37), "G_LLPCLK1", "G_HPFE0000"),
            ((32, 13), "G_URPCLK0", "G_HPFE0600"),
            ((32, 13), "G_URPCLK1", "G_HPFE0000"),
            ((32, 37), "G_LRPCLK0", "G_HPFE0600"),
            ((32, 37), "G_LRPCLK1", "G_HPFE0000"),
        ],
        "one centre mux per quadrant, at the four positions the grid puts them"
    );

    // The spine arcs land on exactly the positions `globals.json` names, and
    // nowhere else. This is what turns the spine table from something read
    // into something measured.
    let spines: std::collections::BTreeSet<(u32, u32)> = decoded
        .arcs
        .iter()
        .filter(|(_, to, from)| to.starts_with("G_VPTX") && from.starts_with("G_HPRX"))
        .map(|(at, _, _)| *at)
        .collect();
    let named: std::collections::BTreeSet<(u32, u32)> =
        fabric.clocks.spines.iter().map(|(_, _, at)| *at).collect();
    assert!(
        spines.is_subset(&named),
        "a spine arc at a position `globals.json` does not name: {:?}",
        spines.difference(&named).collect::<Vec<_>>()
    );
    assert_eq!(spines.len(), 8, "both globals reach all four quadrants");

    // Every branch driver is in a tap column. One in the wrong column would
    // mean the tap table is wrong and every branch bit of every design this
    // flow builds is in the wrong place.
    let mut taps = 0usize;
    for (at, to, from) in &decoded.arcs {
        if !from.starts_with("G_VPTX") || !to.contains("HPBX") {
            continue;
        }
        taps += 1;
        assert!(
            fabric.clocks.taps.iter().any(|(col, _)| *col == at.0),
            "a branch driver at column {}, which is not a tap column",
            at.0
        );
    }
    assert!(taps > 100, "{taps} branch drivers");

    // And the finding: the buffer costs nothing. Not one `DCC_*.MODE` in the
    // whole file, although two of its buffers are carrying a global.
    let modes: Vec<&str> = decoded
        .enums
        .iter()
        .filter(|(_, field, _)| field.starts_with("DCC_"))
        .map(|(_, field, _)| field.as_str())
        .collect();
    assert!(
        modes.is_empty(),
        "`ecppack` wrote a DCC mode after all: {modes:?}"
    );
    // The two buffers it does use, named by their input mux, so the claim
    // above is about a file that really does have a clock in it.
    let inputs: Vec<&str> = decoded
        .arcs
        .iter()
        .filter(|(_, to, _)| to.contains("DCC") && to.ends_with("CLKI"))
        .map(|(_, to, _)| to.as_str())
        .collect();
    assert_eq!(inputs, vec!["G_LDCC0CLKI", "G_LDCC6CLKI"]);
}

/// The clocked milestone: `clock_blink.v`, and every claim its header makes
/// about what reaches the part.
///
/// The header says a person should see two LEDs trading places at 0.89 Hz.
/// Nothing here can check that — that is what a person is for — so what is
/// checked is everything between the Verilog and the bits:
///
/// 1. the design places and routes **completely**, and every sink walks back
///    to its driver;
/// 2. every flip-flop's clock arrives on a **global network** and not through
///    interconnect that happens to reach a clock mux;
/// 3. the whole path is the one `ClockNetwork` describes — buffer, centre
///    mux, spine, tap, branch — at the positions `globals.json` gives;
/// 4. no bit an arc needs **clear** has been set by anything else;
/// 5. and every bit of the finished image decodes back, through the same
///    records the router read, into exactly the arcs the router chose.
#[test]
#[cfg(all(feature = "verilog", feature = "synth"))]
fn the_clocked_design_routes_and_configures_what_its_header_promises() {
    let Some(root) = chipdb() else { return };
    let db = trellis::open(&Disk(root), "", PART).unwrap();
    let fabric = db.load(&TrellisOptions::new()).unwrap();
    let (bits, stream, pads, report, _, routed) = compile(
        &fabric,
        "testdata/fpga/cynthion/clock_blink.v",
        "testdata/fpga/cynthion/clock_blink.rcf",
    );

    // ---- 1. it fits and it routes ----
    assert_eq!(pads, 7, "one clock in and six LEDs out");
    assert_eq!(
        routed.ffs, 26,
        "a 26-bit counter, one flip-flop per bit, each configured by its own parameters"
    );
    assert_eq!(
        report.signals, 100,
        "every signal of the design, and `compile` has already walked each sink back to its driver"
    );

    // ---- 2. every clock on the network ----
    assert!(
        routed.clocks.off_network.is_empty(),
        "these flip-flops' clocks came through general interconnect: {:?}",
        routed.clocks.off_network
    );
    assert_eq!(
        routed.clocks.networks.values().sum::<usize>(),
        26,
        "26 clock pins accounted for"
    );
    assert_eq!(
        routed.clocks.networks.len(),
        1,
        "one clock, so one network: {:?}",
        routed.clocks.networks
    );

    // ---- 3. the path is the one the network describes ----
    //
    // Read off the bits rather than off the routing, so this is a statement
    // about the file and not about the router's bookkeeping.
    let decoded = db.decode(&stream.cram);
    let index = *routed.clocks.networks.keys().next().unwrap();
    let branch = format!("G_HPBX{index:02}00");
    let arcs: Vec<(&(u32, u32), &str, &str)> = decoded
        .arcs
        .iter()
        .map(|(at, to, from)| (at, to.as_str(), from.as_str()))
        .collect();
    let has = |sink: &str, source: &str| -> bool {
        arcs.iter()
            .any(|(_, to, from)| to.contains(sink) && from.contains(source))
    };
    // The buffer's input, fed from a `PCLKCIB` wire — which is how a clock
    // on a pad that is *not* a dedicated clock pad reaches the centre. A8 is
    // `PCLKC0_0`, the complement half of bank 0's pair, and only the `PCLKT`
    // half has the dedicated `JINCK` path.
    assert!(
        has("DCCCLKI", "PCLKCIB") || has("DCC", "PCLKCIB"),
        "no buffer input fed from a PCLKCIB wire:\n{}",
        decoded.to_text()
    );
    // The centre mux, the spine, the tap and the branch, each at a position
    // the network's own tables name.
    let centre: Vec<&(u32, u32)> = arcs
        .iter()
        .filter(|(_, to, _)| to.contains("PCLK") && !to.contains("CIB"))
        .map(|(at, _, _)| *at)
        .collect();
    assert_eq!(
        centre.len(),
        1,
        "one quadrant's centre mux, since every flip-flop is in one quadrant"
    );
    let spines: Vec<&(u32, u32)> = arcs
        .iter()
        .filter(|(_, to, from)| to.starts_with("G_VPTX") && from.starts_with("G_HPRX"))
        .map(|(at, _, _)| *at)
        .collect();
    assert!(!spines.is_empty(), "no spine arc");
    for at in &spines {
        assert!(
            fabric
                .clocks
                .spines
                .iter()
                .any(|(_, _, position)| position == *at),
            "a spine arc at {at:?}, which `globals.json` does not name"
        );
    }
    let mut branch_tiles = 0usize;
    for (at, to, from) in &arcs {
        if !from.starts_with("G_VPTX") || !to.contains("HPBX") {
            continue;
        }
        branch_tiles += 1;
        let side = to.chars().next().unwrap();
        // The tap column and the side both come out of the table, and the
        // arc has to agree with both.
        assert!(
            fabric.clocks.taps.iter().any(|(col, _)| *col == at.0),
            "a branch driver at column {}, which is not a tap column",
            at.0
        );
        assert!(side == 'L' || side == 'R', "{to}");
    }
    assert!(branch_tiles > 0, "no branch driver");
    // And the last hop into each logic tile that holds a flip-flop.
    let into_tiles: Vec<&(u32, u32)> = arcs
        .iter()
        .filter(|(_, to, from)| (*to == "CLK0" || *to == "CLK1") && *from == branch.as_str())
        .map(|(at, _, _)| *at)
        .collect();
    assert!(
        into_tiles.len() >= 4,
        "the counter is spread over more tiles than that: {into_tiles:?}"
    );

    // ---- 4. nothing has stolen a bit an arc needs clear ----
    assert!(
        routed.dropped.is_empty(),
        "a bit an arc of this design needs clear was set by something else: {:?}",
        routed.dropped
    );

    // ---- 5. and the bits say what the router chose ----
    assert_eq!(
        decoded.bits,
        stream.cram.count_ones(),
        "the decoder and the writer disagree about how many bits are set"
    );
    assert_eq!(
        decoded.unexplained, 0,
        "{} of {} bit(s) belong to no feature the database names",
        decoded.unexplained, decoded.bits
    );
    let (selected, unresolved) = db.resolved_arcs(&decoded);
    assert!(unresolved.is_empty(), "{unresolved:?}");
    assert_eq!(
        selected,
        routed.wires,
        "the bits select connections the router did not choose, or fail to select ones it did. \
         The router took {} arc(s) that cost bits and the bitstream says {}",
        routed.wires.len(),
        selected.len()
    );
    // A floor, not a measurement: the exact count moves with the placement
    // — it was 693 under the die-wide annealing schedule and is 599 under
    // the range-limited one, which routes this counter shorter — and what
    // this is here to catch is an image in which the routing has collapsed
    // to a handful of arcs, which is what a decoder that silently resolved
    // nothing would look like.
    assert!(
        selected.len() > 400,
        "{} arcs cost bits, which is fewer than a routed counter takes",
        selected.len()
    );
    let _ = bits;
}

/// The flip-flop settings a `TRELLIS_FF` costs, and the one of them that
/// would leave a whole design frozen if it were missed.
///
/// `SLICE<l>.CEMUX` defaults to `CE` — take the clock enable from the
/// fabric — so a bitstream that leaves the field alone has every flip-flop
/// gated by a wire nothing drives. It is the same shape of omission as the
/// bank rail and the pull mode: a database default that is wrong for the
/// design, in a field the design never mentions, with no symptom any
/// structural check could see.
#[test]
#[cfg(all(feature = "verilog", feature = "synth"))]
fn a_flip_flops_settings_are_the_ones_lattices_own_packer_writes() {
    let Some(root) = chipdb() else { return };
    let db = trellis::open(&Disk(root), "", PART).unwrap();
    let fabric = db.load(&TrellisOptions::new()).unwrap();
    let (_, stream, _, _, _, routed) = compile(
        &fabric,
        "testdata/fpga/cynthion/clock_blink.v",
        "testdata/fpga/cynthion/clock_blink.rcf",
    );
    assert_eq!(routed.ffs, 26);
    let decoded = db.decode(&stream.cram);
    let fields: std::collections::BTreeSet<(&str, &str)> = decoded
        .enums
        .iter()
        .map(|(_, field, value)| (field.as_str(), value.as_str()))
        .collect();
    // The four that cost bits, for at least one slice. `LSRMODE`, `GSR`'s
    // `ENABLED`, `CLK<n>.CLKMUX = CLK`, `LSR<n>.LSRMUX = LSR` and
    // `LSR<n>.SRMODE = LSR_OVER_CE` are each a field's own default and cost
    // nothing, which is why they are not here: the list is what a bitstream
    // *pays* for, and a default that cost a bit would show up as a
    // regression here.
    for wanted in [
        ("SLICEA.CEMUX", "1"),
        ("SLICEA.REG0.SD", "0"),
        ("SLICEA.REG0.REGSET", "RESET"),
        ("SLICEA.GSR", "DISABLED"),
    ] {
        assert!(
            fields.contains(&wanted),
            "{wanted:?} is not in the decoding"
        );
    }
    // And nothing asked for an inverted clock or an asynchronous reset,
    // which are the two settings `configure_registers` refuses rather than
    // writing into a mux the routing does not identify.
    assert!(
        !fields
            .iter()
            .any(|(field, value)| field.ends_with("CLKMUX") && *value == "INV"),
        "{fields:?}"
    );
}

/// The check that makes a dropped clear bit sound, shown failing.
///
/// A `.mux` source that wants a bit clear leaves nothing to write, so the
/// loader does not record it on the pip — and the only thing "honouring" it
/// can mean is noticing when another feature of the same tile has set it.
/// This sets one such bit by hand and asserts that the check says so, which
/// is the only way to know the check would fire: the designs this flow
/// builds do not collide, so a green run of them proves nothing about
/// whether anything is looking.
#[test]
#[cfg(all(feature = "verilog", feature = "synth"))]
fn a_bit_an_arc_needs_clear_is_noticed_when_something_else_sets_it() {
    let Some(root) = chipdb() else { return };
    let db = trellis::open(&Disk(root), "", PART).unwrap();
    let fabric = db.load(&TrellisOptions::new()).unwrap();
    let (mut bits, _, _, _, _, routed) = compile(
        &fabric,
        "testdata/fpga/cynthion/clock_blink.v",
        "testdata/fpga/cynthion/clock_blink.rcf",
    );
    assert!(
        routed.dropped.is_empty(),
        "the design as built already collides: {:?}",
        routed.dropped
    );

    // The arcs of this design that have a bit they want clear at all. On a
    // clocked design there are some — a centre mux encodes its source as a
    // six-bit code, five bits of which it wants clear — and on a
    // combinational one there are none, which is exactly what
    // `docs/fpga-trellis.md` says and why this could not be tested before.
    let mut coded: Vec<((u32, u32), ConfigBit)> = Vec::new();
    for route in routed.routing.routes() {
        for id in &route.pips {
            let pip = routed.graph.pip(*id);
            let mut key = routed.graph.pip_bits(*id).to_vec();
            key.sort_unstable();
            let Some(ty) = fabric.arch.tile_index_at(pip.tile.0, pip.tile.1) else {
                continue;
            };
            if let Some(clear) = fabric.clears.get(&(ty, key))
                && let Some(bit) = clear.first()
            {
                coded.push((pip.tile, *bit));
            }
        }
    }
    assert!(
        !coded.is_empty(),
        "this design takes no arc with a bit it wants clear, so there would be nothing to check"
    );

    // Set one of them, which is what a second feature written into the same
    // tile would do, and the arc silently becomes a different one.
    let (at, bit) = coded[0];
    bits.set(at, bit).unwrap();
    let problems = fabric.dropped_clear_bits(&routed.graph, &routed.routing, &bits);
    assert_eq!(
        problems.len(),
        1,
        "one stolen bit should be one complaint: {problems:?}"
    );
    assert!(
        problems[0].contains(&format!("X{}Y{}", at.0, at.1))
            && problems[0].contains(&format!("{}.{}", bit.row, bit.col)),
        "{}",
        problems[0]
    );
}

/// The eight data balls of the Cynthion's **auxiliary** ULPI transceiver,
/// in `ulpi_data[0]` to `[7]` order.
///
/// From Great Scott Gadgets' own platform file, `cynthion_r1_4.py`:
///
/// ```python
/// ULPIResource("aux_phy", 0,
///     data="F16 G15 G16 H15 J15 J16 K15 K16", clk="D16", clk_dir='o',
///     dir="E16", nxt="F15", stp="E15", rst="J13", rst_invert=True,
///     attrs=Attrs(IO_TYPE="LVCMOS33", SLEWRATE="FAST")),
/// ```
///
/// Amaranth's `ULPIResource` makes `data` a `Subsignal(..., dir="io")`, so
/// these eight are the board's bidirectional pins: the transceiver drives
/// them for received data and the FPGA for transmitted data, arbitrated by
/// `dir`. All eight are on the **right** edge of the die, which is an edge
/// this backend describes.
#[cfg(feature = "verilog")]
const AUX_ULPI_DATA: [&str; 8] = ["F16", "G15", "G16", "H15", "J15", "J16", "K15", "K16"];

/// The "what does `ecppack` write, **in full**, for a bidirectional pad?"
/// question, asked of a file that has eight of them.
///
/// This is the third time that question has been asked this way round and it
/// is the reason to keep asking: a diff against a reference only disagrees
/// about settings already emitted and is silent about settings never emitted
/// at all. `BANK.VCCIO` and an input's `PULLMODE` were both of the second
/// kind and `DONE` was high without either.
///
/// `analyzer.bit` is Great Scott Gadgets' own build for this very board and
/// it instantiates the auxiliary ULPI transceiver, whose eight-bit data bus
/// turns around. So it is a direct oracle, and what it has for each of those
/// eight balls is:
///
/// | Setting | Tile | Bits beyond the base type | Written here |
/// |---|---|---|---|
/// | `PIO<s>.BASE_TYPE = BIDIR_LVCMOS33` | the pad tile | — | yes |
/// | `PIO<s>.BASE_TYPE = BIDIR_LVCMOS33` | the second-copy tile | — | yes |
/// | `PIO<s>.PULLMODE = NONE` | the pad tile | **one, `F7B0`** | yes |
/// | `PIO<s>.HYSTERESIS = ON` | the pad tile | none: the base type's own bits already contain it | yes |
/// | `PIO<s>.SLEWRATE = FAST` | the pad tile | one | only when a constraint asks |
/// | `BANK.VCCIO = 3V3` | `BANKREF<n>` | — | yes |
/// | anything governing the **tristate** | — | **nothing at all** | nothing to write |
///
/// The last row is the finding, and it is the one a diff could not have
/// produced. The field that governs where a pad's tristate comes from is
/// `PIO<s>.TRIMUX_TSREG`, in the second-copy tile, and its values are
/// `PADDT` — the wire the fabric drives — and `IOLTO`, the `IOLOGIC`
/// tristate register. `PADDT` is the **default**, so it costs no bits, and
/// it is what a fabric-driven tristate means. nextpnr writes the field only
/// when its packer moved a tristate flip-flop into `IOLOGIC`
/// (`pack.cc`'s `pio->params[id_TRIMUX_TSREG] = "IOLTO"`), and this asserts
/// that **no `TRIMUX_TSREG` appears anywhere in the whole file** although
/// eight of its pads are bidirectional. So a bidirectional pad differs from
/// an output by its base type and nothing else, and the tristate is a
/// routed wire rather than a setting.
///
/// The other half is what is *not* there: nextpnr ties the tristate wire in
/// the `CIB` only when `T` is unconnected (`dir != "INPUT" && T == nullptr`
/// in `write_io`), which is exactly the complement of a real bidirectional
/// pad. That half cannot be read off a finished bitstream — a `CIB`'s
/// constant mux and its routing mux are one mux — so it is asserted against
/// this crate's own pass instead, in
/// `the_bidirectional_design_routes_and_configures_what_its_header_promises`.
#[test]
#[cfg(feature = "verilog")]
fn what_lattices_own_packer_writes_for_a_bidirectional_pad() {
    let Some(root) = chipdb() else { return };
    let Some(bytes) = reference("analyzer") else {
        return;
    };
    let db = trellis::open(&Disk(root), "", PART).unwrap();
    let fabric = db.load(&TrellisOptions::new()).unwrap();
    let stream = Ecp5Stream::parse(&bytes, &formats).unwrap();
    let decoded = db.decode(&stream.cram);

    // The finding first, because it is about the whole file and not about
    // one ball: nothing anywhere governs a tristate.
    let tri: Vec<String> = decoded
        .enums
        .iter()
        .filter(|(_, field, _)| field.contains("TRIMUX"))
        .map(|(at, field, value)| format!("{field}={value} at {at:?}"))
        .collect();
    assert!(
        tri.is_empty(),
        "`ecppack` wrote a tristate mux after all, so `PADDT` is not simply the default: {tri:?}"
    );
    // The `DATAMUX_*` fields are the same shape and the same story, with one
    // difference that makes the story checkable: this file *does* write
    // `DATAMUX_ODDR = IOLDO`, on the thirteen HyperRAM pins, which are
    // registered and are all on the left edge at column 0. So the field is
    // one the decoding reports when it is set, and its absence at a ULPI pin
    // means what it looks like rather than meaning the decoder is blind to
    // it. Asserted both ways round.
    let data_muxes: Vec<(u32, u32)> = decoded
        .enums
        .iter()
        .filter(|(_, field, _)| field.contains("DATAMUX"))
        .map(|(at, _, _)| *at)
        .collect();
    assert!(
        !data_muxes.is_empty(),
        "no `DATAMUX_*` anywhere, so its absence at a ULPI pin says nothing"
    );
    assert!(
        data_muxes.iter().all(|(col, _)| *col == 0),
        "a `DATAMUX_*` off the left edge, where this board's registered pins are: {data_muxes:?}"
    );

    // And the eight balls, bit by bit at absolute frame positions, which is
    // the same standard the LEDs and the button were held to.
    let mut checked = 0usize;
    for ball in AUX_ULPI_DATA {
        let pad = fabric
            .pad(ball)
            .unwrap_or_else(|| panic!("{ball} is not in the ball map"));
        assert_eq!(pad.edge, trellis::Edge::Right, "{ball}");
        assert_eq!(pad.bidir_pad_bits.len(), 8, "{ball}: BIDIR_LVCMOS33");
        assert_eq!(pad.bidir_pic_bits.len(), 2, "{ball}: the second copy");
        assert_eq!(pad.pull_bits(trellis::PULL_NONE).len(), 1, "{ball}");
        for (what, at, bits) in [
            ("the base type", pad.pad_at, &pad.bidir_pad_bits[..]),
            ("the second copy of it", pad.pic_at, &pad.bidir_pic_bits[..]),
            ("hysteresis", pad.pad_at, &pad.hysteresis_bits[..]),
            (
                "the pull mode",
                pad.pad_at,
                pad.pull_bits(trellis::PULL_NONE),
            ),
        ] {
            for bit in bits {
                let (frame, index) = fabric
                    .frames
                    .locate(at, *bit)
                    .unwrap_or_else(|| panic!("{bit:?} is outside {at:?}"));
                assert!(
                    stream.cram.get(frame, index),
                    "F{frame}B{index}, which this crate sets for {what} of a bidirectional pad on \
                     {ball}, is clear in analyzer.bit, whose own gateware has that very ball on a \
                     ULPI data bus"
                );
                checked += 1;
            }
        }
        // A bidirectional pad is not an input with an output bolted on: the
        // input's pattern has a bit the bidirectional one does not want, so
        // writing both would not have produced this.
        assert!(
            pad.input_pad_bits
                .iter()
                .all(|bit| pad.bidir_pad_bits.contains(bit)),
            "{ball}: this assertion only documents the relation; correct it if it changes"
        );
        assert!(
            pad.output_pad_bits
                .iter()
                .any(|bit| !pad.bidir_pad_bits.contains(bit)),
            "{ball}: an output has a bit a bidirectional pad wants clear"
        );
        // Hysteresis costs nothing on top of the base type, which is why
        // writing it is free and why its absence would not have shown up
        // here. Said out loud so the row of the table above is honest.
        assert!(
            pad.hysteresis_bits
                .iter()
                .all(|bit| pad.bidir_pad_bits.contains(bit)),
            "{ball}: hysteresis is no longer implied by the base type"
        );
        // The pull is the opposite: a bit of its own, outside the base
        // type's, and the field's default is a pull-*down*.
        assert!(
            pad.pull_bits(trellis::PULL_NONE)
                .iter()
                .all(|bit| !pad.bidir_pad_bits.contains(bit)),
            "{ball}: the pull mode is no longer a setting of its own"
        );
        assert!(pad.pull_bits("DOWN").is_empty(), "{ball}: the default");
    }
    assert_eq!(checked, 8 * (8 + 2 + 1 + 1), "every bit of every ball");

    // AND BOTH HALVES OF EVERY PAIR READ BACK BIDIRECTIONAL, which is the
    // check that proves the resolution rule and is measured on the vendor's
    // own file so that it is a property of the format and not of this crate.
    //
    // F16 and G15 are sides A and B of one right-edge position, so they
    // share the pad tile at (col 72, row 15), and both are ULPI data pins,
    // so `ecppack` made both bidirectional. The eight balls come in four
    // such pairs. On the right edge a *pseudo-differential* value of
    // `PIO<s>.BASE_TYPE` reaches across the pair — `PIOA.BASE_TYPE =
    // OUTPUT_LVCMOS33D` is ten bits, four of which are PIOB's — and with
    // both halves bidirectional all ten of them happen to be set, so the
    // longest match alone read side A back as a differential output it is
    // not and left the two bits only a bidirectional or an input pad wants
    // belonging to nothing. `TrellisDatabase::decode` now resolves a field
    // by the reading that leaves fewest of the tile's bits unexplained,
    // with the longest match as the tie-break; "What could not be read back"
    // in `docs/fpga-trellis.md` is the account, and this is the assertion
    // it says would prove it right.
    let mut pairs: Vec<((u32, u32), char)> = Vec::new();
    for ball in AUX_ULPI_DATA {
        let pad = fabric.pad(ball).unwrap();
        pairs.push((pad.pad_at, pad.side));
    }
    pairs.sort_unstable();
    pairs.dedup();
    assert_eq!(pairs.len(), 8, "eight balls, eight (tile, side) pairs");
    for (at, side) in &pairs {
        let field = format!("PIO{side}.BASE_TYPE");
        let value = decoded
            .enums
            .iter()
            .find(|(where_, what, _)| where_ == at && what == &field)
            .map(|(_, _, value)| value.as_str());
        assert_eq!(
            value,
            Some("BIDIR_LVCMOS33"),
            "{field} at {at:?} — a ULPI data ball of `analyzer.bit`'s own aux transceiver"
        );
    }
    // And not one bit of any of those four tiles is left over, which is the
    // other half: a reading can always be made to look right by leaving the
    // bits that disagree with it unaccounted for.
    let orphans: Vec<&(String, (u32, u32), String)> = decoded
        .leftovers
        .iter()
        .filter(|(_, at, _)| pairs.iter().any(|(pad_at, _)| pad_at == at))
        .collect();
    assert!(
        orphans.is_empty(),
        "bits of a ULPI pad tile belong to no feature: {orphans:?}"
    );
}

/// Every pin of the Cynthion's **TARGET** USB transceiver, in the platform
/// file's own order, with the direction Amaranth's `ULPIResource` gives it.
///
/// From Great Scott Gadgets' own `cynthion_r1_4.py`:
///
/// ```python
/// ULPIResource("target_phy", 0,
///     data="R2 R1 P2 P1 N3 N1 M2 M1", clk="T4", clk_dir='o',
///     dir="R3", nxt="T2", stp="T3", rst="R4", rst_invert=True,
///     attrs=Attrs(IO_TYPE="LVCMOS33", SLEWRATE="FAST")),
/// ```
///
/// `data` is `dir="io"`, `clk_dir='o'` makes the FPGA drive the 60 MHz
/// clock, `stp` and `rst` are outputs, and `dir` and `nxt` are what the
/// transceiver drives. **All thirteen are on the left edge, at column 0**,
/// in bank 6 — which is why this port could not be built at all until that
/// edge was described, and why these thirteen are the oracle for it.
#[cfg(feature = "verilog")]
const TARGET_ULPI: [(&str, &str); 13] = [
    ("R2", "BIDIR"),
    ("R1", "BIDIR"),
    ("P2", "BIDIR"),
    ("P1", "BIDIR"),
    ("N3", "BIDIR"),
    ("N1", "BIDIR"),
    ("M2", "BIDIR"),
    ("M1", "BIDIR"),
    ("T4", "OUTPUT"),
    ("R3", "INPUT"),
    ("T2", "INPUT"),
    ("T3", "OUTPUT"),
    ("R4", "OUTPUT"),
];

/// The three VBUS switches, which are also on the left edge and which no
/// design could drive before it was described.
///
/// ```python
/// Resource("target_c_vbus_en", 0, Pins("K5", dir="o"), Attrs(IO_TYPE="LVCMOS33")),
/// Resource("control_vbus_en",  0, Pins("L1", dir="o"), Attrs(IO_TYPE="LVCMOS33")),
/// Resource("aux_vbus_en",      0, Pins("L2", dir="o"), Attrs(IO_TYPE="LVCMOS33")),
/// ```
///
/// Plain `Pins`, so active **high**: a zero keeps the switch off. And **no
/// `SLEWRATE`**, unlike the ULPI resource, which makes them the negative
/// control in the test below — `ecppack` leaves the slew field alone on
/// exactly the pads whose attributes do not ask for it.
///
/// Only `analyzer.bit` configures them; `selftest.bit` and `facedancer.bit`
/// leave all three alone, which the test asserts rather than skipping over.
#[cfg(feature = "verilog")]
const VBUS_SWITCHES: [&str; 3] = ["K5", "L1", "L2"];

/// The "what does `ecppack` write, **in full**, for a pad on the **left**
/// edge?" question, asked of the thirteen balls of the TARGET transceiver
/// and the three VBUS switches.
///
/// This is the measurement the left edge's tile rule rests on, and it is
/// asked this way round for the reason the other three
/// `what_lattices_own_packer_writes_for_a_...` tests are: the left edge
/// *looks* like the right edge mirrored, and a mirror is exactly the kind of
/// guess that decodes perfectly against itself and drives the wrong ball.
/// What the database says, and what all three of Great Scott Gadgets'
/// bitstreams confirm at absolute frame positions:
///
/// | | |
/// |---|---|
/// | The pad tile | one row **south** of the ball, a `PICL1*` or (at rows 13, 25, 37 and 49 of this die) a `MIB_CIB_LR` |
/// | The second `BASE_TYPE` | the ball's own row (`PICL0*`) for sides A and B, two rows south (`PICL2*`) for C and D |
/// | The `CIB` that ties data and enable | one column **east**, at column 1, from the buffer's own `JPADDO<s> <- E1_JA0` — where the right edge's says `W1_JA0` |
/// | Sides | **four**, A B C and D, and all four are used by these sixteen balls |
/// | What it costs | **exactly what the right edge costs**: 8 bits for `BIDIR_LVCMOS33`, 6 for `OUTPUT_LVCMOS33`, 5 for `INPUT_LVCMOS33`, plus 2 in the second copy for a bidirectional pad or an output and **none at all** for an input |
/// | Hysteresis, pull mode, slew rate | one bit each, in the pad tile, exactly as on the right edge |
///
/// **The rows do not mirror, and that is the finding.** Had the left edge
/// been written as the right edge reflected — pad tile one row *north* —
/// every one of these sixteen balls would have been configured in the tile
/// of a different ball, and the only thing that says otherwise is this
/// comparison.
///
/// Three negative controls are asserted as well, because a test that only
/// looks for bits that are set cannot tell a rule from a coincidence:
///
/// * **no hysteresis on an output.** `ecppack` writes `HYSTERESIS = ON` for
///   the inputs and the bidirectional pads and leaves it clear on `T4`,
///   `T3`, `R4` and the three switches, which is what `configure_io` does;
/// * **no slew rate on the switches.** All thirteen ULPI pins ask for
///   `SLEWRATE="FAST"` and have the bit; the three VBUS pins ask for nothing
///   and have it clear. So the field is written on request and not by
///   direction;
/// * **no `CIB` tie on any of them.** Every one of these pads has its data
///   wire *routed*, and the tie and the route are one mux, so a tie would
///   have been a second driver.
///
/// One known reading ambiguity shows up here and is pinned rather than
/// hidden: `R4` is side C of a C/D pair whose other half (`T3`) is also an
/// output, so the fewest-leftovers reading of its `BASE_TYPE` is the
/// *pseudo-differential* spelling `OUTPUT_LVCMOS33D`, whose pattern spans
/// the pair. All six bits of the plain `OUTPUT_LVCMOS33` are set inside it,
/// which is what matters for what this backend writes; see "What could not
/// be read back" in `docs/fpga-trellis.md`.
#[test]
#[cfg(feature = "verilog")]
fn what_lattices_own_packer_writes_for_a_left_edge_pad() {
    let Some(root) = chipdb() else { return };
    let db = trellis::open(&Disk(root), "", PART).unwrap();
    let fabric = db.load(&TrellisOptions::new()).unwrap();
    let mut checked = 0usize;
    for name in ["analyzer", "selftest", "facedancer"] {
        let Some(bytes) = reference(name) else {
            return;
        };
        let stream = Ecp5Stream::parse(&bytes, &formats).unwrap();
        let decoded = db.decode(&stream.cram);
        // `analyzer.bit` is the only one of the three whose design drives the
        // VBUS switches, so the other two are asked the opposite question
        // about them.
        let switches = name == "analyzer";

        let set = |at: (u32, u32), bit: &ConfigBit| {
            let (frame, index) = fabric
                .frames
                .locate(at, *bit)
                .unwrap_or_else(|| panic!("{bit:?} is outside {at:?}"));
            (stream.cram.get(frame, index), frame, index)
        };

        for (ball, dir) in TARGET_ULPI
            .iter()
            .copied()
            .chain(VBUS_SWITCHES.iter().map(|b| (*b, "OUTPUT")))
        {
            let switch = VBUS_SWITCHES.contains(&ball);
            let pad = fabric
                .pad(ball)
                .unwrap_or_else(|| panic!("{ball} is not in the ball map"));
            // Where it is, which is the whole question.
            assert_eq!(pad.edge, trellis::Edge::Left, "{ball}");
            assert_eq!(pad.bel.0, 0, "{ball}: the buffer is at column 0");
            assert_eq!(pad.pad_at, (0, pad.bel.1 + 1), "{ball}: one row south");
            let south = if matches!(pad.side, 'A' | 'B') { 0 } else { 2 };
            assert_eq!(pad.pic_at, (0, pad.bel.1 + south), "{ball}");
            assert_eq!(pad.cib_at.0, 1, "{ball}: the CIB is one column east");
            assert_eq!(pad.bank, 6, "{ball}: bank 6, from `pio_metadata`");

            // What it costs, which is bit for bit what the right edge costs.
            assert_eq!(pad.bidir_pad_bits.len(), 8, "{ball}: BIDIR_LVCMOS33");
            assert_eq!(pad.bidir_pic_bits.len(), 2, "{ball}");
            assert_eq!(pad.output_pad_bits.len(), 6, "{ball}: OUTPUT_LVCMOS33");
            assert_eq!(pad.output_pic_bits.len(), 2, "{ball}");
            assert_eq!(pad.input_pad_bits.len(), 5, "{ball}: INPUT_LVCMOS33");
            assert!(
                pad.input_pic_bits.is_empty(),
                "{ball}: an input's second copy is empty on this edge too"
            );
            assert_eq!(pad.hysteresis_bits.len(), 1, "{ball}");
            assert_eq!(pad.pull_bits(trellis::PULL_NONE).len(), 1, "{ball}");
            assert!(pad.pull_bits("DOWN").is_empty(), "{ball}: the default");
            assert_eq!(pad.slew_bits("FAST").len(), 1, "{ball}");
            assert!(pad.slew_bits("SLOW").is_empty(), "{ball}: the default");

            // What the file reads back for this pad, by name, through the
            // same database. Looked up before the branch because the two
            // files that do *not* drive the switches have to be asked about
            // it too.
            let field = format!("PIO{}.BASE_TYPE", pad.side);
            let value = decoded
                .enums
                .iter()
                .find(|(at, what, _)| *at == pad.pad_at && *what == field)
                .map(|(_, _, v)| v.as_str());

            if switch && !switches {
                // `selftest.bit` and `facedancer.bit` do not drive the
                // switches, and what that looks like is worth being exact
                // about rather than asserting the obvious thing and finding
                // it false. **The pull mode is clear** — a field of its own,
                // one bit, that nothing else wants — and **the base type
                // does not read back at all**. What is *not* true is that
                // every bit of the base type's pattern is clear: `K5` is
                // side B of a pair whose side A (`K4`,
                // `target_a_discharge`) both files do drive, and a
                // pseudo-differential value of side A's `BASE_TYPE` reaches
                // across the pair, so one of side B's six bits is set by
                // side A's setting. Hence "the pattern is not complete"
                // rather than "no bit of it is set".
                for bit in pad.pull_bits(trellis::PULL_NONE) {
                    let (on, frame, index) = set(pad.pad_at, bit);
                    assert!(
                        !on,
                        "F{frame}B{index} is `PULLMODE = NONE` for {ball} in {name}.bit, whose \
                         design does not drive that switch"
                    );
                }
                assert!(
                    !pad.output_pad_bits.iter().all(|bit| set(pad.pad_at, bit).0),
                    "{ball} has every bit of an output's base type set in {name}.bit, whose \
                     design does not drive that switch"
                );
                assert_eq!(
                    value, None,
                    "{name}.bit reads back a base type for {ball} and does not drive it"
                );
                continue;
            }

            // And every bit of it, at an absolute frame position, in their
            // file.
            let (pad_bits, pic_bits) = match dir {
                "BIDIR" => (&pad.bidir_pad_bits, &pad.bidir_pic_bits),
                "INPUT" => (&pad.input_pad_bits, &pad.input_pic_bits),
                _ => (&pad.output_pad_bits, &pad.output_pic_bits),
            };
            let mut wanted: Vec<(&str, (u32, u32), &[ConfigBit])> = vec![
                ("the base type", pad.pad_at, &pad_bits[..]),
                ("the second copy of it", pad.pic_at, &pic_bits[..]),
                (
                    "the pull mode",
                    pad.pad_at,
                    pad.pull_bits(trellis::PULL_NONE),
                ),
            ];
            if dir != "OUTPUT" {
                wanted.push(("hysteresis", pad.pad_at, &pad.hysteresis_bits[..]));
            }
            if !switch {
                wanted.push(("the slew rate", pad.pad_at, pad.slew_bits("FAST")));
            }
            for (what, at, bits) in wanted {
                for bit in bits {
                    let (on, frame, index) = set(at, bit);
                    assert!(
                        on,
                        "F{frame}B{index}, which this crate sets for {what} of a {dir} pad on \
                         {ball}, is clear in {name}.bit — whose own gateware has that ball on the \
                         TARGET port"
                    );
                    checked += 1;
                }
            }

            // THE NEGATIVE CONTROLS.
            if dir == "OUTPUT" {
                for bit in &pad.hysteresis_bits {
                    let (on, frame, index) = set(pad.pad_at, bit);
                    assert!(
                        !on,
                        "F{frame}B{index} is `HYSTERESIS = ON` for {ball}, an output, and \
                         {name}.bit has it set — so hysteresis is not input-only after all"
                    );
                }
            }
            if switch {
                for bit in pad.slew_bits("FAST") {
                    let (on, frame, index) = set(pad.pad_at, bit);
                    assert!(
                        !on,
                        "F{frame}B{index} is `SLEWRATE = FAST` for {ball}, whose resource asks \
                         for no slew rate, and {name}.bit has it set"
                    );
                }
            }
            // Nothing ties either of this pad's `CIB` wires: all sixteen have
            // a signal routed into the data wire, and the tie and the route
            // are one mux.
            let wire = if matches!(pad.side, 'A' | 'C') { 0 } else { 3 };
            for field in [format!("CIB.JA{wire}MUX"), format!("CIB.JB{wire}MUX")] {
                let tie = decoded
                    .enums
                    .iter()
                    .find(|(at, what, _)| *at == pad.cib_at && *what == field)
                    .map(|(_, _, v)| v.as_str());
                assert!(
                    tie.is_none(),
                    "{name}.bit ties {field} at {:?} to {tie:?} for {ball}, which is a second \
                     driver on a wire its own router drives",
                    pad.cib_at
                );
            }

            // And the reading taken above, so this is not only an assertion
            // about bit positions.
            let expected: &[&str] = match dir {
                "BIDIR" => &["BIDIR_LVCMOS33"],
                "INPUT" => &["INPUT_LVCMOS33"],
                // A pseudo-differential spelling reaches across the pair, so
                // an output whose partner is also an output reads back as the
                // `D` form. `R4` is the one here, and its six plain bits are
                // asserted set above either way.
                _ => &["OUTPUT_LVCMOS33", "OUTPUT_LVCMOS33D"],
            };
            assert!(
                value.is_some_and(|v| expected.contains(&v)),
                "{name}.bit: {field} at {:?} ({ball}) reads {value:?}, not one of {expected:?}",
                pad.pad_at
            );
            if ball == "R4" {
                assert_eq!(
                    value,
                    Some("OUTPUT_LVCMOS33D"),
                    "R4 is side C of a pair whose side D is also an output, so the \
                     fewest-leftovers reading is the pseudo-differential one. Correct this \
                     assertion if the resolution rule changes; it documents a reading, not a \
                     requirement."
                );
            }
        }

        // AND NOTHING ON THE WHOLE EDGE BELONGS TO NO PAD, which is the
        // honest direction and the one that would catch a tile rule that is
        // right for sixteen balls and wrong for the rest. Every
        // `PIO<s>.BASE_TYPE` these files set anywhere in column 0 is either a
        // pad tile or a second-copy tile of a ball this backend maps.
        let mut pads = 0usize;
        let mut copies = 0usize;
        let mut orphans: Vec<String> = Vec::new();
        for (at, field, value) in &decoded.enums {
            let Some(side) = field
                .strip_prefix("PIO")
                .and_then(|rest| rest.strip_suffix(".BASE_TYPE"))
                .and_then(|s| s.chars().next())
            else {
                continue;
            };
            if at.0 != 0 {
                continue;
            }
            let on = |pick: fn(&trellis::IoSite) -> (u32, u32)| {
                fabric
                    .io
                    .iter()
                    .any(|p| p.edge == trellis::Edge::Left && pick(p) == *at && p.side == side)
            };
            if on(|p| p.pad_at) {
                pads += 1;
            } else if on(|p| p.pic_at) {
                copies += 1;
            } else {
                orphans.push(format!("{field} = {value} at {at:?}"));
            }
        }
        assert!(
            orphans.is_empty(),
            "{name}.bit configures a left-edge PIO that belongs to no ball of the map: {orphans:?}"
        );
        // How many left-edge pads each file configures, which is the size of
        // the oracle and is asserted exactly so that a file that stopped
        // being one would be noticed.
        let expected = match name {
            "analyzer" => (58, 57),
            "selftest" => (52, 53),
            _ => (40, 40),
        };
        assert_eq!((pads, copies), expected, "{name}.bit: left-edge pads");
    }
    // 13 ULPI pins in three files and 3 switches in one. A bidirectional
    // ball is 8 bits of base type, 2 of second copy, and one each of pull
    // mode, hysteresis and slew rate; an input is 5 and **no** second copy
    // with the same three; an output is 6 and 2 with no hysteresis; a switch
    // is an output with no slew rate either.
    let per_file = 8 * (8 + 2 + 1 + 1 + 1) + 2 * (5 + 1 + 1 + 1) + 3 * (6 + 2 + 1 + 1);
    assert_eq!(
        checked,
        3 * per_file + 3 * (6 + 2 + 1),
        "every bit of every ball"
    );
}

/// The same question for the **bottom** edge, which on a caBGA-256 is
/// thirteen balls of bank 8 and nothing else.
///
/// Every one of those thirteen is a configuration pin — `D0`..`D7`, `CSN`,
/// `CS1N`, `HOLDN`, `DOUT` and `WRITEN` — and Great Scott Gadgets' own
/// designs use four of them: `int` on `T6` and the SPI flash on `T8`, `T7`
/// and `N8`, with `facedancer.bit` taking `T8` and `T7` as a quad-mode
/// bidirectional pair. So the edge has an oracle, and it says something the
/// other three edges do not:
///
/// | | |
/// |---|---|
/// | The pad tile | the ball's own position for side A, **one column east** for side B — the top edge's column rule |
/// | The second `BASE_TYPE` | **there is no second tile.** `PICB0` and `PICB1` hold the pad's own fields *and* the `DATAMUX_*` and `TRIMUX_TSREG` the top edge keeps in a `PICT<n>` a row away, and no position of row 50 or row 49 declares another `PIO<side>.BASE_TYPE`. So `pic_at == pad_at` |
/// | The `CIB` | one row **north**, at row 49, from `JPADDO<s> <- N1_JA0` (side A) and `N1E1_JA0` (side B) |
/// | Sides | **two**, A and B, which is what `PICB0` and `PICB1` declare and what the ball map uses |
/// | What it costs | **not what the other edges cost**: 10 bits for `BIDIR_LVCMOS33` and 7 for `OUTPUT_LVCMOS33` where the top and the two long edges spend 8 and 6. An input is 5, the same as everywhere |
///
/// The extra bits are this edge's own and not a second copy counted twice:
/// the pattern is one tile's. Hysteresis, the pull mode and the slew rate are
/// one bit each here as well, so the only things that differ are the base
/// type's width and the absence of a second tile to repeat it in.
///
/// **Nothing is loaded onto a board from this edge and nothing should be**:
/// `docs/fpga-trellis.md` says why — a design driving `D0`..`D7` is driving
/// the pins the part configures itself through.
#[test]
#[cfg(feature = "verilog")]
fn what_lattices_own_packer_writes_for_a_bottom_edge_pad() {
    let Some(root) = chipdb() else { return };
    let db = trellis::open(&Disk(root), "", PART).unwrap();
    let fabric = db.load(&TrellisOptions::new()).unwrap();
    // Which ball each file configures, and as what. `T6` is `int` and `R6` a
    // pseudo-supply pin; `T8` and `T7` are the SPI flash's `sdi` and `sdo` in
    // `analyzer.bit` and four of them — `T8 T7 M7 N7` — are the quad-mode
    // `dq` bus, bidirectional, in `facedancer.bit`; `N8` is the flash's chip
    // select. **`selftest.bit` configures exactly one**, `R6`, and that is
    // asserted rather than skipped: a file that is not an oracle must be
    // known not to be one.
    const BOTTOM: [(&str, &[(&str, &str)]); 3] = [
        (
            "analyzer",
            &[
                ("T6", "OUTPUT_LVCMOS33"),
                ("R6", "OUTPUT_LVCMOS33"),
                ("T8", "OUTPUT_LVCMOS33"),
                ("T7", "INPUT_LVCMOS33"),
                ("N8", "OUTPUT_LVCMOS33"),
            ],
        ),
        ("selftest", &[("R6", "OUTPUT_LVCMOS33")]),
        (
            "facedancer",
            &[
                ("T6", "OUTPUT_LVCMOS33"),
                ("R6", "OUTPUT_LVCMOS33"),
                ("T8", "BIDIR_LVCMOS33"),
                ("T7", "BIDIR_LVCMOS33"),
                ("M7", "BIDIR_LVCMOS33"),
                ("N7", "BIDIR_LVCMOS33"),
                ("N8", "OUTPUT_LVCMOS33"),
            ],
        ),
    ];
    let mut checked = 0usize;
    for (name, wanted) in BOTTOM {
        let Some(bytes) = reference(name) else {
            return;
        };
        let stream = Ecp5Stream::parse(&bytes, &formats).unwrap();
        let decoded = db.decode(&stream.cram);
        for (ball, standard) in wanted {
            let pad = fabric
                .pad(ball)
                .unwrap_or_else(|| panic!("{ball} is not in the ball map"));
            assert_eq!(pad.edge, trellis::Edge::Bottom, "{ball}");
            assert_eq!(pad.bel.1, 50, "{ball}: the buffer is on row 50");
            assert_eq!(
                pad.pad_at,
                (pad.bel.0 + u32::from(pad.side == 'B'), 50),
                "{ball}: side B is one column east"
            );
            assert_eq!(pad.pic_at, pad.pad_at, "{ball}: one tile, not two");
            assert_eq!(pad.cib_at, (pad.pad_at.0, 49), "{ball}: the CIB is north");
            assert_eq!(pad.bank, 8, "{ball}: bank 8, the configuration bank");
            // This edge's own widths, which are not the other edges'.
            assert_eq!(pad.bidir_pad_bits.len(), 10, "{ball}: BIDIR_LVCMOS33");
            assert_eq!(pad.output_pad_bits.len(), 7, "{ball}: OUTPUT_LVCMOS33");
            assert_eq!(pad.input_pad_bits.len(), 5, "{ball}: INPUT_LVCMOS33");
            assert_eq!(pad.output_pic_bits, pad.output_pad_bits, "{ball}");
            assert_eq!(pad.input_pic_bits, pad.input_pad_bits, "{ball}");
            assert_eq!(pad.hysteresis_bits.len(), 1, "{ball}");
            assert_eq!(pad.pull_bits(trellis::PULL_NONE).len(), 1, "{ball}");
            assert_eq!(pad.slew_bits("FAST").len(), 1, "{ball}");

            let field = format!("PIO{}.BASE_TYPE", pad.side);
            let value = decoded
                .enums
                .iter()
                .find(|(at, what, _)| *at == pad.pad_at && *what == field)
                .map(|(_, _, v)| v.as_str());
            assert_eq!(
                value,
                Some(*standard),
                "{name}.bit: {field} at {:?} ({ball})",
                pad.pad_at
            );
            let value = *standard;
            let bits = match value {
                "BIDIR_LVCMOS33" => &pad.bidir_pad_bits,
                "INPUT_LVCMOS33" => &pad.input_pad_bits,
                "OUTPUT_LVCMOS33" => &pad.output_pad_bits,
                other => panic!("{name}.bit has {field} = {other} on {ball}"),
            };
            for (what, bits) in [
                ("the base type", &bits[..]),
                ("the pull mode", pad.pull_bits(trellis::PULL_NONE)),
            ] {
                for bit in bits {
                    let (frame, index) = fabric.frames.locate(pad.pad_at, *bit).unwrap();
                    assert!(
                        stream.cram.get(frame, index),
                        "F{frame}B{index}, which this crate sets for {what} of a {value} pad on \
                         {ball}, is clear in {name}.bit"
                    );
                    checked += 1;
                }
            }
            // Hysteresis follows the direction here exactly as it does on the
            // other edges: on for an input or a bidirectional pad, clear for
            // an output.
            let hyst = pad.hysteresis_bits.iter().all(|bit| {
                let (frame, index) = fabric.frames.locate(pad.pad_at, *bit).unwrap();
                stream.cram.get(frame, index)
            });
            assert_eq!(
                hyst,
                value != "OUTPUT_LVCMOS33",
                "{name}.bit: hysteresis on {ball}, a {value} pad"
            );
            // And no slew rate on any of them: none of these resources asks
            // for one, unlike the ULPI pins of either transceiver.
            for bit in pad.slew_bits("FAST") {
                let (frame, index) = fabric.frames.locate(pad.pad_at, *bit).unwrap();
                assert!(
                    !stream.cram.get(frame, index),
                    "F{frame}B{index} is `SLEWRATE = FAST` on {ball}, which asks for none"
                );
            }
        }
        // Nothing on the whole edge belongs to no pad, the same honest
        // direction the left edge gets. There is no second-copy count here,
        // since the only tile is the pad tile.
        let mut pads = 0usize;
        let mut orphans: Vec<String> = Vec::new();
        for (at, field, value) in &decoded.enums {
            let Some(side) = field
                .strip_prefix("PIO")
                .and_then(|rest| rest.strip_suffix(".BASE_TYPE"))
                .and_then(|s| s.chars().next())
            else {
                continue;
            };
            if at.1 != 50 {
                continue;
            }
            if fabric
                .io
                .iter()
                .any(|p| p.edge == trellis::Edge::Bottom && p.pad_at == *at && p.side == side)
            {
                pads += 1;
            } else {
                orphans.push(format!("{field} = {value} at {at:?}"));
            }
        }
        assert!(
            orphans.is_empty(),
            "{name}.bit configures a bottom-edge PIO that belongs to no ball: {orphans:?}"
        );
        let expected = match name {
            "analyzer" => 5,
            "selftest" => 1,
            _ => 7,
        };
        assert_eq!(pads, expected, "{name}.bit: bottom-edge pads");
    }
    // An output is seven bits of base type and one of pull mode, an input
    // five and one, a bidirectional pad ten and one.
    assert_eq!(
        checked,
        // analyzer: T6, R6, T8 and N8 outputs, T7 an input.
        (7 + 1) * 4 + (5 + 1)
            // selftest: R6 alone.
            + (7 + 1)
            // facedancer: T6, R6 and N8 outputs, four bidirectional dq balls.
            + (7 + 1) * 3
            + (10 + 1) * 4,
        "every bit of every bottom-edge ball these files configure"
    );
}

/// What is left of Lattice's own bitstreams that this database cannot name,
/// on all three of them, and where it is.
///
/// This is the counterpart of `what_lattices_own_packer_writes_for_a_...`:
/// that one asks whether eight balls read back right, this one asks whether
/// anything anywhere does not. Both matter, and this one is the honest
/// direction — a decoder is only as good as the bits it cannot explain, and
/// naming them is how the pseudo-differential case was found in the first
/// place.
///
/// The answer, for `analyzer.bit`, `selftest.bit` and `facedancer.bit`
/// alike, is **five bits of one `DSP_SPINE_UL1` tile** and nothing else:
/// 250 001, 27 006 and 424 160 set bits and the same five left over in all
/// three, at the same position. The same five in three unrelated designs is
/// what says it is a property of the tile and not of a design — most likely
/// a feature the fuzzers never named, since the position is fixed and every
/// build of every design sets it.
///
/// Before the resolution rule changed these were 34, 33 and 25, and all the
/// difference was pad tiles: two bits for each pair of bidirectional pads
/// sharing one, on the left edge (the HyperRAM's bus) as well as the right
/// (the ULPI ones). So this test is the measurement that rule is judged by,
/// and it is asserted **exactly** rather than as "few", because a rule that
/// explains more bits than it should would pass a bound and fail this.
#[test]
fn the_only_bits_of_lattices_own_bitstreams_this_database_cannot_name() {
    let Some(root) = chipdb() else { return };
    let db = trellis::open(&Disk(root), "", PART).unwrap();
    for (name, bits) in [
        ("analyzer", 250_001usize),
        ("selftest", 27_006),
        ("facedancer", 424_160),
    ] {
        let Some(bytes) = reference(name) else {
            return;
        };
        let stream = Ecp5Stream::parse(&bytes, &formats).unwrap();
        let decoded = db.decode(&stream.cram);
        assert_eq!(decoded.bits, bits, "{name}: how big it is");
        let spelled: Vec<String> = decoded
            .leftovers
            .iter()
            .map(|(ty, at, bit)| format!("{ty} {bit} at {at:?}"))
            .collect();
        assert_eq!(
            spelled,
            [
                "DSP_SPINE_UL1 F11B0 at (3, 13)",
                "DSP_SPINE_UL1 F13B0 at (3, 13)",
                "DSP_SPINE_UL1 F2B0 at (3, 13)",
                "DSP_SPINE_UL1 F3B0 at (3, 13)",
                "DSP_SPINE_UL1 F5B0 at (3, 13)",
            ],
            "{name}"
        );
    }
}

/// Every pin of the auxiliary ULPI transceiver, in the platform file's own
/// order: the eight data balls, then `dir`, `nxt`, `stp`, `rst` and `clk`.
///
/// All thirteen are one `ULPIResource` and so all thirteen carry the same
/// `attrs=Attrs(IO_TYPE="LVCMOS33", SLEWRATE="FAST")`, whatever direction
/// Amaranth gives each of them — which is the point of asking about them
/// together, since nextpnr's condition for writing a slew rate is the
/// attribute and not the direction.
#[cfg(feature = "verilog")]
const AUX_ULPI_ALL: [&str; 13] = [
    "F16", "G15", "G16", "H15", "J15", "J16", "K15", "K16", "E16", "F15", "E15", "J13", "D16",
];

/// The "what does `ecppack` write, **in full**, for a slew rate?" question,
/// asked of the three files whose every ULPI pin asks for one.
///
/// This is the same question that found [`trellis::BANK_VCCIO`] and an
/// input's `PULLMODE` missing, asked about the last attribute of Great Scott
/// Gadgets' `ULPIResource` this backend did not write. The answer, read out
/// of their own bitstreams at absolute frame positions:
///
/// | | |
/// |---|---|
/// | Where | the **pad** tile, the one `HYSTERESIS` and `PULLMODE` are in |
/// | How much | **one bit** for `FAST`; `SLOW` is the field's default and is that bit clear |
/// | For which pads | all thirteen pins of the resource — inputs (`dir`, `nxt`), outputs (`stp`, `rst`, `clk`) and the eight bidirectional data balls alike |
/// | Of the base type's bits | **none**: it is a setting of its own, like the pull mode and unlike hysteresis |
/// | When this writes it | only when a constraint asks, which is nextpnr's own condition |
///
/// The last row is why this is a test about *their* files and not about this
/// crate's output: a design that does not ask for a slew rate must come out
/// of this flow bit for bit as it did before the field existed here, and
/// `the_bidirectional_design_routes_and_configures_what_its_header_promises`
/// and the rest are the assertions that say so.
#[test]
#[cfg(feature = "verilog")]
fn what_lattices_own_packer_writes_for_a_slew_rate() {
    let Some(root) = chipdb() else { return };
    let db = trellis::open(&Disk(root), "", PART).unwrap();
    let fabric = db.load(&TrellisOptions::new()).unwrap();
    let mut checked = 0usize;
    for name in ["analyzer", "selftest", "facedancer"] {
        let Some(bytes) = reference(name) else {
            return;
        };
        let stream = Ecp5Stream::parse(&bytes, &formats).unwrap();
        let decoded = db.decode(&stream.cram);
        for ball in AUX_ULPI_ALL {
            let pad = fabric
                .pad(ball)
                .unwrap_or_else(|| panic!("{ball} is not in the ball map"));
            // One bit, and the default is that bit clear.
            assert_eq!(
                pad.slew_bits("FAST").len(),
                1,
                "{ball}: PIO{}.SLEWRATE = FAST",
                pad.side
            );
            assert!(
                pad.slew_bits("SLOW").is_empty(),
                "{ball}: SLOW is the field's default and costs nothing"
            );
            // A setting of its own: the base type does not contain it, so a
            // pad written without it is written without it.
            for bits in [
                &pad.bidir_pad_bits,
                &pad.input_pad_bits,
                &pad.output_pad_bits,
            ] {
                assert!(
                    !bits.iter().any(|bit| pad.slew_bits("FAST").contains(bit)),
                    "{ball}: the slew rate is no longer a setting of its own"
                );
            }
            // And it is set, in their file, at the absolute frame position
            // this crate would write.
            for bit in pad.slew_bits("FAST") {
                let (frame, index) = fabric
                    .frames
                    .locate(pad.pad_at, *bit)
                    .unwrap_or_else(|| panic!("{bit:?} is outside {:?}", pad.pad_at));
                assert!(
                    stream.cram.get(frame, index),
                    "F{frame}B{index}, which is PIO{}.SLEWRATE = FAST on {ball}, is clear in \
                     {name}.bit — whose platform file asks for SLEWRATE=FAST on that very pin",
                    pad.side
                );
                checked += 1;
            }
            // Read back through the database by name, too, so this is not
            // only an assertion about a bit position.
            let field = format!("PIO{}.SLEWRATE", pad.side);
            let value = decoded
                .enums
                .iter()
                .find(|(at, what, _)| *at == pad.pad_at && what == &field)
                .map(|(_, _, value)| value.as_str());
            assert_eq!(value, Some("FAST"), "{name}.bit: {field} on {ball}");
        }
    }
    assert_eq!(checked, 3 * 13, "one bit per ULPI pin per file");
}

/// Where every flip-flop's data comes from, in Lattice's own bitstreams for
/// this very board, and what they do about one whose data is a constant.
///
/// This is the "what does the vendor write, **in full**?" question asked
/// about the defect that cost eight rounds of looking somewhere else: a
/// flip-flop whose data input is the constant zero. The answer, read out of
/// `analyzer.bit`, `selftest.bit` and `facedancer.bit` by walking their own
/// arcs backwards from every `M` wire:
///
/// | | |
/// |---|---|
/// | Undriven data wires | **none.** Every one of 1135 (analyzer), 215 (selftest) and 3132 (facedancer) flip-flops with `REG<n>.SD = 0` has something routed to its `M` wire. The vendor never leaves that wire floating |
/// | What a constant is made of | a **lookup table**, `SLICEA.K0` in all four cases, with `INIT` all zeros for a zero and all ones for a one, every one of its four inputs tied high (`A0MUX`..`D0MUX = 1`), `MODE` left at `LOGIC` |
/// | How many | **one per constant per design**, shared: analyzer has one of each feeding 12 and 18 flip-flops, facedancer one of each feeding 8 and 32, and its output fans out to nine hundred-odd sinks across the whole die |
/// | What it costs | sixteen `INIT` bits for a zero, **none** for a one — all ones is the field's default — plus the four tie bits either way |
/// | What they never write | `SLICE<l>.M<n>MUX`. The database declares a `1` value for it, which would tie the `M` wire high for two bits and no LUT at all, and not one of the three files sets it anywhere |
///
/// That is nextpnr's `pack_constants` verbatim — a `$PACKER_GND` and a
/// `$PACKER_VCC` LUT4 with `INIT` 0 and 0xFFFF — and it is what
/// `techcells::drive_constant_data` now builds, which is why this test is
/// about *their* files: it is the statement of intent the flow is measured
/// against.
///
/// `selftest.bit` has no constant on a flip-flop's data pin at all, and that
/// is asserted rather than skipped: a design that needs no constant is the
/// case the flow must not change.
#[test]
fn what_lattices_own_packer_writes_for_a_constant() {
    let Some(root) = chipdb() else { return };
    let db = trellis::open(&Disk(root), "", PART).unwrap();
    let fabric = db.load(&TrellisOptions::new()).unwrap();
    // Per file: how many flip-flops take their data from the fabric at all,
    // then the lookup tables that make a zero and the ones that make a one.
    let expected: [(&str, usize, Vec<Constant>, Vec<Constant>); 3] = [
        (
            "analyzer",
            1135,
            vec![((38, 27), 'A', 0, 12)],
            vec![((5, 27), 'A', 0, 18)],
        ),
        ("selftest", 215, vec![], vec![]),
        (
            "facedancer",
            3132,
            vec![((11, 6), 'A', 0, 8)],
            vec![((64, 8), 'A', 0, 32)],
        ),
    ];
    for (name, fabric_fed, zeros, ones) in expected {
        let Some(bytes) = reference(name) else { return };
        let stream = Ecp5Stream::parse(&bytes, &formats).unwrap();
        let decoded = db.decode(&stream.cram);
        let (arcs, unresolved) = db.resolved_arcs(&decoded);
        assert!(unresolved.is_empty(), "{name}: {unresolved:?}");
        let mut driver = std::collections::BTreeMap::new();
        for (to, from) in &arcs {
            driver.insert(to.clone(), from.clone());
        }
        // Every flip-flop whose data comes from the fabric, and where that
        // data ultimately comes from.
        let mut undriven: Vec<String> = Vec::new();
        let mut fed_by: std::collections::BTreeMap<(String, (u32, u32)), usize> =
            std::collections::BTreeMap::new();
        let mut flops = 0usize;
        for (at, field, value) in &decoded.enums {
            let Some(z) = fabric_data_index(field, value) else {
                continue;
            };
            flops += 1;
            let mut wire = (format!("M{z}"), *at);
            if !driver.contains_key(&wire) {
                undriven.push(format!("M{z} at X{}Y{}", at.0, at.1));
                continue;
            }
            let mut seen = std::collections::BTreeSet::new();
            while let Some(next) = driver.get(&wire) {
                if !seen.insert(next.clone()) {
                    break;
                }
                wire = next.clone();
            }
            *fed_by.entry(wire).or_default() += 1;
        }
        assert_eq!(flops, fabric_fed, "{name}: flip-flops with REG<n>.SD = 0");
        // The headline: the vendor never leaves a flip-flop's data wire
        // floating. That is the check this flow did not have for eight
        // rounds of looking somewhere else.
        assert!(
            undriven.is_empty(),
            "{name}.bit has {} flip-flop(s) with nothing routed to their data wire: {undriven:?}",
            undriven.len()
        );
        // Of those sources, the ones that are a constant lookup table.
        let mut found_zero: Vec<Constant> = Vec::new();
        let mut found_one: Vec<Constant> = Vec::new();
        for ((wire, at), fed) in &fed_by {
            let Some(index) = wire.strip_prefix('F').and_then(|n| n.parse::<u32>().ok()) else {
                continue;
            };
            let letter = ['A', 'B', 'C', 'D'][(index / 2) as usize];
            let half = index % 2;
            let field = format!("SLICE{letter}.K{half}.INIT");
            let init = decoded
                .words
                .iter()
                .find(|(pos, what, _)| pos == at && *what == field)
                .map(|(_, _, value)| value.as_str())
                // A word at its default is not reported, and this field's
                // default is all ones.
                .unwrap_or("1111111111111111");
            let here = (*at, letter, half, *fed);
            if init.chars().all(|c| c == '0') {
                found_zero.push(here);
            } else if init.chars().all(|c| c == '1') {
                found_one.push(here);
            }
        }
        assert_eq!(found_zero, zeros, "{name}: the LUTs that make a zero");
        assert_eq!(found_one, ones, "{name}: the LUTs that make a one");

        // And what those cost, at absolute frame positions, read as the bits
        // this crate's own `LutBits` would write.
        for (at, letter, half, _) in zeros.iter().chain(ones.iter()) {
            let ty = fabric
                .arch
                .tile_index_at(at.0, at.1)
                .expect("a position of the grid");
            let lut = fabric
                .luts
                .get(&(ty, format!("SLICE{letter}.K{half}")))
                .expect("a logic tile declares eight lookup tables");
            let zero = zeros.iter().any(|(pos, _, _, _)| pos == at);
            for (bit, groups) in lut.init_zero.iter().enumerate() {
                for bit_at in groups {
                    let (frame, index) = fabric
                        .frames
                        .locate(*at, *bit_at)
                        .expect("a bit of the position it belongs to");
                    assert_eq!(
                        stream.cram.get(frame, index),
                        zero,
                        "{name}.bit: F{frame}B{index} is bit {bit} of SLICE{letter}.K{half}.INIT \
                         at X{}Y{}, the LUT that makes the constant {}",
                        at.0,
                        at.1,
                        u32::from(!zero)
                    );
                }
            }
            // Every input tied high, whichever constant it makes, which is
            // what makes the value independent of what an unrouted input
            // reads as.
            for (input, groups) in lut.tie_high.iter().enumerate() {
                assert!(!groups.is_empty(), "input {input} has no tie");
                for bit_at in groups {
                    let (frame, index) = fabric
                        .frames
                        .locate(*at, *bit_at)
                        .expect("a bit of the position it belongs to");
                    assert!(
                        stream.cram.get(frame, index),
                        "{name}.bit: F{frame}B{index}, which ties input {input} of \
                         SLICE{letter}.K{half} at X{}Y{} high, is clear",
                        at.0,
                        at.1
                    );
                }
            }
        }

        // The slice's own tie for an `M` wire, which the database declares
        // and the vendor does not use anywhere.
        let ties: Vec<&String> = decoded
            .enums
            .iter()
            .filter(|(_, field, _)| {
                field.contains(".M") && field.ends_with("MUX") && !field.contains("MODE")
            })
            .map(|(_, field, _)| field)
            .collect();
        assert!(
            ties.is_empty(),
            "{name}.bit ties an M wire in the slice: {ties:?}"
        );
    }
}

/// The bits one setting of a mux needs, as `(frame, bit, wants it clear)`
/// inside the tile, sorted so two spellings of the same pattern compare equal.
type Pattern = Vec<(u32, u32, bool)>;

/// One source of a mux: where it comes from, and the pattern that selects it.
type Source = (String, Pattern);

/// **What an unused reset wire is, in the database and in Lattice's own
/// files** — the question left open beside the constant, and it is settled
/// here without a board.
///
/// `configure_registers` writes nothing for a flip-flop that does not use its
/// reset, and the note beside the constant said why that was uncomfortable:
/// "an unrouted `LSR` evidently does not hold a flop in reset the way an
/// unrouted `M` held its data at one — but *why* is unmeasured, and a register
/// that resets itself every clock would look exactly like the `stage` fault
/// did". Three things, and the third is the answer.
///
/// **1. The reset wire has a constant zero and the data wire has no constant
/// at all.** `CIB.JLSR0MUX = 0` is not a field of its own: it is a twentieth
/// code point of the *same nineteen-source mux* that `PLC2`'s `.mux LSR0`
/// describes — the same two bits per source, at the same position, because a
/// logic position's `CIB` and `PLC2` tiles overlap. So "tie the reset low" and
/// "route something to the reset" are one mux with one bit pattern, and one of
/// its settings is a zero. A flip-flop's data wire has **no** such setting:
/// there is no `CIB.JM<n>MUX` in the database, and the only constant the slice
/// offers on `M` at all is `SLICE<l>.M<n>MUX = 1`, a **one**. The hardware can
/// hold a reset low and cannot hold a data pin low, which is the whole reason
/// one of them needed `techcells::drive_constant_data` and the other did not.
///
/// | Pin | Constants the database offers |
/// |---|---|
/// | `JCE<n>` (enable) | `1` only — an unused enable must be high or the flop never clocks |
/// | `JCLK<n>` (clock) | `0` only |
/// | `JLSR<n>` (reset) | `0` only |
/// | `JD<n>` (a lookup table's inputs) | `0` **and** `1` |
/// | `JM<n>` (a flip-flop's data) | **none**, and the slice's own tie is a `1` |
///
/// **2. No flip-flop of the three reference files is in `PRLD` mode**, so
/// `LSRMODE` is not what takes their resets out of the question and the wire
/// is.
///
/// **3. And their own working bitstreams leave hundreds of flip-flops on a
/// reset wire that nothing drives and nothing ties.** Of the logic tiles that
/// hold flip-flops, the ones with no arc *and* no tie on either of the tile's
/// two `LSR` wires: **84 of 438** in `analyzer.bit`, 3 of 91 in
/// `selftest.bit`, **551 of 1159** in `facedancer.bit`. If an unrouted `LSR`
/// held a flop in reset, `analyzer.bit` would be a logic analyser with 84
/// tiles of dead registers, and it is Great Scott Gadgets' shipped gateware.
///
/// And the ties they *do* write — 30 in `analyzer.bit`, none in
/// `selftest.bit`, 153 in `facedancer.bit` — are **never at a position that
/// holds a flip-flop**, not one of the 183. So the vendor does not tie a reset
/// wire for a flip-flop's sake either; those ties belong to something else in
/// the `CIB`, and the note's guess that they were the flops' is wrong.
///
/// That retires the question. What it does **not** settle is a voltage:
/// nothing here measures what an unselected mux output reads as, on `LSR` or
/// on `M`. The `M` case was measured the expensive way, by a register coming
/// up set on a part; the `LSR` case is settled the cheap way instead, by three
/// of the vendor's own files not doing it in a thousand places.
#[test]
fn what_lattices_own_packer_writes_for_an_unused_reset() {
    let Some(root) = chipdb() else { return };
    let db = trellis::open(&Disk(root), "", PART).unwrap();

    // ---- 1. which control pins the CIB can tie, and to what ----
    let cib = db
        .tile_database("CIB")
        .expect("every logic position has a CIB tile");
    let ties = |stem: &str| -> Vec<String> {
        let mut values: Vec<String> = cib
            .enums
            .iter()
            .filter(|(field, _, _)| field.starts_with(&format!("CIB.{stem}")))
            .flat_map(|(_, _, values)| values.iter())
            .map(|(value, _)| value.clone())
            .filter(|value| value == "0" || value == "1")
            .collect();
        values.sort();
        values.dedup();
        values
    };
    assert_eq!(ties("JCE"), ["1"], "an unused enable is tied high, only");
    assert_eq!(ties("JCLK"), ["0"], "an unused clock is tied low, only");
    assert_eq!(ties("JLSR"), ["0"], "an unused reset is tied low, only");
    assert_eq!(
        ties("JD"),
        ["0", "1"],
        "a lookup table's input can be tied either way"
    );
    assert_eq!(
        ties("JM"),
        [] as [String; 0],
        "a flip-flop's data pin has no tie at all, which is the whole reason \
         `techcells::drive_constant_data` exists"
    );

    // The one constant the *slice* offers on a data pin, and it is a one:
    // exactly what an unrouted wire already reads as, which is why it buys
    // nothing and why a zero has to be built.
    let plc2 = db
        .tile_database("PLC2")
        .expect("the logic tile of this family");
    let slice_m: Vec<&str> = plc2
        .enums
        .iter()
        .filter(|(field, _, _)| field.starts_with("SLICEA.M") && field.ends_with("MUX"))
        .flat_map(|(_, _, values)| values.iter())
        .map(|(value, _)| value.as_str())
        .filter(|value| *value == "0" || *value == "1")
        .collect();
    assert!(
        !slice_m.is_empty() && slice_m.iter().all(|value| *value == "1"),
        "the slice's tie for a data pin is a one and only a one: {slice_m:?}"
    );

    // And the shape that makes the reset's zero a zero: `CIB.JLSR0MUX` and
    // `PLC2`'s `.mux LSR0` are the **same mux**, so the tie is one more source
    // of it — a setting no route can collide with, and one the data wire's mux
    // has no equivalent of.
    let pattern = |bits: &[reticle::fpga::trellis::parse::DbBit]| -> Pattern {
        let mut out: Pattern = bits.iter().map(|b| (b.frame, b.bit, b.inverted)).collect();
        out.sort_unstable();
        out
    };
    let sources = |db: &reticle::fpga::trellis::parse::TileDatabase, sink: &str| -> Vec<Source> {
        let mut out: Vec<Source> = db
            .muxes
            .iter()
            .filter(|(to, _, _)| to == sink)
            .map(|(_, from, bits)| (from.clone(), pattern(bits)))
            .collect();
        out.sort();
        out
    };
    let in_the_cib = sources(cib, "JLSR0");
    let in_the_plc = sources(plc2, "LSR0");
    assert!(!in_the_plc.is_empty(), "the logic tile routes a reset wire");
    assert_eq!(
        in_the_cib, in_the_plc,
        "`CIB.JLSR0`'s mux and `PLC2.LSR0`'s mux are the same bits, so the tie is a source of \
         the routing mux and not a field beside it"
    );
    let tie = cib
        .enums
        .iter()
        .find(|(field, _, _)| field == "CIB.JLSR0MUX")
        .and_then(|(_, _, values)| values.iter().find(|(value, _)| value == "0"))
        .map(|(_, bits)| pattern(bits))
        .expect("the reset wire can be tied low");
    assert!(
        in_the_plc.iter().all(|(_, bits)| *bits != tie),
        "the tie's pattern is one of the mux's routing sources, so it is not a distinct setting"
    );
    assert_eq!(tie.len(), 2, "one code point of a two-bits-per-source mux");

    // ---- 2. and what their own files do with it ----
    //
    // Per file: logic tiles holding at least one flip-flop; of those, the ones
    // with **nothing at all** on either of the tile's two reset wires — not
    // routed and not tied; and the ties the packer did write, with how many of
    // them sit in a tile whose *other* reset wire carries a signal.
    let expected: [(&str, usize, usize, usize, usize); 3] = [
        ("analyzer", 438, 84, 30, 0),
        ("selftest", 91, 3, 0, 0),
        ("facedancer", 1159, 551, 153, 0),
    ];
    for (name, with_flops, bare, written, at_a_flop_tile) in expected {
        let Some(bytes) = reference(name) else { return };
        let stream = Ecp5Stream::parse(&bytes, &formats).unwrap();
        let decoded = db.decode(&stream.cram);
        let (arcs, unresolved) = db.resolved_arcs(&decoded);
        assert!(unresolved.is_empty(), "{name}: {unresolved:?}");
        // Where a reset actually arrives, as a fact about the file's own arcs,
        // kept per mux: a tile has two and they are independent.
        let mut routed: std::collections::BTreeSet<((u32, u32), u32)> =
            std::collections::BTreeSet::new();
        for (to, _) in &arcs {
            let (wire, at) = to;
            if let Some(c) = wire.strip_prefix("LSR").and_then(|n| n.parse::<u32>().ok()) {
                routed.insert((*at, c));
            }
        }
        // Where the flip-flops are, where a tie was written, and whether any
        // flop is in `PRLD` mode — which would take the reset out of the
        // question a different way and has to be ruled out, not assumed.
        let mut flops: std::collections::BTreeSet<(u32, u32)> = std::collections::BTreeSet::new();
        let mut ties: std::collections::BTreeSet<((u32, u32), u32)> =
            std::collections::BTreeSet::new();
        let mut preload = 0usize;
        for (at, field, value) in &decoded.enums {
            if fabric_data_index(field, value).is_some() {
                flops.insert(*at);
            }
            if field.ends_with(".LSRMODE") && value == "PRLD" {
                preload += 1;
            }
            if let Some(c) = field
                .strip_prefix("CIB.JLSR")
                .and_then(|rest| rest.strip_suffix("MUX"))
                .and_then(|n| n.parse::<u32>().ok())
                && value == "0"
            {
                ties.insert((*at, c));
            }
        }
        assert_eq!(
            preload, 0,
            "{name}.bit puts a flip-flop in PRLD mode, so `LSRMODE` and not the wire is what \
             takes its reset out of the question and this measurement means something else"
        );
        // The tiles that hold flip-flops and have **nothing** on either reset
        // wire: no arc, no tie. If an unrouted `LSR` reset a flop every clock,
        // a working bitstream could not contain one of these.
        let bare_tiles: Vec<(u32, u32)> = flops
            .iter()
            .copied()
            .filter(|at| (0..2).all(|c| !routed.contains(&(*at, c)) && !ties.contains(&(*at, c))))
            .collect();
        // And where the ties they *did* write are, which is the other half of
        // the answer: not in the tiles that hold the flip-flops.
        let beside: usize = ties.iter().filter(|(at, _)| flops.contains(at)).count();
        assert_eq!(flops.len(), with_flops, "{name}: tiles holding flip-flops");
        assert_eq!(
            bare_tiles.len(),
            bare,
            "{name}: tiles with flip-flops and nothing at all on either reset wire"
        );
        assert_eq!(ties.len(), written, "{name}: `CIB.JLSR<n>MUX = 0` written");
        assert_eq!(
            beside, at_a_flop_tile,
            "{name}: of those, the ones at a position that holds a flip-flop"
        );
        // The headline, and the reason this flow's silence about an unused
        // `LSR` is a tidiness gap and not a correctness one: their own working
        // bitstream leaves hundreds of flip-flops sitting on a reset wire that
        // nothing drives and nothing ties.
        assert!(
            bare_tiles.len() > 2 * ties.len(),
            "{name}.bit ties a serious fraction of its unused reset wires ({} tied against {} \
             left bare), which would make this flow's silence a real gap",
            ties.len(),
            bare_tiles.len()
        );
    }
}

/// One constant driver of a reference bitstream: where it is, which slice
/// and which half of it, and how many flip-flops take their data from it.
type Constant = ((u32, u32), char, u32, usize);

/// The flip-flop index a `SLICE<l>.REG<n>.SD` field names, for the value
/// `0` — the one that says the data comes from the fabric's `M` wire — and
/// `None` for any other field or value.
fn fabric_data_index(field: &str, value: &str) -> Option<u32> {
    if value != "0" {
        return None;
    }
    let rest = field.strip_prefix("SLICE")?;
    let letter = *rest.as_bytes().first()?;
    let half = rest.strip_prefix(&format!("{}.REG", char::from(letter)))?;
    let half = half.strip_suffix(".SD")?.parse::<u32>().ok()?;
    let letter = u32::from(letter.checked_sub(b'A')?);
    (letter < 4 && half < 2).then_some(2 * letter + half)
}

/// A register bit nothing in the design ever sets is **built**, out of a
/// constant this flow makes, and the bit comes up **clear**.
///
/// This test used to pin a refusal. The refusal was honest — a flip-flop
/// whose data input nothing drives comes up as a *one* on this family, so
/// writing one would have been writing a device that does something else —
/// but refusing is a capability regression: a register bit that is genuinely
/// constant is legal Verilog and legal silicon, and this backend now builds
/// it the way Lattice's own packer does. See
/// `what_lattices_own_packer_writes_for_a_constant` for what that is, read
/// out of their own bitstreams.
///
/// `testdata/fpga/cynthion/wide_state.v` is the reproducer: three bits, four
/// values, so `state[2]` is a flip-flop whose data input is the constant
/// zero. `ip/usb/usb_device_fs/rtl/usb_ctrl_ep.v` had exactly that in its
/// `stage` register, and read back off a real ECP5 through a debug port
/// `stage` was **5**: every `case (stage)` label missed, every IN token the
/// host sent was answered from the `default` arm with a NAK, and the
/// transfer died of the five-second timeout the kernel prints as `device
/// descriptor read/64, error -110`. Nothing about that bitstream was
/// unexplained and 26 916 of 26 916 bits decoded; the only thing wrong was a
/// flip-flop loading a one where the design said zero.
///
/// What is pinned here is the whole of the fix:
///
/// 1. the design **compiles**, places, routes and configures;
/// 2. the netlist holds the constant driver, by name, and only the one the
///    design needs;
/// 3. the finished bitstream holds exactly one lookup table whose `INIT` is
///    all zeros — the constant — and its four inputs are tied high, so its
///    output does not depend on what an unrouted input reads as;
/// 4. the flip-flop that wanted the zero takes its data, through the
///    bitstream's **own** arcs walked backwards, from that lookup table:
///    nothing is floating any more;
/// 5. and every one of the image's set bits still decodes.
#[test]
#[cfg(all(feature = "verilog", feature = "synth"))]
fn a_register_bit_nothing_drives_is_built_from_a_constant() {
    let Some(root) = chipdb() else { return };
    let db = trellis::open(&Disk(root), "", PART).unwrap();
    let fabric = db.load(&TrellisOptions::new()).unwrap();
    // Placed by the seeded anneal, the flow's default before 2026-12-14,
    // because the counts below are that placement's: `trellis::place_options`
    // places it differently (an image of 182 set bits, not 187). See `docs/fpga-placement.md`, "The other
    // fabrics".
    let (_, stream, pads, _, _, routed) = compile_placed(
        &fabric,
        &["testdata/fpga/cynthion/wide_state.v"],
        "testdata/fpga/cynthion/wide_state.rcf",
        &reticle::fpga::place::PlaceOptions::default(),
    );

    // ---- 1. it builds ----
    assert_eq!(pads, 2, "a clock in and one LED out");
    assert_eq!(routed.ffs, 3, "three bits, and the third is the constant");
    assert!(routed.dropped.is_empty(), "{:?}", routed.dropped);

    // ---- 2. the constant driver is in the netlist, and only the one ----
    let luts: Vec<&str> = routed
        .netlist
        .instances
        .iter()
        .filter(|i| i.kind == "lut")
        .map(|i| i.name.as_str())
        .collect();
    assert_eq!(
        luts.iter().filter(|n| n.starts_with("const0")).count(),
        1,
        "one driver for the one constant the design needs: {luts:?}"
    );
    assert!(
        !luts.iter().any(|n| n.starts_with("const1")),
        "nothing in this design wants a one: {luts:?}"
    );

    // ---- 3. and one in the bitstream, with its inputs tied ----
    let decoded = db.decode(&stream.cram);
    let zero_luts: Vec<((u32, u32), String)> = decoded
        .words
        .iter()
        .filter(|(_, field, value)| field.ends_with(".INIT") && value.chars().all(|c| c == '0'))
        .map(|(at, field, _)| (*at, field.clone()))
        .collect();
    assert_eq!(
        zero_luts.len(),
        1,
        "one lookup table holding the constant zero: {zero_luts:?}"
    );
    let (at, field) = &zero_luts[0];
    let bel = field.trim_end_matches(".INIT");
    let letter = bel.as_bytes()[5];
    let half: u32 = bel[bel.len() - 1..].parse().unwrap();
    let ty = fabric.arch.tile_index_at(at.0, at.1).unwrap();
    let lut = fabric.luts.get(&(ty, bel.to_owned())).unwrap();
    for (input, groups) in lut.tie_high.iter().enumerate() {
        for bit_at in groups {
            let (frame, index) = fabric.frames.locate(*at, *bit_at).unwrap();
            assert!(
                stream.cram.get(frame, index),
                "F{frame}B{index} ties input {input} of {bel} at X{}Y{} high, and it is clear: a \
                 constant whose inputs are not tied depends on what an unrouted input reads as",
                at.0,
                at.1
            );
        }
    }

    // ---- 4. the flip-flop's data comes from it ----
    //
    // Walked backwards through the bitstream's own arcs, so this is a
    // statement about the file and not about the router's bookkeeping.
    let (arcs, unresolved) = db.resolved_arcs(&decoded);
    assert!(unresolved.is_empty(), "{unresolved:?}");
    let mut driver = std::collections::BTreeMap::new();
    for (to, from) in &arcs {
        driver.insert(to.clone(), from.clone());
    }
    let index = 2 * u32::from(letter - b'A') + half;
    let output = (format!("F{index}"), *at);
    let mut fed = 0usize;
    let mut floating: Vec<String> = Vec::new();
    for (pos, sd, value) in &decoded.enums {
        let Some(z) = fabric_data_index(sd, value) else {
            continue;
        };
        let start = (format!("M{z}"), *pos);
        let mut wire = start.clone();
        let mut seen = std::collections::BTreeSet::new();
        while let Some(next) = driver.get(&wire) {
            if !seen.insert(next.clone()) {
                break;
            }
            wire = next.clone();
        }
        if wire == start {
            floating.push(format!("M{z} at X{}Y{}", pos.0, pos.1));
        } else if wire == output {
            fed += 1;
        }
    }
    assert!(
        floating.is_empty(),
        "a flip-flop's data wire has nothing routed to it: {floating:?}"
    );
    assert_eq!(
        fed, 1,
        "exactly one flip-flop of this design takes its data from the constant"
    );

    // ---- 5. and every bit still decodes ----
    assert_eq!(
        decoded.bits,
        stream.cram.count_ones(),
        "the decoder and the writer disagree about how many bits are set"
    );
    assert_eq!(
        decoded.unexplained, 0,
        "{} of {} bit(s) belong to no feature the database names: {:?}",
        decoded.unexplained, decoded.bits, decoded.leftovers
    );
    let (selected, _) = db.resolved_arcs(&decoded);
    assert_eq!(
        selected, routed.wires,
        "the bits select connections the router did not choose, or fail to select ones it did"
    );
    // The size of the finished image. **It is placement-dependent** — an
    // arc costs bits and the placer chooses which arcs a route takes — and
    // it moved from 199 to 180 when the annealer gained a range limit and
    // began routing this design shorter: see `docs/fpga-placement.md`.
    //
    // What the constant costs *inside* the image is not placement-dependent
    // and was measured when it was added, under the old schedule: without a
    // constant driver the same design was 171 bits, 45 arcs that cost bits,
    // 4 `.config` words and 34 enumerated fields, and with one it was 199,
    // 47, 5 and 38. The 28 new bits were all accounted for — **16** for the
    // `INIT` of the lookup table, one bit per entry of a truth table that is
    // all zeros, **8** for the four two-bit ties that hold its inputs high,
    // and **4** for the two arcs that carry its output to the flip-flop's
    // `M` wire, two bits each. The structural checks above are what pin
    // those; this total is here so that a change which quietly doubles the
    // image is noticed.
    //
    // **18 October 2026:** the placer and the router moved it again, to 187, on `perf(place): the anneal starts as wide as legalisation moved a cell`, `perf(route): a free first pass, a box from the second, and a charge of two a tile` and `perf(xray): a wire costs the router one, not one per tile it crosses`. Attributed by running these three tests on `origin/master` alone in a worktree, where they fail with the same numbers.
    assert_eq!(decoded.bits, 187, "the size of the finished image");
    assert_eq!(decoded.words.len(), 5, "four mapped LUTs and the constant");
}

/// **No seed chooses this flow's placement.** Built twice at one seed and
/// once at another with the flow's own options (`trellis::place_options`), a
/// 16-word FIFO lands on the same sites and gives the same bits every time;
/// the seeded anneal on the same design at the same two seeds does not agree
/// with itself, which is what makes the first assertions able to fail.
///
/// What it would catch: a seed or any other varying input (a `HashMap`'s
/// order, an uninitialised count) reaching the default placement, or the
/// default going back to the anneal. What it would not: whether the one
/// placement is a good one, which `docs/fpga-placement.md`, "The other
/// fabrics", measured.
#[test]
#[cfg(all(feature = "verilog", feature = "synth"))]
fn the_flows_placement_is_one_placement_whatever_the_seed() {
    use reticle::fpga::place::PlaceOptions;
    let Some(fabric) = open() else { return };
    let paths = [
        "testdata/fpga/ecp5/fifo_sync_16.v",
        "ip/memory/fifo_sync/rtl/fifo_sync.v",
    ];
    let rcf = "testdata/fpga/ecp5/fifo_sync_16.rcf";
    let at = |options: PlaceOptions| {
        let (bits, _, _, _, _, routed) = compile_placed(&fabric, &paths, rcf, &options);
        (routed.placement, bits)
    };
    let seedless = |seed| {
        at(PlaceOptions {
            seed,
            ..trellis::place_options()
        })
    };
    let (one, bits_one) = seedless(1);
    let (again, bits_again) = seedless(1);
    let (other, bits_other) = seedless(2);
    assert_eq!(one, again, "two runs placed differently");
    assert!(bits_one == bits_again, "two runs gave different bits");
    assert_eq!(one, other, "the seed chose the placement");
    assert!(bits_one == bits_other, "the seed chose the bits");
    let anneal = |seed| {
        at(PlaceOptions {
            seed,
            ..PlaceOptions::default()
        })
        .0
    };
    assert_ne!(
        anneal(1),
        anneal(2),
        "the anneal reads the seed, so this test can fail"
    );
}

/// **The flow's anneal starts as wide as legalisation moved the block RAMs**
/// (`PlaceOptions::block_window`). `block_ram_18bit_pair`'s two blocks are
/// legalised about 25 tiles from where the solve put them, to the die's two
/// rows of block RAM, while the mean over its 75 cells is 1.1: started at
/// that, the anneal stopped after six temperatures at a wirelength of 1,251;
/// started as wide as the blocks moved it reached 876 (`docs/fpga-placement.md`,
/// "A block RAM's window"). This builds it both ways and asks that the first
/// window is at least the blocks' mean and the placement shorter than
/// without it, by a fifth.
///
/// Would catch the floor dropped, `block_window` not set by
/// `trellis::place_options`, or the blocks not counted (a kind renamed).
/// Would not catch a floor that costs a design without block RAMs, which it
/// does not touch, nor a floor set wider than it needs to be.
#[test]
#[cfg(all(feature = "verilog", feature = "synth"))]
fn the_anneal_starts_as_wide_as_the_block_rams_were_moved() {
    use reticle::fpga::place::PlaceOptions;
    let Some(fabric) = open() else { return };
    let paths = ["testdata/fpga/ecp5/block_ram_18bit_pair.v"];
    let rcf = "testdata/fpga/ecp5/block_ram_18bit_pair.rcf";
    let report = |options: PlaceOptions| {
        let (_, _, _, _, _, routed) = compile_placed(&fabric, &paths, rcf, &options);
        routed.place_report
    };
    let wide = report(trellis::place_options());
    let narrow = report(PlaceOptions {
        block_window: false,
        ..trellis::place_options()
    });
    let blocks = wide.mean_block_displacement();
    assert_eq!(wide.block_displacement.1, 2, "two blocks: {wide:?}");
    assert!(
        blocks > 2.0 * wide.mean_displacement(),
        "the blocks should be moved further than the cells are on average: {blocks} against {}",
        wide.mean_displacement()
    );
    let first = |r: &reticle::fpga::place::PlacementReport| {
        r.schedule.first().expect("an anneal ran").range_limit
    };
    assert!(
        f64::from(first(&wide)) >= blocks.ceil(),
        "first window {} for blocks moved {blocks} on average",
        first(&wide)
    );
    assert!(
        f64::from(first(&narrow)) < blocks,
        "without the switch the window is the cells' ({}), so this test can fail",
        first(&narrow)
    );
    assert!(
        wide.hpwl_after * 5 < narrow.hpwl_after * 4,
        "{} with the blocks' window against {} without",
        wide.hpwl_after,
        narrow.hpwl_after
    );
}

/// The sources of the ULPI USB device, top level first, the way
/// `reticle fpga` wants them: there is no search path.
#[cfg(all(feature = "verilog", feature = "synth"))]
const USB_SOURCES: [&str; 4] = [
    "testdata/fpga/cynthion/usb_ulpi_device.v",
    "ip/usb/usb_device_ulpi/rtl/usb_ulpi_link.v",
    "ip/usb/usb_device_ulpi/rtl/usb_device_ulpi.v",
    "ip/usb/usb_device_fs/rtl/usb_ctrl_ep.v",
];

/// The constraints that go with them.
#[cfg(all(feature = "verilog", feature = "synth"))]
const USB_RCF: &str = "testdata/fpga/cynthion/usb_ulpi_device.rcf";

/// **The flip-flop that carries the constant zero out of the part survives
/// synthesis**, and so does the lookup table that drives it.
///
/// This is the guard on an experiment, and the experiment is the last
/// unmeasured half of the constant driver: a flip-flop whose data input is
/// the constant *one* is confirmed in silicon by `usb_ulpi_link`'s `rst_q`,
/// and a constant *zero* never had a design to be confirmed in, because the
/// registers that used to supply one **were** the defect that cost eight
/// rounds and narrowing them removed them.
///
/// `usb_ulpi_device.v` puts one back, in the one place on this board a
/// program can read a register bit rather than a person looking at a lamp:
/// `zero_probe` is XORed into the byte endpoint 1 hands back, so
/// `tests/usb_loopback.rs` passes untouched when the bit is zero and fails
/// with every byte complemented when it is not.
///
/// **Why this test has to exist.** A compiler may delete a flip-flop whose
/// value is a known constant, and `synth::opt::FfOpt` does — so an
/// experiment built out of one can quietly stop being an experiment and pass
/// whatever the backend writes, which is worse than no test at all. What
/// keeps this one alive is not an attribute and not luck: `zero_probe` is
/// initialised to **one** and clocked to **zero**, so its value before the
/// first edge differs from its data and no optimiser may fold it away
/// without changing what the design means. `FfOpt`'s rule says exactly that
/// — a constant `d` collapses only when the initial value agrees with it.
/// This test is what says that argument still holds, and it needs no
/// database and no board: it is synthesis and the netlist, nothing more.
#[test]
#[cfg(all(feature = "verilog", feature = "synth"))]
fn the_usb_devices_constant_zero_probe_survives_synthesis() {
    use reticle::diag::Diagnostics;
    use reticle::fpga::{Constraints, FpgaOptions, synthesize_for, target};
    use reticle::source::SourceMap;

    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let mut asts = Vec::new();
    for name in USB_SOURCES {
        let Ok(text) = std::fs::read_to_string(name) else {
            eprintln!("skipped: `{name}` is not in this copy of the crate");
            return;
        };
        let id = map.add(name, &text).expect("fits");
        asts.push(reticle::verilog::parse_source(
            &mut map,
            id,
            reticle::verilog::Dialect::Verilog2005,
            &mut reticle::verilog::NoIncludes,
            &mut diags,
        ));
    }
    let rcf = std::fs::read_to_string(USB_RCF).expect("the constraints");
    let rcf_file = map.add(USB_RCF, &rcf).expect("fits");
    let refs: Vec<_> = asts.iter().collect();
    let mut design =
        reticle::verilog::elaborate(&refs, &reticle::verilog::ElabOptions::default(), &mut diags)
            .expect("the design elaborates");
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    let top = design.top.expect("a top level");
    let device = target(DEVICE).expect("the device file describes this part");
    let mut constraints = Constraints::parse(&rcf, rcf_file, &mut diags);
    constraints.merge_attrs(&design, top, &mut diags);
    synthesize_for(
        &mut design,
        top,
        device,
        &constraints,
        &FpgaOptions::default(),
        &mut diags,
    )
    .expect("it maps onto the device");
    assert!(!diags.has_errors(), "{}", diags.render(&map));

    // The mapped netlist, in the `.rtl` text form `reticle fpga --netlist`
    // writes, which is what a person would look at by hand.
    let text = design.to_text();
    let flop = text
        .lines()
        .find(|line| line.trim_start().starts_with("cell zero_probe$ff "))
        .unwrap_or_else(|| {
            panic!(
                "`zero_probe` has been optimised out of the netlist, so the loopback's \
                 constant-zero check on the part cannot fail and proves nothing. See this \
                 test's docs: the register is initialised to one and clocked to zero for \
                 exactly this reason"
            )
        });
    assert!(
        flop.contains("TRELLIS_FF"),
        "`zero_probe` is not a device flip-flop: {flop}"
    );
    assert!(
        flop.contains("DI=%const0"),
        "`zero_probe`'s data does not come from the constant-zero driver: {flop}"
    );
    // And the driver, which is the thing being measured on the part: a
    // lookup table whose truth table is all zeros, so its output does not
    // depend on what an unrouted input reads as.
    let driver = text
        .lines()
        .find(|line| line.trim_start().starts_with("cell const0$lut "))
        .expect("`techcells::drive_constant_data` builds a driver for the constant");
    assert!(
        driver.contains("LUT4") && driver.contains("INIT=16'd0"),
        "the constant-zero driver is not an all-zeros lookup table: {driver}"
    );
    // One driver, shared, the way nextpnr's `pack_constants` does it.
    assert_eq!(
        text.lines()
            .filter(|line| line.trim_start().starts_with("cell const0$lut"))
            .count(),
        1,
        "one constant-zero driver for the whole module"
    );
}

/// The same flip-flop, followed into the `.bit`: the `INIT` word, the input
/// ties and the arcs that carry the constant to its data wire.
///
/// `a_register_bit_nothing_drives_is_built_from_a_constant` does this on a
/// three-line design, which is where the mechanism is pinned. What this adds
/// is that it holds in **the design that is loaded into the part** — 1028
/// lookup tables, 408 flip-flops and sixteen distributed RAMs — because a
/// result read off a board is worth nothing until the bitstream that produced
/// it has been read.
///
/// It is `#[ignore]`d because it places and routes the whole USB device,
/// which is minutes rather than seconds; the rest of this file is seconds.
/// Run it with:
///
/// ```console
/// cargo test --release --all-features --test fpga_trellis -- --ignored \
///     the_usb_devices_constant_zero_probe_reaches_the_bitstream --nocapture
/// ```
#[test]
#[ignore = "places and routes the whole USB device: minutes, not seconds"]
#[cfg(all(feature = "verilog", feature = "synth"))]
fn the_usb_devices_constant_zero_probe_reaches_the_bitstream() {
    let Some(root) = chipdb() else { return };
    for name in USB_SOURCES {
        if !Path::new(name).exists() {
            eprintln!("skipped: `{name}` is not in this copy of the crate");
            return;
        }
    }
    let db = trellis::open(&Disk(root), "", PART).unwrap();
    let fabric = db.load(&TrellisOptions::new()).unwrap();
    let (_, stream, pads, _, _, routed) = compile_all(&fabric, &USB_SOURCES, USB_RCF);
    assert_eq!(pads, 20, "the ULPI bus, the clock, the reset and six LEDs");

    // ---- the netlist ----
    let flops: Vec<&str> = routed
        .netlist
        .instances
        .iter()
        .filter(|i| i.kind == "ff")
        .map(|i| i.name.as_str())
        .collect();
    assert!(
        flops.iter().any(|n| n.starts_with("zero_probe")),
        "the constant-zero probe is not in the netlist"
    );
    let zeros = routed
        .netlist
        .instances
        .iter()
        .filter(|i| i.kind == "lut" && i.name.starts_with("const0"))
        .count();
    assert_eq!(zeros, 1, "one constant-zero driver, shared");

    // ---- the `INIT` word, and the ties that make it a constant ----
    let decoded = db.decode(&stream.cram);

    // A **distributed RAM's storage is an `INIT` word too**, and this design
    // has sixteen of them: `usb_bulk_ep`'s two 64-byte buffers are eight
    // `TRELLIS_DPR16X4` each. Their contents at configuration are empty —
    // neither buffer is initialised, because a distributed RAM has no reset
    // pin and nothing needs the clear — so every one of them puts six all-zero
    // `INIT` words in the image, the four of `DPRAM_DATA_LUTS` and the two of
    // `DPRAM_RAMW_LUTS`. Ninety-six of those against one real constant is not
    // a probe this test can find by looking for zeros alone.
    //
    // A slice in that mode says so, so the RAMs are separated by the mode
    // rather than by their position or their count: `SLICEA.MODE = DPRAM`
    // marks the tile, and the six words of a marked tile are the RAM's bits.
    // Asserting the total is what keeps this honest — a seventeenth RAM, or a
    // RAM whose contents were *not* empty, changes that number and is worth
    // being told about.
    let ram_tiles: std::collections::BTreeSet<(u32, u32)> = decoded
        .enums
        .iter()
        .filter(|(_, field, value)| field == "SLICEA.MODE" && value == "DPRAM")
        .map(|(at, _, _)| *at)
        .collect();
    assert_eq!(
        ram_tiles.len(),
        16,
        "the two 64-byte endpoint buffers are eight distributed RAMs each"
    );
    let all_zero_inits: Vec<((u32, u32), String)> = decoded
        .words
        .iter()
        .filter(|(_, field, value)| field.ends_with(".INIT") && value.chars().all(|c| c == '0'))
        .map(|(at, field, _)| (*at, field.clone()))
        .collect();
    let in_a_ram = all_zero_inits
        .iter()
        .filter(|(at, _)| ram_tiles.contains(at))
        .count();
    assert_eq!(
        in_a_ram,
        6 * 16,
        "six all-zero `INIT` words per distributed RAM: four of data and the \
         `RAMW` slice's two, all sixteen RAMs empty"
    );
    let zero_luts: Vec<((u32, u32), String)> = all_zero_inits
        .into_iter()
        .filter(|(at, _)| !ram_tiles.contains(at))
        .collect();
    assert_eq!(
        zero_luts.len(),
        1,
        "one lookup table of this design holds the constant zero: {zero_luts:?}"
    );
    let (at, field) = &zero_luts[0];
    let bel = field.trim_end_matches(".INIT");
    let letter = bel.as_bytes()[5];
    let half: u32 = bel[bel.len() - 1..].parse().unwrap();
    let ty = fabric.arch.tile_index_at(at.0, at.1).unwrap();
    let lut = fabric.luts.get(&(ty, bel.to_owned())).unwrap();
    for (input, groups) in lut.tie_high.iter().enumerate() {
        for bit_at in groups {
            let (frame, index) = fabric.frames.locate(*at, *bit_at).unwrap();
            assert!(
                stream.cram.get(frame, index),
                "F{frame}B{index} ties input {input} of {bel} at X{}Y{} high, and it is clear",
                at.0,
                at.1
            );
        }
    }

    // ---- and the arcs, walked backwards out of the file itself ----
    let (arcs, unresolved) = db.resolved_arcs(&decoded);
    assert!(unresolved.is_empty(), "{unresolved:?}");
    let mut driver = std::collections::BTreeMap::new();
    for (to, from) in &arcs {
        driver.insert(to.clone(), from.clone());
    }
    let output = (format!("F{}", 2 * u32::from(letter - b'A') + half), *at);
    let mut fed = 0usize;
    let mut floating: Vec<String> = Vec::new();
    let mut flops_from_fabric = 0usize;
    for (pos, sd, value) in &decoded.enums {
        let Some(z) = fabric_data_index(sd, value) else {
            continue;
        };
        flops_from_fabric += 1;
        let start = (format!("M{z}"), *pos);
        let mut wire = start.clone();
        let mut seen = std::collections::BTreeSet::new();
        while let Some(next) = driver.get(&wire) {
            if !seen.insert(next.clone()) {
                break;
            }
            wire = next.clone();
        }
        if wire == start {
            floating.push(format!("M{z} at X{}Y{}", pos.0, pos.1));
        } else if wire == output {
            fed += 1;
        }
    }
    // 408. It was 1440 while `usb_bulk_ep`'s two 64-byte buffers were shift
    // registers and 1024 of them were the buffers; those bits are in the
    // sixteen distributed RAMs above now. It was 491 before that, when a
    // packet was eight bytes. What matters here is not the number but that
    // **every one** of them takes its data from the fabric and none is
    // floating, which is the defect this test exists for.
    assert_eq!(
        flops_from_fabric, 408,
        "every flip-flop of this design takes its data from the fabric"
    );
    assert!(
        floating.is_empty(),
        "a flip-flop's data wire has nothing routed to it, which is the defect itself: \
         {floating:?}"
    );
    assert_eq!(
        fed, 1,
        "exactly one flip-flop takes its data from the constant-zero lookup table, and it is \
         the probe"
    );

    // ---- every bit still decodes ----
    assert_eq!(
        decoded.bits,
        stream.cram.count_ones(),
        "the decoder and the writer disagree about how many bits are set"
    );
    assert_eq!(
        decoded.unexplained, 0,
        "{} of {} bit(s) belong to no feature the database names: {:?}",
        decoded.unexplained, decoded.bits, decoded.leftovers
    );
}

/// The ball the bidirectional pad is on: `led_n[0]`, the LED at the end of
/// the row away from the USER button. `bidir_loopback.rcf` says why it is
/// safe to drive and to release.
#[cfg(all(feature = "verilog", feature = "synth"))]
const PROBE: &str = "E13";

/// The bidirectional milestone: `bidir_loopback.v`, and every claim its
/// header makes about what reaches the part.
///
/// The header says a person should see one LED blinking alone until the
/// `USER` button is held and four blinking together while it is. Nothing
/// here can check that — that is what a person is for — so what is checked
/// is everything between the Verilog and the bits:
///
/// 1. the design places and routes **completely**, and every sink walks back
///    to its driver;
/// 2. the pad on E13 is configured `BIDIR_LVCMOS33` — not `INPUT`, not
///    `OUTPUT`, and not the two written together — in both of its tiles;
/// 3. its pull mode is `UP`, which is what the released level depends on,
///    and it is `UP` rather than merely "not the default": `NONE`'s bits are
///    a subset of `UP`'s, so the claim has to be about a bit only `UP` has;
/// 4. **its tristate is not tied.** `configure_io` writes `CIB.JB0MUX = 0`
///    for every ordinary output, which holds the tristate wire low so the
///    buffer always drives. Here a signal drives that wire, and the tie and
///    the route are *one mux*, so the tie must not be written. This is the
///    half of the question no finished bitstream can be asked, so it is
///    asked of the pass itself;
/// 5. all three of the pad's wires — data in, data out and tristate — carry
///    a **routed signal**, and the tristate's comes from the button's own
///    pad on the other edge of the die;
/// 6. no bit an arc needs **clear** has been set by anything else;
/// 7. and every bit of the finished image decodes back, through the same
///    records the router read, into exactly the arcs the router chose — with
///    E13's base type and pull mode read back out of the image rather than
///    out of the pass that wrote them.
#[test]
#[cfg(all(feature = "verilog", feature = "synth"))]
fn the_bidirectional_design_routes_and_configures_what_its_header_promises() {
    let Some(root) = chipdb() else { return };
    let db = trellis::open(&Disk(root), "", PART).unwrap();
    let fabric = db.load(&TrellisOptions::new()).unwrap();
    let (_, stream, pads, report, io_only, routed) = compile(
        &fabric,
        "testdata/fpga/cynthion/bidir_loopback.v",
        "testdata/fpga/cynthion/bidir_loopback.rcf",
    );
    assert_eq!(pads, 8, "the clock, the button and the six LED balls");
    assert_eq!(routed.ffs, 26, "the counter");
    assert_eq!(report.signals, routed.netlist.routable().len());
    assert!(
        routed.clocks.off_network.is_empty(),
        "a clock off the global network: {:?}",
        routed.clocks.off_network
    );
    assert!(routed.dropped.is_empty(), "{:?}", routed.dropped);

    // ---- the pad itself, as `configure_io` alone wrote it ----------------
    let pad = fabric.pad(PROBE).expect("E13 is in the ball map");
    assert_eq!(pad.side, 'B');
    assert_eq!(pad.bel, (62, 0));
    assert_eq!(pad.pad_at, (63, 0));
    // The second-copy tile and the `CIB` are the same *position*, holding
    // two windows that the loader addresses end to end.
    assert_eq!(pad.pic_at, (63, 1));
    assert_eq!(pad.cib_at, (63, 1));

    // What `configure_io` wrote on its own. A `CIB`'s constant mux and its
    // routing mux are one mux, so "is this pad tied?" cannot be asked of the
    // finished bitstream; it can be asked of this.
    let alone = fabric.stream(&io_only, "8").unwrap();
    let set = |at: (u32, u32), bit: &reticle::fpga::arch::ConfigBit| {
        let (frame, index) = fabric
            .frames
            .locate(at, *bit)
            .unwrap_or_else(|| panic!("{bit:?} is outside {at:?}"));
        alone.cram.get(frame, index)
    };

    for bit in &pad.bidir_pad_bits {
        assert!(
            set(pad.pad_at, bit),
            "{bit:?} of BIDIR_LVCMOS33 is clear in what `configure_io` wrote for E13"
        );
    }
    for bit in &pad.bidir_pic_bits {
        assert!(set(pad.pic_at, bit), "{bit:?} of the second copy");
    }
    // Neither an input nor an output. All three patterns share `F2B0` and
    // `F9B0` and then diverge, so what is decisive is that the bits
    // `BIDIR_LVCMOS33` has and the other two lack are the ones that are set.
    for (other, name) in [
        (&pad.input_pad_bits, "INPUT_LVCMOS33"),
        (&pad.output_pad_bits, "OUTPUT_LVCMOS33"),
    ] {
        let only: Vec<_> = pad
            .bidir_pad_bits
            .iter()
            .filter(|bit| !other.contains(bit))
            .collect();
        assert!(!only.is_empty(), "BIDIR_LVCMOS33 differs from {name}");
        for bit in only {
            assert!(
                set(pad.pad_at, bit),
                "{bit:?} is in BIDIR_LVCMOS33 and not in {name}, and it is clear"
            );
        }
    }
    // AND A THING WORTH KNOWING, because it is why this cannot be asserted
    // the other way round. The one bit `OUTPUT_LVCMOS33` has that
    // `BIDIR_LVCMOS33` does not is **also** `PULLMODE`'s low bit, so on this
    // family "an output" and "a pull that is not a pull-down" are one bit. A
    // finished image therefore cannot be asked whether a pad is an output:
    // `BIDIR` plus a pull is a superset of `OUTPUT`'s pattern, and the
    // decoding at the end of this test resolves it by the longer match. This
    // is the third of four places on this part where two features share bit
    // space — the others are a `CIB` tie against a route, a centre mux's
    // six-bit code, and a right-edge pseudo-differential base type reaching
    // into its neighbour's bits — and all four are in one table in
    // `docs/fpga-trellis.md`.
    let output_only: Vec<_> = pad
        .output_pad_bits
        .iter()
        .filter(|bit| !pad.bidir_pad_bits.contains(bit))
        .collect();
    assert_eq!(output_only.len(), 1, "one bit apart: {output_only:?}");
    assert!(
        pad.pull_bits(trellis::PULL_NONE).contains(output_only[0]),
        "{output_only:?} is no longer shared with PULLMODE, so the paragraph above is stale and \
         the stronger assertion it explains away is now available"
    );
    // The pull, and `UP` rather than `NONE`.
    let up_only: Vec<_> = pad
        .pull_bits(trellis::PULL_UP)
        .iter()
        .filter(|bit| !pad.pull_bits(trellis::PULL_NONE).contains(bit))
        .collect();
    assert_eq!(up_only.len(), 1, "`UP` is `NONE` plus one bit");
    for bit in pad.pull_bits(trellis::PULL_UP) {
        assert!(
            set(pad.pad_at, bit),
            "{bit:?} of PULLMODE=UP is clear, so a released E13 has no pull-up and the design \
             reads whatever the LED leaves on the pin"
        );
    }
    // Hysteresis, which costs nothing here because the base type's own bits
    // already contain it — asserted anyway so that "written" stays true.
    for bit in &pad.hysteresis_bits {
        assert!(set(pad.pad_at, bit), "{bit:?} of HYSTERESIS=ON");
    }
    // AND THE TRISTATE IS NOT TIED, which is the assertion the milestone is
    // about.
    assert!(!pad.enable_bits.is_empty(), "there is a tie to not write");
    assert!(
        pad.enable_bits.iter().any(|bit| !set(pad.cib_at, bit)),
        "`configure_io` tied E13's tristate although the router drives it: the pad would drive \
         at all times and the button would do nothing"
    );
    // While a LED next door, an ordinary output, *is* tied — so the
    // assertion above is about this pad and not about a pass that stopped
    // tying anything.
    let led = fabric.pad("C13").expect("C13 is in the ball map");
    for bit in &led.enable_bits {
        assert!(
            set(led.cib_at, bit),
            "{bit:?}: C13 is a plain output and its tristate is not tied"
        );
    }

    // ---- and all three of the pad's wires carry a routed signal ---------
    let netlist = &routed.netlist;
    let probe = netlist
        .instances
        .iter()
        .position(|i| i.pin.as_deref() == Some(PROBE))
        .expect("the pad is constrained to E13");
    let button = netlist
        .instances
        .iter()
        .position(|i| i.pin.as_deref() == Some(BUTTON))
        .expect("the button is constrained to M14");
    let pin_of = |instance: usize, role: &str| {
        netlist
            .pins
            .iter()
            .find(|pin| pin.instance == instance && pin.role == role)
    };
    for role in ["din", "dout", "oe"] {
        let pin = pin_of(probe, role)
            .unwrap_or_else(|| panic!("E13's `{role}` pin is not in the netlist"));
        assert!(
            pin.signal.is_some(),
            "E13's `{role}` carries no signal, so it is tied and not routed"
        );
    }
    // The tristate comes from the button's own pad, which is on the other
    // edge of the die: M14's buffer is at (72, 32) and E13's at (62, 0).
    let enable = pin_of(probe, "oe").unwrap().signal.unwrap();
    let driver = netlist.signals[enable]
        .driver
        .expect("the tristate has a driver");
    assert_eq!(
        netlist.pins[driver].instance, button,
        "E13's tristate is driven by something other than the USER button's pad"
    );

    // ---- and the whole image says what the router said -------------------
    let decoded = db.decode(&stream.cram);
    assert_eq!(decoded.unexplained, 0, "bit(s) left over");
    assert!(decoded.bits > 2000, "{} set bit(s)", decoded.bits);
    let (selected, unresolved) = db.resolved_arcs(&decoded);
    assert!(unresolved.is_empty(), "{unresolved:?}");
    assert_eq!(selected, chosen_with_carry(&fabric, &routed));
    // E13's own settings, read back out of the finished image through the
    // database rather than out of the pass that wrote them.
    let mine: Vec<(&str, &str)> = decoded
        .enums
        .iter()
        .filter(|(at, _, _)| *at == pad.pad_at)
        .map(|(_, field, value)| (field.as_str(), value.as_str()))
        .collect();
    assert!(
        mine.contains(&("PIOB.BASE_TYPE", "BIDIR_LVCMOS33")),
        "E13's base type reads back as {mine:?}"
    );
    assert!(
        mine.contains(&("PIOB.PULLMODE", "UP")),
        "E13's pull mode reads back as {mine:?}"
    );
}

/// The ULPI USB device's top level, simulated against the smallest
/// transceiver that gets it through its start-up.
///
/// The device itself is checked in `tests/ip_library.rs`, against a
/// transceiver model and a host model written in Rust; what is checked here
/// is the part of it that only a **top level** has — the eight-bit
/// turnaround built out of pads, the input side of the same pads reaching
/// the core so that its register readback can work, the power-on reset, and
/// the interface clock leaving the part.
///
/// It skips when `ip/` is not in this copy of the crate, the way
/// `tests/soc.rs` skips without `examples/soc`: the IP library is published
/// as part of the repository and excluded from the `.crate`, so a consumer
/// building from crates.io has the design and not the blocks it
/// instantiates.
#[test]
#[cfg(all(feature = "verilog", feature = "sim"))]
fn the_usb_devices_top_level_configures_a_transceiver_through_its_pads() {
    use reticle::diag::Diagnostics;
    use reticle::sim::{SimOptions, Simulator};
    use reticle::source::SourceMap;
    use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};

    let sources = [
        "testdata/fpga/cynthion/usb_ulpi_device_tb.v",
        "testdata/fpga/cynthion/usb_ulpi_device.v",
        "ip/usb/usb_device_ulpi/rtl/usb_ulpi_link.v",
        "ip/usb/usb_device_ulpi/rtl/usb_device_ulpi.v",
        "ip/usb/usb_device_fs/rtl/usb_ctrl_ep.v",
    ];
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let mut files = Vec::new();
    for name in sources {
        let Ok(text) = std::fs::read_to_string(name) else {
            eprintln!("skipped: `{name}` is not in this copy of the crate");
            return;
        };
        let id = map.add(name, &text).expect("fits");
        files.push(parse_source(
            &mut map,
            id,
            Dialect::Verilog2005,
            &mut NoIncludes,
            &mut diags,
        ));
    }
    let refs: Vec<_> = files.iter().collect();
    let design = elaborate(&refs, &ElabOptions::new(Dialect::Verilog2005), &mut diags)
        .expect("the testbench elaborates");
    assert!(!diags.has_errors(), "{}", diags.render(&map));

    let mut sim = Simulator::new(&design, SimOptions::default()).expect("it simulates");
    sim.run();
    assert!(sim.finished(), "the testbench did not reach `$finish`");
    assert_eq!(
        sim.output(),
        "PASS: the transceiver was configured and read back through the pads\n",
        "`usb_ulpi_device_tb.v` disagrees with `usb_ulpi_device.v`"
    );
}

/// The ULPI trace's console, simulated: the instrument that found the fault.
///
/// `usb_ulpi_trace.v` is `usb_ulpi_device.v` with a logic analyser on the pin
/// Apollo bridges to `/dev/ttyACM0`, and it is how a device that had given one
/// bit of information per bitstream for eight rounds gave three hundred in one.
/// Two of its own bugs are the reason this test exists, and the testbench's
/// header names both: a trigger that matched the cycle after a PID instead of
/// the next byte of the packet, which a stub handing bytes over back to back
/// could not catch, and a dump that rotated the trace's shift register partway
/// through filling it and left every later dump four entries out of step.
///
/// So the assertion is the whole line, character for character, of the last
/// complete dump. It needs `sim` and not `fpga`, so it runs in builds with no
/// device database at all, and it skips without `ip/` the way the top level's
/// own test does.
#[test]
#[cfg(all(feature = "verilog", feature = "sim"))]
fn the_ulpi_traces_console_prints_the_bus_in_order() {
    use reticle::diag::Diagnostics;
    use reticle::sim::{SimOptions, Simulator};
    use reticle::source::SourceMap;
    use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};

    let sources = [
        "testdata/fpga/cynthion/usb_ulpi_trace_tb.v",
        "testdata/fpga/cynthion/usb_ulpi_trace.v",
        "ip/usb/usb_device_ulpi/rtl/usb_ulpi_link.v",
        "ip/usb/usb_device_ulpi/rtl/usb_device_ulpi.v",
        "ip/usb/usb_device_fs/rtl/usb_ctrl_ep.v",
    ];
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let mut files = Vec::new();
    for name in sources {
        let Ok(text) = std::fs::read_to_string(name) else {
            eprintln!("skipped: `{name}` is not in this copy of the crate");
            return;
        };
        let id = map.add(name, &text).expect("fits");
        files.push(parse_source(
            &mut map,
            id,
            Dialect::Verilog2005,
            &mut NoIncludes,
            &mut diags,
        ));
    }
    let refs: Vec<_> = files.iter().collect();
    let design = elaborate(&refs, &ElabOptions::new(Dialect::Verilog2005), &mut diags)
        .expect("the testbench elaborates");
    assert!(!diags.has_errors(), "{}", diags.render(&map));

    let mut sim = Simulator::new(&design, SimOptions::default()).expect("it simulates");
    sim.run();
    assert!(sim.finished(), "the testbench did not reach `$finish`");
    assert_eq!(
        sim.output(),
        "PASS: the trace is the bus, in order, from its oldest entry\n",
        "`usb_ulpi_trace_tb.v` disagrees with `usb_ulpi_trace.v`"
    );
}

/// What `bidir_bus.v`'s header tells a person to look for, simulated.
///
/// Everything else in this file is about the bits. This is about the design,
/// and it is here for the reason the headers in `testdata/fpga/cynthion/`
/// are written before anybody presses anything: an observable nobody has
/// checked is an observable that can be talked into agreeing with whatever
/// happens. `bidir_bus_tb.v` drives the design with the bus left to it,
/// which is what a loopback through the pads is, and prints one line per
/// way the table could be wrong.
///
/// It needs `sim` and not `fpga`, so it runs in builds that have no device
/// database at all and skips in builds without a simulator.
#[test]
#[cfg(all(feature = "verilog", feature = "sim"))]
fn the_bus_designs_leds_say_what_its_header_says_they_will() {
    use reticle::diag::Diagnostics;
    use reticle::sim::{SimOptions, Simulator};
    use reticle::source::SourceMap;
    use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};

    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let mut files = Vec::new();
    for name in [
        "testdata/fpga/cynthion/bidir_bus_tb.v",
        "testdata/fpga/cynthion/bidir_bus.v",
    ] {
        let text = std::fs::read_to_string(name).unwrap_or_else(|e| panic!("{name}: {e}"));
        let id = map.add(name, &text).expect("fits");
        files.push(parse_source(
            &mut map,
            id,
            Dialect::Verilog2005,
            &mut NoIncludes,
            &mut diags,
        ));
    }
    let refs: Vec<_> = files.iter().collect();
    let design = elaborate(&refs, &ElabOptions::new(Dialect::Verilog2005), &mut diags)
        .expect("the testbench elaborates");
    assert!(!diags.has_errors(), "{}", diags.render(&map));

    let mut sim = Simulator::new(&design, SimOptions::default()).expect("it simulates");
    sim.run();
    assert!(sim.finished(), "the testbench did not reach `$finish`");
    // The testbench prints nothing but its verdict, so any other line is a
    // way the header is wrong — and the message says which.
    assert_eq!(
        sim.output(),
        "PASS: eight pads drove a one and a zero and read back all sixteen\n",
        "`bidir_bus_tb.v` disagrees with `bidir_bus.v`'s header"
    );
}

/// The smart-card bridge's sequencer, `smartcard_seq` in
/// `testdata/fpga/cynthion/smartcard_serial.v`, held by `smartcard_seq_tb.v`
/// to the order that keeps a card safe when a logic pin is its supply: VCC
/// before CLK before RST on the way up, RST then CLK then I/O then VCC on the
/// way down, every line low whenever VCC is, and 60 MHz / baud rounded for the
/// bit rate the host asks for.
///
/// Mutation-checked by hand: the clock starting with VCC, VCC dropping with
/// RST, the I/O line released instead of driven low while off, and the divide
/// truncating instead of rounding each print a `FAIL` line. It does not cover
/// the character layer or the USB port, which `iso7816_uart` and
/// `usb_cdc_acm` have tests of their own for, nor whether a pin can carry a
/// card's current, which only a card can say.
#[test]
#[cfg(all(feature = "verilog", feature = "sim"))]
fn the_smart_card_bridge_powers_a_card_up_and_down_in_order() {
    use reticle::diag::Diagnostics;
    use reticle::sim::{SimOptions, Simulator};
    use reticle::source::SourceMap;
    use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};

    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let text = std::fs::read_to_string("testdata/fpga/cynthion/smartcard_seq_tb.v")
        .expect("the testbench is there");
    let serial = std::fs::read_to_string("testdata/fpga/cynthion/smartcard_serial.v")
        .expect("the design is there");
    // Only the sequencer is wanted, so only its module goes in: the rest of
    // the file instantiates the USB and UART blocks from `ip/`.
    let start = serial
        .find("module smartcard_seq #(")
        .expect("smartcard_serial.v declares smartcard_seq");
    let mut files = Vec::new();
    for (name, text) in [
        ("testdata/fpga/cynthion/smartcard_seq_tb.v", text.as_str()),
        (
            "testdata/fpga/cynthion/smartcard_serial.v",
            &serial[start..],
        ),
    ] {
        let id = map.add(name, text).expect("fits");
        files.push(parse_source(
            &mut map,
            id,
            Dialect::Verilog2005,
            &mut NoIncludes,
            &mut diags,
        ));
    }
    let refs: Vec<_> = files.iter().collect();
    let design = elaborate(&refs, &ElabOptions::new(Dialect::Verilog2005), &mut diags)
        .expect("the testbench elaborates");
    assert!(!diags.has_errors(), "{}", diags.render(&map));

    let mut sim = Simulator::new(&design, SimOptions::default()).expect("it simulates");
    sim.run();
    assert!(sim.finished(), "the testbench did not reach `$finish`");
    assert_eq!(
        sim.output(),
        "PASS: the card is powered, clocked and released in order, and dropped in reverse\n",
        "`smartcard_seq_tb.v` disagrees with `smartcard_serial.v`'s header"
    );
}

/// The eight-bit bus milestone: `bidir_bus.v`, on the die's **right** edge,
/// and every claim its header makes about what reaches the part.
///
/// The difference from `bidir_loopback.v` is the edge, and on the right edge
/// four PIOs share one pad tile. Three of the four tiles these eight balls
/// land in hold **two** bidirectional pads at once, which is the case the
/// bitstream could not be read back through until `decode` stopped resolving
/// a field by the longest match; see `docs/fpga-trellis.md`. So what is
/// checked here is:
///
/// 1. the design places and routes **completely**, and every sink walks back
///    to its driver;
/// 2. the eight balls are **three** pad tiles, every one of them holding
///    more than one of the eight — two, two and all four sides at once — so
///    the test is about the case that was refused and not about eight
///    independent pads;
/// 3. every one of the eight is `BIDIR_LVCMOS33` in the finished image, read
///    back through the database, on **both** halves of every pair;
/// 4. every one of the eight has a routed signal on all three of its wires,
///    and none of the eight has its tristate tied;
/// 5. the pull is `NONE` on all eight — the far end of these nets is a
///    transceiver's pin and an internal pull would be fighting the board;
/// 6. the 60 MHz reaches D16's pad as well as the global clock network,
///    which is what `clk_dir='o'` in the board's platform file asks for;
/// 7. and every bit of the image decodes back into exactly the arcs the
///    router chose, with nothing left over.
#[test]
#[cfg(all(feature = "verilog", feature = "synth"))]
fn the_bidirectional_bus_routes_and_configures_what_its_header_promises() {
    let Some(root) = chipdb() else { return };
    let db = trellis::open(&Disk(root), "", PART).unwrap();
    let fabric = db.load(&TrellisOptions::new()).unwrap();
    let (_, stream, pads, report, io_only, routed) = compile(
        &fabric,
        "testdata/fpga/cynthion/bidir_bus.v",
        "testdata/fpga/cynthion/bidir_bus.rcf",
    );
    assert_eq!(
        pads, 20,
        "the clock in, the button, the eight-bit bus, `dir`, the clock out, `stp`, the \
         transceiver's reset and six LEDs"
    );
    assert_eq!(report.signals, routed.netlist.routable().len());
    assert!(
        routed.clocks.off_network.is_empty(),
        "a clock off the global network: {:?}",
        routed.clocks.off_network
    );
    assert!(routed.dropped.is_empty(), "{:?}", routed.dropped);

    // ---- the eight balls are four tiles, and three hold a pair ----------
    let bus: Vec<&trellis::IoSite> = AUX_ULPI_DATA
        .iter()
        .map(|ball| {
            fabric
                .pad(ball)
                .unwrap_or_else(|| panic!("{ball} is not in the ball map"))
        })
        .collect();
    for (ball, pad) in AUX_ULPI_DATA.iter().zip(&bus) {
        assert_eq!(pad.edge, trellis::Edge::Right, "{ball}");
    }
    let mut tiles: Vec<(u32, u32)> = bus.iter().map(|pad| pad.pad_at).collect();
    tiles.sort_unstable();
    tiles.dedup();
    assert_eq!(
        tiles.len(),
        3,
        "eight balls over three pad tiles: {tiles:?}"
    );
    let sides: Vec<usize> = tiles
        .iter()
        .map(|at| bus.iter().filter(|pad| pad.pad_at == *at).count())
        .collect();
    assert_eq!(
        sides,
        vec![2, 2, 4],
        "every one of the three tiles has to hold more than one of the eight — that is what \
         makes this the case that used to be refused, and one of them holds all four sides: \
         {tiles:?}"
    );

    // ---- what `configure_io` wrote for them, on its own -----------------
    let alone = fabric.stream(&io_only, "8").unwrap();
    let set = |at: (u32, u32), bit: &ConfigBit| {
        let (frame, index) = fabric
            .frames
            .locate(at, *bit)
            .unwrap_or_else(|| panic!("{bit:?} is outside {at:?}"));
        alone.cram.get(frame, index)
    };
    for (ball, pad) in AUX_ULPI_DATA.iter().zip(&bus) {
        for bit in &pad.bidir_pad_bits {
            assert!(set(pad.pad_at, bit), "{ball}: {bit:?} of BIDIR_LVCMOS33");
        }
        for bit in &pad.bidir_pic_bits {
            assert!(set(pad.pic_at, bit), "{ball}: {bit:?} of the second copy");
        }
        // The pull is `NONE`, not `UP` and not the database's default of
        // `DOWN`. `NONE`'s bits are a subset of `UP`'s, so the claim has to
        // be about the bit only `UP` has: it must be **clear**.
        for bit in pad.pull_bits(trellis::PULL_NONE) {
            assert!(set(pad.pad_at, bit), "{ball}: {bit:?} of PULLMODE=NONE");
        }
        for bit in pad.pull_bits(trellis::PULL_UP) {
            if !pad.pull_bits(trellis::PULL_NONE).contains(bit) {
                assert!(
                    !set(pad.pad_at, bit),
                    "{ball}: {bit:?} is the bit only PULLMODE=UP has, and it is set — this pad \
                     is pulling against a transceiver's output"
                );
            }
        }
        // And the tristate is not tied: the `CIB` mux that holds an ordinary
        // output's tristate low is the same mux the router drives, so tying
        // it would be a second driver on a wire a signal already drives.
        assert!(
            !pad.enable_bits.is_empty(),
            "{ball}: there is a tie to skip"
        );
        assert!(
            pad.enable_bits.iter().any(|bit| !set(pad.cib_at, bit)),
            "{ball}: `configure_io` tied the tristate although the router drives it, so this pad \
             would drive at all times and the transceiver would be fighting it"
        );
    }
    // While a LED, an ordinary output, *is* tied — so the assertion above is
    // about these eight pads and not about a pass that stopped tying.
    let led = fabric.pad("C13").expect("C13 is in the ball map");
    for bit in &led.enable_bits {
        assert!(set(led.cib_at, bit), "{bit:?}: C13's tristate is not tied");
    }

    // ---- all three wires of all eight carry a routed signal -------------
    let netlist = &routed.netlist;
    let pin_of = |instance: usize, role: &str| {
        netlist
            .pins
            .iter()
            .find(|pin| pin.instance == instance && pin.role == role)
    };
    for ball in AUX_ULPI_DATA {
        let index = netlist
            .instances
            .iter()
            .position(|i| i.pin.as_deref() == Some(ball))
            .unwrap_or_else(|| panic!("no pad is constrained to {ball}"));
        for role in ["din", "dout", "oe"] {
            let pin = pin_of(index, role)
                .unwrap_or_else(|| panic!("{ball}'s `{role}` pin is not in the netlist"));
            assert!(
                pin.signal.is_some(),
                "{ball}'s `{role}` carries no signal, so it is tied and not routed"
            );
        }
    }
    // The clock leaves the part as well as driving the fabric: D16's pad is
    // an output whose data comes from the same net the flip-flops clock on.
    let clock_out = netlist
        .instances
        .iter()
        .position(|i| i.pin.as_deref() == Some("D16"))
        .expect("no pad is constrained to D16");
    assert!(
        pin_of(clock_out, "dout").is_some_and(|pin| pin.signal.is_some()),
        "D16 drives nothing, so the transceiver has no clock and will never let go of the bus"
    );

    // ---- and the whole image says what the router said -------------------
    let decoded = db.decode(&stream.cram);
    assert_eq!(
        decoded.unexplained, 0,
        "{} bit(s) left over: {:?}",
        decoded.unexplained, decoded.leftovers
    );
    let (selected, unresolved) = db.resolved_arcs(&decoded);
    assert!(unresolved.is_empty(), "{unresolved:?}");
    assert_eq!(selected, chosen_with_carry(&fabric, &routed));
    // Every one of the eight, read back out of the finished image through
    // the database rather than out of the pass that wrote it — which for
    // every one of the three tiles means both halves of a pair at once, and is
    // the assertion this milestone is about.
    for (ball, pad) in AUX_ULPI_DATA.iter().zip(&bus) {
        let field = format!("PIO{}.BASE_TYPE", pad.side);
        let value = decoded
            .enums
            .iter()
            .find(|(at, what, _)| *at == pad.pad_at && *what == field)
            .map(|(_, _, value)| value.as_str());
        assert_eq!(
            value,
            Some("BIDIR_LVCMOS33"),
            "{ball} is {field} at {:?} and reads back wrong",
            pad.pad_at
        );
    }
}

/// The left-edge milestone: `target_ulpi_loopback.v`, sixteen balls of
/// column 0, and every claim its header makes about what would reach a part.
///
/// This is the design the whole exercise is for. Before the left edge was
/// described, every one of these sixteen balls was refused —
/// "`target_clk$io0` is constrained to package pin `T4`, which the
/// architecture maps to no usable site" — so no USB host on the TARGET port
/// and no control of the board's power switches could be built at all.
///
/// **Nothing is loaded onto a board**, and that is not caution for its own
/// sake: a Cynthion r1.4 has no on-board observable on this edge. Its six
/// LEDs are on the top edge and its USER button on the right, which is
/// exactly why this design touches neither — a left-edge rule that was wrong
/// would otherwise be hidden behind a top-edge one that works. So what is
/// checked is everything that can be checked off the part:
///
/// 1. the design places and routes **completely**, every sink walked back to
///    its driver, with the one clock on a global network;
/// 2. all sixteen balls are on `Edge::Left` and in bank 6, over **seven**
///    pad tiles, one of which holds all four PIO sides at once — so this is
///    the shared-tile case and not sixteen independent pads;
/// 3. each of them is the base type its direction calls for, read back out
///    of the finished image through the database;
/// 4. the eight data pads have a **routed** tristate and the four constant
///    outputs have a **tied** one, which is the distinction that would be
///    invisible if the `CIB` were a column out;
/// 5. the slew rate is `FAST` on the thirteen ULPI pins and **clear** on the
///    three switches, which is the constraints file reaching the bitstream
///    per pin;
/// 6. the pull is `UP` on the two inputs this design asks for a pull-up on
///    and `NONE` everywhere else — never the database's default of `DOWN`;
/// 7. bank 6's rail is written and bank 1's, 2's, 3's, 7's and 8's are not,
///    because a design writes the banks it uses;
/// 8. and every bit of the image decodes back into exactly the arcs the
///    router chose, with nothing left over. That was 2729 bits over 751 arcs
///    when this was written, which is reported rather than asserted: the
///    router is free to find a different route of the same design.
#[test]
#[cfg(all(feature = "verilog", feature = "synth"))]
fn the_target_ulpi_design_routes_and_configures_what_its_header_promises() {
    let Some(root) = chipdb() else { return };
    let db = trellis::open(&Disk(root), "", PART).unwrap();
    let fabric = db.load(&TrellisOptions::new()).unwrap();
    let (_, stream, pads, report, io_only, routed) = compile(
        &fabric,
        "testdata/fpga/cynthion/target_ulpi_loopback.v",
        "testdata/fpga/cynthion/target_ulpi_loopback.rcf",
    );
    assert_eq!(
        pads, 17,
        "the clock in, eight data balls, `clk` `dir` `nxt` `stp` `rst` and three switches"
    );
    assert_eq!(report.signals, routed.netlist.routable().len());
    assert!(
        routed.clocks.off_network.is_empty(),
        "a clock off the global network: {:?}",
        routed.clocks.off_network
    );
    assert!(routed.dropped.is_empty(), "{:?}", routed.dropped);

    // ---- what each ball is, and what it costs ---------------------------
    //
    // The four constant outputs are the ones whose data is a tie rather than
    // a route: `target_rst_n` holds the transceiver in reset and the three
    // switches are off.
    const TIED: [&str; 4] = ["R4", "K5", "L1", "L2"];
    let want = |ball: &str| -> &'static str {
        if TARGET_ULPI.iter().any(|(b, d)| *b == ball && *d == "BIDIR") {
            "BIDIR"
        } else if matches!(ball, "R3" | "T2") {
            "INPUT"
        } else {
            "OUTPUT"
        }
    };
    let all: Vec<&str> = TARGET_ULPI
        .iter()
        .map(|(b, _)| *b)
        .chain(VBUS_SWITCHES.iter().copied())
        .collect();

    // Seven pad tiles for sixteen balls, and one of them holds all four
    // sides: `L1` `L2` `M1` `M2` are sides A B C D of (col 0, row 26), so
    // their bits are four sides of the one `PICL1` at (col 0, row 27).
    let mut tiles: Vec<(u32, u32)> = Vec::new();
    for ball in &all {
        let pad = fabric
            .pad(ball)
            .unwrap_or_else(|| panic!("{ball} is not in the ball map"));
        assert_eq!(pad.edge, trellis::Edge::Left, "{ball}");
        assert_eq!(pad.bank, 6, "{ball}");
        tiles.push(pad.pad_at);
    }
    tiles.sort_unstable();
    tiles.dedup();
    assert_eq!(
        tiles.len(),
        7,
        "sixteen balls over seven pad tiles: {tiles:?}"
    );
    let busiest = tiles
        .iter()
        .map(|at| {
            all.iter()
                .filter(|ball| fabric.pad(ball).unwrap().pad_at == *at)
                .count()
        })
        .max();
    assert_eq!(
        busiest,
        Some(4),
        "one tile has to hold all four PIO sides, or this is not the shared-tile case"
    );

    // ---- what `configure_io` wrote, on its own --------------------------
    let alone = fabric.stream(&io_only, "8").unwrap();
    let set = |at: (u32, u32), bit: &ConfigBit| {
        let (frame, index) = fabric
            .frames
            .locate(at, *bit)
            .unwrap_or_else(|| panic!("{bit:?} is outside {at:?}"));
        alone.cram.get(frame, index)
    };
    for ball in &all {
        let pad = fabric.pad(ball).unwrap();
        let (pad_bits, pic_bits) = match want(ball) {
            "BIDIR" => (&pad.bidir_pad_bits, &pad.bidir_pic_bits),
            "INPUT" => (&pad.input_pad_bits, &pad.input_pic_bits),
            _ => (&pad.output_pad_bits, &pad.output_pic_bits),
        };
        for bit in pad_bits {
            assert!(set(pad.pad_at, bit), "{ball}: {bit:?} of its base type");
        }
        for bit in pic_bits {
            assert!(set(pad.pic_at, bit), "{ball}: {bit:?} of the second copy");
        }
        // The slew rate, per pin: the thirteen ULPI pins ask for `FAST` and
        // the three switches ask for nothing, exactly as the platform file
        // does. This is the assertion that says the constraint reaches the
        // bitstream one pin at a time rather than per design.
        let fast = VBUS_SWITCHES.iter().all(|b| b != ball);
        for bit in pad.slew_bits("FAST") {
            assert_eq!(
                set(pad.pad_at, bit),
                fast,
                "{ball}: SLEWRATE=FAST at {bit:?} should be {fast}"
            );
        }
        // The pull. `-pullup yes` on the two inputs, because this design
        // holds the transceiver in reset and an undriven `dir` must read as
        // "the bus is not mine". `NONE`'s bits are a subset of `UP`'s, so
        // each claim is made about the bit the other does not have.
        let pulled_up = matches!(*ball, "R3" | "T2");
        let up_only: Vec<&ConfigBit> = pad
            .pull_bits(trellis::PULL_UP)
            .iter()
            .filter(|bit| !pad.pull_bits(trellis::PULL_NONE).contains(bit))
            .collect();
        assert!(!up_only.is_empty(), "{ball}: UP and NONE differ somewhere");
        for bit in up_only {
            assert_eq!(
                set(pad.pad_at, bit),
                pulled_up,
                "{ball}: the bit only PULLMODE=UP has"
            );
        }
        for bit in pad.pull_bits(trellis::PULL_NONE) {
            assert!(
                set(pad.pad_at, bit),
                "{ball}: {bit:?} is in both NONE and UP and is clear, so this pad has the \
                 database's default of PULLMODE=DOWN"
            );
        }
        // The tie, which is the `CIB` one column east of the buffer. A
        // constant output has its data tied low and its tristate tied low; a
        // routed one and a bidirectional pad have neither.
        let tied = TIED.contains(ball);
        assert!(
            !pad.low_bits.is_empty() && !pad.enable_bits.is_empty(),
            "{ball}"
        );
        assert_eq!(
            pad.low_bits.iter().all(|bit| set(pad.cib_at, bit)),
            tied,
            "{ball}: the data wire tied to zero should be {tied}"
        );
        assert_eq!(
            pad.enable_bits.iter().all(|bit| set(pad.cib_at, bit)),
            tied || want(ball) == "OUTPUT",
            "{ball}: an output drives and so has its tristate tied; a bidirectional pad and an \
             input do not"
        );
        // And never the other tie: nothing here asks for a constant one or
        // for a pad released for good.
        assert!(
            !pad.high_bits.iter().all(|bit| set(pad.cib_at, bit)),
            "{ball}: the data wire is tied to a one and nothing asked for that"
        );
        assert!(
            !pad.tristate_bits.iter().all(|bit| set(pad.cib_at, bit)),
            "{ball}: the pad is released for good and nothing asked for that"
        );
    }

    // ---- the banks, which are the setting no pad's tiles hold ------------
    //
    // Bank 6 is the left edge's southern half and bank 0 is the top edge's,
    // where the oscillator is. Nothing else is used, so nothing else is
    // written.
    for (bank, used) in [
        (0u32, true),
        (1, false),
        (2, false),
        (3, false),
        (6, true),
        (7, false),
        (8, false),
    ] {
        let (at, bits) = fabric
            .bank_bits
            .get(&bank)
            .unwrap_or_else(|| panic!("bank {bank} has no rail"));
        assert!(!bits.is_empty(), "bank {bank}");
        assert_eq!(
            bits.iter().all(|bit| set(*at, bit)),
            used,
            "bank {bank}'s rail at {at:?} should be written: {used}"
        );
    }

    // ---- and the whole image says what the router said -------------------
    let decoded = db.decode(&stream.cram);
    assert_eq!(
        decoded.unexplained, 0,
        "{} bit(s) left over: {:?}",
        decoded.unexplained, decoded.leftovers
    );
    let (selected, unresolved) = db.resolved_arcs(&decoded);
    assert!(unresolved.is_empty(), "{unresolved:?}");
    assert_eq!(selected, chosen_with_carry(&fabric, &routed));

    // Every ball read back out of the finished image rather than out of the
    // pass that wrote it. An **output** is allowed either spelling, because a
    // pseudo-differential value of one side's `BASE_TYPE` reaches across the
    // pair: `L1` and `L2` are sides A and B of one tile and both are
    // outputs, as are `R4` and `T3`, so the fewest-leftovers reading of the
    // odd side is the `D` form. The bits this backend wrote are asserted
    // above, where there is no ambiguity.
    for ball in &all {
        let pad = fabric.pad(ball).unwrap();
        let field = format!("PIO{}.BASE_TYPE", pad.side);
        let value = decoded
            .enums
            .iter()
            .find(|(at, what, _)| *at == pad.pad_at && *what == field)
            .map(|(_, _, value)| value.as_str());
        let expected: &[&str] = match want(ball) {
            "BIDIR" => &["BIDIR_LVCMOS33"],
            "INPUT" => &["INPUT_LVCMOS33"],
            _ => &["OUTPUT_LVCMOS33", "OUTPUT_LVCMOS33D"],
        };
        assert!(
            value.is_some_and(|v| expected.contains(&v)),
            "{ball} is {field} at {:?} and reads back {value:?}, not one of {expected:?}",
            pad.pad_at
        );
    }
}

/// Every label of the TARGET host's report, beside the value it names.
///
/// This exists because that pairing was **wrong on a part for a whole round
/// of work**, and the way it was wrong is the way a report can lie without
/// looking like one: `LABELS` is a table of four-byte elements written back
/// to front, the index into it reversed the elements *and* the characters
/// inside them, and so item 0's value was printed under item 29's name. The
/// console read `VIDL=00 VIDH=00 PHYR=00 RFAL=01` and a reader concluded
/// that the transceiver on the left edge of the die had never answered.
/// What it had actually answered was `0424` — the console was the whole
/// report end for end. `docs/fpga-trellis.md` has both readings.
///
/// How it is checked: the printer is driven on its own. The nine probe
/// slots are written through the simulator's memory handle and the host's
/// outputs are **forced** to distinct values, `probe_done` and `n_items` are
/// forced so that all thirty items print, and `con_in_ready` is forced high
/// because nothing here enumerates the console the bytes would otherwise go
/// to. Then the byte stream the design hands the console is collected and
/// compared character for character against the report those values must
/// produce.
///
/// What it would catch: any shift, reversal or swap between a label and its
/// value, the two multiplexers disagreeing about how many items there are,
/// and a change to `LABELS` or to `item_val` that is not made in both.
///
/// What it would **not** catch: anything about the ULPI bus, the register
/// probe or the enumeration — every one of those is forced here, so a host
/// that never read a register would print this same report. It does not
/// cover the descriptor dump either: `dev_len` and `cfg_len` stay at their
/// reset zero, so the report ends with the items. And it says nothing about
/// which ball a signal reaches; only a part can say that.
#[test]
#[cfg(all(feature = "verilog", feature = "sim"))]
fn every_label_of_the_target_hosts_report_names_the_value_beside_it() {
    use reticle::diag::Diagnostics;
    use reticle::logic::Logic;
    use reticle::sim::{SimOptions, Simulator};
    use reticle::source::SourceMap;
    use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};

    let sources = [
        "testdata/fpga/cynthion/usb_host_target.v",
        "ip/usb/usb_host_ulpi/rtl/usb_host_ulpi.v",
        "ip/usb/usb_host_ulpi/rtl/usb_ulpi_host_link.v",
        "ip/usb/usb_host_ulpi/rtl/usb_host_sie.v",
        "ip/usb/usb_host_ulpi/rtl/usb_host_enum.v",
        "ip/usb/usb_cdc_acm/rtl/usb_cdc_acm_ulpi.v",
        "ip/usb/usb_cdc_acm/rtl/usb_cdc_acm.v",
        "ip/usb/usb_cdc_acm/rtl/usb_cdc_req.v",
        "ip/usb/usb_device_ulpi/rtl/usb_ulpi_link.v",
        "ip/usb/usb_device_fs/rtl/usb_ctrl_ep.v",
    ];
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let mut files = Vec::new();
    for name in sources {
        let Ok(text) = std::fs::read_to_string(name) else {
            eprintln!("skipped: `{name}` is not in this copy of the crate");
            return;
        };
        let id = map.add(name, &text).expect("fits");
        files.push(parse_source(
            &mut map,
            id,
            Dialect::Verilog2005,
            &mut NoIncludes,
            &mut diags,
        ));
    }
    let refs: Vec<_> = files.iter().collect();
    let design = elaborate(&refs, &ElabOptions::new(Dialect::Verilog2005), &mut diags)
        .expect("the design elaborates");
    assert!(!diags.has_errors(), "{}", diags.render(&map));

    let options = SimOptions {
        top: Some("usb_host_target".into()),
        ..SimOptions::default()
    };
    let mut sim = Simulator::new(&design, options).expect("it simulates");

    // The nine register answers, written straight into the probe's own
    // array: distinct bytes, and the first four are what a USB3343 really
    // answers to `00h`-`03h`.
    let probe = [0x24u64, 0x04, 0x09, 0x13, 0x45, 0x06, 0x18, 0x1F, 0x39];
    let slots = sim
        .memory("usb_host_target.probe_val")
        .expect("`probe_val` is an array of this design");
    for (index, value) in probe.iter().enumerate() {
        assert!(
            sim.set_mem(slots, index as u64, Logic::from_u64(*value, 8)),
            "probe_val[{index}] is writable"
        );
    }

    // Everything the report reads that this test is not exercising. `forced`
    // is `(net, width, value)`; a one-bit signal is still spelled out, so
    // that the expected text below can be read against this list.
    let forced: &[(&str, u32, u64)] = &[
        // The console takes a byte every clock: nothing here enumerates it.
        ("con_in_ready", 1, 1),
        // The probe is over and the enumeration is running, so all thirty
        // items print rather than the seventeen the probe alone fills in.
        ("probe_done", 1, 1),
        ("n_items", 6, 30),
        // The last receive command, and the two fields the report slices
        // out of it: LineState is its bits 1:0 and VbusState its bits 3:2,
        // so those three items cannot be chosen independently.
        ("h_rx_cmd", 8, 0x5B),
        ("h_rx_cmd_seen", 1, 1),
        ("h_id_pin", 1, 1),
        ("h_phy_ready", 1, 1),
        ("h_stage", 5, 0x0C),
        ("h_attached", 1, 1),
        ("h_low_speed", 1, 0),
        ("h_up", 1, 1),
        ("h_failed", 1, 1),
        ("h_fail_stage", 5, 0x11),
        ("h_fail_status", 3, 0x5),
        ("h_dev_addr", 7, 0x23),
        ("h_maxpkt0", 7, 0x40),
        ("h_cfg_total", 16, 0x0132),
        ("h_cfg_value", 8, 0x77),
        ("h_line_state", 2, 0x1),
        ("h_frame", 11, 0x1A5),
    ];
    for (name, width, value) in forced {
        let path = format!("usb_host_target.{name}");
        let handle = sim
            .net(&path)
            .unwrap_or_else(|| panic!("`{path}` is a net of this design"));
        sim.force(handle, Logic::from_u64(*value, *width));
    }

    let look = |sim: &Simulator, name: &str| {
        let path = format!("usb_host_target.{name}");
        sim.net(&path)
            .unwrap_or_else(|| panic!("`{path}` is a net of this design"))
    };
    let clk = look(&sim, "clk");
    let valid = look(&sim, "con_in_valid");
    let data = look(&sim, "con_in_data");

    // Drive it the way a testbench would: settle with the clock low, read
    // the byte the design is offering, then clock it in. 1200 cycles is the
    // sixteen of the power-on reset, the 27-character banner and thirty
    // nine-character items with room to spare.
    let half = 5;
    let (low, high) = (Logic::from_u64(0, 1), Logic::from_u64(1, 1));
    let mut text = String::new();
    sim.set(clk, low.clone());
    for _ in 0..1200u32 {
        sim.run_for(half);
        let offered = if sim.get(valid).to_u64() == Some(1) {
            sim.get(data).to_u64()
        } else {
            None
        };
        if let Some(byte) = offered.and_then(|value| u8::try_from(value).ok()) {
            text.push(char::from(byte));
        }
        sim.set(clk, high.clone());
        sim.run_for(half);
        sim.set(clk, low.clone());
    }

    let want = "\r\n== CYNTHION TARGET HOST\r\n\
                VIDL=24\r\nVIDH=04\r\nPIDL=09\r\nPIDH=13\r\n\
                FUNC=45\r\nOTGC=06\r\nINTS=18\r\nDBUG=1f\r\nIOPM=39\r\n\
                RXCM=5b\r\nLINE=03\r\nVBUS=02\r\nIDPN=01\r\nSEEN=01\r\n\
                VBEN=00\r\nPHYR=01\r\nRFAL=00\r\nSTGE=0c\r\nFLAG=0d\r\n\
                FSTG=11\r\nFSTA=05\r\nADDR=23\r\nMPS0=40\r\nCTLO=32\r\n\
                CTHI=01\r\nCFGV=77\r\nDLEN=00\r\nCLEN=00\r\nLIN2=01\r\n\
                FRML=a5\r\n";
    assert_eq!(
        text, want,
        "the report pairs a label with another item's value"
    );
}

/// The hub board's console says what its header's table says, and its pad is
/// released when the design starts.
///
/// `testdata/fpga/cynthion/usb_hub_target.v` puts `ip/usb/usb_hub` on a
/// Cynthion's AUX port and `ip/usb/usb_host_ulpi` on its TARGET port, and
/// because AUX is then the hub rather than a serial port its console is the
/// UART on ball **T14** — the one on the same net as the debug
/// microcontroller's `TMS` output, with no series resistor on the PCB. Two
/// things about that design are worth a test and neither is the gateware's
/// logic.
///
/// **The four status bytes name the fields the header says they do.** That
/// pairing was wrong on a part for a whole round of work on the design next
/// door — `every_label_of_the_target_hosts_report_names_the_value_beside_it`
/// above is the account — and the way it was wrong is the way a report lies
/// without looking like one: every byte was plausible and belonged to something
/// else. So the four bytes are read off the design with every field forced to a
/// distinct value and compared against the same concatenation computed here.
///
/// **The pad is high impedance when the design starts.** `uart_tx` is driven
/// only inside a window about 0.28 s to 17.9 s after configuration, which is
/// the whole of what keeps this design from fighting the debugger for that net.
/// The window is two latches and this checks all three of their states: shut
/// before `win_open`, open between, and shut again once `win_shut` has latched
/// — which is the property the header claims, that **nothing else can hold it
/// open**.
///
/// What this would catch: a field in the wrong place or the wrong width in any
/// of the four bytes, a latch that cannot close the window, and the design
/// failing to elaborate against the blocks it instantiates — which, before
/// `I0034`, used to be a silent black box.
///
/// What it would **not** catch: anything about either USB bus, since every
/// input to the four bytes is forced here; whether the window ever opens on its
/// own, because `OPEN_BIT` is 2^24 clocks away and this runs for forty; and
/// whether a pad that is high impedance in this simulator is high impedance on
/// a part — the simulator does not distinguish `x` from `z`, so what is
/// asserted below is that the pin is **not a level**, which is weaker than
/// "released" and is the strongest thing available here. The constraints file's
/// `-pullup yes` and the debugger's own pinmux interlock are the other two
/// thirds of the safety argument and neither is simulable.
#[test]
#[cfg(all(feature = "verilog", feature = "sim"))]
fn the_hub_boards_console_names_the_fields_its_header_claims() {
    use reticle::diag::Diagnostics;
    use reticle::logic::Logic;
    use reticle::sim::{SimOptions, Simulator};
    use reticle::source::SourceMap;
    use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};

    let sources = [
        "testdata/fpga/cynthion/usb_hub_target.v",
        "ip/usb/usb_hub/rtl/usb_hub_ulpi.v",
        "ip/usb/usb_hub/rtl/usb_hub.v",
        "ip/usb/usb_hub/rtl/usb_hub_req.v",
        "ip/usb/usb_host_ulpi/rtl/usb_host_ulpi.v",
        "ip/usb/usb_host_ulpi/rtl/usb_ulpi_host_link.v",
        "ip/usb/usb_host_ulpi/rtl/usb_host_sie.v",
        "ip/usb/usb_host_ulpi/rtl/usb_host_enum.v",
        "ip/usb/usb_device_ulpi/rtl/usb_ulpi_link.v",
        "ip/usb/usb_device_fs/rtl/usb_ctrl_ep.v",
    ];
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let mut files = Vec::new();
    for name in sources {
        let Ok(text) = std::fs::read_to_string(name) else {
            eprintln!("skipped: `{name}` is not in this copy of the crate");
            return;
        };
        let id = map.add(name, &text).expect("fits");
        files.push(parse_source(
            &mut map,
            id,
            Dialect::Verilog2005,
            &mut NoIncludes,
            &mut diags,
        ));
    }
    let refs: Vec<_> = files.iter().collect();
    let design = elaborate(&refs, &ElabOptions::new(Dialect::Verilog2005), &mut diags)
        .expect("the design elaborates");
    assert!(!diags.has_errors(), "{}", diags.render(&map));

    let options = SimOptions {
        top: Some("usb_hub_target".into()),
        ..SimOptions::default()
    };
    let mut sim = Simulator::new(&design, options).expect("it simulates");

    // Every input of the four bytes, forced to a value of its own. The widths
    // are spelled out so that a port that changed width fails here rather than
    // silently losing a bit, and the values are chosen so that no two of the
    // four bytes come out the same: a swap between them would otherwise pass.
    let hub_address = 0x23u64;
    let vbus_state = 0b10u64;
    let stage = 0x15u64;
    let line_state = 0b01u64;
    let fail_stage = 0x0Eu64;
    let forced: &[(&str, u32, u64)] = &[
        // byte 0, the hub on AUX
        ("hub_phy_ready", 1, 1),
        ("hub_configured", 1, 0),
        ("hub_address", 7, hub_address),
        ("saw_bus_reset", 1, 1),
        ("port_power", 1, 0),
        ("port_enabled", 1, 1),
        ("port_suspended", 1, 1),
        ("saw_port_reset", 1, 0),
        // byte 1, the host on TARGET
        ("h_phy_ready", 1, 0),
        ("h_attached", 1, 1),
        ("h_low_speed", 1, 1),
        ("h_up", 1, 0),
        ("h_failed", 1, 1),
        ("h_vbus_state", 2, vbus_state),
        // bytes 2 and 3
        ("h_stage", 5, stage),
        ("h_line_state", 2, line_state),
        ("h_fail_stage", 5, fail_stage),
    ];
    for (name, width, value) in forced {
        let path = format!("usb_hub_target.{name}");
        let handle = sim
            .net(&path)
            .unwrap_or_else(|| panic!("`{path}` is a net of this design"));
        sim.force(handle, Logic::from_u64(*value, *width));
    }

    let look = |sim: &Simulator, name: &str| {
        let path = format!("usb_hub_target.{name}");
        sim.net(&path)
            .unwrap_or_else(|| panic!("`{path}` is a net of this design"))
    };
    let clk = look(&sim, "clk");
    let (low, high) = (Logic::from_u64(0, 1), Logic::from_u64(1, 1));

    // Let the forced values settle through the combinational logic.
    sim.set(clk, low.clone());
    for _ in 0..40u32 {
        sim.run_for(5);
        sim.set(clk, high.clone());
        sim.run_for(5);
        sim.set(clk, low.clone());
    }

    // The same four concatenations the design's header tabulates, built here
    // from the forced values rather than written out as four numbers.
    let want = [
        // [7] phy_ready [6] configured [5] addressed [4] saw_bus_reset
        // [3] port_power [2] port_enabled [1] port_suspended [0] saw_port_reset
        (1 << 7) | (u64::from(hub_address != 0) << 5) | (1 << 4) | (1 << 2) | (1 << 1),
        // [7] phy_ready [6] attached [5] low_speed [4] up [3] failed
        // [2:1] vbus_state [0] zero
        (1 << 6) | (1 << 5) | (1 << 3) | (vbus_state << 1),
        // [7:5] zero, [4:0] stage
        stage,
        // [7] zero [6:5] line_state [4:0] fail_stage
        (line_state << 5) | fail_stage,
    ];
    for (index, wanted) in want.iter().enumerate() {
        let name = format!("b{index}");
        let got = sim.get(look(&sim, &name)).to_u64();
        assert_eq!(
            got,
            Some(*wanted),
            "console byte {index} is {got:02x?} and the header's table says {wanted:#04x}; \
             a field is in the wrong place, the wrong width, or names the wrong signal"
        );
    }

    // The pad, in all three states of the window. `to_u64` is `None` for a bit
    // this simulator cannot give a level to, which is `z` here and is as close
    // to "released" as it can get.
    let uart_tx = look(&sim, "uart_tx");
    let window = look(&sim, "window");
    assert_eq!(
        sim.get(window).to_u64(),
        Some(0),
        "the drive window is shut when the design starts"
    );
    assert_eq!(
        sim.get(uart_tx).to_u64(),
        None,
        "so the pad is not driving the net it shares"
    );

    sim.force(look(&sim, "win_open"), high.clone());
    sim.run_for(1);
    assert_eq!(
        sim.get(window).to_u64(),
        Some(1),
        "the window opens when `win_open` latches"
    );
    assert!(
        sim.get(uart_tx).to_u64().is_some(),
        "and then the pad drives a level"
    );

    sim.force(look(&sim, "win_shut"), high);
    sim.run_for(1);
    assert_eq!(
        sim.get(window).to_u64(),
        Some(0),
        "and `win_shut` shuts it again with `win_open` still set, which is what \
         makes the window something nothing else can hold open"
    );
    assert_eq!(
        sim.get(uart_tx).to_u64(),
        None,
        "and the pad is released for as long as the bitstream is loaded"
    );
}

/// Everything Lattice's own packer writes for a `CCU2C`, asked in full
/// and answered out of their own bitstreams for this very board.
///
/// This is the strongest evidence any feature of this backend rests on,
/// by weight: **2131 carry cells** in three files this tree already
/// decodes byte for byte — 1212 in `analyzer.bit`, 6 in `selftest.bit`,
/// 913 in `facedancer.bit` — against 111 distributed RAMs and 53 block
/// RAMs. Any design with arithmetic in it has carry cells, and all three
/// of these have plenty.
///
/// | | |
/// |---|---|
/// | How many | 1212 in `analyzer.bit`, 6 in `selftest.bit`, 913 in `facedancer.bit`, over 625 tiles |
/// | `SLICE<l>.MODE` | `CCU2`, **two bits, per slice** — four separate fields, so a tile holds one carry cell or four. Set in their files at the frames this flow computes |
/// | `SLICE<l>.CCU2.INJECT1_0` | `NO` in **all 2131**, without exception |
/// | `SLICE<l>.CCU2.INJECT1_1` | `NO` in 1883; left at its `YES` default in 248, which are exactly the slices whose upper half is unused |
/// | `SLICE<l>.K<n>.INIT` | the lane's truth table: bits 15..12 the propagate, bits 3..0 the generate. The 248 unused upper halves are at the `0xFFFF` default, which costs no bits *and* passes the carry through |
/// | `SLICE<l>.C<n>MUX`, `D<n>MUX` | `= 1` in **every one of the 4262 halves**, without exception |
/// | The sum | `F<z> <- F5<l>_SLICE` for a lower half and `FX<l>_SLICE` for an upper one: **all 4014** driven halves, and not one on the `F<z>_SLICE` a lookup table uses |
/// | The chain | A, B, C, D of a tile and then the tile one column **east**: every one of the 239 maximal runs begins at slice A |
/// | Entering it | the first half of every run has propagate **zero**, so its carry out is its generate whatever `FCI` carried |
/// | Leaving it | the last half of every run has propagate zero too, so its sum *is* the carry handed to it — which is how the chain's carry out is read |
/// | Flip-flops in a carry slice | 419 of them across the three. Arithmetic mode takes a slice's lookup tables, **not** its registers |
/// | Other logic in a carry tile | 384 lookup tables in slices of a carry tile that are not in `CCU2` mode |
///
/// One row of that table is the direct measurement of a **shared bit**,
/// and it is the seventh such place on this part. `INJECT1_<n> = NO` is
/// set on 4014 of the 4262 halves, and 4014 sums are driven: the same
/// number, because `CCU2.INJECT1_<n> = NO` and the pip
/// `F<z> <- F5<l>_SLICE` are one fuse. Read as logic it selects the
/// slice's wide-function output; read as arithmetic it ungates the
/// carry.
///
/// # The INIT values, which say what the nibbles mean
///
/// Eighteen distinct truth tables across the three files, and every one
/// of them is an arithmetic lane under the equation above:
///
/// | `INIT` | propagate | generate | what it is |
/// |---|---|---|---|
/// | `0x666A` | `a ^ b` | `a` | a two-operand add — what this flow writes |
/// | `0x666C` | `a ^ b` | `b` | the same, generate on the other operand |
/// | `0x999A`, `0x999C` | `a ~^ b` | `a`, `b` | a subtract |
/// | `0xAAA0`, `0xCCC0` | `a`, `b` | 0 | one operand and the carry: an increment |
/// | `0x555A`, `0x333C` | `~a`, `~b` | `a`, `b` | one operand and a constant one |
/// | `0x5550`, `0x3330`, `0xFFF0` | `~a`, `~b`, 1 | 0 | constants folded in |
/// | `0xAAAA`, `0xCCCC` | `a`, `b` | `a`, `b` | the same as `0xAAA0`/`0xCCC0`: where the propagate is zero the generate is too |
/// | `0x0000` | 0 | 0 | a carry in of **zero** |
/// | `0x000A`, `0x000C` | 0 | `a`, `b` | a carry in off a routed wire |
/// | `0x000E` | 0 | `a \| b` | a carry in of **one**, with both pins forced high |
/// | `0xFFFF` | 1 | 1 | the default, which costs no bits: an unused half that passes the carry through untouched |
///
/// `0x666A` is the value `src/fpga/devices/ecp5.dev` carries and
/// `0x0000` the one it writes for a lane that enters the chain, so both
/// of this flow's two values are in the vendor's own files.
///
/// # What this did **not** settle, and it is worth saying
///
/// `ecppack` enters a chain with a cell of its own and reads the carry
/// out with another, where this flow spends a *lane* on each — the
/// cheaper arrangement, and the one its own `INIT` table allows, since
/// a lane with both operands zero has propagate and generate zero
/// without any special value. Nothing in these files contradicts it,
/// and nothing in them demonstrates it either. What demonstrates it is
/// `tests/fpga_carry.rs`, where a solver proves the chain equivalent to
/// the adder it came from, and `src/fpga/primitives.rs`'s own exhaustive
/// check, which varies the dangling `CIN` and the unconnected operand
/// pins both ways.
#[test]
fn what_lattices_own_packer_writes_for_a_carry_cell() {
    let Some(root) = chipdb() else { return };
    let db = trellis::open(&Disk(root), "", PART).unwrap();
    let fabric = db.load(&TrellisOptions::new()).unwrap();
    // file, carry slices, tiles holding them.
    let expected: [(&str, usize, usize); 3] = [
        ("analyzer", 1212, 363),
        ("selftest", 6, 2),
        ("facedancer", 913, 260),
    ];
    // Across all three, in the order the assertion at the end names them.
    let mut inject = [0usize; 2];
    let mut tied = 0usize;
    let mut sums = [0usize; 3]; // on F5/FX, on F<z>_SLICE, undriven
    let mut runs = 0usize;
    let mut flops = 0usize;
    let mut other_logic = 0usize;
    let mut tables: std::collections::BTreeSet<u32> = Default::default();
    for (name, cells, tiles) in expected {
        let Some(bytes) = reference(name) else {
            return;
        };
        let stream = Ecp5Stream::parse(&bytes, &formats).unwrap();
        let decoded = db.decode(&stream.cram);
        let mut carry: std::collections::BTreeSet<(u32, u32, char)> = Default::default();
        let (field, value) = trellis::CARRY_MODE;
        for (at, name, what) in &decoded.enums {
            if what == value
                && name.ends_with(&format!(".{field}"))
                && let Some(letter) = name.strip_prefix("SLICE").and_then(|s| s.chars().next())
            {
                carry.insert((at.0, at.1, letter));
            }
        }
        assert_eq!(carry.len(), cells, "{name}.bit: slices in `CCU2` mode");
        let positions: std::collections::BTreeSet<(u32, u32)> =
            carry.iter().map(|(x, y, _)| (*x, *y)).collect();
        assert_eq!(positions.len(), tiles, "{name}.bit: tiles holding one");
        let enum_of = |at: (u32, u32), what: &str| -> Option<&str> {
            decoded
                .enums
                .iter()
                .find(|(p, f, _)| *p == at && f == what)
                .map(|(_, _, v)| v.as_str())
        };
        let word = |at: (u32, u32), what: &str| -> u32 {
            match decoded
                .words
                .iter()
                .find(|(p, f, _)| *p == at && f == what)
                .map(|(_, _, v)| v.as_str())
            {
                // The `INIT` bits are `!`-marked, so the default is all
                // ones and costs no bits at all.
                None => 0xFFFF,
                Some(bits) => bits
                    .bytes()
                    .enumerate()
                    .map(|(index, bit)| u32::from(bit == b'1') << index)
                    .sum(),
            }
        };
        for (x, y, letter) in &carry {
            let at = (*x, *y);
            let slice = usize::from(*letter as u8 - b'A');
            // The mode bits, at the absolute frame positions this flow
            // computes for them.
            let ty = fabric.arch.tile_index_at(at.0, at.1).expect("a tile");
            let bits = fabric
                .carries
                .get(&(ty, format!("SLICE{letter}.{}", trellis::CARRY_BEL)))
                .unwrap_or_else(|| panic!("{name}.bit: X{}Y{} holds no carry bel", at.0, at.1));
            assert_eq!(bits.mode.len(), 2, "two bits, and per slice");
            for bit in &bits.mode {
                let (frame, index) = fabric.frames.locate(at, *bit).expect("inside the tile");
                assert!(
                    stream.cram.get(frame, index),
                    "{name}.bit: F{frame}B{index}, a `CCU2` mode bit of X{}Y{} SLICE{letter}, is \
                     clear in a file whose decoding says that slice is in that mode",
                    at.0,
                    at.1
                );
            }
            for half in 0..2usize {
                let z = slice * 2 + half;
                match enum_of(
                    at,
                    &format!("SLICE{letter}.{}", trellis::carry_inject(half)),
                ) {
                    Some(trellis::CARRY_OFF) => inject[0] += 1,
                    None => inject[1] += 1,
                    other => panic!("{name}.bit: INJECT1_{half} is {other:?}"),
                }
                // `C` and `D` are not operands and are forced high, which
                // is what puts the propagate in bits 15..12.
                for input in trellis::CARRY_TIED_INPUTS {
                    let input = trellis::LUT_INPUTS[input];
                    assert_eq!(
                        enum_of(at, &format!("SLICE{letter}.{input}{half}MUX")),
                        Some(trellis::TIE_HIGH),
                        "{name}.bit at X{}Y{} SLICE{letter}: {input}{half} is not forced high",
                        at.0,
                        at.1
                    );
                    tied += 1;
                }
                tables.insert(word(at, &format!("SLICE{letter}.K{half}.INIT")));
                // Where the sum leaves the slice, which is not where a
                // lookup table's output leaves it.
                let wanted = trellis::carry_pins(slice)
                    .into_iter()
                    .find(|(role, _)| *role == format!("s{half}"))
                    .map(|(_, wire)| wire)
                    .expect("a sum pin");
                match decoded
                    .arcs
                    .iter()
                    .find(|(p, to, _)| *p == at && *to == format!("F{z}"))
                    .map(|(_, _, from)| from.as_str())
                {
                    Some(from) if from == wanted => sums[0] += 1,
                    Some(from) => {
                        assert_ne!(
                            from,
                            format!("F{z}_SLICE"),
                            "{name}.bit at X{}Y{}: a carry slice's sum came out on the lookup \
                             table's own output wire",
                            at.0,
                            at.1
                        );
                        sums[1] += 1;
                    }
                    None => sums[2] += 1,
                }
            }
            // A carry slice keeps its flip-flops, and the rest of its
            // tile keeps its lookup tables; both are why
            // `BelDecl::blocks` names two bels and not ten.
            for half in 0..2usize {
                if enum_of(at, &format!("SLICE{letter}.REG{half}.SD")).is_some() {
                    flops += 1;
                }
            }
        }
        for at in &positions {
            for slice in 0..4usize {
                let letter = (b'A' + u8::try_from(slice).unwrap()) as char;
                if carry.contains(&(at.0, at.1, letter)) {
                    continue;
                }
                for half in 0..2usize {
                    if word(*at, &format!("SLICE{letter}.K{half}.INIT")) != 0xFFFF {
                        other_logic += 1;
                    }
                }
            }
        }
        // The chain, walked the way the fabric says it runs: A, B, C, D
        // and then the tile one column east. Every maximal run must begin
        // at slice A — a run beginning anywhere else would mean a carry
        // arriving from a slice in logic mode — and the halves at its two
        // ends must both have propagate zero, which is how a chain is
        // entered and how its carry out is read.
        let step = |(x, y, l): (u32, u32, char)| -> (u32, u32, char) {
            if l == 'D' {
                (x + 1, y, 'A')
            } else {
                (x, y, (l as u8 + 1) as char)
            }
        };
        let back = |(x, y, l): (u32, u32, char)| -> Option<(u32, u32, char)> {
            if l == 'A' {
                (x > 0).then_some((x - 1, y, 'D'))
            } else {
                Some((x, y, (l as u8 - 1) as char))
            }
        };
        let propagate = |(x, y, l): (u32, u32, char), half: usize| -> u32 {
            (word((x, y), &format!("SLICE{l}.K{half}.INIT")) >> 12) & 0xF
        };
        for cell in &carry {
            if back(*cell).is_some_and(|before| carry.contains(&before)) {
                continue;
            }
            assert_eq!(
                cell.2, 'A',
                "{name}.bit: a chain begins at X{}Y{} SLICE{}, and a carry can only arrive at a \
                 slice from the one before it",
                cell.0, cell.1, cell.2
            );
            let mut last = *cell;
            while carry.contains(&step(last)) {
                last = step(last);
            }
            assert_eq!(
                propagate(*cell, 0),
                0,
                "{name}.bit: the chain at X{}Y{} does not start with a propagate of zero, so what \
                 it adds depends on a wire nothing drives",
                cell.0,
                cell.1
            );
            assert_eq!(
                propagate(last, 1),
                0,
                "{name}.bit: the chain ending at X{}Y{} SLICE{} does not end with a propagate of \
                 zero",
                last.0,
                last.1,
                last.2
            );
            runs += 1;
        }
    }
    assert_eq!(
        (inject, tied, sums, runs, flops, other_logic),
        (
            // `INJECT1_<n> = NO` for 4014 of the 4262 halves and left at
            // its `YES` default for 248 — and those 248 are exactly the
            // halves with no sum and no `INIT`, which is the arrangement
            // that passes a carry through an unused half for free.
            //
            // 4014 is also exactly how many sums are driven, three lines
            // below, and that is not a coincidence: `INJECT1_<n> = NO`
            // and the pip that takes the sum out of the slice **are the
            // same bit**. This equality is the direct measurement of
            // that, over 4262 halves of 2131 cells in three files.
            [4014, 248],
            // `C<n>MUX` and `D<n>MUX` forced high: two inputs of every
            // one of the 4262 halves, with no exception anywhere.
            8524,
            // Every driven sum on `F5<l>_SLICE` or `FX<l>_SLICE`, none on
            // anything else, and 248 undriven.
            [4014, 0, 248],
            // Maximal runs of the chain across the three files.
            239,
            // Flip-flops inside a carry slice, which is why a carry cell
            // blocks two bels and not ten.
            419,
            // Lookup tables in the slices of a carry tile that are not in
            // `CCU2` mode, which is the other half of the same rule.
            384,
        ),
        "what `ecppack` writes for a carry cell has changed shape"
    );
    assert_eq!(
        tables.len(),
        18,
        "distinct truth tables across the three files: {:?}",
        tables
            .iter()
            .map(|t| format!("{t:#06X}"))
            .collect::<Vec<_>>()
    );
    // The two values this flow itself writes are both in their files.
    assert!(tables.contains(&0x666A), "a two-operand add");
    assert!(tables.contains(&0x0000), "a carry in of zero");
}

/// A carry chain places, routes and every bit of it decodes.
///
/// `testdata/fpga/ecp5/carry_chain_16.v` is a 16-bit accumulator and
/// nothing else: seventeen lanes, so nine `CCU2C` in one chain, with
/// every sum registered so that every one of them has to leave its slice
/// and come back in.
///
/// What this asserts beyond "it came out":
///
/// - the chain is **contiguous and in order**, cell *n* + 1 on the site
///   cell *n*'s carry out reaches. That is the thing placement had to
///   learn, and it is checked against the fabric's own pips rather than
///   against a slice-letter rule written down here.
/// - the chain runs **east**, one column at a time, four slices to a
///   tile — which is the direction a guess by analogy with the iCE40
///   would have got wrong.
/// - the carry net of every link is routed and **costs no bits**, because
///   it is dedicated metal.
/// - every slice holding a carry cell is in `CCU2` mode in the finished
///   image, at the absolute frame positions this flow computes, and
///   **no lookup table shares a slice with one** — from both sides.
/// - every set bit decodes back through the database with nothing
///   unexplained, and the arcs they select are exactly the ones the
///   router chose plus the ones a carry cell's own `INJECT1` bits claim.
///   See `chosen_with_carry`.
#[test]
#[cfg(all(feature = "verilog", feature = "synth"))]
fn a_carry_chain_places_routes_and_every_bit_of_it_decodes() {
    let Some(root) = chipdb() else { return };
    let db = trellis::open(&Disk(root.clone()), "", PART).unwrap();
    let fabric = db.load(&TrellisOptions::new()).unwrap();
    let (bits, stream, pads, report, _io, routed) = compile_all(
        &fabric,
        &["testdata/fpga/ecp5/carry_chain_16.v"],
        "testdata/fpga/ecp5/carry_chain_16.rcf",
    );
    assert_eq!(pads, 34, "every port on a top-edge ball");

    // ---- the chain itself ----
    let carries: Vec<usize> = (0..routed.netlist.instances.len())
        .filter(|index| routed.netlist.instances[*index].kind == "carry")
        .collect();
    assert_eq!(
        carries.len(),
        9,
        "sixteen bits is seventeen lanes is nine `CCU2C`"
    );
    assert_eq!(routed.carries.cells, 9, "and all nine were configured");
    let site_of = |index: usize| {
        &routed.graph.sites[routed
            .placement
            .site_of(index)
            .unwrap_or_else(|| panic!("instance {index} is not placed"))]
    };
    // The chain in netlist order: each cell's `co` signal feeds the next
    // cell's `ci`, which is how `fpga::place` found it too.
    let mut order: Vec<usize> = Vec::new();
    let signal = |index: usize, role: &str| -> Option<usize> {
        routed.netlist.instances[index]
            .pins
            .iter()
            .find(|pin| routed.netlist.pins[**pin].role == role)
            .and_then(|pin| routed.netlist.pins[*pin].signal)
    };
    let mut head = carries.clone();
    head.retain(|index| {
        let Some(incoming) = signal(*index, "ci") else {
            return true;
        };
        routed.netlist.signals[incoming].driver.is_none()
    });
    assert_eq!(head.len(), 1, "one chain, so one cell with no carry in");
    let mut at = head[0];
    loop {
        order.push(at);
        let Some(out) = signal(at, "co") else { break };
        let sinks = &routed.netlist.signals[out].sinks;
        if sinks.is_empty() {
            break;
        }
        at = routed.netlist.pins[sinks[0]].instance;
    }
    assert_eq!(order.len(), 9, "and it is one chain and not two");

    // Consecutive sites, in the fabric's own terms: the carry out of one
    // reaches the carry in of the next, over pips that cost no bits.
    for pair in order.windows(2) {
        let (from, to) = (site_of(pair[0]), site_of(pair[1]));
        let start = from.pin("co").expect("a carry out");
        let wanted = to.pin("ci").expect("a carry in");
        let mut frontier = vec![start];
        let mut found = false;
        for _ in 0..8 {
            let mut next = Vec::new();
            for node in frontier {
                for pip in routed.graph.outgoing(node) {
                    assert!(
                        routed.graph.pip_bits(*pip).is_empty(),
                        "a carry travels over a pip that costs bits, so it is not dedicated \
                         metal after all"
                    );
                    let node = routed.graph.pip(*pip).to;
                    if node == wanted {
                        found = true;
                    } else {
                        next.push(node);
                    }
                }
            }
            if found || next.is_empty() {
                break;
            }
            frontier = next;
        }
        assert!(
            found,
            "`{}` and `{}` are not consecutive on the carry chain, so the carry between them \
             has no path at all",
            from.name, to.name
        );
    }
    // And the shape that is: four slices to a tile, then one column east.
    let mut columns: Vec<(u32, u32, String)> = order
        .iter()
        .map(|index| {
            let site = site_of(*index);
            (site.tile.0, site.tile.1, site.bel.clone())
        })
        .collect();
    let row = columns[0].1;
    assert!(
        columns.iter().all(|(_, y, _)| *y == row),
        "the chain left its row, and the fabric has no link that does: {columns:?}"
    );
    columns.dedup_by_key(|(x, _, _)| *x);
    assert_eq!(
        columns.len(),
        3,
        "nine cells is three tiles of four slices, so two column steps: {columns:?}"
    );
    for pair in columns.windows(2) {
        assert_eq!(
            pair[1].0,
            pair[0].0 + 1,
            "the chain stepped by more than one column"
        );
    }

    // ---- what it costs, and what it does not take ----
    //
    // A carry cell blocks its slice's two lookup tables and nothing else.
    // Asserted from both sides, the way the distributed RAM's exclusion
    // is: no lookup table in a carry's slice, and every carry's two
    // lookup tables empty.
    let mut blocked: std::collections::BTreeSet<(u32, u32, String)> = Default::default();
    for index in &carries {
        let site = site_of(*index);
        let letter = site
            .bel
            .strip_prefix("SLICE")
            .and_then(|s| s.chars().next())
            .expect("a slice");
        for half in 0..2 {
            blocked.insert((site.tile.0, site.tile.1, format!("SLICE{letter}.K{half}")));
        }
    }
    assert_eq!(blocked.len(), 18, "nine slices of two lookup tables");
    for (index, instance) in routed.netlist.instances.iter().enumerate() {
        if instance.kind != "lut" {
            continue;
        }
        let site = site_of(index);
        assert!(
            !blocked.contains(&(site.tile.0, site.tile.1, site.bel.clone())),
            "`{}` holds a lookup table and a carry cell's own truth table",
            site.name
        );
    }
    // Its flip-flops it does keep, which is the other half of the rule.
    let flops = (0..routed.netlist.instances.len())
        .filter(|index| routed.netlist.instances[*index].kind == "ff")
        .count();
    assert_eq!(flops, 16, "one per bit of the accumulator");
    assert_eq!(report.signals, routed.netlist.routable().len());

    // ---- the bits ----
    let (field, value) = trellis::CARRY_MODE;
    let mut mode_bits = 0usize;
    for index in &carries {
        let site = site_of(*index);
        let key = (site.tile_type, site.bel.clone());
        let carry = fabric.carries.get(&key).expect("a carry bel's bits");
        for at in carry.mode.iter().chain(carry.inject.iter().flatten()) {
            let (frame, bit) = fabric.frames.locate(site.tile, *at).expect("inside");
            assert!(
                stream.cram.get(frame, bit),
                "F{frame}B{bit} of `{}` is clear, and it is a bit the carry cell needs",
                site.name
            );
            mode_bits += 1;
        }
    }
    assert_eq!(mode_bits, 9 * 4, "two mode bits and two inject bits each");
    assert!(
        bits.ones() > routed.carry_only.ones(),
        "the carry cells' bits are a part of the design's image and not all of it"
    );

    let decoded = db.decode(&stream.cram);
    assert_eq!(decoded.bits, stream.cram.count_ones());
    assert_eq!(
        decoded.unexplained,
        0,
        "{} of {} bit(s) belong to no feature the database names:\n{}",
        decoded.unexplained,
        decoded.bits,
        decoded.to_text()
    );
    let (selected, unresolved) = db.resolved_arcs(&decoded);
    assert!(unresolved.is_empty(), "{unresolved:?}");
    assert_eq!(
        selected,
        chosen_with_carry(&fabric, &routed),
        "the bits select connections the router did not choose, or miss ones it did"
    );
    // And the decoding names the carry cells themselves: nine slices in
    // `CCU2` mode, and no other slice of the die in it.
    let modes: Vec<&(u32, u32)> = decoded
        .enums
        .iter()
        .filter(|(_, f, v)| v == value && f.ends_with(&format!(".{field}")))
        .map(|(at, _, _)| at)
        .collect();
    assert_eq!(modes.len(), 9, "{modes:?}");
    // The truth tables, read back out of the image rather than taken on
    // the writer's word. This is the assertion that would notice `INIT1`
    // written into `K0`: seventeen lanes carry the adder and the chain's
    // entry, and the eighteenth is the one left over at the top.
    let mut lanes: std::collections::BTreeMap<u32, usize> = Default::default();
    for index in &carries {
        let site = site_of(*index);
        let letter = site
            .bel
            .strip_prefix("SLICE")
            .and_then(|s| s.chars().next())
            .expect("a slice");
        for half in 0..2 {
            let what = format!("SLICE{letter}.K{half}.INIT");
            let value: u32 = match decoded
                .words
                .iter()
                .find(|(p, f, _)| *p == site.tile && *f == what)
                .map(|(_, _, v)| v.as_str())
            {
                // `!`-marked bits, so the default is all ones.
                None => 0xFFFF,
                Some(bits) => bits
                    .bytes()
                    .enumerate()
                    .map(|(index, bit)| u32::from(bit == b'1') << index)
                    .sum(),
            };
            *lanes.entry(value).or_default() += 1;
        }
    }
    assert_eq!(
        lanes,
        [(0x0000, 2), (0x666A, 16)].into_iter().collect(),
        "sixteen adder lanes, the lane that enters the chain and the lane left over at the top"
    );
    // Nothing an arc of the design needs clear was set by something else,
    // and every clock pin arrived on a global network.
    assert!(routed.dropped.is_empty(), "{:?}", routed.dropped);
    assert!(
        routed.clocks.off_network.is_empty(),
        "{:?}",
        routed.clocks.off_network
    );

    // And the whole thing again, in this same process, because a chain is
    // a new kind of group in the placer and the placer's determinism is
    // what makes every golden in this tree mean anything. Two runs of one
    // design must agree about every site and every bit — the annealer's
    // moves for a chain draw from the same seeded generator as the rest,
    // and its candidate start sites are a sorted `Vec`.
    let (again, stream_again, _, _, _, routed_again) = compile_all(
        &fabric,
        &["testdata/fpga/ecp5/carry_chain_16.v"],
        "testdata/fpga/ecp5/carry_chain_16.rcf",
    );
    assert_eq!(
        routed_again.placement, routed.placement,
        "the placer put this design somewhere else the second time"
    );
    assert_eq!(again.ones(), bits.ones());
    assert_eq!(
        stream_again.cram.count_ones(),
        stream.cram.count_ones(),
        "and the bitstream differs although the placement does not"
    );
}

/// What Lattice's own packer writes for an **output pad whose data is a
/// constant**, asked in full of their three bitstreams for this very
/// board, because the database offers two different answers and this flow
/// had been giving the other one.
///
/// A `TRELLIS_IO` driving a constant has two ways to get it on this
/// family. The `CIB` tile beside the pad has a mux field —
/// `CIB.JA0MUX`, [`trellis::DATA_MUX`] — whose values include a fixed `0`
/// and a fixed `1`, so a pad's data wire can simply be *tied*, which is
/// what [`TrellisFabric::configure_io`] has always done. Or the constant
/// can be **built**, as a lookup table whose truth table ignores its
/// inputs, and routed in like any other signal.
///
/// Their files settle it, and not narrowly:
///
/// | | |
/// |---|---|
/// | Output and bidirectional pads | 109 in `analyzer.bit`, 102 in `selftest.bit`, 107 in `facedancer.bit` |
/// | …whose data wire is **tied** through `CIB.J<x>MUX` | **none.** Not one, in any of the three |
/// | …whose data wire comes from a lookup table with `INIT` all **ones** | 32, 32, 31 |
/// | …all zeros | 21, 21, 20 |
/// | …from ordinary logic | 56, 49, 56 |
/// | …with nothing at all on it | **none** |
/// | How many such lookup tables | **one per constant per design**, shared: the zero feeds 97, 90 and 98 pad wires and the one feeds 32, 32 and 31 |
/// | The **tristate** wire, `CIB.JB0MUX` | tied in **none** of them either: 76, 69 and 78 pads take it from the same zero lookup table and the rest from ordinary logic |
///
/// So the vendor never uses the tie, on either wire, and always builds the
/// constant — which is the same answer
/// `what_lattices_own_packer_writes_for_a_constant` got for a flip-flop's
/// data pin, from the same lookup tables. **The positions agree**: the
/// zero is `X38Y27` in `analyzer.bit` and `X11Y6` in `facedancer.bit`, the
/// one is `X5Y27` and `X64Y8`, and those are the four that test names from
/// its own walk backwards from every `M` wire. Two readings of different
/// pins arriving at the same four slices is what makes this a measurement
/// and not a coincidence.
///
/// It also finishes a sentence that test left open. It says `selftest.bit`
/// has no constant on a flip-flop's data pin **at all** — and yet
/// `selftest.bit` has both constant lookup tables, `SLICEC.K0` at `X63Y23`
/// for the zero and `SLICEA.K0` at `X3Y10` for the one. They are there for
/// its *pads*.
///
/// # What this changed, and what it did not
///
/// `techcells::drive_constant_data` now gives an `io` primitive's data pin
/// a driver, so the tie is no longer reached for a constant and this flow
/// writes what they write.
///
/// The **tristate** tie is kept, and that is a deliberate disagreement
/// with the row above: `CIB.JB0MUX = 0` is on every Cynthion bitstream
/// this flow has put in a part and the pads drove, so it is measured
/// working, and the direction of a pad is decided from that pin's constant
/// before anything else happens. Replacing something that works on
/// silicon with something that works on silicon is churn.
///
/// # Two pads that are not pads, which is why `DRIVE` is the test
///
/// `PIO<s>.BASE_TYPE` alone says 111 output or bidirectional pads in
/// `analyzer.bit` and two of them have neither a tie nor a route. Both
/// read `BIDIR_LVCMOS12`, both are at `X0Y39`, and neither has a
/// `PIO<s>.DRIVE`, an `OPENDRAIN` or a `SLEWRATE` while the two other
/// sides of that same tile have all three. `LVCMOS12`'s bit pattern is a
/// subset of other settings' — the decoder reports `PIOB.BASE_TYPE =
/// BIDIR_LVCMOS12` at `CIB` positions too, which hold no pad at all — and
/// a Cynthion has no 1.2 V bank. They are inputs misread, so an output is
/// identified here by having a **drive strength**, which only an output
/// has. The other two files have no such pad and no `LVCMOS12` anywhere.
#[test]
fn what_lattices_own_packer_writes_for_a_constant_on_a_pad() {
    let Some(root) = chipdb() else { return };
    let db = trellis::open(&Disk(root), "", PART).unwrap();
    let fabric = db.load(&TrellisOptions::new()).unwrap();
    // Per file: output/bidir pads by `BASE_TYPE`, of those the ones with a
    // drive strength, then for the data wire (ones, zeros, ordinary logic)
    // and for the tristate wire (zeros, ordinary logic), then the slice
    // the zero came from and the one the one came from with their total
    // fan-out over both wires.
    type Expect = (&'static str, usize, usize, [usize; 3], [usize; 2], Shared);
    type Shared = (
        (u32, u32),
        &'static str,
        usize,
        (u32, u32),
        &'static str,
        usize,
    );
    let expected: [Expect; 3] = [
        (
            "analyzer",
            111,
            109,
            [32, 21, 56],
            [76, 33],
            ((38, 27), "F0", 97, (5, 27), "F0", 32),
        ),
        (
            "selftest",
            102,
            102,
            [32, 21, 49],
            [69, 33],
            ((63, 23), "F4", 90, (3, 10), "F0", 32),
        ),
        (
            "facedancer",
            107,
            107,
            [31, 20, 56],
            [78, 29],
            ((11, 6), "F0", 98, (64, 8), "F0", 31),
        ),
    ];
    for (name, by_base_type, with_drive, data_from, oe_from, shared) in expected {
        let Some(bytes) = reference(name) else { return };
        let stream = Ecp5Stream::parse(&bytes, &formats).unwrap();
        let decoded = db.decode(&stream.cram);
        let (arcs, unresolved) = db.resolved_arcs(&decoded);
        assert!(unresolved.is_empty(), "{name}: {unresolved:?}");
        let mut driver = std::collections::BTreeMap::new();
        for (to, from) in &arcs {
            driver.insert(to.clone(), from.clone());
        }
        // The truth table of the lookup table a slice wire comes out of,
        // or `None` when the wire is not one: `F<2n+h>` is `SLICE<l>.K<h>`
        // with `l` the slice `n`. A word at its default is not reported
        // and this field's default is all ones.
        let init_of = |at: (u32, u32), wire: &str| -> Option<String> {
            let index = wire.strip_prefix('F')?.parse::<u32>().ok()?;
            let letter = ['A', 'B', 'C', 'D'][(index / 2) as usize];
            let field = format!("SLICE{letter}.K{}.INIT", index % 2);
            Some(
                decoded
                    .words
                    .iter()
                    .find(|(pos, what, _)| *pos == at && *what == field)
                    .map_or_else(|| "1111111111111111".to_owned(), |(_, _, v)| v.clone()),
            )
        };
        let mut bases = 0usize;
        let mut drives = 0usize;
        let mut data = [0usize; 3];
        let mut oe = [0usize; 2];
        let mut ties: Vec<String> = Vec::new();
        let mut nothing: Vec<String> = Vec::new();
        let mut fanout: std::collections::BTreeMap<((u32, u32), String), usize> =
            Default::default();
        for pad in &fabric.io {
            let at = pad.pad_at;
            let field = |f: String| {
                decoded
                    .enums
                    .iter()
                    .find(|(p, x, _)| *p == at && *x == f)
                    .map(|(_, _, v)| v.as_str())
            };
            let Some(base) = field(format!("PIO{}.BASE_TYPE", pad.side)) else {
                continue;
            };
            if !(base.starts_with("OUTPUT_") || base.starts_with("BIDIR_")) {
                continue;
            }
            bases += 1;
            // See the header: an output has a drive strength and the two
            // `BIDIR_LVCMOS12` readings in `analyzer.bit` have not.
            if field(format!("PIO{}.DRIVE", pad.side)).is_none() {
                assert_eq!(
                    base, "BIDIR_LVCMOS12",
                    "{name}: {} is an output with no drive strength",
                    pad.ball
                );
                continue;
            }
            drives += 1;
            for (sink, wire_is_data) in [("JPADDO", true), ("JPADDT", false)] {
                let (cib_at, mux) = db
                    .cib_mux(pad.bel, &format!("{sink}{}", pad.side))
                    .expect("the pad's own fixed connection names the mux");
                let wire = mux
                    .trim_start_matches("CIB.")
                    .trim_end_matches("MUX")
                    .to_owned();
                if let Some((_, _, value)) = decoded
                    .enums
                    .iter()
                    .find(|(p, x, _)| *p == cib_at && *x == mux)
                {
                    ties.push(format!("{} {mux} = {value}", pad.ball));
                    continue;
                }
                let mut node = (wire, cib_at);
                if !driver.contains_key(&node) {
                    nothing.push(format!("{} {sink}{}", pad.ball, pad.side));
                    continue;
                }
                let mut seen = std::collections::BTreeSet::new();
                while let Some(next) = driver.get(&node) {
                    if !seen.insert(next.clone()) {
                        break;
                    }
                    node = next.clone();
                }
                let init = init_of(node.1, &node.0);
                let all = |c: char| init.as_deref().is_some_and(|i| i.chars().all(|x| x == c));
                if all('1') || all('0') {
                    *fanout.entry((node.1, node.0.clone())).or_default() += 1;
                }
                match (wire_is_data, all('1'), all('0')) {
                    (true, true, _) => data[0] += 1,
                    (true, _, true) => data[1] += 1,
                    (true, _, _) => data[2] += 1,
                    // A tristate from a constant **one** would release the
                    // pad for good, and none of them does.
                    (false, true, _) => panic!("{name}: {} has a tristate tied high", pad.ball),
                    (false, _, true) => oe[0] += 1,
                    (false, _, _) => oe[1] += 1,
                }
            }
        }
        assert_eq!(bases, by_base_type, "{name}: pads by BASE_TYPE");
        assert_eq!(
            drives, with_drive,
            "{name}: of those, with a drive strength"
        );
        // The headline, and the reason this test exists: the vendor never
        // ties a pad's data or tristate wire, although the database offers
        // the field and this flow used to write it.
        assert!(
            ties.is_empty(),
            "{name}.bit ties {} pad wire(s) through a `CIB` mux after all: {ties:?}",
            ties.len()
        );
        assert!(
            nothing.is_empty(),
            "{name}.bit leaves {} pad wire(s) with neither a tie nor a route: {nothing:?}",
            nothing.len()
        );
        assert_eq!(
            data, data_from,
            "{name}: pad data from a one, from a zero, from ordinary logic"
        );
        assert_eq!(
            oe, oe_from,
            "{name}: pad tristate from a zero, from ordinary logic"
        );
        // One lookup table per constant, shared across the whole die —
        // which is what makes this `pack_constants` and not a tie-off per
        // pad.
        let (zero_at, zero_wire, zero_fan, one_at, one_wire, one_fan) = shared;
        let mut got: Vec<(&(u32, u32), &String, &usize)> = fanout
            .iter()
            .map(|((at, wire), fan)| (at, wire, fan))
            .collect();
        got.sort_by_key(|(_, _, fan)| std::cmp::Reverse(**fan));
        assert_eq!(
            got,
            vec![
                (&zero_at, &zero_wire.to_owned(), &zero_fan),
                (&one_at, &one_wire.to_owned(), &one_fan),
            ],
            "{name}: the constant lookup tables feeding pads, by fan-out. These are the same \
             slices `what_lattices_own_packer_writes_for_a_constant` finds by walking back from \
             every flip-flop's `M` wire"
        );
    }
}
