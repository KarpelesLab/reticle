//! The Xilinx 7-series flow against a **real** fabric database.
//!
//! # Every test here skips without the database
//!
//! Project X-Ray's chip database is 45 MB of public-domain data that this
//! repository does not vendor and CI does not have. `reticle fetch
//! prjxray-db` puts the pinned copy in the per-user cache, where these
//! tests find it; `RETICLE_CHIPDB` names another copy instead. Without
//! either, each test prints what it wanted and returns, exactly as
//! `tests/sim_fst.rs` does for gtkwave and `tests/asic_formats.rs` does
//! for a PDK Liberty file. **A missing database must never fail the
//! build**, and a test never downloads one.
//!
//! ```text
//! cargo run -- fetch prjxray-db
//! ```
//!
//! # What these tests can and cannot reach
//!
//! They establish structure: that the container is the one UG470
//! describes, that its frame addresses and frame count are the ones
//! `part.json` states, that both CRCs are right by an independent
//! calculation, that the writer's output reads back identically, and
//! that all of that agrees with a bitstream Vivado made for this very
//! part.
//!
//! None of that says a design configures anything — only a board can.
//! Two have: `sw_led` drove an LED on a Basys 3 on 2026-09-24, and the
//! clocked design, `blink`, was watched blinking on the same board the
//! same day. No test here can reach either fact,
//! which is why the structural checks stay, and the strongest of them is
//! `the_clock_path_is_the_one_vivado_built`: feature for feature against
//! what Vivado put on the same clock pin of the same board.
//! See `docs/fpga-xray.md`.

#![cfg(feature = "fpga")]

use std::path::Path;

use reticle::fpga::xc7::{
    self, BitHeader, Command, FrameAddress, Packet, Register, WORDS_PER_FRAME,
};
use reticle::fpga::xray::{Decoded, GridRegion, XrayDatabase, XrayError, XrayOptions};
use reticle::ir::memfile::FileProvider;

/// The Basys 3's part, and the IDCODE `part.json` gives it.
const DEVICE: &str = "xc7a35t-cpg236";
const IDCODE: u32 = 0x0362_d093;
/// The frames `part.json` describes, before the pad frames.
const DATA_FRAMES: usize = 5408;
/// The frames the stream carries, pad frames included.
const STREAM_FRAMES: usize = 5420;

/// Reads files from the filesystem, which is what the CLI does and what
/// the library never does.
struct DiskFiles;

impl FileProvider for DiskFiles {
    fn read_file(&self, path: &str) -> Option<String> {
        std::fs::read_to_string(path).ok()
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

/// The database root, or `None` with a line saying what is missing.
fn chipdb() -> Option<String> {
    let probe = "artix7/xc7a50t/tilegrid.json";
    let Ok(root) = std::env::var("RETICLE_CHIPDB") else {
        let pinned = fetched(
            "prjxray-db",
            "0a0addedd73e7e4139d52a6d8db4258763e0f1f3",
            probe,
        );
        if pinned.is_none() {
            eprintln!(
                "skipped: needs a Project X-Ray database; run `reticle fetch prjxray-db` \
                 or set RETICLE_CHIPDB to a prjxray-db checkout"
            );
        }
        return pinned;
    };
    let probe = format!("{root}/artix7/xc7a50t/tilegrid.json");
    if !Path::new(&probe).exists() {
        eprintln!("skipped: RETICLE_CHIPDB is `{root}` but `{probe}` is not there");
        return None;
    }
    Some(root)
}

/// The reference bitstream Vivado produced for a Basys 3, if the
/// checkout has `harness/`.
fn harness(root: &str) -> Option<Vec<u8>> {
    let path = format!("{root}/artix7/harness/basys3/swbut/design.bit");
    match std::fs::read(&path) {
        Ok(bytes) => Some(bytes),
        Err(_) => {
            eprintln!("skipped: the checkout has no `{path}`");
            None
        }
    }
}

/// A region big enough to hold the tiny design and small enough to load
/// in a second: the interconnect and logic columns next to the left-hand
/// IO, in `tilegrid.json`'s own grid coordinates.
fn small_region() -> GridRegion {
    GridRegion::new(0, 100, 14, 112)
}

#[test]
fn the_part_is_the_one_part_json_describes() {
    let Some(root) = chipdb() else { return };
    let db = XrayDatabase::open(&DiskFiles, &root, DEVICE, &XrayOptions::new()).unwrap();
    assert_eq!(db.family(), "artix7");
    assert_eq!(db.part_directory(), "xc7a35tcpg236-1");
    // The one fact that makes this work at all: an xc7a35t is an
    // xc7a50t die.
    assert_eq!(db.fabric(), "xc7a50t");

    let part = db.part(&DiskFiles).unwrap();
    assert_eq!(part.idcode, IDCODE);
    assert_eq!(part.layout.data_frames(), DATA_FRAMES);
    assert_eq!(part.layout.frames(), STREAM_FRAMES);
    assert_eq!(part.layout.words(), STREAM_FRAMES * WORDS_PER_FRAME);

    // The first frame of the stream is the one a bitstream sets FAR to.
    assert_eq!(part.layout.order()[0], Some(FrameAddress::default()));
    // And every row ends in pad frames.
    assert!(part.layout.order()[1532].is_none());
}

#[test]
fn the_flow_refuses_a_database_for_another_part() {
    let Some(root) = chipdb() else { return };
    let db = XrayDatabase::open(&DiskFiles, &root, DEVICE, &XrayOptions::new()).unwrap();
    let fabric = db
        .load(&DiskFiles, &XrayOptions::new().with_region(small_region()))
        .unwrap();
    fabric.check_idcode(IDCODE).unwrap();
    let wrong = fabric.check_idcode(0x0362_c093).unwrap_err();
    assert!(wrong.to_string().contains("0x0362d093"), "{wrong}");
    assert!(matches!(wrong, xc7::Xc7Error::IdcodeMismatch { .. }));

    // A device the database has no directory for is refused by name.
    let err =
        XrayDatabase::open(&DiskFiles, &root, "ice40-hx1k-tq144", &XrayOptions::new()).unwrap_err();
    assert!(matches!(err, XrayError::WrongPart { .. }), "{err}");
}

/// A region bigger than the limit is refused with the numbers, not with
/// a dead machine.
///
/// The whole `xc7a50t` does fit now — see
/// [`the_whole_die_is_a_graph_this_crate_can_hold`] for what it costs —
/// so the refusal is shown with a limit small enough to trip it, which
/// is also the case a user hits on a part larger than their memory.
#[test]
fn a_region_past_the_limit_is_refused_with_numbers() {
    let Some(root) = chipdb() else { return };
    let db = XrayDatabase::open(&DiskFiles, &root, DEVICE, &XrayOptions::new()).unwrap();
    let mut options = XrayOptions::new();
    options.max_pips = 1_000_000;
    let err = db.load(&DiskFiles, &options).unwrap_err();
    let XrayError::TooLarge { pips, tiles, limit } = err else {
        panic!("a million-edge limit did not stop the whole die: {err}");
    };
    eprintln!("whole die: {tiles} tile(s), {pips} edge(s), limit {limit}");
    assert_eq!(tiles, 18_055);
    assert!(pips > 20_000_000, "{pips}");
    assert_eq!(limit, 1_000_000);
    // And the message carries all three numbers, because "too large" on
    // its own tells nobody what to do about it.
    let text = db.load(&DiskFiles, &options).unwrap_err().to_string();
    for number in ["18055", "1000000"] {
        assert!(text.contains(number), "{text}");
    }
}

/// The whole die, expanded into a routing graph, measured.
///
/// This is what phase one could not do: with a `Vec<ConfigBit>` per pip
/// the same 3636 interconnect patterns were copied into each of 5650
/// tiles. Interning them (see `fpga::Pip`) brings a pip down to twenty
/// bytes and the whole `xc7a50t` inside two gigabytes.
///
/// It is `#[ignore]`d because it allocates that two gigabytes and takes
/// about eight seconds; `cargo test -- --ignored` runs it. The numbers
/// it prints are the ones `docs/fpga-xray.md` quotes.
#[test]
#[ignore = "allocates about 2 GiB and takes about 8 s; run it with --ignored"]
fn the_whole_die_is_a_graph_this_crate_can_hold() {
    let Some(root) = chipdb() else { return };
    let db = XrayDatabase::open(&DiskFiles, &root, DEVICE, &XrayOptions::new()).unwrap();
    // No region is the whole `xc7a50t`, and the default limit is set
    // from the measurement below rather than from a guess.
    let fabric = db.load(&DiskFiles, &XrayOptions::new()).unwrap();
    assert_eq!(fabric.stats.tiles_loaded, 18_055);
    let started = std::time::Instant::now();
    let graph = fabric.arch.build_graph();
    let bytes = graph.heap_bytes();
    eprintln!(
        "whole die: {} node(s), {} pip(s) ({} declared edges dropped at the grid's edge), \
         {} distinct bit pattern(s), {} MiB, built in {:?}",
        graph.nodes.len(),
        graph.pips.len(),
        graph.dangling,
        graph.bit_patterns(),
        bytes / (1024 * 1024),
        started.elapsed()
    );
    if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
        for line in status.lines().filter(|l| l.starts_with("VmHWM")) {
            eprintln!("peak {line}");
        }
    }
    assert!(graph.pips.len() > 30_000_000, "{}", graph.pips.len());
    // The patterns are shared: five thousand interconnect tiles do not
    // each own a copy.
    assert!(graph.bit_patterns() < 20_000, "{}", graph.bit_patterns());
    assert!(bytes < 2 * 1024 * 1024 * 1024, "{bytes} bytes");
}

#[test]
fn a_region_loads_and_reports_what_it_cost() {
    let Some(root) = chipdb() else { return };
    let db = XrayDatabase::open(&DiskFiles, &root, DEVICE, &XrayOptions::new()).unwrap();
    let fabric = db
        .load(&DiskFiles, &XrayOptions::new().with_region(small_region()))
        .unwrap();
    let stats = &fabric.stats;
    eprintln!("{}", stats.to_text());

    // The whole fabric is measured whatever the region.
    assert_eq!(stats.tiles, 18_055);
    assert_eq!(stats.tile_types, 112);
    assert_eq!(stats.frames, STREAM_FRAMES);
    assert!(stats.features_die > 23_000_000, "{}", stats.features_die);
    assert_eq!(stats.nodes_die, Some(7_857_396));
    // The frame map is the whole part, so the bitstream is a whole-part
    // bitstream however small the region.
    assert!(stats.mapped_tiles > 10_000, "{}", stats.mapped_tiles);

    // The region itself is small.
    assert!(stats.tiles_loaded <= small_region().area());
    assert!(stats.pips > 0 && stats.wires > 0);
    assert!(stats.joins > 0, "tileconn produced no joins");

    // The architecture is a real one: the grid is the die's.
    assert_eq!((fabric.arch.width, fabric.arch.height), (115, 157));
    assert_eq!(fabric.arch.family, "xc7");
    assert!(fabric.arch.serves(DEVICE));
    // And the interconnect tiles are there with their real names.
    assert!(
        fabric
            .arch
            .tile_types
            .iter()
            .any(|t| t.name == "INT_L" && t.bit_rows == 28 && t.bit_cols == 64),
        "{:?}",
        fabric
            .arch
            .tile_types
            .iter()
            .map(|t| &t.name)
            .collect::<Vec<_>>()
    );
}

#[test]
fn real_slices_become_real_bels() {
    let Some(root) = chipdb() else { return };
    let db = XrayDatabase::open(&DiskFiles, &root, DEVICE, &XrayOptions::new()).unwrap();
    let fabric = db
        .load(&DiskFiles, &XrayOptions::new().with_region(small_region()))
        .unwrap();
    let graph = fabric.arch.build_graph();
    let counts = graph.site_counts();
    eprintln!("sites: {counts:?}");
    for kind in ["lut", "ff"] {
        assert!(
            counts.iter().any(|(k, n)| k == kind && *n > 0),
            "no {kind} sites in {counts:?}"
        );
    }

    // A LUT bel carries its truth table as parameter bits, which is how
    // `INIT` reaches the bitstream with no Rust knowing what a LUT is.
    let clb = fabric
        .arch
        .tile_types
        .iter()
        .find(|t| t.name.starts_with("CLBL"))
        .expect("the region holds a CLB column");
    let lut = clb
        .bels
        .iter()
        .find(|b| b.kind == "lut")
        .expect("a CLB has LUTs");
    let init_bits = lut
        .config
        .iter()
        .filter(|entry| {
            matches!(entry, reticle::fpga::ConfigEntry::Param { name, .. } if name == "INIT")
        })
        .count();
    assert_eq!(init_bits, 64, "a 7-series LUT has a 64-bit INIT");

    // And the gap phase one could not close: which wire a bel pin
    // reaches. The pin *names* are UG474's and the wires are read off
    // `ppips_<type>.db`; `xray::sites` says which is which.
    let pins: Vec<(&str, &str)> = lut
        .pins
        .iter()
        .map(|(role, wire)| (role.as_str(), wire.name.as_str()))
        .collect();
    assert_eq!(pins.len(), 8, "six inputs and two outputs: {pins:?}");
    assert_eq!(pins[0].0, "i0");
    assert_eq!(pins[6].0, "o");
    assert_eq!(pins[7].0, "o5", "a `LUT6_2`'s second output");
    // Every one of them names a wire the tile type really declares, or
    // the graph would grow a dangling edge.
    for (_, wire) in &pins {
        assert!(clb.has_wire(wire), "{wire} is not a wire of {}", clb.name);
    }
    // An IO bel reaches the fabric and deliberately does not reach the
    // pad: a package ball is not a wire a router can get to.
    let iob = fabric
        .arch
        .tile_types
        .iter()
        .find(|t| t.name.ends_with("IOB33"))
        .expect("the region holds an IO column");
    let buffer = iob
        .bels
        .iter()
        .find(|b| b.kind == "io")
        .expect("an IO tile has buffers");
    assert!(buffer.pin("din").is_some() && buffer.pin("dout").is_some());
    assert!(buffer.pin("pad").is_none());
    // And the fabric holds every pad feature of the tile type by name, for
    // `configure_io` to give each buffer its own standard: the halves'
    // own and the pair's, which no bel holds. It used to carry one whole
    // standard on the bel under each primitive's name, which could not
    // say two standards in one design.
    let pads = fabric
        .io
        .features
        .get(&iob.name)
        .expect("an IO tile type has a pad table");
    for feature in [
        "IOB_Y0.PULLTYPE.NONE",
        "IOB_Y1.LVCMOS25_LVCMOS33_LVTTL.IN",
        "IOB_Y0.LVCMOS33_LVTTL.DRIVE.I12_I16",
        "IOB_Y0.LVDS_25.OUT",
    ] {
        assert!(
            pads.get(feature).is_some_and(|bits| !bits.is_empty()),
            "no bits for {feature}"
        );
    }
    // `PULLDOWN` is the field with every bit clear, and is kept anyway,
    // so asking for it is not mistaken for asking for nothing.
    assert_eq!(pads.get("IOB_Y0.PULLTYPE.PULLDOWN").map(Vec::len), Some(0));
}

#[test]
fn every_tile_frame_address_is_inside_the_part_layout() {
    let Some(root) = chipdb() else { return };
    let db = XrayDatabase::open(&DiskFiles, &root, DEVICE, &XrayOptions::new()).unwrap();
    let part = db.part(&DiskFiles).unwrap();
    let tiles = db.tiles(&DiskFiles).unwrap();
    let mut checked = 0usize;
    for tile in &tiles {
        for (_, bits) in &tile.bits {
            for frame in 0..bits.frames {
                let address = FrameAddress::from_u32(bits.baseaddr + frame);
                assert!(
                    part.layout.contains(address),
                    "tile {} wants {address}, which `part.json` does not describe",
                    tile.name
                );
                checked += 1;
            }
        }
    }
    eprintln!("{checked} tile frame address(es), all inside the part layout");
    assert!(checked > 100_000, "{checked}");
}

#[test]
fn the_container_matches_the_vivado_harness() {
    let Some(root) = chipdb() else { return };
    let Some(bytes) = harness(&root) else { return };
    let db = XrayDatabase::open(&DiskFiles, &root, DEVICE, &XrayOptions::new()).unwrap();
    let part = db.part(&DiskFiles).unwrap();

    // Reticle's own reader on Vivado's own output. If the CRC is wrong
    // this throws; it is the strongest single check available without a
    // cable.
    let theirs = xc7::read_bit(&bytes).unwrap();
    assert_eq!(theirs.header.part, "7a35tcpg236");
    assert_eq!(theirs.idcode, Some(IDCODE));
    assert_eq!(theirs.start_address, Some(FrameAddress::default()));
    assert_eq!(theirs.frame_count(), STREAM_FRAMES);
    assert_eq!(theirs.crc_checks.len(), 2);
    for (expected, computed) in &theirs.crc_checks {
        assert_eq!(expected, computed, "Vivado's CRC and ours disagree");
    }
    assert_eq!(
        theirs.commands,
        vec![
            Command::Null,
            Command::Rcrc,
            Command::Switch,
            Command::Wcfg,
            Command::Grestore,
            Command::Lfrm,
            Command::Start,
            Command::Desync,
        ]
    );

    // Now ours, with the same layout and an empty design.
    let data = xc7::FrameData::empty(part.layout.clone());
    let ours = xc7::write_bit(&BitHeader::new("empty", "7a35tcpg236"), &part, &data).unwrap();
    let mine = xc7::read_bit(&ours).unwrap();
    assert_eq!(mine.frame_count(), theirs.frame_count());
    assert_eq!(mine.idcode, theirs.idcode);
    assert_eq!(mine.commands, theirs.commands);
    assert_eq!(mine.start_address, theirs.start_address);

    // The packet sequences are the same shape, register for register,
    // once the frame payload is set aside.
    let shape = |packets: &[Packet]| -> Vec<(u32, usize)> {
        packets
            .iter()
            .filter_map(|p| match p {
                Packet::Write { register, words } => Some((*register, words.len())),
                _ => None,
            })
            .collect()
    };
    assert_eq!(shape(&mine.packets), shape(&theirs.packets));

    // Everything before the sync word is the same too.
    let sync = bytes
        .windows(4)
        .position(|w| w == xc7::SYNC_WORD.to_be_bytes())
        .unwrap();
    let ours_sync = ours
        .windows(4)
        .position(|w| w == xc7::SYNC_WORD.to_be_bytes())
        .unwrap();
    assert_eq!(&bytes[sync - 40..sync], &ours[ours_sync - 40..ours_sync]);

    // What differs, and it is only this: our frames are empty and
    // Vivado's are a design. Say so with a number rather than by
    // implication.
    let theirs_ones: u32 = theirs.frames.iter().map(|w| w.count_ones()).sum();
    eprintln!(
        "harness: {} frame word(s), {theirs_ones} bit(s) set; ours: 0 set",
        theirs.frames.len()
    );
    assert!(theirs_ones > 0);
    assert!(mine.frames.iter().all(|w| *w == 0));
    assert_eq!(Register::from_u32(2), Some(Register::Fdri));
}

#[test]
fn a_design_reaches_a_real_bitstream() {
    use reticle::fpga::bitstream::{Bitstream, BitstreamFormat};
    use reticle::fpga::{ConfigBit, arch::ConfigEntry};

    let Some(root) = chipdb() else { return };
    let db = XrayDatabase::open(&DiskFiles, &root, DEVICE, &XrayOptions::new()).unwrap();
    let fabric = db
        .load(&DiskFiles, &XrayOptions::new().with_region(small_region()))
        .unwrap();
    fabric.check_idcode(IDCODE).unwrap();

    // The smallest thing that proves the chain: put a LUT truth table
    // into a real `SLICEL`, through the ordinary tile bitmap the
    // architecture hands out, and follow it into the frames.
    let mut bitstream = Bitstream::empty(BitstreamFormat::from_arch(&fabric.arch));
    let (index, clb) = fabric
        .arch
        .tile_types
        .iter()
        .enumerate()
        .find(|(_, t)| t.name.starts_with("CLBL"))
        .expect("a CLB column in the region");
    let lut = clb.bels.iter().find(|b| b.kind == "lut").unwrap();
    // `INIT` bit 0, which is what a LUT holding a constant one sets.
    let init0 = lut
        .config
        .iter()
        .find_map(|entry| match entry {
            ConfigEntry::Param { name, index, at } if name == "INIT" && *index == 0 => Some(*at),
            _ => None,
        })
        .expect("a LUT has an INIT bit 0");
    let tile = (0..fabric.arch.height)
        .flat_map(|y| (0..fabric.arch.width).map(move |x| (x, y)))
        .find(|(x, y)| fabric.arch.tile_index_at(*x, *y) == Some(index))
        .expect("a tile of that type");
    bitstream.set(tile, init0).unwrap();
    assert_eq!(bitstream.ones(), 1);

    // That one tile bit becomes one frame bit, at a frame address this
    // part really has.
    let data = xc7::frames_from_bitstream(&fabric.part, &bitstream, &fabric.frames).unwrap();
    assert_eq!(data.ones(), 1);
    let used = data.used_frames();
    assert_eq!(used.len(), 1);
    assert!(fabric.part.layout.contains(used[0]));
    eprintln!("one LUT INIT bit lands in frame {}", used[0]);

    // And the frames become a `.bit` that reads back to the same frames.
    let header = BitHeader::new("lut_init;UserID=0XFFFFFFFF", "7a35tcpg236");
    let bytes = xc7::write_bit(&header, &fabric.part, &data).unwrap();
    let back = xc7::read_bit(&bytes).unwrap();
    assert_eq!(back.idcode, Some(IDCODE));
    assert_eq!(back.frames, data.with_ecc().words());
    assert_eq!(back.frame_count(), STREAM_FRAMES);
    for (expected, computed) in &back.crc_checks {
        assert_eq!(expected, computed);
    }
    // Deterministic: two runs, the same bytes.
    assert_eq!(xc7::write_bit(&header, &fabric.part, &data).unwrap(), bytes);
    // And the size is the part's, not the design's.
    assert!(
        bytes.len() > STREAM_FRAMES * WORDS_PER_FRAME * 4,
        "{}",
        bytes.len()
    );
    eprintln!("wrote a {} byte .bit for {DEVICE}", bytes.len());

    // A bit that no window claims is an error, not a silent drop.
    let mut stray = Bitstream::empty(BitstreamFormat::from_arch(&fabric.arch));
    if stray.set(tile, ConfigBit::new(0, 0)).is_ok() {
        assert!(
            xc7::frames_from_bitstream(&fabric.part, &stray, &reticle::fpga::FrameMap::new())
                .is_err()
        );
    }
}

/// The milestone design, all the way from Verilog to a `.bit`: two slide
/// switches through one LUT to one LED on a Basys 3.
///
/// # What this proves, and what it does not
///
/// It proves the chain runs: source text, synthesis, mapping onto this
/// part's own primitives, placement onto real sites read from
/// `tilegrid.json`, the LUT's truth table through the architecture's
/// `ConfigEntry::Param` entries into tile bits, those tile bits into
/// frames at addresses `part.json` describes, and those frames into a
/// UG470 container whose CRCs check.
///
/// It does **not** prove the design works. Nothing here has been sent
/// down a JTAG cable. What it adds to that is the comparison in
/// [`the_io_path_is_the_one_vivado_built`], which is a different
/// argument: not "this looks structurally right" but "Vivado's own
/// bitstream for this board sets these very features in these very
/// tiles".
#[test]
#[cfg(all(feature = "verilog", feature = "synth"))]
fn the_milestone_design_reaches_a_bit_file() {
    let Some(root) = chipdb() else { return };
    let Some(features) = milestone(&root) else {
        return;
    };
    eprintln!("{}", features.to_text());
    for (tile, feature) in &features.features {
        eprintln!("  {tile}.{feature}");
    }
    // Every bit this flow sets, it can name. That is not true of
    // Vivado's bitstream and it is the difference between the two that
    // matters; see `the_io_path_is_the_one_vivado_built`.
    assert_eq!(features.unexplained, 0, "a bit this flow set has no name");
    let has = |needle: &str| {
        features
            .features
            .iter()
            .any(|(t, f)| format!("{t}.{f}").contains(needle))
    };
    // The two switches and the LED, on the sites the package map names:
    // V17 is `IOB_X0Y11`, the lower half of `LIOB33_X0Y11`, which is the
    // half prjxray calls `IOB_Y1`.
    assert!(has("LIOB33_X0Y11.IOB_Y1.LVCMOS25_LVCMOS33_LVTTL.IN"), "sw0");
    assert!(has("LIOB33_X0Y11.IOB_Y0.LVCMOS25_LVCMOS33_LVTTL.IN"), "sw1");
    assert!(has("LIOB33_X0Y3.IOB_Y1.LVCMOS33_LVTTL.DRIVE"), "led");
    // The path through the IO logic, which is where a pad reaches the
    // interconnect.
    assert!(
        has("LIOI3_X0Y11.ILOGIC_Y1.ZINV_D"),
        "sw0 through the ilogic"
    );
    assert!(
        has("LIOI3_X0Y3.OLOGIC_Y1.OMUX.D1"),
        "led through the ologic"
    );
    // The interconnect ends of that path.
    assert!(
        has("INT_L_X0Y11.") && has(".LOGIC_OUTS_L18"),
        "sw0 into the fabric"
    );
    assert!(has("INT_L_X0Y3.IMUX_L34."), "the led out of the fabric");
    // And a lookup table with a truth table in it.
    assert!(
        features
            .features
            .iter()
            .any(|(_, f)| f.contains("LUT.INIT[")),
        "the lut"
    );
}

/// Runs the milestone design and gives back what its bitstream says, in
/// the database's own feature names.
///
/// `None` when the crate was published without `examples/`.
#[cfg(all(feature = "verilog", feature = "synth"))]
fn milestone(root: &str) -> Option<Decoded> {
    use reticle::diag::Diagnostics;
    use reticle::fpga::place::{PlaceOptions, place};
    use reticle::fpga::{Constraints, FpgaOptions, Netlist, bitstream, synthesize_for, target};
    use reticle::source::SourceMap;

    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/basys3");
    let (Ok(verilog), Ok(rcf)) = (
        std::fs::read_to_string(dir.join("sw_led.v")),
        std::fs::read_to_string(dir.join("sw_led.rcf")),
    ) else {
        eprintln!("skipped: `examples/` is not in the published crate");
        return None;
    };

    let mut map = SourceMap::new();
    let source = map.add("sw_led.v", &verilog).unwrap();
    let rcf_file = map.add("sw_led.rcf", &rcf).unwrap();
    let mut diags = Diagnostics::new();
    let ast = reticle::verilog::parse_source(
        &mut map,
        source,
        reticle::verilog::Dialect::SystemVerilog,
        &mut reticle::verilog::NoIncludes,
        &mut diags,
    );
    let mut design = reticle::verilog::elaborate_file(
        &ast,
        &reticle::verilog::ElabOptions::default(),
        &mut diags,
    )
    .unwrap();
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    let top = design.top.unwrap();

    let device = target(DEVICE).unwrap();
    assert_eq!(
        device.idcode,
        Some(IDCODE),
        "the device file states the IDCODE"
    );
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

    // The fabric around the pins the constraints name, which is how a
    // flow picks a region without a human choosing coordinates.
    let db = XrayDatabase::open(&DiskFiles, root, DEVICE, &XrayOptions::new()).unwrap();
    let pins: Vec<String> = constraints.pins.iter().map(|p| p.pin.clone()).collect();
    assert_eq!(pins.len(), 3);
    let region = db
        .region_for_pins(&DiskFiles, &pins, 12)
        .unwrap()
        .expect("V17, V16 and U16 are all sites of this package");
    let mut options = XrayOptions::new();
    options.region = Some(region);
    let fabric = db.load(&DiskFiles, &options).unwrap();

    // The refusal that matters: a database for another die never gets as
    // far as writing a file.
    fabric.check_idcode(IDCODE).unwrap();
    assert!(fabric.check_idcode(0x1234_5678).is_err());

    let graph = fabric.arch.build_graph();
    let netlist = Netlist::build(&design, top, device, &graph).unwrap();
    // Two input buffers, an output buffer and the LUT that does the work.
    assert_eq!(netlist.instances.len(), 4);
    let (placement, report) = place(
        &netlist,
        &fabric.arch,
        &graph,
        &constraints,
        &PlaceOptions::default(),
    )
    .unwrap();
    // Every constrained pin is held at the site the package map gives
    // it, which is the check that the pinmap really names architecture
    // sites and not `tilegrid.json`'s own site names.
    assert_eq!(report.fixed, 3, "the three pins are not held");
    for index in 0..netlist.instances.len() {
        assert!(
            placement.site_of(index).is_some(),
            "instance {index} unplaced"
        );
    }

    // And it routes. Three signals: a switch each into the lookup table
    // and the lookup table out to the LED.
    let (routing, routing_report) = reticle::fpga::route(
        &netlist,
        &graph,
        &placement,
        &reticle::fpga::RouteOptions::default(),
    )
    .unwrap();
    assert_eq!(netlist.signals.len(), 3);
    assert_eq!(routing.routed(), 3, "{}", routing.to_text(&netlist, &graph));
    assert!(
        routing.verify(&netlist, &graph, &placement).is_empty(),
        "{:?}",
        routing.verify(&netlist, &graph, &placement)
    );
    eprintln!("{}", routing_report.to_text());

    let mut tiles = bitstream::generate(
        &design,
        top,
        &fabric.arch,
        &graph,
        &netlist,
        &placement,
        &routing,
    )
    .unwrap();
    fabric
        .configure_io(&design, top, &graph, &netlist, &placement, &mut tiles)
        .unwrap();
    // The LUT's INIT for `a ^ b` over six inputs is half the table, and
    // every one of those bits came from the database; the rest is the
    // route and the three buffers.
    assert!(tiles.ones() > 32, "{}", tiles.to_summary());

    let frames = xc7::frames_from_bitstream(&fabric.part, &tiles, &fabric.frames).unwrap();
    assert_eq!(frames.ones(), tiles.ones());
    let used = frames.used_frames();
    assert!(!used.is_empty());
    for address in &used {
        assert!(fabric.part.layout.contains(*address));
    }
    eprintln!("the LUT lands in {} frame(s)", used.len());

    let header = BitHeader::new("sw_led;UserID=0XFFFFFFFF;Version=reticle", "7a35tcpg236");
    let bytes = xc7::write_bit(&header, &fabric.part, &frames).unwrap();
    let back = xc7::read_bit(&bytes).unwrap();
    assert_eq!(back.idcode, Some(IDCODE));
    assert_eq!(back.frame_count(), STREAM_FRAMES);
    assert_eq!(back.frames, frames.with_ecc().words());
    assert_eq!(back.start_address, Some(FrameAddress::default()));
    for (expected, computed) in &back.crc_checks {
        assert_eq!(expected, computed);
    }
    eprintln!(
        "sw_led: {} byte(s), {} frame(s), {} configuration bit(s) — \
         PLACED AND ROUTED, NEVER LOADED INTO A PART",
        bytes.len(),
        STREAM_FRAMES,
        frames.ones()
    );

    // And now the part that is worth anything: what does it actually
    // say, in the database's own vocabulary?
    Some(db.decode(&DiskFiles, &frames).unwrap())
}

/// Decodes the Vivado bitstream `prjxray-db` ships for this very board.
///
/// `artix7/harness/basys3/swbut/design.bit` is a real, working
/// 2 192 111-byte bitstream, made by Vivado 2017.2 for a
/// `7a35tcpg236`, and it wires the Basys 3's sixteen switches to its
/// sixteen LEDs. Two of those switches are `V17` and `V16` and one of
/// those LEDs is `U16` — the very three pins the milestone design uses.
/// Reading it back through the same decoder gives an oracle: not a
/// story about what a bitstream ought to contain, but what one that
/// works does contain.
fn vivado(root: &str) -> Option<Decoded> {
    let bytes = harness(root)?;
    let db = XrayDatabase::open(&DiskFiles, root, DEVICE, &XrayOptions::new()).unwrap();
    let part = db.part(&DiskFiles).unwrap();
    let bit = xc7::read_bit(&bytes).unwrap();
    // Every CRC in Vivado's own file checks against our calculation,
    // which is the phase-one invariant this leans on.
    for (expected, computed) in &bit.crc_checks {
        assert_eq!(expected, computed);
    }
    let frames = xc7::FrameData::from_stream(part.layout.clone(), bit.frames.clone()).unwrap();
    Some(db.decode(&DiskFiles, &frames).unwrap())
}

/// **The oracle.** What Reticle writes for the milestone's IO path,
/// against what Vivado wrote for the same three pins of the same board.
///
/// This is the strongest thing that can be said without a JTAG cable,
/// and it is not the same as "it works". It says: decode both
/// bitstreams into the database's own feature names, look at the tiles
/// the milestone's signals pass through, and the site configuration is
/// **identical** — the same IO standard features on the same halves of
/// the same IO blocks, the same input-logic and output-logic features
/// on the same halves of the same IO logic tiles. The routing differs,
/// because two routers chose two different legal paths across the same
/// interconnect; where it differs, the *ends* still agree, and the
/// assertions below say which is which.
#[test]
#[cfg(all(feature = "verilog", feature = "synth"))]
fn the_io_path_is_the_one_vivado_built() {
    let Some(root) = chipdb() else { return };
    let Some(theirs) = vivado(&root) else { return };
    let Some(ours) = milestone(&root) else { return };

    // ---- The IO blocks. Identical, feature for feature. ----
    //
    // `LIOB33_X0Y11` holds V17 and V16, and both designs drive both of
    // them as inputs, so the whole tile has to agree.
    assert_eq!(
        ours.at("LIOB33_X0Y11"),
        theirs.at("LIOB33_X0Y11"),
        "the two switches' input buffers"
    );
    // `LIOI3_X0Y11` is the input logic behind them, likewise both
    // halves in both designs.
    assert_eq!(
        ours.at("LIOI3_X0Y11"),
        theirs.at("LIOI3_X0Y11"),
        "the two switches' input logic"
    );
    // `LIOB33_X0Y3` holds U16 (LED 0) and U15 (LED 5). The harness
    // drives both; the milestone drives only LED 0, so ours is the
    // half of theirs that belongs to `IOB_Y1`, which is `IOB_X0Y3`,
    // which is U16.
    let theirs_led: Vec<&str> = theirs
        .at("LIOB33_X0Y3")
        .into_iter()
        .filter(|f| f.starts_with("IOB_Y1."))
        .collect();
    assert_eq!(ours.at("LIOB33_X0Y3"), theirs_led, "LED 0's output buffer");
    let theirs_ologic: Vec<&str> = theirs
        .at("LIOI3_X0Y3")
        .into_iter()
        .filter(|f| f.starts_with("OLOGIC_Y1."))
        .collect();
    assert_eq!(ours.at("LIOI3_X0Y3"), theirs_ologic, "LED 0's output logic");
    // And it is not vacuous: these are real features with real bits.
    assert_eq!(ours.at("LIOI3_X0Y3").len(), 3);
    assert_eq!(ours.at("LIOB33_X0Y3").len(), 3);

    // ---- The interconnect. A different legal route, same ends. ----
    //
    // A pad reaches the fabric on `LOGIC_OUTS_L18` of its own
    // interconnect row, and leaves it on `IMUX_L34`; which long line
    // carries it from there is the router's business and the two
    // routers disagree. So the *source* of the first pip and the
    // *destination* of the last are what must match, not the pip.
    let source_at = |features: &Decoded, tile: &str| -> Vec<String> {
        features
            .at(tile)
            .iter()
            .filter_map(|f| f.split_once('.').map(|(_, from)| from.to_owned()))
            .filter(|from| from.starts_with("LOGIC_OUTS"))
            .collect()
    };
    assert_eq!(
        source_at(&ours, "INT_L_X0Y11"),
        source_at(&theirs, "INT_L_X0Y11"),
        "V17 leaves the input logic on the same wire in both"
    );
    assert_eq!(source_at(&ours, "INT_L_X0Y11"), vec!["LOGIC_OUTS_L18"]);

    let dest_at = |features: &Decoded, tile: &str| -> Vec<String> {
        features
            .at(tile)
            .iter()
            .filter_map(|f| f.split_once('.').map(|(to, _)| to.to_owned()))
            .filter(|to| to.starts_with("IMUX"))
            .collect()
    };
    assert_eq!(
        dest_at(&ours, "INT_L_X0Y3"),
        dest_at(&theirs, "INT_L_X0Y3"),
        "U16 enters the output logic on the same wire in both"
    );
    assert_eq!(dest_at(&ours, "INT_L_X0Y3"), vec!["IMUX_L34"]);

    // Where they do differ, say so out loud rather than hiding it.
    for tile in ["INT_L_X0Y11", "INT_L_X0Y3"] {
        eprintln!("{tile}:");
        eprintln!("  vivado:  {:?}", theirs.at(tile));
        eprintln!("  reticle: {:?}", ours.at(tile));
    }

    // ---- And the size of what this comparison does not cover. ----
    //
    // Every bit Reticle sets has a name, and now so does every one of Vivado's.
    // This used to assert that Vivado's had unexplained bits, "which would be a
    // surprise" otherwise, and read them as what a real configuration needs
    // that the database does not name. **They were all the frames' ECC**: 1,302
    // bits here. Reticle's image has no ECC yet at this point, as `write_bit`
    // fills it in, so each of its used frames is a finding.
    eprintln!("reticle: {}", ours.to_text());
    eprintln!("vivado:  {}", theirs.to_text());
    assert_eq!(ours.unexplained, 0);
    assert_eq!(theirs.unexplained, 0, "{}", theirs.to_text());
    assert_eq!(theirs.ecc_faults, vec![], "{}", theirs.to_text());
    assert!(theirs.ecc_bits > 1000, "{}", theirs.to_text());
}

/// The two orientations this loader had to measure rather than assume,
/// re-derived from the database so the tables in `xray::sites` cannot
/// drift away from it.
///
/// 1. Which half of an IO tile prjxray's `_Y0` means. The harness
///    designs say: `design.json`'s `required_features` names the tiles
///    and `design.txt` names the pins, and every tile that configures
///    exactly one half agrees that `_Y0` is the *higher* site `Y`.
///    Here that is checked from the bitstream instead, on the one tile
///    of the Basys 3 harness that holds one input and one output.
/// 2. Which tile wires belong to which slice of a `CLBLL`. The
///    `ppips` files say: the interconnect index a slice pin uses is the
///    same in a `CLBLM`, where the site types settle which slice is
///    which.
#[test]
fn the_orientations_the_site_tables_assume_are_the_databases() {
    let Some(root) = chipdb() else { return };
    let Some(theirs) = vivado(&root) else { return };

    // `LIOB33_X0Y111` holds A18 (LED 16, an output, `IOB_X0Y111`) and
    // B18 (switch 16, an input, `IOB_X0Y112`). `IOB_X0Y112` is the
    // higher site Y, so if `_Y0` is the higher half then `IOB_Y0` is
    // the input and `IOB_Y1` the output.
    let tile = theirs.at("LIOB33_X0Y111");
    assert!(
        tile.iter()
            .any(|f| f.starts_with("IOB_Y0.") && f.ends_with(".IN")),
        "IOB_Y0 should be the input half: {tile:?}"
    );
    assert!(
        tile.iter()
            .any(|f| f.starts_with("IOB_Y1.") && f.contains(".DRIVE.")),
        "IOB_Y1 should be the output half: {tile:?}"
    );
    let ioi = theirs.at("LIOI3_X0Y111");
    assert!(ioi.contains(&"ILOGIC_Y0.ZINV_D"), "{ioi:?}");
    assert!(ioi.contains(&"OLOGIC_Y1.OMUX.D1"), "{ioi:?}");

    // And the slice wires, from `ppips_*.db` directly.
    let read = |name: &str| {
        std::fs::read_to_string(format!("{root}/artix7/ppips_{name}.db")).unwrap_or_default()
    };
    let feeds = |text: &str, wire: &str| -> Option<String> {
        text.lines()
            .filter_map(|l| {
                let mut w = l.split_whitespace();
                let full = w.next()?;
                let mut parts = full.split('.');
                let _ = parts.next()?;
                let to = parts.next()?;
                let from = parts.next()?;
                (to == wire).then(|| from.to_owned())
            })
            .next()
    };
    let clbll = read("clbll_l");
    let clblm = read("clblm_l");
    if clbll.is_empty() || clblm.is_empty() {
        eprintln!("skipped: the checkout has no `ppips_clb*.db`");
        return;
    }
    // In a `CLBLM` the `M` wires are the `SLICEM`'s, and the `SLICEM`
    // is the tile's X-index-0 site. Whatever interconnect index feeds
    // its `A1` must feed the X-index-0 slice of a `CLBLL` too.
    let m = feeds(&clblm, "CLBLM_M_A1").expect("CLBLM_M_A1");
    let ll = feeds(&clbll, "CLBLL_LL_A1").expect("CLBLL_LL_A1");
    assert_eq!(
        m.trim_start_matches("CLBLM"),
        ll.trim_start_matches("CLBLL"),
        "`CLBLL_LL` is the X-index-0 slice because it shares the \
         interconnect index of a CLBLM's SLICEM"
    );
    let l_m = feeds(&clblm, "CLBLM_L_A1").expect("CLBLM_L_A1");
    let l_l = feeds(&clbll, "CLBLL_L_A1").expect("CLBLL_L_A1");
    assert_eq!(
        l_m.trim_start_matches("CLBLM"),
        l_l.trim_start_matches("CLBLL")
    );
    assert_ne!(m, l_m);
}

/// What a routing graph of a real fabric costs, measured rather than
/// estimated.
///
/// Phase one found the blocker: every pip owned a `Vec<ConfigBit>`, and
/// on a fabric where one `INT_L` has 3636 pips and the die has 5650 of
/// them that is thousands of identical copies of each pattern. The
/// patterns are interned now, and this says by how much: the whole
/// region's pips share a few thousand distinct patterns between them,
/// and a pip itself is a fixed twenty bytes.
///
/// It is a ratio test, not a wall-clock one. The absolute number depends
/// on the machine; what must hold is that growing the region grows the
/// graph roughly in proportion to its pips and that the pattern table
/// does *not* grow with it, because a pattern belongs to a tile type.
#[test]
fn a_real_fabrics_graph_is_measured_and_the_bits_are_shared() {
    let Some(root) = chipdb() else { return };
    let db = XrayDatabase::open(&DiskFiles, &root, DEVICE, &XrayOptions::new()).unwrap();

    let mut measured = Vec::new();
    for region in [small_region(), GridRegion::new(0, 60, 40, 150)] {
        let fabric = db
            .load(&DiskFiles, &XrayOptions::new().with_region(region))
            .unwrap();
        let graph = fabric.arch.build_graph();
        let bytes = graph.heap_bytes();
        eprintln!(
            "{} tile(s): {} node(s), {} pip(s), {} distinct bit pattern(s), \
             {} MiB, {} byte(s) per pip",
            fabric.stats.tiles_loaded,
            graph.nodes.len(),
            graph.pips.len(),
            graph.bit_patterns(),
            bytes / (1024 * 1024),
            bytes / graph.pips.len().max(1)
        );
        measured.push((graph.pips.len(), graph.bit_patterns(), bytes));
    }

    let (small_pips, small_patterns, small_bytes) = measured[0];
    let (big_pips, big_patterns, big_bytes) = measured[1];
    assert!(big_pips > small_pips * 2, "the second region is not bigger");

    // The interned table is per tile *type*, so a region several times
    // the size shares almost exactly the same patterns.
    assert!(
        big_patterns < small_patterns * 2,
        "the bit patterns grew with the region: {small_patterns} then {big_patterns}"
    );

    // And the graph grows with its pips rather than faster: doubling the
    // pips must not more than double the bytes per pip.
    let small_per_pip = small_bytes as f64 / small_pips as f64;
    let big_per_pip = big_bytes as f64 / big_pips as f64;
    assert!(
        big_per_pip < small_per_pip * 2.0,
        "cost per pip grew from {small_per_pip:.0} to {big_per_pip:.0} bytes"
    );
    // A pip itself is twenty bytes; the rest is nodes, their names and
    // the two adjacency lists. If this ever exceeds a few hundred bytes
    // a pip, something has started allocating per pip again.
    assert!(big_per_pip < 400.0, "{big_per_pip:.0} bytes per pip");
}

// ---------------------------------------------------------------------------
// A clocked design: `examples/basys3/blink.v`
// ---------------------------------------------------------------------------

/// What one run of the blink design through the whole flow produced.
#[cfg(all(feature = "verilog", feature = "synth"))]
struct Blink {
    /// Its bitstream, back in the database's own feature names.
    features: Decoded,
    /// How many signals routed, and how many there were.
    signals: (usize, usize),
    /// Pins the fabric gives no wire, which should be the two pads and
    /// nothing else.
    off_fabric: Vec<String>,
    /// How many flip-flops the clock net reaches.
    clock_sinks: usize,
    /// Rebuffer enable bits the column pass added.
    clock_bits: usize,
}

/// Runs `examples/basys3/blink.v` exactly as `reticle fpga --bitstream`
/// does, and gives back what came out.
///
/// The one thing this repeats from the CLI rather than sharing with it is
/// the choice of region: the pins, grown to reach the nearest `BUFGCTRL`,
/// because a global buffer sits in a column in the middle of the die and
/// a clock that cannot reach it cannot be routed.
///
/// `None` when the crate was published without `examples/`.
#[cfg(all(feature = "verilog", feature = "synth"))]
fn blink(root: &str) -> Option<Blink> {
    use reticle::diag::Diagnostics;
    use reticle::fpga::place::{PlaceOptions, place};
    use reticle::fpga::{
        Constraints, FpgaOptions, Netlist, RouteOptions, bitstream, route, synthesize_for, target,
    };
    use reticle::source::SourceMap;

    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/basys3");
    let (Ok(verilog), Ok(rcf)) = (
        std::fs::read_to_string(dir.join("blink.v")),
        std::fs::read_to_string(dir.join("blink.rcf")),
    ) else {
        eprintln!("skipped: `examples/` is not in the published crate");
        return None;
    };

    let mut map = SourceMap::new();
    let source = map.add("blink.v", &verilog).unwrap();
    let rcf_file = map.add("blink.rcf", &rcf).unwrap();
    let mut diags = Diagnostics::new();
    let ast = reticle::verilog::parse_source(
        &mut map,
        source,
        reticle::verilog::Dialect::SystemVerilog,
        &mut reticle::verilog::NoIncludes,
        &mut diags,
    );
    let mut design = reticle::verilog::elaborate_file(
        &ast,
        &reticle::verilog::ElabOptions::default(),
        &mut diags,
    )
    .unwrap();
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    let top = design.top.unwrap();
    let device = target(DEVICE).unwrap();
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

    let db = XrayDatabase::open(&DiskFiles, root, DEVICE, &XrayOptions::new()).unwrap();
    let pins: Vec<String> = constraints.pins.iter().map(|p| p.pin.clone()).collect();
    let region = db
        .region_for_pins(&DiskFiles, &pins, 12)
        .unwrap()
        .expect("W5 and U16 are both sites of this package");
    let region = db
        .region_with_site_type(&DiskFiles, region, "BUFGCTRL")
        .unwrap()
        .expect("the die has a global clock column");
    let mut options = XrayOptions::new();
    options.region = Some(region);
    let fabric = db.load(&DiskFiles, &options).unwrap();
    fabric.check_idcode(IDCODE).unwrap();
    eprint!("{}", fabric.stats.to_text());

    let graph = fabric.arch.build_graph();
    let netlist = Netlist::build(&design, top, device, &graph).unwrap();
    let (placement, report) = place(
        &netlist,
        &fabric.arch,
        &graph,
        &constraints,
        &PlaceOptions::default(),
    )
    .unwrap();
    assert_eq!(report.fixed, 2, "the clock pin and the LED are not held");
    for index in 0..netlist.instances.len() {
        assert!(
            placement.site_of(index).is_some(),
            "instance {index} unplaced"
        );
    }

    let (routing, routing_report) = route(&netlist, &graph, &placement, &RouteOptions::default())
        .expect("the clocked design does not route");
    eprintln!("{}", routing_report.to_text());
    assert!(
        routing.verify(&netlist, &graph, &placement).is_empty(),
        "{:?}",
        routing.verify(&netlist, &graph, &placement)
    );

    // The clock net: the one driven by the global buffer's output.
    let mut clock_sinks = 0;
    for (index, signal) in netlist.signals.iter().enumerate() {
        let Some(driver) = signal.driver else {
            continue;
        };
        if netlist.instances[netlist.pins[driver].instance].primitive != "BUFG" {
            continue;
        }
        clock_sinks = signal.sinks.len();
        assert!(
            routing.route(index).is_some(),
            "the global buffer's output is not routed"
        );
    }

    let mut tiles = bitstream::generate(
        &design,
        top,
        &fabric.arch,
        &graph,
        &netlist,
        &placement,
        &routing,
    )
    .unwrap();
    fabric
        .configure_io(&design, top, &graph, &netlist, &placement, &mut tiles)
        .unwrap();
    let clock_bits = fabric
        .enable_global_clocks(&graph, &routing, &mut tiles)
        .unwrap();
    let beyond = fabric
        .clock_rule_bits(&graph, &routing, &mut tiles)
        .unwrap();
    let mut frames = xc7::frames_from_bitstream(&fabric.part, &tiles, &fabric.frames).unwrap();
    fabric.set_beyond_region(&mut frames, &beyond).unwrap();
    let header = BitHeader::new("blink;UserID=0XFFFFFFFF;Version=reticle", "7a35tcpg236");
    let bytes = xc7::write_bit(&header, &fabric.part, &frames).unwrap();
    let back = xc7::read_bit(&bytes).unwrap();
    assert_eq!(back.idcode, Some(IDCODE));
    assert_eq!(back.frame_count(), STREAM_FRAMES);
    for (expected, computed) in &back.crc_checks {
        assert_eq!(expected, computed);
    }

    Some(Blink {
        features: db.decode(&DiskFiles, &frames).unwrap(),
        signals: (routing.routed(), netlist.signals.len()),
        off_fabric: netlist.off_fabric.clone(),
        clock_sinks,
        clock_bits,
    })
}

/// **The clocked milestone.** A clock from a pad, through a `BUFG`, down
/// the global clock column and out along a leaf network to twenty-six
/// flip-flops — and every feature of that path against the ones Vivado
/// set for the same pin of the same board.
///
/// The Basys 3 harness bitstream drives its own clock from the same pin,
/// `W5`, so the comparison is exact for as long as the two designs want
/// the same thing. Where they part company they part for a reason the
/// assertions name: the harness's loads are in the die's **top** clock
/// region and blink's are in the **bottom** one, so the same four
/// features land in `CLK_HROW_BOT_R_X60Y26` here and in
/// `CLK_HROW_TOP_R_X60Y130` there, and the clock leaves the column
/// through the rebuffer below the buffer rather than the one above it.
#[test]
#[cfg(all(feature = "verilog", feature = "synth"))]
fn the_clock_path_is_the_one_vivado_built() {
    let Some(root) = chipdb() else { return };
    let Some(theirs) = vivado(&root) else { return };
    let Some(ours) = blink(&root) else { return };

    // ---- It routes, all of it. ----
    let (routed, signals) = ours.signals;
    assert_eq!(routed, signals, "{routed} of {signals} signal(s) routed");
    assert!(signals > 60, "only {signals} signal(s): too small to be it");
    assert_eq!(ours.clock_sinks, 26, "the clock reaches 26 flip-flops");
    // The only pins the fabric has no wire for are the two package pads,
    // which are balls and not wires. Anything else means a primitive
    // whose pins this loader cannot name, which is how a carry chain
    // looks.
    assert_eq!(ours.off_fabric.len(), 2, "{:?}", ours.off_fabric);
    assert_eq!(ours.features.unexplained, 0);

    // ---- The clock pin. Identical, feature for feature. ----
    //
    // `W5` is `IOB_X1Y26`, the `IOB_Y0` half of `RIOB33_X43Y25`, and it
    // is the harness's clock pin too.
    for tile in ["RIOB33_X43Y25", "RIOI3_X43Y25"] {
        assert_eq!(
            ours.features.at(tile),
            theirs.at(tile),
            "the clock pin's {tile}"
        );
    }
    assert_eq!(ours.features.at("RIOI3_X43Y25"), vec!["ILOGIC_Y0.ZINV_D"]);
    assert_eq!(ours.features.at("RIOB33_X43Y25").len(), 3);

    // ---- The clock-capable input's way into the clock backbone. ----
    assert_eq!(
        ours.features.at("HCLK_CMT_L_X106Y26"),
        theirs.at("HCLK_CMT_L_X106Y26"),
        "the pad's hop into the clock backbone"
    );

    // ---- The global buffer. Identical, all six features. ----
    assert_eq!(
        ours.features.at("CLK_BUFG_BOT_R_X60Y48"),
        theirs.at("CLK_BUFG_BOT_R_X60Y48"),
        "the BUFGCTRL, its input mux and its output"
    );
    assert_eq!(ours.features.at("CLK_BUFG_BOT_R_X60Y48").len(), 6);

    // ---- The clock row. Same features, other clock region. ----
    //
    // Two of the six features are on the row the pad arrives at, which
    // both designs share; the other four are on the row the loads hang
    // off, and the two designs use different rows.
    let mine = ours.features.at("CLK_HROW_BOT_R_X60Y26");
    for feature in theirs.at("CLK_HROW_BOT_R_X60Y26") {
        assert!(mine.contains(&feature), "{feature} missing from {mine:?}");
    }
    for feature in theirs.at("CLK_HROW_TOP_R_X60Y130") {
        assert!(
            mine.contains(&feature),
            "{feature}, which vivado put in the top row, is missing from the bottom row: {mine:?}"
        );
    }
    // And that is the whole tile: the same six, no more.
    assert_eq!(mine.len(), 6, "{mine:?}");

    // ---- The rebuffers. A mirror image, for a route that goes down. ----
    //
    // The harness drives its clock up the column and takes the
    // `TOP` <- `BOT` pip; blink drives it down and takes the other one.
    // Both enables are on at the rebuffer the track crosses.
    let rebuf = ours.features.at("CLK_BUFG_REBUF_X60Y38");
    assert!(rebuf.contains(&"GCLK0_ENABLE_ABOVE"), "{rebuf:?}");
    assert!(rebuf.contains(&"GCLK0_ENABLE_BELOW"), "{rebuf:?}");
    assert!(
        rebuf.contains(&"CLK_BUFG_REBUF_R_CK_GCLK0_BOT.CLK_BUFG_REBUF_R_CK_GCLK0_TOP"),
        "blink's clock goes down the column: {rebuf:?}"
    );
    assert!(
        theirs
            .at("CLK_BUFG_REBUF_X60Y65")
            .contains(&"CLK_BUFG_REBUF_R_CK_GCLK0_TOP.CLK_BUFG_REBUF_R_CK_GCLK0_BOT"),
        "the harness's clock goes up it"
    );
    // Vivado's rule for the segments' ends (`xray::clock_rules`): the track
    // runs from the buffer at `Y48` down to the row at `Y26`, so its live
    // segments are `Y38`..`Y65` and `Y13`..`Y38`, and the far ends get one
    // enable each, whether or not the region loaded their tiles.
    assert_eq!(
        ours.features.at("CLK_BUFG_REBUF_X60Y65"),
        vec!["GCLK0_ENABLE_ABOVE"]
    );
    assert_eq!(
        ours.features.at("CLK_BUFG_REBUF_X60Y13"),
        vec!["GCLK0_ENABLE_BELOW"]
    );
    assert!(ours.clock_bits >= 1, "{} enable bit(s)", ours.clock_bits);

    // ---- And the leaves, which are a shape rather than an equality. ----
    //
    // A leaf network taps the horizontal clock in whichever `HCLK_*` tile
    // sits beside the interconnect column it has to feed, so the tiles
    // differ between the two designs by construction. What must match is
    // that each tap costs the buffer enable and drives a `HCLK_LEAF_*`
    // wire, and that the interconnect takes the clock off a `GCLK_*`.
    let leaves: Vec<&(String, String)> = ours
        .features
        .features
        .iter()
        .filter(|(tile, _)| tile.starts_with("HCLK_R_") || tile.starts_with("HCLK_L_"))
        .collect();
    assert!(!leaves.is_empty(), "the clock reaches no leaf network");
    for (tile, feature) in &leaves {
        assert!(
            feature == "ENABLE_BUFFER.HCLK_CK_BUFHCLK0" || feature.starts_with("HCLK_LEAF_CLK_B_"),
            "{tile}.{feature}"
        );
    }
    let into_logic = ours
        .features
        .features
        .iter()
        .filter(|(tile, feature)| tile.starts_with("INT_") && feature.contains("GCLK"))
        .count();
    assert!(
        into_logic >= 4,
        "{into_logic} clock pip(s) into logic tiles"
    );

    // Print both sides of the whole path, so a reader can see what the
    // assertions above are about.
    eprintln!("the clock path, vivado then reticle:");
    for tile in [
        "RIOB33_X43Y25",
        "RIOI3_X43Y25",
        "HCLK_CMT_L_X106Y26",
        "CLK_HROW_BOT_R_X60Y26",
        "CLK_HROW_TOP_R_X60Y130",
        "CLK_BUFG_BOT_R_X60Y48",
        "CLK_BUFG_REBUF_X60Y13",
        "CLK_BUFG_REBUF_X60Y38",
        "CLK_BUFG_REBUF_X60Y65",
    ] {
        eprintln!("  {tile}");
        eprintln!("    vivado:  {:?}", theirs.at(tile));
        eprintln!("    reticle: {:?}", ours.features.at(tile));
    }
    eprintln!("reticle: {}", ours.features.to_text());
}

/// Which rebuffer enable belongs to which end of a cut global clock
/// track, re-derived from the four Vivado designs in `artix7/harness/`
/// rather than trusted to the comment in `xray::sites`.
///
/// Each of those designs drives one clock from the middle of the column
/// up to the row at `Y130`, and each sets exactly the same eleven
/// `CLK_BUFG_REBUF` features. A live segment of the track runs from one
/// rebuffer's `TOP` wire to the next one's `BOT` wire, and the eleven are
/// exactly "both ends of every live segment" — provided `TOP` pairs with
/// `ENABLE_BELOW`. The other pairing explains none of the four, which is
/// what this asserts: under it, the rebuffer at the bottom of the live
/// run would carry `ENABLE_ABOVE` and it carries `ENABLE_BELOW`.
#[test]
fn the_rebuffer_enables_pair_with_the_ends_vivado_marks() {
    let Some(root) = chipdb() else { return };
    let mut checked = 0;
    for design in [
        "basys3/swbut",
        "arty-a7/swbut",
        "arty-a7/pmod",
        "arty-a7/uart",
    ] {
        let path = format!("{root}/artix7/harness/{design}/design.json");
        let Ok(text) = std::fs::read_to_string(&path) else {
            eprintln!("skipped: the checkout has no `{path}`");
            continue;
        };
        // Every `CLK_BUFG_REBUF` feature the design occupies, as
        // (tile, feature).
        let mut features: Vec<(String, String)> = Vec::new();
        for quoted in text.split('"') {
            let Some(rest) = quoted.strip_prefix("CLK_BUFG_REBUF_X") else {
                continue;
            };
            // `design.json` spells a pip's feature with dots and a bare
            // wire with a slash; only the features carry bits.
            let Some((tile, feature)) = rest.split_once('.') else {
                continue;
            };
            features.push((format!("CLK_BUFG_REBUF_X{tile}"), feature.to_owned()));
        }
        if features.is_empty() {
            continue;
        }
        checked += 1;

        // The track, from the one pip's own name.
        let track = features
            .iter()
            .find_map(|(_, f)| f.split("_CK_GCLK").nth(1))
            .and_then(|tail| tail.split('_').next())
            .expect("a rebuffer pip names its track")
            .to_owned();

        // The rebuffers, bottom to top, and which enables each carries.
        let mut rows: Vec<u32> = features
            .iter()
            .filter_map(|(tile, _)| tile.rsplit_once('Y')?.1.parse().ok())
            .collect();
        rows.sort_unstable();
        rows.dedup();
        assert_eq!(rows.len(), 5, "{design}: {rows:?}");
        let has = |row: u32, end: &str| -> bool {
            features.iter().any(|(t, f)| {
                t.ends_with(&format!("Y{row}")) && *f == format!("GCLK{track}_ENABLE_{end}")
            })
        };
        // The bottom of the live run carries `BELOW` and not `ABOVE`: its
        // live wire is the `TOP` one, the segment towards the buffer. The
        // top of the run is the mirror image. Between them, both.
        let (bottom, top) = (rows[0], rows[rows.len() - 1]);
        assert!(has(bottom, "BELOW"), "{design}: Y{bottom} ENABLE_BELOW");
        assert!(!has(bottom, "ABOVE"), "{design}: Y{bottom} ENABLE_ABOVE");
        assert!(has(top, "ABOVE"), "{design}: Y{top} ENABLE_ABOVE");
        assert!(!has(top, "BELOW"), "{design}: Y{top} ENABLE_BELOW");
        for row in &rows[1..rows.len() - 1] {
            assert!(has(*row, "ABOVE") && has(*row, "BELOW"), "{design}: Y{row}");
        }
        // And the eleven features are all of them: eight enables and the
        // three `TOP` <- `BOT` pips of a clock driven upwards.
        assert_eq!(features.len(), 11, "{design}: {features:?}");
        let ups = features
            .iter()
            .filter(|(_, f)| f.ends_with(&format!("_CK_GCLK{track}_BOT")))
            .count();
        assert_eq!(ups, rows.len() - 2, "{design}: upward pips");
        eprintln!("{design}: GCLK{track} over rebuffers {rows:?}, 11 features, consistent");
    }
    if checked == 0 {
        eprintln!("skipped: the checkout has no `artix7/harness/*/design.json`");
    }
}

/// `examples/basys3/blink.v` spells its increment out as a toggle chain
/// rather than writing `count + 1`, because when it was written a `+`
/// mapped onto a `CARRY4` chain this flow could not route. It can now
/// (`tests/fpga_xray_carry.rs`), and `blink.v` is kept as the design that
/// was watched working, so its claim is still worth proving. The
/// design's comment says the two are the same thing; this proves it,
/// over all 2^26 values, with Reticle's own equivalence checker.
///
/// **This test needs no chip database.** It is here rather than in
/// `tests/fpga_carry.rs` because what it guards is a claim in the blink
/// design, and the design is the subject of the test above.
#[test]
#[cfg(all(feature = "verilog", feature = "formal"))]
fn the_blink_designs_toggle_chain_is_an_increment() {
    use reticle::diag::Diagnostics;
    use reticle::formal::{EquivOptions, EquivOutcome, InitMode, check_equivalent};
    use reticle::source::SourceMap;

    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/basys3/blink.v");
    let Ok(design_text) = std::fs::read_to_string(&path) else {
        eprintln!("skipped: `examples/` is not in the published crate");
        return;
    };
    // The obvious way to write the same counter, which is what the
    // example would say if a carry chain routed.
    let reference = "
module blink_ref (
    input  wire clk,
    output wire led
);
    reg [25:0] count = 26'd0;
    always @(posedge clk) count <= count + 26'd1;
    assign led = count[25];
endmodule
";
    let both = format!("{design_text}\n{reference}");

    let mut map = SourceMap::new();
    let source = map.add("blink_and_reference.v", &both).unwrap();
    let mut diags = Diagnostics::new();
    let ast = reticle::verilog::parse_source(
        &mut map,
        source,
        reticle::verilog::Dialect::SystemVerilog,
        &mut reticle::verilog::NoIncludes,
        &mut diags,
    );
    let mut design = reticle::verilog::elaborate_file(
        &ast,
        &reticle::verilog::ElabOptions::default(),
        &mut diags,
    )
    .unwrap();
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    // The formal engines read cells, not processes, so both modules go
    // through synthesis first. That makes this a statement about what the
    // flow builds rather than only about what the source says.
    reticle::synth::run(
        &mut design,
        &reticle::synth::SynthOptions::default(),
        &mut diags,
    );
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    let find = |name: &str| {
        design
            .modules
            .iter()
            .find(|(_, m)| m.name.as_str() == name)
            .map(|(id, _)| id)
            .unwrap_or_else(|| panic!("no module `{name}`"))
    };

    let options = EquivOptions {
        init: InitMode::Zero,
        ..EquivOptions::default()
    };
    let report = check_equivalent(&design, find("blink"), find("blink_ref"), &options);
    eprintln!("{}", report.diags.render(&map));
    assert!(
        matches!(report.outcome, EquivOutcome::Equivalent { .. }),
        "the toggle chain is not `count + 1`: {:?}",
        report.outcome
    );
}

/// **The oracle for the single-IOB tiles at the ends of a bank.** What
/// Vivado wrote in every `*_SING` tile the four reference designs touch,
/// read back in full and compared with what those designs say they
/// needed.
///
/// # Why this test is the whole argument
///
/// prjxray ships no `segbits_liob33_sing.db` and no `_lioi3_sing`,
/// `_riob33_sing` or `_rioi3_sing` either, so until now this flow had
/// nothing to say about the top and bottom ball of every IO bank — it
/// set no bits there and refused the pin. What it has instead is the
/// `alias` member `tilegrid.json` puts on those tiles' bit windows,
/// which names the two-IOB type whose `segbits` do describe them and
/// the word offset to read them at (`xray::TileAlias`).
///
/// A structural argument from `tilegrid.json` would be a reading. This
/// is a measurement: three of the designs under `artix7/harness/` drive
/// a ball in such a tile, between them covering **both edges of the
/// die, both halves and both directions** —
///
/// | design | tiles | half | direction |
/// |---|---|---|---|
/// | `basys3/swbut` | `LIOB33_SING_X0Y0`, `LIOI3_SING_X0Y0` | `_Y0` | output (U14, LD6) |
/// | `arty-a7/swbut` | `RIOB33_SING_X43Y50`, `RIOI3_SING_X43Y50` | `_Y0` | output |
/// | `arty-a7/pmod` | `LIOB33_SING_X0Y99`, `LIOI3_SING_X0Y99` | `_Y1` | input |
///
/// — and for each one this decodes Vivado's own `design.bit` through the
/// alias and asserts the features that come out are **exactly** the ones
/// that design's `design.json` says it needed there, no more and no
/// fewer. A wrong word offset, the wrong half, or a sign slip on the
/// shift all move bits out of the window and lose features, and this
/// would see it.
///
/// What it does not establish: that the two `_SING` tiles no harness
/// touches — a bottom-half input and a top-half output — are right. Both
/// follow from the same shift, and the shift is now measured four ways,
/// but neither has been seen. Nor does it say anything about silicon;
/// `examples/basys3/io_exercise.v` is the design built to ask a person.
///
/// A feature whose `segbits` line has no bit that must be **one** can
/// never be decoded — it would match an empty bitstream everywhere — so
/// those are dropped from the expectation here rather than quietly
/// tolerated, and the test says how many it dropped.
#[test]
fn every_single_io_tile_vivado_drove_decodes_to_exactly_what_it_needed() {
    let Some(root) = chipdb() else { return };
    let mut checked = 0;
    for design in [
        "basys3/swbut",
        "arty-a7/swbut",
        "arty-a7/pmod",
        "arty-a7/uart",
    ] {
        let path = format!("{root}/artix7/harness/{design}/design.json");
        let Ok(text) = std::fs::read_to_string(&path) else {
            eprintln!("skipped: the checkout has no `{path}`");
            continue;
        };
        // Every `*_SING` feature the design occupies, as (tile, feature).
        let mut wanted: Vec<(String, String)> = Vec::new();
        for quoted in text.split('"') {
            if !quoted.contains("_SING_X") {
                continue;
            }
            let Some((tile, feature)) = quoted.split_once(".") else {
                continue;
            };
            wanted.push((tile.to_owned(), feature.to_owned()));
        }
        if wanted.is_empty() {
            eprintln!("{design}: no `_SING` tile — nothing to check");
            continue;
        }

        // Which of them could ever be decoded: a feature with no bit
        // that must be one is never reported, by design.
        let mut dropped = 0;
        wanted.retain(|(tile, feature)| {
            // The `_SING` types have no `segbits` file of their own; the
            // aliased type's is where the line is, and it heads every
            // line with its own name.
            let mut kind = tile_type_of(tile).to_owned();
            let mut path = format!("{root}/artix7/segbits_{}.db", kind.to_lowercase());
            if std::fs::metadata(&path).is_err() {
                kind = kind.trim_end_matches("_SING").to_owned();
                path = format!("{root}/artix7/segbits_{}.db", kind.to_lowercase());
            }
            let line = format!("{kind}.{feature} ");
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            let Some(bits) = text
                .lines()
                .find_map(|l| l.strip_prefix(&line).map(str::trim))
            else {
                panic!("`{line}` is in no segbits file");
            };
            let settable = bits.split_whitespace().any(|b| !b.starts_with('!'));
            if !settable {
                dropped += 1;
            }
            settable
        });
        wanted.sort();

        let bytes = std::fs::read(format!("{root}/artix7/harness/{design}/design.bit"))
            .expect("a design.json has a design.bit beside it");
        let db = XrayDatabase::open(&DiskFiles, &root, DEVICE, &XrayOptions::new()).unwrap();
        let part = db.part(&DiskFiles).unwrap();
        let bit = xc7::read_bit(&bytes).unwrap();
        // Every arty design is for a `7a35tcsg324` and every Basys 3
        // one for a `7a35tcpg236`: two packages of the one `xc7a50t`
        // die, so one frame layout serves both, and the CRCs in each
        // file check against our own calculation either way.
        for (expected, computed) in &bit.crc_checks {
            assert_eq!(expected, computed, "{design}");
        }
        let frames = xc7::FrameData::from_stream(part.layout.clone(), bit.frames.clone()).unwrap();
        let theirs = db.decode(&DiskFiles, &frames).unwrap();
        eprintln!("{design}: {}", theirs.to_text());

        let mut got: Vec<(String, String)> = Vec::new();
        for (tile, feature) in &wanted {
            got.extend(
                theirs
                    .at(tile)
                    .into_iter()
                    .map(|f| (tile.clone(), f.to_owned())),
            );
            let _ = feature;
        }
        got.sort();
        got.dedup();
        assert_eq!(got, wanted, "{design}");
        assert!(!wanted.is_empty(), "{design}");
        eprintln!(
            "{design}: {} feature(s) in {} `_SING` tile(s) decode exactly as \
             `required_features` names them ({dropped} with no settable bit dropped)",
            wanted.len(),
            wanted
                .iter()
                .map(|(t, _)| t.clone())
                .collect::<std::collections::BTreeSet<_>>()
                .len(),
        );
        checked += 1;
    }
    assert!(checked > 0 || chipdb().is_none());
}

/// The type of a tile, from its name: `LIOB33_SING_X0Y0` is
/// `LIOB33_SING`.
fn tile_type_of(tile: &str) -> &str {
    tile.rsplit_once('_').map_or(tile, |(head, _)| head)
}

/// **The milestone for the `_SING` tiles**: this flow drives U14, and
/// what it writes there is what Vivado wrote there.
///
/// LD6 of a Basys 3 is ball `U14`, `IOB_X0Y0` of `LIOB33_SING_X0Y0`, the
/// single-IOB tile at the bottom end of bank 14. It could not be
/// constrained at all before `xray::TileAlias`: the pin resolved to no
/// usable site and the flow refused it, which three files described in
/// words that read as if the ball were dead.
///
/// This builds a one-pin design that drives it from a switch, and then
/// asks the only question worth asking — decode it and decode
/// `artix7/harness/basys3/swbut/design.bit`, and the two must agree on
/// that tile **feature for feature**. The harness drives U14 as its
/// `dout[6]` with an ordinary LVCMOS33 output, so there is a right
/// answer and it is not ours to choose.
///
/// It also checks the thing a feature comparison cannot: that every bit
/// the bitstream sets decodes back through the database. A tile with no
/// `segbits` file is excluded from the unexplained count rather than
/// added to it (`docs/fpga-xray.md`), so before this change a bit set in
/// a `_SING` tile would have been invisible to that check; the count of
/// such tiles is asserted to be zero so it cannot go quiet again.
///
/// **Nothing of this has been on silicon.**
/// `examples/basys3/io_exercise.v` is the design built to ask a person,
/// and its BTND lights all sixteen LEDs in one row.
#[test]
#[cfg(all(feature = "verilog", feature = "synth"))]
fn the_single_io_tile_this_flow_now_drives_is_configured_as_vivado_configures_it() {
    let Some(root) = chipdb() else { return };
    let Some(theirs) = vivado(&root) else { return };
    // Three builds, not one. A result that moves when an unrelated pin
    // or the loaded region moves is a property of that build and not of
    // the tile, and this repository has published such a result before
    // (`docs/fpga-xray.md`, "the count moves with the route"). So the
    // comparison below is made from three different placements: two
    // different companion switches, and two different amounts of fabric
    // around them.
    for (companion, margin) in [("V17", 14u32), ("W13", 14), ("V17", 24)] {
        one_build(&root, &theirs, companion, margin);
    }
}

/// One `led6` build: a switch on `companion`, LD6 on U14, the fabric
/// loaded with `margin` tiles around them. See the caller for why this
/// is run more than once.
#[cfg(all(feature = "verilog", feature = "synth"))]
fn one_build(root: &str, theirs: &Decoded, companion: &str, margin: u32) {
    use reticle::diag::Diagnostics;
    use reticle::fpga::place::{PlaceOptions, place};
    use reticle::fpga::{Constraints, FpgaOptions, Netlist, bitstream, synthesize_for, target};
    use reticle::source::SourceMap;

    // One switch to LD6, and nothing else, so that what lands in the
    // `_SING` tiles is this one pin and not a side effect.
    let verilog = "module led6(input wire sw, output wire led);\n\
                   assign led = sw;\nendmodule\n";
    let rcf = format!(
        "set_io -io_standard LVCMOS33 sw {companion}\n\
         set_io -io_standard LVCMOS33 led U14\n"
    );
    let rcf = rcf.as_str();

    let mut map = SourceMap::new();
    let source = map.add("led6.v", verilog).unwrap();
    let rcf_file = map.add("led6.rcf", rcf).unwrap();
    let mut diags = Diagnostics::new();
    let ast = reticle::verilog::parse_source(
        &mut map,
        source,
        reticle::verilog::Dialect::SystemVerilog,
        &mut reticle::verilog::NoIncludes,
        &mut diags,
    );
    let mut design = reticle::verilog::elaborate_file(
        &ast,
        &reticle::verilog::ElabOptions::default(),
        &mut diags,
    )
    .unwrap();
    assert!(!diags.has_errors(), "{}", diags.render(&map));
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

    let db = XrayDatabase::open(&DiskFiles, root, DEVICE, &XrayOptions::new()).unwrap();
    let pins: Vec<String> = constraints.pins.iter().map(|p| p.pin.clone()).collect();
    let region = db
        .region_for_pins(&DiskFiles, &pins, margin)
        .unwrap()
        .expect("the companion switch and U14 are both sites of this package");
    let mut options = XrayOptions::new();
    options.region = Some(region);
    let fabric = db.load(&DiskFiles, &options).unwrap();

    let graph = fabric.arch.build_graph();
    let netlist = Netlist::build(&design, top, device, &graph).unwrap();
    let (placement, report) = place(
        &netlist,
        &fabric.arch,
        &graph,
        &constraints,
        &PlaceOptions::default(),
    )
    .unwrap();
    // Both pins held where the package map puts them — and the one that
    // used to be refused is the point.
    assert_eq!(report.fixed, 2, "both pins should be held at their balls");
    let (routing, _) = reticle::fpga::route(
        &netlist,
        &graph,
        &placement,
        &reticle::fpga::RouteOptions::default(),
    )
    .unwrap();
    assert_eq!(
        routing.routed(),
        netlist.signals.len(),
        "{}",
        routing.to_text(&netlist, &graph)
    );

    let mut tiles = bitstream::generate(
        &design,
        top,
        &fabric.arch,
        &graph,
        &netlist,
        &placement,
        &routing,
    )
    .unwrap();
    fabric
        .configure_io(&design, top, &graph, &netlist, &placement, &mut tiles)
        .unwrap();
    let frames = xc7::frames_from_bitstream(&fabric.part, &tiles, &fabric.frames).unwrap();
    let ours = db.decode(&DiskFiles, &frames).unwrap();
    eprintln!("led6 ({companion}, margin {margin}): {}", ours.to_text());

    // ---- The two `_SING` tiles, feature for feature. ----
    for tile in ["LIOB33_SING_X0Y0", "LIOI3_SING_X0Y0"] {
        assert_eq!(
            ours.at(tile),
            theirs.at(tile),
            "{tile}, with {companion} and margin {margin}"
        );
        assert_eq!(ours.at(tile).len(), 3, "{tile} should have real features");
    }
    // Which is the ordinary output recipe, on the half the alias picks.
    assert!(
        ours.at("LIOB33_SING_X0Y0")
            .iter()
            .all(|f| f.starts_with("IOB_Y0.")),
        "{:?}",
        ours.at("LIOB33_SING_X0Y0")
    );
    assert!(
        ours.at("LIOI3_SING_X0Y0")
            .iter()
            .all(|f| f.starts_with("OLOGIC_Y0.")),
        "{:?}",
        ours.at("LIOI3_SING_X0Y0")
    );

    // ---- Every bit decodes, and nothing hides in an undescribed tile.
    assert_eq!(ours.unexplained, 0, "{}", ours.to_text());
    assert_eq!(
        ours.tiles_without_a_segbits_file,
        0,
        "a bit set in a tile with no segbits file is not counted as \
         unexplained, so this must stay zero: {}",
        ours.to_text()
    );
}

/// A ball this flow cannot drive says which ball and which tile, and a
/// ball it can is not in that list.
///
/// Before the `_SING` tiles were reachable, constraining a port to U14
/// got `maps to no usable site` and nothing else — the same sentence a
/// ground pin, an unloaded region and a missing table all produce. The
/// loader knows which of those it is, so it now says so
/// (`Arch::unplaceable_pins`), and placement quotes it.
///
/// `MONITOR_BOT` is the analogue-monitor tile: `A12` and `B13` are the
/// `XADC` differential input, they are not IO buffers and no table here
/// will ever give them one. That makes them the right subject — a
/// permanent example of the refusal, rather than one that would go stale
/// the next time a tile type is added.
///
/// What this would not catch: a ball dropped for being outside the
/// loaded region, which is a different silence and is still silent.
/// **The clock regions are the bands around the `HCLK` rows, either
/// side of the spine** (`XrayFabric::clock_regions`). On this part the
/// rows are 26, 78 and 130 and the `CLK_HROW` column is 60, so row 104 is the last of row 78's band and 105 the
/// first of row 130's, the spine is in none, and the two sides of one
/// band are two regions. Would catch a band boundary off by one or a
/// side read the wrong way round; would not catch a region with fewer
/// lines than twelve, which this does not ask.
#[test]
fn the_clock_regions_are_the_bands_either_side_of_the_spine() {
    let Some(root) = chipdb() else { return };
    let db = XrayDatabase::open(&DiskFiles, &root, DEVICE, &XrayOptions::new()).unwrap();
    let mut options = XrayOptions::new();
    options.region = Some(GridRegion::new(52, 70, 68, 140));
    let fabric = db.load(&DiskFiles, &options).unwrap();
    let regions = fabric.clock_regions();
    let width = fabric.arch.width;
    let at = |x: u32, y: u32| regions[(y * width + x) as usize];
    let spine = (0..width)
        .find(|x| {
            fabric.arch.tiles[(130 * width + x) as usize]
                .is_some_and(|t| fabric.arch.tile_types[t].name.starts_with("CLK_HROW"))
        })
        .expect("a CLK_HROW in row 130");
    let (left, right) = (spine - 2, spine + 2);
    assert_eq!(at(spine, 130), reticle::fpga::place::NO_CLOCK_REGION);
    assert_eq!(at(left, 105), at(left, 140));
    assert_eq!(at(left, 78), at(left, 104));
    assert_ne!(at(left, 104), at(left, 105));
    assert_ne!(at(left, 130), at(right, 130));
    assert_eq!(at(right, 105), at(right, 130));
}

/// **No route passes through a regional clock buffer this flow never
/// lights.** `ppips_hclk_ioi3.db` lists the way through each `BUFR`,
/// `HCLK_IOI_RCLK_BEFORE_DIV<n>` to `HCLK_IOI_RCLK_OUT<n>`, as `always`;
/// built as metal, it let a ChipWhisperer-Husky Plus build carry its
/// `rearclk` through an unconfigured `BUFR` onto a regional clock line,
/// and the analyser read that clock as a constant. The region holds the
/// `HCLK_IOI3` at grid (1, 130). Checks the hop is gone and the fixed
/// wiring on either side of it is not; would catch the hop coming back
/// under another spelling of the same pair, would not catch some other
/// site the database records as `always` and the flow does not light.
#[test]
fn a_regional_buffer_this_flow_never_lights_is_no_road() {
    let Some(root) = chipdb() else { return };
    let db = XrayDatabase::open(&DiskFiles, &root, DEVICE, &XrayOptions::new()).unwrap();
    let mut options = XrayOptions::new();
    options.region = Some(GridRegion::new(0, 126, 4, 134));
    let fabric = db.load(&DiskFiles, &options).unwrap();
    let hclk = fabric
        .arch
        .tile_types
        .iter()
        .find(|t| t.name == "HCLK_IOI3")
        .expect("the region holds an HCLK_IOI3");
    let has = |to: &str, from: &str| {
        hclk.pips
            .iter()
            .any(|p| p.to.name == to && p.from.name == from)
    };
    for n in 0..4 {
        let (out, before) = (
            format!("HCLK_IOI_RCLK_OUT{n}"),
            format!("HCLK_IOI_RCLK_BEFORE_DIV{n}"),
        );
        assert!(
            !has(&out, &before),
            "{before} -> {out} is a BUFR, not a wire"
        );
        assert!(
            has(&format!("HCLK_IOI_RCLK2RCLK{n}"), &out),
            "RCLK_OUT{n}'s own wiring"
        );
    }
    assert!(has("HCLK_IOI_IOCLK0", "HCLK_IOI_BUFIO_O0"));
}

#[test]
fn a_ball_with_no_io_buffer_is_refused_by_name_and_by_tile() {
    let Some(root) = chipdb() else { return };
    let db = XrayDatabase::open(&DiskFiles, &root, DEVICE, &XrayOptions::new()).unwrap();

    // The analogue monitor, with a little fabric around it.
    let mut options = XrayOptions::new();
    options.region = Some(GridRegion::new(40, 70, 55, 90));
    let fabric = db.load(&DiskFiles, &options).unwrap();
    for ball in ["A12", "B13"] {
        let why = fabric
            .arch
            .why_no_pin(ball)
            .unwrap_or_else(|| panic!("{ball} should be refused with a reason"));
        assert!(why.contains("MONITOR_BOT"), "{ball}: {why}");
        assert!(why.contains("IPAD_X0Y"), "{ball}: {why}");
        assert_eq!(fabric.arch.site_of_pin(ball), None, "{ball}");
        eprintln!("{ball}: {why}");
    }

    // And the ball this change is about is placeable, with a bel name
    // and not a raw site name.
    let mut options = XrayOptions::new();
    options.region = Some(GridRegion::new(0, 145, 14, 155));
    let fabric = db.load(&DiskFiles, &options).unwrap();
    assert_eq!(fabric.arch.why_no_pin("U14"), None);
    assert_eq!(fabric.arch.site_of_pin("U14"), Some("X0Y155/IOB_Y0"));
}

/// **Every global clock a bitstream distributes has a configured
/// `BUFGCTRL` driving it** — this flow's own output, and Vivado's.
///
/// This is the clock network's version of "no primitive input is left
/// holding a constant", and it exists for the same reason: the fault is
/// a bit that is **absent**, so every bit decoding proves nothing about
/// it. A `GCLK<n>` can be enabled the whole length of the buffer column,
/// made active in a clock row, muxed onto the horizontal network and
/// taken by `BUFHCE`s to leaf tiles, with the `BUFGCTRL` at the head of
/// it never marked `IN_USE` — and then it carries nothing and every
/// flip-flop on it never ticks.
///
/// It was found on a part, with two bitstreams of one design built
/// twenty-six lines apart: one read a smartcard's ATR cleanly on a Basys
/// 3 and the other garbled it, deterministically, back to back on the
/// same card. Decoded, the entire difference outside the placement churn
/// was the clock network, and the garbling image's `CLK_BUFG_TOP_R_X60Y53`
/// held exactly one feature —
/// `CLK_BUFG_CK_GCLK28.CLK_BUFG_BUFGCTRL12_O`, `GCLK28` taken from the
/// output of a buffer with no `IN_USE`, no polarity bits and nothing
/// routed to its input. [`Decoded::clocks_without_a_driver`] reports one
/// line for that image and none for the working one.
///
/// Those two files are somebody's build output and are not in this
/// repository, so what runs here is the check against bitstreams that
/// *are* reachable: `examples/basys3/blink.v` as this flow builds it —
/// the clocked design a person has watched blinking on a part — and
/// Vivado's own `basys3/swbut` harness. Both must be clean, and the
/// vendor's being clean is what says the check is not merely describing
/// this flow's habits.
///
/// What this would catch: a clock network written without its buffer.
/// What it would not: a buffer in use whose input mux selects nothing, a
/// `BUFHCE` in use with no clock reaching it, or a clock distributed
/// correctly to the wrong flip-flops. The unit test beside
/// `clocks_without_a_driver` pins the reading itself, on the feature
/// names of both of those bitstreams.
#[test]
// `blink()` builds a bitstream, so this needs the same features it does;
// without them the call does not resolve and `--features fpga` alone fails
// to compile, which the gate catches and a single-feature run does not.
#[cfg(all(feature = "verilog", feature = "synth"))]
fn every_global_clock_a_bitstream_distributes_has_a_buffer_driving_it() {
    let Some(root) = chipdb() else { return };
    let mut checked = 0usize;

    // This flow's own clocked design.
    if let Some(blink) = blink(&root) {
        let said = blink.features.clocks_without_a_driver();
        assert!(
            said.is_empty(),
            "blink.v distributes a global clock with nothing driving it:\n  {}",
            said.join("\n  ")
        );
        checked += 1;
    }

    // And the vendor's, which is the part that makes the check mean
    // something: Vivado's file passes it too.
    if let Some(theirs) = vivado(&root) {
        let said = theirs.clocks_without_a_driver();
        assert!(
            said.is_empty(),
            "Vivado's own `basys3/swbut` fails this check, so the check is wrong:\n  {}",
            said.join("\n  ")
        );
        checked += 1;
    }

    if checked == 0 {
        eprintln!("skipped: neither `examples/` nor the Vivado harness is here");
    }
}

/// **The bypass input behind a carry lane nothing reads is closed to the
/// router, with the ground fans that reach it, and only where no cell of the
/// slice may need it** (`XrayFabric::unread_lane_ties`). `--vivado-placement`
/// writes such a lane's generate tied low, and Vivado grounds it through
/// `BYP_ALT<n>` and `<L>X` as it does its own: on `sad` a signal of this
/// flow's held that `BYP_ALT` as a hop and Vivado stopped at the ground net.
/// One `CARRY4` by hand: lanes `A`, `B` and `C` read by nothing, `A` beside a
/// carry in from the fabric, which takes `AX`, and `C` with a flip-flop on
/// `CFF`; lane `D`'s generate a zero, which comes from its table's `O5` and is
/// written so for Vivado. Only `BX` may be closed while the flip-flop's data
/// comes from outside the slice, from another flip-flop of it (`AFF`), or
/// from the carry's sum of the lane above (`s3`), which all come in on `CX`;
/// with the data the carry's own sum of lane `C`, `CX` too.
///
/// Would catch a lane's chain missed or taken from the wrong lane, a tied
/// lane closed, the carry in's `AX` closed, the flip-flop's bypass closed
/// under it (the second case is how a first version of this broke
/// `analyser_fifo`, a register beside the one it reads; the fourth is how
/// `h264_recon` at `--place-seed 2` routed none of its signals, its flip-flop
/// on a lane reading the sum of the lane above, judged inside because the
/// cell was the carry) or left open when it does not need it, and the fans
/// left open; would not catch Vivado choosing another way to ground the lane,
/// which the builds given to Vivado are what showed, nor a table's output
/// that its lane's flip-flop mux does not offer, which no case here has.
#[test]
fn an_unread_carry_lanes_bypass_is_closed_as_vivados_ground_will_hold_it() {
    use reticle::fpga::place::{Instance, NetPin, Netlist, Placement, Signal};
    use reticle::ir::{CellId, Id};
    use reticle::logic::Bit;
    let Some(root) = chipdb() else { return };
    let db = XrayDatabase::open(&DiskFiles, &root, DEVICE, &XrayOptions::new()).unwrap();
    let fabric = db
        .load(&DiskFiles, &XrayOptions::new().with_region(small_region()))
        .unwrap();
    let graph = fabric.arch.build_graph();
    let carry = (0..graph.sites.len())
        .find(|s| graph.sites[*s].kind == "carry")
        .expect("the region holds a slice");
    let prefix = graph.sites[carry]
        .bel
        .strip_suffix("_CARRY4")
        .expect("a carry's bel is `<slice>_CARRY4`")
        .to_owned();
    let tile = graph.sites[carry].tile;
    let bel = |name: &str| {
        (0..graph.sites.len())
            .find(|s| {
                graph.sites[*s].tile == tile && graph.sites[*s].bel == format!("{prefix}_{name}")
            })
            .unwrap_or_else(|| panic!("the slice has a {name}"))
    };
    let pin = |instance: usize,
               role: &str,
               output: bool,
               signal: Option<usize>,
               constant: Option<Bit>| NetPin {
        instance,
        port: role.to_owned(),
        bit: 0,
        role: role.to_owned(),
        output,
        signal,
        constant,
    };
    let ff = |cell: usize, name: &str, pins: Vec<usize>| Instance {
        cell: CellId::from_index(cell),
        name: name.to_owned(),
        primitive: "FDRE".to_owned(),
        kind: "ff".to_owned(),
        pins,
        pin: None,
    };
    // The netlist, with the flip-flop on `CFF` reading signal `feed`: 1 the
    // carry's sum `s2`, 2 nothing in the slice, 3 the flip-flop on `AFF`, 4
    // the carry's sum `s3`, of the lane above, which `CFFMUX` cannot select.
    let netlist = |feed: usize| Netlist {
        instances: vec![
            Instance {
                cell: CellId::from_index(0),
                name: "chain".to_owned(),
                primitive: "CARRY4".to_owned(),
                kind: "carry".to_owned(),
                pins: vec![0, 1, 2, 3, 4, 5, 8],
                pin: None,
            },
            ff(1, "c", vec![6]),
            ff(2, "a", vec![7]),
        ],
        pins: vec![
            pin(0, "cyinit", false, Some(0), None),
            pin(0, "di0", false, None, Some(Bit::X)),
            pin(0, "di1", false, None, Some(Bit::X)),
            pin(0, "di2", false, None, Some(Bit::X)),
            pin(0, "di3", false, None, Some(Bit::Zero)),
            pin(0, "s2", true, Some(1), None),
            pin(1, "d", false, Some(feed), None),
            pin(2, "q", true, Some(3), None),
            pin(0, "s3", true, Some(4), None),
        ],
        signals: [
            ("carry_in", None),
            ("sum", Some(5)),
            ("outside", None),
            ("a", Some(7)),
            ("above", Some(8)),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, (name, driver))| Signal {
            name: name.to_owned(),
            driver,
            sinks: match i {
                0 => vec![0],
                _ if i == feed => vec![6],
                _ => Vec::new(),
            },
        })
        .collect(),
        off_fabric: Vec::new(),
        sterilises: Vec::new(),
        gate_inverted: Vec::new(),
    };
    let mut placement = Placement::new(3, graph.sites.len());
    placement.place(0, carry);
    placement.place(1, bel("CFF"));
    placement.place(2, bel("AFF"));
    let names = |nodes: &[u32]| -> Vec<String> {
        let mut out: Vec<String> = nodes.iter().map(|n| graph.wire(*n).name.clone()).collect();
        out.sort();
        out
    };
    for (feed, cx_closed) in [(1, true), (2, false), (3, false), (4, false)] {
        let ties = fabric.unread_lane_ties(&graph, &netlist(feed), &placement);
        let held = names(&ties.held);
        eprintln!(
            "flip-flop's data {feed}: held {held:?}, fans {:?}",
            names(&ties.fans)
        );
        let closed = |pin: &str| held.iter().any(|w| w.ends_with(pin));
        assert!(!closed("_AX"), "the carry in's `AX` closed: {held:?}");
        assert!(closed("_BX"), "a lane nothing reads left open: {held:?}");
        assert!(!closed("_DX"), "a lane tied to zero closed: {held:?}");
        assert_eq!(
            closed("_CX"),
            cx_closed,
            "the flip-flop's lane, its data signal {feed}: {held:?}"
        );
        assert_eq!(
            held.iter().filter(|w| w.starts_with("BYP_ALT")).count(),
            if cx_closed { 2 } else { 1 },
            "one interconnect wire a lane closed: {held:?}"
        );
        assert!(
            names(&ties.fans).iter().any(|w| w.starts_with("GFAN")),
            "the ground fans into them are left open"
        );
    }
}

/// **A flip-flop of an unread carry lane fed by its lane's table, through an
/// output its flip-flop mux does not offer, keeps the bypass input**
/// (`XrayFabric::unread_lane_ties`). The same `CARRY4` as
/// [`an_unread_carry_lanes_bypass_is_closed_as_vivados_ground_will_hold_it`],
/// lane `C` read by nothing, now with a `LUT6_2` on `CLUT` and one flip-flop
/// in lane `C` reading one of its two outputs. This graph offers `CFF` the
/// table's `O6` (`CFFMUX.O6`) and not its `O5`: `CFFMUX.O5` exists in the
/// database and is left out on purpose (`xray::sites`,
/// `slice_pass_throughs_in`). It offers `C5FF` the `O5` (`C5FFMUX.IN_A`) and
/// never the `O6`. So of the four pairings two reach the flip-flop inside the
/// slice and may lose `CX` to the ground, and two come in only on `CX`
/// (from `CMUX` out to the interconnect and back) and must keep it.
///
/// The rule before `ce4bb5df` asked of the cell, not of the wires: a table
/// whose bel's letter was the lane's counted as inside whichever output it
/// was read on, and closed `CX` in all four. Checked: with `bram.rs` of
/// `ce4bb5df^` this test fails on `CFF` reading `O5`.
///
/// Would catch the table's outputs judged by the cell again, either of the
/// two pairings this graph cannot select closed under its flip-flop, or the
/// two it can left open (which costs Vivado's ground its way in). Would not
/// catch the graph growing `CFFMUX.O5`: the second case would then be
/// expected closed and fail here, which is the right answer for the wrong
/// reason; nor any other pass that closes a wire after placement.
#[test]
fn an_unread_carry_lanes_bypass_stays_open_for_a_table_output_its_flip_flop_mux_cannot_select() {
    use reticle::fpga::place::{Instance, NetPin, Netlist, Placement, Signal};
    use reticle::ir::{CellId, Id};
    use reticle::logic::Bit;
    let Some(root) = chipdb() else { return };
    let db = XrayDatabase::open(&DiskFiles, &root, DEVICE, &XrayOptions::new()).unwrap();
    let fabric = db
        .load(&DiskFiles, &XrayOptions::new().with_region(small_region()))
        .unwrap();
    let graph = fabric.arch.build_graph();
    let carry = (0..graph.sites.len())
        .find(|s| graph.sites[*s].kind == "carry")
        .expect("the region holds a slice");
    let prefix = graph.sites[carry]
        .bel
        .strip_suffix("_CARRY4")
        .expect("a carry's bel is `<slice>_CARRY4`")
        .to_owned();
    let tile = graph.sites[carry].tile;
    let bel = |name: &str| {
        (0..graph.sites.len())
            .find(|s| {
                graph.sites[*s].tile == tile && graph.sites[*s].bel == format!("{prefix}_{name}")
            })
            .unwrap_or_else(|| panic!("the slice has a {name}"))
    };
    let pin = |instance: usize,
               role: &str,
               output: bool,
               signal: Option<usize>,
               constant: Option<Bit>| NetPin {
        instance,
        port: role.to_owned(),
        bit: 0,
        role: role.to_owned(),
        output,
        signal,
        constant,
    };
    // The flip-flop reads signal `feed`: 1 the table's `O6`, 2 its `O5`.
    let netlist = |feed: usize| Netlist {
        instances: vec![
            Instance {
                cell: CellId::from_index(0),
                name: "chain".to_owned(),
                primitive: "CARRY4".to_owned(),
                kind: "carry".to_owned(),
                pins: vec![0, 1, 2, 3, 4],
                pin: None,
            },
            Instance {
                cell: CellId::from_index(1),
                name: "c".to_owned(),
                primitive: "FDRE".to_owned(),
                kind: "ff".to_owned(),
                pins: vec![5],
                pin: None,
            },
            Instance {
                cell: CellId::from_index(2),
                name: "table".to_owned(),
                primitive: "LUT6_2".to_owned(),
                kind: "lut".to_owned(),
                pins: vec![6, 7],
                pin: None,
            },
        ],
        pins: vec![
            pin(0, "cyinit", false, Some(0), None),
            pin(0, "di0", false, None, Some(Bit::X)),
            pin(0, "di1", false, None, Some(Bit::X)),
            pin(0, "di2", false, None, Some(Bit::X)),
            pin(0, "di3", false, None, Some(Bit::Zero)),
            pin(1, "d", false, Some(feed), None),
            pin(2, "o", true, Some(1), None),
            pin(2, "o5", true, Some(2), None),
        ],
        signals: [("carry_in", None), ("o6", Some(6)), ("o5", Some(7))]
            .into_iter()
            .enumerate()
            .map(|(i, (name, driver))| Signal {
                name: name.to_owned(),
                driver,
                sinks: match i {
                    0 => vec![0],
                    _ if i == feed => vec![5],
                    _ => Vec::new(),
                },
            })
            .collect(),
        off_fabric: Vec::new(),
        sterilises: Vec::new(),
        gate_inverted: Vec::new(),
    };
    let names = |nodes: &[u32]| -> Vec<String> {
        let mut out: Vec<String> = nodes.iter().map(|n| graph.wire(*n).name.clone()).collect();
        out.sort();
        out
    };
    for (ff_bel, feed, cx_closed) in [
        ("CFF", 1, true),
        ("CFF", 2, false),
        ("C5FF", 2, true),
        ("C5FF", 1, false),
    ] {
        let mut placement = Placement::new(3, graph.sites.len());
        placement.place(0, carry);
        placement.place(1, bel(ff_bel));
        placement.place(2, bel("CLUT"));
        let ties = fabric.unread_lane_ties(&graph, &netlist(feed), &placement);
        let held = names(&ties.held);
        let output = if feed == 1 { "O6" } else { "O5" };
        eprintln!("{ff_bel} reading the table's {output}: held {held:?}");
        let closed = |pin: &str| held.iter().any(|w| w.ends_with(pin));
        assert!(!closed("_AX"), "the carry in's `AX` closed: {held:?}");
        assert!(closed("_BX"), "a lane nothing reads left open: {held:?}");
        assert!(!closed("_DX"), "a lane tied to zero closed: {held:?}");
        assert_eq!(
            closed("_CX"),
            cx_closed,
            "{ff_bel} reading the table's {output}: {held:?}"
        );
    }
}
