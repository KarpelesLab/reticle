//! **A register written in part gets an enable per part, not a choice per
//! bit.**
//!
//! `if (a) r[7:0] <= x; if (b) r[15:8] <= y;`, a byte chosen by an index,
//! or a `case` whose arms write different fields of one register: process
//! lowering makes each a single `d` for the whole register, a tree of
//! multiplexers over concatenations some of whose bits are the register's
//! own. `FfOpt` took one enable for all of it and left, under that enable,
//! a choice per bit between the bit and its new value — a lookup table a
//! bit that holds nothing. Splitting such registers by hand in the RTL gave
//! the H.264 intra stage back 806 of its 3 364 tables
//! (`ip/video/h264_dec/README.md`, *The fifth round*). `ff_opt`'s
//! `split_by_hold` now does it in synthesis: the register is cut where the
//! shape of `d` changes and each run gets its own enable and the value it
//! loads.
//!
//! # What this would and would not catch
//!
//! It **would** catch the change being lost: every shape below is a
//! register that used to keep its own bits in a multiplexer in front of
//! it, and the structural test fails on the first such register, by name,
//! with the change reverted (checked: all four shapes). It would catch the
//! split going wrong in what it computes: the netlist is simulated against
//! its source on the same random inputs, cycle by cycle, reset included.
//!
//! It would **not** catch a split that computes the right thing at more
//! cost — more enables, or more tables than before; the footprint table of
//! `docs/ip-library.md` and the measurements in the commit are where that
//! shows. And a random stimulus of a few hundred cycles is a sample, not a
//! proof: `every_block_maps_to_the_logic_it_was_mapped_from` and
//! `synth --verify` are the proofs, the latter of exactly these passes.

#![cfg(all(feature = "verilog", feature = "synth", feature = "sim"))]

use std::collections::{HashMap, HashSet};

use reticle::diag::Diagnostics;
use reticle::ir::{CellKind, Design, ExprId, ExprKind, Lvalue, Module, NetId};
use reticle::logic::Logic;
use reticle::sim::{SimOptions, Simulator};
use reticle::source::SourceMap;
use reticle::synth::SynthOptions;

/// Each shape: its name, its source, its inputs besides `clk` and
/// `rst_n` with their widths, and its outputs.
type Shape = (
    &'static str,
    &'static str,
    &'static [(&'static str, u32)],
    &'static [&'static str],
);

const SHAPES: [Shape; 4] = [
    (
        "index",
        // A nibble chosen by an index, the parser's old context vectors.
        "module t (input clk, input rst_n, input we, input [1:0] a, input [3:0] d,
                   output reg [15:0] q);
            integer i;
            always @(posedge clk or negedge rst_n) begin
                if (!rst_n) q <= 16'h5555;
                else for (i = 0; i < 4; i = i + 1)
                    if (we && a == i) q[4 * i +: 4] <= d;
            end
        endmodule",
        &[("we", 1), ("a", 2), ("d", 4)],
        &["q"],
    ),
    (
        "nested",
        // Bytes under conditions of their own, some inside a common one.
        "module t (input clk, input rst_n, input go, input [1:0] k, input [3:0] w,
                   input [31:0] d, output reg [31:0] r);
            always @(posedge clk or negedge rst_n) begin
                if (!rst_n) r <= 32'd0;
                else begin
                    if (go) begin
                        if (w[0]) r[7:0] <= d[7:0];
                        if (k == 2'd1) r[15:8] <= d[15:8] ^ d[7:0];
                        if (w[2] && k == 2'd2) r[23:16] <= d[23:16];
                    end
                    if (w[3]) r[31:24] <= d[31:24];
                end
            end
        endmodule",
        &[("go", 1), ("k", 2), ("w", 4), ("d", 32)],
        &["r"],
    ),
    (
        "case",
        // The arms of a `case` writing different fields of one register.
        "module t (input clk, input rst_n, input [1:0] st, input [7:0] x, input [7:0] y,
                   input [15:0] z, output reg [15:0] r);
            always @(posedge clk or negedge rst_n) begin
                if (!rst_n) r <= 16'd0;
                else case (st)
                    2'd0: r[7:0] <= x;
                    2'd1: r[15:8] <= y;
                    2'd2: r <= z;
                    default: ;
                endcase
            end
        endmodule",
        &[("st", 2), ("x", 8), ("y", 8), ("z", 16)],
        &["r"],
    ),
    (
        "state",
        // The intra stage's shape: words of a register loaded in the steps
        // of one state, bytes of another by an index in a second state.
        "module t (input clk, input rst_n, input [1:0] state, input [2:0] ld,
                   input [31:0] lb_q, input [1:0] ya, input [7:0] px,
                   output reg [63:0] ar, output reg [31:0] row);
            integer bk;
            always @(posedge clk or negedge rst_n) begin
                if (!rst_n) begin
                    ar <= 64'd0; row <= 32'd0;
                end else case (state)
                    2'd1: case (ld)
                        3'd5: ar[31:0] <= lb_q;
                        3'd6: ar[63:32] <= lb_q;
                        default: ;
                    endcase
                    2'd2: for (bk = 0; bk < 4; bk = bk + 1)
                        if (ya == bk) row[8 * bk +: 8] <= px;
                    default: ;
                endcase
            end
        endmodule",
        &[("state", 2), ("ld", 3), ("lb_q", 32), ("ya", 2), ("px", 8)],
        &["ar", "row"],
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

/// The outputs, every cycle, under a reset and then `cycles` clocks of
/// inputs drawn from a fixed sequence.
fn exercise(design: &Design, shape: &Shape, cycles: u32) -> Vec<Logic> {
    let (_, _, inputs, outputs) = shape;
    let mut sim = Simulator::new(design, SimOptions::default())
        .unwrap_or_else(|d| panic!("cannot simulate: {} problem(s)", d.len()));
    let net = |sim: &Simulator<'_>, name: &str| {
        let path = format!("{}.{name}", sim.top_name());
        sim.net(&path).unwrap_or_else(|| panic!("no net `{path}`"))
    };
    let clk = net(&sim, "clk");
    let rst_n = net(&sim, "rst_n");
    let ins: Vec<_> = inputs.iter().map(|(n, w)| (net(&sim, n), *w)).collect();
    let outs: Vec<_> = outputs.iter().map(|n| net(&sim, n)).collect();
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut next = |bits: u32| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        if bits >= 64 {
            seed
        } else {
            seed & ((1 << bits) - 1)
        }
    };
    let mut seen = Vec::new();
    sim.set(clk, Logic::from_bool(false));
    for (h, w) in &ins {
        sim.set(*h, Logic::from_u64(0, *w));
    }
    sim.set(rst_n, Logic::from_bool(false));
    sim.run_for(10);
    sim.set(rst_n, Logic::from_bool(true));
    sim.run_for(10);
    for _ in 0..cycles {
        for (h, w) in &ins {
            sim.set(*h, Logic::from_u64(next(*w), *w));
        }
        sim.run_for(10);
        sim.set(clk, Logic::from_bool(true));
        sim.run_for(10);
        sim.set(clk, Logic::from_bool(false));
        for o in &outs {
            seen.push(sim.get(*o));
        }
    }
    seen
}

/// The flip-flops of `m` that choose, through multiplexers alone, between
/// their own output and something else: a hold that is a lookup table a
/// bit rather than an enable.
fn holding_through_logic(m: &Module) -> Vec<String> {
    let mut driver: HashMap<NetId, Vec<ExprId>> = HashMap::new();
    for (_, cell) in m.cells.iter() {
        if matches!(cell.kind, CellKind::Mux | CellKind::Pmux) {
            let data: Vec<ExprId> = cell
                .inputs
                .iter()
                .filter(|(p, _)| p.as_str() != "s")
                .map(|(_, e)| *e)
                .collect();
            for (_, y) in &cell.outputs {
                driver.insert(*y, data.clone());
            }
        }
    }
    for a in &m.assigns {
        if let Lvalue::Net(n) = a.target {
            driver.insert(n, vec![a.value]);
        }
    }
    let mut found = Vec::new();
    for (_, cell) in m.cells.iter() {
        let CellKind::Dff { .. } = cell.kind else {
            continue;
        };
        let (Some(q), Some(d)) = (cell.output("q"), cell.input("d")) else {
            continue;
        };
        let mut stack = vec![d];
        let mut seen = HashSet::new();
        let mut holds = false;
        while let Some(e) = stack.pop() {
            if !seen.insert(e) {
                continue;
            }
            match &m.expr(e).kind {
                ExprKind::Net(n) if *n == q => holds = true,
                ExprKind::Net(n) => {
                    if let Some(next) = driver.get(n) {
                        stack.extend(next.iter().copied());
                    }
                }
                ExprKind::Concat(parts) => stack.extend(parts.iter().copied()),
                ExprKind::Slice { base, .. } => stack.push(*base),
                ExprKind::Ternary { then_, else_, .. } => stack.extend([*then_, *else_]),
                ExprKind::Resize { expr, .. } => stack.push(*expr),
                _ => {}
            }
        }
        if holds {
            found.push(cell.name.as_str().to_owned());
        }
    }
    found
}

#[test]
fn a_register_written_in_part_holds_by_its_enables() {
    let mut problems = Vec::new();
    for shape in &SHAPES {
        let (name, text, _, _) = shape;
        let (source, _, _) = elaborate(name, text);
        let wanted = exercise(&source, shape, 300);

        let (mut design, map, mut diags) = elaborate(name, text);
        reticle::synth::run(&mut design, &SynthOptions::default(), &mut diags);
        assert!(!diags.has_errors(), "{name}: {}", diags.render(&map));
        let got = exercise(&design, shape, 300);
        assert_eq!(
            got.iter().position(|g| !g.is_fully_known()),
            None,
            "{name}: the netlist reads x after reset"
        );
        if let Some(at) = got.iter().zip(&wanted).position(|(g, w)| g != w) {
            panic!(
                "{name}: the synthesised netlist answers {:?} where its source answers {:?}, sample {at}",
                got[at], wanted[at]
            );
        }
        let top = design.top.expect("a top");
        let holding = holding_through_logic(design.module(top));
        if !holding.is_empty() {
            problems.push(format!("{name}: {holding:?}"));
        }
    }
    // Every shape's, not only the first's: each is a case of its own.
    assert!(
        problems.is_empty(),
        "still a choice per bit between a register and its new value:\n  {}",
        problems.join("\n  ")
    );
}

/// A register split into parts that no output shows whole: its high byte
/// is seen only once a later state moves it into the low one, which an
/// input can put off for ever.
const HIDDEN: &str = "module t (input clk, input rst_n, input [1:0] st, input h,
                   input [7:0] x, input [7:0] y, input [15:0] z, output [7:0] p);
    reg [15:0] r;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) r <= 16'd0;
        else case (st)
            2'd0: r[7:0] <= x;
            2'd1: r[15:8] <= y;
            2'd2: if (h) r <= z;
            default: r[7:0] <= r[15:8];
        endcase
    end
    assign p = r[7:0];
endmodule";

/// `synth --verify` proves every shape, and a split register no output
/// shows whole.
///
/// The check closes its induction by matching the reference's registers
/// (process lowering alone) with the netlist's by name. A register split
/// into parts is no longer the one its name says — `r` became `r$8` and
/// `r$0` — so when its bits are not all on an output, nothing pinned the
/// two sides' copies together and the induction could not close:
/// [`HIDDEN`] came back inconclusive with the matching of parts taken out
/// of `formal::equiv` (checked). The four shapes above are proved with or
/// without it, because each register is an output whole; two of them
/// were inconclusive for another reason, a loop variable (`integer i`)
/// that process lowering leaves as a register without a reset, which the
/// reference now drops as nothing reads it (checked: `index` and `state`
/// inconclusive without that).
///
/// This would catch the matching of parts being lost, or a split register
/// named in a way it does not read. It would not catch a split that
/// computes the wrong thing any better than the simulation above does:
/// that is `Different`, which fails here too.
#[cfg(feature = "formal")]
#[test]
fn every_shape_is_proved_equivalent_to_its_lowering() {
    use reticle::formal::EquivOutcome;
    use reticle::synth::verify::{VerifyOptions, check_synthesis_by_name};

    let mut problems = Vec::new();
    let shapes = SHAPES
        .iter()
        .map(|(name, text, _, _)| (*name, *text))
        .chain(std::iter::once(("hidden", HIDDEN)));
    for (name, text) in shapes {
        let (original, _, _) = elaborate(name, text);
        let (mut design, map, mut diags) = elaborate(name, text);
        reticle::synth::run(&mut design, &SynthOptions::default(), &mut diags);
        assert!(!diags.has_errors(), "{name}: {}", diags.render(&map));
        let report = check_synthesis_by_name(&original, &design, "t", &VerifyOptions::default())
            .expect("the module is there");
        if !matches!(report.outcome, EquivOutcome::Equivalent(_)) {
            problems.push(format!("{name}: {}", report.render().trim_end()));
        }
    }
    assert!(
        problems.is_empty(),
        "not proved:\n  {}",
        problems.join("\n  ")
    );
}
