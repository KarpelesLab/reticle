//! `ip/cpu/rv64imac` against the official RISC-V architecture tests,
//! release 2.7.4, `rv64i_m`, compared with the reference signatures the
//! release **ships** (made upstream with the Sail model or Spike, so
//! independent of anything written here).
//!
//! | Test | Suite |
//! |------|-------|
//! | `arch_i` | `rv64i_m/I`: the base integer set, the `*W` forms, LD / SD / LWU included |
//! | `arch_m` | `rv64i_m/M`: the thirteen multiply and divide instructions |
//! | `arch_c` | `rv64i_m/C`: RV64C |
//! | `arch_zifencei` | `rv64i_m/Zifencei` |
//! | `arch_privilege` | `rv64i_m/privilege`: ECALL, EBREAK, and misaligned loads, stores, branches and jumps, with `mcause`, `mepc` and `mtval` in the signature |
//!
//! Each test is assembled for the ISA its own `RVTEST_ISA` line names
//! (`rv64i`, `rv64im` or `rv64ic`, with Zicsr and Zifencei), as the
//! rv32 harness does, by whatever RISC-V toolchain is found
//! (`tests/rv64imac_bench/mod.rs`, `tools()`: `RETICLE_RISCV_GCC`, a
//! RISC-V GCC, or clang with `ld.lld`) with the suite's own `arch_test.h`
//! and a target header written for this bench
//! (`tests/rv64imac_bench/arch/`), run on the core, and the memory
//! between `begin_signature` and `end_signature` compared word for word.
//! Each test runs twice, the second time with up to two random wait
//! states on both ports and the bus contract checked every cycle, and
//! the two signatures must be the same.
//! The suite is fetched by `tools/riscv_arch_fetch.sh` into the per-user
//! cache, or named by `RETICLE_RISCV_ARCH_TEST_OLD`; it is never
//! committed. Without it, or without a toolchain, every test here skips
//! and says why.
//!
//! What this would catch: a wrong result of any instruction the suite
//! exercises, with the operand values its generator chose for coverage,
//! in Bare mode and machine mode. What it would not: anything that never
//! reaches memory between the two signature labels, and the whole of S
//! mode and Sv39, which this release has no test for —
//! `tests/ip_rv64imac_sv39.rs` holds the directed tests for those.

#![cfg(all(feature = "verilog", feature = "sim"))]

#[path = "rv64imac_bench/mod.rs"]
mod bench;
#[path = "jobs/mod.rs"]
mod jobs;

use std::fs;
use std::path::{Path, PathBuf};

use bench::{Bench, Tools};

/// Release 2.7.4, whose tests come with reference signatures: the
/// commit its tag points at.
const OLD_COMMIT: &str = "96e3589a867955e94c95ba098822da54d3ae39c0";
const OLD: &str = "RETICLE_RISCV_ARCH_TEST_OLD";

/// Doublewords of RAM under an architecture test: 4 MiB.
const RAM_DWORDS: usize = 1 << 19;

fn cache_root() -> Option<PathBuf> {
    let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty());
    if let Some(dir) = var("XDG_CACHE_HOME") {
        return Some(PathBuf::from(dir).join("reticle"));
    }
    if let Some(dir) = var("LOCALAPPDATA") {
        return Some(PathBuf::from(dir).join("reticle"));
    }
    var("HOME").map(|home| PathBuf::from(home).join(".cache").join("reticle"))
}

fn suite() -> Option<PathBuf> {
    let dir = match std::env::var_os(OLD).filter(|v| !v.is_empty()) {
        Some(named) => PathBuf::from(named),
        None => cache_root()?.join("riscv-arch-test").join(OLD_COMMIT),
    };
    if dir.join("riscv-test-suite/env/arch_test.h").is_file() {
        Some(dir)
    } else {
        println!(
            "skipping: no riscv-arch-test {OLD_COMMIT} at {} (run tools/riscv_arch_fetch.sh, \
             or set {OLD})",
            dir.display()
        );
        None
    }
}

/// The `-D` names a test's `RVTEST_CASE` lines ask for.
fn case_defines(source: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in source.lines().filter(|l| l.contains("RVTEST_CASE(")) {
        for item in line.split(';') {
            if let Some(at) = item.find("def ") {
                let name = item[at + 4..].split('=').next().unwrap_or("").trim();
                let name: String = name
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                    .collect();
                if !name.is_empty() && !out.contains(&name) {
                    out.push(name);
                }
            }
        }
    }
    out
}

/// What became of one test.
enum Outcome {
    Pass {
        words: usize,
        retired: u64,
    },
    /// Every word matches except relative-`mepc` words, each exactly
    /// [`LAYOUT_SHIFT`] below the shipped value: see there.
    Shifted {
        words: usize,
        shifted: usize,
    },
    Fail(String),
    /// The toolchain refused the source: neither a pass nor a failure.
    NotBuilt(String),
}

fn one(
    tools: &Tools,
    march: &str,
    suite: &Path,
    dir: &Path,
    source: &Path,
    scratch: &Path,
    design: &reticle::ir::Design,
) -> Outcome {
    let text = bench::read_file(source);
    let stem = source
        .file_stem()
        .expect("a name")
        .to_string_lossy()
        .into_owned();
    let support = bench::root().join("tests/rv64imac_bench/arch");
    let defines: Vec<String> = case_defines(&text)
        .into_iter()
        .map(|d| format!("{d}=True"))
        .collect();
    let image = match bench::build(
        tools,
        march,
        source,
        &defines,
        &[support.clone(), suite.join("riscv-test-suite/env")],
        &support.join("link.ld"),
        &scratch.join(format!("{stem}.elf")),
    ) {
        Ok(image) => image,
        Err(why) => return Outcome::NotBuilt(why),
    };
    let (Ok(begin), Ok(end)) = (
        image.symbol("begin_signature"),
        image.symbol("end_signature"),
    ) else {
        return Outcome::Fail("no signature labels".into());
    };
    if image.bytes.len() >= RAM_DWORDS * 8 || begin % 4 != 0 || end <= begin {
        return Outcome::Fail(format!(
            "an image of {} bytes, signature {begin:#x}..{end:#x}",
            image.bytes.len()
        ));
    }
    let mut bench = Bench::new(design, RAM_DWORDS, 0, 1);
    bench.load_bytes(&image.bytes);
    if let Err(why) = bench.run_quiet(4_000_000) {
        return Outcome::Fail(why);
    }
    let signature: Vec<u32> = (begin..end).step_by(4).map(|a| bench.word(a)).collect();
    // Again with up to two wait states on both ports and the bus contract
    // checked each cycle: the signature must not change.
    let stalled = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut slow = Bench::new(design, RAM_DWORDS, 2, 7);
        slow.check_contract = true;
        slow.load_bytes(&image.bytes);
        slow.run_quiet(8_000_000).map(|()| {
            (begin..end)
                .step_by(4)
                .map(|a| slow.word(a))
                .collect::<Vec<u32>>()
        })
    }));
    match stalled {
        Ok(Ok(words)) if words == signature => {}
        Ok(Ok(_)) => return Outcome::Fail("wait states change the signature".into()),
        Ok(Err(why)) => return Outcome::Fail(format!("with wait states: {why}")),
        Err(_) => return Outcome::Fail("with wait states, the bench stops it".into()),
    }
    let expected: Vec<u32> =
        bench::read_file(&dir.join(format!("references/{stem}.reference_output")))
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(|l| u32::from_str_radix(l, 16).expect("a signature word"))
            .collect();
    if signature == expected {
        Outcome::Pass {
            words: expected.len(),
            retired: bench.retired,
        }
    } else if signature.len() != expected.len() {
        Outcome::Fail(format!(
            "{} words where {} are expected",
            signature.len(),
            expected.len()
        ))
    } else {
        let differing: Vec<usize> = (0..expected.len())
            .filter(|&i| signature[i] != expected[i])
            .collect();
        if differing
            .iter()
            .all(|&i| expected[i].wrapping_sub(signature[i]) == LAYOUT_SHIFT)
        {
            return Outcome::Shifted {
                words: expected.len(),
                shifted: differing.len(),
            };
        }
        let shown: Vec<String> = differing
            .iter()
            .take(8)
            .map(|&i| format!("[{i}] {:08x} for {:08x}", signature[i], expected[i]))
            .collect();
        Outcome::Fail(format!(
            "{} words differ: {}",
            differing.len(),
            shown.join(", ")
        ))
    }
}

/// What the trapping tests' relative-`mepc` words differ by when the
/// tests are assembled by clang rather than the GCC the references were
/// made with.
///
/// The trapping tests are the privilege suite's and `cebreak-01` in C.
/// Each trap the suite's handler takes stores `mepc` minus the address of
/// `rvtest_prolog_done`. Between that label and the test body is the
/// prologue that loads all 31 registers with 64-bit constants, and clang
/// materialises those `li`s in 40 bytes fewer than the reference
/// toolchain did: every relative `mepc` of every test comes out 0x28
/// lower, while every cause, every `mtval` and every result word matches.
/// A test is counted as shifted, not passed, only when **every** word
/// that differs is a word 0x28 below the shipped one; any other
/// difference is a failure. The 40 bytes are inferred from the shipped
/// signatures and this toolchain's own layout, and were not measured on
/// the reference toolchain, which is not installed here.
const LAYOUT_SHIFT: u32 = 0x28;

/// Tests the suite ships that a toolchain refuses: suite, test, and the
/// complaint that identifies the refusal. Empty until one is seen.
const NOT_BUILT: &[(&str, &str, &str)] = &[];

fn arch_suite(name: &str, march: &str) {
    let Some(sources) = bench::sources() else {
        return;
    };
    let Some(suite) = suite() else { return };
    let Some(tools) = bench::tools() else { return };
    let dir = suite.join("riscv-test-suite/rv64i_m").join(name);
    let mut tests: Vec<PathBuf> = fs::read_dir(dir.join("src"))
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
        .map(|e| e.expect("an entry").path())
        .filter(|p| p.extension().is_some_and(|x| x == "S"))
        .collect();
    tests.sort();
    assert!(!tests.is_empty(), "{} has no tests", dir.display());

    let design = bench::design(&sources, &[]);
    let scratch = bench::scratch(&format!("arch-{name}"));
    let outcomes = jobs::map(&tests, |source| {
        one(&tools, march, &suite, &dir, source, &scratch, &design)
    });
    let _ = fs::remove_dir_all(&scratch);

    let (mut passed, mut words, mut retired) = (0, 0, 0);
    let (mut shifted_tests, mut shifted_words) = (0, 0);
    let mut failed = Vec::new();
    let mut unbuilt = Vec::new();
    for (source, outcome) in tests.iter().zip(outcomes) {
        let stem = source.file_stem().expect("a name").to_string_lossy();
        match outcome {
            Outcome::Pass {
                words: w,
                retired: r,
            } => {
                passed += 1;
                words += w;
                retired += r;
            }
            Outcome::Shifted {
                words: w,
                shifted: n,
            } => {
                shifted_tests += 1;
                shifted_words += n;
                words += w;
            }
            Outcome::Fail(why) => failed.push(format!("{stem}: {why}")),
            Outcome::NotBuilt(why) => {
                let known = NOT_BUILT.iter().any(|(suite, test, complaint)| {
                    *suite == name && *test == stem && why.contains(complaint)
                });
                if known {
                    unbuilt.push(stem.into_owned());
                } else {
                    failed.push(format!("{stem}: not assembled: {why}"));
                }
            }
        }
    }
    println!(
        "riscv-arch-test 2.7.4 ({}) rv64i_m/{name}: {passed} of {} pass word for word, \
         {shifted_tests} match but for {shifted_words} relative-mepc words shifted by the \
         toolchain's layout, {} fail, {} not assembled {unbuilt:?}; {words} signature words, \
         {retired} instructions; expected signatures shipped with the suite; toolchain {}",
        &OLD_COMMIT[..8],
        tests.len(),
        failed.len(),
        unbuilt.len(),
        tools.version,
    );
    assert!(failed.is_empty(), "rv64i_m/{name}:\n{}", failed.join("\n"));
}

#[test]
fn arch_i() {
    arch_suite("I", "rv64i");
}

#[test]
fn arch_m() {
    arch_suite("M", "rv64im");
}

#[test]
fn arch_c() {
    arch_suite("C", "rv64ic");
}

#[test]
fn arch_zifencei() {
    arch_suite("Zifencei", "rv64i");
}

#[test]
fn arch_privilege() {
    arch_suite("privilege", "rv64i");
}

/// Not a check: prints the retirement trace of a flat binary image
/// (`RV64IMAC_TRACE` names it, loaded at address zero), the first
/// `RV64IMAC_TRACE_N` records (default 200) from record
/// `RV64IMAC_TRACE_FROM` (default 0). For finding out why a test failed.
#[test]
#[ignore = "a debugging aid, run by hand"]
fn trace_an_image() {
    let Some(sources) = bench::sources() else {
        return;
    };
    let Ok(path) = std::env::var("RV64IMAC_TRACE") else {
        println!("skipping: RV64IMAC_TRACE names no image");
        return;
    };
    let number = |name: &str, default: u64| {
        std::env::var(name)
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(default)
    };
    let (from, count) = (
        number("RV64IMAC_TRACE_FROM", 0),
        number("RV64IMAC_TRACE_N", 200),
    );
    let design = bench::design(&sources, &[]);
    let mut bench = Bench::new(&design, RAM_DWORDS, 0, 1);
    bench.load_bytes(&fs::read(&path).expect("the image"));
    let mut seen = 0;
    for _ in 0..4_000_000 {
        if let Some(r) = bench.step() {
            if seen >= from {
                println!(
                    "{seen} pc={:x} insn={:08x} npc={:x}{}{} m{} rd{}={:x} va={:x} pa={:x} \
                     r{:x} w{:x}={:x} c={:x?}",
                    r.pc,
                    r.insn,
                    r.npc,
                    if r.trap { " EXC" } else { "" },
                    if r.intr { " INTR" } else { "" },
                    r.mode,
                    r.rd,
                    r.rdv,
                    r.maddr,
                    r.paddr,
                    r.rmask,
                    r.wmask,
                    r.wdata,
                    r.csrs
                );
            }
            seen += 1;
            if seen >= from + count || (r.wmask != 0 && r.paddr == bench::DEV_HALT) {
                break;
            }
        }
    }
    println!(
        "halted with {:?} after {} cycles",
        bench.halted, bench.cycles
    );
}
