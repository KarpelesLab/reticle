//! **An array reset asynchronously stays reset asynchronously.**
//!
//! `reg [4:0] a [0:15]` reset by a loop in the `if (!rst_n)` branch of
//! `always @(posedge clk or negedge rst_n)` is an array of registers that
//! clear the moment `rst_n` falls. Synthesis used to build it with a
//! **synchronous** reset, without a word: an array's element write was a
//! clocked memory write port whichever branch it was in, so the reset
//! branch's writes became ports enabled by `!rst_n`, the memory became
//! registers (`MemScalarize`), and `FfOpt` read the result as a synchronous
//! reset — `FDRE`/`FDSE` on the 7 series, `SB_DFFESR` on the iCE40,
//! `LSR_OVER_CE` on the ECP5, `DFFRE` on Gowin — where the same reset
//! written on a vector gave `FDCE`/`FDPE`. The H.264 parser's context
//! arrays were the case that showed it (`ip/video/h264_parse/README.md`,
//! *Resources*); they were changed not to reset at all to avoid it.
//!
//! # What this would and would not catch
//!
//! It **would** catch the defect it accompanies, both ways it shows: the
//! simulation below drops the reset with the clock still, and a register
//! with a synchronous reset keeps what was written until the next edge, so
//! the netlist disagrees with the source; and the per-family count of
//! flip-flops with an asynchronous reset falls from 16 to 0. Both fail
//! with the fix reverted.
//!
//! It would **not** catch a reset that is asynchronous with the wrong
//! value or polarity *in both* the source's simulation and the netlist's,
//! since the two are compared with each other (the expected values are
//! asserted too, which covers the shapes here, not every shape). It does
//! not look at a memory that stays a memory, which is refused instead
//! (`S0046`, the last test), nor at VHDL, whose arrays reach synthesis by
//! another road. And `every_block_maps_to_the_logic_it_was_mapped_from`
//! still would not catch this class: it proves mapping against the
//! *synthesised* netlist, which already had the synchronous reset, and it
//! cuts the design at its flip-flops, whose kind it does not compare.

#![cfg(all(feature = "verilog", feature = "synth", feature = "sim"))]

use reticle::diag::Diagnostics;
use reticle::ir::Design;
use reticle::logic::Logic;
use reticle::sim::{SimOptions, Simulator};
use reticle::source::SourceMap;
use reticle::synth::SynthOptions;

/// Shapes reset asynchronously, each with the value `q` holds in reset and
/// the one it holds after [`exercise`]'s writes. `we`, `a` and `d` write
/// one element, which `q` shows all of.
const SHAPES: [(&str, &str, u64, u64); 5] = [
    (
        "loop",
        // The parser's shape: a reset loop, element writes by a loop.
        "module t (input clk, input rst_n, input we, input [1:0] a, input [3:0] d,
                   output [15:0] q);
            reg [3:0] m [0:3];
            integer i;
            always @(posedge clk or negedge rst_n) begin
                if (!rst_n) begin
                    for (i = 0; i < 4; i = i + 1) m[i] <= 4'd5;
                end else begin
                    for (i = 0; i < 4; i = i + 1)
                        if (we && a == i) m[i] <= d;
                end
            end
            assign q = {m[3], m[2], m[1], m[0]};
        endmodule",
        0x5555,
        0xCBDE,
    ),
    (
        "elements",
        // Each element reset on its own, active high, written by a case;
        // read at a variable address too.
        "module t (input clk, input rst_n, input we, input [1:0] a, input [3:0] d,
                   output [15:0] q, output [3:0] r);
            wire rst = !rst_n;
            reg [3:0] m [0:3];
            always @(posedge clk or posedge rst) begin
                if (rst) begin
                    m[0] <= 4'd1; m[1] <= 4'd2; m[2] <= 4'd3; m[3] <= 4'd4;
                end else if (we) case (a)
                    2'd0: m[0] <= d;
                    2'd1: m[1] <= d;
                    2'd2: m[2] <= d;
                    default: m[3] <= d;
                endcase
            end
            assign q = {m[3], m[2], m[1], m[0]};
            assign r = m[a];
        endmodule",
        0x4321,
        0xCBDE,
    ),
    (
        "partly",
        // Two elements reset, two not: those two keep their value through
        // reset, as the source says.
        "module t (input clk, input rst_n, input we, input [1:0] a, input [3:0] d,
                   output [15:0] q);
            reg [3:0] m [0:3];
            always @(posedge clk or negedge rst_n) begin
                if (!rst_n) begin
                    m[0] <= 4'd9; m[2] <= 4'd6;
                end else if (we) begin
                    m[a] <= d;
                end
            end
            assign q = {m[3], m[2], m[1], m[0]};
        endmodule",
        // m[3] and m[1] hold what the writes left, 0xC and 0xD.
        0xC6D9,
        0xCBDE,
    ),
    (
        "part",
        // Each element's reset followed at once by a write of part of the
        // same element: process lowering merges the write ports of one
        // address when one writes in part, and merged with a clocked
        // write, the reset would be one again.
        "module t (input clk, input rst_n, input we, input [1:0] a, input [3:0] d,
                   output [15:0] q);
            reg [3:0] m [0:3];
            integer i;
            always @(posedge clk or negedge rst_n) begin
                if (!rst_n) begin
                    for (i = 0; i < 4; i = i + 1) m[i] <= 4'd5;
                end else begin
                    for (i = 3; i >= 0; i = i - 1)
                        if (we && a == i) m[i][1:0] <= d[1:0];
                end
            end
            assign q = {m[3], m[2], m[1], m[0]};
        endmodule",
        0x5555,
        // The low two bits of 0xC, 0xB, 0xD and 0xE over 5.
        0x4756,
    ),
    (
        "vector",
        // The same written on a vector, which was always right: the control.
        "module t (input clk, input rst_n, input we, input [1:0] a, input [3:0] d,
                   output reg [15:0] q);
            integer i;
            always @(posedge clk or negedge rst_n) begin
                if (!rst_n) q <= 16'h5555;
                else for (i = 0; i < 4; i = i + 1)
                    if (we && a == i) q[4 * i +: 4] <= d;
            end
        endmodule",
        0x5555,
        0xCBDE,
    ),
];

fn elaborate(name: &str, text: &str) -> (Design, SourceMap, Diagnostics) {
    let mut map = SourceMap::new();
    let source = map.add(format!("{name}.v"), text).unwrap();
    let mut diags = Diagnostics::new();
    let ast = reticle::verilog::parse_source(
        &mut map,
        source,
        reticle::verilog::Dialect::Verilog2005,
        &mut reticle::verilog::NoIncludes,
        &mut diags,
    );
    let design = reticle::verilog::elaborate_file(
        &ast,
        &reticle::verilog::ElabOptions::default(),
        &mut diags,
    )
    .expect("the design elaborates");
    assert!(!diags.has_errors(), "{name}: {}", diags.render(&map));
    (design, map, diags)
}

/// `q` after: a reset with the clock still, writes of every element, then
/// the reset again with the clock still, sampled before any edge.
fn exercise(design: &Design) -> Vec<Logic> {
    let mut sim = Simulator::new(design, SimOptions::default())
        .unwrap_or_else(|d| panic!("cannot simulate: {} problem(s)", d.len()));
    let net = |sim: &Simulator<'_>, name: &str| {
        let path = format!("{}.{name}", sim.top_name());
        sim.net(&path).unwrap_or_else(|| panic!("no net `{path}`"))
    };
    let (clk, rst_n, we, a, d, q) = (
        net(&sim, "clk"),
        net(&sim, "rst_n"),
        net(&sim, "we"),
        net(&sim, "a"),
        net(&sim, "d"),
        net(&sim, "q"),
    );
    let mut seen = Vec::new();
    sim.set(clk, Logic::from_bool(false));
    sim.set(we, Logic::from_bool(false));
    sim.set(a, Logic::from_u64(0, 2));
    sim.set(d, Logic::from_u64(0, 4));
    sim.set(rst_n, Logic::from_bool(true));
    sim.run_for(10);
    sim.set(rst_n, Logic::from_bool(false));
    sim.run_for(10);
    seen.push(sim.get(q));
    sim.set(rst_n, Logic::from_bool(true));
    sim.run_for(10);
    for (k, value) in [0xEu64, 0xD, 0xB, 0xC].iter().enumerate() {
        sim.set(we, Logic::from_bool(true));
        sim.set(a, Logic::from_u64(k as u64, 2));
        sim.set(d, Logic::from_u64(*value, 4));
        sim.run_for(10);
        sim.set(clk, Logic::from_bool(true));
        sim.run_for(10);
        sim.set(clk, Logic::from_bool(false));
    }
    sim.set(we, Logic::from_bool(false));
    sim.run_for(10);
    seen.push(sim.get(q));
    // The reset again, the clock low throughout: an asynchronous reset
    // acts now, a synchronous one would wait for an edge that never comes.
    sim.set(rst_n, Logic::from_bool(false));
    sim.run_for(10);
    seen.push(sim.get(q));
    seen
}

#[test]
fn an_array_reset_asynchronously_is_built_with_that_reset() {
    for (name, text, reset, written) in SHAPES {
        let (source, _, _) = elaborate(name, text);
        let wanted = exercise(&source);
        assert_eq!(
            wanted[2].to_u64(),
            Some(reset),
            "{name}: the source itself does not reset as this test expects: {wanted:?}"
        );
        assert_eq!(
            wanted[1].to_u64(),
            Some(written),
            "{name}: the source itself does not write as this test expects: {wanted:?}"
        );

        let (mut design, map, mut diags) = elaborate(name, text);
        reticle::synth::run(&mut design, &SynthOptions::default(), &mut diags);
        assert!(!diags.has_errors(), "{name}: {}", diags.render(&map));
        let got = exercise(&design);
        // Where the source knows a bit; an element nothing has written yet
        // is `x` in the source and may be `x` or `z` in the netlist.
        let agree = got
            .iter()
            .zip(&wanted)
            .all(|(g, w)| (0..w.width()).all(|i| !w.bit(i).is_known() || g.bit(i) == w.bit(i)));
        assert!(
            agree,
            "{name}: the synthesised netlist answers {got:?} where its source answers {wanted:?}"
        );
        let top = design.top.expect("a top");
        let module = design.module(top);
        let mut asynchronous = 0;
        for (_, cell) in module.cells.iter() {
            if let reticle::ir::CellKind::Dff { reset, .. } = &cell.kind {
                // `partly`'s two elements the reset does not write have
                // none, as the source says.
                let Some(r) = reset.as_ref() else {
                    continue;
                };
                assert!(
                    r.asynchronous,
                    "{name}: register `{}` was given a synchronous reset",
                    cell.name
                );
                asynchronous += r.value.width();
            }
        }
        let reset_bits = if name == "partly" { 8 } else { 16 };
        assert_eq!(
            asynchronous, reset_bits,
            "{name}: {asynchronous} bits reset asynchronously, not {reset_bits}"
        );
    }
}

/// Every family's flip-flops for the shapes above: every reset bit on a
/// primitive with an asynchronous reset, and none on one with a
/// synchronous reset.
#[cfg(feature = "fpga")]
#[test]
fn every_family_builds_the_arrays_reset_with_asynchronous_flip_flops() {
    use reticle::fpga::{Constraints, FpgaOptions, synthesize_for, target};

    // (device, primitives with an asynchronous reset, with a synchronous one)
    let families: [(&str, &[&str], &[&str]); 4] = [
        ("xc7a35t-cpg236", &["FDCE", "FDPE"], &["FDRE", "FDSE"]),
        (
            "ice40-hx1k-tq144",
            &["SB_DFFR", "SB_DFFS", "SB_DFFER", "SB_DFFES"],
            &["SB_DFFSR", "SB_DFFSS", "SB_DFFESR", "SB_DFFESS"],
        ),
        (
            "gw2a-18-pg256",
            &["DFFC", "DFFP", "DFFCE", "DFFPE"],
            &["DFFR", "DFFS", "DFFRE", "DFFSE"],
        ),
        ("ecp5-12f-CABGA256", &["TRELLIS_FF"], &[]),
    ];
    for (name, text, _, _) in SHAPES {
        for (device, asynchronous, synchronous) in families {
            let (mut design, map, mut diags) = elaborate(name, text);
            let top = design.top.expect("a top");
            synthesize_for(
                &mut design,
                top,
                target(device).expect("a built-in device"),
                &Constraints::new(),
                &FpgaOptions::default(),
                &mut diags,
            )
            .expect("the flow");
            assert!(
                !diags.has_errors(),
                "{name} on {device}: {}",
                diags.render(&map)
            );
            let (mut good, mut bad) = (0, 0);
            let module = design.module(top);
            // A reset pin held at a constant is no reset: the 7 series'
            // plain enabled flip-flop is an `FDRE` with `R` low, and
            // `partly`'s two elements without a reset are that.
            let driven = |cell: &reticle::ir::Cell, pins: &[&str]| {
                pins.iter().any(|p| {
                    cell.input(p)
                        .is_some_and(|e| module.expr(e).as_const().is_none())
                })
            };
            for (_, cell) in module.cells.iter() {
                let reticle::ir::CellKind::Blackbox(kind) = &cell.kind else {
                    continue;
                };
                let kind = kind.as_str();
                if kind == "TRELLIS_FF" {
                    // One primitive, its reset mode a parameter.
                    match cell.params.get("SRMODE").and_then(|v| v.as_str()) {
                        Some("ASYNC") => good += 1,
                        _ if driven(cell, &["LSR"]) => bad += 1,
                        _ => {}
                    }
                } else if asynchronous.contains(&kind) {
                    good += 1;
                } else if synchronous.contains(&kind) && driven(cell, &["R", "S", "RESET", "SET"]) {
                    bad += 1;
                }
            }
            let reset_bits = if name == "partly" { 8 } else { 16 };
            assert_eq!(
                (good, bad),
                (reset_bits, 0),
                "{name} on {device}: flip-flops with an asynchronous reset and with a synchronous one"
            );
        }
    }
}

/// An array reset asynchronously that stays a memory — here, written on
/// two clocks — or whose reset branch writes what no reset can, is
/// refused, naming the memory: there is no circuit with
/// that behaviour to build, and building a synchronous reset instead is
/// what this file is about.
#[test]
fn an_array_reset_asynchronously_that_cannot_be_registers_is_refused() {
    let cases = [
        (
            "two clocks",
            // Written on a second clock too: neither registers on one
            // clock nor a memory that can reset.
            "module t (input clk, input clk2, input rst_n, input we, input [3:0] a,
                       input [7:0] d, output [7:0] q);
                reg [7:0] m [0:15];
                integer i;
                always @(posedge clk or negedge rst_n) begin
                    if (!rst_n) for (i = 0; i < 16; i = i + 1) m[i] <= 8'd0;
                    else if (we) m[a] <= d;
                end
                always @(posedge clk2) if (!we) m[a] <= ~d;
                assign q = m[a];
            endmodule",
            "memory `m` is reset asynchronously",
        ),
        (
            "load",
            "module t (input clk, input rst_n, input [3:0] d, output [3:0] q);
                reg [3:0] m [0:1];
                always @(posedge clk or negedge rst_n) begin
                    if (!rst_n) begin m[0] <= d; m[1] <= 4'd0; end
                    else begin m[0] <= m[1]; m[1] <= d; end
                end
                assign q = m[0];
            endmodule",
            "in the asynchronous reset branch of `rst_n`",
        ),
    ];
    for (name, text, says) in cases {
        let (mut design, map, mut diags) = elaborate(name, text);
        reticle::synth::run(&mut design, &SynthOptions::default(), &mut diags);
        let rendered = diags.render(&map);
        assert!(diags.has_errors(), "{name} synthesised: {rendered}");
        assert!(
            rendered.contains("S0046") && rendered.contains(says),
            "{name}: {rendered}"
        );
    }
}
