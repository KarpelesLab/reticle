//! Paths between two outputs of one clock manager are timed (issue #20),
//! built by the command line on the XC7A100T and checked against what the
//! flow reports and decodes, never against hardware.
//!
//! A `PLLE2_BASE` on a 20 ns pad clock makes 12 ns on `CLKOUT0` and 6 ns on
//! `CLKOUT1`, as `examples/snes`'s console and ROM clocks are related. A byte
//! counter on the 12 ns clock is taken by a register on the 6 ns clock, which
//! is taken back by one on the 12 ns clock, which is taken by one on the pad's
//! own clock: register to register each time, eight endpoints a crossing.
//!
//! Before 2026-12-10 none of those paths was timed, and nothing in the log
//! said a crossing existed. Now the two outputs are related, their crossings
//! timed against the least time from a launching edge to the next capturing
//! edge and counted in the capturing clock's routed estimate, and the crossing
//! to the pad's clock — another source, whose phase against the manager's
//! outputs this does not model — is reported as not timed.
//!
//! # What these would and would not catch
//!
//! They would catch the relation lost (no `timed across` line), worked out
//! from the wrong phase or periods (anything but 6 ns both ways edge-aligned,
//! and 0.5 and 5.5 ns with `CLKOUT1` shifted 30 degrees), a crossing left out
//! of its capturing clock's estimate (the shifted build's 6 ns clock would
//! read as met), and the pad's clock wrongly related to the manager's outputs.
//! They would not catch the relation being wrong about a part — UG472's
//! account of a manager's outputs sharing an edge is quoted, not measured here
//! — nor a hold violation, which this flow does not analyse.

#![cfg(all(feature = "fpga", feature = "cli"))]

use std::path::{Path, PathBuf};
use std::process::Command;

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

/// The Project X-Ray database root holding the XC7A100T, or `None` with a
/// line saying what is missing, as every `fpga_xray` test skips without it.
fn chipdb() -> Option<String> {
    let probe = "artix7/xc7a100tfgg484-1/package_pins.csv";
    let root = match std::env::var("RETICLE_CHIPDB") {
        Ok(root) => root,
        Err(_) => {
            let Some(root) = fetched(
                "prjxray-db",
                "0a0addedd73e7e4139d52a6d8db4258763e0f1f3",
                probe,
            ) else {
                eprintln!(
                    "skipped: needs a Project X-Ray database with the XC7A100T FGG484 package; \
                     run `reticle fetch prjxray-db` or set RETICLE_CHIPDB to a prjxray-db checkout"
                );
                return None;
            };
            root
        }
    };
    if !Path::new(&format!("{root}/{probe}")).is_file() {
        eprintln!("skipped: `{root}/{probe}` is not there");
        return None;
    }
    Some(root)
}

/// The design, with `CLKOUT1` shifted by `phase` degrees.
fn design(phase: &str) -> String {
    format!(
        "\
module xclk (input wire clk50, input wire [7:0] din, output wire [7:0] q, output wire lock);
    wire fb, o0, o1, locked, sclk, fclk;
    PLLE2_BASE #(.CLKIN1_PERIOD(20.0), .CLKFBOUT_MULT(20), .DIVCLK_DIVIDE(1),
                 .CLKOUT0_DIVIDE(12), .CLKOUT1_DIVIDE(6), .CLKOUT1_PHASE({phase}))
        u_pll (.CLKIN1(clk50), .CLKFBIN(fb), .CLKFBOUT(fb), .CLKOUT0(o0), .CLKOUT1(o1),
               .LOCKED(locked), .RST(1'b0), .PWRDWN(1'b0));
    BUFG gs (.I(o0), .O(sclk));
    BUFG gf (.I(o1), .O(fclk));
    reg [7:0] a = 8'd0; always @(posedge sclk) a <= a + din;
    reg [7:0] b = 8'd0; always @(posedge fclk) b <= a;
    reg [7:0] c = 8'd0; always @(posedge sclk) c <= b;
    reg [7:0] u = 8'd0; always @(posedge clk50) u <= c;
    assign q = u;
    assign lock = locked;
endmodule
"
    )
}

/// Free LVCMOS33 balls of bank 14 and its clock-capable `W19`.
const RCF: &str = "\
set_io -io_standard LVCMOS33 clk50 W19
set_io -io_standard LVCMOS33 din[0] AA20
set_io -io_standard LVCMOS33 din[1] AA21
set_io -io_standard LVCMOS33 din[2] AB18
set_io -io_standard LVCMOS33 din[3] AB21
set_io -io_standard LVCMOS33 din[4] AB22
set_io -io_standard LVCMOS33 din[5] Y21
set_io -io_standard LVCMOS33 din[6] Y22
set_io -io_standard LVCMOS33 din[7] W21
set_io -io_standard LVCMOS33 -drive 8 q[0] W22
set_io -io_standard LVCMOS33 -drive 8 q[1] V22
set_io -io_standard LVCMOS33 -drive 8 q[2] U21
set_io -io_standard LVCMOS33 -drive 8 q[3] T21
set_io -io_standard LVCMOS33 -drive 8 q[4] T20
set_io -io_standard LVCMOS33 -drive 8 q[5] U20
set_io -io_standard LVCMOS33 -drive 8 q[6] V20
set_io -io_standard LVCMOS33 -drive 8 q[7] W20
set_io -io_standard LVCMOS33 -drive 8 lock AA19
create_clock -name sys -period 20.0 clk50
";

/// A clean output directory under the test binary's temp dir.
fn out_dir(name: &str) -> PathBuf {
    let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&out);
    std::fs::create_dir_all(&out).unwrap();
    out
}

/// Builds the design with `CLKOUT1` at `phase` degrees and returns the log,
/// having checked it routed whole and that every bit decodes to the router's
/// arcs.
fn build(root: &str, name: &str, phase: &str) -> String {
    let out = out_dir(name);
    let source = out.join("src.v");
    std::fs::write(&source, design(phase)).unwrap();
    let rcf = out.join("t.rcf");
    std::fs::write(&rcf, RCF).unwrap();
    let run = Command::new(env!("CARGO_BIN_EXE_reticle"))
        .args([
            "fpga",
            "--device",
            "xc7a100t-fgg484",
            "--speed-grade",
            "2",
            "--timing-driven",
            "--offline",
            "--chipdb",
            root,
        ])
        .arg("--constraints")
        .arg(&rcf)
        .arg("--output-dir")
        .arg(&out)
        .arg("--bitstream")
        .arg(out.join("x.bit"))
        .arg(&source)
        .output()
        .expect("the reticle binary runs");
    let err = String::from_utf8_lossy(&run.stderr).into_owned();
    assert!(run.status.success(), "{err}");
    assert!(err.contains("0 bit(s) unexplained"), "{err}");
    assert!(
        err.contains("the interconnect arcs those bits select are exactly the ones the router"),
        "{err}"
    );
    let _ = std::fs::remove_dir_all(out);
    err
}

/// The line of `err` starting with `prefix`, past it.
fn line<'a>(err: &'a str, prefix: &str) -> &'a str {
    err.lines()
        .find_map(|l| l.strip_prefix(prefix))
        .unwrap_or_else(|| panic!("no `{prefix}` in:\n{err}"))
}

/// The number after `key` in `text`.
fn number_after(text: &str, key: &str) -> f64 {
    let at = text
        .find(key)
        .unwrap_or_else(|| panic!("no `{key}` in `{text}`"))
        + key.len();
    text[at..]
        .split_whitespace()
        .next()
        .unwrap()
        .trim_end_matches(';')
        .parse()
        .unwrap_or_else(|e| panic!("`{text}` after `{key}`: {e}"))
}

const SLOW: &str = "u_pll.u_pll.out";
const FAST: &str = "u_pll.u_pll.out1";

/// **Edge-aligned 12 ns and 6 ns outputs of one PLL are related at 6 ns both
/// ways, their crossings timed, and the crossing to the pad's clock is
/// not.** The relation is said before placement; after the route, each
/// direction has its eight endpoints with positive slack against 6 ns, and
/// the 12 ns clock to `sys` has its eight reported as not timed.
#[test]
fn one_managers_outputs_are_timed_across() {
    let Some(root) = chipdb() else { return };
    let err = build(&root, "related-clocks-aligned", "0.0");
    let related = line(
        &err,
        "note: clocks of one clock manager, timed across from edge to next edge: ",
    );
    assert_eq!(
        related,
        format!("{SLOW} to {FAST} 6.000 ns, {FAST} to {SLOW} 6.000 ns")
    );
    let timed = line(
        &err,
        "note: routed paths between clocks of one clock manager, timed: ",
    );
    for (from, to) in [(SLOW, FAST), (FAST, SLOW)] {
        let pair = timed
            .split("; ")
            .find(|p| p.starts_with(&format!("{from} to {to} ")))
            .unwrap_or_else(|| panic!("no {from} to {to} in `{timed}`"));
        assert!(pair.contains(" 8 endpoint(s)"), "{pair}");
        assert!(pair.contains("of 6.00 ns between edges"), "{pair}");
        assert!(number_after(pair, "slack ") > 0.0, "{pair}");
    }
    let untimed = line(
        &err,
        "note: routed paths between clocks not known to be related, not timed: ",
    );
    assert!(
        untimed.starts_with(&format!("{SLOW} to sys 8 endpoint(s)")),
        "{untimed}"
    );
    assert!(!timed.contains("sys"), "{timed}");
}

/// **A crossing that cannot be met fails its capturing clock's estimate.**
/// With `CLKOUT1` shifted 30 degrees (0.5 ns of its 6), a register on the 12
/// ns clock has 0.5 ns to reach one on the 6 ns clock, and 5.5 ns back. No
/// register-to-register path through the fabric is that short, so the
/// crossing's slack is negative and the 6 ns clock's routed estimate, which
/// carries the crossing scaled by 6 ÷ 0.5, is over its 6 ns, where the
/// edge-aligned build's was within it.
#[test]
fn an_impossible_crossing_fails_its_capturing_clock() {
    let Some(root) = chipdb() else { return };
    let err = build(&root, "related-clocks-shifted", "30.0");
    let related = line(
        &err,
        "note: clocks of one clock manager, timed across from edge to next edge: ",
    );
    assert_eq!(
        related,
        format!("{SLOW} to {FAST} 0.500 ns, {FAST} to {SLOW} 5.500 ns")
    );
    let timed = line(
        &err,
        "note: routed paths between clocks of one clock manager, timed: ",
    );
    let forward = timed
        .split("; ")
        .find(|p| p.starts_with(&format!("{SLOW} to {FAST} ")))
        .unwrap_or_else(|| panic!("no forward pair in `{timed}`"));
    assert!(number_after(forward, "slack ") < 0.0, "{forward}");
    let estimate = line(&err, "note: routed timing estimate: ");
    let fast = number_after(estimate, &format!("{FAST} "));
    assert!(fast > 6.0, "{estimate}");
}
