//! The instruction-set model `tools/rv64imac_model.py` against Spike
//! (riscv-isa-sim, the RISC-V reference ISA simulator), record for
//! record, through `tools/rv64imac_spike.py`.
//!
//! | Test | What it requires |
//! |---|---|
//! | `the_model_retires_what_spike_retires` | every program of the committed corpus, built again for Spike's platform, and the directed `trig_fires`, run on both to their halt with the same pc, instruction, privilege, register write, load address, store (address, size, data), trap (cause, `xtval`), interrupt (cause, `xepc`) and every CSR Spike logs as written, in the same order; `full_vm_svadu`, `mc_mix`, `full_trig_1`, `full_trig_2` and `trig_fires` by name |
//! | `fresh_programs_agree_with_spike` | the same for 24 fresh programs, every kind, configuration and A/D policy in turn |
//!
//! What these would catch: the model and Spike reading the privileged
//! manual differently where the generated programs go — S mode, `sstatus`,
//! `sie` / `sip`, delegation, which interrupt is taken and to which mode,
//! xRET, Sv39 walks and page faults, the trap-virtualisation bits, MPRV,
//! SUM, MXR, Svade and Svadu, the counters' enables — and every
//! unprivileged result besides. Nine of Spike's choices that the manual
//! leaves open are given to the model for the comparison and listed in
//! `tools/rv64imac_model.md` ("Compared with Spike").
//!
//! Since 2026-12-11 also a Svadu fetch that faults where it should set A
//! (the model and the core both did, `full_vm_svadu`), `menvcfg.PBMTE`
//! (Spike now runs with Svpbmt, as the model and core have it), and
//! triggers firing: an execute, load-address, store-address and
//! store-data match and their `xtval`, through `trig_fires` (each of the
//! four, planted in the model, is caught by it alone).
//!
//! What they would not: an interrupt the model takes that Spike never
//! takes before the program lowers the line again in U mode (the tool
//! counts these, "never taken"), the MEI and SEI lines in U under Sv39
//! (the PLIC is not mapped there), a WFI woken by anything but the timer
//! (Spike's is the only line that can come up while the hart sleeps),
//! `time`, `cycle`, accesses outside RAM, and anything the generator
//! never makes; a trigger in S or U, a chained or non-exact match, a
//! store-data match on a narrower store, `tinfo` and a trigger's reset
//! value (Spike's differ, and both are allowed); and a trigger firing in M
//! with MIE clear, which Spike never does and the model and core do — the
//! debug spec's reentrancy rule is a "should", and the comparison gives
//! the model Spike's answer. Since 2026-12-10 the MEI and SEI lines are
//! raised through Spike's PLIC elsewhere, so the priority between SEI and
//! SSI or STI is compared (a planted swap is caught), and so is WFI that
//! sleeps.
//!
//! Both skip cleanly, saying why, without python3 or without a Spike
//! build (`tools/spike_fetch.sh`, or `RETICLE_SPIKE`); CI has neither.

use std::path::PathBuf;
use std::process::Command;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Runs the comparison tool with `args`, or `None` (with the reason
/// printed) when it cannot run here.
fn compare(args: &[&str]) -> Option<String> {
    if !root().join("tools/rv64imac_spike.py").exists() {
        println!("skipping: tools/rv64imac_spike.py is not in this copy of the crate");
        return None;
    }
    let out = match Command::new("python3")
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .arg(root().join("tools/rv64imac_spike.py"))
        .args(args)
        .output()
    {
        Ok(out) => out,
        Err(_) => {
            println!("skipping: python3 is not installed");
            return None;
        }
    };
    let report = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    print!("{report}");
    match out.status.code() {
        Some(0) => Some(report),
        // Skipped, and the reason is printed: no Spike build.
        Some(2) => None,
        _ => panic!("the model and Spike disagree:\n{report}"),
    }
}

#[test]
fn the_model_retires_what_spike_retires() {
    let Some(report) = compare(&["corpus"]) else {
        return;
    };
    assert!(report.contains("0 programs differ"), "{report}");
    let agreed = report.lines().filter(|l| l.contains(" agree: ")).count();
    assert!(agreed >= 33, "only {agreed} programs compared:\n{report}");
    // The four that disagreed until 2026-12-11 (tools/rv64imac_model.md,
    // "Compared with Spike"), and the directed program that makes a
    // trigger fire, by name: a run that left one out would still count 33
    // if the corpus grew.
    for name in [
        "full_vm_svadu",
        "mc_mix",
        "full_trig_1",
        "full_trig_2",
        "trig_fires",
    ] {
        assert!(
            report
                .lines()
                .any(|l| l.starts_with(name) && l.contains(" agree: ")),
            "{name} was not compared, or did not agree:\n{report}"
        );
    }
}

#[test]
fn fresh_programs_agree_with_spike() {
    let Some(report) = compare(&["fresh", "--count", "24"]) else {
        return;
    };
    assert!(report.contains("0 programs differ"), "{report}");
}
