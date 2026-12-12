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
    /// Every word matches except code offsets in the trap records, each
    /// of which was checked against this binary instead: see
    /// [`code_offsets_check`].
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
        match code_offsets_check(&image, begin, &signature, &differing) {
            Ok(()) => {
                return Outcome::Shifted {
                    words: expected.len(),
                    shifted: differing.len(),
                };
            }
            Err(Some(why)) => return Outcome::Fail(why),
            Err(None) => {}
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

/// Whether every word of the signature that differs from the shipped
/// one is a code offset that this binary explains; `Err(None)` when a
/// word that is not a code offset differs (an ordinary failure), and
/// `Err(Some(why))` when a code offset does not hold up.
///
/// The suite's trap handler stores, for each trap, four doublewords at
/// `mtrap_sigptr`: the vector taken, `mcause`, `mepc` minus the address
/// of `rvtest_prolog_done`, and `mtval` (minus the same label when the
/// cause makes it a code address: 0, 1, 3, 12). Those two are code
/// offsets: they depend on how the assembler expanded every `li` and `la`
/// between the label and the trap, and clang does not expand a 64-bit
/// `li` the way the toolchain the references were made with did. So such
/// a word may differ from the shipped one, and is then checked against
/// *this* binary: the instruction at the label plus the offset must be
/// one that raises the recorded `mcause` (a load for 4, a store or AMO
/// for 6, EBREAK or C.EBREAK for 3, a jump or branch for 0, ECALL for 8,
/// 9 and 11), and a breakpoint's `mtval` must equal its `mepc`.
///
/// This is `tests/rv64imac_model/arch.py`'s rule, which the model's
/// harness applied from the start. This harness used to accept a word
/// when it was exactly 0x28 below the shipped one — the 40 bytes clang
/// saves in the register prologue — which is weaker in two ways: it
/// checks that the trap was taken at the instruction the reference
/// toolchain's layout puts 0x28 further on, which is an inference about a
/// toolchain that was never run here, rather than at an instruction that
/// can raise the cause in the binary that ran; and it would fail
/// outright under a toolchain whose layout differs by another amount.
/// Both harnesses now use this one.
fn code_offsets_check(
    image: &bench::Image,
    begin: u64,
    signature: &[u32],
    differing: &[usize],
) -> Result<(), Option<String>> {
    if differing.is_empty() {
        return Ok(());
    }
    let (Ok(tsig), Ok(prolog)) = (
        image.symbol("mtrap_sigptr"),
        image.symbol("rvtest_prolog_done"),
    ) else {
        return Err(None);
    };
    let Some(first) = tsig.checked_sub(begin).map(|b| (b / 4) as usize) else {
        return Err(None);
    };
    // Which signature words are code offsets: (is mtval, record, cause).
    let mut layout = std::collections::BTreeMap::new();
    let mut rec = first;
    // Filled with 0xdeadbeef until a trap writes a record of four
    // doublewords; a record may run past the end of the signature.
    while rec < (first + 128).min(signature.len().saturating_sub(5)) {
        let end = (rec + 8).min(signature.len());
        if signature[rec..end].iter().all(|&w| w == 0xDEAD_BEEF) {
            break;
        }
        let cause = u64::from(signature[rec + 2]) | u64::from(signature[rec + 3]) << 32;
        layout.insert(rec + 4, (false, rec, cause));
        layout.insert(rec + 5, (false, rec, cause));
        if matches!(cause, 0 | 1 | 3 | 12) {
            layout.insert(rec + 6, (true, rec, cause));
            layout.insert(rec + 7, (true, rec, cause));
        }
        rec += 8;
    }
    for &i in differing {
        let Some(&(is_tval, rec, cause)) = layout.get(&i) else {
            return Err(None);
        };
        let rel = u64::from(signature[rec + 4]) | u64::from(signature[rec + 5]) << 32;
        let at = prolog.wrapping_add(rel);
        if !raises(&image.bytes, at, cause) {
            return Err(Some(format!(
                "trap record at word {rec}: mepc {at:#x} is not an instruction raising cause \
                 {cause}"
            )));
        }
        if is_tval && cause == 3 && signature[i] != signature[i - 2] {
            return Err(Some(format!(
                "trap record at word {rec}: a breakpoint's mtval is not its mepc"
            )));
        }
    }
    Ok(())
}

/// Whether the instruction at `addr` in the image is one that can raise
/// exception `cause`.
fn raises(image: &[u8], addr: u64, cause: u64) -> bool {
    let Ok(at) = usize::try_from(addr) else {
        return false;
    };
    let Some(half) = image.get(at..at + 2) else {
        return false;
    };
    let half = u16::from_le_bytes([half[0], half[1]]);
    if half & 3 != 3 {
        let (quadrant, funct3) = (half & 3, half >> 13);
        return match cause {
            3 => half == 0x9002,
            4 => matches!((quadrant, funct3), (0, 2 | 3) | (2, 2 | 3)),
            6 => matches!((quadrant, funct3), (0, 6 | 7) | (2, 6 | 7)),
            0 => matches!((quadrant, funct3), (1, 5..=7) | (2, 4)),
            _ => false,
        };
    }
    let Some(word) = image.get(at..at + 4) else {
        return false;
    };
    let word = u32::from_le_bytes([word[0], word[1], word[2], word[3]]);
    let opcode = word & 0x7F;
    match cause {
        3 => word == 0x0010_0073,
        8 | 9 | 11 => word == 0x0000_0073,
        4 => opcode == 0x03 || (opcode == 0x2F && word >> 27 == 2),
        6 => opcode == 0x23 || opcode == 0x2F,
        0 => matches!(opcode, 0x63 | 0x6F | 0x67),
        _ => false,
    }
}

/// Tests the suite ships that a toolchain refuses: suite, test, and the
/// complaint that identifies the refusal. GNU as will not take `la x0`
/// (`jalr-01`, line 158), which LLVM's assembler does; the rv32 harness
/// and the model's harness meet the same refusal.
const NOT_BUILT: &[(&str, &str, &str)] = &[("I", "jalr-01", "illegal operands `la x0,")];

fn arch_suite(name: &str, march: &str) {
    let Some(sources) = bench::sources() else {
        return;
    };
    if let Some(failed) = run_suite(&sources, &[], "", name, march) {
        assert!(failed.is_empty(), "rv64i_m/{name}:\n{}", failed.join("\n"));
    }
}

/// Builds `sources` with `params` and runs the `name` suite, printing its
/// one-line summary (tagged with `tag`), and returns the failing tests, or
/// `None` when the suite or a toolchain is absent (the caller then skips).
/// It does not assert, so a caller can expect either outcome — a cached build
/// must pass, a deliberately broken one must fail.
fn run_suite(
    sources: &[(String, String)],
    params: &[(&str, String)],
    tag: &str,
    name: &str,
    march: &str,
) -> Option<Vec<String>> {
    let suite = suite()?;
    let tools = bench::tools()?;
    let dir = suite.join("riscv-test-suite/rv64i_m").join(name);
    let mut tests: Vec<PathBuf> = fs::read_dir(dir.join("src"))
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
        .map(|e| e.expect("an entry").path())
        .filter(|p| p.extension().is_some_and(|x| x == "S"))
        .collect();
    tests.sort();
    assert!(!tests.is_empty(), "{} has no tests", dir.display());

    let design = bench::design(sources, params);
    let scratch = bench::scratch(&format!("arch-{tag}{name}"));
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
        "riscv-arch-test 2.7.4 ({}) rv64i_m/{name}{}: {passed} of {} pass word for word, \
         {shifted_tests} match but for {shifted_words} code-offset words checked against \
         the binary instead, {} fail, {} not assembled {unbuilt:?}; {words} signature words, \
         {retired} instructions; expected signatures shipped with the suite; toolchain {}",
        &OLD_COMMIT[..8],
        if tag.is_empty() {
            String::new()
        } else {
            format!(" [{}]", tag.trim_end_matches('-'))
        },
        tests.len(),
        failed.len(),
        unbuilt.len(),
        tools.version,
    );
    Some(failed)
}

/// The parameters of a cached build on the architecture-test bench: both
/// caches on, and the device window at `0xF000_0000` where `Bench::new`
/// puts the halt and console registers, so a store to them bypasses the
/// D-cache (not that these tests read a device back — they only write halt).
fn cached_params() -> Vec<(&'static str, String)> {
    vec![
        ("ICACHE", "1".to_owned()),
        ("DCACHE", "1".to_owned()),
        ("DEV_BASE", format!("64'h{:016x}", bench::DEV_HALT)),
    ]
}

/// The whole base-integer suite on a cached core: the caches are
/// transparent, so every signature must still match the shipped one.
#[test]
fn arch_i_cached() {
    let Some(sources) = bench::sources() else {
        return;
    };
    if let Some(failed) = run_suite(&sources, &cached_params(), "cache-", "I", "rv64i") {
        assert!(
            failed.is_empty(),
            "rv64i_m/I cached:\n{}",
            failed.join("\n")
        );
    }
}

/// Zifencei on a cached core. This is the I-cache's integration check:
/// `fence_i` modifies instructions in memory and FENCE.I must drop the
/// stale lines so the new code runs; the shipped signature is the
/// independent reference. `a_cache_that_never_invalidates_fails_zifencei`
/// proves this is not vacuous.
#[test]
fn arch_zifencei_cached() {
    let Some(sources) = bench::sources() else {
        return;
    };
    if let Some(failed) = run_suite(&sources, &cached_params(), "cache-", "Zifencei", "rv64i") {
        assert!(
            failed.is_empty(),
            "rv64i_m/Zifencei cached:\n{}",
            failed.join("\n")
        );
    }
}

/// A planted-fault check that the cached Zifencei pass means something: with
/// the I-cache's `inval` tied off (FENCE.I invalidates nothing), the
/// self-modifying `fence_i` test must fetch stale instructions and fail the
/// shipped signature. If this ever passes, the cached Zifencei test is not
/// actually exercising I-cache invalidation.
#[test]
fn a_cache_that_never_invalidates_fails_zifencei() {
    let Some(mut sources) = bench::sources() else {
        return;
    };
    // Break the I-cache's invalidation in the core's splice.
    let core = sources
        .iter_mut()
        .find(|(name, _)| name.ends_with("rv64imac.v"))
        .expect("the core source");
    let broken = core
        .1
        .replace(".inval      (ic_inval),", ".inval      (1'b0),");
    assert_ne!(
        broken, core.1,
        "the I-cache inval wiring was not found to break"
    );
    core.1 = broken;

    match run_suite(&sources, &cached_params(), "noinval-", "Zifencei", "rv64i") {
        // Suite or toolchain absent: skip (the message was printed).
        None => {}
        Some(failed) => assert!(
            !failed.is_empty(),
            "a cached core whose I-cache never invalidates still passed Zifencei: FENCE.I is \
             not being exercised through the cache"
        ),
    }
}

/// A planted-fault check on the D-cache's copy of M's set index
/// (`cd_idx`, loaded from `x_lo12`): never loaded, every cached access
/// after the first looks up the wrong set, and the cached I suite must
/// fail its signatures. If this passes, the copy is not what the cache
/// reads. It would not catch a copy that is wrong only for an instruction
/// that is not an access, which the cache is never asked about.
#[test]
fn a_dcache_index_copy_that_never_loads_fails_i() {
    let Some(mut sources) = bench::sources() else {
        return;
    };
    let core = sources
        .iter_mut()
        .find(|(name, _)| name.ends_with("rv64imac.v"))
        .expect("the core source");
    let broken = core
        .1
        .replace("cd_idx <= x_lo12[11:3];", "cd_idx <= cd_idx;");
    assert_ne!(
        broken, core.1,
        "the D-cache index copy was not found to break"
    );
    core.1 = broken;

    match run_suite(&sources, &cached_params(), "noidx-", "I", "rv64i") {
        // Suite or toolchain absent: skip (the message was printed).
        None => {}
        Some(failed) => assert!(
            !failed.is_empty(),
            "a cached core whose D-cache index copy never loads still passed I"
        ),
    }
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
