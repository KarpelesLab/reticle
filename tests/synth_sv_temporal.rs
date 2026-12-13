//! Fixed-cycle SystemVerilog properties checked through the ordinary
//! synthesis pipeline and the bounded checker. Frame zero is the first
//! sampled edge, including for a falling-edge clock.

#![cfg(all(feature = "synth", feature = "verilog", feature = "formal"))]

use reticle::diag::Diagnostics;
use reticle::formal::{BmcOptions, BmcOutcome, bmc};
use reticle::ir::Design;
use reticle::source::SourceMap;
use reticle::synth::{SynthOptions, run};
use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate_file, parse_source};

fn elaborate(items: &str, lower: bool) -> (Option<Design>, Diagnostics, SourceMap) {
    let text = format!(
        "module m #(parameter N=2) (input clk, rst, a, b, input [3:0] d);
           {items}
         endmodule"
    );
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let id = map.add("temporal.sv", text).unwrap();
    let dialect = Dialect::SystemVerilog;
    let file = parse_source(&mut map, id, dialect, &mut NoIncludes, &mut diags);
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    let mut opts = ElabOptions::new(dialect);
    opts.lower_assertions = lower;
    let design = elaborate_file(&file, &opts, &mut diags);
    (design, diags, map)
}

fn first_failure(items: &str, count: usize) -> Option<u32> {
    let (design, mut diags, map) = elaborate(items, true);
    let mut design = design.unwrap_or_else(|| panic!("{items}: {}", diags.render(&map)));
    run(
        &mut design,
        &SynthOptions {
            lower_assertions: true,
            ..SynthOptions::default()
        },
        &mut diags,
    );
    assert!(!diags.has_errors(), "{items}: {}", diags.render(&map));
    let opts = BmcOptions {
        depth: 6,
        ..BmcOptions::default()
    };
    let report = bmc(&design, design.top.unwrap(), &opts);
    assert!(report.diags.is_empty(), "{items}: {:?}", report.diags);
    assert_eq!(report.assert_count, count, "{items}");
    match report.outcome {
        BmcOutcome::Failed { frame, .. } => Some(frame),
        BmcOutcome::Safe { .. } => None,
        other => panic!("{items}: {other:?}"),
    }
}

#[test]
fn the_first_obligation_is_due_on_the_specified_edge() {
    for (property, expected) in [
        ("a", Some(0)),
        ("a |-> a", None),
        ("a |-> !a", Some(0)),
        ("a |-> ##0 b", Some(0)),
        ("a |=> b", Some(1)),
        ("a |-> ##N b", Some(2)),
        ("(a |=> ##2 b)", Some(3)),
        ("##(N+2) (a && b)", Some(4)),
        ("1'b0 |=> 1'b0", None),
    ] {
        let items = format!("check_a: assert property (@(posedge clk) {property});");
        assert_eq!(first_failure(&items, 1), expected, "{items}");
    }
}

#[test]
fn overlapping_samples_follow_the_data_pipeline() {
    let source = "reg [1:0] pipe;
        always @(negedge clk) pipe <= {pipe[0], a};
        assert property (@(negedge clk) a |-> ##2 pipe[1]);
        assert property (@(negedge clk) !a |=> ##1 !pipe[1]) else $error(\"late\");";
    assert_eq!(first_failure(source, 2), None);
    let early = source.replace("##2", "##1");
    assert_eq!(first_failure(&early, 2), Some(1));
}

#[test]
fn ordinary_elaboration_and_unsupported_forms_keep_a_diagnostic() {
    let (_, diags, _) = elaborate("assert property (@(posedge clk) a |=> b);", false);
    assert!(diags.has_errors());
    for items in [
        "assert property (a |-> b);",
        "assert property (@(clk) a |=> b);",
        "assert property (@(posedge clk iff a) b);",
        "assert property (@(posedge clk or negedge rst) a |-> b);",
        "assert property (@(posedge clk) disable iff ($sampled(a++)) a |-> b);",
        "assert property (@(posedge clk) disable iff ($sampled(a,b)) a |-> b);",
        "assert property (@(posedge clk) a |-> ##(-1) b);",
        "assert property (@(posedge clk) a |-> ##(4'bx) b);",
        "assert property (@(posedge clk) a |-> ##[1:2] b);",
        "assert property (@(posedge clk) a |-> ##a b);",
        "assert property (@(posedge clk) a |=> ##999999 b);",
        "assert property (@(posedge clk) a |=> b ##1 a);",
        "assert property (@(posedge clk) a |-> $past(b));",
        "assert property (@(posedge clk) a |=> b) else $finish;",
        "assert property (@(posedge clk) a |=> b) else $error(\"%d\", $random);",
        "cover property (@(posedge clk) a |=> b);",
        "assume property (@(posedge clk) a |=> b);",
        "assert sequence (@(posedge clk) a);",
    ] {
        let (design, diags, map) = elaborate(items, true);
        assert!(
            design.is_none()
                && diags
                    .iter()
                    .any(|d| d.code == Some("V0013") && d.is_error() && !d.labels.is_empty()),
            "{items}: {}",
            diags.render(&map)
        );
    }
}

#[test]
fn a_disabled_tick_cancels_every_pending_attempt_and_starts_none() {
    // A new check starts every tick. Disabling on tick 2 must cancel
    // both earlier attempts (including the check due now), and the
    // first new check starts on tick 3. It is due on tick 5.
    let source = "reg [2:0] count = 0;
        always @(posedge clk) count <= count + 1;
        assert property (@(posedge clk) disable iff ($sampled(count == 2))
                         1'b1 |-> ##2 1'b0);";
    assert_eq!(first_failure(source, 1), Some(5));
    let no_disable = source.replace("disable iff ($sampled(count == 2))", "");
    assert_eq!(first_failure(&no_disable, 1), Some(2));
    assert_eq!(
        first_failure(
            "assert property (@(posedge clk) disable iff ($sampled(a)) !a);",
            1
        ),
        None
    );
}

#[test]
fn an_external_disable_is_sampled_explicitly() {
    let source = "assert property (@(posedge clk) disable iff (!rst) !rst |=> 1'b0);";
    let (_, diags, map) = elaborate(source, true);
    assert!(
        diags
            .iter()
            .any(|d| d.code == Some("V0026") && !d.is_error()),
        "{}",
        diags.render(&map)
    );
    assert_eq!(first_failure(source, 1), None);
    assert_eq!(
        first_failure(
            "assert property (@(posedge clk) disable iff (rst) !rst);",
            1
        ),
        None
    );
    let bad = "reg reset; always @(posedge clk) reset <= rst;
               assert property (@(posedge clk) disable iff (reset) a |=> b);";
    let (design, diags, map) = elaborate(bad, true);
    assert!(
        design.is_none()
            && diags
                .iter()
                .any(|d| d.code == Some("V0013") && d.message.contains("disable iff")),
        "{}",
        diags.render(&map)
    );
}
