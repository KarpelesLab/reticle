//! `ip/cpu/rv32i_serial` under software this repository did not
//! generate: the official RISC-V architecture tests and compiled C.
//!
//! The second and third of the three layers; `tests/ip_rv32i_serial.rs`
//! is the first (the instruction-set model). Both run on
//! `tests/rv32i_serial_bench/`, which is `rv32imac`'s bench, so this
//! file is `tests/ip_rv32imac_sw.rs` held to RV32I and repeated for every
//! `CHUNK` the core builds.
//!
//! | Test | What it proves |
//! |------|----------------|
//! | `arch_i` | every test of `rv32i_m/I` of `riscv-arch-test` 2.7.4, run on the core at each `CHUNK`, leaves the signature **the suite ships** for it — produced upstream by the Sail model or Spike, so independent of anything written here; and again at `CHUNK` 2 and 4 with up to three random wait states on both ports, seeded per test and width, the bus contract checked at every clock |
//! | `arch_privilege` | the same for `rv32i_m/privilege`, wait states included: ECALL, EBREAK, and the misaligned jumps, branches, loads and stores, each of which must trap with the right `mcause`, `mepc` and `mtval` (the core built with `CSR = 1`) |
//! | `compiled_c_runs` | four C programs (`tests/rv32imac_bench/c/`), compiled for plain RV32I and run on the core at each `CHUNK` (`divide`, a million instructions, at the default `CHUNK` only), print exactly what the same sources print when built for the host — a third opinion that involves neither the model nor the suite; `kernels` again at each `CHUNK` with up to two random wait states on both ports, and `crc` and `sort` at `CHUNK` 2 and 4 with up to three |
//! | `clocks_per_instruction` (`#[ignore]`) | prints retirements over clocks for each program and `CHUNK`; nothing is asserted about the numbers |
//!
//! The suite is other people's work — its tests say
//! `SPDX-License-Identifier: BSD-3-Clause`, and each release carries
//! `COPYING.BSD`, `COPYING.APACHE` and `COPYING.CC` — and is never
//! committed: `tools/riscv_arch_fetch.sh` puts it in the per-user cache,
//! or `RETICLE_RISCV_ARCH_TEST_OLD` names an unpacked copy. Without it,
//! without a RISC-V toolchain (`tests/rv32i_serial_bench/toolchain.rs`
//! says which are looked for), or without the core, each test prints why
//! and passes, so **a green run may have skipped all of this**: the line
//! each test prints says which it was.
//!
//! What these would and would not catch. An architecture test checks
//! the results an instruction leaves in registers, by storing them; it
//! is blind to anything that does not reach the signature — timing, a
//! spurious write that is later overwritten, most of the privileged
//! state. The suite at this commit has no Zicsr and no interrupt tests
//! for RV32; those rest on the model layer alone. `rv32i_m/Zifencei` is
//! not run, since FENCE.I is not part of what this core promises. The C
//! programs catch what a compiler actually emits and nothing a compiler
//! does not emit; built for RV32I, every multiply and divide in them is a
//! call to a run-time routine made of shifts and adds.
//!
//! The runs with wait states would catch a result that depends on when a
//! memory answers: a fetched word or a loaded one taken on the wrong
//! clock of a stalled transfer, a trap or a pass that starts before its
//! access is done, a request that moves while it waits (the contract is
//! checked at every clock). They are at `CHUNK` 2 and 4 only, to keep the
//! file's time down; a stall fault that shows only at 1 or 8 is left to
//! the smoke tests and the model layer, which wait at every width. With
//! the wait-state draw forced to zero these runs are the zero-wait runs
//! again, so their passing alone does not show they waited: the clock
//! counts the C runs print do (2026-12-10: `crc` at `CHUNK = 4` takes
//! more clocks with waits than without).

#![cfg(all(feature = "verilog", feature = "sim"))]
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "bus fields are the width the bus has; the ratios are printed, not compared"
)]

#[path = "rv32i_serial_bench/mod.rs"]
mod bench;
#[path = "jobs/mod.rs"]
mod jobs;
#[path = "rv32i_serial_bench/toolchain.rs"]
mod toolchain;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use toolchain::{Image, MARCH, OLD, OLD_COMMIT, Tools, run};

/// Words of RAM under an architecture test or a C program: 4 MiB.
const RAM_WORDS: usize = 1 << 20;
/// Clocks an architecture test may take: the longest retires under two
/// hundred thousand instructions, and a serial core at its narrowest
/// takes a few dozen clocks over one.
const ARCH_LIMIT: u64 = 40_000_000;

// ---------------------------------------------------------------------------
// The architecture tests
// ---------------------------------------------------------------------------

/// Where a test's expected signature comes from.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Expected {
    /// The `references/*.reference_output` the release ships.
    Shipped,
    /// `tools/rv32imac_model.py sig` with configuration `""`.
    Model,
}

/// The mark of a test whose shipped signature is for a hart with C: it
/// has a second case, for a hart without C (`check ISA:=regex(^[^C]+$)`),
/// in which the misaligned jump or branch traps, and the release ships
/// one signature only, the first case's. Eight of `rv32i_m/privilege`.
const SHIPPED_FOR_C: &str = "^[^C]+$";

/// Why a test with no signature to compare against was not run.
const NO_MODEL: &str = "no Python to run the model for the expected signature";

/// An assembled test: the image, the signature's bounds, and what the
/// signature must be.
type Built = (Image, u32, u32, Vec<u32>);

/// Assembles one test into an image, with its signature's bounds.
fn assemble(
    tools: &Tools,
    suite: &Path,
    source: &Path,
    scratch: &Path,
) -> Result<(Image, u32, u32), String> {
    let text = fs::read_to_string(source).map_err(|e| format!("{}: {e}", source.display()))?;
    let stem = source.file_stem().expect("a name").to_string_lossy();
    let elf = scratch.join(format!("{stem}.elf"));
    let support = bench::root().join("tests/rv32imac_bench/arch");
    let mut cc = Command::new(&tools.cc);
    cc.args(&tools.base)
        .args([&format!("-march={MARCH}"), "-mabi=ilp32", "-static"])
        .args([
            "-mcmodel=medany",
            "-fvisibility=hidden",
            "-nostdlib",
            "-nostartfiles",
            "-w",
        ])
        .arg("-DXLEN=32");
    for name in toolchain::case_defines(&text) {
        cc.arg(format!("-D{name}=True"));
    }
    cc.arg("-I")
        .arg(&support)
        .arg("-I")
        .arg(suite.join("riscv-test-suite/env"))
        .arg("-T")
        .arg(support.join("link.ld"))
        .arg("-o")
        .arg(&elf)
        .arg(source);
    run(&mut cc)?;
    let image = Image::of(tools, &elf)?;
    let begin = image.symbol("begin_signature")?;
    let end = image.symbol("end_signature")?;
    if image.words.len() >= RAM_WORDS || begin % 4 != 0 || end <= begin {
        return Err(format!(
            "an image of {} words, signature {begin:#x}..{end:#x}",
            image.words.len()
        ));
    }
    Ok((image, begin, end))
}

/// Runs an image to its halt and returns the signature and the count of
/// instructions retired: against memories that answer at once, or with
/// `stalls` set, ones that add up to that many wait states to each
/// request on either port, drawn from `seed`, with the bus contract
/// checked at every clock.
fn signature_of(
    design: &reticle::ir::Design,
    image: &Image,
    (begin, end): (u32, u32),
    stalls: u64,
    seed: u64,
) -> Result<(Vec<u32>, u64), String> {
    let mut bench = bench::new_bench(design, RAM_WORDS, stalls, seed);
    bench.check_contract = stalls != 0;
    bench.load(0, &image.words);
    // A core that never halts is a failure, not a hang.
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        bench.run_quiet(ARCH_LIMIT);
    }));
    if let Err(payload) = outcome {
        // The bench's own assertion (the bus contract, the cycle limit).
        let why = payload
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| payload.downcast_ref::<&str>().copied())
            .unwrap_or("a panic");
        return Err(format!("the test did not reach its halt: {why}"));
    }
    let signature = bench.ram[(begin / 4) as usize..(end / 4) as usize].to_vec();
    Ok((signature, bench.retired))
}

/// The first difference between a signature and the one expected.
fn compare(signature: &[u32], expected: &[u32]) -> Result<(), String> {
    if signature == expected {
        return Ok(());
    }
    if signature.len() != expected.len() {
        return Err(format!(
            "{} words where {} are expected",
            signature.len(),
            expected.len()
        ));
    }
    let at = (0..expected.len())
        .find(|&i| signature[i] != expected[i])
        .expect("they differ");
    let differing = (0..expected.len())
        .filter(|&i| signature[i] != expected[i])
        .count();
    Err(format!(
        "{differing} words differ, the first at {at}: {:08x} where {:08x} is expected",
        signature[at], expected[at]
    ))
}

/// The widths every architecture test is run at again, with up to
/// [`ARCH_STALLS`] wait states on both ports: the default and a narrow
/// one, since how a wait state lands in a pass depends on the width.
const ARCH_WAIT_CHUNKS: [u32; 2] = [2, 4];
/// The most wait states those runs add to a request.
const ARCH_STALLS: u64 = 3;

/// Runs every test of one suite at every width and requires each
/// signature the suite ships; then again at [`ARCH_WAIT_CHUNKS`] with
/// random wait states.
fn arch_suite(name: &str) {
    let Some(sources) = bench::sources() else {
        return;
    };
    let Some(suite) = toolchain::suite(OLD, OLD_COMMIT) else {
        return;
    };
    let Some(tools) = toolchain::tools() else {
        return;
    };
    let dir = suite.join("riscv-test-suite/rv32i_m").join(name);
    let mut tests: Vec<PathBuf> = fs::read_dir(dir.join("src"))
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
        .map(|e| e.expect("an entry").path())
        .filter(|p| p.extension().is_some_and(|x| x == "S"))
        .collect();
    tests.sort();
    assert!(!tests.is_empty(), "{} has no tests", dir.display());

    let scratch = bench::scratch(&format!("serial-arch-{name}"));
    let python = bench::root()
        .join("tools/rv32imac_model.py")
        .is_file()
        .then(bench::python)
        .flatten();
    // Each test assembled once, with what it is expected to leave.
    let built: Vec<(String, Expected, Result<Built, String>)> = jobs::map(&tests, |source| {
        let stem = source
            .file_stem()
            .expect("a name")
            .to_string_lossy()
            .into_owned();
        let text = bench::read_file(source);
        let from = if text.contains(SHIPPED_FOR_C) {
            Expected::Model
        } else {
            Expected::Shipped
        };
        let made = assemble(&tools, &suite, source, &scratch).and_then(|(image, begin, end)| {
            let listing = match from {
                Expected::Shipped => {
                    bench::read_file(&dir.join(format!("references/{stem}.reference_output")))
                }
                Expected::Model => {
                    let Some(py) = python else {
                        return Err(NO_MODEL.to_owned());
                    };
                    run(Command::new(py)
                        .env("PYTHONDONTWRITEBYTECODE", "1")
                        .arg(bench::root().join("tools/rv32imac_model.py"))
                        .arg("sig")
                        .arg(scratch.join(format!("{stem}.bin")))
                        .args(["--begin", &begin.to_string(), "--end", &end.to_string()])
                        .args(["--config", "-"]))
                    .map_err(|e| format!("the model: {e}"))?
                }
            };
            let expected: Vec<u32> = listing
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(|l| u32::from_str_radix(l, 16).expect("a signature word"))
                .collect();
            Ok((image, begin, end, expected))
        });
        (stem, from, made)
    });
    let _ = fs::remove_dir_all(&scratch);
    let from_model: Vec<&str> = built
        .iter()
        .filter(|(_, from, _)| *from == Expected::Model)
        .map(|(stem, _, _)| stem.as_str())
        .collect();
    if !from_model.is_empty() {
        println!(
            "rv32i_m/{name}: expected signatures from tools/rv32imac_model.py (configuration \"\"), \
             NOT independent of the model layer, for {from_model:?}: the suite ships these \
             tests' signatures for a hart with C, where the jump does not trap"
        );
    }
    // Without Python those few are not run, and are counted as neither.
    let unbuilt: Vec<&str> = built
        .iter()
        .filter(|(_, _, made)| matches!(made, Err(why) if why == NO_MODEL))
        .map(|(stem, _, _)| stem.as_str())
        .collect();
    if !unbuilt.is_empty() {
        println!("rv32i_m/{name}: not run without Python for the model: {unbuilt:?}");
    }

    let chunks = bench::chunks(&sources);
    let mut runs = Vec::new();
    for stalls in [0, ARCH_STALLS] {
        for (c, (chunk, _)) in chunks.iter().enumerate() {
            if stalls != 0 && !ARCH_WAIT_CHUNKS.contains(chunk) {
                continue;
            }
            for (t, (_, _, made)) in built.iter().enumerate() {
                if !matches!(made, Err(why) if why == NO_MODEL) {
                    runs.push((c, t, stalls));
                }
            }
        }
    }
    let results = jobs::map(&runs, |&(c, t, stalls)| {
        let (chunk, design) = &chunks[c];
        let (stem, _, made) = &built[t];
        // A seed of its own for each test and width, named on failure.
        let seed = 0xA5C0 + 64 * t as u64 + u64::from(*chunk);
        let outcome = match made {
            Err(why) => Err(why.clone()),
            Ok((image, begin, end, expected)) => {
                signature_of(design, image, (*begin, *end), stalls, seed).and_then(
                    |(signature, retired)| {
                        compare(&signature, expected).map(|()| (retired, expected.len()))
                    },
                )
            }
        };
        outcome.map_err(|why| {
            format!("{stem}, CHUNK = {chunk}, up to {stalls} wait states (seed {seed:#x}): {why}")
        })
    });
    let (mut failed, mut words, mut instructions) = (Vec::new(), 0, 0);
    for result in results {
        match result {
            Ok((retired, n)) => {
                instructions += retired;
                words += n;
            }
            Err(why) => failed.push(why),
        }
    }
    let waited = runs.iter().filter(|(_, _, stalls)| *stalls != 0).count();
    let widths: Vec<u32> = chunks.iter().map(|(c, _)| *c).collect();
    let wait_widths: Vec<u32> = widths
        .iter()
        .copied()
        .filter(|c| ARCH_WAIT_CHUNKS.contains(c))
        .collect();
    let license = ["COPYING.BSD", "COPYING.APACHE", "COPYING.CC"]
        .iter()
        .filter(|f| suite.join(f).is_file())
        .copied()
        .collect::<Vec<_>>()
        .join(", ");
    println!(
        "riscv-arch-test 2.7.4 ({}) rv32i_m/{name}: {} runs of {} tests at CHUNK {widths:?}, \
         {waited} of them with up to {ARCH_STALLS} random wait states at CHUNK \
         {wait_widths:?}, {} pass, {} fail; {words} signature words, {instructions} \
         instructions; expected \
         signatures shipped with the suite but for {} tests; licence files {license}; \
         assembled by {}",
        &OLD_COMMIT[..8],
        runs.len(),
        tests.len(),
        runs.len() - failed.len(),
        failed.len(),
        from_model.len(),
        tools.version,
    );
    assert!(failed.is_empty(), "rv32i_m/{name}:\n{}", failed.join("\n"));
}

#[test]
fn arch_i() {
    arch_suite("I");
}

#[test]
fn arch_privilege() {
    arch_suite("privilege");
}

// ---------------------------------------------------------------------------
// Compiled C
// ---------------------------------------------------------------------------

/// Each program and what it prints: `tests/ip_rv32imac_sw.rs`'s table,
/// which says where the text comes from (the same sources built for the
/// host; `check cbf43926` is also the published check value of CRC-32).
const PROGRAMS: [(&str, &str); 4] = [
    ("crc", "check cbf43926\nblock 8cd8abc9\n"),
    ("sort", "sorted 1e6495e5\n"),
    ("divide", "divide 66b05960\n"),
    (
        "kernels",
        "list 6de0a2b0\nmatrix 1df2f8a5\nstate bb31d7da\nrecord b25df6ff\n",
    ),
];

/// Clocks a C program may take.
const C_LIMIT: u64 = 400_000_000;

/// Compiles one of the C programs for RV32I; a failure panics.
fn compile_c(tools: &Tools, name: &str, scratch: &Path) -> Image {
    let dir = bench::root().join("tests/rv32imac_bench/c");
    let elf = scratch.join(format!("{name}.elf"));
    let mut cc = Command::new(&tools.cc);
    cc.args(&tools.base)
        .args([&format!("-march={MARCH}"), "-mabi=ilp32", "-O2"])
        .args([
            "-Wall",
            "-Wextra",
            "-Werror",
            "-ffreestanding",
            "-nostdlib",
            "-nostartfiles",
        ]);
    if tools.gnu {
        cc.arg("-Wl,--no-warn-rwx-segments");
    }
    cc.arg("-T")
        .arg(dir.join("link.ld"))
        .arg("-o")
        .arg(&elf)
        .arg(dir.join("crt0.S"))
        .arg(dir.join(format!("{name}.c")));
    if tools.gnu {
        cc.arg("-lgcc");
    } else if tools.runtime {
        let builtins =
            toolchain::runtime_file(&tools.cc, &tools.base, &["--rtlib=compiler-rt"], MARCH)
                .expect("found when the tools were");
        cc.arg(builtins);
    } else {
        // No run-time library for RV32: this bench's own.
        cc.arg(bench::root().join("tests/rv32i_serial_bench/c/runtime.c"));
    }
    run(&mut cc).unwrap_or_else(|why| panic!("{name} for {MARCH}: {why}"));
    Image::of(tools, &elf).unwrap_or_else(|e| panic!("{name}: {e}"))
}

/// Whose run-time routines a program was linked with, for the reports.
fn runtime_name(tools: &Tools) -> &'static str {
    if tools.gnu {
        "libgcc"
    } else if tools.runtime {
        "compiler-rt"
    } else {
        "tests/rv32i_serial_bench/c/runtime.c"
    }
}

/// What one run of a program came to.
struct Outcome {
    console: String,
    halt: u32,
    retired: u64,
    cycles: u64,
}

fn run_c(design: &reticle::ir::Design, image: &Image, stalls: u64) -> Outcome {
    let mut bench = bench::new_bench(design, RAM_WORDS, stalls, 3);
    bench.check_contract = stalls != 0;
    bench.load(0, &image.words);
    bench.run_quiet(C_LIMIT);
    Outcome {
        console: String::from_utf8_lossy(&bench.console).into_owned(),
        halt: bench.halted.expect("it halted"),
        retired: bench.retired,
        cycles: bench.cycles,
    }
}

/// The programs this toolchain can build, compiled once.
fn images(tools: &Tools, scratch: &Path) -> Vec<(&'static str, &'static str, Image)> {
    PROGRAMS
        .iter()
        .map(|&(name, expected)| (name, expected, compile_c(tools, name, scratch)))
        .collect()
}

#[test]
fn compiled_c_runs() {
    let Some(sources) = bench::sources() else {
        return;
    };
    let Some(tools) = toolchain::tools() else {
        return;
    };
    println!(
        "compiled by {} for {MARCH}, run-time routines from {}",
        tools.version,
        runtime_name(&tools)
    );
    let scratch = bench::scratch("serial-c");
    let programs = images(&tools, &scratch);
    let _ = fs::remove_dir_all(&scratch);
    let chunks = bench::chunks(&sources);
    // Every program at every width against memories that answer at once,
    // `kernels` again against ones that make it wait, and at the widths
    // the architecture tests wait at, `crc` and `sort` too.
    let mut runs = Vec::new();
    for (c, (chunk, _)) in chunks.iter().enumerate() {
        for (p, (name, _, _)) in programs.iter().enumerate() {
            // `divide` is a million instructions, forty million clocks at
            // CHUNK = 1: it runs at the default width only, and
            // `clocks_per_instruction` runs it at every width.
            if *name == "divide" && *chunk != bench::DEFAULT_CHUNK {
                continue;
            }
            runs.push((c, p, 0));
            if *name == "kernels" {
                runs.push((c, p, 2));
            }
            if (*name == "crc" || *name == "sort") && ARCH_WAIT_CHUNKS.contains(chunk) {
                runs.push((c, p, ARCH_STALLS));
            }
        }
    }
    let results = jobs::map(&runs, |&(c, p, stalls)| {
        let (chunk, design) = &chunks[c];
        let (name, expected, image) = &programs[p];
        let out = run_c(design, image, stalls);
        let at = format!("{name}, CHUNK = {chunk}, up to {stalls} wait states");
        if out.halt != 0 {
            return Err(format!(
                "{at}: returned {:#x} having printed {:?}",
                out.halt, out.console
            ));
        }
        if out.console != *expected {
            return Err(format!(
                "{at}: printed {:?} where {expected:?} is expected",
                out.console
            ));
        }
        Ok(format!(
            "{at}: {} instructions in {} clocks, {:.2} clocks each",
            out.retired,
            out.cycles,
            out.cycles as f64 / out.retired as f64
        ))
    });
    let mut failed = Vec::new();
    for result in results {
        match result {
            Ok(line) => println!("{line}"),
            Err(why) => failed.push(why),
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}

#[test]
#[ignore = "prints clocks per instruction; nothing is asserted about them"]
fn clocks_per_instruction() {
    let Some(sources) = bench::sources() else {
        return;
    };
    let Some(tools) = toolchain::tools() else {
        return;
    };
    let scratch = bench::scratch("serial-cpi");
    let programs = images(&tools, &scratch);
    let _ = fs::remove_dir_all(&scratch);
    println!("compiled by {} for {MARCH}", tools.version);
    println!("clocks / instructions retired, memories that answer in the cycle they are asked");
    println!("program    chunk  instructions        clocks   clocks each");
    for (chunk, design) in bench::chunks(&sources) {
        for (name, expected, image) in &programs {
            let out = run_c(&design, image, 0);
            assert_eq!(out.console, *expected, "{name}");
            println!(
                "{name:<10} {chunk:>5} {:>13} {:>13}   {:.2}",
                out.retired,
                out.cycles,
                out.cycles as f64 / out.retired as f64
            );
        }
    }
}
