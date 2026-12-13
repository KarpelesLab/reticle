//! A property is observable even when no gate or port reads it.

#![cfg(all(feature = "synth", feature = "verilog", feature = "formal"))]

use reticle::diag::Diagnostics;
use reticle::formal::{BmcOptions, BmcOutcome, BmcReport, bmc};
use reticle::ir::Design;
use reticle::source::SourceMap;
use reticle::synth::{SynthOptions, aig, run};
use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};

fn parse(text: &str) -> Design {
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let id = map.add("t.v", text).unwrap();
    let dialect = Dialect::Verilog2005;
    let file = parse_source(&mut map, id, dialect, &mut NoIncludes, &mut diags);
    let design = elaborate(&[&file], &ElabOptions::new(dialect), &mut diags);
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    design.unwrap()
}

fn synthesise(design: &mut Design) {
    let mut diags = Diagnostics::new();
    run(design, &SynthOptions::default(), &mut diags);
    assert!(!diags.has_errors(), "{diags:?}");
}

fn check(design: &Design) -> BmcReport {
    let report = bmc(design, design.top.unwrap(), &BmcOptions::default());
    assert!(!report.diags.has_errors(), "{:?}", report.diags);
    report
}

#[test]
fn an_internal_assertion_still_fails_beside_a_true_output_assertion() {
    let mut design = parse(
        "module prop(input a, (* formal_assert = 1 *) output ok);
             assign ok = 1'b1;
             (* formal_assert = 1 *) wire a_is_high;
             assign a_is_high = a;
         endmodule",
    );
    let before = check(&design);
    assert_eq!(before.assert_count, 2);
    assert!(matches!(
        before.outcome,
        BmcOutcome::Failed { frame: 0, .. }
    ));
    synthesise(&mut design);
    let after = check(&design);
    assert_eq!(after.assert_count, 2);
    assert!(
        matches!(after.outcome, BmcOutcome::Failed { frame: 0, properties, .. }
        if properties == ["a_is_high"])
    );
}

#[test]
fn assumptions_and_cover_drivers_survive_optimisation_and_aig_mapping() {
    let mut design = parse(
        "module prop(input a, input b);
             (* formal_assert = 1 *) wire a_is_high;
             (* formal_assume = 1 *) wire either;
             (* formal_assume = 1 *) wire b_is_low;
             (* formal_cover = 1 *) wire both;
             (* formal_assert = 0 *) wire disabled;
             assign a_is_high = a;
             assign either = a | b;
             assign b_is_low = ~b;
             assign both = a & b;
             assign disabled = 1'b0;
         endmodule",
    );
    synthesise(&mut design);
    let top = design.top.unwrap();
    let module = design.module(top);
    assert!(module.net_by_name("disabled").is_none());
    let (aig, mapping) = aig::from_module(module);
    aig::emit::to_module(&aig, &mapping, design.module_mut(top));

    let report = check(&design);
    assert!(report.diags.is_empty(), "{:?}", report.diags);
    assert_eq!(report.assert_count, 1);
    assert!(matches!(report.outcome, BmcOutcome::Safe { .. }));
    assert_eq!(report.covers.len(), 1);
    assert_eq!(report.covers[0].name, "both");
    assert!(report.covers[0].reached.is_none());
    assert!(!report.covers[0].unknown);
}

#[test]
fn an_undriven_property_still_gets_a_diagnostic() {
    let mut design = parse(
        "module prop(input a);
             (* formal_assert = 1 *) wire missing;
             (* keep *) wire probe;
         endmodule",
    );
    synthesise(&mut design);
    let report = check(&design);
    assert_eq!(report.assert_count, 1);
    assert!(report.diags.iter().any(|d| d.code == Some("F0015")));
    assert!(
        design
            .module(design.top.unwrap())
            .net_by_name("probe")
            .is_some()
    );
}

#[test]
fn child_properties_are_distinct_even_on_one_parent_input() {
    for connection in ["a", "~~a"] {
        let mut design = parse(&format!(
            "module child((* formal_assert = 1 *) input a, output y);
                 assign y = a;
             endmodule
             module parent(input a, output x, output y, (* formal_assert = 1 *) output ok);
                 assign ok = 1'b1;
                 child u (.a(a), .y(x));
                 child v (.a({connection}), .y(y));
             endmodule"
        ));
        let top = design.top.unwrap();
        design.flatten(top, &Default::default()).unwrap();
        let check_children = |design: &Design| {
            let report = check(design);
            assert_eq!(report.assert_count, 3);
            let BmcOutcome::Failed {
                frame,
                mut properties,
                ..
            } = report.outcome
            else {
                panic!("expected both child assertions to fail");
            };
            assert_eq!(frame, 0);
            properties.sort();
            assert_eq!(properties, ["u.a", "v.a"]);
        };
        check_children(&design);
        synthesise(&mut design);
        check_children(&design);
    }
}
