//! A common initial X represents two views of the same storage. Check
//! both the default independent treatment and the opt-in relation.

#![cfg(feature = "formal")]

use reticle::formal::{EquivOptions, EquivOutcome, check_equivalent};
use reticle::ir::Design;
use reticle::source::SourceMap;

fn parse(text: &str) -> Design {
    let mut map = SourceMap::new();
    let file = map.add("state.rtl", text).unwrap();
    Design::parse_text(text, file).unwrap()
}

fn compare(a: &str, b: &str, coupled: bool) -> EquivOutcome {
    let design = parse(&format!("module a\n{a}\nend\nmodule b\n{b}\nend\n"));
    let report = check_equivalent(
        &design,
        design.module_by_name("a").unwrap(),
        design.module_by_name("b").unwrap(),
        &EquivOptions {
            couple_initial_x: coupled,
            ..EquivOptions::default()
        },
    );
    assert!(!report.diags.has_errors(), "{:?}", report.diags);
    report.outcome
}

fn different_at_start(a: &str, b: &str, coupled: bool) {
    let outcome = compare(a, b, coupled);
    assert!(
        matches!(outcome, EquivOutcome::Different { frame: 0, .. }),
        "{outcome:?}"
    );
}

fn memory(name: &str, words: &str, address: &str) -> String {
    let depth = words.split_ascii_whitespace().count();
    format!(
        "  net %a u1 wire
  net %y u2 wire
  port a in %a
  port y out %y
  memory @{name} {depth} x u2
    init {words}
  assign %y = @{name}[{address}]"
    )
}

#[test]
fn memory_words_share_only_the_corresponding_initial_bit() {
    let a = memory("mem", "2'b1x 2'b1x", "%a");
    different_at_start(&a, &a, false);
    assert!(matches!(compare(&a, &a, true), EquivOutcome::Equivalent(_)));
    // Distinct words must still be able to hold different values.
    different_at_start(&a, &memory("mem", "2'b1x 2'b1x", "not(%a)"), true);
    different_at_start(&a, &memory("mem", "2'b0x 2'b1x", "%a"), true);
    different_at_start(&a, &memory("mem", "2'b10 2'b1x", "%a"), true);
    different_at_start(&a, &memory("other", "2'b1x 2'b1x", "%a"), true);
    different_at_start(&a, &memory("mem", "2'b1x 2'b1x 2'b1x 2'b1x", "%a"), true);
    let z = memory("mem", "2'b1z 2'b1z", "%a");
    different_at_start(&z, &z, true);
}

#[cfg(feature = "synth")]
fn check_synthesis(body: &str) -> Design {
    use reticle::diag::Diagnostics;
    use reticle::synth::verify::{VerifyOptions, check_synthesis_by_name};
    use reticle::synth::{SynthOptions, run};

    let original = parse(&format!("top t\nmodule t\n{body}\nend\n"));
    let mut optimised = original.clone();
    let mut diags = Diagnostics::new();
    run(&mut optimised, &SynthOptions::default(), &mut diags);
    assert!(!diags.has_errors(), "{diags:?}");
    let mut options = VerifyOptions::default();
    let report = check_synthesis_by_name(&original, &optimised, "t", &options).unwrap();
    assert!(
        report.passed(),
        "{}\n{}",
        report.render(),
        optimised.to_text()
    );
    options.equiv.couple_initial_x = false;
    let report = check_synthesis_by_name(&original, &optimised, "t", &options).unwrap();
    assert!(
        matches!(report.outcome, EquivOutcome::Different { frame: 0, .. }),
        "{}",
        report.render()
    );
    optimised
}

#[cfg(feature = "synth")]
#[test]
fn synthesis_checks_the_same_initial_memory_image() {
    let design = check_synthesis(&memory("mem", "2'b1x 2'b0x", "%a"));
    assert_eq!(design.module(design.top.unwrap()).memories.len(), 1);
}
