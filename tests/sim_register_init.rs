//! Check power-up state before and after lowering, including feedback
//! that would keep an uninitialised counter unknown after every edge.

#![cfg(all(feature = "verilog", feature = "synth", feature = "sim"))]

use reticle::diag::Diagnostics;
use reticle::ir::Design;
use reticle::logic::Logic;
use reticle::sim::{SimOptions, Simulator};
use reticle::source::SourceMap;
use reticle::synth::SynthOptions;
use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate_file, parse_source};

fn samples(design: &Design) -> [Option<u64>; 3] {
    let mut sim = Simulator::new(design, SimOptions::default()).unwrap();
    let q = sim.net("top.q").unwrap();
    let clk = sim.net("top.clk").unwrap();
    std::array::from_fn(|step| {
        sim.set(clk, Logic::from_bool(false));
        sim.run_for(1);
        if step != 0 {
            sim.set(clk, Logic::from_bool(true));
            sim.run_for(1);
        }
        sim.get(q).to_u64()
    })
}

fn check(text: &str, expected: [u64; 3]) {
    let mut map = SourceMap::new();
    let id = map.add("top.v", text).unwrap();
    let mut diags = Diagnostics::new();
    let ast = parse_source(
        &mut map,
        id,
        Dialect::Verilog2005,
        &mut NoIncludes,
        &mut diags,
    );
    let mut design = elaborate_file(&ast, &ElabOptions::default(), &mut diags).unwrap();
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    assert_eq!(samples(&design), expected.map(Some));
    reticle::synth::run(&mut design, &SynthOptions::default(), &mut diags);
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    assert_eq!(samples(&design), expected.map(Some), "{}", design.to_text());
}

#[test]
fn the_counter_adds_to_its_initial_value_on_the_first_edge() {
    check(
        "module top(input clk, output reg [3:0] q);
            initial q = 4'd3;
            always @(posedge clk) q <= q + 1'b1;
        endmodule",
        [3, 4, 5],
    );
}

#[test]
fn the_known_bit_of_a_partial_initializer_is_visible_until_the_first_edge() {
    check(
        "module top(input clk, output q);
            reg [1:0] state;
            initial state = 2'b1x;
            always @(posedge clk) state <= 2'b00;
            assign q = state[1];
        endmodule",
        [1, 0, 0],
    );
}
