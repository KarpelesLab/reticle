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
