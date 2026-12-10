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
//! And a constraint between the two outputs' clocks says otherwise (same day):
//! a false path or a clock group leaves the crossing untimed, as it was, and
//! a multicycle path gives it another capturing edge, from an XDC that names
//! the clocks as Vivado derives them or from a `.rcf` that names them as the
//! log does.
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

mod jobs;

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

/// [`RCF`] as an XDC, with nothing between the manager's clocks.
fn xdc() -> String {
    let mut out = String::new();
    for line in RCF.lines() {
        let words: Vec<&str> = line.split_whitespace().collect();
        match words.as_slice() {
            ["set_io", .., port, pin] => {
                let drive = if words.contains(&"-drive") {
                    " DRIVE 8"
                } else {
                    ""
                };
                out.push_str(&format!(
                    "set_property -dict {{PACKAGE_PIN {pin} IOSTANDARD LVCMOS33{drive}}} \
                     [get_ports {{{port}}}]\n"
                ));
            }
            _ => out.push_str("create_clock -name sys -period 20.0 [get_ports clk50]\n"),
        }
    }
    out
}

/// Builds the design with `CLKOUT1` at `phase` degrees and returns the log,
/// having checked it routed whole and that every bit decodes to the router's
/// arcs.
fn build(root: &str, name: &str, phase: &str) -> String {
    build_with(root, name, phase, "t.rcf", RCF)
}

/// [`build`], from the constraints `text` in a file named `file`.
fn build_with(root: &str, name: &str, phase: &str, file: &str, text: &str) -> String {
    let out = out_dir(name);
    let source = out.join("src.v");
    std::fs::write(&source, design(phase)).unwrap();
    let rcf = out.join(file);
    std::fs::write(&rcf, text).unwrap();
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
    // And it does not stop the cells of late paths being given other bels:
    // the 6 ns clock reads as several periods long by this crossing alone,
    // and its own paths are well inside it (`xray::SECOND_ROUTE_WITHIN`).
    assert!(fast > 9.0, "{estimate}");
    assert!(!err.contains("it is not routed again"), "{err}");
}

/// What the builds with an exception say of the crossings: the relations
/// timed from edge to edge, the pairs a constraint leaves untimed, the pairs
/// it gives a time (each the line's text, or empty for no such line), and
/// the routed estimate.
fn said(err: &str) -> (String, String, String, String) {
    let of = |prefix: &str| {
        err.lines()
            .find_map(|l| l.strip_prefix(prefix))
            .unwrap_or("")
            .to_owned()
    };
    (
        of("note: clocks of one clock manager, timed across from edge to next edge: "),
        of("note: clocks of one clock manager, not timed across by a constraint: "),
        of("note: clocks of one clock manager, timed across against what a constraint gives: "),
        of("note: routed timing estimate: "),
    )
}

/// **A false path between two outputs of one manager leaves that crossing
/// untimed, and nothing else.** The shifted design, whose 12 ns to 6 ns
/// crossing has 0.5 ns and cannot be met, built from an XDC that names the two
/// clocks by the pins Vivado derives them on (`get_clocks -of_objects
/// [get_pins u_pll/CLKOUT0]`: nothing in the file creates them) and makes
/// that one direction a false path. The relation is said as cut and the
/// other, 5.5 ns back, as timed; after the route the cut pair's eight
/// endpoints are reported as not timed by a constraint, the other pair is
/// timed with positive slack, the 6 ns clock's estimate is inside its 6 ns
/// where `an_impossible_crossing_fails_its_capturing_clock`'s is over it,
/// and the file draws no warning that an exception was not honoured.
///
/// Would catch the exception not reaching the placement's timing (the 6 ns
/// clock would read late, as in the test above), the wrong direction or
/// both cut, the clocks on the manager's pins not derived or not found by
/// their pins, and the old warning. Would not catch Vivado reading the file
/// otherwise; `tests/fpga_xdc.rs` holds the derived clocks' names to
/// Vivado's.
#[test]
fn a_false_path_between_a_managers_outputs_is_not_timed() {
    let Some(root) = chipdb() else { return };
    let text = format!(
        "{}set_false_path -from [get_clocks -of_objects [get_pins u_pll/CLKOUT0]] \
         -to [get_clocks -of_objects [get_pins u_pll/CLKOUT1]]\n",
        xdc()
    );
    let err = build_with(&root, "related-clocks-false-path", "30.0", "t.xdc", &text);
    let (edges, cut, given, estimate) = said(&err);
    assert_eq!(edges, format!("{FAST} to {SLOW} 5.500 ns"));
    assert_eq!(cut, format!("{SLOW} to {FAST}"));
    assert_eq!(given, "");
    assert!(!err.contains("F0113"), "{err}");
    let untimed = line(
        &err,
        "note: routed paths between clocks of one clock manager, not timed by a constraint: ",
    );
    assert!(
        untimed.starts_with(&format!("{SLOW} to {FAST} 8 endpoint(s)")),
        "{untimed}"
    );
    let timed = line(
        &err,
        "note: routed paths between clocks of one clock manager, timed: ",
    );
    assert!(
        timed.starts_with(&format!("{FAST} to {SLOW} 8 ")),
        "{timed}"
    );
    assert!(!timed.contains(&format!("{SLOW} to {FAST}")), "{timed}");
    assert!(number_after(timed, "slack ") > 0.0, "{timed}");
    assert!(
        number_after(&estimate, &format!("{FAST} ")) < 6.0,
        "{estimate}"
    );
    assert!(
        number_after(&estimate, &format!("{SLOW} ")) < 12.0,
        "{estimate}"
    );
}

/// **A clock group between two outputs of one manager leaves both crossings
/// untimed, and a group that holds both leaves both timed.** The shifted
/// design again. With `set_clock_groups -asynchronous -group o0 -group o1`,
/// the clocks named as Vivado names the ones it derives, after the nets on
/// the outputs, neither direction is timed and both clocks' estimates are
/// inside their periods. With the usual line of a board file instead, the
/// pad's clock and everything made from it as one group
/// (`-include_generated_clocks`) against nothing else, the two outputs are
/// in one group and stay timed against each other, the impossible crossing
/// late as it was.
///
/// Would catch a group cut one way only, a group cut inside, and
/// `-include_generated_clocks` not putting the manager's outputs with their
/// master (the second build would then cut `sys` from both, which changes
/// nothing, so that is the XDC unit tests' to catch; here it would catch the
/// outputs cut from each other).
#[test]
fn a_clock_group_cuts_between_its_groups_only() {
    let Some(root) = chipdb() else { return };
    let builds = [
        (
            "related-clocks-groups",
            "set_clock_groups -asynchronous -group [get_clocks o0] -group [get_clocks o1]\n",
        ),
        (
            "related-clocks-one-group",
            "set_clock_groups -asynchronous -group [get_clocks -include_generated_clocks sys]\n",
        ),
    ];
    let logs = jobs::map(&builds, |(name, groups)| {
        build_with(&root, name, "30.0", "t.xdc", &format!("{}{groups}", xdc()))
    });
    let (edges, cut, given, estimate) = said(&logs[0]);
    assert_eq!(edges, "");
    assert_eq!(cut, format!("{SLOW} to {FAST}, {FAST} to {SLOW}"));
    assert_eq!(given, "");
    assert!(
        number_after(&estimate, &format!("{FAST} ")) < 6.0,
        "{estimate}"
    );
    assert!(
        number_after(&estimate, &format!("{SLOW} ")) < 12.0,
        "{estimate}"
    );
    assert!(
        !logs[0].contains("routed paths between clocks of one clock manager, timed: "),
        "{}",
        logs[0]
    );
    assert!(!logs[0].contains("F0113"), "{}", logs[0]);

    let (edges, cut, _, estimate) = said(&logs[1]);
    assert_eq!(
        edges,
        format!("{SLOW} to {FAST} 0.500 ns, {FAST} to {SLOW} 5.500 ns")
    );
    assert_eq!(cut, "");
    assert!(
        number_after(&estimate, &format!("{FAST} ")) > 6.0,
        "{estimate}"
    );
}

/// **A multicycle path between two outputs of one manager moves the
/// capturing edge.** The shifted design from a `.rcf`, which names the
/// clocks as the log does: `set_multicycle_path 2 -from_clock *.out
/// -to_clock *.out1` gives the 0.5 ns crossing a period of the 6 ns clock
/// more, 6.5 ns, which it makes, where with nothing said it is late.
///
/// Would catch the multicycle not applied, applied to the other direction,
/// or counted in periods of the wrong clock (12.5 ns). Would not catch the
/// figure being wrong about a part: there is no hold analysis here, and a
/// multicycle between two clocks wants one.
#[test]
fn a_multicycle_path_between_a_managers_outputs_is_timed_against_it() {
    let Some(root) = chipdb() else { return };
    let text = format!("{RCF}set_multicycle_path 2 -from_clock *.out -to_clock *.out1\n");
    let err = build_with(&root, "related-clocks-multicycle", "30.0", "t.rcf", &text);
    let (edges, cut, given, estimate) = said(&err);
    assert_eq!(edges, format!("{FAST} to {SLOW} 5.500 ns"));
    assert_eq!(cut, "");
    assert_eq!(given, format!("{SLOW} to {FAST} 6.500 ns"));
    let timed = line(
        &err,
        "note: routed paths between clocks of one clock manager, timed: ",
    );
    let forward = timed
        .split("; ")
        .find(|p| p.starts_with(&format!("{SLOW} to {FAST} ")))
        .unwrap_or_else(|| panic!("no forward pair in `{timed}`"));
    assert!(forward.contains("of 6.50 ns between edges"), "{forward}");
    assert!(number_after(forward, "slack ") > 0.0, "{forward}");
    assert!(
        number_after(&estimate, &format!("{FAST} ")) < 6.0,
        "{estimate}"
    );
    assert!(
        !err.contains("warning: an exception between clocks"),
        "{err}"
    );
}

/// **An exception between clocks that names no clock is said.** The
/// multicycle test's `.rcf` with a false path whose capturing clock is
/// mistyped (`*.out7`): the build warns that nothing answers to it and lists
/// the clocks there are, and the crossing is timed against its edges as if
/// nothing had been written. The multicycle test, whose globs name clocks,
/// draws no such warning.
///
/// Would catch a mistyped glob changing nothing in silence. Would not catch
/// a glob that matches a clock other than the one meant.
#[test]
fn an_exception_naming_no_clock_is_said() {
    let Some(root) = chipdb() else { return };
    let text = format!("{RCF}set_false_path -from_clock *.out -to_clock *.out7\n");
    let err = build_with(&root, "related-clocks-mistyped", "30.0", "t.rcf", &text);
    let warned = line(&err, "warning: an exception between clocks names ");
    assert!(warned.starts_with("`*.out7`"), "{warned}");
    assert!(warned.contains(FAST), "{warned}");
    let (edges, cut, _, _) = said(&err);
    assert_eq!(
        edges,
        format!("{SLOW} to {FAST} 0.500 ns, {FAST} to {SLOW} 5.500 ns")
    );
    assert_eq!(cut, "");
}
