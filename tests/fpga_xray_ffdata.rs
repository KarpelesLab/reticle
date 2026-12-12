//! A flip-flop whose data is a constant, on the real 7-series fabric: a one
//! is its lane's bypass input left undriven, and a zero is a lookup table
//! of its own that holds zeros, in its lane.
//!
//! `src/fpga/xray/ffdata.rs` has the account. `docs/fpga-xray.md`, "A
//! constant routed like a signal", has why neither is the design's one
//! shared constant table (it took the only wire into another flip-flop on
//! the N64 RDP and failed the route), and "A zero whose ground fan is
//! taken" why the zero is no longer a tie on the bypass input: its ground
//! is one of two fans a reset on the global clock network also needs, and
//! whether it was left was found out after the route.
//!
//! Skips without a Project X-Ray database, as every `fpga_xray` test does.

#![cfg(all(feature = "fpga", feature = "cli"))]

use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

/// The database root, or `None` with a line saying what is missing. The same
/// search as `tests/fpga_xray_slice_cells.rs`.
fn chipdb() -> Option<String> {
    let probe = "artix7/xc7a100tftg256-1/package_pins.csv";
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
                "skipped: needs a Project X-Ray database with the FTG256 package; run \
                 `reticle fetch prjxray-db` or set RETICLE_CHIPDB to a prjxray-db checkout"
            );
            None
        }
    }
}

/// Two registers whose data is a constant: `p` a preset register that clears
/// on the first edge (`FDPE`, `D` zero) and `q` a cleared one that sets (`FDCE`,
/// `D` one), the first stage of a reset synchroniser. Neither is a constant
/// output, so neither may be folded away.
const DESIGN: &str = "module ffdata(input clk, input arst, output p, output q);\n\
                      reg p_r, q_r;\n\
                      always @(posedge clk or posedge arst)\n\
                      if (arst) begin p_r <= 1'b1; q_r <= 1'b0; end\n\
                      else begin p_r <= 1'b0; q_r <= 1'b1; end\n\
                      assign p = p_r;\n\
                      assign q = q_r;\n\
                      endmodule\n";

const PINS: &str = "create_clock -name clk -period 10 clk\n\
                    set_io -io_standard LVCMOS33 clk N11\n\
                    set_io -io_standard LVCMOS33 arst L4\n\
                    set_io -io_standard LVCMOS33 p L5\n\
                    set_io -io_standard LVCMOS33 q M1\n";

/// **A flip-flop's constant one is its slice's bypass input left undriven,
/// its constant zero a table of its own, and no shared constant table is
/// built.** The log counts one bypass input left at its default and none
/// grounded; the netlist has one table named after the zero's register; the
/// bitstream, decoded, has one data mux on the bypass input (`<L>FFMUX.<L>X`
/// or `<L>5FFMUX.IN_B`), one on its lane's table (`<L>FFMUX.O6`), and no
/// ground fan feeding a `BYP_ALT`; and every bit decodes, the arcs exactly
/// the router's and the ties'.
///
/// Would catch the shared constant table back (the netlist would name
/// `const0$lut`), the zero back on the bypass input (a grounded `BYP_ALT`,
/// and the log's count), a one given a table (no bypass mux), and a zero's
/// table placed off its flip-flop's lane (no `O6` data mux: the zero would
/// be a routed signal). Would not catch what the part does: **nothing here
/// has been on a board**.
#[test]
fn a_constant_one_is_the_bypass_input_and_a_zero_a_table_of_its_own() {
    let Some(root) = chipdb() else { return };
    let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join("ffdata");
    let _ = std::fs::remove_dir_all(&out);
    std::fs::create_dir_all(&out).unwrap();
    let source = out.join("ffdata.v");
    let pins = out.join("ffdata.rcf");
    std::fs::write(&source, DESIGN).unwrap();
    std::fs::write(&pins, PINS).unwrap();
    let build = out.join("build");
    std::fs::create_dir_all(&build).unwrap();
    let bit = build.join("ffdata.bit");
    let run = Command::new(env!("CARGO_BIN_EXE_reticle"))
        .args(["fpga", "--device", "xc7a100t-ftg256", "--chipdb", &root])
        // Untimed, as written: docs/fpga.md, "Timing-driven by default".
        .arg("--no-timing-driven")
        .arg("--constraints")
        .arg(&pins)
        .arg("--output-dir")
        .arg(&build)
        .arg("--bitstream")
        .arg(&bit)
        .arg(&source)
        .output()
        .expect("the reticle binary runs");
    let log = String::from_utf8_lossy(&run.stderr).into_owned();
    assert!(run.status.success(), "{log}");
    // Never weakened: every set bit decodes, into exactly the router's arcs
    // and the ties'.
    for said in [
        " 0 bit(s) unexplained, 0 tile(s) with no segbits file",
        "the interconnect arcs those bits select are exactly the ones the router chose",
        "note: 0 flip-flop data input(s) tied to zero on their lane's bypass input, 1 left at \
         its VCC default",
    ] {
        assert!(log.contains(said), "nothing said `{said}`:\n{log}");
    }
    let netlist = std::fs::read_to_string(build.join("ffdata.v")).unwrap();
    assert!(
        !netlist.contains("const0") && !netlist.contains("const1"),
        "a shared constant lookup table was built:\n{netlist}"
    );
    assert_eq!(
        netlist.matches("p_r$ff$zero$lut").count(),
        1,
        "the zero's own table:\n{netlist}"
    );

    let run = Command::new(env!("CARGO_BIN_EXE_reticle"))
        .args(["fpga", "--device", "xc7a100t-ftg256", "--chipdb", &root])
        .arg("--decode")
        .arg(&bit)
        .output()
        .expect("the reticle binary runs");
    assert!(run.status.success());
    let decoded: Vec<(String, String)> = String::from_utf8_lossy(&run.stdout)
        .lines()
        .filter_map(|line| {
            let (tile, feature) = line.split_once(' ')?;
            Some((tile.to_owned(), feature.trim().to_owned()))
        })
        .collect();
    // A data mux on the bypass input for the one: `AFFMUX.AX` and the like,
    // or a five-input flip-flop's `A5FFMUX.IN_B`.
    let bypass_muxes: Vec<&(String, String)> = decoded
        .iter()
        .filter(|(_, f)| {
            let Some((_, mux)) = f.split_once('.') else {
                return false;
            };
            mux.ends_with("5FFMUX.IN_B")
                || mux
                    .split_once("FFMUX.")
                    .is_some_and(|(lane, from)| lane.len() == 1 && from == format!("{lane}X"))
        })
        .collect();
    assert_eq!(bypass_muxes.len(), 1, "{bypass_muxes:?}\n{decoded:?}");
    // And one on its lane's table, for the zero.
    let table_muxes = decoded
        .iter()
        .filter(|(_, f)| f.ends_with("FFMUX.O6"))
        .count();
    assert_eq!(table_muxes, 1, "{decoded:?}");
    // No ground on a bypass input: `GFAN<k>.GND_WIRE` and
    // `BYP_ALT<n>.GFAN<k>` in one interconnect tile.
    let grounded: BTreeSet<(&str, &str)> = decoded
        .iter()
        .filter_map(|(tile, f)| Some((tile.as_str(), f.strip_suffix(".GND_WIRE")?)))
        .filter(|(_, fan)| fan.starts_with("GFAN"))
        .collect();
    let bypass_grounds = decoded
        .iter()
        .filter(|(tile, f)| {
            f.split_once('.').is_some_and(|(to, from)| {
                to.starts_with("BYP_ALT") && grounded.contains(&(tile.as_str(), from))
            })
        })
        .count();
    assert_eq!(bypass_grounds, 0, "{grounded:?}\n{decoded:?}");
}

/// Seven registers, each loading a constant zero that reaches it through a
/// port of its module, and a shift register reading all seven so that none
/// is unread.
const THROUGH_PORTS: &str = "\
module va (input clk, input d, output reg q = 1'b0); always @(posedge clk) q <= d; endmodule
module vb (input clk, input d, output reg q = 1'b1); always @(posedge clk) q <= d; endmodule
module vc (input clk, input en, input d, output reg q = 1'b0);
  always @(posedge clk) if (en) q <= d;
endmodule
module vd (input clk, input rst, input en, input d, output reg q = 1'b0);
  always @(posedge clk) if (rst) q <= 1'b0; else if (en) q <= d;
endmodule
module ve (input clk, input rst, input en, input d, output reg q);
  always @(posedge clk) if (rst) q <= 1'b0; else if (en) q <= d;
endmodule
module vf (input clk, input rst, input en, input d, output reg q);
  always @(posedge clk or posedge rst) if (rst) q <= 1'b0; else if (en) q <= d;
endmodule
module vg (input clk, input rst, input en, input d, output reg q);
  always @(posedge clk) if (rst) q <= 1'b1; else if (en) q <= d;
endmodule
module ports (input clk, input en, input rst, input [1:0] a, output y);
  wire qa, qb, qc, qd, qe, qf, qg;
  va ua (clk, 1'b0, qa);
  vb ub (clk, 1'b0, qb);
  vc uc (clk, en, 1'b0, qc);
  vd ud (clk, rst, en, 1'b0, qd);
  ve ue (clk, rst, en, 1'b0, qe);
  vf uf (clk, rst, en, 1'b0, qf);
  vg ug (clk, rst, en, 1'b0, qg);
  reg [6:0] r = 7'd0;
  always @(posedge clk) r <= {r[5:0], a[0]} ^ {qa, qb, qc, qd, qe, qf, qg};
  assign y = ^r ^ a[1];
endmodule
";

/// **A constant that reaches a register through a module's port is
/// propagated, and the register goes wherever it can hold nothing else.**
/// Of seven registers loading zero through a port, five can only ever hold
/// zero — they start at zero or at nothing, and reset to zero if they reset
/// at all — and synthesis leaves none of them. Two must stay: `ub`, which
/// starts at one and is zero from the first edge, and `ug`, which a reset
/// sets to one. Each is one flip-flop with its data a constant, which is
/// what the tie on the bypass input is for.
///
/// This is synthesis alone, with no fabric database. Would catch a constant
/// stopping at a port (seven flip-flops), and a register that has to stay
/// being folded away with the rest (which would be a wrong design). Would
/// not catch what the fabric makes of the two that stay, which the other
/// tests here are for.
#[test]
fn a_constant_through_a_port_leaves_only_the_registers_that_must_stay() {
    let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join("ffdata_ports");
    let _ = std::fs::remove_dir_all(&out);
    std::fs::create_dir_all(&out).unwrap();
    let source = out.join("ports.v");
    std::fs::write(&source, THROUGH_PORTS).unwrap();
    let build = out.join("build");
    std::fs::create_dir_all(&build).unwrap();
    let run = Command::new(env!("CARGO_BIN_EXE_reticle"))
        .args(["fpga", "--device", "xc7a100t-ftg256"])
        .arg("--output-dir")
        .arg(&build)
        .arg(&source)
        .output()
        .expect("the reticle binary runs");
    let log = String::from_utf8_lossy(&run.stderr).into_owned();
    assert!(run.status.success(), "{log}");
    let netlist = std::fs::read_to_string(build.join("ports.v")).unwrap();
    let registers: Vec<&str> = netlist
        .lines()
        .map(str::trim)
        .filter(|l| l.starts_with("FD"))
        .collect();
    let of = |name: &str| registers.iter().filter(|l| l.contains(name)).count();
    assert_eq!(of("ub.q"), 1, "{registers:?}");
    assert_eq!(of("ug.q"), 1, "{registers:?}");
    for gone in ["ua.q", "uc.q", "ud.q", "ue.q", "uf.q"] {
        assert_eq!(of(gone), 0, "`{gone}` is still a flip-flop: {registers:?}");
    }
    // The seven of `r`, and the two that stay.
    assert_eq!(registers.len(), 9, "{registers:?}");
}

/// Sixty-four bytes that a reset on a global buffer sets to ones and an
/// enable loads with zero, the zero through a port, each byte's enable its
/// own.
const GLOBAL_RESET: &str = "\
module flag #(parameter W = 8)
    (input clk, input en, input rst, input [W-1:0] d, output reg [W-1:0] q);
  always @(posedge clk) if (rst) q <= {W{1'b1}}; else if (en) q <= d;
endmodule
module gfan #(parameter N = 64) (input clk, input en, input rst, input [1:0] a, output y);
  wire rst_g;
  BUFG rb (.I(rst), .O(rst_g));
  reg [8*N-1:0] acc = 0;
  wire [8*N-1:0] q;
  genvar i;
  generate for (i = 0; i < N; i = i + 1) begin : g
    flag f (.clk(clk), .en(acc[i] ^ en), .rst(rst_g), .d(8'h00), .q(q[8*i +: 8]));
  end endgenerate
  always @(posedge clk) acc <= {acc[8*N-2:0], a[0]} ^ q;
  reg o = 0;
  always @(posedge clk) o <= ^acc ^ a[1];
  assign y = o;
endmodule
";

const GLOBAL_RESET_PINS: &str = "\
set_io -io_standard LVCMOS33 clk W19
set_io -io_standard LVCMOS33 en AA20
set_io -io_standard LVCMOS33 rst AA21
set_io -io_standard LVCMOS33 a[0] AB18
set_io -io_standard LVCMOS33 a[1] AB21
set_io -io_standard LVCMOS33 -drive 8 y W22
create_clock -name clk -period 10 clk
";

/// **A flip-flop's constant zero does not stop a build whose reset is on a
/// global buffer, and cannot.** 512 flip-flops reset to one by a `BUFG`'s
/// output and loading zero. Each zero is a table of its flip-flop's own:
/// 512 of them in the netlist, each placed in its flip-flop's lane and read
/// over the slice's own wire, so nothing of them is routed and no ground fan
/// is asked for. The log counts no bypass input tied to zero and none that
/// took its zero from another slice's table; the decoded bitstream has no
/// grounded `BYP_ALT`; every bit decodes.
///
/// From 2026-12-09 a zero was a tie on the lane's bypass input, whose only
/// ground is one of the interconnect tile's two fans. A reset on the global
/// clock network reaches a slice's `SR` over the same fans, and where it
/// took the one a tie needed, the build stopped after its route: `tying a
/// flip-flop's data to Zero: no free GND_WIRE path reaches <tile>/<L>X
/// within two pips` (this design on `840a97c0`). A ground taken from an
/// empty slice's table instead (2026-12-12, `ebef9c43`) built this design
/// and still lost a full one, most of the part's tables in use, where no
/// empty slice was within reach.
///
/// Would catch the zero back on the bypass input (the log's count, a
/// grounded `BYP_ALT`) and a zero with no table. Would not catch a table
/// placed off its flip-flop's lane, which would be a routed signal and no
/// fault (`a_constant_one_is_the_bypass_input_and_a_zero_a_table_of_its_own`
/// looks for the lane's own mux), nor what the part does: **nothing here
/// has been on a board**.
#[test]
fn a_zero_under_a_global_reset_is_a_table_and_asks_for_no_fan() {
    let Some(root) = chipdb() else { return };
    if !Path::new(&format!("{root}/artix7/xc7a100tfgg484-1/package_pins.csv")).is_file() {
        eprintln!("skipped: the database has no XC7A100T FGG484 package");
        return;
    }
    let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join("ffdata_global_reset");
    let _ = std::fs::remove_dir_all(&out);
    std::fs::create_dir_all(&out).unwrap();
    let source = out.join("gfan.v");
    let pins = out.join("gfan.rcf");
    std::fs::write(&source, GLOBAL_RESET).unwrap();
    std::fs::write(&pins, GLOBAL_RESET_PINS).unwrap();
    let build = out.join("build");
    std::fs::create_dir_all(&build).unwrap();
    let bit = build.join("gfan.bit");
    let run = Command::new(env!("CARGO_BIN_EXE_reticle"))
        .args(["fpga", "--device", "xc7a100t-fgg484", "--chipdb", &root])
        .args(["--speed-grade", "2", "--offline"])
        .arg("--constraints")
        .arg(&pins)
        .arg("--output-dir")
        .arg(&build)
        .arg("--bitstream")
        .arg(&bit)
        .arg(&source)
        .output()
        .expect("the reticle binary runs");
    let log = String::from_utf8_lossy(&run.stderr).into_owned();
    assert!(run.status.success(), "{log}");
    for said in [
        " 0 bit(s) unexplained, 0 tile(s) with no segbits file",
        "the interconnect arcs those bits select are exactly the ones the router chose",
    ] {
        assert!(log.contains(said), "nothing said `{said}`:\n{log}");
    }
    for unsaid in [
        "flip-flop data input(s) tied to zero",
        "take it from an empty slice's lookup table",
    ] {
        assert!(!log.contains(unsaid), "`{unsaid}` was said:\n{log}");
    }
    let netlist = std::fs::read_to_string(build.join("gfan.v")).unwrap();
    assert_eq!(netlist.matches("$zero$lut").count(), 512, "{log}");

    let run = Command::new(env!("CARGO_BIN_EXE_reticle"))
        .args(["fpga", "--device", "xc7a100t-fgg484", "--chipdb", &root])
        .arg("--decode")
        .arg(&bit)
        .output()
        .expect("the reticle binary runs");
    assert!(run.status.success());
    let decoded: Vec<(String, String)> = String::from_utf8_lossy(&run.stdout)
        .lines()
        .filter_map(|line| {
            let (tile, feature) = line.split_once(' ')?;
            Some((tile.to_owned(), feature.trim().to_owned()))
        })
        .collect();
    let grounded: BTreeSet<(&str, &str)> = decoded
        .iter()
        .filter_map(|(tile, f)| Some((tile.as_str(), f.strip_suffix(".GND_WIRE")?)))
        .filter(|(_, fan)| fan.starts_with("GFAN"))
        .collect();
    let on_fans = decoded
        .iter()
        .filter(|(tile, f)| {
            f.split_once('.').is_some_and(|(to, from)| {
                to.starts_with("BYP_ALT") && grounded.contains(&(tile.as_str(), from))
            })
        })
        .count();
    assert_eq!(on_fans, 0, "{grounded:?}");
}

/// Forty-eight counters of sixteen bits that a reset on a global buffer
/// clears, each with an enable of its own, and a comparison of each.
const GLOBAL_RESET_CARRIES: &str = "\
module carries #(parameter N = 48) (input clk, input en, input rst, input [1:0] a, output y);
  wire rst_g;
  BUFG rb (.I(rst), .O(rst_g));
  reg [16*N-1:0] c = 0;
  reg [N-1:0] hit = 0;
  genvar i;
  generate for (i = 0; i < N; i = i + 1) begin : g
    wire [15:0] step = {c[16*((i + 1) % N) +: 12], a, en, 1'b1};
    always @(posedge clk)
      if (rst_g) c[16*i +: 16] <= 16'd0;
      else if (en ^ hit[(i + 3) % N]) c[16*i +: 16] <= c[16*i +: 16] + step;
    always @(posedge clk) hit[i] <= c[16*i +: 16] == {a, 14'd77 + i};
  end endgenerate
  reg o = 0;
  always @(posedge clk) o <= ^hit;
  assign y = o;
endmodule
";

/// **Every constant pin has its wires before anything is routed, and the
/// route goes round them.** 384 `CARRY4`s whose flip-flops a reset on a
/// global buffer clears: 240 of their generates are a constant zero on a
/// lane's bypass input, grounded over the interconnect tile's fans, the
/// same fans the reset reaches each slice's `SR` over. The wires are chosen
/// after placement, said, and closed to the router; the design routes, each
/// tie is where it was planned (the flow checks that itself, and a route
/// over a tie's wire is a fault it reports as its own), and none took a
/// ground from an empty slice's table, which is what a tie made after the
/// route fell back to when the reset had its fan. Every bit decodes.
///
/// Until 2026-12-12 the ties were made after the route from what it left.
/// This design was not seen to fail then: the router keeps off a fan a tie
/// will want when it can, and here it could. A full design could not, on
/// some seeds, and lost hours at its bitstream. **What this pins is that
/// the ties are decided first**, not that this design used to fail.
///
/// Would catch the plan not made or not said, a tie made over a wire a
/// route holds (the build stops, by the flow's own check), and a ground
/// taken from a table (the plan found its fan gone). Would not catch a
/// placement whose constants cannot be given wires at all, which stops
/// before routing with the cell and the pin named and which nothing here
/// provokes; nor what the part does: **nothing here has been on a board**.
#[test]
fn every_constant_pin_has_its_wires_before_routing() {
    let Some(root) = chipdb() else { return };
    if !Path::new(&format!("{root}/artix7/xc7a100tfgg484-1/package_pins.csv")).is_file() {
        eprintln!("skipped: the database has no XC7A100T FGG484 package");
        return;
    }
    let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join("ffdata_carries");
    let _ = std::fs::remove_dir_all(&out);
    std::fs::create_dir_all(&out).unwrap();
    let source = out.join("carries.v");
    let pins = out.join("carries.rcf");
    std::fs::write(&source, GLOBAL_RESET_CARRIES).unwrap();
    std::fs::write(&pins, GLOBAL_RESET_PINS).unwrap();
    let build = out.join("build");
    std::fs::create_dir_all(&build).unwrap();
    let run = Command::new(env!("CARGO_BIN_EXE_reticle"))
        .args(["fpga", "--device", "xc7a100t-fgg484", "--chipdb", &root])
        .args(["--speed-grade", "2", "--offline"])
        .arg("--constraints")
        .arg(&pins)
        .arg("--output-dir")
        .arg(&build)
        .arg("--bitstream")
        .arg(build.join("carries.bit"))
        .arg(&source)
        .output()
        .expect("the reticle binary runs");
    let log = String::from_utf8_lossy(&run.stderr).into_owned();
    assert!(run.status.success(), "{log}");
    for said in [
        "note: before routing, ",
        " wire(s) kept for the design's constant pins: ",
        "note: 240 carry generate(s) tied to zero on their lane's bypass input, 0 left at its \
         VCC default",
        " 0 bit(s) unexplained, 0 tile(s) with no segbits file",
        "the interconnect arcs those bits select are exactly the ones the router chose",
    ] {
        assert!(log.contains(said), "nothing said `{said}`:\n{log}");
    }
    assert!(
        !log.contains("take it from an empty slice's lookup table"),
        "a tie found its fan taken:\n{log}"
    );
    // The plan is said before the route's result is.
    let planned = log.find("note: before routing, ").unwrap();
    let routed = log.find("signal(s) with a reader routed").unwrap();
    assert!(planned < routed, "{log}");
}
