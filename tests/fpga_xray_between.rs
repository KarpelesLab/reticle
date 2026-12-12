//! Path exceptions that name both ends (`set_false_path -from a -to b`,
//! `set_multicycle_path N -from a -to b`), built by the command line on the
//! XC7A100T and checked against what the flow reports and writes in its
//! endpoints file, never against hardware.
//!
//! The case: a link to a device outside that supplies the clock gates a
//! strobe it drives with a direction signal sampled on the clock's falling
//! edge, `stp = stp_q & ~dir_f`. The pad has an output delay, so the path
//! from the falling-edge register through the gate to the pad is timed
//! against the very next rising edge less the delay, half a period away,
//! which it cannot meet and does not have to: what it gates is a period
//! later. Until 2026-12-13 an exception naming both ends was read and not
//! applied, so that one path made the clock's estimate read about two
//! periods and the pad late, and hid every real result.
//!
//! # What these would and would not catch
//!
//! They would catch the exception not applied (the pad late from the
//! falling edge), applied to the path from the other register (the pad
//! untimed), a multicycle path held to anything but the following edge, and
//! a pin standing for another cell than its own. They would not catch the
//! placement still being pulled by an excepted path, which shows only as a
//! worse estimate elsewhere, nor an exception that ought to name one pin of
//! a cell with several outputs: every start of a cell is one start here.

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

/// Eight registers on the rising edge, enough for the clock to take a
/// global buffer; `stp_q` among them, and `dir_f` on the falling edge, the
/// two through an AND to the pad `stp`.
const DESIGN: &str = "\
module gated (input wire clk, input wire dir, input wire d, output wire stp,
              output wire [7:0] q);
    reg [7:0] a = 8'd0;
    reg stp_q = 1'b0, dir_f = 1'b0;
    always @(posedge clk) begin
        a <= {a[6:0], d};
        stp_q <= a[7] ^ a[3];
    end
    always @(negedge clk) dir_f <= dir;
    assign stp = stp_q & ~dir_f;
    assign q = a;
endmodule
";

/// Free LVCMOS33 balls of bank 14 and its clock-capable `W19`, a 16.667 ns
/// clock, and 5 ns before its edge for `stp`, as an XDC.
const XDC: &str = "\
set_property -dict {PACKAGE_PIN W19 IOSTANDARD LVCMOS33} [get_ports clk]
set_property -dict {PACKAGE_PIN AA20 IOSTANDARD LVCMOS33} [get_ports dir]
set_property -dict {PACKAGE_PIN AA21 IOSTANDARD LVCMOS33} [get_ports d]
set_property -dict {PACKAGE_PIN W22 IOSTANDARD LVCMOS33} [get_ports stp]
set_property -dict {PACKAGE_PIN Y21 IOSTANDARD LVCMOS33} [get_ports {q[0]}]
set_property -dict {PACKAGE_PIN Y22 IOSTANDARD LVCMOS33} [get_ports {q[1]}]
set_property -dict {PACKAGE_PIN AB21 IOSTANDARD LVCMOS33} [get_ports {q[2]}]
set_property -dict {PACKAGE_PIN AB22 IOSTANDARD LVCMOS33} [get_ports {q[3]}]
set_property -dict {PACKAGE_PIN U20 IOSTANDARD LVCMOS33} [get_ports {q[4]}]
set_property -dict {PACKAGE_PIN U21 IOSTANDARD LVCMOS33} [get_ports {q[5]}]
set_property -dict {PACKAGE_PIN T20 IOSTANDARD LVCMOS33} [get_ports {q[6]}]
set_property -dict {PACKAGE_PIN T21 IOSTANDARD LVCMOS33} [get_ports {q[7]}]
create_clock -name clk -period 16.667 [get_ports clk]
set_output_delay -clock clk -max 5.0 [get_ports stp]
";

/// The same as a `.rcf`.
const RCF: &str = "\
set_io -io_standard LVCMOS33 clk W19
set_io -io_standard LVCMOS33 dir AA20
set_io -io_standard LVCMOS33 d AA21
set_io -io_standard LVCMOS33 stp W22
set_io -io_standard LVCMOS33 q[0] Y21
set_io -io_standard LVCMOS33 q[1] Y22
set_io -io_standard LVCMOS33 q[2] AB21
set_io -io_standard LVCMOS33 q[3] AB22
set_io -io_standard LVCMOS33 q[4] U20
set_io -io_standard LVCMOS33 q[5] U21
set_io -io_standard LVCMOS33 q[6] T20
set_io -io_standard LVCMOS33 q[7] T21
create_clock -name clk -period 16.667 clk
set_output_delay -clock clk -max 5.0 stp
";

/// A clean output directory under the test binary's temp dir.
fn out_dir(name: &str) -> PathBuf {
    let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&out);
    std::fs::create_dir_all(&out).unwrap();
    out
}

/// What a build said and wrote.
struct Built {
    /// Its log.
    log: String,
    /// Its endpoints file.
    endpoints: String,
}

/// Builds [`DESIGN`] timing-driven at speed grade 2 with `text` as its
/// constraints, a file named `file`, and holds the build to the checks every
/// 7-series bitstream passes.
fn build(root: &str, name: &str, file: &str, text: &str) -> Built {
    let out = out_dir(name);
    let design = out.join("src.v");
    std::fs::write(&design, DESIGN).unwrap();
    let constraints = out.join(file);
    std::fs::write(&constraints, text).unwrap();
    let endpoints = out.join("endpoints.txt");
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
        .arg(&constraints)
        .arg("--output-dir")
        .arg(&out)
        .arg("--bitstream")
        .arg(out.join("x.bit"))
        .arg("--timing-endpoints")
        .arg(&endpoints)
        .arg(&design)
        .output()
        .expect("the reticle binary runs");
    let log = String::from_utf8_lossy(&run.stderr).into_owned();
    assert!(run.status.success(), "{log}");
    assert!(log.contains("0 bit(s) unexplained"), "{log}");
    assert!(
        log.contains("the interconnect arcs those bits select are exactly the ones the router"),
        "{log}"
    );
    let built = Built {
        endpoints: std::fs::read_to_string(&endpoints).unwrap(),
        log,
    };
    let _ = std::fs::remove_dir_all(out);
    built
}

/// What `stp` is required by, ns after the launching edge at the clock's
/// pad, and its slack, for each group of paths that reaches it: the
/// `output_delay` lines of an endpoints file, sorted by what is required.
fn stp(file: &str) -> Vec<(f64, f64)> {
    let mut out: Vec<(f64, f64)> = file
        .lines()
        .filter_map(|l| l.strip_prefix("output_delay clk "))
        .filter(|l| l.ends_with(" stp$io0.dout"))
        .map(|l| {
            let w: Vec<&str> = l.split(' ').collect();
            (w[1].parse().unwrap(), w[2].parse().unwrap())
        })
        .collect();
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    out
}

const LATE: &str = "warning[F0410]: clock `clk` misses its period";

/// **Without an exception the pad is late from the falling edge; with a
/// false path from that register to the pad it is timed from the rising
/// one alone; with a multicycle path of two it is timed against the
/// following edge.** The pad has 16.667 − 5 = 11.667 ns from a register on
/// the rising edge, and 8.334 − 5 = 3.334 from one on the falling edge,
/// which the clock's way in and the output buffer alone are over.
///
/// The false path is written three ways, each the same: from the cell to
/// the port, from the cell's clock pin, and in a `.rcf` by globs.
#[test]
fn a_path_from_the_other_edge_to_a_held_pad_is_excepted() {
    let Some(root) = chipdb() else { return };
    let built = build(&root, "between_none", "t.xdc", XDC);
    let groups = stp(&built.endpoints);
    assert_eq!(groups.len(), 2, "{}", built.endpoints);
    assert!(
        (groups[0].0 - 3.334).abs() < 0.002 && groups[0].1 < 0.0,
        "{groups:?}"
    );
    assert!(
        (groups[1].0 - 11.667).abs() < 0.002 && groups[1].1 > 0.0,
        "{groups:?}"
    );
    assert!(built.log.contains(LATE), "{}", built.log);
    assert!(
        built
            .log
            .contains("stp$io0.dout (clk from clk (falling edge)): "),
        "{}",
        built.log
    );

    for (name, file, text) in [
        (
            "between_false_cell",
            "t.xdc",
            format!("{XDC}set_false_path -from [get_cells dir_f_reg] -to [get_ports stp]\n"),
        ),
        (
            "between_false_pin",
            "t.xdc",
            format!("{XDC}set_false_path -from [get_pins dir_f_reg/C] -to [get_ports stp]\n"),
        ),
        (
            "between_false_rcf",
            "t.rcf",
            format!("{RCF}set_false_path -from dir_f* -to stp\n"),
        ),
    ] {
        let built = build(&root, name, file, &text);
        let groups = stp(&built.endpoints);
        assert_eq!(groups.len(), 1, "{name}: {}", built.endpoints);
        assert!(
            (groups[0].0 - 11.667).abs() < 0.002 && groups[0].1 > 0.0,
            "{name}: {groups:?}"
        );
        assert!(!built.log.contains(LATE), "{name}: {}", built.log);
        assert!(
            !built.log.contains("changes nothing"),
            "{name}: {}",
            built.log
        );
        assert!(!built.log.contains("not applied"), "{name}: {}", built.log);
        assert!(
            built
                .log
                .contains("note: routed output delays: 1 path group(s) to 1 pad(s), 0 late"),
            "{name}: {}",
            built.log
        );
    }

    let text = format!(
        "{XDC}set_multicycle_path 2 -setup -from [get_cells dir_f_reg] -to [get_ports stp]\n"
    );
    let built = build(&root, "between_multicycle", "t.xdc", &text);
    let groups = stp(&built.endpoints);
    assert_eq!(groups.len(), 2, "{}", built.endpoints);
    assert!(
        (groups[0].0 - 11.667).abs() < 0.002 && groups[0].1 > 0.0,
        "{groups:?}"
    );
    // The following rising edge: half a period and a whole one, less the delay.
    assert!(
        (groups[1].0 - 20.001).abs() < 0.002 && groups[1].1 > 0.0,
        "{groups:?}"
    );
    assert!(!built.log.contains(LATE), "{}", built.log);
}

/// **Another family says it applies none.** On an iCE40 an exception with
/// both ends is a warning (`F0113`), where an XDC's own reading said it of
/// every family until 2026-12-13.
#[test]
fn another_family_says_it_does_not_apply_one() {
    let out = out_dir("between_ice40");
    let design = out.join("src.v");
    std::fs::write(&design, DESIGN).unwrap();
    let constraints = out.join("t.rcf");
    std::fs::write(
        &constraints,
        "set_io clk 21\ncreate_clock -name clk -period 20 clk\n\
         set_false_path -from dir_f* -to stp\n",
    )
    .unwrap();
    let run = Command::new(env!("CARGO_BIN_EXE_reticle"))
        .args(["fpga", "--device", "ice40-hx1k-tq144", "--offline"])
        .arg("--constraints")
        .arg(&constraints)
        .arg("--output-dir")
        .arg(&out)
        .arg(&design)
        .output()
        .expect("the reticle binary runs");
    let log = String::from_utf8_lossy(&run.stderr).into_owned();
    assert!(
        log.contains(
            "warning[F0113]: a path exception with both `-from` and `-to` is not applied on \
             `ice40-hx1k-tq144`"
        ),
        "{log}"
    );
    let _ = std::fs::remove_dir_all(out);
}
