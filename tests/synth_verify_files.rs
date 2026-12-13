//! Both sides of post-synthesis verification must load the same ROM image.

#![cfg(all(feature = "synth", feature = "formal", feature = "verilog"))]

use std::cell::Cell;
use std::rc::Rc;

use reticle::diag::Diagnostics;
use reticle::ir::Design;
use reticle::ir::memfile::FileProvider;
use reticle::source::SourceMap;
use reticle::synth::{SynthOptions, run};
use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};

fn rom(task: &str) -> Design {
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let id = map
        .add(
            "rom.v",
            format!(
                r#"module rom(input [1:0] a, output [7:0] q);
                       reg [7:0] mem [0:3];
                       initial ${task}("prog.mem", mem);
                       assign q = mem[a];
                   endmodule"#
            ),
        )
        .unwrap();
    let dialect = Dialect::Verilog2005;
    let file = parse_source(&mut map, id, dialect, &mut NoIncludes, &mut diags);
    let design = elaborate(&[&file], &ElabOptions::new(dialect), &mut diags);
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    design.unwrap()
}

/// A provider whose file disappears after synthesis has read it.
struct Once(Cell<Option<String>>);

impl FileProvider for Once {
    fn read_file(&self, path: &str) -> Option<String> {
        assert_eq!(path, "prog.mem");
        self.0.take()
    }
}

#[test]
fn verification_uses_the_image_loaded_during_synthesis() {
    for (task, image) in [
        ("readmemh", "01 02 03 04"),
        ("readmemb", "00000001 00000010 00000011 00000100"),
    ] {
        let mut design = rom(task);
        let mut diags = Diagnostics::new();
        let files = Rc::new(Once(Cell::new(Some(image.into()))));
        let options = SynthOptions {
            verify_equivalence: true,
            files: Some(files.clone()),
            ..SynthOptions::default()
        };
        let stats = run(&mut design, &options, &mut diags);
        assert!(files.0.take().is_none());
        assert_eq!(stats.verification.len(), 1);
        assert!(stats.verification[0].passed(), "{diags:?}");
        assert!(!diags.has_errors(), "{diags:?}");
    }
}

#[test]
fn standalone_checks_require_the_matching_rom_image() {
    use reticle::formal::EquivOutcome;
    use reticle::ir::memfile::MemoryFiles;
    use reticle::synth::verify::{VerifyOptions, check_synthesis, check_synthesis_with_files};

    fn files(image: &str) -> Rc<dyn FileProvider> {
        let mut files = MemoryFiles::new();
        files.insert("prog.mem", image);
        Rc::new(files)
    }

    let original = rom("readmemh");
    let mut design = original.clone();
    let mut diags = Diagnostics::new();
    let options = SynthOptions {
        files: Some(files("01 02 03 04")),
        ..SynthOptions::default()
    };
    run(&mut design, &options, &mut diags);
    assert!(!diags.has_errors(), "{diags:?}");

    let top = design.top.unwrap();
    let verify = VerifyOptions::default();
    let check =
        |provider| check_synthesis_with_files(&original, &design, top, &verify, Some(provider));
    assert!(check(files("01 02 03 04")).passed());
    assert!(matches!(
        check(files("01 02 03 05")).outcome,
        EquivOutcome::Different { .. }
    ));

    for report in [
        check_synthesis(&original, &design, top, &verify),
        check(Rc::new(MemoryFiles::new())),
        check(files("malformed")),
    ] {
        assert!(report.inconclusive(), "{report:?}");
        assert!(
            report
                .diags
                .iter()
                .any(|d| { d.code == Some("S0018") && d.message.contains("prog.mem") }),
            "{report:?}"
        );
    }
}

#[test]
fn a_missing_image_remains_visible_in_the_verification_report() {
    let mut design = rom("readmemh");
    let mut diags = Diagnostics::new();
    let stats = run(
        &mut design,
        &SynthOptions {
            verify_equivalence: true,
            ..SynthOptions::default()
        },
        &mut diags,
    );
    assert!(!diags.has_errors(), "{diags:?}");
    assert!(diags.iter().any(|d| d.code == Some("S0032")));
    let report = &stats.verification[0];
    assert!(report.inconclusive());
    assert!(report.diags.iter().any(|d| d.code == Some("S0018")));
}
