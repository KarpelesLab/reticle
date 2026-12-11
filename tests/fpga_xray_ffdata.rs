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
