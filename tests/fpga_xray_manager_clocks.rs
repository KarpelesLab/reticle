//! A clock-input pin of an `MMCME2_BASE`/`PLLE2_BASE`, and the region a
//! manager's outputs need, on the XC7A100T — the two faults of issues #16
//! and #17, built by the command line and checked against what the flow
//! writes and decodes, never against hardware.
//!
//! # Issue #16 — a pin straight into an MMCM is buffered like Vivado
//!
//! An `MMCME2_BASE` whose `CLKIN1` is the clock input port directly never
//! raised `LOCKED` on an XC7A100T, while the same source through a `BUFG`
//! did. Vivado takes a clock-capable pin into a clock manager over the
//! global clock network; this flow did so only when the pin also clocked
//! ordinary flip-flops, and otherwise left it on general interconnect and
//! warned the net clocked nothing (`F0212`). The clock-buffer insertion now
//! treats a manager's `CLKIN1`/`CLKIN2` (and a pin-driven `CLKFBIN`) as a
//! clock sink that earns a global buffer below the fanout threshold, and
//! the timing check no longer calls such a reference clock idle. The
//! feedback a manager closes on itself (`CLKFBOUT` -> `CLKFBIN`) stays a
//! plain wire, as both this flow's PLL solver and Vivado assume.
//!
//! # Issue #17 — no bitstream unless routed, and the manager's clock region
//!
//! A design that is not fully routed had its `.bit` and `.bin` written all
//! the same; loaded on a part the device configured, raised DONE and did
//! nothing, which read as a hardware fault. Nothing is written now unless
//! every signal with a reader is routed.
//!
//! And a manager's outputs reach the interconnect across its whole clock
//! region, not just the region's `HCLK` row: a `PLLE2_BASE`/`MMCME2_BASE`
//! design built with no `--region` grew the box only far enough to hold the
//! manager's site, stopped partway up its clock region, and left the MMCM's
//! `LOCKED` with no wire to the pad that read it. The grown region now holds
//! every clock region a manager sits in whole, and the design routes.
//!
//! # What these would and would not catch
//!
//! The first would catch the pin-into-manager buffer lost again (the design
//! would route but `CLKIN1` would read the pad's net, which does not lock on
//! the part — nothing here runs on a part, so it checks the netlist and the
//! bits, not locking), the `F0212` warning returning, or a buffer wrongly
//! dropped into the feedback loop. The second would catch a bitstream
//! written for an unrouted design, and the region grown too small for a
//! manager's outputs. None would catch a fault that only shows on silicon:
//! these build, route and decode, and a person has run neither on a part.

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

/// Writes `text` to `dir/name` and returns the path.
fn write(dir: &Path, name: &str, text: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, text).unwrap();
    path
}

/// A clean output directory under the test binary's temp dir.
fn out_dir(name: &str) -> PathBuf {
    let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&out);
    std::fs::create_dir_all(&out).unwrap();
    out
}

/// The clock input pin is an MRCC ball of bank 14; the outputs are free
/// LVCMOS33 balls of the same bank.
const RCF16: &str = "\
set_io -io_standard LVCMOS33 clk50 W19
set_io -io_standard LVCMOS33 -drive 8 link1 AA20
set_io -io_standard LVCMOS33 -drive 8 link2 AB18
create_clock -name sys -period 20.0 clk50
";

/// Issue #16's minimal design: an `MMCME2_BASE` fed from the clock pin
/// directly, its `CLKOUT2` through a `BUFG` to a counter, `LOCKED` out.
const DESIGN16: &str = "\
module t (input wire clk50, output wire link1, link2);
    wire fb, o2, locked, clk;
    MMCME2_BASE #(.CLKIN1_PERIOD(20.0), .CLKFBOUT_MULT_F(20.0), .DIVCLK_DIVIDE(1), .CLKOUT2_DIVIDE(16))
        u_mmcm (.CLKIN1(clk50), .CLKFBIN(fb), .CLKFBOUT(fb), .CLKOUT2(o2), .LOCKED(locked), .RST(1'b0), .PWRDWN(1'b0));
    BUFG g2 (.I(o2), .O(clk));
    reg [19:0] hb = 20'd0; always @(posedge clk) hb <= hb + 20'd1;
    assign link1 = hb[15]; assign link2 = locked;
endmodule
";

const RCF17: &str = "\
set_io -io_standard LVCMOS33 clk50 W19
set_io -io_standard LVCMOS33 -drive 8 link1 AA20
set_io -io_standard LVCMOS33 -drive 8 link2 AA21
set_io -io_standard LVCMOS33 -drive 8 link3 AB18
set_io -io_standard LVCMOS33 -drive 8 link4 AB21
set_io -io_standard LVCMOS33 -drive 8 link5 AB22
";

/// Issue #17's design: a `PLLE2_BASE` and an `MMCME2_BASE`, each fed from
/// the pin, with both `LOCKED`s and three counters driving outputs.
const DESIGN17: &str = "\
module plltest (input wire clk50, output wire link1, link2, link3, link4, link5);
    wire pfb, pout, plock, pclk;
    PLLE2_BASE #(.CLKIN1_PERIOD(20.0), .CLKFBOUT_MULT(20), .DIVCLK_DIVIDE(1), .CLKOUT0_DIVIDE(16))
        u_pll (.CLKIN1(clk50), .CLKFBIN(pfb), .CLKFBOUT(pfb), .CLKOUT0(pout), .LOCKED(plock), .RST(1'b0), .PWRDWN(1'b0));
    BUFG gp (.I(pout), .O(pclk));
    wire mfb, mout, mlock, mclk;
    MMCME2_BASE #(.CLKIN1_PERIOD(20.0), .CLKFBOUT_MULT_F(20.0), .DIVCLK_DIVIDE(1), .CLKOUT1_DIVIDE(16))
        u_mmcm (.CLKIN1(clk50), .CLKFBIN(mfb), .CLKFBOUT(mfb), .CLKOUT1(mout), .LOCKED(mlock), .RST(1'b0), .PWRDWN(1'b0));
    BUFG gm (.I(mout), .O(mclk));
    reg [15:0] a = 16'd0, b = 16'd0, c = 16'd0;
    always @(posedge pclk) a <= a + 16'd1;
    always @(posedge mclk) b <= b + 16'd1;
    always @(posedge clk50) c <= c + 16'd1;
    assign link1 = a[15]; assign link2 = b[15]; assign link3 = plock; assign link4 = mlock; assign link5 = c[15];
endmodule
";

/// The standing arguments for a build on this part.
fn base_args() -> Vec<String> {
    [
        "fpga",
        "--device",
        "xc7a100t-fgg484",
        "--speed-grade",
        "2",
        "--timing-driven",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect()
}

/// Every signal with a reader is routed, read off the `N of N` note.
fn fully_routed(stderr: &str) -> bool {
    stderr
        .lines()
        .find_map(|line| {
            line.strip_prefix("note: ")
                .and_then(|l| l.strip_suffix(" signal(s) with a reader routed"))
        })
        .and_then(|counts| counts.split_once(" of "))
        .map(|(done, of)| done == of)
        .unwrap_or(false)
}

#[test]
fn a_pin_direct_mmcm_is_buffered_like_vivado() {
    let Some(root) = chipdb() else { return };
    let out = out_dir("mgr-clk-pin-direct-mmcm");
    // The input is named apart from `<top>.v`, which the flow writes into
    // the same directory and refuses to overwrite a file it read.
    let design = write(&out, "src.v", DESIGN16);
    let rcf = write(&out, "t.rcf", RCF16);
    let bit = out.join("t.bit");
    let run = Command::new(env!("CARGO_BIN_EXE_reticle"))
        .args(base_args())
        .args(["--chipdb", &root])
        .arg("--constraints")
        .arg(&rcf)
        .arg("--output-dir")
        .arg(&out)
        .arg("--bitstream")
        .arg(&bit)
        .arg(&design)
        .output()
        .expect("the reticle binary runs");
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(run.status.success(), "{stderr}");
    assert!(!stderr.contains("NOT FULLY ROUTED"), "{stderr}");
    assert!(fully_routed(&stderr), "not fully routed:\n{stderr}");
    // The pin now clocks the manager, so the stale warning is gone.
    assert!(
        !stderr.contains("does not clock anything"),
        "the F0212 warning came back:\n{stderr}"
    );
    // Both sacred checks, computed by the flow and printed: every set bit
    // decodes, and the arcs those bits select are the router's.
    assert!(
        stderr.contains("0 bit(s) unexplained"),
        "a set bit did not decode:\n{stderr}"
    );
    assert!(
        stderr.contains("the interconnect arcs those bits select are exactly the ones the router"),
        "the arcs are not the router's:\n{stderr}"
    );
    assert!(bit.is_file(), "no bitstream written:\n{stderr}");
    // The netlist the flow wrote shows the fix: a `BUFG` on the clock pin
    // (`clk50$gbuf` driving `clk50$gb`), the MMCM's `CLKIN1` fed from that
    // buffer, and the feedback left a plain wire from `CLKFBOUT`.
    let netlist = std::fs::read_to_string(out.join("t.v")).unwrap();
    assert!(
        netlist.contains("clk50$gbuf"),
        "no global buffer was inserted on the clock pin:\n{netlist}"
    );
    assert!(
        netlist.contains(".CLKIN1(clk50$gb)"),
        "the MMCM's CLKIN1 is not fed from the buffer:\n{netlist}"
    );
    assert!(
        !netlist.contains(".CLKIN1(clk50)"),
        "the MMCM's CLKIN1 is still on the bare pin net:\n{netlist}"
    );
    assert!(
        netlist.contains(".CLKFBIN(\\u_mmcm.CLKFBOUT "),
        "the feedback is not a plain wire from CLKFBOUT:\n{netlist}"
    );
}

#[test]
fn an_unrouted_design_writes_no_bitstream() {
    let Some(root) = chipdb() else { return };
    let out = out_dir("mgr-clk-unrouted");
    let design = write(&out, "src.v", DESIGN17);
    let rcf = write(&out, "plltest.rcf", RCF17);
    let bit = out.join("plltest.bit");
    let bin = out.join("plltest.bin");
    // An explicit region that holds every site the design needs but stops
    // partway up the MMCM's clock region, so the manager places and its
    // `LOCKED` cannot route: the grown-region fix does not apply to a region
    // given on the command line, which is taken as it is.
    let run = Command::new(env!("CARGO_BIN_EXE_reticle"))
        .args(base_args())
        .args(["--chipdb", &root, "--region", "0,78,78,152"])
        .arg("--constraints")
        .arg(&rcf)
        .arg("--output-dir")
        .arg(&out)
        .arg("--bitstream")
        .arg(&bit)
        .arg("--bin-file")
        .arg(&design)
        .output()
        .expect("the reticle binary runs");
    let stderr = String::from_utf8_lossy(&run.stderr);
    // If this region ever routes, the test has lost its point rather than
    // found a bug: say so and skip instead of asserting the wrong thing.
    if !stderr.contains("NOT FULLY ROUTED") {
        eprintln!("skipped: the region now routes, so it no longer tests the refusal:\n{stderr}");
        return;
    }
    assert!(
        !run.status.success(),
        "an unrouted build must fail:\n{stderr}"
    );
    assert!(
        stderr.contains("no bitstream was written"),
        "the error should say nothing was written:\n{stderr}"
    );
    assert!(
        !bit.exists(),
        "a .bit was written for an unrouted design: {}",
        bit.display()
    );
    assert!(
        !bin.exists(),
        "a .bin was written for an unrouted design: {}",
        bin.display()
    );
}

#[test]
fn a_manager_design_routes_with_no_region() {
    let Some(root) = chipdb() else { return };
    let out = out_dir("mgr-clk-grown-region");
    let design = write(&out, "src.v", DESIGN17);
    let rcf = write(&out, "plltest.rcf", RCF17);
    let bit = out.join("plltest.bit");
    let run = Command::new(env!("CARGO_BIN_EXE_reticle"))
        .args(base_args())
        .args(["--chipdb", &root])
        .arg("--constraints")
        .arg(&rcf)
        .arg("--output-dir")
        .arg(&out)
        .arg("--bitstream")
        .arg(&bit)
        .arg(&design)
        .output()
        .expect("the reticle binary runs");
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(run.status.success(), "{stderr}");
    assert!(!stderr.contains("NOT FULLY ROUTED"), "{stderr}");
    assert!(
        fully_routed(&stderr),
        "not fully routed with the grown region:\n{stderr}"
    );
    assert!(
        stderr.contains("0 bit(s) unexplained"),
        "a set bit did not decode:\n{stderr}"
    );
    assert!(
        stderr.contains("the interconnect arcs those bits select are exactly the ones the router"),
        "the arcs are not the router's:\n{stderr}"
    );
    assert!(bit.is_file(), "no bitstream written:\n{stderr}");
}
