//! A clock pad straight into a 7-series PLL: the road through the clock
//! management tile is marked used, or the PLL never sees its reference.
//!
//! Skips without the Project X-Ray database, as every `fpga_xray` test
//! does: `reticle fetch prjxray-db` puts the pinned copy where this looks.
//!
//! # What happened on a part
//!
//! `examples/basys3/iso_display_pad.v` takes the Basys 3's oscillator on
//! `W5` into a `clock_mhz` PLL and clocks nothing else with it, so the pad's
//! `CCIO0` goes through `HCLK_CMT_L_X106Y26` onto
//! `HCLK_CMT_MUX_PLLE2_CLKIN1` and from there to the PLL, with no global
//! buffer on the way. From afd6f413 (2026-11-20) that pip no longer set
//! `HCLK_CMT_CCIO0_USED`: the rule meant "used on its way into the clock
//! backbone or the managers" and named only the backbone's pips. Built so,
//! the design configured, raised `DONE` and said nothing at all on its
//! serial port (2026-12-11, `docs/card-bench.md`). The same placement and
//! routing with that one feature set — the only difference between the two
//! bitstreams' decodes — answered at once. So the bit is not cosmetic on a
//! part: without it the PLL has no reference and the design never leaves
//! reset.
//!
//! # What it would and would not catch
//!
//! It would catch the `USED` bit dropped again from a pad's road into a
//! PLL's or an MMCM's input mux, which is what happened. It asks the small
//! design here to take that road, and fails rather than passing vacuously if
//! a change to placement or routing sends the reference another way. It
//! would not catch a `USED` bit that a part needs elsewhere and Vivado's
//! rule leaves off (the `BUFMRCE` road of afd6f413 is the one this flow
//! deliberately leaves without it), nor anything about whether the PLL
//! locks: what locks is the board run above.

#![cfg(all(feature = "fpga", feature = "cli"))]

use std::path::Path;
use std::process::Command;

use reticle::fpga::xc7;
use reticle::fpga::xray::{XrayDatabase, XrayOptions};
use reticle::ir::memfile::FileProvider;

struct DiskFiles;

impl FileProvider for DiskFiles {
    fn read_file(&self, path: &str) -> Option<String> {
        std::fs::read_to_string(path).ok()
    }
}

const DEVICE: &str = "xc7a35t-cpg236";

/// The database root, or `None` with a line saying what is missing. The
/// same search as `tests/fpga_xray.rs`.
fn chipdb() -> Option<String> {
    let probe = "artix7/xc7a35tcpg236-1/package_pins.csv";
    if let Ok(root) = std::env::var("RETICLE_CHIPDB") {
        if Path::new(&format!("{root}/{probe}")).exists() {
            return Some(root);
        }
        eprintln!("skipped: RETICLE_CHIPDB is `{root}` but has no `{probe}`");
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
                "skipped: needs a Project X-Ray database; run `reticle fetch prjxray-db` or \
                 set RETICLE_CHIPDB to a prjxray-db checkout"
            );
            None
        }
    }
}

/// The oscillator into a PLL and nowhere else, as `iso_display_pad.v` has
/// it, at its 112 MHz.
const DESIGN: &str = "\
module pll_pad (
    input  wire clk,
    output wire led
);
    (* clock_mhz = 112 *) wire clk_pll;
    (* clock_locked = \"clk_pll\" *) wire locked;
    reg [23:0] count = 24'd0;
    always @(posedge clk_pll) count <= count + 24'd1;
    assign led = count[23] & locked;
endmodule
";

const CONSTRAINTS: &str = "\
set_io -io_standard LVCMOS33 clk W5
set_io -io_standard LVCMOS33 led U16
create_clock -name sys -period 10.0 clk
";

/// **A pad's road into a PLL's input mux sets `HCLK_CMT_CCIO<n>_USED`**,
/// beside `_ACTIVE`, in the clock management tile it goes through.
#[test]
fn a_pad_straight_into_a_pll_marks_its_road_used() {
    let Some(root) = chipdb() else { return };
    let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join("pll-pad-road");
    let _ = std::fs::remove_dir_all(&out);
    std::fs::create_dir_all(&out).unwrap();
    let source = out.join("pll_pad.v");
    let rcf = out.join("pll_pad.rcf");
    let bit = out.join("pll_pad.bit");
    std::fs::write(&source, DESIGN).unwrap();
    std::fs::write(&rcf, CONSTRAINTS).unwrap();
    let built = out.join("build");
    std::fs::create_dir_all(&built).unwrap();
    let run = Command::new(env!("CARGO_BIN_EXE_reticle"))
        .args([
            "fpga",
            // Untimed, as written: docs/fpga.md, "Timing-driven by default".
            "--no-timing-driven",
            "--device",
            DEVICE,
            "--chipdb",
            &root,
            "--constraints",
        ])
        .arg(&rcf)
        .arg("--output-dir")
        .arg(&built)
        .arg("--bitstream")
        .arg(&bit)
        .arg(&source)
        .output()
        .expect("the reticle binary runs");
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(run.status.success(), "{stderr}");

    let db = XrayDatabase::open(&DiskFiles, &root, DEVICE, &XrayOptions::new()).unwrap();
    let part = db.part(&DiskFiles).unwrap();
    let read = xc7::read_bit(&std::fs::read(&bit).unwrap()).unwrap();
    let frames = xc7::FrameData::from_stream(part.layout.clone(), read.frames).unwrap();
    let decoded = db.decode(&DiskFiles, &frames).unwrap();
    assert_eq!(decoded.unexplained, 0, "{}", decoded.to_text());

    // Each pad road into a manager's input mux, as (tile, `CCIO<n>`).
    let mut roads = Vec::new();
    for (tile, feature) in &decoded.features {
        let Some((to, from)) = feature.split_once('.') else {
            continue;
        };
        if (to.starts_with("HCLK_CMT_MUX_PLLE2_") || to.starts_with("HCLK_CMT_MUX_MMCM_"))
            && from.starts_with("HCLK_CMT_CCIO")
        {
            roads.push((tile.clone(), from.to_owned()));
        }
    }
    let clock_tiles: Vec<_> = decoded
        .features
        .iter()
        .filter(|(t, _)| t.starts_with("HCLK_CMT") || t.starts_with("CMT_TOP"))
        .collect();
    assert!(
        !roads.is_empty(),
        "the reference took another way than the pad's road into the PLL, so this \
         test checks nothing; find a design that takes it: {clock_tiles:?}"
    );
    for (tile, ccio) in &roads {
        for suffix in ["_ACTIVE", "_USED"] {
            let want = format!("{ccio}{suffix}");
            assert!(
                decoded
                    .features
                    .iter()
                    .any(|(t, f)| t == tile && *f == want),
                "{tile} takes {ccio} into a clock manager without {want}: {clock_tiles:?}"
            );
        }
    }
}
