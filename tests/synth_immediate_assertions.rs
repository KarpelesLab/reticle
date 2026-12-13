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
fn unsupported_processes_diagnose_the_assertion_instead_of_dropping_it() {
    for body in [
        "initial assert (a);",
        "always @(posedge a) assert (a);",
        "always @(a) assert (a);",
        "always @* if (a) assert (a);",
        "always @* repeat (2) assert (a);",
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
