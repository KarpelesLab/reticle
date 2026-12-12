//! Paths between the two edges of one clock, and a maximum delay from or to
//! cells, built by the command line on the XC7A100T and checked against what
//! the flow reports and writes in its endpoints file, never against hardware.
//!
//! A register on a clock's falling edge (`always @(negedge clk)`, an `FD*_1`)
//! that reads one on its rising edge has half the period, and so does the
//! path back. Until 2026-12-12 both were held to the whole period, in the
//! placement, the route and every report: on a full design on a board with
//! an XC7A100T, logic on both edges of one clock was reported with half a
//! period to spare that it did not have. And a `set_max_delay -from` or
//! `-to` cells was read by the placement's first round and nothing after
//! it, with no message.
//!
//! # What these would and would not catch
//!
//! They would catch the falling edge back in its clock's rising domain (no
//! `two edges of one clock` lines, the endpoints against the period), the
//! relation anything but the edges' (half the period, or a waveform's), a
//! maximum delay lost after placement again (the endpoints against the
//! period), a register on an inverted clock net left untimed on a clock tree
//! of its own, and a form the timing does not apply going quiet. They would
//! not catch the model's figures being wrong about a part, nor a hold
//! violation, which this flow does not analyse: a half-cycle path is where
//! hold is easiest and setup hardest, and only setup is checked.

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

/// Sixteen bits from the falling edge to the rising one through three
/// adders, and back through three more; `r` takes the last on the rising
/// edge. `a`, `p` and `n` are kept as registers, each bit its own.
const DESIGN: &str = "\
module edges (input wire clk, input wire d, input wire en, output wire q);
    reg [15:0] a = 16'd0, p = 16'd0, n = 16'd0;
    reg r = 1'b0;
    always @(negedge clk) a <= {a[14:0], d};
    always @(posedge clk)
        p <= ((a + {a[7:0], a[15:8]}) + ({a[2:0], a[15:3]} ^ 16'h5a5a)) + {a[10:0], a[15:11]};
    always @(negedge clk)
        if (en) n <= ((p + {p[4:0], p[15:5]}) + ({p[8:0], p[15:9]} ^ 16'h3c3c)) + {p[12:0], p[15:13]};
    always @(posedge clk) r <= ^n;
    assign q = r;
endmodule
";

/// The same registers with the falling edge written as a clock net inverted
/// in the design, which is how a module given `.clk(~clk)` arrives.
const INVERTED: &str = "\
module edges (input wire clk, input wire d, input wire en, output wire q);
    wire nclk = ~clk;
    reg [15:0] a = 16'd0, p = 16'd0, n = 16'd0;
    reg r = 1'b0;
    always @(posedge nclk) a <= {a[14:0], d};
    always @(posedge clk)
        p <= ((a + {a[7:0], a[15:8]}) + ({a[2:0], a[15:3]} ^ 16'h5a5a)) + {a[10:0], a[15:11]};
    always @(posedge nclk)
        if (en) n <= ((p + {p[4:0], p[15:5]}) + ({p[8:0], p[15:9]} ^ 16'h3c3c)) + {p[12:0], p[15:13]};
    always @(posedge clk) r <= ^n;
    assign q = r;
endmodule
";

/// Free LVCMOS33 balls of bank 14 and its clock-capable `W19`, and the
/// clock at `period` ns, as an XDC.
fn xdc(period: &str, more: &str) -> String {
    format!(
        "\
set_property -dict {{PACKAGE_PIN W19 IOSTANDARD LVCMOS33}} [get_ports clk]
set_property -dict {{PACKAGE_PIN AA20 IOSTANDARD LVCMOS33}} [get_ports d]
set_property -dict {{PACKAGE_PIN AA21 IOSTANDARD LVCMOS33}} [get_ports en]
set_property -dict {{PACKAGE_PIN W22 IOSTANDARD LVCMOS33 DRIVE 8}} [get_ports q]
create_clock -name clk -period {period} {more}[get_ports clk]
"
    )
}

/// The same as a `.rcf`.
fn rcf(period: &str) -> String {
    format!(
        "\
set_io -io_standard LVCMOS33 clk W19
set_io -io_standard LVCMOS33 d AA20
set_io -io_standard LVCMOS33 en AA21
set_io -io_standard LVCMOS33 -drive 8 q W22
create_clock -name clk -period {period} clk
"
    )
}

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
    /// The netlist it wrote.
    netlist: String,
}

/// Builds `source` with the constraints `text` in a file named `file`, and
/// returns the log, the endpoints file and the netlist, having checked that
/// it routed whole and that every bit decodes to the router's arcs.
fn build(root: &str, name: &str, source: &str, file: &str, text: &str) -> Built {
    let out = out_dir(name);
    let design = out.join("src.v");
    std::fs::write(&design, source).unwrap();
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
        netlist: std::fs::read_to_string(out.join("edges.v")).unwrap(),
        log,
    };
    let _ = std::fs::remove_dir_all(out);
    built
}

/// The line of `log` starting with `prefix`, past it.
fn line<'a>(log: &'a str, prefix: &str) -> &'a str {
    log.lines()
        .find_map(|l| l.strip_prefix(prefix))
        .unwrap_or_else(|| panic!("no `{prefix}` in:\n{log}"))
}

/// Every `endpoint <domain> <arrival> <required> <cell>.<pin>` line of an
/// endpoints file whose cell's name starts with `cell` and whose pin is `d`:
/// the domain, the arrival and what it is required by.
fn endpoints_of(file: &str, cell: &str) -> Vec<(String, f64, f64)> {
    file.lines()
        .filter_map(|l| l.strip_prefix("endpoint "))
        .filter_map(|l| {
            let (rest, pin) = l.rsplit_once(' ')?;
            let (name, role) = pin.rsplit_once('.')?;
            if !name.starts_with(cell) || role != "d" {
                return None;
            }
            let (rest, required) = rest.rsplit_once(' ')?;
            let (domain, at) = rest.rsplit_once(' ')?;
            Some((domain.to_owned(), at.parse().ok()?, required.parse().ok()?))
        })
        .collect()
}

const EDGES: &str = "note: the two edges of one clock, timed across from one edge to the other: ";
const ROUTED: &str = "note: routed paths between the two edges of one clock, timed: ";

/// The slack of the crossing `from` to `to` in a `ROUTED` line.
fn slack(routed: &str, from: &str, to: &str) -> f64 {
    let pair = format!("{from} to {to} ");
    let part = routed
        .split("; ")
        .find(|p| p.starts_with(&pair))
        .unwrap_or_else(|| panic!("no `{pair}` in `{routed}`"));
    part.rsplit_once("slack ")
        .and_then(|(_, s)| s.trim_end_matches(" ns").parse().ok())
        .unwrap_or_else(|| panic!("no slack in `{part}`"))
}

/// **A path from one edge of a clock to the other has half its period, each
/// way, and one that is too deep for that is late.** At 20 ns the three
/// adders between the edges have 10 ns and are in time; at 5 ns they have
/// 2.5 and are not, each way, where the whole period would have passed both.
/// The relation is said before placement; after the route each direction's
/// sixteen endpoints are counted against it, the clock is warned of
/// (`F0410`) with the endpoint and what it was allowed, the latest path
/// printed is the crossing with its 2.5 ns, and the endpoints file holds
/// every one of those endpoints to 2.5 ns and none to 5.
#[test]
fn paths_between_a_clocks_two_edges_have_half_its_period() {
    let Some(root) = chipdb() else { return };
    let slow = build(&root, "edges_slow", DESIGN, "t.xdc", &xdc("20.0", ""));
    assert_eq!(
        line(&slow.log, EDGES),
        "clk to clk (falling edge) 10.000 ns, clk (falling edge) to clk 10.000 ns",
        "{}",
        slow.log
    );
    let routed = line(&slow.log, ROUTED);
    assert!(routed.contains("of 10.00 ns between edges"), "{routed}");
    assert!(slack(routed, "clk", "clk (falling edge)") > 0.0, "{routed}");
    assert!(slack(routed, "clk (falling edge)", "clk") > 0.0, "{routed}");
    assert!(!slow.log.contains("F0410"), "{}", slow.log);

    let fast = build(&root, "edges_fast", DESIGN, "t.xdc", &xdc("5.0", ""));
    assert_eq!(
        line(&fast.log, EDGES),
        "clk to clk (falling edge) 2.500 ns, clk (falling edge) to clk 2.500 ns",
        "{}",
        fast.log
    );
    let routed = line(&fast.log, ROUTED);
    assert!(
        routed.contains("clk to clk (falling edge) 16 endpoint(s)"),
        "{routed}"
    );
    assert!(
        routed.contains("clk (falling edge) to clk 17 endpoint(s)"),
        "{routed}"
    );
    assert!(routed.contains("of 2.50 ns between edges"), "{routed}");
    let (down, up) = (
        slack(routed, "clk", "clk (falling edge)"),
        slack(routed, "clk (falling edge)", "clk"),
    );
    assert!(down < 0.0 && up < 0.0, "{routed}");
    // Late, but inside the period: before, neither was reported.
    assert!(down > -2.5 && up > -2.5, "{routed}");
    for clock in ["`clk`", "`clk (falling edge)`"] {
        let warned = format!("warning[F0410]: clock {clock} misses its period");
        assert!(fast.log.contains(&warned), "no `{warned}`:\n{}", fast.log);
    }
    assert!(
        fast.log
            .contains("(a path allowed 2.50 ns, which the estimate counts"),
        "{}",
        fast.log
    );
    assert!(
        fast.log.contains("pins, allowed 2.50 ns:"),
        "the latest path printed is not the crossing:\n{}",
        fast.log
    );
    // The endpoints file: `p` is reached from the falling edge alone and `n`
    // from the rising one alone, each bit held to half the period.
    for (cell, domain) in [("p$ff", "clk"), ("n$ff", "clk (falling edge)")] {
        let ends = endpoints_of(&fast.endpoints, cell);
        assert_eq!(ends.len(), 16, "{cell}: {ends:?}");
        for (at_domain, at, required) in &ends {
            assert_eq!(at_domain, domain, "{cell}: {ends:?}");
            assert!((required - 2.5).abs() < 1e-9, "{cell}: {ends:?}");
            assert!(*at > 0.0, "{cell}: {ends:?}");
        }
        assert!(
            ends.iter().any(|(_, at, required)| at > required),
            "{cell}: none late: {ends:?}"
        );
    }
    // And a path between two registers on one edge has the whole period:
    // `a`, a shift register on the falling edge.
    let own = endpoints_of(&fast.endpoints, "a$ff");
    assert!(!own.is_empty());
    for (domain, _, required) in &own {
        assert_eq!(domain, "clk (falling edge)");
        assert!((required - 5.0).abs() < 1e-9, "{own:?}");
    }
}

/// **A clock's waveform is what its edges are apart by.** High for 1.5 ns
/// of its 5: a path from the rising edge to the falling one has 1.5 ns, and
/// the path back 3.5.
#[test]
fn a_waveform_moves_the_falling_edge() {
    let Some(root) = chipdb() else { return };
    let built = build(
        &root,
        "edges_waveform",
        DESIGN,
        "t.xdc",
        &xdc("5.0", "-waveform {0 1.5} "),
    );
    assert_eq!(
        line(&built.log, EDGES),
        "clk to clk (falling edge) 1.500 ns, clk (falling edge) to clk 3.500 ns",
        "{}",
        built.log
    );
    for (cell, allowed) in [("p$ff", 3.5), ("n$ff", 1.5)] {
        let ends = endpoints_of(&built.endpoints, cell);
        assert_eq!(ends.len(), 16, "{cell}: {ends:?}");
        assert!(
            ends.iter().all(|(_, _, r)| (r - allowed).abs() < 1e-9),
            "{cell}: {ends:?}"
        );
    }
}

/// **A register clocked by an inverted clock net is one on the clock's
/// falling edge.** Written `wire nclk = ~clk; always @(posedge nclk)`, the
/// design is built as [`DESIGN`] is: `FDRE_1`s on the one clock, one global
/// buffer, and the same crossings timed against half the period. Until
/// 2026-12-12 the complement was a lookup table driving a second global
/// buffer, and the registers on it were in no clock's domain: they neither
/// started nor ended a timed path, so the path into `p` was missing from
/// every estimate rather than held to the wrong time.
#[test]
fn a_register_on_an_inverted_clock_net_is_on_the_falling_edge() {
    let Some(root) = chipdb() else { return };
    let built = build(&root, "edges_inverted", INVERTED, "t.xdc", &xdc("5.0", ""));
    assert_eq!(
        built.netlist.matches("BUFG ").count(),
        1,
        "{}",
        built.netlist
    );
    assert_eq!(
        built.netlist.matches("FDRE_1 ").count(),
        32,
        "{}",
        built.log
    );
    assert_eq!(
        line(&built.log, EDGES),
        "clk to clk (falling edge) 2.500 ns, clk (falling edge) to clk 2.500 ns",
        "{}",
        built.log
    );
    for cell in ["p$ff", "n$ff"] {
        let ends = endpoints_of(&built.endpoints, cell);
        assert_eq!(ends.len(), 16, "{cell}: {ends:?}");
        assert!(
            ends.iter().all(|(_, _, r)| (r - 2.5).abs() < 1e-9),
            "{cell}: {ends:?}"
        );
    }
}

/// **A maximum delay from cells, or to them, is what their paths are held
/// to after the route as before it, with `-datapath_only` or without.** At
/// 20 ns every path of the design is in time. `set_max_delay 2.0 -from` the
/// falling-edge register `a` holds the sixteen paths into `p` to 2 ns, not
/// to the 10 between the edges, and they are late; `-to` the register `n`
/// does the same to the paths into it. The endpoints file says 2.000 of
/// each, and the clock is warned of.
///
/// Until 2026-12-12 either changed the placement's first round and nothing
/// else: the routed estimate, the endpoints file and the verdict were those
/// of the design without it, and nothing said so.
#[test]
fn a_maximum_delay_on_cells_is_held_after_the_route() {
    let Some(root) = chipdb() else { return };
    for (name, constraint, cell, clock) in [
        (
            "edges_max_from",
            "set_max_delay -datapath_only 2.0 -from [get_cells {a_reg[*]}]\n",
            "p$ff",
            "`clk`",
        ),
        (
            "edges_max_from_pin",
            "set_max_delay 2.0 -from [get_pins {a_reg[*]/C}]\n",
            "p$ff",
            "`clk`",
        ),
        (
            "edges_max_to",
            "set_max_delay 2.0 -to [get_cells {n_reg[*]}]\n",
            "n$ff",
            "`clk (falling edge)`",
        ),
    ] {
        let text = xdc("20.0", "") + constraint;
        let built = build(&root, name, DESIGN, "t.xdc", &text);
        let ends = endpoints_of(&built.endpoints, cell);
        assert_eq!(ends.len(), 16, "{name}: {ends:?}");
        assert!(
            ends.iter().all(|(_, _, r)| (r - 2.0).abs() < 1e-9),
            "{name}: {ends:?}"
        );
        assert!(
            ends.iter().any(|(_, at, required)| at > required),
            "{name}: none late: {ends:?}"
        );
        let warned = format!("warning[F0410]: clock {clock} misses its period");
        assert!(built.log.contains(&warned), "{name}:\n{}", built.log);
        assert!(
            built.log.contains("(a path allowed 2.00 ns, which"),
            "{name}:\n{}",
            built.log
        );
        // The other crossing is as it was.
        let other = if cell == "p$ff" { "n$ff" } else { "p$ff" };
        let ends = endpoints_of(&built.endpoints, other);
        assert!(
            ends.iter()
                .all(|(_, at, r)| (r - 10.0).abs() < 1e-9 && at < r),
            "{name}: {ends:?}"
        );
    }
    // A longer one than the edges give relaxes the same paths: at 5 ns the
    // crossings are late against 2.5, and with 6 ns from `a` the paths into
    // `p` are in time.
    let text = xdc("5.0", "") + "set_max_delay 6.0 -from [get_cells {a_reg[*]}]\n";
    let built = build(&root, "edges_max_relaxed", DESIGN, "t.xdc", &text);
    let ends = endpoints_of(&built.endpoints, "p$ff");
    assert_eq!(ends.len(), 16, "{ends:?}");
    assert!(
        ends.iter()
            .all(|(_, at, r)| (r - 6.0).abs() < 1e-9 && at < r),
        "{ends:?}"
    );
}

/// **An exception naming both ends is applied to the paths between them,
/// and what the timing does not apply says so.** `a` (falling edge) is the
/// only start of the paths into `p` (rising), half the period of 20 ns
/// apart.
///
/// From an XDC, `set_max_delay 2.0 -from a -to p` holds `p`'s sixteen
/// endpoints to 2 ns and leaves `n`'s at 10; a `set_min_delay` is a warning
/// (`F0113`). `set_false_path -from a -to p` leaves `p` no timed endpoint.
/// From a `.rcf`, `set_multicycle_path 2 -setup -from a*`, by its start
/// alone, gives `p` the 10 ns between the edges and a period more; and an
/// exception whose start names nothing says it changes nothing.
///
/// Until 2026-12-13 each of the three forms was a warning that it was not
/// applied, and `p` was held to 10 ns whatever was written. Would catch any
/// of them back to that, a false path that only relaxes, and an exception
/// reaching the paths it does not name (`n`'s). Would not catch a path
/// through `p` to something else being touched: the design has none.
#[test]
fn an_exception_between_two_ends_is_applied_and_the_rest_say_so() {
    let Some(root) = chipdb() else { return };
    let text = xdc("20.0", "")
        + "set_max_delay 2.0 -from [get_cells {a_reg[*]}] -to [get_cells {p_reg[*]}]\n\
           set_min_delay 1.0 -from [get_cells {a_reg[*]}]\n";
    let built = build(&root, "edges_between_max", DESIGN, "t.xdc", &text);
    assert!(
        built.log.contains("`set_min_delay` is not honoured"),
        "{}",
        built.log
    );
    assert!(!built.log.contains("not applied"), "{}", built.log);
    let ends = endpoints_of(&built.endpoints, "p$ff");
    assert_eq!(ends.len(), 16, "{ends:?}");
    assert!(
        ends.iter().all(|(_, _, r)| (r - 2.0).abs() < 1e-9),
        "{ends:?}"
    );
    let ends = endpoints_of(&built.endpoints, "n$ff");
    assert!(
        !ends.is_empty() && ends.iter().all(|(_, _, r)| (r - 10.0).abs() < 1e-9),
        "{ends:?}"
    );

    let text = xdc("20.0", "")
        + "set_false_path -from [get_cells {a_reg[*]}] -to [get_cells {p_reg[*]}]\n";
    let built = build(&root, "edges_between_false", DESIGN, "t.xdc", &text);
    assert!(!built.log.contains("not applied"), "{}", built.log);
    let ends = endpoints_of(&built.endpoints, "p$ff");
    assert!(ends.is_empty(), "{ends:?}");
    let ends = endpoints_of(&built.endpoints, "n$ff");
    assert!(
        !ends.is_empty() && ends.iter().all(|(_, _, r)| (r - 10.0).abs() < 1e-9),
        "{ends:?}"
    );

    let text = rcf("20.0")
        + "set_multicycle_path 2 -setup -from a*\n\
           set_false_path -from nothing* -to p*\n";
    let built = build(&root, "edges_between_rcf", DESIGN, "t.rcf", &text);
    assert!(
        built.log.contains(
            "warning: `set_false_path -from nothing* -to p*` changes nothing: its `-from` names \
             no cell or pad of the placed design"
        ),
        "{}",
        built.log
    );
    let ends = endpoints_of(&built.endpoints, "p$ff");
    assert_eq!(ends.len(), 16, "{ends:?}");
    assert!(
        ends.iter().all(|(_, _, r)| (r - 30.0).abs() < 1e-9),
        "{ends:?}"
    );
}
