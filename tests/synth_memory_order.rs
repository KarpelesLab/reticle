//! Compare the source with its synthesised netlist directly. The reference
//! for synthesis equivalence goes through process lowering too, so that
//! check alone misses errors in how a process becomes memory ports.

#![cfg(all(feature = "verilog", feature = "synth", feature = "sim"))]

use reticle::diag::Diagnostics;
use reticle::ir::{CellKind, Design};
use reticle::logic::Logic;
use reticle::sim::{SimOptions, Simulator};
use reticle::source::SourceMap;
use reticle::synth::SynthOptions;

fn elaborate(text: &str) -> (Design, SourceMap) {
    let mut map = SourceMap::new();
    let source = map.add("mem.v", text).unwrap();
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
    );
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    (design.unwrap(), map)
}

fn synthesise(mut design: Design, map: &SourceMap) -> Design {
    let mut diags = Diagnostics::new();
    reticle::synth::run(&mut design, &SynthOptions::default(), &mut diags);
    assert!(!diags.has_errors(), "{}", diags.render(map));
    design
}

/// Each sample gives the new clock level and the data at that edge.
/// Start the clock opposite its first edge. The read and write address
/// are both one unless the source uses a constant index.
fn trace(design: &Design, samples: &[(bool, u64)]) -> Vec<Option<u64>> {
    let mut sim = Simulator::new(design, SimOptions::default()).unwrap();
    let net = |name| sim.net(&format!("{}.{name}", sim.top_name())).unwrap();
    let (clk, a, d, q) = (net("clk"), net("a"), net("d"), net("q"));
    sim.set(a, Logic::from_u64(1, 2));
    sim.set(clk, Logic::from_bool(!samples[0].0));
    sim.run_for(10);
    let mut seen = Vec::new();
    for &(level, value) in samples {
        sim.set(d, Logic::from_u64(value, 4));
        sim.run_for(10);
        sim.set(clk, Logic::from_bool(level));
        sim.run_for(10);
        seen.push(sim.get(q).to_u64());
    }
    seen
}

#[test]
fn falling_edge_writes_and_registered_reads_survive_scalarisation_and_emission() {
    for addr in ["a", "1"] {
        let text = format!(
            "module mem(input clk, input [1:0] a, input [3:0] d, output reg [3:0] q);
               reg [3:0] m[0:3];
               always @(negedge clk) m[{addr}] <= d;
               always @(negedge clk) q <= m[{addr}];
             endmodule"
        );
        let (design, map) = elaborate(&text);
        let samples = [(false, 5), (true, 7), (false, 9), (true, 13), (false, 2)];
        let wanted = trace(&design, &samples);
        assert_eq!(wanted, [None, None, Some(5), Some(5), Some(9)]);
        let netlist = synthesise(design, &map);
        let cells = &netlist.module(netlist.top.unwrap()).cells;
        let ports = cells.values().filter(|c| {
            matches!(
                c.kind,
                CellKind::MemRdPort { clocked: true, .. }
                    | CellKind::MemWrPort { clocked: true, .. }
            )
        });
        assert_eq!(ports.count(), if addr == "a" { 2 } else { 0 });
        assert_eq!(trace(&netlist, &samples), wanted, "netlist, m[{addr}]");
        let verilog = reticle::ir::emit::emit_verilog(&netlist).unwrap();
        let (round_trip, _) = elaborate(&verilog);
        assert_eq!(trace(&round_trip, &samples), wanted, "{verilog}");
    }
}

/// The same process runs for five cycles. Each read can see writes made
/// earlier in that invocation and the final memory state of the last one.
fn check_order(body: &str, expected: [u64; 5]) {
    let text = format!(
        "module mem(input clk, input [1:0] a, input [3:0] d, output reg [3:0] q);
           reg [3:0] m[0:3];
           initial m[1] = 4'd2;
           always @(posedge clk) begin {body} end
         endmodule"
    );
    let (design, map) = elaborate(&text);
    let samples: Vec<_> = [5, 14, 9, 11, 1]
        .into_iter()
        .flat_map(|v| [(true, v), (false, v)])
        .collect();
    let wanted = trace(&design, &samples);
    assert_eq!(
        wanted,
        expected
            .into_iter()
            .flat_map(|v| [Some(v); 2])
            .collect::<Vec<_>>(),
        "source: {body}"
    );
    let netlist = synthesise(design, &map);
    assert_eq!(trace(&netlist, &samples), wanted, "netlist: {body}");
    let verilog = reticle::ir::emit::emit_verilog(&netlist).unwrap();
    let (round_trip, _) = elaborate(&verilog);
    assert_eq!(trace(&round_trip, &samples), wanted, "{verilog}");
}

#[test]
fn reads_see_only_earlier_blocking_writes() {
    check_order("m[a] <= d; q <= m[a];", [2, 5, 14, 9, 11]);
    check_order("m[a] = d; q <= m[a];", [5, 14, 9, 11, 1]);
    check_order("m[1] = d; q <= m[a]; m[a] = 0;", [5, 14, 9, 11, 1]);
}

#[test]
fn forwarding_checks_the_guard_and_address() {
    check_order("if (d[3]) m[d[1:0]] = d; q <= m[a];", [2, 2, 9, 9, 9]);
    check_order(
        "if (d[3]) m[d[1:0]][3:2] = d[3:2]; q <= m[a];",
        [2, 2, 10, 10, 10],
    );
}

#[test]
fn forwarding_applies_overlapping_masks_in_order() {
    check_order(
        "if (d[3]) m[a][3:2] = 2'b11;
         m[a][2:1] = d[2:1];
         m[a][d[1:0]] = d[2];
         q <= m[a];",
        [6, 14, 8, 2, 0],
    );
}

#[test]
fn nonblocking_writes_commit_after_blocking_writes() {
    check_order(
        "m[a] <= ~d; if (d[2]) m[a][1:0] = d[1:0]; q <= m[a];",
        [1, 10, 1, 6, 4],
    );
}

#[test]
fn an_out_of_range_write_cannot_supply_a_read() {
    let (design, map) = elaborate(
        "module mem(input clk, input [1:0] a, input [3:0] d, output reg [3:0] q);
           reg [3:0] m[0:2];
           always @(posedge clk) begin
             m[d[1:0]] = d;
             q <= m[d[1:0]];
           end
         endmodule",
    );
    let samples = [(true, 5), (false, 0), (true, 7)];
    let wanted = trace(&design, &samples);
    assert_eq!(wanted, [Some(5), Some(5), None]);
    let netlist = synthesise(design, &map);
    assert_eq!(trace(&netlist, &samples), wanted);
}

#[test]
fn partial_initial_writes_preserve_the_other_bits_of_a_word() {
    for (width, updates, read) in [
        (4, "m[1][0] = 0;", "m[a]"),
        (
            80,
            "m[1][0] = 0; m[1][78:77] = 0;",
            "{m[a][79], m[a][77], m[a][1:0]}",
        ),
    ] {
        let (design, map) = elaborate(&format!(
            "module mem(input clk, input [1:0] a, input [3:0] d, output reg [3:0] q);
               reg [{width}-1:0] m[0:3];
               initial begin
                 m[1] = -1;
                 {updates}
               end
               always @(posedge clk) q <= {read};
             endmodule"
        ));
        let samples = [(true, 0)];
        let wanted = trace(&design, &samples);
        assert_eq!(wanted, [Some(if width == 4 { 14 } else { 10 })]);
        let netlist = synthesise(design, &map);
        assert_eq!(trace(&netlist, &samples), wanted, "{updates}");
    }
}
