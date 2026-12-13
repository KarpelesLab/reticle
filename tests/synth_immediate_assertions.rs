//! End-to-end checks of opt-in immediate assertion lowering.

#![cfg(all(feature = "synth", feature = "verilog", feature = "formal"))]

use reticle::diag::Diagnostics;
use reticle::formal::{BmcOptions, BmcOutcome, BmcReport, bmc};
use reticle::ir::{Design, ReportSeverity, StmtKind};
use reticle::source::SourceMap;
use reticle::synth::{SynthOptions, run};
use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};

const IMM: &str = "module imm(input a, output reg y);
  always @* begin
    y = a;
    assert (a);
  end
endmodule";

fn parse(text: &str, lower_assertions: bool) -> (Option<Design>, Diagnostics, SourceMap) {
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let id = map.add("imm.sv", text).unwrap();
    let dialect = Dialect::SystemVerilog;
    let file = parse_source(&mut map, id, dialect, &mut NoIncludes, &mut diags);
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    let mut options = ElabOptions::new(dialect);
    options.lower_assertions = lower_assertions;
    let design = elaborate(&[&file], &options, &mut diags);
    (design, diags, map)
}

fn synthesise(text: &str, lower_assertions: bool) -> (Design, Diagnostics) {
    let (design, mut diags, map) = parse(text, lower_assertions);
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    let mut design = design.unwrap();
    run(
        &mut design,
        &SynthOptions {
            lower_assertions,
            ..SynthOptions::default()
        },
        &mut diags,
    );
    (design, diags)
}

fn check(design: &Design) -> BmcReport {
    let report = bmc(design, design.top.unwrap(), &BmcOptions::default());
    assert!(report.diags.is_empty(), "{:?}", report.diags);
    report
}

#[test]
fn opting_in_keeps_the_failing_assertion_and_its_location() {
    let (default, diags) = synthesise(IMM, false);
    assert!(diags.iter().any(|d| d.code == Some("S0014")));
    assert_eq!(check(&default).assert_count, 0);

    let (design, diags) = synthesise(IMM, true);
    assert!(diags.is_empty(), "{diags:?}");
    let report = check(&design);
    assert_eq!(report.assert_count, 1);
    assert!(
        matches!(report.outcome, BmcOutcome::Failed { frame: 0, properties, .. }
        if properties == ["assert$1"])
    );
    let module = design.module(design.top.unwrap());
    let property = &module.nets[module.net_by_name("assert$1").unwrap()];
    assert_eq!(property.span.start as usize, IMM.find("assert").unwrap());
}

#[test]
fn each_assertion_observes_the_blocking_value_at_its_statement() {
    let (design, diags) = synthesise(
        "module m(input a, output reg y, output assert$1);
             assign assert$1 = a;
             always_comb begin
                 y = a;
                 assert (y == a);
                 y = ~a;
                 assert (y != a);
             end
         endmodule",
        true,
    );
    assert!(!diags.has_errors(), "{diags:?}");
    let report = check(&design);
    assert_eq!(report.assert_count, 2);
    assert!(matches!(report.outcome, BmcOutcome::Safe { .. }));
}

#[test]
fn explicit_sensitivity_covers_guards_and_inputs_but_need_not_list_temporaries() {
    let source = "module m(input a, en, output reg y);
        always @(a or en) begin
            y = ~a;
            if (en) assert (y != a);
        end
    endmodule";
    let (design, diags) = synthesise(source, true);
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(check(&design).assert_count, 1);
    assert!(matches!(check(&design).outcome, BmcOutcome::Safe { .. }));
    for sensitivity in ["a", "en"] {
        let (design, diags) = synthesise(&source.replace("a or en", sensitivity), true);
        assert!(
            diags
                .iter()
                .any(|d| d.code == Some("S0055") && d.message.contains("sensitivity list")),
            "{diags:?}"
        );
        assert!(!design.top_module().unwrap().processes.is_empty());
    }
    let fails = "module m(input a); always @(a) assert (a); endmodule";
    assert!(matches!(
        checked(fails, 1),
        BmcOutcome::Failed { frame: 0, .. }
    ));
}

#[test]
fn unsupported_processes_diagnose_the_assertion_instead_of_dropping_it() {
    for body in [
        "initial assert (a);",
        "always @(posedge a) assert (a);",
        "always @(a) assert (y);",
        "always @* begin if (a) y = a; assert (y); end",
        "always @* begin y <= a; assert (a); end",
        "always @* begin assert (y); y = a; end",
        "always @* assert (1'bx);",
    ] {
        let text = format!("module m(input a, output reg y); {body} endmodule");
        let (design, diags) = synthesise(&text, true);
        let d = diags
            .iter()
            .find(|d| d.code == Some("S0055"))
            .unwrap_or_else(|| panic!("{text}: {diags:?}"));
        assert!(d.is_error());
        assert_eq!(
            d.labels[0].span.start as usize,
            text.find("assert").unwrap()
        );
        assert!(!design.module(design.top.unwrap()).processes.is_empty());
    }
}

#[test]
fn the_frontend_rejects_actions_and_deferral_before_they_lose_their_identity() {
    for assertion in [
        "assert #0 (a);",
        "assert final (a);",
        "assert (a) else begin $error(\"bad\"); y = 0; end",
        "assert (a) y = 1; else y = 0;",
    ] {
        let text = format!("module m(input a, output reg y); always_comb {assertion} endmodule");
        let (_, diags, map) = parse(&text, true);
        assert!(
            diags.iter().any(|d| d.code == Some("V0013")
                && d.is_error()
                && d.labels[0].span.start as usize == text.find("assert").unwrap()),
            "{}",
            diags.render(&map)
        );
        let (_, diags, map) = parse(&text, false);
        assert!(!diags.has_errors(), "{}", diags.render(&map));
    }
}

#[test]
fn simulation_failure_guards_are_not_formal_properties() {
    let (design, mut diags, _) = parse(IMM, true);
    let mut design = design.unwrap();
    let top = design.top.unwrap();
    let (_, process) = design.module_mut(top).processes.iter_mut().next().unwrap();
    let StmtKind::Assert { severity, .. } = &mut process.body[1].kind else {
        panic!("missing assertion");
    };
    *severity = ReportSeverity::Failure;
    run(
        &mut design,
        &SynthOptions {
            lower_assertions: true,
            ..SynthOptions::default()
        },
        &mut diags,
    );
    assert!(
        diags
            .iter()
            .any(|d| d.code == Some("S0055") && d.is_error())
    );
    assert!(
        !design
            .module(top)
            .nets
            .values()
            .any(|n| n.attrs.is_set("formal_assert"))
    );
}

fn checked(text: &str, expected: usize) -> BmcOutcome {
    let (design, diags) = synthesise(text, true);
    assert!(!diags.has_errors(), "{text}: {diags:?}");
    let report = check(&design);
    assert_eq!(report.assert_count, expected, "{text}");
    report.outcome
}

#[test]
fn nested_branches_guard_assertions_and_capture_local_values() {
    let source = "module m(input a, b, output reg y);
        always_comb begin
            y = a;
            if (a) begin
                y = b;
                if (b) assert (a && y);
                else assert (a && !y);
            end else assert (!y);
            assert (y == (a && b));
        end
    endmodule";
    assert!(matches!(checked(source, 4), BmcOutcome::Safe { .. }));
    let bad = source.replace("a && !y", "a && y");
    assert!(
        matches!(checked(&bad, 4), BmcOutcome::Failed { frame: 0, properties, .. }
        if properties == ["assert$2"])
    );
}

#[test]
fn case_uses_the_first_match_and_guards_the_default() {
    let source = "module m(input [1:0] s);
        always_comb case (s)
            2'd0, 2'd1: assert (!s[1]);
            2'd1: assert (1'b0);
            default: assert (s[1]);
        endcase
    endmodule";
    assert!(matches!(checked(source, 3), BmcOutcome::Safe { .. }));
    let bad = source.replace("assert (s[1])", "assert (!s[1])");
    assert!(
        matches!(checked(&bad, 3), BmcOutcome::Failed { properties, .. }
        if properties == ["assert$3"])
    );
}

#[test]
fn unrolling_keeps_an_early_failure_and_all_later_assertions() {
    let source = "module m(input [2:0] a);
        integer i;
        always_comb begin
            for (i = 0; i < 3; i = i + 1) begin
                assert (i != 1);
                if (a[i]) assert (a[i]);
            end
            repeat (2) assert (i == 3);
        end
    endmodule";
    assert!(
        matches!(checked(source, 8), BmcOutcome::Failed { properties, .. }
        if properties == ["assert$3"])
    );
}

#[test]
fn an_unbounded_loop_cannot_leave_a_partial_set_of_properties() {
    let text = "module m(input a);
        always_comb begin
            assert (a);
            while (a) assert (!a);
        end
    endmodule";
    let (design, diags) = synthesise(text, true);
    assert!(
        diags
            .iter()
            .any(|d| d.is_error() && d.code == Some("S0010"))
    );
    let module = design.module(design.top.unwrap());
    assert!(!module.processes.is_empty());
    assert!(
        !module
            .nets
            .values()
            .any(|n| n.attrs.is_set("formal_assert"))
    );
}

#[test]
fn a_clocked_assertion_samples_state_before_the_nonblocking_update() {
    for edge in ["posedge", "negedge"] {
        let source = format!(
            "module m(input clk, output reg q);
                 initial q = 1'b0;
                 always @({edge} clk) begin
                     q <= 1'b1;
                     assert (!q);
                 end
             endmodule"
        );
        // The update at the first edge becomes visible in the next frame.
        assert!(matches!(
            checked(&source, 1),
            BmcOutcome::Failed { frame: 1, .. }
        ));
    }
}

#[test]
fn clocked_guards_and_blocking_temporaries_see_the_current_sample() {
    let source = "module m(input clk, en, output reg q);
        reg t;
        initial q = 1'b0;
        always @(posedge clk) begin
            if (en) begin
                t = q;
                q <= ~q;
                assert (en && t == q);
                t = ~t;
                assert (t != q);
            end else begin
                assert (!en);
            end
        end
    endmodule";
    assert!(matches!(checked(source, 3), BmcOutcome::Safe { .. }));
    let bad = source.replace("t != q", "t == q");
    assert!(
        matches!(checked(&bad, 3), BmcOutcome::Failed { frame: 0, properties, .. }
        if properties == ["assert$2"])
    );
}

#[test]
fn an_assertion_only_monitor_can_watch_other_registers_on_the_same_edge() {
    let source = "module m(input clk, output reg q);
        initial q = 1'b0;
        always @(posedge clk) q <= 1'b1;
        always @(posedge clk) assert (!q);
    endmodule";
    assert!(matches!(
        checked(source, 1),
        BmcOutcome::Failed { frame: 1, .. }
    ));
}

#[test]
fn reject_clocks_and_races_that_the_single_frame_model_cannot_represent() {
    for body in [
        "always @(posedge clk) assert (q); always @(negedge clk) q <= d;",
        "always @(posedge clk) assert (q); always @(posedge other) q <= d;",
        "always @(posedge clk or negedge other) if (!other) assert (d); else q <= d;",
        "always @(posedge clk or negedge other) if (!other) q <= d; else assert (d);",
        "always @(posedge clk or negedge other) if (other) q <= 0; else assert (d);",
        "always @(posedge clk or negedge other) begin if (!other) q <= 0; assert (d); end",
        "wire gated = clk & d; always @(posedge gated) assert (d);",
        "wire alias_clk = clk; always @(posedge clk) assert (alias_clk);",
        "always @(posedge clk) q = d; always @(posedge clk) assert (q == d);",
        "wire x = q; always @(posedge clk) q = d; always @(posedge clk) assert (x == d);",
        "reg x; always @* x = q; always @(posedge clk) q = d; always @(posedge clk) assert (x == d);",
    ] {
        let text = format!("module m(input clk, d, other, output reg q); {body} endmodule");
        let (design, diags) = synthesise(&text, true);
        let d = diags
            .iter()
            .find(|d| d.is_error() && d.code == Some("S0055"))
            .unwrap_or_else(|| panic!("{text}: {diags:?}"));
        assert_eq!(
            d.labels[0].span.start as usize,
            text.find("assert").unwrap()
        );
        assert!(!design.module(design.top.unwrap()).processes.is_empty());
    }
}

#[test]
fn asynchronous_reset_is_checked_only_at_the_sampled_clock() {
    for (edge, active) in [("negedge", "!rst"), ("posedge", "rst")] {
        let source = format!(
            "module m(input clk, rst, output reg q);
                initial q = 1'b0;
                always @(posedge clk or {edge} rst) begin
                    if ({active}) q <= 1'b0;
                    else begin
                        assert (!q);
                        q <= 1'b1;
                    end
                end
            endmodule"
        );
        let (design, diags) = synthesise(&source, true);
        assert!(!diags.has_errors(), "{diags:?}");
        assert!(diags.iter().any(|d| d.code == Some("S0056")));
        let report = bmc(&design, design.top.unwrap(), &BmcOptions::default());
        assert_eq!(report.assert_count, 1);
        assert!(
            matches!(report.outcome, BmcOutcome::Failed { frame: 1, .. }),
            "{report:?}"
        );

        let guarded = source.replace("assert (!q)", &format!("assert (!({active}))"));
        let (design, diags) = synthesise(&guarded, true);
        assert!(!diags.has_errors(), "{diags:?}");
        let report = bmc(&design, design.top.unwrap(), &BmcOptions::default());
        assert_eq!(report.assert_count, 1);
        assert!(
            matches!(report.outcome, BmcOutcome::Safe { .. }),
            "{report:?}"
        );
    }
}

#[test]
fn independent_clocks_and_opposite_edges_sample_each_monitor_separately() {
    for second in ["negedge clk", "posedge other"] {
        let source = format!(
            "module m(input clk, other, d, output reg p, q);
                 initial begin p = 0; q = 0; end
                 always @(posedge clk) begin p <= d; assert (p == p); end
                 always @({second}) begin q <= 1; assert (!q); end
             endmodule"
        );
        let (design, diags) = synthesise(&source, true);
        assert!(!diags.has_errors(), "{diags:?}");
        assert!(diags.iter().any(|d| d.code == Some("S0057")));
        let report = bmc(&design, design.top.unwrap(), &BmcOptions::default());
        assert_eq!(report.assert_count, 2);
        assert!(
            matches!(report.outcome, BmcOutcome::Failed { frame: 1, properties, .. }
            if properties == ["assert$2"])
        );
    }
}

#[test]
fn an_unrelated_crossing_cannot_disqualify_an_independent_property() {
    let source = "module m(input clk, other, d, output reg p, q);
        initial begin p = 0; q = 0; end
        always @(posedge clk) begin p <= d; assert (!p); end
        always @(posedge other) q <= p;
    endmodule";
    let (design, diags) = synthesise(source, true);
    assert!(!diags.has_errors(), "{diags:?}");
    assert!(diags.iter().any(|d| d.code == Some("S0057")));
    let report = bmc(&design, design.top.unwrap(), &BmcOptions::default());
    assert!(matches!(
        report.outcome,
        BmcOutcome::Failed { frame: 1, .. }
    ));
}

#[test]
fn reject_dependencies_across_domains_before_optimisation() {
    for extra in [
        "always @(posedge clk) if (q) assert (d);",
        "wire x = q ^ d; always @(posedge clk) assert (x);",
        "reg x; always @(posedge clk) begin x <= q; assert (x); end",
        "reg x; always @(posedge clk) begin if (q) x <= d; assert (x); end",
        "(* formal_assert = 1 *) wire both = p == q;",
        "(* formal_assume = 1 *) wire constrain = d;",
        "always_comb assert (p == q);",
    ] {
        let source = format!(
            "module m(input clk, other, d, output reg p, q);
                always @(posedge clk) begin p <= d; assert (p == p); end
                always @(posedge other) q <= d;
                {extra}
            endmodule"
        );
        let (design, diags) = synthesise(&source, true);
        assert!(
            diags
                .iter()
                .any(|d| d.is_error() && d.code == Some("S0055")),
            "{extra}: {diags:?}"
        );
        assert!(!design.module(design.top.unwrap()).processes.is_empty());
    }
}

#[test]
fn a_memory_read_inherits_the_write_clock_including_its_edge() {
    let source = "module m(input clk, other, a);
        reg words [0:1];
        initial begin words[0] = 0; words[1] = 0; end
        always @(negedge other) words[a] <= 1;
        wire q = words[a];
        always @(posedge clk) assert (a == a);
        always @(negedge other) assert (!q);
    endmodule";
    let (design, diags) = synthesise(source, true);
    assert!(!diags.has_errors(), "{diags:?}");
    let report = bmc(&design, design.top.unwrap(), &BmcOptions::default());
    assert_eq!(report.assert_count, 2);
    assert!(
        matches!(report.outcome, BmcOutcome::Failed { frame: 1, .. }),
        "{report:?}"
    );

    for edge in ["posedge clk", "posedge other"] {
        let source = source.replace("negedge other) assert", &format!("{edge}) assert"));
        let (_, diags) = synthesise(&source, true);
        assert!(
            diags
                .iter()
                .any(|d| d.is_error() && d.code == Some("S0055")),
            "{edge}: {diags:?}"
        );
    }
}

#[test]
fn combinational_assertions_cannot_compare_independent_clock_samples() {
    for source in [
        "module m(input clk, d, output reg p, q);
            always @(posedge clk) p <= d;
            always @(negedge clk) q <= d;
            always_comb assert (p == q);
        endmodule",
        "module ff(input clk, d, output reg q);
            always @(posedge clk) q <= d;
         endmodule
         module m(input a, b, d);
            wire p, q;
            ff u(a, d, p);
            ff v(b, d, q);
            always_comb assert (p == q);
         endmodule",
    ] {
        let (_, diags) = synthesise(source, true);
        assert!(
            diags
                .iter()
                .any(|d| d.is_error() && d.code == Some("S0055")),
            "{source}: {diags:?}"
        );
    }
}
