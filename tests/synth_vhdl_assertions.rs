//! VHDL reports and assertions have the same simulation representation.
//! Check the source distinction before synthesis and the resulting proofs.

#![cfg(all(feature = "synth", feature = "vhdl", feature = "formal"))]

use reticle::diag::Diagnostics;
use reticle::formal::{BmcOptions, BmcOutcome, bmc};
use reticle::ir::{Design, StmtKind};
use reticle::source::SourceMap;
use reticle::synth::{SynthOptions, run};
use reticle::vhdl::{ElabOptions, Standard, analyze_source, elaborate};

fn lower(body: &str, formal: bool) -> (Option<Design>, Diagnostics, SourceMap) {
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let text = format!(
        "entity m is port (a : in bit; sev : in severity_level); end entity;
         architecture rtl of m is begin {body} end architecture;"
    );
    let id = map.add("m.vhd", text).unwrap();
    let analysis = analyze_source(&mut map, id, Standard::Vhdl2008, &mut diags);
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    let opts = ElabOptions {
        lower_assertions: formal,
        ..ElabOptions::default()
    };
    let design = elaborate(&analysis, &opts, &mut diags);
    (design, diags, map)
}

fn synthesise(body: &str) -> (Design, Diagnostics) {
    let (design, mut diags, map) = lower(body, true);
    let mut design = design.unwrap_or_else(|| panic!("{body}: {}", diags.render(&map)));
    run(
        &mut design,
        &SynthOptions {
            lower_assertions: true,
            ..SynthOptions::default()
        },
        &mut diags,
    );
    assert!(!diags.has_errors(), "{body}: {}", diags.render(&map));
    (design, diags)
}

#[test]
fn concurrent_guarded_and_clocked_assertions_become_properties() {
    for (body, fails) in [
        ("assert false report \"always fails\";", true),
        ("assert true;", false),
        (
            "check_a: assert a = '1' report \"a is low\" severity error;",
            true,
        ),
        ("process(all) begin assert a = '0'; end process;", true),
        ("process(a) begin assert a = '0'; end process;", true),
        ("process(a) begin assert a = a; end process;", false),
        (
            "process(all) begin if a = '1' then assert a = '1'; end if; end process;",
            false,
        ),
        (
            "process(all) begin if a = '1' then assert false; end if; end process;",
            true,
        ),
        (
            "process(a) begin if a'event and a = '0' then assert false; end if; end process;",
            true,
        ),
        (
            "process(a) begin if a'event and a = '1' then assert true; end if; end process;",
            false,
        ),
        (
            "process(all) variable v : boolean;
          begin v := a = '0'; assert v = (a = '0'); end process;",
            false,
        ),
    ] {
        let (design, _) = synthesise(body);
        let proof = bmc(&design, design.top.unwrap(), &BmcOptions::default());
        assert!(proof.diags.is_empty(), "{body}: {:?}", proof.diags);
        assert_eq!(proof.assert_count, 1);
        match proof.outcome {
            BmcOutcome::Failed { frame: 0, .. } => assert!(fails, "{body}"),
            BmcOutcome::Safe { .. } => assert!(!fails, "{body}"),
            other => panic!("{body}: {other:?}"),
        }
    }
}

#[test]
fn standalone_reports_stay_out_of_proofs_even_at_error_severity() {
    let body = "process(all) begin
                  report \"status\";
                  report \"diagnostic\" severity error;
                  assert a = a report \"real assertion\";
                end process;";
    let (ordinary, diags, map) = lower(body, false);
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    let ordinary = ordinary.unwrap();
    assert_eq!(
        ordinary
            .top_module()
            .unwrap()
            .processes
            .values()
            .flat_map(|p| p.body.iter())
            .filter(|s| matches!(s.kind, StmtKind::Assert { .. }))
            .count(),
        3
    );
    let (design, diags) = synthesise(body);
    assert_eq!(diags.iter().filter(|d| d.code == Some("V0715")).count(), 2);
    let proof = bmc(&design, design.top.unwrap(), &BmcOptions::default());
    assert!(proof.diags.is_empty(), "{:?}", proof.diags);
    assert_eq!(proof.assert_count, 1);
    assert!(matches!(proof.outcome, BmcOutcome::Safe { .. }));
}

#[test]
fn unsupported_severities_and_simulation_timing_are_diagnosed() {
    for (body, reason) in [
        ("assert a = '1' severity warning;", "severity"),
        ("assert a = '1' severity failure;", "severity"),
        ("assert a = '1' severity sev;", "severity"),
        ("postponed assert a = '1';", "postponed"),
        (
            "postponed process(all) begin assert a = '1'; end postponed process;",
            "postponed",
        ),
        ("assert a'event;", "timing"),
        (
            "process(sev) begin if a'event and a = '1' then assert false; end if; end process;",
            "sensitivity list",
        ),
        (
            "process(all) begin if a'event then assert true; end if; end process;",
            "timing",
        ),
        (
            "process(all) begin report \"status\" severity sev; end process;",
            "severity",
        ),
    ] {
        let (design, diags, map) = lower(body, true);
        assert!(
            design.is_none()
                && diags.iter().any(|d| d.code == Some("V0701")
                    && d.is_error()
                    && d.message.contains(reason)
                    && !d.labels.is_empty()),
            "{body}: {}",
            diags.render(&map)
        );
    }
}

#[test]
fn a_recognised_clock_edge_remains_a_clocked_assertion() {
    use reticle::ir::{Polarity, ProcessKind};
    let (design, diags, map) = lower(
        "process(a) begin
           if a'event and a = '0' then
             assert false report \"falling edge\";
           end if;
         end process;",
        true,
    );
    let design = design.unwrap_or_else(|| panic!("{}", diags.render(&map)));
    let process = design
        .top_module()
        .unwrap()
        .processes
        .values()
        .next()
        .unwrap();
    assert!(
        matches!(&process.kind, ProcessKind::Sequential { clocks, .. }
        if clocks.len() == 1 && clocks[0].polarity == Polarity::Neg)
    );
    assert_eq!(process.body.len(), 1);
    assert!(matches!(process.body[0].kind, StmtKind::Assert { .. }));
}

#[test]
fn an_inlined_message_must_not_lose_its_own_assertions() {
    let body = "process(all)
           function msg(x: bit) return string is
           begin assert x = '0'; return \"message\"; end function;
         begin
           assert a = '1' report msg(a);
         end process;";
    let (design, diags, map) = lower(body, true);
    assert!(
        design.is_none()
            && diags
                .iter()
                .any(|d| d.code == Some("V0701") && d.message.contains("report message")),
        "{}",
        diags.render(&map)
    );
}
