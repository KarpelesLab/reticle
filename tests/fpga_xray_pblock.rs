//! A pblock's cells are seated in it, groups the fabric holds rigid
//! included, built by the command line on the XC7A100T.
//!
//! Two blocks assigned to one pblock, each a CRC and a file of eighty
//! registers of four bits, every register with a clock enable of its own:
//! 392 flip-flops, most of them a lookup table and a flip-flop that the
//! slice's own wire holds together, in 82 control sets. A slice has one
//! clock enable, so what such a pblock runs out of is slices, not
//! flip-flop sites.
//!
//! Since the placement of every design starts from a global placement that
//! spreads its cells (`42385e08`, 2026-12-12), the legaliser seated each
//! pair where the spreading left it, and a register's four bits took two
//! slices or three: a pblock of 96 slices, which the day before held the
//! design, was out of slices with 267 of its 392 flip-flops seated, and the
//! build stopped with `no run of that shape is free; the part has 11520
//! lut site(s)`, which was true and said nothing. A full design on a board
//! with an XC7A100T, with a pblock far from full by its flip-flops, stopped
//! the same way.
//!
//! # What these would and would not catch
//!
//! They would catch the pblock failing to place again, the cells seated
//! outside it, and the error going back to counting the part's sites. They
//! would not catch a pblock that is only just large enough being placed
//! badly for time, which nothing here measures.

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

const DESIGN: &str = "\
module unit #(parameter WORDS = 40) (input wire clk, input wire rst, input wire we,
        input wire [5:0] addr, input wire [3:0] d, output reg [31:0] crc = 32'hffffffff,
        output reg [3:0] q = 4'd0);
    reg [4*WORDS-1:0] word = 0;
    genvar i;
    generate for (i = 0; i < WORDS; i = i + 1) begin : w
        always @(posedge clk) if (we && addr == i) word[4*i +: 4] <= d ^ crc[i % 28 +: 4];
    end endgenerate
    function [31:0] step(input [31:0] c, input [3:0] b);
        integer j; reg [31:0] x;
        begin
            x = c ^ {28'd0, b};
            for (j = 0; j < 4; j = j + 1) x = x[0] ? (x >> 1) ^ 32'hedb88320 : (x >> 1);
            step = x;
        end
    endfunction
    always @(posedge clk) begin
        if (rst) crc <= 32'hffffffff; else if (we) crc <= step(crc, d);
        q <= word[4*(addr < WORDS ? addr : 0) +: 4];
    end
endmodule
module regs (input wire clk, input wire rst, input wire en, input wire [1:0] a, output wire y);
    reg [15:0] sh = 16'd1;
    always @(posedge clk) sh <= {sh[14:0], sh[15] ^ sh[13] ^ sh[12] ^ sh[10] ^ a[0]};
    wire [31:0] ca, cb; wire [3:0] qa, qb;
    unit u_a (.clk(clk), .rst(rst), .we(en), .addr(sh[5:0]), .d(sh[9:6]), .crc(ca), .q(qa));
    unit u_b (.clk(clk), .rst(rst), .we(en ^ a[1]), .addr(sh[11:6]), .d(sh[15:12] ^ qa),
              .crc(cb), .q(qb));
    reg o = 1'b0;
    always @(posedge clk) o <= ^ca ^ ^cb ^ ^qb;
    assign y = o;
endmodule
";

/// The pins, the clock and a pblock of `range` holding both blocks.
fn xdc(range: &str) -> String {
    format!(
        "\
set_property -dict {{PACKAGE_PIN W19 IOSTANDARD LVCMOS33}} [get_ports clk]
set_property -dict {{PACKAGE_PIN AA20 IOSTANDARD LVCMOS33}} [get_ports en]
set_property -dict {{PACKAGE_PIN AA21 IOSTANDARD LVCMOS33}} [get_ports rst]
set_property -dict {{PACKAGE_PIN AB18 IOSTANDARD LVCMOS33}} [get_ports {{a[0]}}]
set_property -dict {{PACKAGE_PIN AB21 IOSTANDARD LVCMOS33}} [get_ports {{a[1]}}]
set_property -dict {{PACKAGE_PIN W22 IOSTANDARD LVCMOS33 DRIVE 8}} [get_ports y]
create_clock -name clk -period 10.0 [get_ports clk]
create_pblock pb_units
resize_pblock pb_units -add {{{range}}}
add_cells_to_pblock pb_units [get_cells {{u_a u_b}}]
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

/// Builds [`DESIGN`] with its blocks in a pblock of `range`: whether it
/// built, its log, and where Vivado would be told each cell is.
fn build(root: &str, name: &str, range: &str) -> (bool, String, String) {
    let out = out_dir(name);
    let source = out.join("regs.v");
    std::fs::write(&source, DESIGN).unwrap();
    let constraints = out.join("regs.xdc");
    std::fs::write(&constraints, xdc(range)).unwrap();
    let build = out.join("build");
    std::fs::create_dir_all(&build).unwrap();
    let placed = build.join("placed.tcl");
    let run = Command::new(env!("CARGO_BIN_EXE_reticle"))
        .args(["fpga", "--device", "xc7a100t-fgg484", "--speed-grade", "2"])
        .args(["--offline", "--chipdb", root])
        .arg("--constraints")
        .arg(&constraints)
        .arg("--output-dir")
        .arg(&build)
        .arg("--bitstream")
        .arg(build.join("regs.bit"))
        .arg("--vivado-placement")
        .arg(&placed)
        .arg(&source)
        .output()
        .expect("the reticle binary runs");
    let log = String::from_utf8_lossy(&run.stderr).into_owned();
    let placement = std::fs::read_to_string(&placed).unwrap_or_default();
    let _ = std::fs::remove_dir_all(out);
    (run.status.success(), log, placement)
}

/// **A pblock with slices enough for its control sets is placed, its rigid
/// pairs in it.** 96 slices (`SLICE_X30Y60:SLICE_X35Y75`) for 82 control
/// sets and 392 flip-flops: it builds, every bit decodes, and every
/// flip-flop of the two blocks is on a slice of the range.
///
/// Fails on `7da8c7bc`, which stops in placement on `$lut1055` and
/// `u_a.word$part_5$ff$ff3`; built on `591c9446`, two days before.
#[test]
fn a_pblocks_rigid_pairs_are_seated_in_it() {
    let Some(root) = chipdb() else { return };
    let (built, log, placement) = build(&root, "pblock_fits", "SLICE_X30Y60:SLICE_X35Y75");
    assert!(built, "{log}");
    assert!(log.contains(" 0 bit(s) unexplained"), "{log}");
    assert!(
        log.contains("the interconnect arcs those bits select are exactly the ones the router"),
        "{log}"
    );
    // Each cell's line is `<name> SLICE_X<x>Y<y>/<bel>`.
    let mut inside = 0;
    for line in placement.lines().map(str::trim) {
        let Some((cell, site)) = line.split_once(' ') else {
            continue;
        };
        if !(cell.contains("_u_a_") || cell.contains("_u_b_")) || !site.contains("FF") {
            continue;
        }
        let Some(rest) = site.strip_prefix("SLICE_X") else {
            continue;
        };
        let (x, rest) = rest.split_once('Y').unwrap();
        let (y, _) = rest.split_once('/').unwrap();
        let (x, y): (u32, u32) = (x.parse().unwrap(), y.parse().unwrap());
        assert!(
            (30..=35).contains(&x) && (60..=75).contains(&y),
            "`{cell}` is on `{site}`, outside the pblock"
        );
        inside += 1;
    }
    assert_eq!(inside, 392, "the two blocks' flip-flops:\n{log}");
}

/// **A pblock too small for its control sets says so, in its own terms.**
/// 64 slices (`SLICE_X30Y60:SLICE_X33Y75`) for 82 control sets cannot hold
/// them, whatever the 512 flip-flop sites: the error names the pblock, how
/// many of its sites its own cells took and how many cells that are not
/// its own, how many are free, and what refuses the cell every free one —
/// its clock enable — and says what makes room. It does not count the
/// part's sites.
#[test]
fn a_pblock_too_small_for_its_control_sets_says_why() {
    let Some(root) = chipdb() else { return };
    let (built, log, _) = build(&root, "pblock_small", "SLICE_X30Y60:SLICE_X33Y75");
    assert!(!built, "{log}");
    let error = log
        .lines()
        .find(|l| l.starts_with("error: "))
        .unwrap_or_else(|| panic!("no error:\n{log}"));
    for said in [
        "region `pb_units` holds 512 `ff` site(s)",
        " taken by cells assigned to it, 0 by cells that are not, and ",
        "because its `en` pin is shared and wanted otherwise",
        "a larger region, or fewer different clock enables and resets",
    ] {
        assert!(error.contains(said), "nothing said `{said}`:\n{error}");
    }
    assert!(!error.contains("the part has"), "{error}");
}
