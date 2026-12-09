//! `ip/cpu/rv32imac` under software this repository did not generate:
//! the official RISC-V architecture tests, C compiled by GCC, and the
//! program of `examples/soc` on that example's own bus.
//!
//! These are the second and third of the three layers
//! `ip/cpu/rv32imac/README.md` describes; `tests/ip_rv32imac.rs` is the
//! first (the instruction-set model).
//!
//! | Test | What it proves |
//! |------|----------------|
//! | `arch_i`, `arch_m`, `arch_c`, `arch_zifencei`, `arch_privilege` | every test of that suite of `riscv-arch-test` 2.7.4 that this toolchain can assemble, run on the core, leaves the signature **the suite ships** for it — produced upstream by the Sail model or Spike, so independent of anything written here |
//! | `arch_a` | the nine AMO tests of release 3.9.1, which ships no signatures: the expected ones come from `tools/rv32imac_model.py`, so this one is **not** independent of the model layer and says so when it runs |
//! | `compiled_c_runs` | four C programs (`tests/rv32imac_bench/c/`), compiled for RV32IMAC and for plain RV32I and run on the matching core, print exactly what the same sources print when built for the host — a third opinion that involves neither the model nor the suite. (`divide` for RV32I is left to the measurement below: without M it is mostly libgcc, and long.) |
//! | `the_model_runs_the_compiled_c` | the model, given the binaries of two of those programs, prints the same: the model held to compiled C with no hardware in the loop |
//! | `the_soc_example_runs_on_this_core` | `examples/soc`'s top level with its `rv32i` instance swapped for this core prints the example's line on its serial wire — and does not without the one further edit the test describes |
//! | `instructions_per_clock` (`#[ignore]`) | prints retirements over clocks for each program, branch predictor and multiplier; the README's figures |
//!
//! The suite is other people's work — every test run here says
//! BSD-3-Clause in its SPDX line, and the release carries `COPYING.BSD`,
//! `COPYING.APACHE` and `COPYING.CC` — and is never
//! committed: `tools/riscv_arch_fetch.sh` puts it in the per-user cache,
//! or `RETICLE_RISCV_ARCH_TEST_OLD` / `RETICLE_RISCV_ARCH_TEST` name an
//! unpacked copy — the directory holding `riscv-test-suite/`. Without
//! it, or without a RISC-V toolchain, each test prints why and passes, so
//! **a green run may have skipped all of this**: the line each test
//! prints says which it was. The toolchain is a RISC-V GCC
//! (`RETICLE_RISCV_GCC`, else `riscv64-elf-gcc` or
//! `riscv64-unknown-elf-gcc` on the path) and, failing that, clang with
//! its RISC-V back end and `ld.lld`. Each run says which it used. A clang
//! without `compiler-rt` built for RV32 cannot link a C program that
//! needs a run-time routine (`__udivdi3`, `__mulsi3`, `memcpy`), and that
//! program is reported as not run rather than passed.
//!
//! What these would and would not catch. An architecture test checks
//! the results an instruction leaves in registers, by storing them; it
//! is blind to anything that does not reach the signature — timing, a
//! spurious write that is later overwritten, most of the privileged
//! state. The suite at these commits has **no Zicsr tests and no
//! interrupt, WFI, user-mode, MRET-to-U, `mcounteren`, vectored-`mtvec`
//! or LR/SC tests** for RV32: those rest on the model layer alone. The C
//! programs catch what a compiler actually emits and nothing a compiler
//! does not emit.

#![cfg(all(feature = "verilog", feature = "sim"))]
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "bus fields are the width the bus has; the ratios are printed, not compared"
)]

#[path = "rv32imac_bench/mod.rs"]
mod bench;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use bench::{Bench, Build};
use reticle::logic::Logic;
use reticle::sim::{MemoryFiles, SimOptions, Simulator};

/// Release 2.7.4, whose tests come with reference signatures: the
/// commit its tag points at.
const OLD_COMMIT: &str = "96e3589a867955e94c95ba098822da54d3ae39c0";
/// Release 3.9.1, for the A tests the old one lacks.
const NEW_COMMIT: &str = "eb66181dd27ff7847e2c3a010705b13490b0bf75";

/// Words of RAM under an architecture test or a C program: 4 MiB.
const RAM_WORDS: usize = 1 << 20;

// ---------------------------------------------------------------------------
// Finding the outside tools
// ---------------------------------------------------------------------------

/// The per-user cache directory, found the way `reticle fetch` finds it.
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

/// An unpacked release of the architecture tests, or `None` with the
/// reason printed.
fn suite(var: &str, commit: &str) -> Option<PathBuf> {
    let dir = match std::env::var_os(var).filter(|v| !v.is_empty()) {
        Some(named) => PathBuf::from(named),
        None => cache_root()?.join("riscv-arch-test").join(commit),
    };
    if dir.join("riscv-test-suite/env/arch_test.h").is_file() {
        Some(dir)
    } else {
        println!(
            "skipping: no riscv-arch-test {commit} at {} (run tools/riscv_arch_fetch.sh, or set {var})",
            dir.display()
        );
        None
    }
}

/// A RISC-V compiler driver and the two binutils beside it.
struct Tools {
    /// The driver: a GCC built for RISC-V, or clang.
    cc: String,
    /// Arguments every compilation gets ahead of its own: the target and
    /// the linker for clang, nothing for a GCC built for RISC-V.
    base: Vec<String>,
    objcopy: String,
    nm: String,
    /// Whether the compiler's run-time routines (a multiply or divide it
    /// has no instruction for, a `memcpy` it calls) can be linked: libgcc
    /// for GCC, `compiler-rt`'s builtins for clang. Without them a C
    /// program that needs one is not run, and says so.
    runtime: bool,
    /// GCC, whose GNU ld warns about the C programs' one RWX segment and
    /// is told not to; ld.lld has no such warning and no such flag.
    gnu: bool,
    /// What it is, for the reports: the driver's first line of
    /// `--version`.
    version: String,
}

fn runs(program: &str) -> bool {
    Command::new(program)
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

fn first_line(program: &str) -> String {
    Command::new(program)
        .arg("--version")
        .output()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .next()
                .unwrap_or("")
                .to_owned()
        })
        .unwrap_or_default()
}

/// The run-time library a driver names for an ISA, if the file exists.
fn runtime_file(cc: &str, base: &[String], extra: &[&str], march: &str) -> Option<String> {
    let out = Command::new(cc)
        .args(base)
        .args([&format!("-march={march}"), "-mabi=ilp32"])
        .args(extra)
        .arg("-print-libgcc-file-name")
        .output()
        .ok()?;
    let path = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (out.status.success() && Path::new(&path).is_file()).then_some(path)
}

/// The toolchain, or `None` with the reason printed. Tried in order:
/// `RETICLE_RISCV_GCC`, `riscv64-elf-gcc`, `riscv64-unknown-elf-gcc` —
/// each of which has to accept the ISA strings and have a libgcc for
/// RV32, which a 64-bit-only build of the toolchain does not — and then
/// `clang` with its RISC-V back end and `ld.lld`, which must link a
/// two-instruction RV32 program first.
fn tools() -> Option<Tools> {
    let named = std::env::var("RETICLE_RISCV_GCC")
        .ok()
        .filter(|v| !v.is_empty());
    let candidates: Vec<String> = match named {
        Some(gcc) => vec![gcc],
        None => vec!["riscv64-elf-gcc".into(), "riscv64-unknown-elf-gcc".into()],
    };
    if let Some(gcc) = candidates.into_iter().find(|c| runs(c)) {
        let prefix = gcc.strip_suffix("gcc").unwrap_or(&gcc).to_owned();
        let tools = Tools {
            objcopy: format!("{prefix}objcopy"),
            nm: format!("{prefix}nm"),
            base: Vec::new(),
            runtime: true,
            gnu: true,
            version: first_line(&gcc),
            cc: gcc,
        };
        if !runs(&tools.objcopy) || !runs(&tools.nm) {
            println!("skipping: {} has no objcopy and nm beside it", tools.cc);
            return None;
        }
        for march in ["rv32imac_zicsr_zifencei", "rv32i_zicsr_zifencei"] {
            if runtime_file(&tools.cc, &[], &[], march).is_none() {
                println!(
                    "skipping: {} has no libgcc for -march={march} -mabi=ilp32",
                    tools.cc
                );
                return None;
            }
        }
        return Some(tools);
    }
    if !(runs("clang") && runs("ld.lld") && runs("llvm-objcopy") && runs("llvm-nm")) {
        println!(
            "skipping: no RISC-V toolchain (set RETICLE_RISCV_GCC, or install riscv64-elf-gcc, \
             or clang with ld.lld, llvm-objcopy and llvm-nm)"
        );
        return None;
    }
    // clang 18 for a bare-metal RISC-V target reports `-nostartfiles` as
    // an unused argument, which `-Werror` in `compile_c` turns into a
    // failed compile; GCC uses the flag, so only clang is told to ignore it.
    let base: Vec<String> = vec![
        "--target=riscv32-unknown-elf".into(),
        "-fuse-ld=lld".into(),
        "-Wno-unused-command-line-argument".into(),
    ];
    // A directory of this call's own: the tests of this file look for
    // their tools on several threads at once.
    static PROBES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = PROBES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let probe =
        std::env::temp_dir().join(format!("reticle-rv32imac-probe-{}-{n}", std::process::id()));
    let _ = fs::create_dir_all(&probe);
    let _ = fs::write(
        probe.join("p.S"),
        ".globl _start\n_start:\n  fence.i\n  lw a0, 0(a0)\n",
    );
    let linked = Command::new("clang")
        .args(&base)
        .args([
            "-march=rv32imac_zicsr_zifencei",
            "-mabi=ilp32",
            "-nostdlib",
            "-nostartfiles",
            "-static",
            "-o",
        ])
        .arg(probe.join("p.elf"))
        .arg(probe.join("p.S"))
        .output()
        .is_ok_and(|o| o.status.success());
    let _ = fs::remove_dir_all(&probe);
    if !linked {
        println!("skipping: clang and ld.lld here cannot link RV32 (no RISC-V back end?)");
        return None;
    }
    // compiler-rt for both ISAs, or none: a runtime for one only would
    // make the two cores run different sets of programs.
    let runtime = ["rv32imac_zicsr_zifencei", "rv32i_zicsr_zifencei"]
        .iter()
        .all(|march| runtime_file("clang", &base, &["--rtlib=compiler-rt"], march).is_some());
    Some(Tools {
        cc: "clang".into(),
        base,
        objcopy: "llvm-objcopy".into(),
        nm: "llvm-nm".into(),
        runtime,
        gnu: false,
        version: format!("{} with {}", first_line("clang"), first_line("ld.lld")),
    })
}

/// Runs a command to completion; its output on success, everything it
/// said on failure.
fn run(command: &mut Command) -> Result<String, String> {
    let out = command.output().map_err(|e| format!("{command:?}: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(format!(
            "{command:?}:\n{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ))
    }
}

/// A linked program as the bytes at address zero, with its symbols.
struct Image {
    words: Vec<u32>,
    symbols: Vec<(String, u32)>,
}

impl Image {
    fn of(tools: &Tools, elf: &Path) -> Result<Image, String> {
        let bin = elf.with_extension("bin");
        run(Command::new(&tools.objcopy)
            .args(["-O", "binary"])
            .arg(elf)
            .arg(&bin))?;
        let bytes = fs::read(&bin).map_err(|e| format!("{}: {e}", bin.display()))?;
        let words = bytes
            .chunks(4)
            .map(|c| {
                let mut word = [0u8; 4];
                word[..c.len()].copy_from_slice(c);
                u32::from_le_bytes(word)
            })
            .collect();
        let listing = run(Command::new(&tools.nm).arg(elf))?;
        let symbols = listing
            .lines()
            .filter_map(|line| {
                let mut fields = line.split_whitespace();
                let value = u32::from_str_radix(fields.next()?, 16).ok()?;
                let _kind = fields.next()?;
                Some((fields.next()?.to_owned(), value))
            })
            .collect();
        Ok(Image { words, symbols })
    }

    fn symbol(&self, name: &str) -> Result<u32, String> {
        self.symbols
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| *v)
            .ok_or_else(|| format!("no symbol {name}"))
    }
}

// ---------------------------------------------------------------------------
// The architecture tests
// ---------------------------------------------------------------------------

/// Where a suite's expected signatures come from.
#[derive(Clone, Copy, PartialEq)]
enum Reference {
    /// The `references/*.reference_output` the release ships.
    Shipped,
    /// `tools/rv32imac_model.py sig`, for a release that ships none.
    Model,
}

/// The `-D` names a test's `RVTEST_CASE` lines ask for (`def X=True`),
/// which is how the suite says what a test needs defined.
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

/// Assembles one test, runs it and returns its signature.
fn signature_of(
    tools: &Tools,
    suite: &Path,
    source: &Path,
    march: &str,
    scratch: &Path,
    design: &reticle::ir::Design,
) -> Result<(Vec<u32>, Image, u64), String> {
    let text = fs::read_to_string(source).map_err(|e| format!("{}: {e}", source.display()))?;
    let stem = source.file_stem().expect("a name").to_string_lossy();
    let elf = scratch.join(format!("{stem}.elf"));
    let support = bench::root().join("tests/rv32imac_bench/arch");
    let mut gcc = Command::new(&tools.cc);
    gcc.args(&tools.base)
        .args([
            &format!("-march={march}_zicsr_zifencei"),
            "-mabi=ilp32",
            "-static",
        ])
        .args([
            "-mcmodel=medany",
            "-fvisibility=hidden",
            "-nostdlib",
            "-nostartfiles",
            "-w",
        ])
        .arg("-DXLEN=32");
    for name in case_defines(&text) {
        gcc.arg(format!("-D{name}=True"));
    }
    gcc.arg("-I")
        .arg(&support)
        .arg("-I")
        .arg(suite.join("riscv-test-suite/env"))
        .arg("-T")
        .arg(support.join("link.ld"))
        .arg("-o")
        .arg(&elf)
        .arg(source);
    run(&mut gcc)?;
    let image = Image::of(tools, &elf)?;
    let begin = image.symbol("begin_signature")?;
    let end = image.symbol("end_signature")?;
    if image.words.len() >= RAM_WORDS || begin % 4 != 0 || end <= begin {
        return Err(format!(
            "an image of {} words, signature {begin:#x}..{end:#x}",
            image.words.len()
        ));
    }
    let mut bench = Bench::new(design, RAM_WORDS, 0, 1);
    bench.load(0, &image.words);
    // The longest test here retires under two hundred thousand
    // instructions; a core that never halts is a failure, not a hang.
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        bench.run_quiet(4_000_000);
    }));
    if outcome.is_err() {
        return Err("the test did not reach its halt".to_owned());
    }
    let signature = bench.ram[(begin / 4) as usize..(end / 4) as usize].to_vec();
    Ok((signature, image, bench.retired))
}

/// Runs every test of one suite and requires each signature.
fn arch_suite(var: &str, commit: &str, name: &str, march: &str, reference: Reference) {
    let Some(sources) = bench::sources() else {
        return;
    };
    let Some(suite) = suite(var, commit) else {
        return;
    };
    let Some(tools) = tools() else { return };
    let python = if reference == Reference::Model {
        let Some(py) = bench::python() else { return };
        Some(py)
    } else {
        None
    };
    let dir = suite.join("riscv-test-suite/rv32i_m").join(name);
    let mut tests: Vec<PathBuf> = fs::read_dir(dir.join("src"))
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
        .map(|e| e.expect("an entry").path())
        .filter(|p| p.extension().is_some_and(|x| x == "S"))
        .collect();
    tests.sort();
    assert!(!tests.is_empty(), "{} has no tests", dir.display());

    let design = Build::full().design(&sources);
    let scratch = bench::scratch(&format!("arch-{name}"));
    // The panics of runs that do not halt are reported as failures below.
    let (mut failed, mut words, mut instructions) = (Vec::new(), 0, 0);
    for source in &tests {
        let stem = source
            .file_stem()
            .expect("a name")
            .to_string_lossy()
            .into_owned();
        let got = match signature_of(&tools, &suite, source, march, &scratch, &design) {
            Ok((signature, image, retired)) => {
                instructions += retired;
                let expected = match python {
                    None => {
                        let path = dir.join(format!("references/{stem}.reference_output"));
                        bench::read_file(&path)
                    }
                    Some(py) => {
                        let begin = image.symbol("begin_signature").expect("checked");
                        let end = image.symbol("end_signature").expect("checked");
                        run(Command::new(py)
                            .env("PYTHONDONTWRITEBYTECODE", "1")
                            .arg(bench::root().join("tools/rv32imac_model.py"))
                            .arg("sig")
                            .arg(scratch.join(format!("{stem}.bin")))
                            .args(["--begin", &begin.to_string(), "--end", &end.to_string()]))
                        .unwrap_or_else(|e| panic!("the model on {stem}: {e}"))
                    }
                };
                let expected: Vec<u32> = expected
                    .lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .map(|l| u32::from_str_radix(l, 16).expect("a signature word"))
                    .collect();
                words += expected.len();
                if signature == expected {
                    Ok(())
                } else if signature.len() != expected.len() {
                    Err(format!(
                        "{} words where {} are expected",
                        signature.len(),
                        expected.len()
                    ))
                } else {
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
            }
            Err(why) => Err(why),
        };
        if let Err(why) = got {
            failed.push(format!("{stem}: {why}"));
        }
    }
    let _ = fs::remove_dir_all(&scratch);
    // A test this toolchain cannot assemble is neither a pass nor a
    // failure of the core, and is counted as neither — but only the ones
    // written down, each with the assembler's own complaint.
    let mut unbuilt = Vec::new();
    failed.retain(|line: &String| {
        let known = NOT_ASSEMBLED.iter().any(|(suite, test, complaint)| {
            *suite == name && line.starts_with(&format!("{test}: ")) && line.contains(complaint)
        });
        if known {
            unbuilt.push(line.split(':').next().unwrap_or("").to_owned());
        }
        !known
    });
    if !unbuilt.is_empty() {
        println!("rv32i_m/{name}: not assembled by this toolchain, so not run: {unbuilt:?}");
    }
    let license = ["COPYING.BSD", "COPYING.APACHE", "COPYING.CC"]
        .iter()
        .filter(|f| suite.join(f).is_file())
        .copied()
        .collect::<Vec<_>>()
        .join(", ");
    let tag = if commit == OLD_COMMIT {
        "2.7.4"
    } else {
        "3.9.1"
    };
    let short = &commit[..8];
    println!(
        "riscv-arch-test {tag} ({short}) rv32i_m/{name}: {} of {} pass, {} fail, {} not assembled; \
         {words} signature words, {instructions} instructions; expected signatures {}; \
         licence files {license}; assembled by {}",
        tests.len() - failed.len() - unbuilt.len(),
        tests.len(),
        failed.len(),
        unbuilt.len(),
        match reference {
            Reference::Shipped => "shipped with the suite",
            Reference::Model => "from tools/rv32imac_model.py, NOT independent of the model layer",
        },
        tools.version,
    );
    assert!(failed.is_empty(), "rv32i_m/{name}:\n{}", failed.join("\n"));
}

/// Tests the suite ships that a current assembler refuses: suite, test,
/// and the complaint that identifies the refusal.
///
/// `jalr-01` asks for JALR with `rd` = x0 through a macro that first
/// loads an address into `rd` with `la`, and the assembler rejects `la
/// x0` (GNU Binutils 2.47, with riscv64-elf-gcc 16.2.0). JALR is still
/// held by `cjalr-01` and `cjr-01`, which expand to it, by the two
/// `misalign*-jalr` tests, by the model layer, and by every return in the
/// compiled C.
const NOT_ASSEMBLED: &[(&str, &str, &str)] = &[("I", "jalr-01", "illegal operands `la x0,")];

const OLD: &str = "RETICLE_RISCV_ARCH_TEST_OLD";
const NEW: &str = "RETICLE_RISCV_ARCH_TEST";

// The -march of each suite is the one the suite's own Makefile gives it.

#[test]
fn arch_i() {
    arch_suite(OLD, OLD_COMMIT, "I", "rv32i", Reference::Shipped);
}

#[test]
fn arch_m() {
    arch_suite(OLD, OLD_COMMIT, "M", "rv32im", Reference::Shipped);
}

#[test]
fn arch_c() {
    arch_suite(OLD, OLD_COMMIT, "C", "rv32ic", Reference::Shipped);
}

#[test]
fn arch_zifencei() {
    arch_suite(OLD, OLD_COMMIT, "Zifencei", "rv32i", Reference::Shipped);
}

#[test]
fn arch_privilege() {
    arch_suite(OLD, OLD_COMMIT, "privilege", "rv32i", Reference::Shipped);
}

#[test]
fn arch_a() {
    arch_suite(NEW, NEW_COMMIT, "A", "rv32ia", Reference::Model);
}

// ---------------------------------------------------------------------------
// Compiled C
// ---------------------------------------------------------------------------

/// Each program and what it prints. The text is what the same source
/// prints when compiled for the host (arm64 clang, plain and under the
/// address and undefined-behaviour sanitizers), so it comes from neither
/// the core nor the model. `check cbf43926` is also the published check
/// value of CRC-32.
const PROGRAMS: [(&str, &str); 4] = [
    ("crc", "check cbf43926\nblock 8cd8abc9\n"),
    ("sort", "sorted 1e6495e5\n"),
    ("divide", "divide 66b05960\n"),
    (
        "kernels",
        "list 6de0a2b0\nmatrix 1df2f8a5\nstate bb31d7da\nrecord b25df6ff\n",
    ),
];

/// Compiles one of the C programs for an ISA string. `Err` names the
/// run-time routines the program needs when the toolchain has none to
/// link (clang without `compiler-rt` for RV32); any other failure panics.
fn compile_c(tools: &Tools, name: &str, march: &str, scratch: &Path) -> Result<Image, String> {
    let dir = bench::root().join("tests/rv32imac_bench/c");
    let elf = scratch.join(format!("{name}.{march}.elf"));
    let march = format!("{march}_zicsr_zifencei");
    let mut cc = Command::new(&tools.cc);
    cc.args(&tools.base)
        .args([&format!("-march={march}"), "-mabi=ilp32", "-O2"])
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
        let builtins = runtime_file(&tools.cc, &tools.base, &["--rtlib=compiler-rt"], &march)
            .expect("found when the tools were");
        cc.arg(builtins);
    }
    match run(&mut cc) {
        Ok(_) => Ok(Image::of(tools, &elf).unwrap_or_else(|e| panic!("{name}: {e}"))),
        Err(why) if !tools.runtime && why.contains("undefined symbol") => {
            let mut needs: Vec<&str> = why
                .split("undefined symbol: ")
                .skip(1)
                .filter_map(|rest| rest.split_whitespace().next())
                .collect();
            needs.sort_unstable();
            needs.dedup();
            Err(format!(
                "{name} for {march} needs {} and {} has no run-time library for RV32 to link",
                needs.join(", "),
                tools.cc
            ))
        }
        Err(why) => panic!("{name} for {march}: {why}"),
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
    let mut bench = Bench::new(design, RAM_WORDS, stalls, 3);
    bench.load(0, &image.words);
    bench.run_quiet(20_000_000);
    Outcome {
        console: String::from_utf8_lossy(&bench.console).into_owned(),
        halt: bench.halted.expect("it halted"),
        retired: bench.retired,
        cycles: bench.cycles,
    }
}

#[test]
fn compiled_c_runs() {
    let Some(sources) = bench::sources() else {
        return;
    };
    let Some(tools) = tools() else { return };
    println!("compiled by {}", tools.version);
    let scratch = bench::scratch("c");
    // The full core runs what GCC emits for RV32IMAC; the smallest runs
    // RV32I, where every multiply and divide is a call into libgcc.
    for (letters, march) in [("macu", "rv32imac"), ("", "rv32i")] {
        let design = Build::new(letters).design(&sources);
        for (name, expected) in PROGRAMS {
            // `divide` without M is mostly libgcc's routines, and long:
            // `instructions_per_clock` runs it, once.
            if name == "divide" && letters.is_empty() {
                continue;
            }
            let image = match compile_c(&tools, name, march, &scratch) {
                Ok(image) => image,
                Err(why) => {
                    println!("not run: {why}");
                    continue;
                }
            };
            // Once against memories that answer at once, which is where
            // the figure comes from, and `kernels` again against ones
            // that make it wait.
            let waits: &[u64] = if name == "kernels" { &[0, 2] } else { &[0] };
            for &stalls in waits {
                let out = run_c(&design, &image, stalls);
                assert_eq!(
                    out.halt, 0,
                    "{name} for {march} returned {:#x} having printed {:?}",
                    out.halt, out.console
                );
                assert_eq!(out.console, expected, "{name} for {march}");
                if stalls == 0 {
                    println!(
                        "{name} for {march}: {} instructions in {} clocks, {:.3} a clock",
                        out.retired,
                        out.cycles,
                        out.retired as f64 / out.cycles as f64
                    );
                }
            }
        }
    }
    let _ = fs::remove_dir_all(&scratch);
}

/// The model, given the same binaries, must print the same text: the
/// instruction-set model held to compiled C and to the host's answer,
/// with no hardware in the loop. It is what says the model the first
/// layer trusts can at least run real programs.
#[test]
fn the_model_runs_the_compiled_c() {
    let Some(tools) = tools() else { return };
    let Some(py) = bench::python() else { return };
    let scratch = bench::scratch("model-c");
    for (config, march) in [("macu", "rv32imac"), ("-", "rv32i")] {
        for (name, expected) in PROGRAMS {
            if name == "divide" || name == "sort" {
                // Python is slow, and these are the two long ones.
                continue;
            }
            if let Err(why) = compile_c(&tools, name, march, &scratch) {
                println!("not run: {why}");
                continue;
            }
            let out = run(Command::new(py)
                .env("PYTHONDONTWRITEBYTECODE", "1")
                .arg(bench::root().join("tools/rv32imac_model.py"))
                .arg("image")
                .arg(scratch.join(format!("{name}.{march}.bin")))
                .args(["--config", config]))
            .unwrap_or_else(|e| panic!("the model on {name} for {march}: {e}"));
            assert!(
                out.starts_with(expected) && out[expected.len()..].starts_with("halt=0x0 "),
                "the model on {name} for {march} printed {out:?}"
            );
        }
    }
    let _ = fs::remove_dir_all(&scratch);
}

#[test]
#[ignore = "prints the README's figures; nothing is asserted about them"]
fn instructions_per_clock() {
    let Some(sources) = bench::sources() else {
        return;
    };
    let Some(tools) = tools() else { return };
    let scratch = bench::scratch("ipc");
    println!("compiled by {}", tools.version);
    println!("instructions retired / clocks, memories that answer in the cycle they are asked");
    println!("program    march      pred  mul    instructions      clocks   per clock");
    for (letters, march) in [("macu", "rv32imac"), ("", "rv32i")] {
        for (pred, fast) in [(0, true), (1, true), (2, true), (2, false)] {
            if !fast && letters.is_empty() {
                continue;
            }
            let build = Build {
                branch_pred: pred,
                mul_fast: fast,
                ..Build::new(letters)
            };
            let design = build.design(&sources);
            for (name, expected) in PROGRAMS {
                if name == "divide" && letters.is_empty() && pred != 2 {
                    continue;
                }
                let image = match compile_c(&tools, name, march, &scratch) {
                    Ok(image) => image,
                    Err(why) => {
                        println!("not run: {why}");
                        continue;
                    }
                };
                let out = run_c(&design, &image, 0);
                assert_eq!(out.console, expected, "{name}");
                assert_eq!(out.halt, 0, "{name}");
                println!(
                    "{name:<10} {march:<10} {pred:>4}  {:<5} {:>13} {:>11}   {:.3}",
                    if fast { "fast" } else { "slow" },
                    out.retired,
                    out.cycles,
                    out.retired as f64 / out.cycles as f64
                );
            }
        }
    }
    // The same against a memory that needs a clock to read, which is one
    // wait state on every access under this handshake.
    let design = Build::full().design(&sources);
    for (name, _) in PROGRAMS {
        let image = match compile_c(&tools, name, "rv32imac", &scratch) {
            Ok(image) => image,
            Err(why) => {
                println!("not run: {why}");
                continue;
            }
        };
        let mut bench = Bench::new(&design, RAM_WORDS, 0, 3);
        bench.fixed_wait = Some(1);
        bench.load(0, &image.words);
        bench.run_quiet(40_000_000);
        println!(
            "{name:<10} rv32imac   one wait state on both ports: {} / {} = {:.3}",
            bench.retired,
            bench.cycles,
            bench.retired as f64 / bench.cycles as f64
        );
    }
    let _ = fs::remove_dir_all(&scratch);
}

// ---------------------------------------------------------------------------
// examples/soc with this core in it
// ---------------------------------------------------------------------------

/// Clocks per UART bit in this test; the example's own is 104.
const CLK_DIV: usize = 16;

/// The bytes on an 8N1 line sampled once a clock.
fn decode_8n1(line: &[bool], div: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 1;
    while i < line.len() {
        if !(line[i - 1] && !line[i]) {
            i += 1;
            continue;
        }
        // `i` is the first clock of a start bit.
        let at = |bit: usize| i + bit * div + div / 2;
        if at(9) >= line.len() {
            break;
        }
        let byte = (0..8).fold(0u8, |acc, k| acc | u8::from(line[at(1 + k)]) << k);
        // A frame without its stop bit is a framing error and yields
        // nothing.
        if !line[at(0)] && line[at(9)] {
            out.push(byte);
        }
        i = at(9);
    }
    out
}

/// What `examples/soc`'s top level, with `rv32i` swapped for this core,
/// puts on its serial wire. `hold_fetch` makes the second of the two
/// edits the test describes.
fn soc_serial_output(hold_fetch: bool) -> Option<String> {
    let mut sources = bench::sources()?;
    let dir = bench::root().join("examples/soc");
    let Ok(top) = fs::read_to_string(dir.join("rtl/soc_top.v")) else {
        println!("skipping: examples/soc is not in this copy of the crate");
        return None;
    };
    // Each edit is required to apply exactly once, so that a change to
    // the example cannot quietly turn this into a test of something else.
    let start = top.find("    rv32i #(").expect("the rv32i instance");
    let end = start + top[start..].find(") u_cpu (").expect("the instance name");
    assert_eq!(top.matches("    rv32i #(").count(), 1);
    let mut variant = format!(
        "{}    rv32imac #(\n        .RESET_VECTOR (32'h0000_0000)\n    {}",
        &top[..start],
        &top[end..]
    );
    let ready = "imem_ready <= imem_req & ~imem_ready;";
    assert_eq!(variant.matches(ready).count(), 1);
    if hold_fetch {
        variant = variant.replace(ready, "imem_ready <= imem_req & ~imem_ready & ~dmem_req;");
    }

    for rel in ["uart_tx.v", "uart_rx.v", "uart.v", "uart_baud_div.v"] {
        let path = bench::root().join("ip/bus/uart/rtl").join(rel);
        sources.push((rel.to_owned(), bench::read_file(&path)));
    }
    sources.push(("soc_top_rv32imac.v".to_owned(), variant));
    let design = bench::elaborate_sources(&sources, "soc_top", &[("CLK_DIV", CLK_DIV.to_string())]);

    let mut files = MemoryFiles::new();
    files.insert("sw/hello.hex", bench::read_file(&dir.join("sw/hello.hex")));
    let options = SimOptions {
        files: Some(Box::new(files)),
        ..SimOptions::default()
    };
    let mut sim = Simulator::new(&design, options).expect("the variant simulates");
    let net = |sim: &Simulator<'_>, name: &str| {
        let path = format!("{}.{name}", sim.top_name());
        sim.net(&path).unwrap_or_else(|| panic!("no net {path}"))
    };
    let (clk, rx, tx) = (net(&sim, "clk"), net(&sim, "uart_rx"), net(&sim, "uart_tx"));
    sim.set(rx, Logic::from_bool(true));
    // Ten bits a character, and as much again for the program around it.
    let clocks = HELLO.len() * 10 * CLK_DIV * 2 + 2000;
    let mut line = Vec::with_capacity(clocks);
    for _ in 0..clocks {
        sim.set(clk, Logic::from_bool(false));
        sim.run_for(5);
        sim.set(clk, Logic::from_bool(true));
        sim.run_for(5);
        // Before the reset has been through the transmitter the line is
        // unknown; an idle line is high.
        line.push(sim.get(tx).to_u64().is_none_or(|v| v == 1));
    }
    Some(String::from_utf8_lossy(&decode_8n1(&line, CLK_DIV)).into_owned())
}

/// What the example prints.
const HELLO: &str = "Hello from Reticle\n";

/// The test-only variant of `examples/soc`: its top level with two edits.
///
/// 1. The instance: `rv32i` becomes `rv32imac`. Every port the example
///    connects has the same name and meaning on both cores; this one's
///    `sleep` and `rvfi_*` are left open.
/// 2. The example's ROM has one read port for both buses, and says why
///    that is enough: `rv32i` "never asks on both ports in the same
///    cycle". A pipeline does, so the fetch must wait while the data
///    port has the ROM's address: `imem_ready` is held off while
///    `dmem_req` is high. This is the example's economy, not the
///    handshake — nothing about the handshake changes — and the second
///    half of the test pins that it really is needed.
#[test]
fn the_soc_example_runs_on_this_core() {
    let Some(text) = soc_serial_output(true) else {
        return;
    };
    assert!(text.starts_with(HELLO), "the serial line carried {text:?}");

    // Without the second edit the shared read port hands a fetch the
    // word a load asked for. If this ever starts printing the line, the
    // example's ROM has grown a second port and the edit should go.
    let text = soc_serial_output(false).expect("the example was there a moment ago");
    assert!(
        !text.starts_with(HELLO),
        "the example now runs this core with its one ROM port shared: drop the second edit"
    );
}
