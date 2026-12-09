//! `ip/cpu/rv64imac` running compiled C, against the host's answer, and
//! the clocks it takes.
//!
//! The four C programs of `tests/rv32imac_bench/c/` (crc, sort, divide,
//! kernels; read, not changed) are compiled at -O2 for RV64IMAC and for
//! RV64IM with the start-up file, linker script and console header of
//! `tests/rv64imac_model/c/`, the ones `tests/rv64imac_model/compiled_c.py`
//! runs on the model, and run on the core on the model's platform
//! (`Bench::model`: RAM at 0, the console at `0x1000_0008`).
//!
//! | Test | What it proves |
//! |------|----------------|
//! | `compiled_c_runs` | each program prints, on the core, exactly what the same source prints compiled for the machine running the test, and halts with 0 — an expected answer that neither the core's author, the model's, nor the architecture suite had a hand in |
//! | `clocks_per_program` (`#[ignore]`) | prints retirements and clocks for each program under each branch predictor, with memories that answer in the clock they are asked; the README's figures. Nothing is asserted about the numbers |
//!
//! What this would catch: a wrong result of anything a compiler emits
//! for RV64 — the `*W` arithmetic, LD/SD, RV64C, calls and a stack — that
//! changes what a program prints, and a core that hangs or traps on it.
//! What it would not: anything of the privileged architecture (the
//! programs run in M mode, Bare, with no interrupt), and a fault whose
//! effect never reaches the printed checksums. The clock counts are
//! printed, never asserted: they are what the README's IPC table is
//! measured with, and a slower core is not a wrong one.
//!
//! Skips cleanly, saying why, without a RISC-V toolchain or a host C
//! compiler.

#![cfg(all(feature = "verilog", feature = "sim"))]
#![allow(
    clippy::cast_precision_loss,
    reason = "the ratios are printed, not compared"
)]

#[path = "rv64imac_bench/mod.rs"]
mod bench;
#[path = "jobs/mod.rs"]
mod jobs;

use std::fs;
use std::path::Path;
use std::process::Command;

use bench::{Build, Tools};

const PROGRAMS: [&str; 4] = ["crc", "sort", "divide", "kernels"];

/// The builds: an ISA string for the compiler, and the core's letters.
const ISAS: [(&str, &str); 2] = [("rv64imac", "mac"), ("rv64im", "m")];

/// No program comes near this many clocks.
const LIMIT: u64 = 20_000_000;

/// The host's C compiler, or `None` with the reason printed.
fn host_cc() -> Option<&'static str> {
    let found = ["cc", "clang", "gcc"].into_iter().find(|cc| {
        Command::new(cc)
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
    });
    if found.is_none() {
        println!("skipping: no host C compiler for the expected output");
    }
    found
}

/// What the program prints compiled for the host.
fn host_output(cc: &str, name: &str, scratch: &Path) -> String {
    let root = bench::root();
    let exe = scratch.join(format!("{name}.host"));
    bench::run(
        Command::new(cc)
            .arg("-O2")
            .arg("-include")
            .arg(root.join("tests/rv64imac_model/c/bench.h"))
            .arg("-o")
            .arg(&exe)
            .arg(root.join(format!("tests/rv32imac_bench/c/{name}.c"))),
    )
    .unwrap_or_else(|e| panic!("{name} for the host: {e}"));
    bench::run(&mut Command::new(&exe)).unwrap_or_else(|e| panic!("{name} on the host: {e}"))
}

/// The program compiled and linked for `march`, as bytes from address 0.
/// The console header is force-included in the C source only, so the
/// start-up file is assembled on its own and the two linked after.
fn compile(tools: &Tools, name: &str, march: &str, scratch: &Path) -> Vec<u8> {
    let root = bench::root();
    let c = root.join("tests/rv64imac_model/c");
    let base = |cc: &mut Command| {
        cc.args(&tools.base)
            .arg(format!("-march={march}_zicsr_zifencei"))
            .args([
                "-mabi=lp64",
                "-O2",
                "-static",
                "-mcmodel=medany",
                "-ffreestanding",
                "-nostdlib",
                "-nostartfiles",
                "-w",
            ]);
    };
    let obj = scratch.join(format!("{name}.{march}.o"));
    let crt = scratch.join(format!("crt0.{name}.{march}.o"));
    let elf = scratch.join(format!("{name}.{march}.elf"));
    let mut cc = Command::new(&tools.cc);
    base(&mut cc);
    cc.arg("-c")
        .arg("-include")
        .arg(c.join("bench.h"))
        .arg("-o")
        .arg(&obj)
        .arg(root.join(format!("tests/rv32imac_bench/c/{name}.c")));
    bench::run(&mut cc).unwrap_or_else(|e| panic!("{name} for {march}: {e}"));
    let mut cc = Command::new(&tools.cc);
    base(&mut cc);
    cc.arg("-c").arg("-o").arg(&crt).arg(c.join("crt0.S"));
    bench::run(&mut cc).unwrap_or_else(|e| panic!("crt0.S for {march}: {e}"));
    let mut cc = Command::new(&tools.cc);
    base(&mut cc);
    cc.arg("-T")
        .arg(c.join("link.ld"))
        .arg("-o")
        .arg(&elf)
        .arg(&crt)
        .arg(&obj);
    bench::run(&mut cc).unwrap_or_else(|e| panic!("{name} for {march}: {e}"));
    bench::Image::of(tools, &elf)
        .unwrap_or_else(|e| panic!("{name} for {march}: {e}"))
        .bytes
}

/// What one run came to.
struct Outcome {
    console: String,
    halt: Option<u64>,
    retired: u64,
    cycles: u64,
}

fn run_on(design: &reticle::ir::Design, image: &[u8], stalls: u64) -> Outcome {
    let mut bench = bench::Bench::model(design, 1 << 17, stalls, 3);
    bench.load_bytes(image);
    let _ = bench.run_quiet(LIMIT);
    Outcome {
        console: String::from_utf8_lossy(&bench.console).into_owned(),
        halt: bench.halted,
        retired: bench.retired,
        cycles: bench.cycles,
    }
}

/// Every program for every ISA: (name, march, letters, image, expected).
fn programs(
    tools: &Tools,
    cc: &str,
    scratch: &Path,
) -> Vec<(String, String, String, Vec<u8>, String)> {
    let mut out = Vec::new();
    for name in PROGRAMS {
        let expected = host_output(cc, name, scratch);
        for (march, letters) in ISAS {
            out.push((
                name.to_owned(),
                march.to_owned(),
                letters.to_owned(),
                compile(tools, name, march, scratch),
                expected.clone(),
            ));
        }
    }
    out
}

#[test]
fn compiled_c_runs() {
    let Some(sources) = bench::sources() else {
        return;
    };
    let Some(tools) = bench::tools() else { return };
    let Some(cc) = host_cc() else { return };
    println!("compiled by {}", tools.version);
    let scratch = bench::scratch("c");
    let all = programs(&tools, cc, &scratch);
    let builds: Vec<Build> = ISAS.iter().map(|(_, l)| Build::new(l)).collect();
    let designs = jobs::map(&builds, |b| b.design(&sources));
    // Each with memories that answer at once, and again with up to two
    // wait states on both ports.
    let runs: Vec<(usize, u64)> = (0..all.len()).flat_map(|i| [(i, 0), (i, 2)]).collect();
    let results = jobs::map(&runs, |&(i, stalls)| {
        let (name, march, letters, image, expected) = &all[i];
        let at = ISAS
            .iter()
            .position(|(_, l)| l == letters)
            .expect("a build");
        let out = run_on(&designs[at], image, stalls);
        if out.halt != Some(0) || out.console != *expected {
            return Err(format!(
                "{name} for {march}, up to {stalls} wait states: halted with {:?} having \
                 printed {:?} where the host printed {expected:?}",
                out.halt, out.console
            ));
        }
        Ok(format!(
            "{name} for {march}, up to {stalls} wait states: the host's output, {} \
             instructions in {} clocks",
            out.retired, out.cycles
        ))
    });
    let _ = fs::remove_dir_all(&scratch);
    let mut failures = Vec::new();
    for result in results {
        match result {
            Ok(line) => println!("{line}"),
            Err(why) => failures.push(why),
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
#[ignore = "prints the README's figures; nothing is asserted about them"]
fn clocks_per_program() {
    let Some(sources) = bench::sources() else {
        return;
    };
    let Some(tools) = bench::tools() else { return };
    let Some(cc) = host_cc() else { return };
    println!("compiled by {}", tools.version);
    let scratch = bench::scratch("clocks");
    let all = programs(&tools, cc, &scratch);
    let builds: Vec<(usize, u32)> = (0..ISAS.len())
        .flat_map(|i| [0, 1, 2].map(|pred| (i, pred)))
        .collect();
    let designs = jobs::map(&builds, |&(i, pred)| {
        Build {
            branch_pred: pred,
            ..Build::new(ISAS[i].1)
        }
        .design(&sources)
    });
    let runs: Vec<(usize, usize)> = (0..builds.len())
        .flat_map(|b| {
            let letters = ISAS[builds[b].0].1;
            all.iter()
                .enumerate()
                .filter(move |(_, p)| p.2 == letters)
                .map(move |(i, _)| (b, i))
        })
        .collect();
    let results = jobs::map(&runs, |&(b, i)| {
        let (name, march, _, image, expected) = &all[i];
        let out = run_on(&designs[b], image, 0);
        assert_eq!(out.console, *expected, "{name} for {march}");
        assert_eq!(out.halt, Some(0), "{name} for {march}");
        out
    });
    let _ = fs::remove_dir_all(&scratch);
    println!("instructions retired and clocks, memories that answer in the clock they are asked");
    println!("program    march      pred   instructions      clocks   per clock");
    for (&(b, i), out) in runs.iter().zip(results) {
        let (name, march, ..) = &all[i];
        println!(
            "{name:<10} {march:<10} {:>4} {:>14} {:>11}   {:.4}",
            builds[b].1,
            out.retired,
            out.cycles,
            out.retired as f64 / out.cycles as f64
        );
    }
}
