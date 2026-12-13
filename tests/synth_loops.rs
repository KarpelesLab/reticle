//! Combinational loops are reported, bit by bit (`S0047`).
//!
//! `assign a = b & c; assign b = a | d;` used to synthesise without a word:
//! the AIG builder quietly cut the loop at a boundary net and the flow went
//! on to build a circuit whose value depends on its own wire delays.
//! [`reticle::synth::loops`] now reports every loop left in the synthesised
//! netlist. Each case here starts from source text, so what is checked is
//! what synthesis made of it, not a hand-built netlist.
//!
//! # What this would and would not catch
//!
//! The first group **would** catch the check missing a loop through logic:
//! through two continuous assignments, through an `always @*` block, through
//! a ring of single bits of one vector, through an adder's low bit, and
//! with cells left as expressions (`cellify` off). It **would not** catch a
//! loop through a sub-module's port and back, which the check deliberately
//! does not follow (a false negative it documents).
//!
//! The second group **would** catch false loops: a word-level reading
//! (a vector feeding other bits of itself, a carry chain, a constant shift)
//! and feedback through state (a counter, a latch, a memory). Checked by
//! mutation: reading every operator as "every bit reads every bit" fails
//! the first three, and treating every cell as combinational fails the
//! counter and the latch. The memory case survives that mutation, because
//! the memory stays a memory and no edge ever runs from a write port to a
//! read port; it pins that rule, and would catch a model that ran written
//! data through to read data. It **would not** catch a false loop
//! from an operator the table in the module docs reads conservatively
//! (a comparison, say), which is the trade the module states.

#![cfg(all(feature = "synth", feature = "verilog"))]

use reticle::diag::Diagnostics;
use reticle::ir::Design;
use reticle::source::SourceMap;
use reticle::synth::{SynthOptions, run as synth};
use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};

fn synthesize(text: &str, options: &SynthOptions) -> (Design, Diagnostics) {
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let id = map.add("t.v", text).expect("fits");
    let file = parse_source(
        &mut map,
        id,
        Dialect::Verilog2005,
        &mut NoIncludes,
        &mut diags,
    );
    let mut design = elaborate(
        &[&file],
        &ElabOptions::new(Dialect::Verilog2005),
        &mut diags,
    )
    .expect("a design");
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    let mut synth_diags = Diagnostics::new();
    synth(&mut design, options, &mut synth_diags);
    assert!(!synth_diags.has_errors(), "{}", synth_diags.render(&map));
    (design, synth_diags)
}

/// The `S0047` messages synthesising `text` reports, with `options`.
fn loops_with(text: &str, options: &SynthOptions) -> Vec<String> {
    let (_, synth_diags) = synthesize(text, options);
    let found: Vec<String> = synth_diags
        .iter()
        .filter(|d| d.code == Some("S0047"))
        .map(|d| d.message.clone())
        .collect();
    // Every report points into the source.
    for d in synth_diags.iter().filter(|d| d.code == Some("S0047")) {
        assert!(d.primary_span().is_some(), "{}", d.message);
    }
    found
}

fn loops(text: &str) -> Vec<String> {
    loops_with(text, &SynthOptions::default())
}

// ---- real loops ------------------------------------------------------

#[test]
fn two_assignments_that_read_each_other_are_a_loop() {
    let found = loops(
        "module t (input c, input d, output y);
            wire a, b;
            assign a = b & c;
            assign b = a | d;
            assign y = a;
        endmodule",
    );
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].contains("`a`") && found[0].contains("`b`"),
        "{found:?}"
    );
}

#[test]
fn a_loop_through_an_always_block_is_a_loop() {
    let found = loops(
        "module t (input c, input d, output y);
            reg a;
            wire b;
            always @* a = b ^ c;
            assign b = a & d;
            assign y = a;
        endmodule",
    );
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].contains("`a`"), "{found:?}");
}

#[test]
fn a_ring_of_single_bits_of_one_vector_is_a_loop() {
    // v[3] <- v[2] <- v[1] <- v[0] <- v[3]: every bit is on it.
    let found = loops(
        "module t (input [3:0] x, output [3:0] y);
            wire [3:0] v;
            assign v = {v[2:0] ^ x[3:1], v[3] & x[0]};
            assign y = v;
        endmodule",
    );
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].contains("`v`"), "{found:?}");
}

#[test]
fn one_bit_of_a_vector_reading_itself_is_named_by_its_bit() {
    // Bit 2 reads itself; bits 0, 1 and 3 are plain logic.
    let found = loops(
        "module t (input [3:0] x, output [3:0] y);
            wire [3:0] v;
            assign v[1:0] = x[1:0];
            assign v[2] = v[2] ^ x[2];
            assign v[3] = v[1] & x[3];
            assign y = v;
        endmodule",
    );
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].contains("`v[2]`"), "{found:?}");
}

#[test]
fn an_adder_reading_its_own_sum_is_a_loop() {
    let found = loops(
        "module t (input [3:0] a, output [3:0] y);
            wire [3:0] s;
            assign s = s + a;
            assign y = s;
        endmodule",
    );
    // Each bit is a loop of its own (bit 1 reads bit 0, not the other way
    // round); they are reported as one, through the whole of `s`.
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].ends_with("through `s`"), "{found:?}");
}

#[test]
fn a_loop_is_found_in_expression_form_too() {
    let options = SynthOptions {
        cellify: false,
        ..SynthOptions::default()
    };
    let found = loops_with(
        "module t (input c, input d, output y);
            wire a, b;
            assign a = b & c;
            assign b = a | d;
            assign y = a;
        endmodule",
        &options,
    );
    assert_eq!(found.len(), 1, "{found:?}");
}

// ---- false loops -----------------------------------------------------

#[test]
fn a_vector_feeding_its_other_bits_is_no_loop() {
    // Word by word `v` reads `v`; bit by bit nothing reads itself.
    let found = loops(
        "module t (input [3:0] x, output [3:0] y);
            wire [3:0] v;
            assign v = {v[2:0] & x[3:1], x[0]};
            assign y = v;
        endmodule",
    );
    assert_eq!(found, Vec::<String>::new());
}

#[test]
fn a_carry_chain_through_its_own_vector_is_no_loop() {
    // Bit i + 1 of `c` is the sum of bits 0..=i: an adder reads only
    // lower bits.
    let found = loops(
        "module t (input [2:0] a, input cin, output [3:0] y);
            wire [3:0] c;
            assign c = {c[2:0] + a, cin};
            assign y = c;
        endmodule",
    );
    assert_eq!(found, Vec::<String>::new());
}

#[test]
fn a_constant_shift_of_its_own_vector_is_no_loop() {
    let found = loops(
        "module t (input i, output [7:0] y);
            wire [7:0] v;
            assign v = (v << 1) | {7'd0, i};
            assign y = v;
        endmodule",
    );
    assert_eq!(found, Vec::<String>::new());
}

#[test]
fn a_counter_is_no_loop() {
    let found = loops(
        "module t (input clk, input rst, output reg [7:0] q);
            always @(posedge clk)
                if (rst) q <= 8'd0;
                else q <= q + 8'd1;
        endmodule",
    );
    assert_eq!(found, Vec::<String>::new());
}

#[test]
fn feedback_through_a_latch_is_no_loop() {
    let found = loops(
        "module t (input en, input d, output reg l);
            always @*
                if (en) l = l ^ d;
        endmodule",
    );
    assert_eq!(found, Vec::<String>::new());
}

#[test]
fn feedback_through_a_memory_is_no_loop() {
    let found = loops(
        "module t (input clk, input [1:0] a, output [7:0] y);
            reg [7:0] mem [0:3];
            always @(posedge clk) mem[a] <= mem[a] + 8'd1;
            assign y = mem[a];
        endmodule",
    );
    assert_eq!(found, Vec::<String>::new());
}

// ---- loops that are meant ---------------------------------------------

#[test]
fn an_allowed_loop_leaves_a_separate_loop_on_another_bit_visible() {
    let text = r#"module t(input a, input b, output [1:0] y);
            (* ALLOW_COMBINATORIAL_LOOPS = "TRUE" *) wire ring;
            assign ring = ~y[0];
            assign y[0] = ring & a;
            assign y[1] = y[1] ^ b;
        endmodule"#;
    let (design, diags) = synthesize(text, &SynthOptions::default());
    let mut warnings = diags.iter().filter(|d| d.code == Some("S0047"));
    let warning = warnings.next().expect("the loop through y[1]");
    assert!(warnings.next().is_none());
    assert!(warning.message.contains("`y[1]`"), "{}", warning.message);
    assert!(!warning.message.contains("ring"), "{}", warning.message);
    let span = warning.primary_span().unwrap();
    assert!(text[span.start as usize..span.end as usize].contains("y[1]"));

    // Callers asking for all loops still get the grouped vector and ring.
    let module = design.module(design.module_by_name("t").unwrap());
    let all = reticle::synth::loops::find_loops(module);
    assert_eq!(all.len(), 1);
    assert!(
        all[0]
            .nets
            .iter()
            .any(|(n, bits)| module.nets[*n].name.as_str() == "y" && bits == &[0, 1])
    );
    assert!(
        all[0]
            .nets
            .iter()
            .any(|(n, _)| module.nets[*n].name.as_str() == "ring")
    );
}

#[test]
fn a_loop_its_author_allows_is_not_reported() {
    // A three-stage ring oscillator, as `ip/crypto/trng` builds one, with
    // Vivado's property on its net. Would catch the attribute being
    // ignored, or read when it says "FALSE", or `keep` taken for it.
    let ring = |attr: &str| {
        format!(
            "module t (input en, output out);
                {attr} wire [2:0] s;
                assign s[0] = ~(s[2] & en);
                assign s[1] = ~s[0];
                assign s[2] = ~s[1];
                assign out = s[2];
            endmodule"
        )
    };
    assert_eq!(
        loops(&ring("(* ALLOW_COMBINATORIAL_LOOPS = \"TRUE\" *)")),
        Vec::<String>::new()
    );
    assert_eq!(
        loops(&ring("(* allow_combinational_loops *)")),
        Vec::<String>::new()
    );
    assert_eq!(
        loops(&ring("(* ALLOW_COMBINATORIAL_LOOPS = \"FALSE\" *)")).len(),
        1
    );
    assert_eq!(loops(&ring("(* keep *)")).len(), 1);
}

#[test]
fn a_case_that_covers_every_value_does_not_read_its_old_value() {
    // `y = y` first, then a `case` whose arms cover all four values of
    // `sel` (the VHDL `y_v := y; ... when others => null` shape of
    // `testdata/ir/emit/mux_tree.vhd`): the `pmux` default is `y`, but no
    // two-state `sel` chooses it. Would catch the default being read
    // anyway; with one value left uncovered, `y` does hold itself through
    // logic, and that is reported.
    let shape = |arms: &str| {
        format!(
            "module t (input [1:0] sel, input [7:0] a, input [7:0] b, input [7:0] c,
                       output reg [7:0] y);
                always @* begin
                    y = y;
                    case (sel)
                        {arms}
                        default: ;
                    endcase
                end
            endmodule"
        )
    };
    assert_eq!(
        loops(&shape("2'b00: y = a; 2'b01: y = b; 2'b10, 2'b11: y = c;")),
        Vec::<String>::new()
    );
    let found = loops(&shape("2'b00: y = a; 2'b01: y = b; 2'b10: y = c;"));
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].ends_with("through `y`"), "{found:?}");
}
