//! Formal lowering accepts a diagnostic failure action without discarding
//! other actions or evaluating a message's side effects on a passing path.

#![cfg(all(feature = "synth", feature = "verilog", feature = "formal"))]

use reticle::diag::Diagnostics;
use reticle::formal::{BmcOptions, BmcOutcome, bmc};
use reticle::ir::Design;
use reticle::source::SourceMap;
use reticle::synth::{SynthOptions, run};
use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate_file, parse_source};

fn elaborate(assertion: &str) -> (Option<Design>, Diagnostics, SourceMap) {
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let source = format!(
        "module m(input [1:0] a, output reg y);
             always_comb begin y = a[0]; {assertion} end
         endmodule"
    );
    let id = map.add("message.sv", source).unwrap();
    let dialect = Dialect::SystemVerilog;
    let file = parse_source(&mut map, id, dialect, &mut NoIncludes, &mut diags);
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    let mut opts = ElabOptions::new(dialect);
    opts.lower_assertions = true;
    let design = elaborate_file(&file, &opts, &mut diags);
    (design, diags, map)
}

#[test]
fn a_diagnostic_failure_action_keeps_the_original_condition() {
    for action in [
        "$error;",
        "$error();",
        "$error(\"bad\");",
        "$error(\"a=%d, y=%b\", a + 1, y);",
        "begin $error(\"bad bit %d\", a[0]); end",
        "$error($sformatf(\"bad bus %b\", a));",
    ] {
        for (condition, fails) in [("y == a[0]", false), ("y", true)] {
            let text = format!("assert ({condition}) else {action}");
            let (design, mut diags, map) = elaborate(&text);
            let mut design = design.unwrap_or_else(|| panic!("{text}: {}", diags.render(&map)));
            run(
                &mut design,
                &SynthOptions {
                    lower_assertions: true,
                    ..SynthOptions::default()
                },
                &mut diags,
            );
            assert!(!diags.has_errors(), "{text}: {}", diags.render(&map));
            let proof = bmc(&design, design.top.unwrap(), &BmcOptions::default());
            assert!(proof.diags.is_empty(), "{text}: {:?}", proof.diags);
            assert_eq!(proof.assert_count, 1, "{text}");
            match proof.outcome {
                BmcOutcome::Failed { frame: 0, .. } => assert!(fails, "{text}"),
                BmcOutcome::Safe { .. } => assert!(!fails, "{text}"),
                other => panic!("{text}: {other:?}"),
            }
        }
    }
}

#[test]
fn argument_side_effects_extra_actions_and_deferral_are_rejected() {
    for text in [
        "assert (y) else $error(\"changed %d\", y++);",
        "assert (y) else $error(\"changed %d\", a[y++]);",
        "assert (y) else $error($sformatf(\"%b\", $random));",
        "assert (y) else begin $error(\"bad\"); y = 0; end",
        "assert (y) y = 0; else $error(\"bad\");",
        "assert (y) else $warning(\"bad\");",
        "assert (y) else #1 $error(\"bad\");",
        "assert #0 (y) else $error(\"bad\");",
        "assert final (y) else $error(\"bad\");",
    ] {
        let (_, diags, map) = elaborate(text);
        assert!(
            diags
                .iter()
                .any(|d| d.code == Some("V0013") && d.is_error()),
            "{text}: {}",
            diags.render(&map)
        );
    }
}
