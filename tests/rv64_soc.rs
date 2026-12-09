//! `examples/rv64_soc`: the RV64 core, a CLINT, a PLIC and a 16550 from
//! the IP library, a boot ROM holding the device tree, and main memory
//! answered from Rust — and how far real firmware gets on it.
//!
//! | Test | What it shows | Needs |
//! |------|---------------|-------|
//! | `the_project_resolves_and_elaborates` | the manifest builds from exactly four library packages and `rtl/rv64_soc.v` | nothing |
//! | `bootrom_hex_is_the_stub_and_the_device_tree` | `sw/bootrom.hex` is `sw/bootrom.S` assembled with `sw/rv64_soc.dts` compiled into it | clang with the RISC-V back end, `ld.lld`, `llvm-objcopy`, `dtc` |
//! | `the_boot_rom_hands_over_and_every_interrupt_line_is_wired` | out of reset the ROM's stub reaches RAM with a0 = 0 and a1 = the device tree, which the data port can read; `msip`, `mtip`, both PLIC contexts and the UART's PLIC source each reach `mip`; a claim through context 0 returns the UART's source; a byte written to THR comes out of `uart_tx` | nothing |
//! | `opensbi_prints_its_banner` (ignored) | OpenSBI's generic platform, `FW_PAYLOAD` with its own test payload, boots on the SoC, prints its banner out of the 16550 and runs the payload in S mode, whose SBI console call prints too | `tools/rv64_soc_build.sh opensbi` |
//! | `linux_boots_to_init` (ignored) | OpenSBI hands over to Linux, which boots to the initramfs's `/init`, whose line comes out of the 16550 | `tools/rv64_soc_build.sh` |
//!
//! Every serial byte here is decoded **from the `uart_tx` pin**, a clock
//! at a time, at sixteen clocks a bit: the divisor of 1 that the device
//! tree's 1.8432 MHz UART clock and 115200 baud give both drivers, and
//! the 16550's reset divisor too. Nothing reads the UART's registers to
//! find out what was sent.
//!
//! The simulator is the compiled two-state engine. Main memory is 64 MiB
//! in a `Vec<u64>` answering both RAM ports with no wait state; the core,
//! the ROM and the three devices are the RTL. Each test that runs the
//! SoC prints the clocks it simulated per second of wall time; that is
//! printed and never asserted.
//!
//! What none of this shows: that the SoC runs on a part (no FPGA build of
//! it has been made with main memory behind it), anything about Linux past
//! `/init`'s first line, or that the device tree is right for
//! anything but the two programs that read it here.

#![cfg(all(feature = "ip", feature = "verilog", feature = "sim"))]
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "bus fields are the width the bus has; the rates are printed, not compared"
)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use reticle::diag::Diagnostics;
use reticle::ip::{self, Elaboration, PathProvider, Project};
use reticle::ir::Design;
use reticle::logic::Logic;
use reticle::sim::compiled::{CompileOptions, CompiledSim};
use reticle::sim::{MemoryFiles, NetHandle};
use reticle::source::SourceMap;

/// The walk that finds the IP library's manifests.
#[path = "library_walk/mod.rs"]
mod library_walk;

/// Main memory: 2^26 bytes at 0x8000_0000, as `RAM_ABITS` defaults. The
/// RAM ports carry the offset into it, so RAM index 0 is 0x8000_0000.
const RAM_BYTES: usize = 1 << 26;
/// Where the ROM's stub hands over the device tree: just after its five
/// instructions, doubleword aligned.
const DTB_ADDR: u64 = 0x1018;
/// Clocks per serial bit: sixteen times the divisor of 1.
const BIT: u64 = 16;

// ---------------------------------------------------------------------------
// The project
// ---------------------------------------------------------------------------

/// `examples/rv64_soc`, when this copy of the crate has it.
fn example() -> Option<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/rv64_soc");
    if dir.join("reticle.proj").is_file() {
        Some(dir)
    } else {
        println!("skipping: examples/rv64_soc is not in this copy of the crate");
        None
    }
}

fn read(dir: &Path, rel: &str) -> String {
    fs::read_to_string(dir.join(rel)).unwrap_or_else(|e| panic!("examples/rv64_soc/{rel}: {e}"))
}

struct Built {
    project: Project,
    elaboration: Elaboration,
}

/// Loads `reticle.proj`, resolves it against the library and elaborates
/// it, requiring no error.
fn build(dir: &Path) -> Built {
    let text = read(dir, "reticle.proj");
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let project =
        ip::load_project(&mut map, "reticle.proj", &text, &mut diags).expect("reticle.proj parses");
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    let index = library_walk::index(dir, &project);
    let root = dir.to_path_buf();
    let mut provider = PathProvider::new(".", move |path: &str| {
        fs::read_to_string(root.join(path)).ok()
    })
    .with_library(index);
    let mut resolved = ip::resolve(map, &project, &mut provider, &mut diags);
    assert!(
        resolved.is_complete(),
        "the project does not resolve:\n{}",
        diags.render(resolved.source_map())
    );
    let elaboration = ip::elaborate(&project, &mut resolved, &mut diags);
    assert!(
        !diags.has_errors(),
        "the project does not build:\n{}",
        diags.render(resolved.source_map())
    );
    Built {
        project,
        elaboration,
    }
}

fn soc_design(dir: &Path) -> Design {
    build(dir)
        .elaboration
        .design
        .expect("the project elaborates to a design")
}

#[test]
fn the_project_resolves_and_elaborates() {
    let Some(dir) = example() else { return };
    let built = build(&dir);
    assert_eq!(built.project.top.as_deref(), Some("rv64_soc"));
    let owners: Vec<(&str, &str)> = built
        .elaboration
        .sources
        .iter()
        .map(|(owner, path, _)| (owner.as_str(), path.as_str()))
        .collect();
    assert_eq!(
        owners,
        [
            ("rv64imac", "rtl/rv64imac_expand.v"),
            ("rv64imac", "rtl/rv64imac_muldiv.v"),
            ("rv64imac", "rtl/rv64imac_tlb.v"),
            ("rv64imac", "rtl/rv64imac.v"),
            ("riscv_clint", "rtl/riscv_clint.v"),
            ("riscv_plic", "rtl/riscv_plic.v"),
            ("uart16550", "rtl/uart16550.v"),
            ("rv64_soc", "rtl/rv64_soc.v"),
        ],
        "the user's only HDL is rtl/rv64_soc.v; everything else is the library"
    );
    assert!(built.elaboration.blackboxes.is_empty());
    assert!(built.elaboration.skipped.is_empty());
    let design = built.elaboration.design.expect("a design");
    assert_eq!(
        design.top_module().expect("a top").name.as_str(),
        "rv64_soc"
    );
}

// ---------------------------------------------------------------------------
// The boot ROM image
// ---------------------------------------------------------------------------

/// The cross tools the boot ROM is built with, or `None` with the reason
/// printed.
struct Tools {
    clang: String,
    objcopy: String,
    dtc: String,
}

fn runs(program: &str, arg: &str) -> bool {
    Command::new(program)
        .arg(arg)
        .output()
        .is_ok_and(|o| o.status.success())
}

fn tools() -> Option<Tools> {
    let tools = Tools {
        clang: std::env::var("RETICLE_CLANG").unwrap_or_else(|_| "clang".into()),
        objcopy: "llvm-objcopy".into(),
        dtc: "dtc".into(),
    };
    for (program, arg) in [
        (tools.clang.as_str(), "--version"),
        ("ld.lld", "--version"),
        (tools.objcopy.as_str(), "--version"),
        (tools.dtc.as_str(), "--version"),
    ] {
        if !runs(program, arg) {
            println!(
                "skipping: `{program}` is not on PATH (the boot ROM needs clang, ld.lld, llvm-objcopy and dtc)"
            );
            return None;
        }
    }
    Some(tools)
}

fn run(command: &mut Command) -> Result<String, String> {
    let out = command.output().map_err(|e| format!("{command:?}: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned()
            + &String::from_utf8_lossy(&out.stderr))
    } else {
        Err(format!(
            "{command:?}:\n{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ))
    }
}

/// A scratch directory of this call's own.
fn scratch(name: &str) -> PathBuf {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "reticle-rv64-soc-{name}-{}-{n}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).expect("a scratch directory");
    dir
}

/// The ROM as `$readmemh` reads it: a header, then 512 doublewords.
fn render_hex(bytes: &[u8]) -> String {
    assert!(
        bytes.len() <= 4096,
        "the boot ROM image is {} bytes and the ROM holds 4096",
        bytes.len()
    );
    let mut out = String::from(
        "// bootrom.hex: sw/bootrom.S with sw/rv64_soc.dts compiled into it, linked at\n\
         // 0x1000; one little-endian doubleword per line. Generated by\n\
         // tests/rv64_soc.rs (UPDATE_EXPECT=1); do not edit.\n",
    );
    let mut padded = bytes.to_vec();
    padded.resize(4096, 0);
    for chunk in padded.chunks(8) {
        let word = u64::from_le_bytes(chunk.try_into().expect("eight bytes"));
        out.push_str(&format!("{word:016x}\n"));
    }
    out
}

/// Compiles the device tree and assembles the stub around it.
fn build_bootrom(tools: &Tools, dir: &Path) -> Result<(Vec<u8>, String), String> {
    let work = scratch("bootrom");
    let dtb = work.join("rv64_soc.dtb");
    let warnings = run(Command::new(&tools.dtc)
        .args(["-I", "dts", "-O", "dtb", "-o"])
        .arg(&dtb)
        .arg(dir.join("sw/rv64_soc.dts")))?;
    let elf = work.join("bootrom.elf");
    run(Command::new(&tools.clang)
        .args([
            "--target=riscv64-unknown-elf",
            "-march=rv64imac",
            "-mabi=lp64",
            "-nostdlib",
            "-fuse-ld=lld",
            "-Wl,-Ttext=0x1000",
        ])
        .arg("-I")
        .arg(&work)
        .arg("-o")
        .arg(&elf)
        .arg(dir.join("sw/bootrom.S")))?;
    let bin = work.join("bootrom.bin");
    run(Command::new(&tools.objcopy)
        .args(["-O", "binary"])
        .arg(&elf)
        .arg(&bin))?;
    let bytes = fs::read(&bin).map_err(|e| format!("{}: {e}", bin.display()))?;
    let _ = fs::remove_dir_all(&work);
    Ok((bytes, warnings))
}

#[test]
fn bootrom_hex_is_the_stub_and_the_device_tree() {
    let Some(dir) = example() else { return };
    let Some(tools) = tools() else { return };
    let (bytes, warnings) = build_bootrom(&tools, &dir).unwrap_or_else(|e| panic!("{e}"));
    assert!(
        warnings.trim().is_empty(),
        "dtc or clang warned:\n{warnings}"
    );
    // The stub hands over the address the device tree is linked at, and
    // the tree starts with its magic there.
    let at = (DTB_ADDR - 0x1000) as usize;
    assert_eq!(
        &bytes[at..at + 4],
        &[0xd0, 0x0d, 0xfe, 0xed],
        "the device tree is not at {DTB_ADDR:#x}"
    );
    let expected = render_hex(&bytes);
    let path = dir.join("sw/bootrom.hex");
    if std::env::var_os("UPDATE_EXPECT").is_some() {
        fs::write(&path, &expected).expect("write sw/bootrom.hex");
        return;
    }
    let found = fs::read_to_string(&path).unwrap_or_default();
    assert!(
        found == expected,
        "sw/bootrom.hex is not sw/bootrom.S and sw/rv64_soc.dts built; \
         rerun with UPDATE_EXPECT=1 to regenerate it"
    );
}

// ---------------------------------------------------------------------------
// The SoC, simulated
// ---------------------------------------------------------------------------

/// A serial receiver for one line, fed a sample a clock: 8N1 at `BIT`
/// clocks a bit, each bit sampled in its middle, start and stop bits
/// required.
#[derive(Default)]
struct Rx {
    /// Clocks since the falling edge that started the frame, if in one.
    at: Option<u64>,
    byte: u8,
    last: bool,
    framing_errors: u64,
}

impl Rx {
    fn sample(&mut self, level: bool) -> Option<u8> {
        let mut out = None;
        match self.at {
            None => {
                if self.last && !level {
                    self.at = Some(0);
                    self.byte = 0;
                }
            }
            Some(t) => {
                let t = t + 1;
                self.at = Some(t);
                if t % BIT == BIT / 2 {
                    let k = t / BIT;
                    match k {
                        0 => {
                            if level {
                                // A glitch, not a start bit.
                                self.at = None;
                            }
                        }
                        1..=8 => self.byte |= u8::from(level) << (k - 1),
                        _ => {
                            if level {
                                out = Some(self.byte);
                            } else {
                                self.framing_errors += 1;
                            }
                            self.at = None;
                        }
                    }
                }
            }
        }
        self.last = level;
        out
    }
}

/// The SoC with main memory, a serial receiver on `uart_tx` and a clock
/// count.
struct Soc<'d> {
    sim: CompiledSim<'d>,
    io: Io,
    ram: Vec<u64>,
    rx: Rx,
    console: Vec<u8>,
    cycles: u64,
    /// Echo the console to stdout as it arrives.
    echo: bool,
}

struct Io {
    rst_n: NetHandle,
    uart_rx: NetHandle,
    uart_tx: NetHandle,
    i_req: NetHandle,
    i_addr: NetHandle,
    i_ready: NetHandle,
    i_rdata: NetHandle,
    d_req: NetHandle,
    d_we: NetHandle,
    d_addr: NetHandle,
    d_be: NetHandle,
    d_wdata: NetHandle,
    d_ready: NetHandle,
    d_rdata: NetHandle,
    pc: NetHandle,
    instret: NetHandle,
}

fn lanes(be: u64) -> u64 {
    (0..8)
        .filter(|lane| be >> lane & 1 == 1)
        .fold(0, |acc, lane| acc | 0xFF << (8 * lane))
}

impl<'d> Soc<'d> {
    fn new(design: &'d Design, dir: &Path) -> Soc<'d> {
        let mut files = MemoryFiles::new();
        files.insert("sw/bootrom.hex", read(dir, "sw/bootrom.hex"));
        let sim = CompiledSim::new(
            design,
            CompileOptions {
                zero_init: true,
                files: Some(Box::new(files)),
                ..CompileOptions::default()
            },
        )
        .unwrap_or_else(|problems| {
            let why: Vec<String> = problems
                .iter()
                .map(|p| format!("{}: {}", p.object, p.reason))
                .collect();
            panic!("not eligible for compiled mode:\n  {}", why.join("\n  "))
        });
        let net = |name: &str| {
            let path = format!("{}.{name}", sim.top_name());
            sim.net(&path).unwrap_or_else(|| panic!("no net {path}"))
        };
        let io = Io {
            rst_n: net("rst_n"),
            uart_rx: net("uart_rx"),
            uart_tx: net("uart_tx"),
            i_req: net("ram_i_req"),
            i_addr: net("ram_i_addr"),
            i_ready: net("ram_i_ready"),
            i_rdata: net("ram_i_rdata"),
            d_req: net("ram_d_req"),
            d_we: net("ram_d_we"),
            d_addr: net("ram_d_addr"),
            d_be: net("ram_d_be"),
            d_wdata: net("ram_d_wdata"),
            d_ready: net("ram_d_ready"),
            d_rdata: net("ram_d_rdata"),
            pc: net("cpu.dbg_pc"),
            instret: net("cpu.minstret_r"),
        };
        let mut soc = Soc {
            sim,
            io,
            ram: vec![0; RAM_BYTES / 8],
            rx: Rx {
                last: true,
                ..Rx::default()
            },
            console: Vec::new(),
            cycles: 0,
            echo: std::env::var_os("RETICLE_RV64_SOC_ECHO").is_some(),
        };
        // Both RAM ports answer in the clock of the request, always.
        soc.sim.set(soc.io.i_ready, Logic::from_u64(1, 1));
        soc.sim.set(soc.io.d_ready, Logic::from_u64(1, 1));
        soc.sim.set(soc.io.uart_rx, Logic::from_u64(1, 1));
        soc.sim.set(soc.io.rst_n, Logic::from_u64(0, 1));
        soc.sim.step();
        soc.sim.step();
        soc.sim.set(soc.io.rst_n, Logic::from_u64(1, 1));
        soc
    }

    /// Copies a little-endian image into RAM at a byte offset.
    fn load(&mut self, offset: usize, bytes: &[u8]) {
        assert_eq!(offset % 8, 0);
        assert!(offset + bytes.len() <= RAM_BYTES, "the image does not fit");
        for (i, chunk) in bytes.chunks(8).enumerate() {
            let mut dword = [0u8; 8];
            dword[..chunk.len()].copy_from_slice(chunk);
            self.ram[offset / 8 + i] = u64::from_le_bytes(dword);
        }
    }

    fn get(&mut self, net: NetHandle) -> u64 {
        self.sim.get(net).to_u64().expect("two-state")
    }

    fn pc(&mut self) -> u64 {
        self.get(self.io.pc)
    }

    /// Instructions retired: the core's `minstret`, which nothing run
    /// here writes.
    fn instret(&mut self) -> u64 {
        self.get(self.io.instret)
    }

    /// Clocks and instructions per wall second since `start`, for the
    /// record.
    fn rate(&mut self, start: Instant) -> String {
        let secs = start.elapsed().as_secs_f64().max(1e-9);
        let instret = self.instret();
        format!(
            "{} clocks, {instret} instructions, in {secs:.1} s: {:.0} clocks and {:.0} \
             instructions a second, {:.3} instructions a clock",
            self.cycles,
            self.cycles as f64 / secs,
            instret as f64 / secs,
            instret as f64 / self.cycles.max(1) as f64
        )
    }

    /// One clock: answer whichever RAM ports ask, take the edge, sample
    /// the serial line.
    fn step(&mut self) {
        if self.get(self.io.i_req) != 0 {
            let addr = self.get(self.io.i_addr);
            let word = self.ram[(addr >> 3) as usize];
            self.sim.set(self.io.i_rdata, Logic::from_u64(word, 64));
        }
        if self.get(self.io.d_req) != 0 {
            let index = (self.get(self.io.d_addr) >> 3) as usize;
            if self.get(self.io.d_we) != 0 {
                let mask = lanes(self.get(self.io.d_be));
                let data = self.get(self.io.d_wdata);
                let cell = &mut self.ram[index];
                *cell = (*cell & !mask) | (data & mask);
            } else {
                let word = self.ram[index];
                self.sim.set(self.io.d_rdata, Logic::from_u64(word, 64));
            }
        }
        self.sim.step();
        self.cycles += 1;
        let level = self.get(self.io.uart_tx) != 0;
        if let Some(byte) = self.rx.sample(level) {
            self.console.push(byte);
            if self.echo {
                use std::io::Write;
                let mut out = std::io::stdout().lock();
                let _ = out.write_all(&[byte]);
                let _ = out.flush();
            }
        }
    }

    /// Runs until the console ends with `needle` or `limit` clocks have
    /// passed; true if it was found. (Both OpenSBI and a Linux TTY send
    /// a newline as CR LF, so a needle is best given without one.)
    fn run_until(&mut self, needle: &str, limit: u64) -> bool {
        let needle = needle.as_bytes();
        let mut seen = self.console.len();
        for _ in 0..limit {
            self.step();
            if self.console.len() != seen {
                seen = self.console.len();
                if self.console.ends_with(needle) {
                    return true;
                }
            }
        }
        false
    }

    fn console_text(&self) -> String {
        String::from_utf8_lossy(&self.console).into_owned()
    }
}

// ---------------------------------------------------------------------------
// The platform's wiring, with a program assembled here
// ---------------------------------------------------------------------------

mod rv {
    //! The few RV64 encodings the wiring program uses.
    pub(super) const T0: u32 = 5;
    pub(super) const T1: u32 = 6;
    pub(super) const T2: u32 = 7;
    pub(super) const A0: u32 = 10;
    pub(super) const A1: u32 = 11;
    pub(super) const T3: u32 = 28;
    pub(super) const T4: u32 = 29;
    pub(super) const T5: u32 = 30;
    pub(super) const T6: u32 = 31;
    pub(super) const MIP: u32 = 0x344;

    fn i(op: u32, rd: u32, f3: u32, rs1: u32, imm: i32) -> u32 {
        ((imm.cast_unsigned() & 0xFFF) << 20) | (rs1 << 15) | (f3 << 12) | (rd << 7) | op
    }
    fn s(f3: u32, rs1: u32, rs2: u32, imm: i32) -> u32 {
        let imm = imm.cast_unsigned();
        ((imm >> 5 & 0x7F) << 25)
            | (rs2 << 20)
            | (rs1 << 15)
            | (f3 << 12)
            | ((imm & 0x1F) << 7)
            | 0x23
    }
    pub(super) fn lui(rd: u32, imm20: u32) -> u32 {
        (imm20 << 12) | (rd << 7) | 0x37
    }
    pub(super) fn auipc(rd: u32, imm20: u32) -> u32 {
        (imm20 << 12) | (rd << 7) | 0x17
    }
    pub(super) fn addi(rd: u32, rs1: u32, imm: i32) -> u32 {
        i(0x13, rd, 0, rs1, imm)
    }
    pub(super) fn add(rd: u32, rs1: u32, rs2: u32) -> u32 {
        (rs2 << 20) | (rs1 << 15) | (rd << 7) | 0x33
    }
    pub(super) fn ld(rd: u32, rs1: u32, imm: i32) -> u32 {
        i(0x03, rd, 3, rs1, imm)
    }
    pub(super) fn lw(rd: u32, rs1: u32, imm: i32) -> u32 {
        i(0x03, rd, 2, rs1, imm)
    }
    pub(super) fn sd(rs2: u32, rs1: u32, imm: i32) -> u32 {
        s(3, rs1, rs2, imm)
    }
    pub(super) fn sw(rs2: u32, rs1: u32, imm: i32) -> u32 {
        s(2, rs1, rs2, imm)
    }
    pub(super) fn sb(rs2: u32, rs1: u32, imm: i32) -> u32 {
        s(0, rs1, rs2, imm)
    }
    /// `csrrs rd, csr, x0`: read a CSR.
    pub(super) fn csrr(rd: u32, csr: u32) -> u32 {
        (csr << 20) | (2 << 12) | (rd << 7) | 0x73
    }
    /// `jal x0, 0`: stay here.
    pub(super) const SPIN: u32 = 0x0000_006F;
}

/// Where the wiring program leaves its results: RAM + 0x1000.
const RESULTS: usize = 0x1000;

/// The wiring program, at the start of RAM. It stores, at `RESULTS`:
/// a0 and a1 as the ROM's stub left them, the first doubleword at a1
/// (read through the ROM's data port), `mip` after `msip` is set, `mip`
/// after `mtimecmp` is cleared, `mtime`, `mip` after the UART's THRE
/// interrupt is enabled through the PLIC, the ID context 0 claims, and
/// a 1 when it is done; and it sends `R` out of the UART.
fn wiring_program() -> Vec<u32> {
    use rv::*;
    vec![
        auipc(T1, 1), // t1 = RAM + 0x1000
        sd(A0, T1, 0),
        sd(A1, T1, 8),
        ld(T2, A1, 0),
        sd(T2, T1, 16),
        // CLINT at 0x0200_0000: msip, then mtimecmp, then mtime.
        lui(T0, 0x2000),
        addi(T3, 0, 1),
        sw(T3, T0, 0),
        csrr(T4, MIP),
        sd(T4, T1, 24),
        sw(0, T0, 0),
        lui(T5, 0x4),
        add(T5, T0, T5), // mtimecmp at +0x4000
        sd(0, T5, 0),
        csrr(T4, MIP),
        sd(T4, T1, 32),
        addi(T3, 0, -1),
        sd(T3, T5, 0),
        lui(T6, 0xC),
        add(T6, T0, T6),
        ld(T4, T6, -8), // mtime at +0xBFF8
        sd(T4, T1, 40),
        // PLIC at 0x0C00_0000: source 10 at priority 1, enabled for both
        // contexts, thresholds left at 0.
        lui(T0, 0xC000),
        addi(T3, 0, 1),
        sw(T3, T0, 40),
        lui(T5, 0x2),
        add(T5, T0, T5),
        addi(T3, 0, 1 << 10),
        sw(T3, T5, 0),
        sw(T3, T5, 0x80),
        // UART at 0x1000_0000: 8N1, then IER.ETBEI with THR empty.
        lui(T6, 0x10000),
        addi(T3, 0, 3),
        sb(T3, T6, 3),
        addi(T3, 0, 2),
        sb(T3, T6, 1),
        addi(0, 0, 0),
        addi(0, 0, 0),
        addi(0, 0, 0),
        addi(0, 0, 0),
        csrr(T4, MIP),
        sd(T4, T1, 48),
        lui(T5, 0x200),
        add(T5, T0, T5), // context 0's threshold and claim
        lw(T4, T5, 4),
        sd(T4, T1, 56),
        sb(0, T6, 1),
        sw(T4, T5, 4), // complete
        addi(T3, 0, i32::from(b'R')),
        sb(T3, T6, 0),
        addi(T3, 0, 1),
        sd(T3, T1, 64),
        SPIN,
    ]
}

#[test]
fn the_boot_rom_hands_over_and_every_interrupt_line_is_wired() {
    let Some(dir) = example() else { return };
    let design = soc_design(&dir);
    let mut soc = Soc::new(&design, &dir);
    let bytes: Vec<u8> = wiring_program()
        .iter()
        .flat_map(|w| w.to_le_bytes())
        .collect();
    soc.load(0, &bytes);
    let start = Instant::now();
    let found = soc.run_until("R", 20_000);
    println!("{}", soc.rate(start));
    let result = |k: usize| soc.ram[RESULTS / 8 + k];
    assert_eq!(
        result(8),
        1,
        "the program did not finish; pc {:#x}",
        soc.pc()
    );
    assert_eq!(result(0), 0, "a0 is the hart ID");
    assert_eq!(result(1), DTB_ADDR, "a1 is the device tree");
    assert_eq!(
        result(2) as u32,
        0xedfe_0dd0,
        "the device tree's magic, read through the ROM's data port"
    );
    assert_eq!(result(3), 1 << 3, "msip is mip.MSIP and nothing else");
    assert_eq!(
        result(4),
        1 << 7,
        "mtimecmp = 0 is mip.MTIP and nothing else"
    );
    assert!(result(5) > 0, "mtime counts");
    assert_eq!(
        result(6),
        (1 << 11) | (1 << 9),
        "the UART's interrupt reaches MEIP through context 0 and SEIP through context 1"
    );
    assert_eq!(result(7), 10, "context 0 claims the UART's source");
    assert!(found, "no `R` on uart_tx: {:?}", soc.console_text());
    assert_eq!(soc.console, b"R");
    assert_eq!(soc.rx.framing_errors, 0);
}

// ---------------------------------------------------------------------------
// Firmware built by tools/rv64_soc_build.sh
// ---------------------------------------------------------------------------

/// Where `tools/rv64_soc_build.sh` leaves what it builds.
fn software() -> PathBuf {
    if let Some(dir) = std::env::var_os("RETICLE_RV64_SOC_SW") {
        return PathBuf::from(dir);
    }
    let cache = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
        .unwrap_or_else(|| PathBuf::from(".cache"));
    cache.join("reticle/rv64-soc/out")
}

/// A built image, or `None` with what would make it.
fn image(name: &str, how: &str) -> Option<Vec<u8>> {
    let path = software().join(name);
    match fs::read(&path) {
        Ok(bytes) => Some(bytes),
        Err(_) => {
            println!(
                "skipping: {} is not built (run `{how}`, or set RETICLE_RV64_SOC_SW)",
                path.display()
            );
            None
        }
    }
}

/// This process's resident and peak memory, from `/proc/self/status`
/// where there is one.
fn memory_use() -> String {
    let status = fs::read_to_string("/proc/self/status").unwrap_or_default();
    let field = |name: &str| {
        status
            .lines()
            .find_map(|l| l.strip_prefix(name))
            .map_or("?".to_owned(), |v| v.trim().to_owned())
    };
    format!("VmRSS {}, VmHWM {}", field("VmRSS:"), field("VmHWM:"))
}

/// A clock limit from the environment, or the default.
fn limit(var: &str, default: u64) -> u64 {
    std::env::var(var)
        .ok()
        .and_then(|v| v.trim().replace('_', "").parse().ok())
        .unwrap_or(default)
}

/// OpenSBI to its test payload: 5.3 million clocks, which is six and a
/// half minutes of a release build here and longer in a debug one, so it
/// is not part of the default run.
#[test]
#[ignore = "runs for minutes: OpenSBI to its S-mode test payload"]
fn opensbi_prints_its_banner() {
    let Some(dir) = example() else { return };
    let Some(firmware) = image(
        "opensbi_test_payload.bin",
        "tools/rv64_soc_build.sh opensbi",
    ) else {
        return;
    };
    let design = soc_design(&dir);
    let mut soc = Soc::new(&design, &dir);
    soc.load(0, &firmware);
    let start = Instant::now();
    let cap = limit("RETICLE_RV64_SOC_CYCLES", 40_000_000);
    let found = soc.run_until("Test payload running", cap);
    println!("{}", soc.rate(start));
    let text = soc.console_text();
    println!("{text}");
    assert!(
        found,
        "no test payload output within {cap} clocks; pc {:#x}; console:\n{text}",
        soc.pc()
    );
    assert!(text.contains("OpenSBI v1.9"), "no banner:\n{text}");
    assert!(
        text.contains("Platform Name               : Reticle rv64_soc (simulation)"),
        "the banner does not name the device tree's model:\n{text}"
    );
    assert_eq!(soc.rx.framing_errors, 0);
}

/// OpenSBI with a Linux payload, booted until the initramfs's `/init`
/// prints its line: 23.0 million clocks, which was 28 minutes of a
/// release build here. `RETICLE_RV64_SOC_CYCLES` caps it (default 40
/// million); every `RETICLE_RV64_SOC_EVERY` clocks (default two million)
/// it prints the pc, the rate, how many of the engine's groups ran and
/// were skipped a clock, and the process's memory, which is how the
/// simulator's slowdown at the console handover was found.
#[test]
#[ignore = "runs for about half an hour: Linux to /init"]
fn linux_boots_to_init() {
    let Some(dir) = example() else { return };
    let Some(firmware) = image("opensbi_linux.bin", "tools/rv64_soc_build.sh") else {
        return;
    };
    let design = soc_design(&dir);
    let mut soc = Soc::new(&design, &dir);
    soc.load(0, &firmware);
    let cap = limit("RETICLE_RV64_SOC_CYCLES", 40_000_000);
    let start = Instant::now();
    let every = limit("RETICLE_RV64_SOC_EVERY", 2_000_000).max(1);
    let mut next = every;
    let mut found = false;
    let mut last = (soc.cycles, soc.sim.activity(), Instant::now());
    while soc.cycles < cap {
        if soc.run_until("reticle init: hello", next.min(cap) - soc.cycles) {
            found = true;
            break;
        }
        let pc = soc.pc();
        let rate = soc.rate(start);
        let (ran, skipped) = soc.sim.activity();
        let clocks = (soc.cycles - last.0).max(1) as f64;
        println!(
            "[pc {pc:#x}] {rate}; this stretch {:.0} clocks/s, groups run {:.1} and skipped \
             {:.1} a clock; {}",
            clocks / last.2.elapsed().as_secs_f64().max(1e-9),
            (ran - last.1.0) as f64 / clocks,
            (skipped - last.1.1) as f64 / clocks,
            memory_use()
        );
        last = (soc.cycles, (ran, skipped), Instant::now());
        next += every;
    }
    let text = soc.console_text();
    println!("{text}");
    println!("{}; {}", soc.rate(start), memory_use());
    assert!(text.contains("OpenSBI v1.9"), "no banner:\n{text}");
    assert!(
        found,
        "/init printed nothing within {cap} clocks; pc {:#x}",
        soc.pc()
    );
    assert!(
        text.contains("Run /init as init process\r\nreticle init: hello"),
        "init's line is not where the kernel started it:\n{text}"
    );
    assert_eq!(soc.rx.framing_errors, 0);
}
