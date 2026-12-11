//! The 7-series node delays a timing-driven route weighs, against the
//! database they are read from.
//!
//! Skips without the Project X-Ray database, as every `fpga_xray` test
//! does: `reticle fetch prjxray-db` puts the pinned copy where this looks.

#![cfg(feature = "fpga")]

use std::path::Path;

use reticle::fpga::xray::{
    DelayModel, GridRegion, SpeedGrade, UNTIMED_PIP_PS, XrayDatabase, XrayOptions,
};
use reticle::ir::memfile::FileProvider;

/// The part the region is cut from, as `tests/fpga_xray_joins.rs` has it.
const DEVICE: &str = "xc7a35t-cpg236";

struct DiskFiles;

impl FileProvider for DiskFiles {
    fn read_file(&self, path: &str) -> Option<String> {
        std::fs::read_to_string(path).ok()
    }
}

/// The database root, or `None` with a line saying what is missing: the
/// same search `tests/fpga_xray.rs` makes.
fn chipdb() -> Option<String> {
    let probe = "artix7/tile_type_INT_L.json";
    if let Ok(root) = std::env::var("RETICLE_CHIPDB") {
        if Path::new(&format!("{root}/{probe}")).exists() {
            return Some(root);
        }
        eprintln!("skipped: RETICLE_CHIPDB is `{root}` but `{root}/{probe}` is not there");
        return None;
    }
    let var = |v| std::env::var(v).ok().filter(|s: &String| !s.is_empty());
    let cache = var("XDG_CACHE_HOME")
        .or_else(|| var("LOCALAPPDATA").filter(|_| cfg!(windows)))
        .map(|d| format!("{d}/reticle"))
        .or_else(|| var("HOME").map(|h| format!("{h}/.cache/reticle")));
    let dir = cache.map(|c| format!("{c}/prjxray-db/0a0addedd73e7e4139d52a6d8db4258763e0f1f3"));
    match dir {
        Some(dir) if Path::new(&format!("{dir}/{probe}")).is_file() => Some(dir),
        _ => {
            eprintln!(
                "skipped: needs a Project X-Ray database; run `reticle fetch prjxray-db` \
                 or set RETICLE_CHIPDB to a prjxray-db checkout"
            );
            None
        }
    }
}

/// **A node costs the delay of the pip into it, as the database times
/// it.** Over a corner of the 50T-sized grid `tests/fpga_xray_joins.rs`
/// loads: for each of four `INT_L` wires, every node of it costs the
/// largest delay `tile_type_INT_L.json` gives a pip into it, read here
/// independently of the loader (0.165 ns into `EE4BEG0`, also read by
/// hand off the file). A wire whose largest delay is the untimed
/// stand-in's 0.175 ns — `CLK_L0` is, by coincidence — could not tell a
/// delay read from one missed, so it is not counted.
///
/// **And a bit-less pip costs what the file says, which is nothing for
/// a join.** An `INT_L` node only bit-less pips enter costs the largest
/// delay the file gives a pip into its wire: 0.178 ns into `BYP_BOUNCE0`,
/// which an always-on buffer drives (read by hand too), and nothing for
/// the pieces of a wire the loader joins across tiles, which the file
/// does not list. Both kinds must be seen. Every bit-less pip once cost
/// nothing, and a timing-driven route on the Husky Plus took a USB data
/// lane up thirty-five tiles of bounces that were free but for the tile
/// charge. The lane read back as zero.
///
/// Would catch the delays not read (every node at the stand-in), the
/// wrong tile type's file read, the wrong corner taken, a fixed buffer
/// left free, or a join charged the stand-in; would not catch the
/// database's delays being wrong about the part, nor a buffer outside
/// `INT_L`.
#[test]
fn a_node_costs_the_delay_of_the_pip_into_it() {
    let Some(root) = chipdb() else { return };
    let db = XrayDatabase::open(&DiskFiles, &root, DEVICE, &XrayOptions::new()).unwrap();
    let mut options = XrayOptions::new();
    options.region = Some(GridRegion::new(0, 120, 24, 160));
    let fabric = db.load(&DiskFiles, &options).unwrap();
    let graph = fabric.arch.build_graph();
    let delays = db
        .node_delays(
            &DiskFiles,
            &fabric.arch,
            &graph,
            DelayModel::Legacy,
            SpeedGrade::Three,
        )
        .unwrap();
    assert_eq!(delays.len(), graph.nodes.len());

    let text = std::fs::read_to_string(format!("{root}/artix7/tile_type_INT_L.json")).unwrap();
    let json = reticle::json::Json::parse(&text).unwrap();
    let pips = json
        .get("pips")
        .and_then(reticle::json::Json::as_object)
        .unwrap();
    let largest_into = |wire: &str| -> u32 {
        let ns = pips
            .iter()
            .filter(|(_, p)| p.get("dst_wire").and_then(reticle::json::Json::as_str) == Some(wire))
            .filter_map(|(_, p)| {
                p.get("src_to_dst")?
                    .get("delay")?
                    .as_array()?
                    .get(3)?
                    .as_str()?
                    .parse::<f64>()
                    .ok()
            })
            .fold(0.0f64, f64::max);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let ps = (ns * 1000.0).round() as u32;
        ps
    };
    assert_eq!(largest_into("EE4BEG0"), 165);

    let mut checked = 0;
    for name in ["EE4BEG0", "NN6BEG0", "SW2BEG1", "IMUX_L10"] {
        let want = largest_into(name);
        if want == 0 || want == UNTIMED_PIP_PS {
            continue;
        }
        for (index, wire) in graph.nodes.iter().enumerate() {
            let tile_type = fabric
                .arch
                .tile_index_at(wire.tile.0, wire.tile.1)
                .map(|t| fabric.arch.tile_types[t].name.as_str());
            if tile_type == Some("INT_L") && wire.name == name {
                assert_eq!(delays[index], want, "INT_L {:?} {name}", wire.tile);
                checked += 1;
            }
        }
    }
    assert!(checked > 40, "only {checked} nodes checked");
    assert_eq!(largest_into("BYP_BOUNCE0"), 178);

    let mut known: std::collections::HashMap<String, u32> = std::collections::HashMap::new();
    let (mut buffers, mut joins) = (0, 0);
    for (index, wire) in graph.nodes.iter().enumerate() {
        let id = u32::try_from(index).unwrap();
        let into = graph.incoming(id);
        let tile_type = fabric
            .arch
            .tile_index_at(wire.tile.0, wire.tile.1)
            .map(|t| fabric.arch.tile_types[t].name.as_str());
        if into.is_empty()
            || tile_type != Some("INT_L")
            || !into.iter().all(|p| graph.pip_bits(*p).is_empty())
        {
            continue;
        }
        let want = *known
            .entry(wire.name.clone())
            .or_insert_with(|| largest_into(&wire.name));
        assert_eq!(
            delays[index], want,
            "INT_L {:?} {} is entered by bit-less pips only",
            wire.tile, wire.name
        );
        if want == 0 {
            joins += 1;
        } else {
            buffers += 1;
        }
    }
    assert!(
        buffers > 40 && joins > 40,
        "{buffers} buffered and {joins} joined nodes checked"
    );
}

/// **With the model fitted to Vivado, a wire costs its class's figure where a
/// pip in its own tile enters it, and nothing where a join does.** Over the
/// same corner: every node of an interconnect tile's `IMUX`, `SL1BEG` or
/// `NN6BEG` wires, on either side, costs what `xray::delay` says of `INT:IMUX`,
/// `INT:SL1BEG` and `INT:NN6BEG`; every node of a slice tile's lookup table
/// input `CLBLL_LL_A3` or `CLBLL_L_A6` costs its own pin's figure, which is not
/// the same for the two; and an interconnect node only joins enter costs
/// nothing. At grade 3 and at grade 1, each by its own column of the table.
///
/// Would catch the class looked up with the wrong tile type, a side's wires not
/// matched (`IMUX_L10` against `IMUX10`), a join charged the class of the wire
/// it continues, the legacy delays returned for this model, or one grade's
/// column read for another's (every class is slower at grade 1); would not catch
/// a figure in the table that is wrong, which `tests/fpga_xray_delay.rs` holds
/// against Vivado's.
#[test]
fn a_node_costs_its_class_under_the_vivado_model() {
    use reticle::fpga::xray::delay;
    let Some(root) = chipdb() else { return };
    let db = XrayDatabase::open(&DiskFiles, &root, DEVICE, &XrayOptions::new()).unwrap();
    let mut options = XrayOptions::new();
    options.region = Some(GridRegion::new(0, 120, 24, 160));
    let fabric = db.load(&DiskFiles, &options).unwrap();
    let graph = fabric.arch.build_graph();
    for grade in [SpeedGrade::Three, SpeedGrade::One] {
        let delays = db
            .node_delays(&DiskFiles, &fabric.arch, &graph, DelayModel::Vivado, grade)
            .unwrap();
        let class = |name: &str| delay::class_ps(name, grade).unwrap();
        assert_ne!(class("CLBLL:LL_A3"), class("CLBLL:L_A6"));
        let mut seen = std::collections::BTreeMap::new();
        let mut joins = 0;
        for (index, wire) in graph.nodes.iter().enumerate() {
            let Some(t) = fabric.arch.tile_index_at(wire.tile.0, wire.tile.1) else {
                continue;
            };
            let tile_type = fabric.arch.tile_types[t].name.as_str();
            let id = u32::try_from(index).unwrap();
            let into = graph.incoming(id);
            let from_here = into
                .iter()
                .any(|p| graph.wire(graph.pip(*p).from).tile == wire.tile);
            if !into.is_empty() && !from_here && tile_type.starts_with("INT_") {
                assert_eq!(
                    delays[index], 0,
                    "{tile_type} {:?} {}",
                    wire.tile, wire.name
                );
                joins += 1;
                continue;
            }
            if !from_here {
                continue;
            }
            let stem = wire.name.trim_end_matches(|c: char| c.is_ascii_digit());
            let want = match (tile_type, stem) {
                ("INT_L", "IMUX_L") | ("INT_R", "IMUX") => class("INT:IMUX"),
                ("INT_L" | "INT_R", "SL1BEG") => class("INT:SL1BEG"),
                ("INT_L" | "INT_R", "NN6BEG") => class("INT:NN6BEG"),
                ("CLBLL_L" | "CLBLL_R", _) if wire.name == "CLBLL_LL_A3" => class("CLBLL:LL_A3"),
                ("CLBLL_L" | "CLBLL_R", _) if wire.name == "CLBLL_L_A6" => class("CLBLL:L_A6"),
                _ => continue,
            };
            assert_eq!(
                delays[index], want,
                "{tile_type} {:?} {}",
                wire.tile, wire.name
            );
            *seen.entry(format!("{tile_type} {stem}")).or_insert(0) += 1;
        }
        assert!(seen.len() >= 8, "{seen:?}");
        assert!(seen.values().all(|n| *n > 5), "{seen:?}");
        assert!(joins > 100, "{joins} joined nodes");
    }
}

/// **With the model fitted to Vivado, a slice's `DMUX` costs nothing, as its
/// `AMUX` does; with the legacy model it costs prjxray's `COUT ->> DMUX`.**
/// Over the same corner, every node of a slice tile's `DMUX` wire (both
/// slices, `CLBLL` and `CLBLM`) at grades 3 and 1, and the same nodes under
/// the legacy model, each at least the pip's 0.305 ns less a picosecond.
/// The pip is a carry's last carry out leaving its slice, and a node's delay
/// is the dearest pip into it, so it made `DMUX` cost 0.19 ns at grade 3
/// whatever left by it: Reticle's figure over Vivado's was +0.189 ns on 476
/// connections a `D5FF` or a sum drove through `DMUX`, against -0.02 through
/// the other three (`docs/fpga-vivado-parity.md`, "The other `MUX`
/// outputs"). The carry's sinks are charged it instead
/// (`xray::timing::MuxOut::carry_co3`).
///
/// Would catch the pip charged to the node again under the fitted model, and
/// the legacy model's delays changed; would not catch the figure the carry's
/// sinks are charged being wrong, which only Vivado's timer asks.
#[test]
fn a_slices_dmux_costs_nothing_under_the_vivado_model() {
    let Some(root) = chipdb() else { return };
    let db = XrayDatabase::open(&DiskFiles, &root, DEVICE, &XrayOptions::new()).unwrap();
    let mut options = XrayOptions::new();
    options.region = Some(GridRegion::new(0, 120, 24, 160));
    let fabric = db.load(&DiskFiles, &options).unwrap();
    let graph = fabric.arch.build_graph();
    let dmux: Vec<usize> = graph
        .nodes
        .iter()
        .enumerate()
        .filter(|(_, wire)| {
            matches!(
                wire.name.as_str(),
                "CLBLL_L_DMUX" | "CLBLL_LL_DMUX" | "CLBLM_L_DMUX" | "CLBLM_M_DMUX"
            )
        })
        .map(|(index, _)| index)
        .collect();
    let kinds: std::collections::BTreeSet<&str> =
        dmux.iter().map(|n| graph.nodes[*n].name.as_str()).collect();
    assert_eq!(kinds.len(), 4, "{kinds:?}");
    for grade in [SpeedGrade::Three, SpeedGrade::One] {
        let delays = db
            .node_delays(&DiskFiles, &fabric.arch, &graph, DelayModel::Vivado, grade)
            .unwrap();
        for n in &dmux {
            assert_eq!(
                delays[*n], 0,
                "{:?} {}",
                graph.nodes[*n].tile, graph.nodes[*n].name
            );
        }
    }
    let legacy = db
        .node_delays(
            &DiskFiles,
            &fabric.arch,
            &graph,
            DelayModel::Legacy,
            SpeedGrade::Three,
        )
        .unwrap();
    for n in &dmux {
        assert!(
            legacy[*n] >= 299,
            "{:?} {} {}",
            graph.nodes[*n].tile,
            graph.nodes[*n].name,
            legacy[*n]
        );
    }
}

/// What `reticle fpga` prints of a timing-driven build of the Basys 3's blink
/// (`examples/basys3/`, a 10 ns clock on the `xc7a35t-cpg236`, whose device
/// declares grade 1), with `extra` arguments: its standard error.
fn blink(root: &str, name: &str, extra: &[&str]) -> String {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let dir = std::env::temp_dir().join(format!("reticle_grade_{}_{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let run = std::process::Command::new(env!("CARGO_BIN_EXE_reticle"))
        .args([
            "fpga",
            "--device",
            DEVICE,
            "--timing-driven",
            "--offline",
            "--chipdb",
            root,
        ])
        .args(extra)
        .arg("--constraints")
        .arg(manifest.join("examples/basys3/blink.rcf"))
        .arg("--output-dir")
        .arg(&dir)
        .arg("--bitstream")
        .arg(dir.join("blink.bit"))
        .arg(manifest.join("examples/basys3/blink.v"))
        .output()
        .expect("failed to run the reticle binary");
    let err = String::from_utf8_lossy(&run.stderr).into_owned();
    assert!(run.status.success(), "{err}");
    let _ = std::fs::remove_dir_all(dir);
    err
}

/// The first placement estimate of `sys` in `err`, ns.
fn first_estimate(err: &str) -> f64 {
    let line = err
        .lines()
        .find(|l| l.contains("placement timing estimate, round 0"))
        .unwrap_or_else(|| panic!("no estimate in {err}"));
    let at = line.find("sys ").unwrap() + 4;
    line[at..]
        .split_whitespace()
        .next()
        .unwrap()
        .parse()
        .unwrap()
}

/// **A grade-1 part constrained at 10 ns is timed by grade 1's figures against
/// its 10 ns, and `--speed-grade` changes the figures and not the period; the
/// legacy model has no grade.** The Basys 3's blink, built at its device's
/// grade and at `--speed-grade 3`: both are timed against `of 10 ns`, the
/// first says it is timed at grade 1, and its first placement estimate, of the
/// same netlist placed the same way before timing steers it, is 1.25 to 1.55
/// times grade 3's (Vivado's own grade 1 is 1.34 times its grade 3 in a cell
/// and 1.40 in a connection: `docs/fpga-vivado-parity.md`, "Speed grades").
/// Under `--delay-model legacy` the two grades' estimates are the same.
///
/// Would catch the grade not reaching the model from the command line or the
/// device (the two estimates equal), the period scaled with the figures, or
/// the legacy model given a grade, which would move the Husky's measured
/// builds; would not catch a grade's figures being wrong, which the
/// comparisons with Vivado's timer are for.
#[test]
fn a_grade_one_part_is_timed_by_grade_ones_figures() {
    let Some(root) = chipdb() else { return };
    let one = blink(&root, "one", &[]);
    let three = blink(&root, "three", &["--speed-grade", "3"]);
    assert!(
        one.contains("timed at speed grade 1 (the device's)"),
        "{one}"
    );
    assert!(
        three.contains("timed at speed grade 3 (--speed-grade)"),
        "{three}"
    );
    for err in [&one, &three] {
        assert!(
            err.contains("routed timing estimate: sys") && err.contains("of 10 ns"),
            "{err}"
        );
    }
    let ratio = first_estimate(&one) / first_estimate(&three);
    assert!(
        (1.25..=1.55).contains(&ratio),
        "grade 1 over grade 3: {ratio:.3}"
    );
    let legacy_one = blink(
        &root,
        "legacy1",
        &["--delay-model", "legacy", "--speed-grade", "1"],
    );
    let legacy_three = blink(
        &root,
        "legacy3",
        &["--delay-model", "legacy", "--speed-grade", "3"],
    );
    assert_eq!(first_estimate(&legacy_one), first_estimate(&legacy_three));
    assert!(!legacy_one.contains("timed at speed grade"), "{legacy_one}");
}

/// The Basys 3's blink as [`blink`] builds it, but with its clock at
/// `period` ns: its standard error.
fn blink_at(root: &str, name: &str, period: &str) -> String {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let dir = std::env::temp_dir().join(format!("reticle_period_{}_{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let rcf = dir.join("blink.rcf");
    std::fs::write(
        &rcf,
        format!(
            "set_io -io_standard LVCMOS33 clk W5\nset_io -io_standard LVCMOS33 led U16\n\
             create_clock -name sys -period {period} clk\nclock_domain sys clk\n"
        ),
    )
    .unwrap();
    let run = std::process::Command::new(env!("CARGO_BIN_EXE_reticle"))
        .args(["fpga", "--device", DEVICE, "--timing-driven", "--offline"])
        .args(["--chipdb", root])
        .arg("--constraints")
        .arg(&rcf)
        .arg("--output-dir")
        .arg(&dir)
        .arg("--bitstream")
        .arg(dir.join("blink.bit"))
        .arg(manifest.join("examples/basys3/blink.v"))
        .output()
        .expect("failed to run the reticle binary");
    let err = String::from_utf8_lossy(&run.stderr).into_owned();
    assert!(run.status.success(), "{err}");
    let _ = std::fs::remove_dir_all(dir);
    err
}

/// **A route that misses its period by more than half is not routed a second
/// time, and one within that is treated as it was.** Blink routes at two to
/// three nanoseconds: at a 1 ns clock that is past one and a half periods
/// (`xray::SECOND_ROUTE_WITHIN`), so its cells are not given other bels and
/// the build says so; at 10 ns nothing is skipped. Both write a bitstream
/// every bit of which decodes, with the arcs the router's.
///
/// Would catch the skip gone (the decoder's second route was 985 s thrown
/// away), the skip applied to a design near or inside its period, and a
/// skipped build left without its checks. Would not catch 1.5 being the wrong
/// ratio: that came from three builds, and is `SECOND_ROUTE_WITHIN`'s to say.
#[test]
fn a_route_far_past_its_period_is_not_routed_again() {
    let Some(root) = chipdb() else { return };
    let far = blink_at(&root, "far", "1.0");
    let near = blink_at(&root, "near", "10.0");
    let skipped = "its cells are not given other bels and it is not routed again";
    assert!(far.contains(skipped), "{far}");
    assert!(!far.contains("given other bels of their tiles"), "{far}");
    assert!(!near.contains(skipped), "{near}");
    for err in [&far, &near] {
        assert!(
            err.contains(" 0 bit(s) unexplained, 0 tile(s) with no segbits file"),
            "{err}"
        );
        assert!(
            err.contains("the interconnect arcs those bits select are exactly the ones"),
            "{err}"
        );
    }
}

/// **A `--region` that covers part of a clock region without its clock row is
/// given the row, and the design in it is clocked.** The Basys 3's blink with
/// its counter held to rows 88 to 100 (a constraint's `region`), which are in
/// the clock region of rows 53 to 104, and `--region 0,86,114,156`, which
/// has that clock region's rows from 86 down and not its `HCLK` row, 78.
///
/// The binary before this change built exactly this and stopped with "0 of
/// 86 signal(s) with a reader routed ... no path exists from the driver of
/// `clk$gb` to `count$ff$ff0.C[0]`" (run by hand, 2026-12-03). That cannot
/// be run here, so the failure is shown the way it can be: the region as
/// given holds flip-flop sites in those rows and no tile of row 78 at all,
/// and `region_with_clock_rows` says it wants one. Then the build: it says
/// what it loaded instead, routes every signal with all 26 clock pins on the
/// network, and both checks hold.
///
/// Would catch the rows not added to a region from the command line, the
/// note gone, and a clock taken over general wiring for want of them. Would
/// not catch a region cut from its clock *column* (the spine and the
/// buffers), which nothing adds: such a build still fails in routing.
#[test]
fn a_region_without_its_clock_row_is_given_it() {
    use reticle::fpga::xray::{GridRegion, XrayDatabase, XrayOptions};
    let Some(root) = chipdb() else { return };
    let given = GridRegion::new(0, 86, 114, 156);
    let db = XrayDatabase::open(&DiskFiles, &root, DEVICE, &XrayOptions::new()).unwrap();
    let rows = db.region_with_clock_rows(&DiskFiles, given).unwrap();
    assert_eq!(rows, GridRegion::new(0, 78, 114, 156));
    let cut = db
        .load(&DiskFiles, &XrayOptions::new().with_region(given))
        .unwrap()
        .arch
        .build_graph();
    assert!(
        cut.sites
            .iter()
            .any(|s| s.kind == "ff" && (88..=100).contains(&s.tile.1)),
        "no flip-flop site in the rows the counter is held to"
    );
    assert!(cut.nodes.iter().all(|n| n.global || n.tile.1 != 78));

    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let dir = std::env::temp_dir().join(format!("reticle_clock_row_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let rcf = dir.join("blink.rcf");
    std::fs::write(
        &rcf,
        "set_io -io_standard LVCMOS33 clk W5\nset_io -io_standard LVCMOS33 led U16\n\
         create_clock -name sys -period 10.0 clk\nclock_domain sys clk\n\
         region up 20 88 100 100\nassign count* region up\n",
    )
    .unwrap();
    let run = std::process::Command::new(env!("CARGO_BIN_EXE_reticle"))
        .args(["fpga", "--device", DEVICE, "--offline", "--chipdb", &root])
        // Untimed, as written: docs/fpga.md, "Timing-driven by default".
        .arg("--no-timing-driven")
        .args(["--region", "0,86,114,156"])
        .arg("--constraints")
        .arg(&rcf)
        .arg("--output-dir")
        .arg(&dir)
        .arg("--bitstream")
        .arg(dir.join("blink.bit"))
        .arg(manifest.join("examples/basys3/blink.v"))
        .output()
        .expect("failed to run the reticle binary");
    let err = String::from_utf8_lossy(&run.stderr).into_owned();
    let _ = std::fs::remove_dir_all(dir);
    assert!(run.status.success(), "{err}");
    for said in [
        "`--region` 0,86 to 114,156 covers part of a clock region without its clock row; \
         loading 0,78 to 114,156",
        "86 of 86 signal(s) with a reader routed",
        "26 of 26 clock pin(s) a global buffer drives arrived on the global clock network",
        " 0 bit(s) unexplained, 0 tile(s) with no segbits file",
        "the interconnect arcs those bits select are exactly the ones the router chose",
    ] {
        assert!(err.contains(said), "nothing said `{said}`:\n{err}");
    }
}
