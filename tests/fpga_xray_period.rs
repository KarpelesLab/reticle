//! A 7-series build that misses its clock's period says so, timing-driven
//! or not: `F0410`, a warning (`fpga::period`).
//!
//! Skips without the Project X-Ray database, as every `fpga_xray` test
//! does: `reticle fetch prjxray-db` puts the pinned copy where this looks.
//!
//! # Why
//!
//! A 112 MHz design on a Basys 3 built and routed cleanly, every bit
//! decoding and every check of the flow passing, and failed on the part
//! (`docs/card-bench.md`, December 2026). It was timing: without
//! `--timing-driven` the flow timed nothing, so nothing warned. Now every
//! build with a clock's period is timed after its route, and, since the
//! same day, placed and routed for that period by default; `--no-timing-driven`
//! keeps the timing away from the placer and the router, the build of before.
//!
//! # What it would and would not catch
//!
//! [`a_missed_period_warns_without_timing_driven`] would catch the analysis
//! dropped from a build that is not timing-driven (the design that cannot
//! meet its period would build silently), a warning raised on a design that
//! meets its period by a wide margin, the warning turned into a failed
//! build, and the analysis run for a design with no period at all. It would
//! not catch an estimate that is wrong by less than the margins here (a
//! period ten times too short, and one five times longer than the path),
//! nor anything about whether the estimate agrees with the part: that is
//! the bench's, and `docs/fpga-vivado-parity.md`'s.
//!
//! [`a_period_makes_a_build_timing_driven_by_default`] would catch the
//! default lost (a build with a period placed without regard to it, as
//! before), `--no-timing-driven` not reaching the placer, the default
//! reaching a design with no period, `--timing-driven` no longer driving one,
//! and both flags accepted together. It tells which path ran from what the
//! build prints — the timing-driven placement's per-round estimate — and
//! not from how long it took. It would not catch the opt-out's build
//! differing from the untimed build of before in some way that prints the
//! same: that was checked once by hand, on the card bench's bitstream, byte
//! for byte (`docs/fpga.md`, "Timing-driven by default on the 7 series").

#![cfg(all(feature = "fpga", feature = "cli"))]

mod jobs;

use std::path::Path;
use std::process::Command;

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

/// A 32-bit counter: a carry chain eight slices long and a register at
/// each end, a few nanoseconds on any placement.
const DESIGN: &str = "\
module period_counter (
    input  wire clk,
    output wire led
);
    reg [31:0] count = 32'd0;
    always @(posedge clk) count <= count + 32'd1;
    assign led = count[31];
endmodule
";

/// Builds the counter with `clock` as its constraint line (or none) and
/// `extra` on the command line, and returns whether the build succeeded,
/// its standard error and whether the bitstream was written.
fn build(root: &str, name: &str, clock: Option<&str>, extra: &[&str]) -> (bool, String, bool) {
    let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("period-{name}"));
    let _ = std::fs::remove_dir_all(&out);
    std::fs::create_dir_all(&out).unwrap();
    let source = out.join("period_counter.v");
    let rcf = out.join("period_counter.rcf");
    let bit = out.join("period_counter.bit");
    // The export writes `<top>.v`, so not into the directory of the source.
    let built = out.join("build");
    std::fs::create_dir_all(&built).unwrap();
    std::fs::write(&source, DESIGN).unwrap();
    let mut constraints = "\
set_io -io_standard LVCMOS33 clk W5
set_io -io_standard LVCMOS33 led U16
"
    .to_owned();
    if let Some(line) = clock {
        constraints.push_str(line);
        constraints.push('\n');
    }
    std::fs::write(&rcf, constraints).unwrap();
    let run = Command::new(env!("CARGO_BIN_EXE_reticle"))
        .args([
            "fpga",
            "--device",
            DEVICE,
            "--chipdb",
            root,
            "--constraints",
        ])
        .arg(&rcf)
        .arg("--output-dir")
        .arg(&built)
        .arg("--bitstream")
        .arg(&bit)
        .args(extra)
        .arg(&source)
        .output()
        .expect("the reticle binary runs");
    (
        run.status.success(),
        String::from_utf8_lossy(&run.stderr).into_owned(),
        bit.is_file(),
    )
}

/// **A clock that cannot be met is a warning naming it, and one that is met
/// is not**, in a build that is not timing-driven; and a design with no
/// period is not timed at all, as before. These builds were the default
/// when this test was written; since the 7 series' builds with a period
/// became timing-driven by default, `--no-timing-driven` asks for them.
#[test]
fn a_missed_period_warns_without_timing_driven() {
    let Some(root) = chipdb() else { return };
    let cases = [
        ("late", Some("create_clock -name fast -period 0.5 clk")),
        ("met", Some("create_clock -name slow -period 50.0 clk")),
        ("unclocked", None),
    ];
    let built = jobs::map(&cases, |(name, clock)| {
        build(&root, name, *clock, &["--no-timing-driven"])
    });

    let (ok, stderr, written) = built[0].clone();
    assert!(ok, "a late design still builds: {stderr}");
    assert!(written, "and its bitstream is written: {stderr}");
    assert!(
        stderr.contains("note: routed timing estimate: fast "),
        "the build is timed though not timing-driven: {stderr}"
    );
    assert!(
        stderr.contains("warning[F0410]: clock `fast` misses its period"),
        "{stderr}"
    );
    assert!(stderr.contains("against 0.50 ns"), "{stderr}");
    assert!(stderr.contains("the latest is `"), "{stderr}");
    assert!(
        stderr.contains("`--timing-driven` places and routes"),
        "{stderr}"
    );

    let (ok, stderr, written) = built[1].clone();
    assert!(ok && written, "{stderr}");
    assert!(
        stderr.contains("note: routed timing estimate: slow "),
        "a design that meets its period is timed too: {stderr}"
    );
    assert!(
        !stderr.contains("F0410"),
        "and says nothing of it: {stderr}"
    );

    let (ok, stderr, written) = built[2].clone();
    assert!(ok && written, "{stderr}");
    assert!(
        !stderr.contains("routed timing estimate") && !stderr.contains("F0410"),
        "a design with no period is not timed: {stderr}"
    );
}

/// **A build with a clock's period is placed and routed for it by default**,
/// and `--no-timing-driven` restores the build of before; a design with no
/// period is not timing-driven unless `--timing-driven` asks, and that flag
/// still drives one; and the two flags together are refused.
///
/// Which path ran is read from what the build prints: a timing-driven
/// placement prints each round's estimate (`placement timing estimate,
/// round`), and one that is not prints none. Never from how long it took.
#[test]
fn a_period_makes_a_build_timing_driven_by_default() {
    let Some(root) = chipdb() else { return };
    let slow = Some("create_clock -name slow -period 50.0 clk");
    let cases: [(&str, Option<&str>, &[&str]); 5] = [
        ("default", slow, &[]),
        ("opted-out", slow, &["--no-timing-driven"]),
        ("unclocked-default", None, &[]),
        ("unclocked-forced", None, &["--timing-driven"]),
        ("both", slow, &["--timing-driven", "--no-timing-driven"]),
    ];
    let built = jobs::map(&cases, |(name, clock, extra)| {
        build(&root, name, *clock, extra)
    });
    let driven = |stderr: &str| stderr.contains("placement timing estimate, round");
    let by_default = "note: placed and routed for time, the default for a design with a clock's \
                      period; `--no-timing-driven`";

    let (ok, stderr, written) = built[0].clone();
    assert!(ok && written, "{stderr}");
    assert!(
        driven(&stderr),
        "a period drives the placement by default: {stderr}"
    );
    assert!(
        stderr.contains(by_default),
        "and the build says why: {stderr}"
    );
    assert!(
        stderr.contains("note: routed timing estimate: slow "),
        "and is timed after routing as before: {stderr}"
    );

    let (ok, stderr, written) = built[1].clone();
    assert!(ok && written, "{stderr}");
    assert!(
        !driven(&stderr),
        "`--no-timing-driven` places as before: {stderr}"
    );
    assert!(!stderr.contains(by_default), "{stderr}");
    assert!(
        stderr.contains("note: routed timing estimate: slow "),
        "and the build is still timed after routing: {stderr}"
    );

    let (ok, stderr, written) = built[2].clone();
    assert!(ok && written, "{stderr}");
    assert!(
        !driven(&stderr) && !stderr.contains(by_default),
        "a design with no period is not timing-driven by default: {stderr}"
    );

    let (ok, stderr, written) = built[3].clone();
    assert!(ok && written, "{stderr}");
    assert!(
        driven(&stderr),
        "`--timing-driven` still drives a design with no period: {stderr}"
    );
    assert!(
        !stderr.contains(by_default),
        "and not as a default: {stderr}"
    );

    let (ok, stderr, written) = built[4].clone();
    assert!(!ok && !written, "both flags are refused: {stderr}");
    assert!(
        stderr.contains("`--timing-driven` and `--no-timing-driven` ask for opposite things"),
        "{stderr}"
    );
}
