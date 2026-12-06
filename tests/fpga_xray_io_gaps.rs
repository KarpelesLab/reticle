//! Four things the SDRAM controller's 7-series pins needed that the flow
//! could not build (`ip/memory/sdram_burst/README.md`, "The flow"), each
//! built here as the smallest design that met it.
//!
//! The ones that route need the Project X-Ray database and skip without it,
//! saying so; the flattening one needs nothing.

#![cfg(all(feature = "fpga", feature = "cli"))]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn reticle() -> Command {
    Command::new(env!("CARGO_BIN_EXE_reticle"))
}

fn scratch(name: &str) -> PathBuf {
    let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("io-gaps-{name}"));
    let _ = std::fs::remove_dir_all(&out);
    std::fs::create_dir_all(&out).unwrap();
    out
}

/// `reticle fpga` on `source` for `device`, with `extra` options, writing into
/// a scratch directory of its own.
fn fpga(name: &str, source: &str, device: &str, extra: &[&str]) -> (Output, PathBuf) {
    let dir = scratch(name);
    let src = dir.join("source.v");
    std::fs::write(&src, source).unwrap();
    let out = reticle()
        .args(["fpga", "--device", device, "--report"])
        .args(extra)
        .arg("--output-dir")
        .arg(&dir)
        .arg(&src)
        .current_dir(&dir)
        .output()
        .expect("failed to run the reticle binary");
    (out, dir)
}

fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

/// **An `IOBUF` instantiated on each bit of an inout vector maps to an
/// `IOBUF` a bit**, each with its own `T`. It was `I0033` at flattening: the
/// cell library's `IOBUF` is a module with an inout port, and an inout could
/// only be inlined onto a whole net. Would catch the refusal coming back, and
/// a bit's buffer losing its own enable to the other's. Would not catch a
/// buffer on the wrong pad: no constraints here, so the placer chooses.
#[test]
fn an_iobuf_on_each_bit_of_an_inout_vector_maps() {
    let source = "module top (input wire clk, input wire oe, input wire sel, input wire [1:0] d,\n\
                  output reg [1:0] q, inout wire [1:0] dq);\n\
                  wire [1:0] o;\n\
                  IOBUF b0 (.IO(dq[0]), .I(d[0]), .O(o[0]), .T(~oe));\n\
                  IOBUF b1 (.IO(dq[1]), .I(d[1]), .O(o[1]), .T(sel));\n\
                  always @(posedge clk) q <= o;\nendmodule\n";
    let (out, dir) = fpga("iobuf-bits", source, "xc7a100t-fgg484", &[]);
    assert!(out.status.success(), "{}", text(&out));
    let netlist = std::fs::read_to_string(dir.join("top.v")).unwrap();
    let buffers: Vec<&str> = netlist
        .split("IOBUF ")
        .skip(1)
        .filter(|cell| cell.starts_with("dq$io"))
        .collect();
    assert_eq!(buffers.len(), 2, "{netlist}");
    let enables: std::collections::BTreeSet<String> = buffers
        .iter()
        .filter_map(|cell| {
            let at = cell.find(".T(")?;
            let rest = &cell[at + 3..];
            Some(rest[..rest.find(')')?].to_owned())
        })
        .collect();
    assert_eq!(enables.len(), 2, "one enable for two buffers: {enables:?}");
}

/// **An `ODDR` on a buffer's three-state enable is refused before placing,
/// with the port and the ball.** The `OLOGIC` has the register (its `TFF`),
/// but this flow builds an `ODDR` on the data path only, and the build used to
/// place, then fail in the router with "no wire joining them". Would catch the
/// refusal lost through the `not` cell a tri-state's enable is made of, which
/// is how it first failed to fire, and the ball left out. Would not catch an
/// `ODDR` on the enable through anything other than inversions.
#[test]
fn an_oddr_on_a_three_state_enable_is_refused_with_its_ball() {
    let source = "module top (input wire clk, input wire en, input wire d, output wire q,\n\
                  inout wire pad);\n  wire t, o;\n\
                  ODDR #(.DDR_CLK_EDGE(\"SAME_EDGE\"), .INIT(1'b1)) ot (\n\
                  .Q(t), .C(clk), .CE(1'b1), .D1(~en), .D2(~en), .R(1'b0), .S(1'b0));\n\
                  ODDR #(.DDR_CLK_EDGE(\"SAME_EDGE\"), .INIT(1'b0)) od (\n\
                  .Q(o), .C(clk), .CE(1'b1), .D1(d), .D2(d), .R(1'b0), .S(1'b0));\n\
                  assign pad = t ? 1'bz : o;\n  assign q = pad;\nendmodule\n";
    let dir = scratch("oddr-enable");
    let xdc = dir.join("pins.xdc");
    std::fs::write(
        &xdc,
        "set_property -dict {PACKAGE_PIN D1 IOSTANDARD LVCMOS33} [get_ports pad]\n",
    )
    .unwrap();
    let xdc = xdc.to_string_lossy().into_owned();
    let (out, _) = fpga(
        "oddr-enable-build",
        source,
        "xc7a100t-fgg484",
        &["--constraints", &xdc],
    );
    let log = text(&out);
    assert!(!out.status.success(), "{log}");
    assert!(
        log.contains(
            "the three-state enable of port `pad` (ball D1) is the output of the `ODDR` `ot`"
        ),
        "{log}"
    );
}

/// The Project X-Ray database, or `None` with a line saying what is missing:
/// `RETICLE_CHIPDB`, then the pinned copy in the per-user cache, as
/// `tests/fpga_xray_tristate.rs` looks.
fn chipdb() -> Option<String> {
    let probe = "artix7/xc7a100t/tilegrid.json";
    if let Ok(root) = std::env::var("RETICLE_CHIPDB") {
        if Path::new(&format!("{root}/{probe}")).exists() {
            return Some(root);
        }
        eprintln!("skipped: RETICLE_CHIPDB is `{root}` but `{root}/{probe}` is not there");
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
                "skipped: needs a Project X-Ray database; run `reticle fetch prjxray-db` \
                 or set RETICLE_CHIPDB to a prjxray-db checkout"
            );
            None
        }
    }
}

/// A design built to a bitstream for the XC7A100T-FGG484 with `xdc`: the
/// build's output, and the lines `--decode` reads back from the bitstream.
fn bitstream(name: &str, source: &str, xdc: &str, root: &str) -> (Output, Vec<String>) {
    let dir = scratch(name);
    let constraints = dir.join("pins.xdc");
    std::fs::write(&constraints, xdc).unwrap();
    let src = dir.join("source.v");
    std::fs::write(&src, source).unwrap();
    let bit = dir.join("top.bit");
    let out = reticle()
        .env("RETICLE_CHIPDB", root)
        .args([
            "fpga",
            "--device",
            "xc7a100t-fgg484",
            "--report",
            "--constraints",
        ])
        .arg(&constraints)
        .arg("--bitstream")
        .arg(&bit)
        .arg("--output-dir")
        .arg(&dir)
        .arg(&src)
        .output()
        .expect("failed to run the reticle binary");
    if !out.status.success() {
        return (out, Vec::new());
    }
    let decoded = reticle()
        .env("RETICLE_CHIPDB", root)
        .args(["fpga", "--device", "xc7a100t-fgg484", "--decode"])
        .arg(&bit)
        .output()
        .expect("failed to run the reticle binary");
    let lines = String::from_utf8_lossy(&decoded.stdout)
        .lines()
        .map(str::to_owned)
        .collect();
    (out, lines)
}

/// **An `ODDR` and a single-site serialiser on the pad of a single-pad IO tile
/// build and decode to exactly what they routed; a serialiser too wide for one
/// site is refused; a plain output builds.** Both of bank 35's `_SING` pads
/// (`F4`, `IO_0`; `L6`, `IO_25`), clocked from a global buffer as Vivado's
/// measured designs are.
///
/// The register used to be refused: the clock pips such a register needs have
/// no bits under the tile's own `IOI_SING_LEAF_GCLK<n>` wire names, so taking
/// them for free would clock nothing. Vivado 2026.1 builds an `IDDR`,
/// `IDDR_2CLK`, `ODDR` and a single-site `ISERDESE2`/`OSERDESE2` on both pads
/// from a `BUFG`, and `xray::sites::single_clock_bridges` now joins the fed
/// leaf clock to the bit-bearing pips the alias carries — including a
/// serialiser's `CLKDIV` and `OCLK` hops — so the register clocks with every
/// bit decoding; `tests/fpga_xray_ioreg.rs` holds each to Vivado's bitstream
/// (`testdata/fpga/vivado/iologic/sing_{iserdes,oserdes}_*`).
///
/// A width-10/14 serialiser is refused before placing: it needs a master and a
/// slave in a tile's two sites, and a `_SING` tile has one. Vivado will not
/// keep the pad there for such a pair either — asked to place a width-10 master
/// on `E6` (FTG256), Vivado 2026.1 moved it to a two-pad tile and left the pad
/// unconstrained (`NSTD-1`, `UCIO-1`), so there is no bitstream of one to
/// measure. A register clocked straight off the fabric rather than a global
/// buffer (which a two-pad tile routes through `IOI_IMUX31` but no Vivado
/// bitstream here has measured on a `_SING` one) is still not built.
///
/// Would catch the register or single-site serialiser build lost or a bit left
/// unexplained, the wide-serialiser refusal lost or moved after placing, and a
/// plain output refused with it. Would not catch which `IOI_LEAF_GCLK` track
/// the clock takes, which `fpga_xray_ioreg.rs` compares as a leaf clock, not by
/// track.
#[test]
fn an_io_register_or_single_site_serialiser_builds_on_a_single_pad_tile_but_a_wide_one_is_refused()
{
    let Some(root) = chipdb() else { return };
    let global = "module top (input wire clk, input wire d, output wire q);\n\
                  wire g;\n  BUFG bg (.I(clk), .O(g));\n\
                  ODDR #(.DDR_CLK_EDGE(\"SAME_EDGE\"), .INIT(1'b0)) od (\n\
                  .Q(q), .C(g), .CE(1'b1), .D1(d), .D2(d), .R(1'b0), .S(1'b0));\nendmodule\n";
    // A single-site serialiser on the same pad: now built, its `CLKDIV`/`OCLK`
    // bridged to the pips the alias carries.
    let serdes = "module top (input wire clk, input wire d, output wire q);\n\
                  wire g;\n  BUFG bg (.I(clk), .O(g));\n\
                  OSERDESE2 #(.DATA_RATE_OQ(\"DDR\"), .DATA_RATE_TQ(\"BUF\"), .DATA_WIDTH(4),\n\
                  .TRISTATE_WIDTH(1), .SERDES_MODE(\"MASTER\")) os (.OQ(q), .CLK(g), .CLKDIV(g),\n\
                  .D1(d), .D2(d), .D3(d), .D4(d), .OCE(1'b1), .RST(1'b0), .T1(1'b0), .TCE(1'b1));\n\
                  endmodule\n";
    // A width-10 serialiser needs a master and a slave in the tile's two sites;
    // a `_SING` tile has one, so this is refused before placing.
    let wide = "module top (input wire clk, input wire d, output wire q);\n\
                wire g;\n  BUFG bg (.I(clk), .O(g));\n  wire so1, so2;\n\
                OSERDESE2 #(.DATA_RATE_OQ(\"DDR\"), .DATA_RATE_TQ(\"BUF\"), .DATA_WIDTH(10),\n\
                .TRISTATE_WIDTH(1), .SERDES_MODE(\"SLAVE\")) oss (.SHIFTOUT1(so1), .SHIFTOUT2(so2),\n\
                .CLK(g), .CLKDIV(g), .D3(d), .D4(d), .OCE(1'b1), .RST(1'b0));\n\
                OSERDESE2 #(.DATA_RATE_OQ(\"DDR\"), .DATA_RATE_TQ(\"BUF\"), .DATA_WIDTH(10),\n\
                .TRISTATE_WIDTH(1), .SERDES_MODE(\"MASTER\")) os (.OQ(q), .CLK(g), .CLKDIV(g),\n\
                .D1(d), .D2(d), .D3(d), .D4(d), .D5(d), .D6(d), .D7(d), .D8(d),\n\
                .SHIFTIN1(so1), .SHIFTIN2(so2), .OCE(1'b1), .RST(1'b0), .T1(1'b0), .TCE(1'b1));\n\
                endmodule\n";
    let plain = "module top (input wire clk, input wire d, output reg q);\n\
                 always @(posedge clk) q <= d;\nendmodule\n";
    let mut wrong = Vec::new();
    for ball in ["F4", "L6"] {
        let xdc = format!(
            "set_property -dict {{PACKAGE_PIN H4 IOSTANDARD LVCMOS33}} [get_ports clk]\n\
             set_property -dict {{PACKAGE_PIN B2 IOSTANDARD LVCMOS33}} [get_ports d]\n\
             set_property -dict {{PACKAGE_PIN {ball} IOSTANDARD LVCMOS33}} [get_ports q]\n"
        );
        let name = format!("single-{ball}-global");
        let (out, _) = bitstream(&name, global, &xdc, &root);
        let log = text(&out);
        if !out.status.success() || !log.contains(" 0 bit(s) unexplained") {
            wrong.push(format!(
                "{name}: an `ODDR` did not build and decode:\n{log}"
            ));
        }
        let name = format!("single-{ball}-serdes");
        let (out, _) = bitstream(&name, serdes, &xdc, &root);
        let log = text(&out);
        if !out.status.success() || !log.contains(" 0 bit(s) unexplained") {
            wrong.push(format!(
                "{name}: a single-site serialiser did not build and decode:\n{log}"
            ));
        }
        let name = format!("single-{ball}-wide");
        let (out, _) = bitstream(&name, wide, &xdc, &root);
        let log = text(&out);
        let said = format!(
            "`os` (OSERDESE2) is a serialiser wider than one block on ball {ball}, which is on a \
             single-pad"
        );
        if out.status.success() || !log.contains(&said) {
            wrong.push(format!("{name}: a wide serialiser was not refused:\n{log}"));
        }
        if log.contains("placed on real sites") || log.contains("router") {
            wrong.push(format!("{name}: refused after placing:\n{log}"));
        }
        let name = format!("single-{ball}-plain");
        let (out, _) = bitstream(&name, plain, &xdc, &root);
        let log = text(&out);
        if !out.status.success() || !log.contains(" 0 bit(s) unexplained") {
            wrong.push(format!("{name}: a plain output did not build:\n{log}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// **An inout bus connected to a concatenation of scalar inout ports maps to
/// a buffer a port**, each with its own enable, through two levels of
/// hierarchy: a board's top level with `inout dq_a, dq_b` and a controller
/// whose PHY has `inout [1:0] dq`. It was `I0033` at flattening ("an inout
/// port must share a net with its connection"), and Vivado takes it. Needs no
/// database: it stops at the mapped netlist.
///
/// Would catch the refusal coming back, the bits crossed (the first of a
/// concatenation is the most significant: `dq[1]` is `dq_b`), a port left
/// without its buffer, and both ports on one enable. Would not catch a buffer
/// on the wrong pad of a part, there being no constraints here; nor a
/// concatenation the flattener still refuses on purpose (a part that is not
/// a net or a constant slice, or a total that is not the port's width).
#[test]
fn an_inout_bus_on_a_concatenation_of_inout_ports_maps() {
    let source = "module pads (input wire clk, input wire [1:0] t, input wire [1:0] d,\n\
                  output reg [1:0] q, inout wire [1:0] dq);\n\
                  assign dq[0] = t[0] ? 1'bz : d[0];\n\
                  assign dq[1] = t[1] ? 1'bz : d[1];\n\
                  always @(posedge clk) q <= dq;\nendmodule\n\
                  module wrap (input wire clk, input wire [1:0] t, input wire [1:0] d,\n\
                  output wire [1:0] q, inout wire [1:0] dq);\n\
                  pads p (.clk(clk), .t(t), .d(d), .q(q), .dq(dq));\nendmodule\n\
                  module top (input wire clk, input wire ta, input wire tb,\n\
                  input wire da, input wire db, output wire [1:0] q,\n\
                  inout wire dq_a, inout wire dq_b);\n\
                  wrap w (.clk(clk), .t({tb, ta}), .d({db, da}), .q(q),\n\
                  .dq({dq_b, dq_a}));\nendmodule\n";
    let (out, dir) = fpga("inout-concat", source, "xc7a100t-fgg484", &["--top", "top"]);
    assert!(out.status.success(), "{}", text(&out));
    let netlist = std::fs::read_to_string(dir.join("top.v")).unwrap();
    // Each port's buffer, with what drives its `I` and its `T`.
    let pin = |cell: &str, pin: &str| {
        let at = cell.find(&format!(".{pin}("))?;
        let rest = &cell[at + pin.len() + 2..];
        Some(rest[..rest.find(')')?].trim().to_owned())
    };
    let buffer = |port: &str| {
        netlist
            .split("IOBUF ")
            .skip(1)
            .find(|cell| cell.starts_with(&format!("{port}$io")))
            .map(|cell| (pin(cell, "I"), pin(cell, "T")))
    };
    let (Some(a), Some(b)) = (buffer("dq_a"), buffer("dq_b")) else {
        panic!("a port has no buffer:\n{netlist}");
    };
    // What a net of the netlist is assigned from, one `assign` back.
    let from = |net: Option<String>| {
        let net = net?;
        let line = format!("assign {net} = ");
        let at = netlist.find(&line)? + line.len();
        Some(netlist[at..].split(';').next()?.trim().to_owned())
    };
    assert_eq!(
        from(a.0).as_deref(),
        Some("da$in0"),
        "`dq_a` is `dq[0]`:\n{netlist}"
    );
    assert_eq!(
        from(b.0).as_deref(),
        Some("db$in0"),
        "`dq_b` is `dq[1]`:\n{netlist}"
    );
    assert_eq!(from(a.1).as_deref(), Some("ta$in0"), "{netlist}");
    assert_eq!(from(b.1).as_deref(), Some("tb$in0"), "{netlist}");
    // And what is read back: bit 0 of `{dq_b, dq_a}`, each its buffer's `O`.
    for (port, read) in [("dq_a", "dq_a$in0"), ("dq_b", "dq_b$in0")] {
        assert_eq!(
            from(Some(port.to_owned())).as_deref(),
            Some(read),
            "`{port}` is not read from its buffer:\n{netlist}"
        );
    }
    assert!(netlist.contains("({dq_b, dq_a})"), "{netlist}");
}
