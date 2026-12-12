//! Output delays (`set_output_delay`), built by the command line on the
//! XC7A100T and checked against what the flow reports and writes in its
//! endpoints file, never against hardware.
//!
//! A register that drives a pad, on a clock that comes in at another pad, is
//! read by a device outside that counts from the clock's edge at that pad:
//! the clock's way in to the register, the register's clock to output, the
//! route and the output buffer all come out of the time the device leaves.
//! A board with an XC7A100T and a ULPI PHY that supplies a 60 MHz clock and
//! asks 5 ns of setup on what the part drives leaves 11.7 ns for the four
//! together. Until 2026-12-12 an output delay was a warning and nothing
//! timed a path to a pad at all.
//!
//! # What these would and would not catch
//!
//! They would catch a pad an output delay names left untimed (no
//! `output_delay` line, no pad among the endpoints), the delay, the clock's
//! way in or the buffer left out of what a pad is held to, a register a
//! region holds far from its pad passed as in time, a placement that leaves
//! a free register far from the pad it drives, a pad's input side timed by
//! its output delay, a pad with no delay timed, a late pad not warned of,
//! `-clock_fall` held to the whole period, and another family taking the
//! constraint in silence. They would not catch the figures being wrong
//! about a part (the clock's way in is one figure a speed grade, not this
//! design's clock route, and the output buffer one figure whatever the
//! pad's standard), nor a hold violation at the device outside, which this
//! flow does not analyse.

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

/// Eleven registers on one clock, enough for it to take a global buffer:
/// `n` drives the pad `near`, `f` the pad `far`, and `b` the two pads of
/// `bus` through a tristate `oe` enables, which `r` reads back.
const DESIGN: &str = "\
module outdelay (input wire clk, input wire d, output wire near, output wire far,
                 inout wire [1:0] bus);
    reg [7:0] a = 8'd0;
    reg n = 1'b0, f = 1'b0, oe = 1'b0;
    reg [1:0] b = 2'd0, r = 2'd0;
    always @(posedge clk) begin
        a <= {a[6:0], d};
        n <= a[7];
        f <= ~a[7];
        oe <= a[3];
        b <= a[5:4] ^ r;
        r <= bus;
    end
    assign near = n;
    assign far = f;
    assign bus = oe ? b : 2'bzz;
endmodule
";

/// Free LVCMOS33 balls of bank 14 and its clock-capable `W19`, and a 20 ns
/// clock, as an XDC.
const PINS_XDC: &str = "\
set_property -dict {PACKAGE_PIN W19 IOSTANDARD LVCMOS33} [get_ports clk]
set_property -dict {PACKAGE_PIN AA20 IOSTANDARD LVCMOS33} [get_ports d]
set_property -dict {PACKAGE_PIN AA21 IOSTANDARD LVCMOS33} [get_ports near]
set_property -dict {PACKAGE_PIN W22 IOSTANDARD LVCMOS33} [get_ports far]
set_property -dict {PACKAGE_PIN Y21 IOSTANDARD LVCMOS33} [get_ports {bus[0]}]
set_property -dict {PACKAGE_PIN Y22 IOSTANDARD LVCMOS33} [get_ports {bus[1]}]
create_clock -name clk -period 20.0 [get_ports clk]
";

/// The same as a `.rcf`.
const PINS_RCF: &str = "\
set_io -io_standard LVCMOS33 clk W19
set_io -io_standard LVCMOS33 d AA20
set_io -io_standard LVCMOS33 near AA21
set_io -io_standard LVCMOS33 far W22
set_io -io_standard LVCMOS33 bus[0] Y21
set_io -io_standard LVCMOS33 bus[1] Y22
create_clock -name clk -period 20.0 clk
";

/// `f` held in the corner of the die opposite its pad.
const AWAY: &str = "\
create_pblock away
add_cells_to_pblock [get_pblocks away] [get_cells f_reg]
resize_pblock [get_pblocks away] -add {SLICE_X0Y190:SLICE_X3Y199}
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

/// One `output_delay` line of an endpoints file.
#[derive(Debug)]
struct Held {
    clock: String,
    arrival: f64,
    required: f64,
    slack: f64,
    clock_in: f64,
    data: f64,
    buffer: f64,
    delay: f64,
    pin: String,
}

/// The `output_delay` lines of an endpoints file: `output_delay <clock>
/// <arrival> <required> <slack> <the clock's way in> <register to buffer>
/// <buffer> <delay> <pad>.<role>`, the clock's name with spaces in it for a
/// falling edge.
fn held(file: &str) -> Vec<Held> {
    file.lines()
        .filter_map(|l| l.strip_prefix("output_delay "))
        .map(|l| {
            let mut words: Vec<&str> = l.split(' ').collect();
            let pin = words.pop().expect("a pin").to_owned();
            let mut figures = [0.0f64; 7];
            for slot in figures.iter_mut().rev() {
                *slot = words.pop().expect("a figure").parse().expect("a number");
            }
            let [arrival, required, slack, clock_in, data, buffer, delay] = figures;
            Held {
                clock: words.join(" "),
                arrival,
                required,
                slack,
                clock_in,
                data,
                buffer,
                delay,
                pin,
            }
        })
        .collect()
}

/// The `endpoint` lines whose pin is on a pad's buffer: `(pin, arrival,
/// required)`.
fn pad_endpoints(file: &str) -> Vec<(String, f64, f64)> {
    file.lines()
        .filter_map(|l| l.strip_prefix("endpoint "))
        .filter_map(|l| {
            let (rest, pin) = l.rsplit_once(' ')?;
            if !pin.contains("$io") {
                return None;
            }
            let (rest, required) = rest.rsplit_once(' ')?;
            let (_, at) = rest.rsplit_once(' ')?;
            Some((pin.to_owned(), at.parse().ok()?, required.parse().ok()?))
        })
        .collect()
}

/// **A register held far from its pad misses the pad's output delay, a near
/// one meets it, and the report says of each what its figure is made of.**
/// Every output of the design is given 8 ns before the edge of its 20 ns
/// clock, so each pad has 12 ns from the clock's edge at the clock's pad.
/// `f` is held by a pblock in the corner of the die opposite its pad, and
/// the rest are free.
///
/// Each of the six paths (four data pins, two tristate enables) is an
/// `output_delay` line whose arrival is the clock's way in, the register to
/// the buffer and the buffer, against 12 ns; the same six are endpoints of
/// `clk` with the delay in their capture, against the period. `far` is late
/// and the others in time; the clock is warned of as missing its period
/// (`F0410`) with the pad named as one an output delay holds; the `-min`
/// lines are a warning once. What `bus` carries in is not timed by its
/// output delay: no endpoint of `r`.
#[test]
fn a_far_register_misses_its_output_delay_and_a_near_one_meets_it() {
    let Some(root) = chipdb() else { return };
    let text = format!(
        "{PINS_XDC}{AWAY}\
         set_output_delay -clock clk -max 8.0 [get_ports {{near far bus[*]}}]\n\
         set_output_delay -clock clk -min 0.0 [get_ports {{near far}}]\n\
         set_output_delay -clock clk -min 0.0 [get_ports {{bus[*]}}]\n"
    );
    let built = build(&root, "output_delay_far", "t.xdc", &text);
    let pads = held(&built.endpoints);
    let pins: Vec<&str> = pads.iter().map(|h| h.pin.as_str()).collect();
    let mut sorted = pins.clone();
    sorted.sort_unstable();
    assert_eq!(
        sorted,
        [
            "bus$io0.dout",
            "bus$io0.oe",
            "bus$io1.dout",
            "bus$io1.oe",
            "far$io0.dout",
            "near$io0.dout"
        ],
        "{}",
        built.endpoints
    );
    for h in &pads {
        assert_eq!(h.clock, "clk", "{h:?}");
        assert!((h.delay - 8.0).abs() < 1e-9, "{h:?}");
        assert!((h.required - 12.0).abs() < 1e-9, "{h:?}");
        assert!(
            (h.arrival - (h.clock_in + h.data + h.buffer)).abs() < 0.002,
            "{h:?}"
        );
        assert!((h.slack - (h.required - h.arrival)).abs() < 0.002, "{h:?}");
        // The clock's way in and the buffer are each more than a register's
        // clock to output, and the same for every pad.
        assert!(h.clock_in > 1.0 && h.buffer > 1.0, "{h:?}");
        assert!((h.clock_in - pads[0].clock_in).abs() < 1e-9, "{h:?}");
        assert!((h.buffer - pads[0].buffer).abs() < 1e-9, "{h:?}");
        assert!(h.data > 0.3, "at least a clock to output: {h:?}");
    }
    let of = |pin: &str| pads.iter().find(|h| h.pin == pin).unwrap();
    let (near, far) = (of("near$io0.dout"), of("far$io0.dout"));
    assert!(far.slack < 0.0, "{far:?}");
    assert!(far.data > near.data + 2.0, "{far:?} against {near:?}");
    for h in pads.iter().filter(|h| h.pin != "far$io0.dout") {
        assert!(h.slack > 0.0, "{h:?}");
    }
    // The same paths as endpoints of the clock, the delay in their capture.
    let ends = pad_endpoints(&built.endpoints);
    assert_eq!(ends.len(), 6, "{ends:?}");
    for (pin, at, required) in &ends {
        let h = of(pin);
        assert!((required - 20.0).abs() < 1e-9, "{pin}");
        assert!((at - (h.arrival + h.delay)).abs() < 0.002, "{pin}: {at}");
    }
    assert!(
        !built
            .endpoints
            .lines()
            .any(|l| l.starts_with("endpoint ") && l.contains(" r$ff")),
        "what the bus carries in is timed:\n{}",
        built.endpoints
    );
    // What the build says.
    for said in [
        "note: output delays: 4 pad(s) held to be settled before an edge of their clock",
        "note: routed output delays: 6 path group(s) to 4 pad(s), 1 late",
        "    far$io0.dout (clk): ",
        ", LATE",
        "and 5 more with more slack",
        "warning[F0410]: clock `clk` misses its period",
        "the latest is `far$io0`.dout (a pad held by an output delay of 8.00 ns",
    ] {
        assert!(built.log.contains(said), "no `{said}`:\n{}", built.log);
    }
    assert_eq!(
        built
            .log
            .matches("`set_output_delay -min` is read and not checked")
            .count(),
        1,
        "{}",
        built.log
    );
    assert!(!built.log.contains("is not honoured"), "{}", built.log);
}

/// **Free, the register is placed where its pad's delay is met; and with no
/// output delay no pad is timed.** The same design and delay without the
/// pblock: all six paths have slack, `far`'s register a few tenths of a
/// nanosecond of route from its pad as `near`'s is, and no clock misses its
/// period. Then with no output delay at all: no `output_delay` line, no pad
/// among the endpoints and nothing said of output delays, which is every
/// design before this.
#[test]
fn a_free_register_meets_its_output_delay_and_no_delay_times_no_pad() {
    let Some(root) = chipdb() else { return };
    let text =
        format!("{PINS_XDC}set_output_delay -clock clk -max 8.0 [get_ports {{near far bus[*]}}]\n");
    let built = build(&root, "output_delay_free", "t.xdc", &text);
    let pads = held(&built.endpoints);
    assert_eq!(pads.len(), 6, "{}", built.endpoints);
    for h in &pads {
        assert!(h.slack > 0.0, "{h:?}");
        assert!(h.data < 3.0, "a register near its pad: {h:?}");
    }
    assert!(
        built
            .log
            .contains("note: routed output delays: 6 path group(s) to 4 pad(s), 0 late"),
        "{}",
        built.log
    );
    assert!(!built.log.contains("F0410"), "{}", built.log);

    let built = build(&root, "output_delay_none", "t.xdc", PINS_XDC);
    assert!(held(&built.endpoints).is_empty(), "{}", built.endpoints);
    assert!(
        pad_endpoints(&built.endpoints).is_empty(),
        "{}",
        built.endpoints
    );
    assert!(!built.log.contains("output delay"), "{}", built.log);
}

/// **A `.rcf` says it too, `-clock_fall` is against the falling edge, and
/// another family says it holds no pad to one.** From a `.rcf`: `near` 8 ns
/// before the rising edge and `far` 3 ns before the falling one, which the
/// registers on the rising edge reach in the 10 ns the clock is high, so
/// `far` has 7 ns from the clock's edge and `near` 12. On an iCE40 the same
/// constraint is a warning (`F0113`) that it is not honoured.
#[test]
fn an_rcf_holds_a_pad_to_either_edge_and_another_family_says_it_does_not() {
    let out = out_dir("output_delay_ice40");
    let design = out.join("src.v");
    std::fs::write(&design, DESIGN).unwrap();
    let constraints = out.join("t.rcf");
    std::fs::write(
        &constraints,
        "set_io clk 21\ncreate_clock -name clk -period 20 clk\n\
         set_output_delay -clock clk 8 near\n",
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
            "warning[F0113]: `set_output_delay` is not honoured on `ice40-hx1k-tq144`: only \
             the 7-series flow holds a pad to an output delay"
        ),
        "{log}"
    );
    let _ = std::fs::remove_dir_all(out);

    let Some(root) = chipdb() else { return };
    let text = format!(
        "{PINS_RCF}set_output_delay -clock clk -max 8.0 near\n\
         set_output_delay -clock clk -clock_fall 3.0 far\n"
    );
    let built = build(&root, "output_delay_rcf", "t.rcf", &text);
    let pads = held(&built.endpoints);
    assert_eq!(pads.len(), 2, "{}", built.endpoints);
    let of = |pin: &str| pads.iter().find(|h| h.pin == pin).unwrap();
    let (near, far) = (of("near$io0.dout"), of("far$io0.dout"));
    assert_eq!(near.clock, "clk");
    assert!((near.required - 12.0).abs() < 1e-9, "{near:?}");
    assert_eq!(far.clock, "clk (falling edge)");
    assert!((far.delay - 3.0).abs() < 1e-9, "{far:?}");
    assert!((far.required - 7.0).abs() < 1e-9, "{far:?}");
    assert!(
        built.log.contains(
            "note: the two edges of one clock, timed across from one edge to the other: clk to \
             clk (falling edge) 10.000 ns"
        ),
        "{}",
        built.log
    );
    assert!(
        built
            .log
            .contains("note: output delays: 2 pad(s) held to be settled"),
        "{}",
        built.log
    );
}
