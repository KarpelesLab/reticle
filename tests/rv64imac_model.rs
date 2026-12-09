//! The instruction-set model of a Linux-capable RV64IMAC hart,
//! `tools/rv64imac_model.py`, and the programs `tools/rv64imac_gen.py`
//! makes for it, held to what can be checked without the RTL core it is
//! the oracle for.
//!
//! | Test | What it requires |
//! |---|---|
//! | `the_sv39_worked_cases_hold` | the model translates 25 page-table cases as they were worked by hand from the privileged manual's translation algorithm: 4 KiB pages, mega- and gigapages, misaligned superpages, non-canonical addresses, invalid and reserved PTEs, U and SUM, MXR, A and D under both policies, MPRV |
//! | `the_model_passes_the_architecture_tests` | riscv-arch-test 2.7.4 `rv64i_m` I, M, C, Zifencei and privilege, assembled here, run on the model, leave the signature **the suite ships** (made upstream by Sail or Spike), word for word — except the trap records' code offsets, which depend on the assembler and are checked against the binary instead (`tests/rv64imac_model/arch.py` says how) |
//! | `the_model_prints_what_the_host_prints` | the four C programs of `tests/rv32imac_bench/c/`, compiled at -O2 for RV64IMAC and for RV64IM and run on the model, print exactly what the same sources print compiled for the host: an answer that comes from neither the model nor the suite |
//! | `the_committed_corpus_is_what_the_model_writes` | the programs and traces in `testdata/ip/rv64imac_model/` are byte for byte what the generator and the model write today, so the oracle cannot change under the core compared with it |
//! | `generated_programs_run_to_their_halt` | 48 fresh programs, across every kind, configuration and A/D policy, each run by the model to its halt: a program that hangs is a generator fault |
//!
//! What these would catch: a model that computes something other than
//! what the shipped signatures say (layer 2 of `tools/rv64imac_model.md`),
//! a translation that disagrees with the hand-worked cases, and a model
//! or generator changed without the corpus being rewritten.
//!
//! What they would not: most of the privileged architecture. The suite
//! of 2.7.4 has nothing about S mode, delegation, interrupts, Sv39 or
//! the CSRs themselves, and the worked cases are the same person's
//! reading of the manual as the model. `tools/rv64imac_model.md` lists
//! what rests on reading alone.
//!
//! Everything skips cleanly, saying why, without python3, without a
//! fetched riscv-arch-test (`tools/riscv_arch_fetch.sh`), or without a
//! RISC-V compiler (`riscv64-elf-gcc`, or clang with `ld.lld`), or for
//! the compiled C without a host compiler.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// `python3`, or `None` with the reason printed.
fn python() -> Option<&'static str> {
    if !root().join("tools/rv64imac_model.py").exists() {
        println!("skipping: tools/rv64imac_model.py is not in this copy of the crate");
        return None;
    }
    match Command::new("python3").arg("--version").output() {
        Ok(o) if o.status.success() => Some("python3"),
        _ => {
            println!("skipping: python3 is not installed");
            None
        }
    }
}

/// Runs a Python script of this repository with `args`.
fn script(py: &str, path: &str, args: &[&str]) -> Output {
    Command::new(py)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .arg(root().join(path))
        .args(args)
        .output()
        .unwrap_or_else(|e| panic!("run {path}: {e}"))
}

fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

#[test]
fn the_sv39_worked_cases_hold() {
    let Some(py) = python() else { return };
    let out = script(py, "tools/rv64imac_model.py", &["selftest"]);
    let report = text(&out);
    print!("{report}");
    assert!(out.status.success(), "{report}");
    assert!(
        report.contains("0 failed") && report.lines().filter(|l| l.starts_with("ok")).count() >= 25,
        "{report}"
    );
}

#[test]
fn the_model_passes_the_architecture_tests() {
    let Some(py) = python() else { return };
    let out = script(py, "tests/rv64imac_model/arch.py", &[]);
    let report = text(&out);
    print!("{report}");
    match out.status.code() {
        Some(0) => {
            // Every suite reported, none of them empty.
            for suite in ["I", "M", "C", "Zifencei", "privilege"] {
                assert!(
                    report.contains(&format!("rv64i_m/{suite} ")),
                    "no result for {suite}:\n{report}"
                );
            }
        }
        // Skipped: no suite or no compiler, and the reason is printed.
        Some(2) => {}
        _ => panic!("the architecture tests fail on the model:\n{report}"),
    }
}

#[test]
fn the_model_prints_what_the_host_prints() {
    let Some(py) = python() else { return };
    let out = script(py, "tests/rv64imac_model/compiled_c.py", &[]);
    let report = text(&out);
    print!("{report}");
    match out.status.code() {
        Some(0) => assert!(report.contains("8 of 8 agree"), "{report}"),
        // Skipped: no RISC-V or no host compiler, and the reason is printed.
        Some(2) => {}
        _ => panic!("compiled C differs on the model:\n{report}"),
    }
}

#[test]
fn the_committed_corpus_is_what_the_model_writes() {
    let Some(py) = python() else { return };
    let scratch =
        std::env::temp_dir().join(format!("reticle-rv64model-corpus-{}", std::process::id()));
    fs::create_dir_all(&scratch).expect("a scratch directory");
    let out = script(
        py,
        "tools/rv64imac_model.py",
        &["corpus", scratch.to_str().expect("a UTF-8 path")],
    );
    assert!(out.status.success(), "{}", text(&out));
    let corpus = root().join("testdata/ip/rv64imac_model");
    let mut stale = Vec::new();
    let mut seen = 0;
    for entry in fs::read_dir(&scratch).expect("the scratch directory") {
        let made = entry.expect("an entry").path();
        let name = made.file_name().expect("a name").to_owned();
        seen += 1;
        if fs::read(&made).ok() != fs::read(corpus.join(&name)).ok() {
            stale.push(name.to_string_lossy().into_owned());
        }
    }
    let committed = fs::read_dir(&corpus).expect("the corpus").count();
    let _ = fs::remove_dir_all(&scratch);
    assert!(
        stale.is_empty(),
        "stale in testdata/ip/rv64imac_model (run `python3 tools/rv64imac_model.py corpus \
         testdata/ip/rv64imac_model`): {stale:?}"
    );
    assert!(seen >= 20, "only {seen} files written");
    assert_eq!(
        seen, committed,
        "a file in the corpus the model does not write"
    );
}

#[test]
fn generated_programs_run_to_their_halt() {
    let Some(py) = python() else { return };
    let out = script(py, "tools/rv64imac_model.py", &["soak", "--count", "48"]);
    let report = text(&out);
    print!("{report}");
    assert!(out.status.success(), "{report}");
    assert!(report.contains("48 programs"), "{report}");
}
