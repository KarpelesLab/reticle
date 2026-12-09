//! Finding and driving a RISC-V toolchain and the architecture tests, for
//! `tests/ip_rv32i_serial_sw.rs`.
//!
//! The same search `tests/ip_rv32imac_sw.rs` makes, in the same order, so
//! that both benches run under the same tools: `RETICLE_RISCV_GCC`, else
//! `riscv64-elf-gcc` or `riscv64-unknown-elf-gcc` on the path, else
//! `clang` with its RISC-V back end, `ld.lld`, `llvm-objcopy` and
//! `llvm-nm` on the path. One difference: clang is also told
//! `-Wno-unused-command-line-argument`, because clang 18 for a bare-metal
//! RISC-V target reports `-nostartfiles` as unused, and under `-Werror`
//! that stops every C program from compiling.
//!
//! Nothing here names a path on any particular machine: where the LLVM
//! tools are installed under a versioned directory, that directory has
//! to be on `PATH`, and a run without them prints why and passes.

#![allow(dead_code)]
#![allow(unreachable_pub)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Release 2.7.4, whose tests come with reference signatures: the
/// commit its tag points at (`tools/riscv_arch_fetch.sh`).
pub const OLD_COMMIT: &str = "96e3589a867955e94c95ba098822da54d3ae39c0";

/// The variable naming an unpacked copy of that release instead.
pub const OLD: &str = "RETICLE_RISCV_ARCH_TEST_OLD";

/// The per-user cache directory, found the way `reticle fetch` finds it.
pub fn cache_root() -> Option<PathBuf> {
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
pub fn suite(var: &str, commit: &str) -> Option<PathBuf> {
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
pub struct Tools {
    /// The driver: a GCC built for RISC-V, or clang.
    pub cc: String,
    /// Arguments every compilation gets ahead of its own.
    pub base: Vec<String>,
    pub objcopy: String,
    pub nm: String,
    /// Whether the compiler's run-time routines can be linked.
    pub runtime: bool,
    /// GCC, whose GNU ld is told not to warn about an RWX segment.
    pub gnu: bool,
    /// What it is, for the reports.
    pub version: String,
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
pub fn runtime_file(cc: &str, base: &[String], extra: &[&str], march: &str) -> Option<String> {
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

/// The ISA every program here is built for.
pub const MARCH: &str = "rv32i_zicsr";

/// The toolchain, or `None` with the reason printed.
pub fn tools() -> Option<Tools> {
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
        if runtime_file(&tools.cc, &[], &[], MARCH).is_none() {
            println!(
                "skipping: {} has no libgcc for -march={MARCH} -mabi=ilp32",
                tools.cc
            );
            return None;
        }
        return Some(tools);
    }
    if !(runs("clang") && runs("ld.lld") && runs("llvm-objcopy") && runs("llvm-nm")) {
        println!(
            "skipping: no RISC-V toolchain (set RETICLE_RISCV_GCC, or install riscv64-elf-gcc, \
             or put clang, ld.lld, llvm-objcopy and llvm-nm on PATH)"
        );
        return None;
    }
    let base: Vec<String> = vec![
        "--target=riscv32-unknown-elf".into(),
        "-fuse-ld=lld".into(),
        "-Wno-unused-command-line-argument".into(),
    ];
    static PROBES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = PROBES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let probe = std::env::temp_dir().join(format!(
        "reticle-rv32i-serial-probe-{}-{n}",
        std::process::id()
    ));
    let _ = fs::create_dir_all(&probe);
    let _ = fs::write(
        probe.join("p.S"),
        ".globl _start\n_start:\n  lw a0, 0(a0)\n",
    );
    let linked = Command::new("clang")
        .args(&base)
        .args([
            &format!("-march={MARCH}"),
            "-mabi=ilp32",
            "-nostdlib",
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
    let runtime = runtime_file("clang", &base, &["--rtlib=compiler-rt"], MARCH).is_some();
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
pub fn run(command: &mut Command) -> Result<String, String> {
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
pub struct Image {
    pub words: Vec<u32>,
    pub symbols: Vec<(String, u32)>,
}

impl Image {
    pub fn of(tools: &Tools, elf: &Path) -> Result<Image, String> {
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

    pub fn symbol(&self, name: &str) -> Result<u32, String> {
        self.symbols
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| *v)
            .ok_or_else(|| format!("no symbol {name}"))
    }
}

/// The `-D` names a test's `RVTEST_CASE` lines ask for (`def X=True`),
/// which is how the suite says what a test needs defined.
pub fn case_defines(source: &str) -> Vec<String> {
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
