//! Frequency-driven clock-manager synthesis, end to end on the 7 series.
//!
//! A design asks for a clock by frequency — a `clock_mhz` attribute on an
//! undriven net it uses, beside a `create_clock` on the oscillator the board
//! feeds in — and the flow must pick a clock manager, solve its dividers,
//! place it on a site that holds it, configure it and route it, and the
//! bitstream must decode. This exercises the whole synthesis path, which two
//! defects had broken (see `docs/fpga-xray.md` and the commit that adds this):
//!
//! - the source clock on the `$pad` input was never found, so every request
//!   failed with `error[F0303] ... no clock is constrained on an input port`;
//! - a synthesized `MMCME2_BASE` — which the solver picks for the hundreds of
//!   lower target frequencies an MMCM can reach and a PLL cannot — was placed
//!   on a PLL site, where its configuration is refused.
//!
//! # What is CHECKED versus QUOTED
//!
//! - **CHECKED (measured here):** the request places on the right site
//!   (a PLL target on a `PLLE2_ADV` site, an MMCM target on an `MMCME2_ADV`
//!   one), configures that primitive, and its bitstream decodes with zero
//!   unexplained bits and arcs equal to the router's — all read back through
//!   this repository's Project X-Ray database by `--decode` and the flow's own
//!   verdict.
//! - **QUOTED:** the multiply/divide each request resolves to is the canonical
//!   ratio Vivado's Clocking Wizard writes for the same frequency from the same
//!   oscillator (200 MHz from 100 MHz: `DIVCLK_DIVIDE=1`, `CLKFBOUT_MULT=8`,
//!   `CLKOUT0_DIVIDE=4`, an 800 MHz VCO; 4.6875 MHz from 100 MHz on an MMCM:
//!   `DIVCLK_DIVIDE=1`, `CLKFBOUT_MULT_F=6`, `CLKOUT0_DIVIDE_F=128`, a 600 MHz
//!   VCO). That the register *bits* those parameters produce are Vivado's over
//!   a full sweep is itself CHECKED, by
//!   `fpga_xray_clocks::every_register_is_what_vivado_wrote`; the achieved
//!   frequency is exact by `fpga::pll`'s own solver tests.
//!
//! Skips cleanly without the Project X-Ray database, as every `fpga_xray` test
//! does.

#![cfg(all(feature = "fpga", feature = "cli"))]

use std::path::Path;
use std::process::Command;

const DEVICE: &str = "xc7a35t-cpg236";

/// The board's 100 MHz oscillator on `clk` (Basys 3's `W5`), a data pin and a
/// result pin, which every design here shares.
const RCF: &str = "\
set_io -io_standard LVCMOS33 clk W5
set_io -io_standard LVCMOS33 d V17
set_io -io_standard LVCMOS33 q U16
create_clock -name osc -period 10.0 clk
";

/// A shift register clocked by a generated clock, asked for by frequency. The
/// oscillator reaches only the clock manager, so `clk` clocks no flip-flop
/// directly; `sys` does, and nothing drives it, which is the request.
fn design(mhz: &str) -> String {
    format!(
        "\
module freq (
    input  wire clk,
    input  wire d,
    output reg  q
);
  (* clock_mhz = {mhz} *)
  wire sys;
  reg [7:0] sr;
  always @(posedge sys) sr <= {{sr[6:0], d}};
  always @(posedge sys) q <= sr[7];
endmodule
"
    )
}

/// The database root, or `None` with a line saying what is missing.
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
                "skipped: needs a Project X-Ray database with the CPG236 package; run \
                 `reticle fetch prjxray-db` or set RETICLE_CHIPDB to a prjxray-db checkout"
            );
            None
        }
    }
}

/// One frequency request through the whole flow.
struct Built {
    ok: bool,
    /// The flow's stderr: its decode verdict and the arc check live here.
    log: String,
    /// The mapped `<top>.v` the flow wrote: the primitive and its parameters.
    netlist: String,
    /// What `--decode` printed of the bitstream.
    decoded: String,
}

fn build(root: &str, name: &str, mhz: &str) -> Built {
    let out = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("freq")
        .join(name);
    let _ = std::fs::remove_dir_all(&out);
    std::fs::create_dir_all(&out).unwrap();
    // The input is not named `freq.v`: the flow writes its mapped netlist to
    // `<top>.v`, and a run refuses to overwrite a file it read.
    let v = out.join("design.v");
    let rcf = out.join("design.rcf");
    std::fs::write(&v, design(mhz)).unwrap();
    std::fs::write(&rcf, RCF).unwrap();
    let bit = out.join("freq.bit");
    let run = Command::new(env!("CARGO_BIN_EXE_reticle"))
        .args([
            "fpga", "--device", DEVICE, "--chipdb", root, "--top", "freq",
        ])
        .arg("--constraints")
        .arg(&rcf)
        .arg("--output-dir")
        .arg(&out)
        .arg("--bitstream")
        .arg(&bit)
        .arg(&v)
        .output()
        .expect("the reticle binary runs");
    let log = format!("{}\n{}", run.status, String::from_utf8_lossy(&run.stderr));
    if !run.status.success() {
        return Built {
            ok: false,
            log,
            netlist: String::new(),
            decoded: String::new(),
        };
    }
    let netlist = std::fs::read_to_string(out.join("freq.v")).unwrap_or_default();
    let decoded = Command::new(env!("CARGO_BIN_EXE_reticle"))
        .args(["fpga", "--device", DEVICE, "--chipdb", root, "--decode"])
        .arg(&bit)
        .output()
        .expect("the reticle binary runs");
    Built {
        ok: true,
        log,
        netlist,
        decoded: String::from_utf8_lossy(&decoded.stdout).into_owned(),
    }
}

/// The site kinds a decoded bitstream configures a clock manager on: the
/// `MMCME2_ADV` or `PLLE2_ADV` features it sets.
fn managers(decoded: &str) -> (bool, bool) {
    let mmcm = decoded.lines().any(|l| l.contains(" MMCME2_ADV."));
    let pll = decoded.lines().any(|l| l.contains(" PLLE2_ADV."));
    (mmcm, pll)
}

/// Both sacred checks on one built design: every set bit decodes (none left
/// unexplained) and the arcs those bits select are the router's. Reported as
/// the flow states them, so dropping either from the flow fails here.
fn sacred_checks(built: &Built) {
    assert!(
        built.log.contains("0 bit(s) unexplained"),
        "bits left unexplained:\n{}",
        built.log
    );
    assert!(
        built
            .log
            .contains("the interconnect arcs those bits select are exactly the ones"),
        "the arc check did not pass or was dropped:\n{}",
        built.log
    );
}

/// **A PLL-achievable request places and configures a `PLLE2_BASE` on a PLL
/// site, and its bitstream decodes.** 200 MHz from the board's 100 MHz, which a
/// PLL makes exactly. CHECKED: the site, the primitive and the decode. QUOTED:
/// the ratio is Vivado's wizard's (`CLKFBOUT_MULT=8`, `DIVCLK_DIVIDE=1`,
/// `CLKOUT0_DIVIDE=4`; an 800 MHz VCO). Would catch the source clock being lost
/// again (the request would refuse outright) or a PLL target landing on an MMCM
/// site; would not catch a wrong achieved frequency, which the solver's tests
/// pin.
#[test]
fn a_pll_frequency_request_places_configures_and_decodes() {
    let Some(root) = chipdb() else { return };
    let built = build(&root, "pll_200", "200");
    assert!(
        built.ok,
        "the 200 MHz request did not build:\n{}",
        built.log
    );
    assert!(
        built.netlist.contains("PLLE2_BASE"),
        "not a PLLE2_BASE:\n{}",
        built.netlist
    );
    assert!(
        built.netlist.contains(".DIVCLK_DIVIDE(1)"),
        "{}",
        built.netlist
    );
    assert!(
        built.netlist.contains(".CLKFBOUT_MULT(8)"),
        "{}",
        built.netlist
    );
    assert!(
        built.netlist.contains(".CLKOUT0_DIVIDE(4)"),
        "{}",
        built.netlist
    );
    let (mmcm, pll) = managers(&built.decoded);
    assert!(pll, "no PLLE2_ADV site configured:\n{}", built.decoded);
    assert!(
        !mmcm,
        "a PLL request landed on an MMCM site:\n{}",
        built.decoded
    );
    sacred_checks(&built);
}

/// **An MMCM-only request places and configures an `MMCME2_BASE` on an MMCM
/// site, and its bitstream decodes.** 4.6875 MHz from 100 MHz, which no PLL can
/// reach (its VCO floor is 800 MHz, so its slowest output from 100 MHz is
/// 800/128 = 6.25 MHz) but an MMCM can, its 600 MHz VCO dividing by 128.
/// CHECKED: the site, the primitive and the decode. QUOTED: the ratio is
/// Vivado's wizard's (`CLKFBOUT_MULT_F=6`, `DIVCLK_DIVIDE=1`,
/// `CLKOUT0_DIVIDE_F=128`). Would catch the MMCM target landing on a PLL site
/// (which the config layer refuses), which is the second defect this test
/// accompanies.
#[test]
fn an_mmcm_only_frequency_request_places_on_the_mmcm_site_and_decodes() {
    let Some(root) = chipdb() else { return };
    let built = build(&root, "mmcm_4m69", "4.6875");
    assert!(
        built.ok,
        "the 4.6875 MHz request did not build:\n{}",
        built.log
    );
    assert!(
        built.netlist.contains("MMCME2_BASE"),
        "not an MMCME2_BASE:\n{}",
        built.netlist
    );
    assert!(
        built.netlist.contains(".DIVCLK_DIVIDE(1)"),
        "{}",
        built.netlist
    );
    assert!(
        built.netlist.contains(".CLKFBOUT_MULT_F(6)"),
        "{}",
        built.netlist
    );
    assert!(
        built.netlist.contains(".CLKOUT0_DIVIDE_F(128)"),
        "{}",
        built.netlist
    );
    let (mmcm, pll) = managers(&built.decoded);
    assert!(mmcm, "no MMCME2_ADV site configured:\n{}", built.decoded);
    assert!(
        !pll,
        "an MMCM request landed on a PLL site:\n{}",
        built.decoded
    );
    sacred_checks(&built);
}
