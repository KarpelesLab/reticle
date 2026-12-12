//! A flip-flop whose data is a constant, on the real 7-series fabric: tied on
//! its lane's bypass input, not given a lookup table routed like a signal.
//!
//! `src/fpga/xray/ffdata.rs` has the account and says what of it is measured
//! (the interconnect's ground, on a `CARRY4` generate's identical tie) and
//! what is inferred (that Vivado ties a flip-flop's data this way: no fixture
//! here has one). `docs/fpga-xray.md`, "A constant routed like a signal", has
//! why: the one constant table the flow built for a design took the only wire
//! into another flip-flop on the N64 RDP and failed the route.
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

/// **A flip-flop's constant data is its slice's bypass input, grounded in the
/// interconnect tile beside it for a zero and left undriven for a one, and no
/// constant lookup table is built.** The log counts one tie of each; the
/// bitstream, decoded, has a data mux on the bypass input for each register
/// (`<L>FFMUX.<L>X` or `<L>5FFMUX.IN_B`), and a ground fan off `GND_WIRE`
/// feeding a `BYP_ALT` in an interconnect tile; and every bit decodes, the arcs
/// exactly the router's and the ties'.
///
/// Would catch the constant table back (the netlist would name `const0$lut`,
/// and the log count no tie), a tie made without its data mux (the register
/// would read its lane's table instead, and no bypass mux would decode), and a
/// zero left undriven, which reads one (no grounded `BYP_ALT`). Would not catch
/// a tie on another lane's bypass than the register's, which decodes the same
/// in a count, nor what the part does: **nothing here has been on a board**;
/// nor what the RDP met, a tile with no wire left, which
/// `fpga_xray_fgg484`'s `the_rdp_routes_at_seed_1_without_placing_again` is for.
#[test]
fn a_flip_flops_constant_data_is_tied_on_its_bypass_input() {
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
        "note: 1 flip-flop data input(s) tied to zero on their lane's bypass input, 1 left at \
         its VCC default",
    ] {
        assert!(log.contains(said), "nothing said `{said}`:\n{log}");
    }
    let netlist = std::fs::read_to_string(build.join("ffdata.v")).unwrap();
    assert!(
        !netlist.contains("const0") && !netlist.contains("const1"),
        "a constant lookup table was built:\n{netlist}"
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
    // A data mux on the bypass input, one per register: `AFFMUX.AX` and the
    // like, or a five-input flip-flop's `A5FFMUX.IN_B`.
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
    assert_eq!(bypass_muxes.len(), 2, "{bypass_muxes:?}\n{decoded:?}");
    // The zero's ground: `GFAN<k>.GND_WIRE` and `BYP_ALT<n>.GFAN<k>` in one
    // interconnect tile.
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
    assert_eq!(bypass_grounds, 1, "{grounded:?}\n{decoded:?}");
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
/// global buffer.** 512 flip-flops reset to one by a `BUFG`'s output and
/// loading zero. The reset reaches a slice's `SR` from the clock network
/// only over one of its interconnect tile's two ground fans, and where it
/// takes one, a flip-flop on a lane that fan grounds has no fan left for its
/// zero. Those take it from an empty slice's lookup table, over wires
/// nothing uses; the rest are tied on their fan as before. Every bit
/// decodes, the arcs exactly the router's and the ties'.
///
/// Until 2026-12-12 such a build stopped after its route: `tying a
/// flip-flop's data to Zero: no free GND_WIRE path reaches <tile>/<L>X
/// within two pips`. Which flip-flops meet it is the router's doing: a fan
/// kept for a tie costs the reset a million, so it takes another wherever
/// one is free, and sixteen of these bytes are few enough for that (which
/// is how that size, the first reproduction, stopped reproducing when the
/// router's lookahead changed on 2026-12-12). At sixty-four some tied lanes
/// lose their fan, six on the day this was written.
///
/// Would catch the tie failing again, a zero left untied (it would read one;
/// the count of data muxes on a bypass input would fall short of the 512),
/// and a tie over a wire the router used (the arcs would not be exactly the
/// router's and the ties'). **It asks that at least one zero came from a
/// table**, so that it cannot pass by no longer meeting the case: if a
/// router keeps every fan free here, it fails and says so, and the design
/// wants making denser; `bram`'s
/// `a_bypass_zero_with_no_fan_comes_from_an_empty_table` pins the tie itself
/// whatever the router does. Would not catch a table that is not empty being
/// taken for one, except through that same decode, nor what the part does:
/// **nothing here has been on a board**.
#[test]
fn a_zero_whose_ground_fan_a_global_reset_took_comes_from_an_empty_table() {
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
        "note: 512 flip-flop data input(s) tied to zero on their lane's bypass input, 0 left at \
         its VCC default",
    ] {
        assert!(log.contains(said), "nothing said `{said}`:\n{log}");
    }
    let from_tables: usize = log
        .lines()
        .find_map(|l| {
            l.strip_prefix("note: ")?
                .strip_suffix(
                    " of the bypass inputs tied to zero take it from an empty slice's lookup \
                     table, their tile's ground fan carrying a signal",
                )?
                .parse()
                .ok()
        })
        .unwrap_or_else(|| {
            panic!(
                "no bypass input took its zero from a table: the router kept every ground fan \
                 free on this design, so it no longer meets the case it is here for, and wants \
                 making denser (the tie itself is pinned by `bram`'s unit test):\n{log}"
            )
        });
    assert!((1..512).contains(&from_tables), "{from_tables}:\n{log}");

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
    // Every one of the 512 has its data mux on the bypass input.
    let bypass_muxes = decoded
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
        .count();
    assert!(bypass_muxes >= 512, "{bypass_muxes}");
    // Those on a fan: a `BYP_ALT<n>` off a fan that `GND_WIRE` drives. The
    // rest of the 512 are the tables'.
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
    assert_eq!(on_fans + from_tables, 512, "{on_fans} on fans:\n{log}");
}
