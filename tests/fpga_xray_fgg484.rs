//! The XC7A100T in its FGG484 package, against Project X-Ray's own files.
//!
//! `xc7a100t-fgg484`'s pin list in `src/fpga/devices/xc7.dev` was generated
//! from prjxray-db's `artix7/xc7a100tfgg484-1/package_pins.csv`, and the
//! bitstream flow puts each pin on the site that file names. These tests say
//! that the two agree and that the file is consistent with itself and with
//! the FTG256 package of the same die. `docs/fpga-xray.md`, "The FGG484
//! package", says what else was checked and against what.
//!
//! What they would catch: the device file and the database drifting apart
//! (a ball missing, in the wrong bank, or a clock-capable or `VREF` ball
//! not marked so); a row of the database's file whose site is not in the
//! bank its pad name says, or not where that name puts it in the bank; a
//! pad the two packages share landing on two different sites. What they
//! would not catch: a database row wrong in a way that still fits the
//! naming rule, which is a mistake in Project X-Ray's own extraction, and
//! that is what Xilinx's pinout file was read against instead (by hand, at
//! the time: it is not in this repository).
//!
//! Every test that reads the database skips without it, saying why; a
//! copy fetched before the FGG484 files joined the manifest is completed by
//! the next `reticle fpga` or `reticle fetch prjxray-db`, and until then
//! these tests skip with that reason.

#![cfg(feature = "fpga")]

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use reticle::fpga::device::PinKind;
use reticle::fpga::xray::{GridRegion, SpeedGrade, XrayDatabase, XrayOptions};
use reticle::ir::memfile::FileProvider;

const DEVICE: &str = "xc7a100t-fgg484";
const PACKAGE_PINS: &str = "artix7/xc7a100tfgg484-1/package_pins.csv";
const FTG256_PINS: &str = "artix7/xc7a100tftg256-1/package_pins.csv";

struct DiskFiles;

impl FileProvider for DiskFiles {
    fn read_file(&self, path: &str) -> Option<String> {
        std::fs::read_to_string(path).ok()
    }
}

/// Where `reticle fetch <name>` puts the pinned copy, if it is there.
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

/// The database root holding the FGG484 files, or `None` saying why not.
fn chipdb() -> Option<String> {
    let probe = "artix7/xc7a100t/tilegrid.json";
    let root = match std::env::var("RETICLE_CHIPDB") {
        Ok(root) => root,
        Err(_) => {
            let Some(root) = fetched(
                "prjxray-db",
                "0a0addedd73e7e4139d52a6d8db4258763e0f1f3",
                probe,
            ) else {
                eprintln!(
                    "skipped: needs a Project X-Ray database with the XC7A100T; run \
                     `reticle fetch prjxray-db` or set RETICLE_CHIPDB to a prjxray-db checkout"
                );
                return None;
            };
            root
        }
    };
    for wanted in [probe, PACKAGE_PINS, FTG256_PINS] {
        let path = format!("{root}/{wanted}");
        if !Path::new(&path).is_file() {
            eprintln!(
                "skipped: `{path}` is not there (a cache filled before the FGG484 package \
                 joined the manifest is completed by `reticle fetch prjxray-db`)"
            );
            return None;
        }
    }
    Some(root)
}

/// One row of `package_pins.csv`.
#[derive(Clone, Debug)]
struct Row {
    ball: String,
    bank: u32,
    site: String,
    tile: String,
    function: String,
}

fn rows(root: &str, file: &str) -> Vec<Row> {
    let text = std::fs::read_to_string(format!("{root}/{file}")).unwrap();
    let mut lines = text.lines();
    assert_eq!(lines.next(), Some("pin,bank,site,tile,pin_function"));
    lines
        .map(|line| {
            let f: Vec<&str> = line.split(',').collect();
            assert_eq!(f.len(), 5, "{line}");
            Row {
                ball: f[0].to_owned(),
                bank: f[1].parse().unwrap(),
                site: f[2].to_owned(),
                tile: f[3].to_owned(),
                function: f[4].to_owned(),
            }
        })
        .collect()
}

/// The user-I/O rows: those whose function is an `IO_` pad.
fn user_io(rows: Vec<Row>) -> Vec<Row> {
    rows.into_iter()
        .filter(|r| r.function.starts_with("IO_"))
        .collect()
}

/// `X` and `Y` of a `..._X<x>Y<y>` name.
fn xy(name: &str) -> (u32, u32) {
    let (_, at) = name.rsplit_once("_X").unwrap();
    let (x, y) = at.split_once('Y').unwrap();
    (x.parse().unwrap(), y.parse().unwrap())
}

/// Where a pad's name puts it in its bank, counted down from the bank's
/// top row of fifty: `IO_0` the top, `IO_25` the bottom, and pair `n`'s
/// `N` side `2n` rows below the top with its `P` side one row above that.
/// A reading of the names fitted on every `IO_` row of the three other
/// packages this database's cache holds, which it fits with no exception;
/// it is a structure Xilinx's pad numbering has, not a rule anyone wrote
/// down for us.
fn rows_below_top(function: &str) -> u32 {
    let rest = function.strip_prefix("IO_").unwrap();
    let head = rest.split('_').next().unwrap();
    match head {
        "0" => 0,
        "25" => 49,
        pair => {
            let pair = pair.strip_prefix('L').unwrap();
            let (n, side) = pair.split_at(pair.len() - 1);
            let n: u32 = n.parse().unwrap();
            match side {
                "N" => 2 * n,
                "P" => 2 * n - 1,
                _ => panic!("`{function}` is not a pad name this reads"),
            }
        }
    }
}

/// The device file needs no database, and says what grade it is.
#[test]
fn the_fgg484_device_is_a_grade_2_xc7a100t() {
    let device = reticle::fpga::target(DEVICE).expect("the FGG484 part ships");
    assert_eq!(device.family, "xc7");
    // The board's part is an XC7A100T-2FGG484I.
    assert_eq!(device.speed_grade, "2");
    assert_eq!(
        SpeedGrade::from_name(&device.speed_grade),
        Some(SpeedGrade::Two)
    );
    let ftg256 = reticle::fpga::target("xc7a100t-ftg256").unwrap();
    assert_eq!(device.idcode, ftg256.idcode);
    assert_eq!(device.pins.len(), 285);
    let mut per_bank: BTreeMap<&str, usize> = BTreeMap::new();
    for pin in &device.pins {
        *per_bank.entry(pin.bank.as_deref().unwrap()).or_default() += 1;
    }
    assert_eq!(
        per_bank,
        BTreeMap::from([
            ("b13", 35),
            ("b14", 50),
            ("b15", 50),
            ("b16", 50),
            ("b34", 50),
            ("b35", 50),
        ])
    );
}

/// Every ball the device file lists is a user-I/O row of the database's
/// file with the same bank, `clock` exactly when the pad is clock-capable
/// and `vref` exactly when it can be its bank's reference, and the other
/// way round.
#[test]
fn the_fgg484_pin_list_is_the_package_files_user_io() {
    let Some(root) = chipdb() else { return };
    let device = reticle::fpga::target(DEVICE).unwrap();
    let io = user_io(rows(&root, PACKAGE_PINS));
    assert_eq!(io.len(), 285);
    let listed: HashMap<&str, _> = device.pins.iter().map(|p| (p.name.as_str(), p)).collect();
    assert_eq!(listed.len(), device.pins.len(), "a ball listed twice");
    for row in &io {
        let pin = listed
            .get(row.ball.as_str())
            .unwrap_or_else(|| panic!("{} ({}) is not listed", row.ball, row.function));
        assert_eq!(pin.bank.as_deref(), Some(format!("b{}", row.bank).as_str()));
        let clock = row.function.contains("MRCC") || row.function.contains("SRCC");
        let kind = if clock { PinKind::Clock } else { PinKind::Io };
        assert_eq!(pin.kind, kind, "{}", row.function);
        assert_eq!(pin.vref, row.function.contains("VREF"), "{}", row.function);
    }
    assert_eq!(io.len(), device.pins.len());
}

/// Every user-I/O row's site is an `IOB` of its tile in the die's grid, the
/// tile an IO tile of the bank the pad name ends in, every bank one column
/// and one block of fifty rows of its own, and each pad where its name puts
/// it in that block.
#[test]
fn every_fgg484_pad_sits_where_its_name_puts_it() {
    let Some(root) = chipdb() else { return };
    let db = XrayDatabase::open(&DiskFiles, &root, DEVICE, &XrayOptions::new()).unwrap();
    assert_eq!(db.part_directory(), "xc7a100tfgg484-1");
    assert_eq!(db.fabric(), "xc7a100t");
    let part = db.part(&DiskFiles).unwrap();
    assert_eq!(part.idcode, 0x0363_1093);
    let tiles = db.tiles(&DiskFiles).unwrap();
    let by_name: HashMap<&str, _> = tiles.iter().map(|t| (t.name.as_str(), t)).collect();

    let mut bank_at: BTreeMap<u32, (u32, u32)> = BTreeMap::new();
    for row in user_io(rows(&root, PACKAGE_PINS)) {
        let tile = by_name
            .get(row.tile.as_str())
            .unwrap_or_else(|| panic!("{}: no tile `{}`", row.ball, row.tile));
        assert!(
            tile.tile_type.starts_with("LIOB33") || tile.tile_type.starts_with("RIOB33"),
            "{}: `{}` is a {}",
            row.ball,
            row.tile,
            tile.tile_type
        );
        assert!(
            tile.sites.iter().any(|(name, _)| *name == row.site),
            "{}: `{}` has no site `{}`",
            row.ball,
            row.tile,
            row.site
        );
        assert!(
            row.function.ends_with(&format!("_{}", row.bank)),
            "{}",
            row.function
        );
        let (column, y) = xy(&row.site);
        let (_, tile_y) = xy(&row.tile);
        // A pair's two pads share the tile, which is named for the lower.
        assert!(tile_y == y || tile_y + 1 == y, "{}: {row:?}", row.ball);
        let block = y / 50;
        let seen = *bank_at.entry(row.bank).or_insert((column, block));
        assert_eq!(seen, (column, block), "bank {} spans two blocks", row.bank);
        assert_eq!(
            block * 50 + 49 - y,
            rows_below_top(&row.function),
            "{} {}",
            row.ball,
            row.function
        );
    }
    // Six banks, no two in one place.
    assert_eq!(bank_at.len(), 6);
    let mut places: Vec<_> = bank_at.values().collect();
    places.sort();
    places.dedup();
    assert_eq!(places.len(), 6);
}

/// The naming rule above, on the packages it was read off: had it been
/// wrong for any of them, the test before would be checking nothing.
#[test]
fn the_pad_naming_rule_holds_on_the_other_packages() {
    let Some(root) = chipdb() else { return };
    let mut checked = 0;
    for file in [
        FTG256_PINS,
        "artix7/xc7a35tftg256-1/package_pins.csv",
        "artix7/xc7a35tcpg236-1/package_pins.csv",
    ] {
        if !Path::new(&format!("{root}/{file}")).is_file() {
            eprintln!("skipped `{file}`: not in this copy");
            continue;
        }
        for row in user_io(rows(&root, file)) {
            let (_, y) = xy(&row.site);
            assert_eq!(
                (y / 50) * 50 + 49 - y,
                rows_below_top(&row.function),
                "{file}: {row:?}"
            );
            checked += 1;
        }
    }
    assert!(checked >= 170, "{checked}");
}

/// A pad is a property of the die: every pad the FTG256 package bonds is
/// bonded by the FGG484 too (on another ball), on the same site and tile.
#[test]
fn the_pads_fgg484_shares_with_ftg256_are_on_the_same_sites() {
    let Some(root) = chipdb() else { return };
    let small = user_io(rows(&root, FTG256_PINS));
    assert_eq!(small.len(), 170);
    let large: HashMap<String, Row> = user_io(rows(&root, PACKAGE_PINS))
        .into_iter()
        .map(|r| (r.function.clone(), r))
        .collect();
    for row in &small {
        let other = large
            .get(&row.function)
            .unwrap_or_else(|| panic!("FGG484 does not bond `{}`", row.function));
        assert_eq!(
            (&other.site, &other.tile, other.bank),
            (&row.site, &row.tile, row.bank),
            "{}",
            row.function
        );
    }
}

/// How many sites of `kind` a graph has.
fn sites_of(graph: &reticle::fpga::arch::RoutingGraph, kind: &str) -> usize {
    graph
        .site_counts()
        .into_iter()
        .find(|(k, _)| k == kind)
        .map_or(0, |(_, n)| n)
}

/// A design larger than its pins' neighbourhood is given a region that
/// holds it, and one that fits is left where it was.
///
/// The fabric is loaded around the four pins of `testdata/ip/h264_dec_fpga.xdc`
/// as `reticle fpga` loads it, and asked ([`XrayDatabase::region_to_fit`],
/// which is the whole of that decision) about designs counted against what it
/// came with. The answer for the one that does not fit is then loaded, and
/// its sites counted: the estimate that sized it is not taken on trust.
///
/// Before this the flow loaded the pins' neighbourhood and nothing else, and
/// a design it did not hold stopped in placement ("the design needs 3462
/// `carry` site(s) and the part has 3000") on a part with five times that.
///
/// Would catch: a region not grown for a design it cannot hold, or grown for
/// one it can; one grown and still too small (a tile type's sites counted
/// wrong, or the rings summed wrong); one grown to the whole die when a
/// fraction of it would do; a region that does not keep the pins' own tiles;
/// the whole die asked to grow, which never ends. Would not catch: the
/// command line not asking at all, or asking and loading something else —
/// that is ten lines of `main.rs` that only a build exercises, and the build
/// that does is `the_whole_decoder_routes_with_no_region_named`, which is
/// `#[ignore]`d for its hours. Nor a region that holds the sites and cannot
/// route them: this counts sites, as the placer's own refusal does.
#[test]
fn a_design_too_big_for_its_pins_neighbourhood_is_given_the_room() {
    let Some(root) = chipdb() else { return };
    let db = XrayDatabase::open(&DiskFiles, &root, DEVICE, &XrayOptions::new()).unwrap();
    let pins: Vec<String> = ["R4", "T1", "U2", "U3"].map(str::to_owned).to_vec();
    // Twenty tiles around the pins and not the command line's twelve, which
    // on this edge of the die hold one kind of CLB only (`CLBLM_R`, 48 of
    // them): what a tile outside holds is known from one like it inside,
    // and a region that knows one kind of CLB is grown further than it need
    // be -- to 2048 tables for 1024 wanted, when this was first run. A
    // clocked design's region reaches the clock column and has every kind;
    // this one has them at a twentieth of the tiles.
    let around = db.region_for_pins(&DiskFiles, &pins, 20).unwrap().unwrap();
    let die = db.whole_die(&DiskFiles).unwrap();
    let fabric = db
        .load(&DiskFiles, &XrayOptions::new().with_region(around))
        .unwrap();
    let graph = fabric.arch.build_graph();
    let (luts, carries) = (sites_of(&graph, "lut"), sites_of(&graph, "carry"));
    eprintln!(
        "around the pins: {around:?} of {die:?}, {} tile(s), {luts} lut and {carries} carry site(s)",
        fabric.stats.tiles_loaded
    );
    eprintln!("its sites: {:?}", graph.site_counts());
    assert!(luts > 100 && carries > 25, "{luts} {carries}");
    let fit = |needed: &[(&str, usize)]| {
        let needed: Vec<(String, usize)> =
            needed.iter().map(|(k, n)| ((*k).to_owned(), *n)).collect();
        db.region_to_fit(&DiskFiles, around, &graph, &needed, 0)
            .unwrap()
    };

    // Three quarters of the tables is a design that fits, and one more is not.
    assert_eq!(fit(&[("lut", luts * 3 / 4)]), None);
    assert!(fit(&[("lut", luts * 3 / 4 + 1)]).is_some());
    // A kind that is not a slice's is wanted as counted, and no more.
    let pads = sites_of(&graph, "pad").max(sites_of(&graph, "io"));
    for kind in ["pad", "io"] {
        if sites_of(&graph, kind) > 0 {
            assert_eq!(fit(&[(kind, pads)]), None, "{kind}");
        }
    }

    // The design that stopped in placement: one carry site more than there
    // is, and twice the tables.
    let needed = [("carry", carries + 1), ("lut", luts * 2)];
    let fitted = fit(&needed).expect("the region is too small");
    let (grown, kind, want, had) = (fitted.region, fitted.kind, fitted.wanted, fitted.had);
    assert_eq!(
        (kind.as_str(), want, had),
        ("carry", ((carries + 1) * 4).div_ceil(3), carries)
    );
    // It keeps what it had, and is not the whole die.
    assert!(
        grown.x0 <= around.x0 && grown.y0 <= around.y0,
        "{grown:?} from {around:?}"
    );
    assert!(
        grown.x1 >= around.x1.min(die.x1) && grown.y1 >= around.y1.min(die.y1),
        "{grown:?} from {around:?}"
    );
    assert!(grown.area() < die.area() / 2, "{grown:?} of {die:?}");

    // Loaded, it holds what was wanted, counted and not estimated; and not
    // so much more that it was sized by something else.
    let larger = db
        .load(&DiskFiles, &XrayOptions::new().with_region(grown))
        .unwrap();
    let larger_graph = larger.arch.build_graph();
    let (more_luts, more_carries) = (
        sites_of(&larger_graph, "lut"),
        sites_of(&larger_graph, "carry"),
    );
    eprintln!(
        "grown: {grown:?}, {} tile(s), {more_luts} lut and {more_carries} carry site(s)",
        larger.stats.tiles_loaded
    );
    let wanted_luts = (luts * 2 * 4).div_ceil(3);
    assert!(more_luts >= wanted_luts, "{more_luts} of {wanted_luts}");
    assert!(more_carries >= want, "{more_carries} of {want}");
    // And it is the least growth that does: one ring of tiles fewer, loaded
    // and counted, is short of something.
    let rings = around.x0 - grown.x0;
    assert!(rings > 1 && around.y0 - grown.y0 == rings, "{grown:?}");
    let less = GridRegion::new(
        around.x0 - (rings - 1),
        around.y0 - (rings - 1),
        (around.x1 + rings - 1).min(die.x1),
        (around.y1 + rings - 1).min(die.y1),
    );
    let smaller = db
        .load(&DiskFiles, &XrayOptions::new().with_region(less))
        .unwrap()
        .arch
        .build_graph();
    let (fewer_luts, fewer_carries) = (sites_of(&smaller, "lut"), sites_of(&smaller, "carry"));
    eprintln!("one ring fewer: {less:?}, {fewer_luts} lut and {fewer_carries} carry site(s)");
    assert!(
        fewer_luts < wanted_luts || fewer_carries < want,
        "{less:?} would have done: {fewer_luts} of {wanted_luts}, {fewer_carries} of {want}"
    );
    // So the same design asked of the region it was given fits.
    let needed: Vec<(String, usize)> = needed.iter().map(|(k, n)| ((*k).to_owned(), *n)).collect();
    assert_eq!(
        db.region_to_fit(&DiskFiles, grown, &larger_graph, &needed, 0)
            .unwrap(),
        None
    );

    // Block RAM is counted as the tables are, and wanted as counted: the
    // build this case is ("the design needs 72 bram36 site(s) and the part
    // has 45", of a part with 135) was refused by a region and not by a part.
    let rams = sites_of(&graph, "bram36");
    assert!(rams > 0 && rams < 72, "{rams}");
    let fitted = fit(&[("bram36", 72)]).expect("too few block RAMs");
    let (roomy, kind, want, had) = (fitted.region, fitted.kind, fitted.wanted, fitted.had);
    assert_eq!((kind.as_str(), want, had), ("bram36", 72, rams));
    assert!(roomy.area() < die.area(), "{roomy:?}");
    let with_rams = db
        .load(&DiskFiles, &XrayOptions::new().with_region(roomy))
        .unwrap()
        .arch
        .build_graph();
    eprintln!(
        "for 72 block RAMs: {roomy:?}, {} `bram36` site(s)",
        sites_of(&with_rams, "bram36")
    );
    assert!(sites_of(&with_rams, "bram36") >= 72);
    // And what the part has of them is known from the region: 135.
    assert_eq!(
        db.sites_reckoned(&DiskFiles, around, &graph, "bram36")
            .unwrap(),
        135
    );
    // The region that has them is enough however many times it was asked
    // for: a second asking sizes the next region more generously, and does
    // not want more of this one. (It did: 77 block RAMs were found short of
    // 72 and a quarter, and three loads later the die was loaded.)
    let needed_rams = [("bram36".to_owned(), 72)];
    for again in 0..3 {
        assert_eq!(
            db.region_to_fit(&DiskFiles, roomy, &with_rams, &needed_rams, again)
                .unwrap(),
            None,
            "asked {again} time(s) before"
        );
    }
    // A kind the region has none of is looked for where the region has not
    // looked: it grows to a sort of tile it has no example of. (This line
    // asserted `None` until 2026-12-03: such a kind was not looked for, and
    // the placer refused a design the die could hold.)
    let nowhere = [("no such kind".to_owned(), 3)];
    let first = fit(&[("no such kind", 3)]).expect("there are tiles it has not seen");
    assert_eq!(
        (first.kind.as_str(), first.wanted, first.had),
        ("no such kind", 3, 0)
    );
    assert!(first.region.area() > around.area(), "{:?}", first.region);
    // And that ends: a kind no tile holds is given up on once every sort of
    // tile is in the region, or the region is the die. The graph is the
    // first one throughout, which has none of the kind whatever is loaded.
    let (mut at, mut asked) = (first.region, 1);
    while let Some(next) = db
        .region_to_fit(&DiskFiles, at, &graph, &nowhere, asked)
        .unwrap()
    {
        assert!(
            next.region.area() > at.area(),
            "{:?} from {at:?}",
            next.region
        );
        at = next.region;
        asked += 1;
        assert!(asked < 16, "still growing at {at:?}");
    }
    eprintln!("a kind nothing holds: given up at {at:?} after {asked} region(s)");

    // The case that is for: a strip of the die with `SLICEL`s only, and a
    // design with a distributed RAM, whose sites are in a `SLICEM`.
    let strip = GridRegion::new(130, 100, 132, 140);
    let narrow = db
        .load(&DiskFiles, &XrayOptions::new().with_region(strip))
        .unwrap()
        .arch
        .build_graph();
    assert!(sites_of(&narrow, "lut") > 0);
    assert_eq!(sites_of(&narrow, "lutram"), 0, "the strip has a `SLICEM`");
    let wider = db
        .region_to_fit(&DiskFiles, strip, &narrow, &[("lutram".to_owned(), 4)], 0)
        .unwrap()
        .expect("a distributed RAM is looked for outside the strip");
    let found = db
        .load(&DiskFiles, &XrayOptions::new().with_region(wider.region))
        .unwrap()
        .arch
        .build_graph();
    eprintln!(
        "for a distributed RAM: {:?}, {} `lutram` site(s)",
        wider.region,
        sites_of(&found, "lutram")
    );
    assert!(sites_of(&found, "lutram") >= 4);

    // More than the part has is the whole die, and the whole die is not
    // asked for more: whether a design fits that is the placer's to say.
    let all = fit(&[("lut", 10_000_000)]).expect("the region is too small");
    assert_eq!(all.region, die);
    assert_eq!(
        db.region_to_fit(
            &DiskFiles,
            die,
            &graph,
            &[("lut".to_owned(), 10_000_000)],
            0
        )
        .unwrap(),
        None
    );
}

/// The whole XC7A100T loads with the options nobody changed, and what its
/// graph costs is printed: the figures `docs/fpga-xray.md` quotes.
///
/// `#[ignore]`d for the 5 GiB it allocates.
///
/// Would catch the default limit refusing the die again (it was 48 million
/// edges, and this is 77 million), and a graph whose pips or nodes no longer
/// number what the die has. Would not catch a graph that is wrong and the
/// same size.
#[test]
#[ignore = "allocates about 5 GiB; run it with --ignored"]
fn the_whole_xc7a100t_loads_under_the_default_limit() {
    let Some(root) = chipdb() else { return };
    let db = XrayDatabase::open(&DiskFiles, &root, DEVICE, &XrayOptions::new()).unwrap();
    let fabric = db.load(&DiskFiles, &XrayOptions::new()).unwrap();
    assert_eq!(fabric.stats.tiles_loaded, 30_932);
    let graph = fabric.arch.build_graph();
    eprintln!(
        "whole XC7A100T: {} node(s), {} pip(s) ({} declared edge(s) dropped at the grid's edge), \
         {} site(s), {} distinct bit pattern(s), {} MiB in the graph",
        graph.nodes.len(),
        graph.pips.len(),
        graph.dangling,
        graph.sites.len(),
        graph.bit_patterns(),
        graph.heap_bytes() / (1024 * 1024),
    );
    for (kind, count) in graph.site_counts() {
        eprintln!("  {count:>7} `{kind}`");
    }
    assert!(graph.pips.len() > 50_000_000, "{}", graph.pips.len());
    assert!(graph.nodes.len() > 8_000_000, "{}", graph.nodes.len());
    assert_eq!(sites_of(&graph, "lut"), 63_400);
}

/// `h264_dec`, 42 000 lookup tables of the part's 63 400, built with no
/// `--region` and no `--max-pips`: the flow finds that the pins'
/// neighbourhood is too small, loads what the design wants, and the
/// bitstream it writes decodes back whole.
///
/// `#[ignore]`d for what it costs: over an hour, and 7 GiB. It asserts
/// nothing about how long.
///
/// Would catch: the command line not growing the region (the build then
/// stops in placement, as it did), the loader refusing the size it grew to,
/// a signal left unrouted, a set bit the database cannot name, and an arc
/// lit that the router did not choose. Would not catch a design that
/// routes and does not meet its clock: this one does not, and that is not
/// asserted either way.
#[test]
#[ignore = "places and routes two thirds of an XC7A100T: over an hour, and 7 GiB"]
fn the_whole_decoder_routes_with_no_region_named() {
    let Some(root) = chipdb() else { return };
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join("whole_decoder");
    let _ = std::fs::remove_dir_all(&out);
    std::fs::create_dir_all(&out).unwrap();
    let mut sources = vec![
        here.join("testdata/ip/h264_dec_fpga.v"),
        here.join("ip/memory/sdram_burst/rtl/frame_addr.v"),
    ];
    for dir in ["h264_parse", "h264_inter", "h264_recon", "h264_dec"] {
        let mut files: Vec<_> = std::fs::read_dir(here.join("ip/video").join(dir).join("rtl"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|e| e == "v"))
            .collect();
        files.sort();
        sources.extend(files);
    }
    let run = std::process::Command::new(env!("CARGO_BIN_EXE_reticle"))
        .args(["fpga", "--device", DEVICE, "--chipdb", &root])
        .args(["--top", "h264_dec_fpga", "--speed-grade", "2"])
        .args(["--timing-driven", "--timing"])
        .arg("--constraints")
        .arg(here.join("testdata/ip/h264_dec_fpga.xdc"))
        .arg("--output-dir")
        .arg(&out)
        .arg("--bitstream")
        .arg(out.join("dec.bit"))
        .args(&sources)
        .output()
        .expect("the reticle binary runs");
    let log = format!("{}\n{}", run.status, String::from_utf8_lossy(&run.stderr));
    eprintln!("{log}");
    assert!(run.status.success(), "{log}");
    for said in [
        "site(s) and the design wants",
        " 0 bit(s) unexplained, 0 tile(s) with no segbits file",
        "the interconnect arcs those bits select are exactly the ones the router chose",
    ] {
        assert!(log.contains(said), "nothing said `{said}`");
    }
    // Every signal with a reader, routed: `N of N`.
    let routed = log
        .lines()
        .find_map(|line| line.strip_suffix(" signal(s) with a reader routed"))
        .and_then(|line| line.strip_prefix("note: "))
        .expect("the count of routed signals");
    let (done, of) = routed.split_once(" of ").unwrap();
    assert_eq!(done, of, "{routed}");
}

/// The N64 RDP behind its four-pin harness, `ip/video/n64_rdp/README.md`'s
/// command at `--place-seed 1`, routes on the placement it was given: with
/// `--route-attempts 1` a route that does not converge fails the build rather
/// than placing again with the next seed, which is what hid this.
///
/// `#[ignore]`d for what it costs: about four minutes and 1.8 GiB. It asserts
/// nothing about how long, nor about the clock.
///
/// Would catch: the defect of 2026-12-09, a constant zero built as one lookup
/// table and routed to ten pins of a `RAM32M` through a tile with no wire left,
/// taking `BYP_ALT0`, a flip-flop's only way in, for 100 passes; and the
/// first remedy's own fault, a flip-flop seated on a bypass input the RAM's
/// tied data bit holds ("no path exists ... `tg_c`"). Would not catch either
/// at another seed or in another design: the placement is what made the tile
/// full, and a change anywhere before the router changes the placement. The
/// mechanisms have tests of their own, which do not depend on one:
/// `place`'s `a_distributed_rams_constant_data_bit_keeps_its_wire` and
/// `fpga_xray_lutram_vivado`'s `a_rams_constant_address_is_grounded_beside_it`.
/// Since the same day it also asserts that the flip-flops whose data is a
/// constant are tied on their bypass input rather than routed from that table
/// (`xray::ffdata`), whose own tests are `place`'s
/// `a_flip_flops_constant_data_keeps_its_bypass_input` and
/// `a_tie_counts_on_no_way_through_a_table`, and `fpga_xray_ffdata`.
#[test]
#[ignore = "places and routes the N64 RDP: about four minutes and 1.8 GiB"]
fn the_rdp_routes_at_seed_1_without_placing_again() {
    let Some(root) = chipdb() else { return };
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join("rdp_seed_1");
    let _ = std::fs::remove_dir_all(&out);
    std::fs::create_dir_all(&out).unwrap();
    let run = std::process::Command::new(env!("CARGO_BIN_EXE_reticle"))
        .args(["fpga", "--device", DEVICE, "--chipdb", &root])
        .args(["--top", "n64_rdp_timing", "--speed-grade", "2"])
        .args(["--timing-driven", "--place-effort", "1"])
        .args(["--place-seed", "1", "--route-attempts", "1"])
        // The placement of 2026-12-09, which the seed chose then.
        .args(["--place-global", "auto", "--place-refine", "anneal"])
        .arg("--constraints")
        .arg(here.join("testdata/ip/n64_rdp_timing.rcf"))
        .arg("--output-dir")
        .arg(&out)
        .arg("--bitstream")
        .arg(out.join("harness.bit"))
        .arg(here.join("testdata/ip/n64_rdp_timing.v"))
        .arg(here.join("ip/video/n64_rdp/rtl/n64_rdp.v"))
        .output()
        .expect("the reticle binary runs");
    let log = format!("{}\n{}", run.status, String::from_utf8_lossy(&run.stderr));
    eprintln!("{log}");
    assert!(run.status.success(), "{log}");
    for said in [
        " 0 bit(s) unexplained, 0 tile(s) with no segbits file",
        "the interconnect arcs those bits select are exactly the ones the router chose",
        "distributed RAM input(s) tied to zero over a ground fan",
        "flip-flop data input(s) tied to zero on their lane's bypass input",
    ] {
        assert!(log.contains(said), "nothing said `{said}`");
    }
    let routed = log
        .lines()
        .find_map(|line| line.strip_suffix(" signal(s) with a reader routed"))
        .and_then(|line| line.strip_prefix("note: "))
        .expect("the count of routed signals");
    let (done, of) = routed.split_once(" of ").unwrap();
    assert_eq!(done, of, "{routed}");
}

/// How many nodes a few pips from `start` reach, forwards or backwards, up
/// to a few dozen: an independent reading of whether a pin is wired to
/// anything, which knows nothing of tile types or of `tileconn.json`.
fn reach(graph: &reticle::fpga::arch::RoutingGraph, start: u32, forward: bool) -> usize {
    let mut seen = std::collections::HashSet::from([start]);
    let mut frontier = vec![start];
    for _ in 0..6 {
        let mut next = Vec::new();
        for node in frontier {
            let pips = if forward {
                graph.outgoing(node)
            } else {
                graph.incoming(node)
            };
            for pip in pips {
                let pip = graph.pip(*pip);
                let to = if forward { pip.to } else { pip.from };
                if seen.insert(to) {
                    next.push(to);
                }
            }
        }
        frontier = next;
        if seen.len() > 64 {
            break;
        }
    }
    seen.len()
}

/// Per site kind, how many pins of each site reach next to nothing either
/// way, as (the least of any site, the most, how many sites).
fn stranded_pins(
    graph: &reticle::fpga::arch::RoutingGraph,
) -> BTreeMap<String, (usize, usize, usize)> {
    let mut out: BTreeMap<String, (usize, usize, usize)> = BTreeMap::new();
    for site in &graph.sites {
        if !matches!(site.kind.as_str(), "lut" | "ff" | "bram36" | "dsp") {
            continue;
        }
        let stranded = site
            .pins
            .iter()
            .filter(|(_, n)| reach(graph, *n, true) < 8 && reach(graph, *n, false) < 8)
            .count();
        let entry = out.entry(site.kind.clone()).or_insert((usize::MAX, 0, 0));
        *entry = (entry.0.min(stranded), entry.1.max(stranded), entry.2 + 1);
    }
    out
}

/// **A site whose interconnect the region's edge leaves outside is taken out
/// of use, and what is left is all wired.** A region that begins at grid
/// column 33, a logic column whose interconnect is column 32, at row 29,
/// two rows into a block RAM and a DSP tile, and ends at column 120, one
/// past a DSP column whose interconnect is two further on.
///
/// The N64 console's build (2026-12-03) was given a region that began at
/// column 33: it placed for twenty minutes and then routed 0 of 41 760
/// signals, "no path exists from the driver of ... to `$lut45432.I1[0]`".
///
/// As loaded, the region has lookup tables every pin of which reaches
/// nothing, which is the defect, shown without the fix. With the cut tiles
/// closed, every lookup table and flip-flop left has every pin wired, and
/// every block RAM and DSP block left has as few unwired pins as the best of
/// its kind (a DSP block's cascade pins reach nothing in any region). The
/// whole die has no cut tile at all, so a design that loads it loses nothing.
///
/// Would catch: the closing gone or not reaching a kind; a rule that misses
/// a column's interconnect on either side, or a tall tile's rows; a rule so
/// wide that it closes sites of the whole die. The reading of what is wired
/// is a walk of the graph and shares nothing with the rule it checks. Would
/// not catch a site wired to interconnect that is itself cut off further
/// out (a region one tile wide), nor a clock that cannot reach a register,
/// which is another check's.
#[test]
fn a_site_cut_off_from_its_interconnect_is_closed() {
    let Some(root) = chipdb() else { return };
    let db = XrayDatabase::open(&DiskFiles, &root, DEVICE, &XrayOptions::new()).unwrap();
    let region = GridRegion::new(33, 29, 120, 99);
    let mut graph = db
        .load(&DiskFiles, &XrayOptions::new().with_region(region))
        .unwrap()
        .arch
        .build_graph();
    let before = stranded_pins(&graph);
    eprintln!("as loaded: {before:?}");
    assert!(
        before["lut"].1 >= 6,
        "no lookup table is cut off: {before:?}"
    );
    assert!(before["bram36"].1 > before["bram36"].0, "{before:?}");
    assert!(before["dsp"].1 > before["dsp"].0, "{before:?}");

    let cut = db.cut_tiles(&DiskFiles, region).unwrap();
    let closed = reticle::fpga::xray::close_cut_sites(&mut graph, &cut);
    let after = stranded_pins(&graph);
    eprintln!(
        "{} tile(s) cut, {closed} site(s) closed: {after:?}",
        cut.len()
    );
    assert!(closed > 0);
    assert_eq!((after["lut"].0, after["lut"].1), (0, 0), "{after:?}");
    assert_eq!((after["ff"].0, after["ff"].1), (0, 0), "{after:?}");
    for kind in ["bram36", "dsp"] {
        assert_eq!(after[kind].0, before[kind].0, "{kind}: {after:?}");
        assert_eq!(after[kind].1, after[kind].0, "{kind}: {after:?}");
        assert!(
            after[kind].2 > 0 && after[kind].2 < before[kind].2,
            "{kind}"
        );
    }
    // Most of the region is untouched: one column of logic, one of DSP
    // blocks and a row of tall tiles.
    assert!(after["lut"].2 * 10 > before["lut"].2 * 9, "{after:?}");

    let die = db.whole_die(&DiskFiles).unwrap();
    assert!(db.cut_tiles(&DiskFiles, die).unwrap().is_empty());
}
