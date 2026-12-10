//! `examples/rv64_soc`: the RV64 core, a CLINT, a PLIC, a 16550 and the
//! H.264 decoder from the IP library, a boot ROM holding the device tree,
//! and main memory answered from Rust — and how far real firmware gets on
//! it.
//!
//! | Test | What it shows | Needs |
//! |------|---------------|-------|
//! | `the_project_resolves_and_elaborates` | the manifest builds from the five library packages it names (and what they depend on) and `rtl/rv64_soc.v` | nothing |
//! | `the_two_engines_agree_on_the_whole_system` | the top module, decoder inside, on the event-driven and the compiled engine side by side, every net and memory element compared every clock: the core reads the decoder's ID and PARAMS, the decoder fetches from RAM through the arbiter, its interrupt reaches the core as PLIC source 11 | nothing |
//! | `the_core_decodes_h264_through_the_device` | `sw/h264_bare.c` on the core decodes a P stream through the decoder, interrupt-driven, and prints each frame's MD5, which matches ffmpeg's; the RAM stalls and the arbiter is checked every clock | a RISC-V GCC, or clang with `ld.lld` |
//! | `the_core_decodes_more_baseline_h264` (ignored) | the same for seven more streams | the same |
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
//! The simulator is the compiled two-state engine, on `rv64_soc` itself
//! where the decoder takes part and on `rv64_soc_base`, the system
//! without it, where it does not: the firmware tests run the base, whose
//! decoder window answers at once with zero. (Until the compiled engine
//! took asynchronous resets out of logic, the decoder ran on the
//! event-driven engine beside the base, joined to it every clock; `git
//! log` has that arrangement.) `the_two_engines_agree_on_the_whole_system`
//! is what shows the compiled engine runs the whole system as the
//! event-driven one does. Main
//! memory is 64 MiB in a `Vec<u64>` answering both RAM ports with no
//! wait state, or the data port with random ones where a test says so;
//! the core, the ROM and the devices are the RTL. Each test that runs the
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
use reticle::sim::{MemoryFiles, NetHandle, SimOptions, Simulator};
use reticle::source::SourceMap;
use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};

/// The walk that finds the IP library's manifests.
#[path = "library_walk/mod.rs"]
mod library_walk;

/// The RISC-V toolchain lookup the core's own tests use: a GCC built
/// for RISC-V, else clang with `ld.lld`.
#[path = "rv64imac_bench/mod.rs"]
mod bench;

mod jobs;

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

/// The module `rv64_soc` instantiates as `name`: the elaborator names a
/// module built with parameters `name$PARAM_value...`, so this is the
/// half of the system exactly as the whole one builds it.
fn half(design: &Design, name: &str) -> String {
    let found: Vec<&str> = design
        .modules
        .iter()
        .map(|(_, m)| m.name.as_str())
        .filter(|m| *m == name || m.starts_with(&format!("{name}$")))
        .collect();
    assert_eq!(found.len(), 1, "`{name}` is built {} ways", found.len());
    found[0].to_owned()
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
        owners[..7],
        [
            ("rv64imac", "rtl/rv64imac_expand.v"),
            ("rv64imac", "rtl/rv64imac_muldiv.v"),
            ("rv64imac", "rtl/rv64imac_tlb.v"),
            ("rv64imac", "rtl/rv64imac.v"),
            ("riscv_clint", "rtl/riscv_clint.v"),
            ("riscv_plic", "rtl/riscv_plic.v"),
            ("uart16550", "rtl/uart16550.v"),
        ]
    );
    // The decoder's packages, deepest first, each with whatever sources
    // its own manifest lists (which this test does not pin: they are
    // those packages' business).
    let mut packages: Vec<&str> = owners.iter().map(|(owner, _)| *owner).collect();
    packages.dedup();
    assert_eq!(
        packages,
        [
            "rv64imac",
            "riscv_clint",
            "riscv_plic",
            "uart16550",
            "sdram_burst",
            "h264_inter",
            "h264_parse",
            "h264_recon",
            "h264_dec",
            "h264_accel",
            "rv64_soc",
        ]
    );
    assert_eq!(
        owners
            .iter()
            .filter(|(owner, _)| *owner == "rv64_soc")
            .count(),
        1,
        "the user's only HDL is rtl/rv64_soc.v; everything else is the library"
    );
    assert_eq!(owners.last(), Some(&("rv64_soc", "rtl/rv64_soc.v")));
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
/// count, on the compiled engine: `rv64_soc`, decoder inside, or
/// `rv64_soc_base` with the decoder absent.
struct Soc<'d> {
    sim: CompiledSim<'d>,
    io: Io,
    ram: Vec<u64>,
    rx: Rx,
    console: Vec<u8>,
    cycles: u64,
    /// Echo the console to stdout as it arrives.
    echo: bool,
    join: Join,
    /// The decoder is inside (`rv64_soc`), not absent (`rv64_soc_base`).
    decoder: bool,
    /// Transfers on the decoder's master port, and how many were writes.
    transfers: u64,
    writes: u64,
    /// Wait states on the RAM data port, if any.
    stall: Option<Stall>,
}

/// The nets between `rv64_soc_base` and the decoder: the base's `h264_*`
/// ports, which in `rv64_soc` are wires of the same names. With no
/// decoder they are answered as nothing is: an access to the window at
/// once, reading zero, writes dropped, the master port and the interrupt
/// idle. That is what the firmware tests run with; none of that firmware
/// touches the device.
struct Join {
    s_req: NetHandle,
    s_rdata: NetHandle,
    s_ready: NetHandle,
    m_req: NetHandle,
    m_we: NetHandle,
    m_addr: NetHandle,
    m_wdata: NetHandle,
    m_be: NetHandle,
    m_ready: NetHandle,
    irq: NetHandle,
    /// The arbiter's view, for checking its policy: who asks for RAM, and
    /// who has the port, one bit a master (0 the core, 1 the decoder).
    arb_req: NetHandle,
    arb_gnt: NetHandle,
}

impl Join {
    /// `base` is the path from the top to `rv64_soc_base`'s instance,
    /// empty or `base.`.
    fn new(sim: &CompiledSim<'_>, base: &str) -> Join {
        let net = |name: &str| {
            let path = format!("{}.{name}", sim.top_name());
            sim.net(&path).unwrap_or_else(|| panic!("no net {path}"))
        };
        Join {
            s_req: net("h264_s_req"),
            s_rdata: net("h264_s_rdata"),
            s_ready: net("h264_s_ready"),
            m_req: net("h264_m_req"),
            m_we: net("h264_m_we"),
            m_addr: net("h264_m_addr"),
            m_wdata: net("h264_m_wdata"),
            m_be: net("h264_m_be"),
            m_ready: net("h264_m_ready"),
            irq: net("h264_irq"),
            arb_req: net(&format!("{base}arb.req")),
            arb_gnt: net(&format!("{base}arb.gnt")),
        }
    }

    /// The decoder's outputs, which are the base's inputs, with their
    /// widths: what the testbench drives when the decoder is absent.
    fn outputs(&self) -> [(NetHandle, u32); 8] {
        [
            (self.s_rdata, 64),
            (self.s_ready, 1),
            (self.m_req, 1),
            (self.m_we, 1),
            (self.m_addr, 64),
            (self.m_wdata, 64),
            (self.m_be, 8),
            (self.irq, 1),
        ]
    }
}

/// Wait states on the RAM data port: three clocks in ten refused, at
/// random, and the port's rules checked every clock. Also, for each
/// master, how many transfers of others it has waited through while
/// asking, now and at worst.
#[derive(Default)]
struct Stall {
    rng: u64,
    /// The request refused last clock: (address, we, be, wdata).
    held: Option<(u64, u64, u64, u64)>,
    waited: Vec<u64>,
    worst: Vec<u64>,
    refused: u64,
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
    /// The system without the decoder: what the firmware tests run.
    fn new(design: &'d Design, dir: &Path) -> Soc<'d> {
        Soc::with(design, dir, false, None)
    }

    /// `rv64_soc` on the compiled engine if `decoder`, else
    /// `rv64_soc_base`, with the RAM data port refusing three clocks in
    /// ten if `stall_seed` is given.
    fn with(design: &'d Design, dir: &Path, decoder: bool, stall_seed: Option<u64>) -> Soc<'d> {
        let mut files = MemoryFiles::new();
        files.insert("sw/bootrom.hex", read(dir, "sw/bootrom.hex"));
        let top = if decoder { "rv64_soc" } else { "rv64_soc_base" };
        let base = if decoder { "base." } else { "" };
        let sim = CompiledSim::new(
            design,
            CompileOptions {
                top: Some(half(design, top)),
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
            pc: net(&format!("{base}cpu.dbg_pc")),
            instret: net(&format!("{base}cpu.minstret_r")),
        };
        let join = Join::new(&sim, base);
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
            join,
            decoder,
            transfers: 0,
            writes: 0,
            stall: stall_seed.map(|seed| Stall {
                rng: seed | 1,
                ..Stall::default()
            }),
        };
        // Both RAM ports answer in the clock of the request, unless the
        // data port is told to stall.
        soc.sim.set(soc.io.i_ready, Logic::from_u64(1, 1));
        soc.sim.set(soc.io.d_ready, Logic::from_u64(1, 1));
        soc.sim.set(soc.io.uart_rx, Logic::from_u64(1, 1));
        if !decoder {
            for (n, w) in soc.join.outputs() {
                soc.sim.set(n, Logic::from_u64(0, w));
            }
        }
        soc.sim.set(soc.io.rst_n, Logic::from_u64(0, 1));
        soc.sim.run_cycles(2);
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

    /// One clock: answer whichever RAM ports ask (and the decoder's
    /// window, if the decoder is absent), take the edge, sample the
    /// serial line.
    fn step(&mut self) {
        if self.get(self.io.i_req) != 0 {
            let addr = self.get(self.io.i_addr);
            let word = self.ram[(addr >> 3) as usize];
            self.sim.set(self.io.i_rdata, Logic::from_u64(word, 64));
        }
        if self.get(self.io.d_req) != 0 {
            let req = (
                self.get(self.io.d_addr),
                self.get(self.io.d_we),
                self.get(self.io.d_be),
                self.get(self.io.d_wdata),
            );
            let answer = match &mut self.stall {
                None => true,
                Some(st) => {
                    if let Some(held) = st.held {
                        assert_eq!(
                            held, req,
                            "clock {}: the RAM data port's request changed before its ready",
                            self.cycles
                        );
                    }
                    st.rng ^= st.rng << 13;
                    st.rng ^= st.rng >> 7;
                    st.rng ^= st.rng << 17;
                    let ok = st.rng % 10 >= 3;
                    st.held = (!ok).then_some(req);
                    st.refused += u64::from(!ok);
                    ok
                }
            };
            if self.stall.is_some() {
                self.sim
                    .set(self.io.d_ready, Logic::from_u64(u64::from(answer), 1));
            }
            if answer {
                let index = (req.0 >> 3) as usize;
                if req.1 != 0 {
                    let mask = lanes(req.2);
                    let cell = &mut self.ram[index];
                    *cell = (*cell & !mask) | (req.3 & mask);
                } else {
                    let word = self.ram[index];
                    self.sim.set(self.io.d_rdata, Logic::from_u64(word, 64));
                }
                if self.stall.is_some() {
                    self.arbiter_fairness();
                }
            }
        } else if let Some(st) = &self.stall {
            assert!(
                st.held.is_none(),
                "clock {}: the RAM data port withdrew a request before its ready",
                self.cycles
            );
        }
        if self.decoder {
            if self.get(self.join.m_req) & self.get(self.join.m_ready) != 0 {
                self.transfers += 1;
                self.writes += self.get(self.join.m_we);
            }
        } else {
            let req = self.get(self.join.s_req);
            self.sim.set(self.join.s_ready, Logic::from_u64(req, 1));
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

    /// At a transfer on the RAM data port, requires exactly one master to
    /// have the port and to be asking, counts for every other asking
    /// master one more transfer waited through, and requires the
    /// arbiter's promise: with N masters, never more than N - 1.
    fn arbiter_fairness(&mut self) {
        let n = self.sim.get(self.join.arb_req).width() as usize;
        let req = self.get(self.join.arb_req);
        let gnt = self.get(self.join.arb_gnt);
        let cycles = self.cycles;
        assert!(
            gnt.count_ones() == 1 && req & gnt == gnt,
            "clock {cycles}: a transfer with grant {gnt:#b} and requests {req:#b}"
        );
        let st = self.stall.as_mut().expect("stalling");
        st.waited.resize(n, 0);
        st.worst.resize(n, 0);
        for k in 0..n {
            st.waited[k] = if gnt >> k & 1 == 1 || req >> k & 1 == 0 {
                0
            } else {
                st.waited[k] + 1
            };
            st.worst[k] = st.worst[k].max(st.waited[k]);
            assert!(
                st.waited[k] < n as u64,
                "clock {cycles}: master {k} waited through {} transfers of the others",
                st.waited[k]
            );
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
    pub(super) fn andi(rd: u32, rs1: u32, imm: i32) -> u32 {
        i(0x13, rd, 7, rs1, imm)
    }
    pub(super) fn slli(rd: u32, rs1: u32, shamt: i32) -> u32 {
        i(0x13, rd, 1, rs1, shamt)
    }
    pub(super) fn srli(rd: u32, rs1: u32, shamt: i32) -> u32 {
        i(0x13, rd, 5, rs1, shamt)
    }
    /// `beq rs1, rs2, offset`, the offset in bytes from this instruction.
    pub(super) fn beq(rs1: u32, rs2: u32, offset: i32) -> u32 {
        let o = offset.cast_unsigned();
        ((o >> 12 & 1) << 31)
            | ((o >> 5 & 0x3F) << 25)
            | (rs2 << 20)
            | (rs1 << 15)
            | ((o >> 1 & 0xF) << 8)
            | ((o >> 11 & 1) << 7)
            | 0x63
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
// The RAM arbiter, alone, at more shapes than the system has
// ---------------------------------------------------------------------------

/// `rv64_soc_ram_arbiter` at `N` masters, priority master `PRIO` (`N` for
/// none) and `RUN`, out of `rtl/rv64_soc.v` alone.
fn arbiter_design(dir: &Path, n: u32, prio: u32, run: u32) -> Design {
    let text = read(dir, "rtl/rv64_soc.v");
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let id = map.add("rtl/rv64_soc.v", &text).expect("the source fits");
    let file = parse_source(
        &mut map,
        id,
        Dialect::Verilog2005,
        &mut NoIncludes,
        &mut diags,
    );
    let options = ElabOptions::new(Dialect::Verilog2005)
        .with_top("rv64_soc_ram_arbiter")
        .with_param("N", n.to_string())
        .with_param("PRIO", prio.to_string())
        .with_param("RUN", run.to_string());
    let design = elaborate(&[&file], &options, &mut diags);
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    design.expect("the arbiter elaborates")
}

/// The arbiter's promise to each master (`rv64_soc_ram_arbiter`), in
/// transfers of the others a master waits through once it asks: N - 1
/// round robin; with a priority master first for `run` transfers in a
/// row, one for it and (N - 2) + `run` * (N - 1) for each other.
fn arbiter_bound(n: u64, prio: Option<u64>, run: u64, master: u64) -> u64 {
    match prio {
        None => n - 1,
        Some(p) if p == master => 1,
        Some(_) => (n - 2) + run * (n - 1),
    }
}

/// The arbiter's policy written again from its comment, as a model the
/// test steps beside the RTL: which master it grants this clock.
struct ArbiterModel {
    n: usize,
    prio: Option<usize>,
    run_max: u64,
    held: Option<usize>,
    /// The master other than `prio` that had the last of their transfers.
    last: usize,
    run: u64,
    park: bool,
}

impl ArbiterModel {
    fn grant(&self, req: u64) -> Option<usize> {
        if self.held.is_some() {
            return self.held;
        }
        let asks = |k: usize| req >> k & 1 == 1;
        let others = (0..self.n).any(|k| Some(k) != self.prio && asks(k));
        if let Some(p) = self.prio
            && asks(p)
            && (self.run < self.run_max || !others)
        {
            return Some(p);
        }
        if self.park && self.run < self.run_max {
            return None;
        }
        (1..=self.n)
            .map(|d| (self.last + d) % self.n)
            .find(|&k| Some(k) != self.prio && asks(k))
    }

    /// The clock's outcome: `granted` asked and the RAM answered or not.
    fn edge(&mut self, granted: Option<usize>, answered: bool) {
        let Some(k) = granted else {
            self.park = false;
            return;
        };
        self.held = (!answered).then_some(k);
        let p_xfer = answered && Some(k) == self.prio;
        if answered && !p_xfer {
            self.last = k;
            self.run = 0;
        } else if p_xfer && self.run < self.run_max {
            self.run += 1;
        }
        self.park = p_xfer;
    }
}

/// The arbiter at three and four masters, round robin and with a priority
/// master, on the compiled engine: every master asks at random and holds
/// each request until its `ready`, the RAM refuses at random, and every
/// clock the test requires the grant the model of the policy
/// (`ArbiterModel`) gives — one asking master, or none when none asks
/// or the clock is parked for the priority master — that the RAM port
/// carries exactly the granted master's fields, and that only that master
/// sees `ready`. At every transfer it requires each master's promise
/// (`arbiter_bound`): N - 1 transfers of the others at most round robin;
/// with a priority master, one for it and (N - 2) + RUN * (N - 1) for the
/// rest. It also requires the round-robin bound to be reached by every
/// master, the priority master's bound to be reached, and the others to
/// wait through more than RUN — so that a policy stricter than it claims,
/// or a test too gentle to load it, is noticed.
///
/// Would catch: a master starved, the priority master passed over or
/// given more than its run, the park missing or kept, a grant moved under
/// a waiting request, a field from the wrong master. Would not catch:
/// anything about the masters this system really has; the decoding and
/// GPU tests check the bounds on the real ones, and the margin test the
/// policy's purpose.
#[test]
fn the_ram_arbiter_keeps_its_policy_for_any_number_of_masters() {
    let Some(dir) = example() else { return };
    // (N, PRIO, RUN): PRIO = N is round robin.
    for (n, prio, run) in [(3u32, 3u32, 16u32), (4, 4, 16), (3, 2, 4), (4, 1, 3)] {
        let design = arbiter_design(&dir, n, prio, run);
        let mut sim = CompiledSim::new(
            &design,
            CompileOptions {
                zero_init: true,
                ..CompileOptions::default()
            },
        )
        .unwrap_or_else(|_| panic!("the arbiter is not eligible for compiled mode"));
        let net = |name: &str| {
            let path = format!("{}.{name}", sim.top_name());
            sim.net(&path).unwrap_or_else(|| panic!("no net {path}"))
        };
        let [rst_n, req, we, addr, be, wdata, ready, gnt] =
            ["rst_n", "req", "we", "addr", "be", "wdata", "ready", "gnt"].map(net);
        let [ram_req, ram_we, ram_addr, ram_be, ram_wdata, ram_ready] = [
            "ram_req",
            "ram_we",
            "ram_addr",
            "ram_be",
            "ram_wdata",
            "ram_ready",
        ]
        .map(net);
        let nu = n as usize;
        let prio = (prio < n).then_some(prio as usize);
        let w = |v: u64, bits: u32| Logic::from_u64(v, bits);
        // A packed bus, master 0 in the low bits.
        let wide = |vals: &[u64], bits: u32| {
            let parts: Vec<Logic> = vals.iter().rev().map(|v| w(*v, bits)).collect();
            Logic::concat_all(&parts)
        };
        sim.set(rst_n, w(0, 1));
        sim.step();
        sim.set(rst_n, w(1, 1));
        let mut rng = 0x2545_f491_4f6c_dd1d_u64 ^ u64::from(n) ^ u64::from(run) << 8;
        let mut next = move || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            rng
        };
        let mut model = ArbiterModel {
            n: nu,
            prio,
            run_max: u64::from(run),
            held: None,
            last: nu - 1,
            run: 0,
            park: false,
        };
        // Each master's request, if it has one: (we, addr, be, wdata).
        let mut pending: Vec<Option<(u64, u64, u64, u64)>> = vec![None; nu];
        let mut waited = vec![0u64; nu];
        let mut worst = vec![0u64; nu];
        let mut transfers = vec![0u64; nu];
        let mut parked = 0u64;
        for clock in 0..40_000u64 {
            for (k, p) in pending.iter_mut().enumerate() {
                // The priority master asks more, so that it runs.
                let chance = if Some(k) == prio { 8 } else { 4 };
                if p.is_none() && next() % chance != 0 {
                    *p = Some((
                        next() & 1,
                        (next() % (1 << 23)) << 3,
                        next() & 0xFF,
                        next() ^ k as u64,
                    ));
                }
            }
            let field = |f: fn(&(u64, u64, u64, u64)) -> u64| -> Vec<u64> {
                pending.iter().map(|p| p.as_ref().map_or(0, f)).collect()
            };
            let r: u64 = (0..nu)
                .filter(|&k| pending[k].is_some())
                .map(|k| 1 << k)
                .sum();
            sim.set(req, w(r, n));
            sim.set(we, wide(&field(|p| p.0), 1));
            sim.set(addr, wide(&field(|p| p.1), 26));
            sim.set(be, wide(&field(|p| p.2), 8));
            sim.set(wdata, wide(&field(|p| p.3), 64));
            let answer = next() % 10 >= 3;
            sim.set(ram_ready, w(u64::from(answer), 1));
            let get = |sim: &mut CompiledSim<'_>, h| sim.get(h).to_u64().expect("two-state");
            let g = get(&mut sim, gnt);
            let want = model.grant(r);
            assert_eq!(
                g,
                want.map_or(0, |k| 1 << k),
                "clock {clock}: grant {g:#b} for requests {r:#b}, not the policy's"
            );
            let Some(k) = want else {
                assert_eq!(
                    get(&mut sim, ram_req),
                    0,
                    "clock {clock}: a request from nobody"
                );
                parked += u64::from(r != 0);
                model.edge(None, answer);
                sim.step();
                continue;
            };
            let p = pending[k].expect("asking");
            assert_eq!(get(&mut sim, ram_req), 1);
            assert_eq!(
                (
                    get(&mut sim, ram_we),
                    get(&mut sim, ram_addr),
                    get(&mut sim, ram_be),
                    get(&mut sim, ram_wdata)
                ),
                p,
                "clock {clock}: the RAM port does not carry master {k}'s request"
            );
            assert_eq!(
                get(&mut sim, ready),
                if answer { g } else { 0 },
                "clock {clock}: ready"
            );
            if answer {
                pending[k] = None;
                transfers[k] += 1;
                for j in 0..nu {
                    waited[j] = if j == k || r >> j & 1 == 0 {
                        0
                    } else {
                        waited[j] + 1
                    };
                    worst[j] = worst[j].max(waited[j]);
                    let bound = arbiter_bound(
                        u64::from(n),
                        prio.map(|p| p as u64),
                        u64::from(run),
                        j as u64,
                    );
                    assert!(
                        waited[j] <= bound,
                        "clock {clock}: master {j} waited through {} transfers, more than its \
                         {bound}",
                        waited[j]
                    );
                }
            }
            model.edge(Some(k), answer);
            sim.step();
        }
        println!(
            "{n} masters, priority {prio:?}, run {run}: transfers {transfers:?}, most transfers \
             waited through {worst:?}, {parked} parked clocks with a request"
        );
        match prio {
            None => assert!(
                worst.iter().all(|&x| x == u64::from(n) - 1),
                "the bound N - 1 was not reached by every master: {worst:?}"
            ),
            Some(p) => {
                assert_eq!(worst[p], 1, "the priority master's bound was not reached");
                assert!(parked > 0, "no clock was parked");
                assert!(
                    (0..nu).all(|j| j == p || worst[j] > u64::from(run)),
                    "a master never waited through more than one run: {worst:?}"
                );
            }
        }
    }
}

// ---------------------------------------------------------------------------
// The whole system, decoder inside, on both engines
// ---------------------------------------------------------------------------

/// A program for the whole system: it stores, at `RESULTS`, the
/// decoder's ID and PARAMS read by the core; enables the decoder's PLIC
/// source (11) for context 0 and its FETCHED interrupt; points it at 8
/// bytes in RAM and starts a chunk (not the last, so the decoder just
/// waits for more); spins until `mip.MEIP`; then stores a 1, BS_ADDR
/// (which the fetch advances), PEND, the ID context 0 claims; resets the
/// decoder through `CTRL.RESET` and waits for that to end, storing PEND
/// after it at 56; and stores a 1 at 48 when it is done.
fn joined_program() -> Vec<u32> {
    use rv::*;
    vec![
        auipc(T1, 1),     // t1 = RAM + 0x1000
        lui(T0, 0x10010), // t0 = the decoder's registers
        ld(T2, T0, 0),    // ID
        sd(T2, T1, 0),
        ld(T2, T0, 0x58), // PARAMS
        sd(T2, T1, 8),
        lui(T3, 0xC000), // the PLIC: source 11 at priority 1, for context 0
        addi(T4, 0, 1),
        sw(T4, T3, 44),
        lui(T5, 0x2),
        add(T5, T3, T5),
        slli(T4, T4, 11),
        sw(T4, T5, 0),
        addi(T4, 0, 2), // EN = FETCHED
        sd(T4, T0, 0x20),
        addi(T6, T1, 0x100), // BS_ADDR = RAM + 0x1100
        sd(T6, T0, 0x28),
        addi(T4, 0, 8), // BS_LEN = 8
        sd(T4, T0, 0x30),
        addi(T4, 0, 1), // CTRL = START
        sd(T4, T0, 0x08),
        csrr(T4, MIP), // spin until MEIP
        srli(T4, T4, 11),
        andi(T4, T4, 1),
        beq(T4, 0, -12),
        sd(T4, T1, 16),
        ld(T2, T0, 0x28), // BS_ADDR, advanced
        sd(T2, T1, 24),
        ld(T2, T0, 0x18), // PEND
        sd(T2, T1, 32),
        lui(T5, 0xC200), // context 0's claim
        lw(T4, T5, 4),
        sd(T4, T1, 40),
        sw(T4, T5, 4),  // complete
        addi(T4, 0, 2), // CTRL = RESET: the decoder's reset, out of logic
        sd(T4, T0, 0x08),
        ld(T2, T0, 0x08), // wait for CTRL[1] to fall
        andi(T2, T2, 2),
        beq(T2, 0, 8),
        beq(0, 0, -12),
        ld(T2, T0, 0x18), // PEND, which the reset clears
        sd(T2, T1, 56),
        addi(T4, 0, 1),
        sd(T4, T1, 48),
        SPIN,
    ]
}

/// A value with every `x` and `z` bit read as zero.
fn two_state(value: &Logic) -> Logic {
    let words: Vec<u64> = value
        .value_words()
        .iter()
        .zip(value.unknown_words())
        .map(|(v, u)| v & !u)
        .collect();
    let unknown = vec![0u64; words.len()];
    Logic::from_planes(value.width(), value.is_signed(), words, unknown)
}

/// The whole of `rv64_soc`, decoder inside, on both engines side by
/// side: the event-driven one, which is the reference, and the compiled
/// one, which the decoding tests run on. The core reaches the decoder's
/// registers, the decoder fetches from RAM through the arbiter, and its
/// interrupt reaches the core through the PLIC, then the core resets the
/// decoder through `CTRL.RESET` (`dec_run` falls at an edge, and with it
/// the decoder's reset `rst_n & dec_run`), while every net and
/// every memory element of the system is compared between the two
/// engines every clock, before the edge; both are answered from one RAM.
///
/// The decoder's reset is `rst_n & dec_run`, logic, and the decoder
/// holds memories its resets clear (`h264_residual`'s DC coefficients):
/// what the compiled engine refused until it ran resets after the settle.
/// The comparison starts from the event simulator's time zero with every
/// unknown bit cleared, as `tests/sim_compiled.rs` starts.
///
/// Would catch: the compiled engine computing anything in the system
/// differently from the event-driven one in these clocks; the register
/// window at the wrong address or decoded short, a decoder port left
/// unconnected or crossed in the top, the interrupt on a PLIC source
/// other than 11, the arbiter never granting the decoder, the decoder
/// built at parameters other than `SOC_PARAMS`. Would not catch: a
/// difference only a decoded picture, a reset in the middle of a picture or a
/// longer run reaches (the decoding tests compare every frame with
/// ffmpeg's instead), or anything both engines get wrong alike.
#[test]
fn the_two_engines_agree_on_the_whole_system() {
    let Some(dir) = example() else { return };
    let design = soc_design(&dir);
    let top = half(&design, "rv64_soc");
    let files = || {
        let mut f = MemoryFiles::new();
        f.insert("sw/bootrom.hex", read(&dir, "sw/bootrom.hex"));
        f
    };
    let mut fast = CompiledSim::new(
        &design,
        CompileOptions {
            top: Some(top.clone()),
            zero_init: true,
            files: Some(Box::new(files())),
            ..CompileOptions::default()
        },
    )
    .unwrap_or_else(|p| panic!("rv64_soc is not eligible for compiled mode: {p:?}"));
    let mut event = Simulator::new(
        &design,
        SimOptions {
            top: Some(top),
            files: Some(Box::new(files())),
            ..SimOptions::default()
        },
    )
    .unwrap_or_else(|d| panic!("rv64_soc does not simulate: {d:?}"));
    event.run_until(0);
    let nets = event.nets();
    for (_, h) in &nets {
        let v = two_state(&event.get(*h));
        event.set(*h, v);
    }
    let mems: Vec<_> = event
        .memories()
        .into_iter()
        .zip(fast.memories())
        .map(|((name, e), (_, f))| (name, e, f))
        .collect();
    for (_, e, _) in &mems {
        for k in 0..event.mem_len(*e) as u64 {
            if let Some(v) = event.get_mem(*e, k) {
                event.set_mem(*e, k, two_state(&v));
            }
        }
    }
    event.run_for(1);
    for (_, h) in &nets {
        if fast.is_settable(*h) {
            fast.set(*h, event.get(*h));
        }
    }
    for (_, e, f) in &mems {
        for k in 0..event.mem_len(*e) as u64 {
            if let Some(v) = event.get_mem(*e, k) {
                fast.set_mem(*f, k, v);
            }
        }
    }
    let net = |name: &str| {
        let path = format!("{}.{name}", fast.top_name());
        fast.net(&path).unwrap_or_else(|| panic!("no net {path}"))
    };
    let clk = net("clk");
    let [rst_n, uart_rx, i_req, i_addr, i_ready, i_rdata] = [
        "rst_n",
        "uart_rx",
        "ram_i_req",
        "ram_i_addr",
        "ram_i_ready",
        "ram_i_rdata",
    ]
    .map(net);
    let [d_req, d_we, d_addr, d_be, d_wdata, d_ready, d_rdata] = [
        "ram_d_req",
        "ram_d_we",
        "ram_d_addr",
        "ram_d_be",
        "ram_d_wdata",
        "ram_d_ready",
        "ram_d_rdata",
    ]
    .map(net);
    let mut ram = vec![0u64; 0x2000 / 8];
    for (k, w) in joined_program().chunks(2).enumerate() {
        ram[k] = u64::from(w[0]) | u64::from(*w.get(1).unwrap_or(&0)) << 32;
    }
    ram[0x1100 / 8] = 0x0000_0001_0000_0000; // eight bytes for the fetch
    let both = |event: &mut Simulator<'_>, fast: &mut CompiledSim<'_>, n: NetHandle, v: Logic| {
        event.set(n, v.clone());
        fast.set(n, v);
    };
    let one = |v: u64| Logic::from_u64(v, 1);
    for n in [i_ready, d_ready, uart_rx] {
        both(&mut event, &mut fast, n, one(1));
    }
    event.set(clk, one(0));
    let edge = |event: &mut Simulator<'_>, fast: &mut CompiledSim<'_>| {
        event.run_for(4);
        event.set(clk, one(1));
        event.run_for(5);
        event.set(clk, one(0));
        fast.step();
    };
    both(&mut event, &mut fast, rst_n, one(0));
    edge(&mut event, &mut fast);
    edge(&mut event, &mut fast);
    both(&mut event, &mut fast, rst_n, one(1));
    let get = |fast: &mut CompiledSim<'_>, n: NetHandle| fast.get(n).to_u64().expect("two-state");
    let start = Instant::now();
    let mut clocks: u32 = 0;
    let mut compared = 0u64;
    while clocks < 4_000 && ram[RESULTS / 8 + 6] != 1 {
        if get(&mut fast, i_req) != 0 {
            let at = get(&mut fast, i_addr) as usize / 8;
            let v = Logic::from_u64(*ram.get(at).unwrap_or(&0), 64);
            both(&mut event, &mut fast, i_rdata, v);
        }
        if get(&mut fast, d_req) != 0 {
            let at = get(&mut fast, d_addr) as usize / 8;
            assert!(at < ram.len(), "a data access at RAM + {:#x}", at * 8);
            if get(&mut fast, d_we) != 0 {
                let mask = lanes(get(&mut fast, d_be));
                ram[at] = (ram[at] & !mask) | (get(&mut fast, d_wdata) & mask);
            } else {
                both(&mut event, &mut fast, d_rdata, Logic::from_u64(ram[at], 64));
            }
        }
        event.run_for(1);
        for (name, h) in &nets {
            let want = event.get(*h);
            if want.width() == 0 || *h == clk {
                continue;
            }
            let got = fast.get(*h);
            assert!(
                !want.has_unknown() && want.value_words() == got.value_words(),
                "clock {clocks}: {name} is {want} on the event-driven engine, {got} compiled"
            );
            compared += 1;
        }
        for (name, e, f) in &mems {
            for k in 0..event.mem_len(*e) as u64 {
                let want = event.get_mem(*e, k).expect("in range");
                let got = fast.get_mem(*f, k).expect("in range");
                assert!(
                    !want.has_unknown() && want.value_words() == got.value_words(),
                    "clock {clocks}: {name}[{k}] is {want} on the event-driven engine, {got} \
                     compiled"
                );
                compared += 1;
            }
        }
        edge(&mut event, &mut fast);
        clocks += 1;
    }
    let secs = start.elapsed().as_secs_f64();
    println!(
        "{clocks} clocks of the whole system on both engines, {} nets and {} memories, \
         {compared} values compared, in {secs:.1} s",
        nets.len(),
        mems.len()
    );
    let result = |k: usize| ram[RESULTS / 8 + k];
    assert_eq!(
        result(6),
        1,
        "the program did not finish in {clocks} clocks"
    );
    assert_eq!(
        result(0),
        SOC_ID,
        "the core reads the decoder's ID at 0x1001_0000"
    );
    assert_eq!(
        result(1),
        SOC_PARAMS,
        "the decoder is built at the SoC's parameters"
    );
    assert_eq!(result(2), 1, "MEIP");
    assert_eq!(
        result(3),
        0x8000_1108,
        "the decoder fetched the 8 bytes through the arbiter"
    );
    assert_eq!(result(4) & 0xF, 2, "PEND is FETCHED and nothing else");
    assert_eq!(result(5), 11, "context 0 claims the decoder's source");
    assert_eq!(result(7), 0, "PEND after the decoder's reset");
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

// ---------------------------------------------------------------------------
// The decoder, driven by a program on the core
// ---------------------------------------------------------------------------

/// Where `sw/h264_bare.c` looks for the stream (`STREAM_BOX`): RAM +
/// 16 MiB, a doubleword "H264STRM", a doubleword length, the bytes.
const STREAM_BOX: usize = 0x0100_0000;

/// `h264_accel`'s ID: "H264", interface 0.1.
const SOC_ID: u64 = 0x0001_4832_3634;
/// `rv64_soc_h264`'s parameters as `PARAMS` reads them: `MAX_W_MBS` 20,
/// `TW` 10, `TH` 8, `NSLOT` 6, `REORDER` 16, `AW` 32, `EOS_WAIT` 4096.
const SOC_PARAMS: u64 = 0x1000_2010_0608_0a14;
/// `LAYOUT` at those: 24 luma rows, 8 for each chroma plane, 40 a frame,
/// 3 and 2 tile-quads across.
const SOC_LAYOUT: u64 = 0x0203_0028_0008_0018;
/// And `REGION`: six slots of 40 rows of 4 KiB, 960 KiB.
const SOC_REGION: u64 = 6 * 40 * 4096;

/// `sw/h264_bare.c` compiled and linked at the start of RAM, as bytes
/// from 0x8000_0000; `None` (and why) without a RISC-V toolchain.
fn h264_program(dir: &Path) -> Option<Vec<u8>> {
    let tools = bench::tools()?;
    let work = scratch("h264-bare");
    let elf = work.join("h264_bare.elf");
    let mut cc = Command::new(&tools.cc);
    cc.args(&tools.base)
        .args([
            "-march=rv64imac_zicsr",
            "-mabi=lp64",
            "-mcmodel=medany",
            "-O2",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-ffreestanding",
            "-fno-builtin",
            "-nostdlib",
            "-nostartfiles",
            "-static",
            "-T",
        ])
        .arg(dir.join("sw/h264_bare.ld"))
        .arg("-o")
        .arg(&elf)
        .arg(dir.join("sw/h264_bare.S"))
        .arg(dir.join("sw/h264_bare.c"));
    run(&mut cc).unwrap_or_else(|e| panic!("sw/h264_bare.c does not build:\n{e}"));
    let image = bench::Image::of(&tools, &elf).unwrap_or_else(|e| panic!("{e}"));
    println!(
        "sw/h264_bare.c: {} bytes, built with {}",
        image.bytes.len(),
        tools.version
    );
    let _ = fs::remove_dir_all(&work);
    Some(image.bytes)
}

/// A stream of `testdata/ip/h264` and ffmpeg's digest of each frame, or
/// `None` (and why) if absent.
fn h264_stream(name: &str) -> Option<(Vec<u8>, Vec<String>)> {
    let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/ip/h264");
    let (Ok(bytes), Ok(md5s)) = (
        fs::read(corpus.join(format!("{name}.264"))),
        fs::read_to_string(corpus.join(format!("{name}.md5"))),
    ) else {
        println!("skipping {name}: the stream or its .md5 is not in testdata/ip/h264");
        return None;
    };
    let want = md5s
        .lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .map(|l| l.split_whitespace().nth(1).expect("a digest").to_owned())
        .collect();
    Some((bytes, want))
}

/// One frame as the program printed it.
#[derive(Debug)]
struct Shown {
    slot: u64,
    poc: i64,
    md5: String,
    /// mcycle at the pop, counted from the START write.
    clock: u64,
    /// Clocks the core spent de-tiling the frame and hashing it.
    read: u64,
}

/// What one stream did on the system.
struct Played {
    frames: Vec<Shown>,
    /// The program's own count, START to DONE.
    clocks: u64,
    /// Clocks simulated, reset to the program's last line.
    simulated: u64,
    secs: f64,
    instret: u64,
    transfers: u64,
    writes: u64,
    /// With a stalling RAM: clocks refused, and for each master (the core
    /// first) the most transfers of others it waited through.
    stall: Option<(u64, Vec<u64>)>,
    memory: String,
}

/// The word after `key` in a line of words.
fn word_after<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let mut words = line.split_whitespace();
    while let Some(w) = words.next() {
        if w == key {
            return words.next();
        }
    }
    None
}

/// Runs `sw/h264_bare.c` on the system with the decoder and `stream` in
/// RAM, until the program says it is done or `cap` clocks pass, and
/// checks what it printed about the device.
fn play(
    design: &Design,
    dir: &Path,
    program: &[u8],
    stream: &[u8],
    stall: Option<u64>,
    cap: u64,
) -> Result<Played, String> {
    let mut soc = Soc::with(design, dir, true, stall);
    soc.load(0, program);
    let mut boxed = b"H264STRM".to_vec();
    boxed.extend_from_slice(&(stream.len() as u64).to_le_bytes());
    boxed.extend_from_slice(stream);
    soc.load(STREAM_BOX, &boxed);
    let start = Instant::now();
    let mut seen = 0;
    let mut finished = false;
    while soc.cycles < cap && !finished {
        soc.step();
        if soc.console.len() != seen {
            seen = soc.console.len();
            if soc.console.ends_with(b"\n") {
                let text = soc.console_text();
                let last = text.trim_end().rsplit('\n').next().unwrap_or("");
                finished = last.starts_with("h264: done") || last.starts_with("h264: error");
            }
        }
    }
    let secs = start.elapsed().as_secs_f64();
    let text = soc.console_text();
    if !finished {
        return Err(format!(
            "no end within {cap} clocks; pc {:#x}; console:\n{text}",
            soc.pc()
        ));
    }
    if soc.rx.framing_errors != 0 {
        return Err(format!("framing errors on uart_tx:\n{text}"));
    }
    let lines: Vec<&str> = text.lines().map(str::trim_end).collect();
    if let Some(e) = lines.iter().find(|l| l.starts_with("h264: error")) {
        return Err(format!("{e}\nconsole:\n{text}"));
    }
    // The device, found through the device tree, and its registers.
    let expect = [
        "h264: regs 0x10010000 irq 11 frames 0x83f00000+0x100000".to_owned(),
        format!(
            "h264: id {SOC_ID:#x} params {SOC_PARAMS:#x} layout {SOC_LAYOUT:#x} region \
             {SOC_REGION:#x}"
        ),
    ];
    for want in &expect {
        if !lines.iter().any(|l| l == want) {
            return Err(format!("no line `{want}`; console:\n{text}"));
        }
    }
    let mut frames = Vec::new();
    for l in lines.iter().filter(|l| l.starts_with("frame ")) {
        let num = |k: &str| -> Result<i64, String> {
            word_after(l, k)
                .and_then(|v| v.parse().ok())
                .ok_or_else(|| format!("`{l}`: no {k}"))
        };
        frames.push(Shown {
            slot: num("slot")?.cast_unsigned(),
            poc: num("poc")?,
            md5: word_after(l, "md5").unwrap_or("").to_owned(),
            clock: num("clock")?.cast_unsigned(),
            read: num("read")?.cast_unsigned(),
        });
    }
    let done = lines
        .iter()
        .find(|l| l.starts_with("h264: done"))
        .expect("finished");
    if !done.contains(", status 0x0,") {
        return Err(format!("the decoder's status is not zero: {done}"));
    }
    let clocks = word_after(done, "clocks")
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| format!("`{done}`: no clocks"))?;
    let instret = soc.instret();
    Ok(Played {
        frames,
        clocks,
        simulated: soc.cycles,
        secs,
        instret,
        transfers: soc.transfers,
        writes: soc.writes,
        stall: soc.stall.as_ref().map(|s| (s.refused, s.worst.clone())),
        memory: memory_use(),
    })
}

/// Plays each stream (at most `RETICLE_TEST_JOBS` at once), compares
/// every frame's MD5 with ffmpeg's, and prints what each cost.
///
/// `RETICLE_RV64_SOC_H264`, a comma-separated list, plays only the
/// streams it names.
fn play_all(names: &[(&str, Option<u64>)]) {
    let only = std::env::var("RETICLE_RV64_SOC_H264").ok();
    let names: Vec<(&str, Option<u64>)> = names
        .iter()
        .filter(|(n, _)| {
            only.as_deref()
                .is_none_or(|o| o.split(',').any(|w| w.trim() == *n))
        })
        .copied()
        .collect();
    let names = names.as_slice();
    let Some(dir) = example() else { return };
    let Some(program) = h264_program(&dir) else {
        return;
    };
    let design = soc_design(&dir);
    let cap = limit("RETICLE_RV64_SOC_CYCLES", 20_000_000);
    let results = jobs::map(names, |&(name, stall)| {
        let Some((bytes, want)) = h264_stream(name) else {
            return Ok(None);
        };
        let p = play(&design, &dir, &program, &bytes, stall, cap)
            .map_err(|e| format!("{name}: {e}"))?;
        for (k, (f, w)) in p.frames.iter().zip(&want).enumerate() {
            if &f.md5 != w {
                return Err(format!(
                    "{name}: frame {k} of {} (slot {}, order count {}) differs from ffmpeg's",
                    want.len(),
                    f.slot,
                    f.poc
                ));
            }
        }
        if p.frames.len() != want.len() {
            return Err(format!(
                "{name}: {} frames shown, ffmpeg wrote {}",
                p.frames.len(),
                want.len()
            ));
        }
        Ok(Some(p))
    });
    let mut failed = Vec::new();
    for ((name, _), r) in names.iter().zip(results) {
        match r {
            Ok(Some(p)) => report_played(name, &p),
            Ok(None) => {}
            Err(e) => {
                println!("{e}");
                failed.push(e);
            }
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}

fn report_played(name: &str, p: &Played) {
    let n = p.frames.len() as u64;
    let read: u64 = p.frames.iter().map(|f| f.read).sum();
    println!(
        "{name}: {n} frames match ffmpeg's; {} clocks START to DONE ({} a frame), the core {} \
         a frame de-tiling and hashing; {} clocks simulated, {} instructions, in {:.1} s \
         ({:.0} clocks a second); decoder {} transfers ({} writes){}; {}",
        p.clocks,
        p.clocks / n.max(1),
        read / n.max(1),
        p.simulated,
        p.instret,
        p.secs,
        p.simulated as f64 / p.secs.max(1e-9),
        p.transfers,
        p.writes,
        p.stall.as_ref().map_or(String::new(), |(r, worst)| format!(
            "; RAM refused {r} clocks; the most transfers of others each master (core first) \
             waited through: {worst:?}"
        )),
        p.memory
    );
    for (k, f) in p.frames.iter().enumerate() {
        println!(
            "  frame {k}: slot {} poc {} popped at clock {}, read in {}",
            f.slot, f.poc, f.clock, f.read
        );
    }
}

/// A small Baseline P stream (an I picture and two P pictures) decoded by
/// the device under `sw/h264_bare.c` on the core, every frame's MD5, as
/// the core computed it out of the frame region, against ffmpeg's; the
/// RAM data port refusing three clocks in ten, so that the arbiter holds
/// requests and both masters wait on each other. About 45 s of wall time
/// in a release build here, the whole system on the compiled engine at
/// about 5 700 clocks a second (60 s, 4 360 a second, with the decoder on
/// the event-driven engine beside it, as it ran before).
///
/// Would catch: the program or the device tree disagreeing with the
/// RTL about where the decoder is, its interrupt or its frames; an
/// interrupt not reaching the core through the PLIC (the program only
/// wakes on it); the de-tiling formula, the SPS parse or the cropping
/// wrong in the C; a decoder write not visible to the core's later read
/// (a frame would differ); the arbiter changing or dropping a granted
/// request, or making a master wait through more than N - 1 transfers of
/// the others, one with these two (checked every clock). Would not catch: a fault only a larger,
/// longer or B-slice stream shows (the ignored test below has more, the
/// decoder's own tests have the whole corpus), or anything about a RAM
/// that is not plain memory.
#[test]
fn the_core_decodes_h264_through_the_device() {
    play_all(&[("p_32x32_dump", Some(7))]);
}

/// More of the Baseline corpus, chosen for what each adds: an I-only
/// stream, cropping (a chroma plane 15 samples wide, so runs that are
/// not doublewords), an IDR every third picture, P partitions, four
/// reference frames (`NSLOT` 6 is exactly enough), the widest Baseline
/// picture of the corpus (80x48) and P pictures shown out of decoding
/// order.
#[test]
#[ignore = "minutes: seven streams, 49 frames, on the core"]
fn the_core_decodes_more_baseline_h264() {
    play_all(&[
        ("intra_32x32_qp26", None),
        ("crop_30x18", None),
        ("idr_32x32_gop3", Some(11)),
        ("p_48x32_parts", None),
        ("p_64x48_ref4", Some(13)),
        ("p_80x48_pan", None),
        ("craft_reorder", None),
    ]);
}
