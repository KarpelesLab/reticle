//! `examples/rv64_soc`: the RV64 core, a CLINT, a PLIC, a 16550 and the
//! 2D GPU with its JPEG and MPEG-2 decoders from the IP library (and the
//! H.264 decoder `h264_accel` as a build option), a boot ROM holding the
//! device tree, and main memory answered from Rust — and how far real
//! firmware gets on it.
//!
//! | Test | What it shows | Needs |
//! |------|---------------|-------|
//! | `the_project_resolves_and_elaborates` | the manifest builds from the seven library packages it names (and what they depend on) and `rtl/rv64_soc.v`; the board build's TRNG is its eight rings and never the simulation stand-in | nothing |
//! | `trng::the_core_reads_words_from_the_trng`, `trng::the_two_engines_agree_on_the_system_with_the_trng` | the TRNG at 0x1003_0000 and PLIC source 13 from the core, on the compiled engine and on both side by side (`tests/rv64_soc/trng.rs`; the stand-in, so nothing about entropy) | nothing |
//! | `the_ram_arbiter_keeps_its_policy_for_any_number_of_masters` | the RAM arbiter alone, round robin and with a priority master, against a model of its policy, every master's bound reached and kept | nothing |
//! | `the_display_keeps_its_margin_beside_a_busy_core` | with the RAM shaped like the board's SDRAM and the core copying flat out, no display line late with the GPU first, and lines late with round robin | nothing |
//! | `the_display_margin_measured_longer` (ignored) | the same over more frames and run lengths, for the README's table | nothing |
//! | `the_gpu_h264_option_builds` | the GPU's H.264 option elaborates, compiles and says so in `DEC_PARAMS` | nothing |
//! | `the_two_engines_agree_on_the_whole_system` | every device built, on the event-driven and the compiled engine side by side, every net and memory element compared every clock: the core reads the GPU's ID and the decoder's ID and PARAMS, the decoder fetches from RAM through the arbiter, its interrupt reaches the core as PLIC source 11 | nothing |
//! | `the_core_draws_and_plays_video_through_the_gpu` | `sw/gpu_demo.c` on the core draws, decodes a JPEG and three MPEG-2 pictures and flips between them through the GPU's ring; every frame of the pixel stream is a picture the reference renderer makes of the script and the decoded pictures, which match ffmpeg's | a RISC-V GCC, or clang with `ld.lld` |
//! | `the_core_plays_the_whole_mpeg2_stream_through_the_gpu` (ignored) | the same with all ten pictures | the same |
//! | `the_core_shows_a_photo_album_through_the_gpu` | `sw/album.c` on the core decodes two JPEGs at a reduced scale it chooses, then pans, zooms and crossfades them on the GPU's two display layers, a configuration a frame; every frame of the pixel stream is the next configuration as the reference renders it from the decoded pictures, which match ffmpeg's averaged | the same |
//! | `the_core_shows_a_longer_photo_album_through_the_gpu` (ignored) | the same with 24 frames a phase rather than 4 | the same |
//! | `the_board_memory_map_holds_the_board_build` | the device tree's memory and reserved regions hold the board build's framebuffers, photo surfaces, ring and each decoder's slots, apart, inside the board's 32 MiB, and leave Linux what README.md says | nothing |
//! | `the_core_decodes_h264_through_the_device` | `sw/h264_bare.c` on the core decodes a P stream through `h264_accel`, interrupt-driven, and prints each frame's MD5, which matches ffmpeg's; the RAM stalls and the arbiter is checked every clock | the same |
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
//! find out what was sent. Every pixel is decoded from the `vid_*` pins.
//!
//! The simulator is the compiled two-state engine: on `rv64_soc_sim` (the
//! default system, one clock, a small raster) or `rv64_soc_sim_h264`
//! where a device takes part, and on `rv64_soc_base`, the system without
//! its devices, where none does: the firmware tests run the base, whose
//! device windows answer at once with zero.
//! `the_two_engines_agree_on_the_whole_system` is what shows the compiled
//! engine runs the whole system as the event-driven one does. Main
//! memory is 64 MiB in a `Vec<u64>` answering both RAM ports with no
//! wait state, or the data port with random ones, or shaped like the
//! board's SDRAM, where a test says so; the core, the ROM and the devices
//! are the RTL. Each test that runs the SoC prints the clocks it
//! simulated per second of wall time; that is printed and never asserted.
//!
//! What none of this shows: that the SoC runs on a part (no FPGA build of
//! it has been made with main memory behind it), anything about Linux past
//! `/init`'s first line, or that the device tree is right for
//! anything but the programs that read it here.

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

/// The GPU's reference renderer, frame layout and pixel-stream decoder.
#[path = "rv64_soc/gpu.rs"]
mod gpu;

/// The random number generator from the core, and on both engines: its
/// own tests, listed in that file.
#[path = "rv64_soc/trng.rs"]
mod trng;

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
/// it, requiring no error: its own top, or `top` instead (another module
/// of `rtl/rv64_soc.v`, such as the simulations' `rv64_soc_sim`).
fn build(dir: &Path, top: Option<&str>) -> Built {
    build_edited(dir, top, &[])
}

/// `build`, with each `(from, to)` of `edits` made to `rtl/rv64_soc.v`
/// as it is read, `from` found exactly once: another policy for the
/// arbiter, or a planted fault.
fn build_edited(dir: &Path, top: Option<&str>, edits: &[(&str, &str)]) -> Built {
    let text = read(dir, "reticle.proj");
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let mut project =
        ip::load_project(&mut map, "reticle.proj", &text, &mut diags).expect("reticle.proj parses");
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    if let Some(top) = top {
        project.top = Some(top.to_owned());
    }
    let index = library_walk::index(dir, &project);
    let root = dir.to_path_buf();
    let edits: Vec<(String, String)> = edits
        .iter()
        .map(|(f, t)| ((*f).to_owned(), (*t).to_owned()))
        .collect();
    let mut provider = PathProvider::new(".", move |path: &str| {
        let mut text = fs::read_to_string(root.join(path)).ok()?;
        if path.ends_with("rtl/rv64_soc.v") {
            for (from, to) in &edits {
                assert_eq!(text.matches(from.as_str()).count(), 1, "the edit `{from}`");
                text = text.replace(from.as_str(), to);
            }
        }
        Some(text)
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

/// The project as it stands: `rv64_soc` at its defaults, the target
/// board's build. The firmware tests run its `rv64_soc_base`.
fn soc_design(dir: &Path) -> Design {
    design_of(dir, None)
}

/// The project elaborated with `top` as its top.
fn design_of(dir: &Path, top: Option<Top>) -> Design {
    build(dir, top.map(Top::module))
        .elaboration
        .design
        .expect("the project elaborates to a design")
}

/// The core's bus-error inputs, `imem_err` and `dmem_err`, are tied in
/// the SoC. They came with the core's access faults; the SoC's instance
/// was written before and left them open, which a simulation reads as x
/// and the FPGA flow refuses ("which nothing drives") — found building
/// the board build for a board with an XC7A100T and a 32 MiB SDRAM. The
/// instance must name both, with a constant.
#[test]
fn the_core_bus_error_inputs_are_tied_off() {
    let Some(dir) = example() else { return };
    let soc = read(&dir, "rtl/rv64_soc.v");
    let from = soc.find(") cpu (").expect("the core's instance");
    let instance = &soc[from..from + soc[from..].find(");").expect("its end")];
    for port in ["imem_err", "dmem_err"] {
        let tied = instance.lines().any(|line| {
            let line = line.trim();
            line.starts_with(&format!(".{port}")) && line.contains("(1'b0)")
        });
        assert!(
            tied,
            "the core's `{port}` is not tied low in rv64_soc_base's instance of it"
        );
    }
}

#[test]
fn the_project_resolves_and_elaborates() {
    let Some(dir) = example() else { return };
    let built = build(&dir, None);
    assert_eq!(built.project.top.as_deref(), Some("rv64_soc"));
    let owners: Vec<(&str, &str)> = built
        .elaboration
        .sources
        .iter()
        .map(|(owner, path, _)| (owner.as_str(), path.as_str()))
        .collect();
    assert_eq!(
        owners[..11],
        [
            ("rv64imac", "rtl/rv64imac_expand.v"),
            ("rv64imac", "rtl/rv64imac_muldiv.v"),
            ("rv64imac", "rtl/rv64imac_tlb.v"),
            // The three cache modules and the Debug Module, listed by the
            // manifest but instantiated only when ICACHE/DCACHE / DEBUG are
            // set (the SoC leaves them off).
            ("rv64imac", "rtl/rv64imac_cache.v"),
            ("rv64imac", "rtl/rv64imac_icache.v"),
            ("rv64imac", "rtl/rv64imac_dcache.v"),
            ("rv64imac", "rtl/rv64imac_debug.v"),
            ("rv64imac", "rtl/rv64imac.v"),
            ("riscv_clint", "rtl/riscv_clint.v"),
            ("riscv_plic", "rtl/riscv_plic.v"),
            ("uart16550", "rtl/uart16550.v"),
        ]
    );
    // The devices' packages, deepest first, each with whatever sources
    // its own manifest lists (which this test does not pin: they are
    // those packages' business): h264_accel's, then the GPU's, whose
    // manifest names every decoder it can build.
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
            "cdc_sync",
            "dct8_common",
            "jpeg_dec",
            "mpeg2_dec",
            "ram_wrapper",
            "gpu2d",
            "sha256",
            "trng",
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
    // The board build's TRNG is the rings, never the simulation stand-in.
    // A stand-in reached by mistake would be a module of that name and a
    // `trng` elaborated with STANDIN_NOT_ENTROPY 1.
    let names: Vec<&str> = design
        .modules
        .iter()
        .map(|(_, m)| m.name.as_str())
        .collect();
    assert!(
        !names
            .iter()
            .any(|n| n.contains("standin") || n.contains("STANDIN_NOT_ENTROPY_1")),
        "the board build has the stand-in: {names:?}"
    );
    let rings = names.iter().filter(|n| n.starts_with("trng_ring$")).count();
    assert_eq!(rings, 8, "eight rings of eight lengths: {names:?}");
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

/// Which module of `rtl/rv64_soc.v` a simulation runs.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Top {
    /// `rv64_soc_base`: no device with a master port; the testbench
    /// answers the H.264 and GPU windows as nothing.
    Base,
    /// `rv64_soc_sim`: the default system, the GPU with JPEG and MPEG-2.
    Sim,
    /// `rv64_soc_sim_h264`: the same with `h264_accel` built too.
    SimH264,
}

impl Top {
    fn module(self) -> &'static str {
        match self {
            Top::Base => "rv64_soc_base",
            Top::Sim => "rv64_soc_sim",
            Top::SimH264 => "rv64_soc_sim_h264",
        }
    }

    /// The path from the top to `rv64_soc`'s instance, where the devices'
    /// joins are wires.
    fn soc(self) -> &'static str {
        match self {
            Top::Base => "",
            Top::Sim | Top::SimH264 => "soc.",
        }
    }

    /// The path from the top to `rv64_soc_base`'s instance.
    fn base(self) -> &'static str {
        match self {
            Top::Base => "",
            Top::Sim | Top::SimH264 => "soc.base.",
        }
    }
}

/// How the RAM data port answers.
#[derive(Clone, Copy, Debug)]
enum Pace {
    /// In the clock of the request.
    Now,
    /// Three clocks in ten refused, at random, and the port's rules and
    /// the arbiter's bounds checked every clock.
    Stall(u64),
    /// Shaped like the target board's SDRAM behind a bridge, as
    /// `tests/ip_gpu2d.rs`'s `Pace::Sdram` models it (that file has the
    /// reasoning, and its figures are quoted from the part's data sheet,
    /// not measured): a doubleword is 4 clocks of 16-bit data; the next
    /// doubleword of a sequential run in the same direction, asked within
    /// 4 clocks of the last transfer, 4 clocks after it; any other read 9
    /// clocks, any other write 5; 4 more for a bank whose open row is
    /// another (rows of 1 KiB, four banks); a refresh of 8 clocks every
    /// 780 closing every row. Unlike that model, no other master is
    /// invented: the core is the other master, through the arbiter.
    Sdram,
}

/// The SDRAM model's state.
#[derive(Default)]
struct Sdram {
    /// The request being served, and the clock it is due.
    pending: Option<(u64, u64)>,
    /// The last transfer: (address, write, clock).
    last: Option<(u64, bool, u64)>,
    rows: [Option<u64>; 4],
    busy_until: u64,
    next_refresh: u64,
}

impl Sdram {
    /// Whether the request `(addr, we)` seen at `now` is answered now.
    fn answer(&mut self, addr: u64, we: bool, now: u64) -> bool {
        if now >= self.next_refresh {
            self.next_refresh += 780;
            self.busy_until = self.busy_until.max(now) + 8;
            self.rows = [None; 4];
            self.last = None;
        }
        let due = match self.pending {
            Some((a, due)) if a == addr => due,
            _ => {
                let bank = ((addr >> 10) & 3) as usize;
                let row = addr >> 12;
                let open = self.rows[bank] == Some(row);
                self.rows[bank] = Some(row);
                let due = match self.last {
                    Some((a, w, t)) if a + 8 == addr && w == we && now <= t + 4 && open => {
                        now.max(t + 4)
                    }
                    _ => now + 3 + if we { 1 } else { 5 } + if open { 0 } else { 4 },
                };
                self.pending = Some((addr, due));
                due
            }
        };
        let due = if now < self.busy_until {
            let d = due + 1;
            self.pending = Some((addr, d));
            d
        } else {
            due
        };
        if now >= due && now >= self.busy_until {
            self.pending = None;
            self.last = Some((addr, we, now));
            true
        } else {
            false
        }
    }
}

/// The SoC with main memory, a serial receiver on `uart_tx` and a clock
/// count, on the compiled engine.
struct Soc<'d> {
    sim: CompiledSim<'d>,
    top: Top,
    io: Io,
    ram: Vec<u64>,
    rx: Rx,
    console: Vec<u8>,
    cycles: u64,
    /// Echo the console to stdout as it arrives.
    echo: bool,
    /// The two device windows outside `rv64_soc_base`.
    h264: Window,
    gpu: Window,
    /// With `Top::Base`, the TRNG's join (`trng_s_req`, `trng_s_ready`),
    /// answered as nothing is, as the other two windows are.
    trng: Option<(NetHandle, NetHandle)>,
    arb_req: NetHandle,
    arb_gnt: NetHandle,
    /// Transfers on each device's master port (h264_accel, the GPU), and
    /// how many were writes.
    transfers: [u64; 2],
    writes: [u64; 2],
    pace: Pace,
    /// The checks of `Pace::Stall`, and its generator.
    stall: Option<Stall>,
    sdram: Sdram,
    /// Clocks the RAM data port had a request it did not answer.
    refused: u64,
    /// Transfers on the RAM data port by each master (the core,
    /// h264_accel, the GPU).
    masters: [u64; 3],
    /// Where the GPU may write and the core may not (offsets into RAM,
    /// half-open): checked at every write on the RAM data port when not
    /// empty.
    gpu_writes: Vec<(u64, u64)>,
}

/// A device's join to `rv64_soc_base`: its register port, master port
/// and interrupt, the base's `h264_*` or `gpu_*` ports (wires of the
/// same names in `rv64_soc`). With `Top::Base` they are answered as
/// nothing is: an access to the window at once, reading zero, writes
/// dropped, the master port and the interrupt idle. That is what the
/// firmware tests run with; none of that firmware touches a device.
struct Window {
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
}

impl Window {
    fn new(sim: &CompiledSim<'_>, at: &str) -> Window {
        let net = |name: &str| {
            let path = format!("{}.{at}{name}", sim.top_name());
            sim.net(&path).unwrap_or_else(|| panic!("no net {path}"))
        };
        Window {
            s_req: net("s_req"),
            s_rdata: net("s_rdata"),
            s_ready: net("s_ready"),
            m_req: net("m_req"),
            m_we: net("m_we"),
            m_addr: net("m_addr"),
            m_wdata: net("m_wdata"),
            m_be: net("m_be"),
            m_ready: net("m_ready"),
            irq: net("irq"),
        }
    }

    /// The device's outputs, which are the base's inputs, with their
    /// widths: what the testbench drives when the device is absent.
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

/// The arbiter's promise to each master (`rv64_soc_ram_arbiter`): with
/// the GPU (master 2) first for `GPU_RUN` transfers in a row, the GPU
/// waits through at most one transfer of the others once it asks, and
/// each other master through at most (N - 2) + `GPU_RUN` * (N - 1).
const GPU_RUN: u64 = 16;

fn arbiter_bound(n: u64, prio: Option<u64>, run: u64, master: u64) -> u64 {
    match prio {
        None => n - 1,
        Some(p) if p == master => 1,
        Some(_) => (n - 2) + run * (n - 1),
    }
}

/// The checks of a stalling RAM: the request refused last clock, and for
/// each master how many transfers of others it has waited through while
/// asking, now and at worst.
#[derive(Default)]
struct Stall {
    rng: u64,
    /// The request refused last clock: (address, we, be, wdata).
    held: Option<(u64, u64, u64, u64)>,
    waited: Vec<u64>,
    worst: Vec<u64>,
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
    /// The system without its devices: what the firmware tests run.
    fn new(design: &'d Design, dir: &Path) -> Soc<'d> {
        Soc::with(design, dir, Top::Base, Pace::Now)
    }

    /// `top` on the compiled engine, its RAM data port answering at
    /// `pace`. `design` must hold `top`'s module.
    fn with(design: &'d Design, dir: &Path, top: Top, pace: Pace) -> Soc<'d> {
        let mut files = MemoryFiles::new();
        files.insert("sw/bootrom.hex", read(dir, "sw/bootrom.hex"));
        let sim = CompiledSim::new(
            design,
            CompileOptions {
                top: Some(half(design, top.module())),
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
        let base = top.base();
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
        let h264 = Window::new(&sim, &format!("{}h264_", top.soc()));
        let gpu = Window::new(&sim, &format!("{}gpu_", top.soc()));
        let trng = (top == Top::Base).then(|| (net("trng_s_req"), net("trng_s_ready")));
        let arb_req = net(&format!("{base}arb.req"));
        let arb_gnt = net(&format!("{base}arb.gnt"));
        let mut soc = Soc {
            sim,
            top,
            io,
            ram: vec![0; RAM_BYTES / 8],
            rx: Rx {
                last: true,
                ..Rx::default()
            },
            console: Vec::new(),
            cycles: 0,
            echo: std::env::var_os("RETICLE_RV64_SOC_ECHO").is_some(),
            h264,
            gpu,
            trng,
            arb_req,
            arb_gnt,
            transfers: [0; 2],
            writes: [0; 2],
            pace,
            stall: match pace {
                Pace::Stall(seed) => Some(Stall {
                    rng: seed | 1,
                    ..Stall::default()
                }),
                _ => None,
            },
            sdram: Sdram {
                next_refresh: 780,
                ..Sdram::default()
            },
            refused: 0,
            masters: [0; 3],
            gpu_writes: Vec::new(),
        };
        // Both RAM ports answer in the clock of the request, unless the
        // data port is paced.
        soc.sim.set(soc.io.i_ready, Logic::from_u64(1, 1));
        soc.sim.set(soc.io.d_ready, Logic::from_u64(1, 1));
        soc.sim.set(soc.io.uart_rx, Logic::from_u64(1, 1));
        if top == Top::Base {
            for (n, w) in soc.h264.outputs().into_iter().chain(soc.gpu.outputs()) {
                soc.sim.set(n, Logic::from_u64(0, w));
            }
            // The entropy source reads zero: BIST, for ever.
            for (name, w) in [
                ("trng_s_rdata", 64),
                ("trng_s_ready", 1),
                ("trng_irq", 1),
                ("trng_seed", 32),
            ] {
                let path = format!("{}.{name}", soc.sim.top_name());
                let n = soc
                    .sim
                    .net(&path)
                    .unwrap_or_else(|| panic!("no net {path}"));
                soc.sim.set(n, Logic::from_u64(0, w));
            }
        }
        // Eight clocks of reset: the decoders inside the GPU have
        // registers with synchronous resets.
        soc.sim.set(soc.io.rst_n, Logic::from_u64(0, 1));
        soc.sim.run_cycles(8);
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

    /// The byte at an offset into RAM.
    fn byte(&self, offset: u64) -> u8 {
        (self.ram[(offset >> 3) as usize] >> (8 * (offset & 7))) as u8
    }

    fn get(&mut self, net: NetHandle) -> u64 {
        self.sim.get(net).to_u64().expect("two-state")
    }

    /// A net of the design by its path below the top.
    fn net(&self, path: &str) -> NetHandle {
        let path = format!("{}.{path}", self.sim.top_name());
        self.sim
            .net(&path)
            .unwrap_or_else(|| panic!("no net {path}"))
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

    /// One clock: answer whichever RAM ports ask (and the device windows,
    /// if the devices are absent), take the edge, sample the serial line.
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
            let answer = match self.pace {
                Pace::Now => true,
                Pace::Sdram => self.sdram.answer(req.0, req.1 != 0, self.cycles),
                Pace::Stall(_) => {
                    let st = self.stall.as_mut().expect("stalling");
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
                    ok
                }
            };
            self.refused += u64::from(!answer);
            if !matches!(self.pace, Pace::Now) {
                self.sim
                    .set(self.io.d_ready, Logic::from_u64(u64::from(answer), 1));
            }
            if answer {
                let index = (req.0 >> 3) as usize;
                let gnt = self.get(self.arb_gnt);
                self.masters[(gnt.trailing_zeros() as usize).min(2)] += 1;
                if req.1 != 0 && !self.gpu_writes.is_empty() {
                    let inside = self
                        .gpu_writes
                        .iter()
                        .any(|&(lo, hi)| (lo..hi).contains(&req.0));
                    assert!(
                        (gnt == 1 << 2) == inside,
                        "clock {}: master {gnt:#b} wrote RAM + {:#x}, {} the GPU's surfaces and \
                         slots",
                        self.cycles,
                        req.0,
                        if inside { "inside" } else { "outside" }
                    );
                }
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
        if self.top == Top::Base {
            for w in [&self.h264, &self.gpu] {
                let req = self.sim.get(w.s_req).to_u64().expect("two-state");
                self.sim.set(w.s_ready, Logic::from_u64(req, 1));
            }
            if let Some((req, ready)) = self.trng {
                let req = self.sim.get(req).to_u64().expect("two-state");
                self.sim.set(ready, Logic::from_u64(req, 1));
            }
        } else {
            for (k, w) in [self.h264.m_req, self.gpu.m_req].into_iter().enumerate() {
                let ready = [self.h264.m_ready, self.gpu.m_ready][k];
                if self.get(w) & self.get(ready) != 0 {
                    self.transfers[k] += 1;
                    self.writes[k] += self.get([self.h264.m_we, self.gpu.m_we][k]);
                }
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

    /// At a transfer on the RAM data port, requires exactly one master to
    /// have the port and to be asking, counts for every other asking
    /// master one more transfer waited through, and requires the
    /// arbiter's promise to each (`arbiter_bound`).
    fn arbiter_fairness(&mut self) {
        let n = self.sim.get(self.arb_req).width() as usize;
        let req = self.get(self.arb_req);
        let gnt = self.get(self.arb_gnt);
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
            let bound = arbiter_bound(n as u64, Some(2), GPU_RUN, k as u64);
            assert!(
                st.waited[k] <= bound,
                "clock {cycles}: master {k} waited through {} transfers of the others, \
                 more than its {bound}",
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
    /// `csrrw rd, csr, rs1`: the form Zkr's `seed` is read with.
    pub(super) fn csrrw(rd: u32, csr: u32, rs1: u32) -> u32 {
        (csr << 20) | (rs1 << 15) | (1 << 12) | (rd << 7) | 0x73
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
    /// `bne rs1, rs2, offset`, the offset in bytes from this instruction.
    pub(super) fn bne(rs1: u32, rs2: u32, offset: i32) -> u32 {
        beq(rs1, rs2, offset) | (1 << 12)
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
/// decoder's ID and PARAMS read by the core, and the GPU's ID at 64; enables the decoder's PLIC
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
        lui(T3, 0x10020), // the GPU's ID
        lw(T2, T3, 0),
        sd(T2, T1, 64),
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

/// The whole system with every device built (`rv64_soc_sim_h264`: the
/// GPU with its JPEG and MPEG-2 decoders and its display running, and
/// `h264_accel`) on both engines side by side: the event-driven one,
/// which is the reference, and the compiled one, which the decoding and
/// GPU tests run on. The core reads the GPU's ID, reaches the decoder's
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
/// built at parameters other than `SOC_PARAMS`, the GPU not answering
/// at 0x1002_0000. Would not catch: a
/// difference only a decoded picture, a reset in the middle of a picture or a
/// longer run reaches (the decoding tests compare every frame with
/// ffmpeg's instead), or anything both engines get wrong alike.
#[test]
fn the_two_engines_agree_on_the_whole_system() {
    let Some(dir) = example() else { return };
    let design = design_of(&dir, Some(Top::SimH264));
    let top = half(&design, Top::SimH264.module());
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
            if want.width() == 0 || *h == clk || is_loop_index(name, want.width()) {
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
    assert_eq!(
        result(8),
        GPU_ID,
        "the core reads the GPU's ID at 0x1002_0000"
    );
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

/// Where the bare-metal programs look for their input (`STREAM_BOX` in
/// `sw/h264_bare.c` and `sw/gpu.h`): RAM + 8 MiB, below the reserved
/// regions of the device tree. For `sw/h264_bare.c` a doubleword
/// "H264STRM", a doubleword length, the bytes.
const STREAM_BOX: usize = 0x0080_0000;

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

/// A bare-metal program of `sw/` (`h264_bare.c`, `gpu_demo.c`) compiled
/// with `sw/bare.S` and linked by `sw/bare.ld` at the start of RAM, as
/// bytes from 0x8000_0000; `None` (and why) without a RISC-V toolchain.
fn bare_program(dir: &Path, source: &str) -> Option<Vec<u8>> {
    let tools = bench::tools()?;
    let work = scratch("bare");
    let elf = work.join("program.elf");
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
        .arg(dir.join("sw/bare.ld"))
        .arg("-o")
        .arg(&elf)
        .arg(dir.join("sw/bare.S"))
        .arg(dir.join("sw").join(source));
    run(&mut cc).unwrap_or_else(|e| panic!("sw/{source} does not build:\n{e}"));
    let image = bench::Image::of(&tools, &elf).unwrap_or_else(|e| panic!("{e}"));
    println!(
        "sw/{source}: {} bytes, built with {}",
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
    let pace = stall.map_or(Pace::Now, Pace::Stall);
    let mut soc = Soc::with(design, dir, Top::SimH264, pace);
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
        "h264: regs 0x10010000 irq 11 frames 0x81258000+0x100000".to_owned(),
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
        transfers: soc.transfers[0],
        writes: soc.writes[0],
        stall: soc.stall.as_ref().map(|s| (soc.refused, s.worst.clone())),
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
    let Some(program) = bare_program(&dir, "h264_bare.c") else {
        return;
    };
    let design = design_of(&dir, Some(Top::SimH264));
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

// ---------------------------------------------------------------------------
// The GPU, driven by a program on the core through its command ring
// ---------------------------------------------------------------------------

/// `rv64_soc_sim`'s raster: 64 x 48 in 114 x 56.
const RASTER: gpu::Raster = gpu::Raster {
    h: [64, 8, 8, 34],
    v: [48, 2, 2, 4],
};
/// Its decoders' frame layouts, each its own as on the board: JPEG 2 x 2
/// tiles (pictures up to 64 x 64, 4 rows a slot), MPEG-2 and H.264 5 x 2
/// (160 x 64, two tile quads across, 6 rows a slot).
const SIM_LAYOUTS: [gpu::Layout; 3] = [
    gpu::Layout { tw: 2, th: 2 },
    gpu::Layout { tw: 5, th: 2 },
    gpu::Layout { tw: 5, th: 2 },
];
/// The device tree's regions for the GPU (`sw/rv64_soc.dts`): base and
/// size. README.md, "The board's memory", has the arithmetic.
const GPU_DISPLAY: (u64, u64) = (0x818B_0000, 0x75_0000);
const GPU_JPEG: (u64, u64) = (0x815E_0000, 0x2D_0000);
const GPU_MPEG2: (u64, u64) = (0x8135_8000, 0x28_8000);
/// gpu2d's ID ("GP2D"), and the slots `rv64_soc` builds its decoders with
/// (`GPU_JPEG_NSLOT` 2, `GPU_MPEG2_NSLOT` 4).
const GPU_ID: u64 = 0x4750_3244;
const GPU_SLOTS: [u64; 2] = [2, 4];
/// A 64 x 48 framebuffer, rounded up to 4 KiB as the program places them.
const FB_BYTES: u64 = 0x2000;
/// `sw/gpu_demo.c`'s colours.
const C_BACK: u16 = 0x2945;
const C_RECT: u16 = 0xF800;
const C_STRIP: u16 = 0x07E0;
const C_BAR: u16 = 0x001F;
/// The test streams: a 4:2:0 JPEG and MPEG-2 with I, P and B pictures,
/// each beside ffmpeg's decode of it (`testdata/ip/*/make.sh`).
const DEMO_JPEG: &str = "jpeg/ff420_48x32_q3";
const DEMO_MPEG2: &str = "mpeg2/ipb_64x48";

/// A file of `testdata/ip`, or `None` (and why) if absent.
fn testdata(rel: &str) -> Option<Vec<u8>> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("testdata/ip")
        .join(rel);
    let bytes = fs::read(&path).ok();
    if bytes.is_none() {
        println!("skipping: {} is not in this copy", path.display());
    }
    bytes
}

/// What one run of a GPU program did.
struct DemoRun {
    lines: Vec<String>,
    /// Every whole frame the pixel stream showed.
    frames: Vec<Vec<u16>>,
    /// The pictures the GPU took, as RAM held them then.
    pics: Vec<gpu::Pic>,
    simulated: u64,
    secs: f64,
    instret: u64,
    gpu_transfers: u64,
    gpu_writes: u64,
    /// With a stalling RAM: clocks refused, and for each master the most
    /// transfers of others it waited through.
    stall: Option<(u64, Vec<u64>)>,
    memory: String,
    /// The display region's first bytes as RAM held them at the end.
    display: Vec<u8>,
}

/// Decoder `dec`'s slots in the simulations' layout for it: `[start,
/// end)` as RAM offsets, from the start of its region.
fn slots(region: (u64, u64), dec: usize, n: u64) -> (u64, u64) {
    let slot = u64::from(SIM_LAYOUTS[dec].frame_rows()) * 4096;
    let at = region.0 - gpu::RAM_BASE;
    (at, at + n * slot)
}

/// What a GPU program is given: its input at `STREAM_BOX`, its name on
/// its lines (`gpu`, `album`), where the GPU may write and the core may
/// not (RAM offsets, half-open), and how many bytes of the display
/// region to keep at the end.
struct GpuRun<'a> {
    boxed: &'a [u8],
    who: &'a str,
    gpu_writes: Vec<(u64, u64)>,
    keep: usize,
}

/// Runs a GPU program (`sw/gpu_demo.c`, `sw/album.c`) on `rv64_soc_sim`
/// with its input in RAM, the RAM data port at `pace`, until it says it
/// is done (or `cap` clocks pass), then two frames more so that the last
/// picture is shown; decodes the pixel stream at every clock and copies
/// each decoded picture out of RAM in the clock the GPU takes it.
fn run_gpu(
    design: &Design,
    dir: &Path,
    program: &[u8],
    run: GpuRun<'_>,
    pace: Pace,
    cap: u64,
) -> Result<DemoRun, String> {
    let mut soc = Soc::with(design, dir, Top::Sim, pace);
    soc.gpu_writes = run.gpu_writes;
    soc.load(0, program);
    soc.load(STREAM_BOX, run.boxed);
    let pins = [
        "vid_de",
        "vid_hs",
        "vid_vs",
        "vid_sof",
        "vid_sol",
        "vid_pixel",
    ]
    .map(|n| soc.net(n));
    // The engine's outputs that say which picture it took (gpu2d's
    // internals: tests/ip_gpu2d.rs probes the same).
    let probe = [
        "d_pop", "pic_dec", "pic_slot", "pic_w", "pic_h", "pic_fmt", "pic_poc",
    ]
    .map(|n| soc.net(&format!("soc.gpu.u_engine.{n}")));
    let fbase = [GPU_JPEG.0, GPU_MPEG2.0];
    let mut screen = gpu::Display::new(RASTER);
    let mut pics = Vec::new();
    let start = Instant::now();
    let mut seen = 0;
    let mut end: Option<u64> = None;
    let frame_clocks = RASTER.h.iter().sum::<u64>() * RASTER.v.iter().sum::<u64>();
    while soc.cycles < end.unwrap_or(cap) {
        let p = pins.map(|n| soc.get(n));
        screen.sample(
            p[0] != 0,
            p[1] != 0,
            p[2] != 0,
            p[3] != 0,
            p[4] != 0,
            p[5] as u16,
        );
        if soc.get(probe[0]) != 0 {
            let v = probe.map(|n| soc.get(n) as u32);
            let t = gpu::Taken {
                dec: v[1],
                slot: v[2],
                w: v[3],
                h: v[4],
                fmt: v[5],
                poc: v[6],
            };
            let at = fbase.get(t.dec as usize).copied().ok_or_else(|| {
                format!(
                    "clock {}: the GPU took a picture of decoder {}",
                    soc.cycles, t.dec
                )
            })?;
            let layout = SIM_LAYOUTS[t.dec as usize];
            pics.push(gpu::Pic::snapshot(&|a| soc.byte(a), layout, at, &t));
        }
        soc.step();
        if let Some(e) = screen.error.take() {
            return Err(format!("the pixel stream: {e}"));
        }
        if end.is_none() && soc.console.len() != seen {
            seen = soc.console.len();
            let text = soc.console_text();
            if text.ends_with('\n') {
                let last = text.trim_end().rsplit('\n').next().unwrap_or("");
                if last.starts_with(&format!("{}: done", run.who))
                    || last.starts_with(&format!("{}: error", run.who))
                {
                    end = Some(soc.cycles + 2 * frame_clocks + 200);
                }
            }
        }
    }
    let secs = start.elapsed().as_secs_f64();
    let text = soc.console_text();
    if end.is_none() {
        return Err(format!(
            "no end within {cap} clocks; pc {:#x}; console:\n{text}",
            soc.pc()
        ));
    }
    if soc.rx.framing_errors != 0 {
        return Err(format!("framing errors on uart_tx:\n{text}"));
    }
    let lines: Vec<String> = text.lines().map(|l| l.trim_end().to_owned()).collect();
    if let Some(e) = lines
        .iter()
        .find(|l| l.starts_with(&format!("{}: error", run.who)))
    {
        return Err(format!("{e}\nconsole:\n{text}"));
    }
    let instret = soc.instret();
    let at = GPU_DISPLAY.0 - gpu::RAM_BASE;
    let display = (0..run.keep as u64).map(|k| soc.byte(at + k)).collect();
    Ok(DemoRun {
        lines,
        frames: screen.frames,
        pics,
        simulated: soc.cycles,
        secs,
        instret,
        gpu_transfers: soc.transfers[1],
        gpu_writes: soc.writes[1],
        stall: soc.stall.as_ref().map(|s| (soc.refused, s.worst.clone())),
        memory: memory_use(),
        display,
    })
}

/// The pictures every stage of `sw/gpu_demo.c` flips to, rendered by the
/// reference from the decoded pictures the GPU took: the script written
/// again from the program's comment, for the 64 x 48 display.
fn demo_images(jpeg: &gpu::Pic, mpeg2: &[gpu::Pic]) -> Vec<Vec<u16>> {
    use gpu::Rect;
    let (wu, hu) = (RASTER.h[0] as u32, RASTER.v[0] as u32);
    let (w, h) = (i64::from(wu), i64::from(hu));
    let surface = |k: u64| gpu::Surface {
        base: GPU_DISPLAY.0 + k * FB_BYTES,
        stride: 2 * wu,
        w: wu,
        h: hu,
    };
    let fb = [surface(0), surface(1)];
    let mut mem = gpu::Mem {
        base: GPU_DISPLAY.0,
        bytes: vec![0; 2 * FB_BYTES as usize],
    };
    let r = |x, y, w, h| Rect { x, y, w, h };
    let (rw, rh) = (w / 5, h / 6);
    let (wx, wy, ww, wh) = (w / 8, h / 6, w * 3 / 4, h / 2);
    let mut images = Vec::new();
    // Stage 1: clear, the JPEG scaled, a rectangle and a copy of it.
    mem.fill(&fb[0], r(0, 0, w, h), C_BACK);
    let src = r(0, 0, i64::from(jpeg.w), i64::from(jpeg.h));
    let dst = r(w / 16, h / 12, w * 7 / 8, h * 3 / 4);
    mem.yuv_blit(&fb[0], jpeg, dst, src, true, 2);
    mem.fill(&fb[0], r(2, 2, rw, rh), C_RECT);
    mem.copy(&fb[0], &fb[0], r(w - rw - 2, h - rh - 2, rw, rh), 2, 2);
    images.push(mem.image(&fb[0]));
    // Stage 2: across, the window scrolled up four lines, the strip.
    mem.copy(&fb[1], &fb[0], r(0, 0, w, h), 0, 0);
    mem.copy(&fb[1], &fb[1], r(wx, wy, ww, wh - 4), wx, wy + 4);
    mem.fill(&fb[1], r(wx, wy + wh - 4, ww, 4), C_STRIP);
    images.push(mem.image(&fb[1]));
    // Stage 3: back across, the window scrolled right three, the column.
    mem.copy(&fb[0], &fb[1], r(0, 0, w, h), 0, 0);
    mem.copy(&fb[0], &fb[0], r(wx + 3, wy, ww - 3, wh), wx, wy);
    mem.fill(&fb[0], r(wx, wy, 3, wh), C_BAR);
    images.push(mem.image(&fb[0]));
    // The video, each picture into the buffer not on screen.
    for (k, p) in mpeg2.iter().enumerate() {
        let back = &fb[(k + 1) % 2];
        let src = r(0, 0, i64::from(p.w), i64::from(p.h));
        mem.yuv_blit(back, p, r(0, 0, w, h), src, true, 0);
        images.push(mem.image(back));
    }
    images
}

/// The line a GPU program prints about the device as it found it through
/// the tree: its window, its interrupt and its regions by name.
fn gpu_found(who: &str) -> String {
    format!(
        "{who}: regs 0x10020000 irq 12 display {:#x}+{:#x} jpeg {:#x}+{:#x} mpeg2 {:#x}+{:#x}",
        GPU_DISPLAY.0, GPU_DISPLAY.1, GPU_JPEG.0, GPU_JPEG.1, GPU_MPEG2.0, GPU_MPEG2.1
    )
}

/// And its registers: PARAMS (AW 32, log2 LB_PIX 11, log2 LINES 2, DW
/// 64), DEC_PARAMS (JPEG and MPEG-2 built, their slots), DEC_LAYOUT (the
/// largest layout of the two built) and each decoder's own layout word
/// (H.264's zero: not built).
fn gpu_registers(who: &str) -> String {
    let params = 32 | 11 << 8 | 2 << 12 | 64 << 16;
    let decp = 3 | GPU_SLOTS[0] << 8 | GPU_SLOTS[1] << 16;
    let word =
        |l: gpu::Layout| u64::from(l.tw) | u64::from(l.th) << 8 | u64::from(l.frame_rows()) << 16;
    // DEC_LAYOUT: the most tiles across and down of the two built.
    let (j, m) = (SIM_LAYOUTS[0], SIM_LAYOUTS[1]);
    let largest = word(gpu::Layout {
        tw: j.tw.max(m.tw),
        th: j.th.max(m.th),
    });
    let (lj, lm) = (word(j), word(m));
    format!(
        "{who}: id {GPU_ID:#x} version 0x5 size 64x48 params {params:#x} dec {decp:#x} layout \
         {largest:#x} {lj:#x} {lm:#x} 0x0"
    )
}

/// One run of the demo, every check applied: the program's lines about
/// the device; the decoded pictures against ffmpeg's decodes; every frame
/// of the pixel stream against the reference's pictures. Returns the
/// report.
fn demo(
    design: &Design,
    dir: &Path,
    program: &[u8],
    pictures: u64,
    pace: Pace,
) -> Result<String, String> {
    let (Some(jpeg), Some(jpeg_ff), Some(m2v), Some(m2v_ff)) = (
        testdata(&format!("{DEMO_JPEG}.jpg")),
        testdata(&format!("{DEMO_JPEG}.yuv")),
        testdata(&format!("{DEMO_MPEG2}.m2v")),
        testdata(&format!("{DEMO_MPEG2}.yuv")),
    ) else {
        return Ok("skipped: no test streams".into());
    };
    let per = 64 * 48 * 3 / 2;
    assert!(
        pictures as usize * per <= m2v_ff.len(),
        "more pictures than the stream has"
    );
    let cap = limit("RETICLE_RV64_SOC_CYCLES", 3_000_000 + 400_000 * pictures);
    let mut boxed = b"GPUDEMO1".to_vec();
    boxed.extend_from_slice(&pictures.to_le_bytes());
    for s in [&jpeg, &m2v] {
        boxed.extend_from_slice(&(s.len() as u64).to_le_bytes());
        boxed.extend_from_slice(s);
        boxed.resize(boxed.len().next_multiple_of(8), 0);
    }
    // The framebuffers and the slots: where the GPU may write and the
    // core may not.
    let display = GPU_DISPLAY.0 - gpu::RAM_BASE;
    let gpu_writes = vec![
        (display, display + 2 * FB_BYTES),
        slots(GPU_JPEG, 0, GPU_SLOTS[0]),
        slots(GPU_MPEG2, 1, GPU_SLOTS[1]),
    ];
    let run = run_gpu(
        design,
        dir,
        program,
        GpuRun {
            boxed: &boxed,
            who: "gpu",
            gpu_writes,
            keep: 0,
        },
        pace,
        cap,
    )?;
    let text = run.lines.join("\n");
    let has = |want: &str| -> Result<(), String> {
        if run.lines.iter().any(|l| l == want) {
            Ok(())
        } else {
            Err(format!("no line `{want}`; console:\n{text}"))
        }
    };
    let find = |prefix: &str| -> Result<&String, String> {
        run.lines
            .iter()
            .find(|l| l.starts_with(prefix))
            .ok_or_else(|| format!("no line `{prefix}...`; console:\n{text}"))
    };
    // The device as the program found it through the tree, and its
    // registers.
    has(&gpu_found("gpu"))?;
    // PARAMS: AW 32, log2 LB_PIX 11, log2 LINES 2, DW 64. DEC_PARAMS:
    // JPEG and MPEG-2 built, their slots. The layouts: the largest, then
    // each decoder's.
    has(&gpu_registers("gpu"))?;
    has(&format!(
        "gpu: fb {:#x} {:#x} ring {:#x} jpeg {:#x} mpeg2 {:#x}",
        GPU_DISPLAY.0,
        GPU_DISPLAY.0 + FB_BYTES,
        GPU_DISPLAY.0 + 2 * FB_BYTES,
        GPU_JPEG.0,
        GPU_MPEG2.0
    ))?;
    has(&format!(
        "gpu: jpeg 48x32, {} bytes; mpeg2 64x48, {} bytes, {pictures} pictures",
        jpeg.len(),
        m2v.len()
    ))?;
    let done = find("gpu: done")?;
    let flips = 3 + pictures;
    if !done.starts_with(&format!("gpu: done, {flips} flips, frames "))
        || !done.contains(", underruns 0, status 0x10, ")
        || !done.contains(&format!(", irqs {flips}, "))
    {
        return Err(format!(
            "`{done}`: not {flips} flips and FENCE interrupts, no underrun, and STATUS only \
             the display on"
        ));
    }
    // The pictures the GPU took: the JPEG and then the MPEG-2 ones in
    // display order, each within its decoder's tolerance of ffmpeg's
    // decode (2 for JPEG, 3 for MPEG-2: their READMEs).
    let (jp, mp): (Vec<&gpu::Pic>, Vec<&gpu::Pic>) = run.pics.iter().partition(|p| p.dec == 0);
    if jp.len() != 1 || mp.len() != pictures as usize {
        return Err(format!(
            "the GPU took {} JPEG and {} MPEG-2 pictures, not 1 and {pictures}",
            jp.len(),
            mp.len()
        ));
    }
    let j = jp[0];
    if (j.w, j.h, j.fmt) != (48, 32, 1) {
        return Err(format!(
            "the JPEG picture is {}x{} format {}",
            j.w, j.h, j.fmt
        ));
    }
    let d = gpu::max_diff(&j.planes(), &jpeg_ff);
    if d > 2 {
        return Err(format!("the JPEG picture is {d} from ffmpeg's decode"));
    }
    let mut frame_clocks = Vec::new();
    for (k, p) in mp.iter().enumerate() {
        if (p.w, p.h, p.fmt, p.poc) != (64, 48, 1, k as u32) {
            return Err(format!(
                "MPEG-2 picture {k}: {}x{} format {} poc {}",
                p.w, p.h, p.fmt, p.poc
            ));
        }
        let d = gpu::max_diff(&p.planes(), &m2v_ff[k * per..(k + 1) * per]);
        if d > 3 {
            return Err(format!("MPEG-2 picture {k} is {d} from ffmpeg's decode"));
        }
        let line = find(&format!("mpeg2 picture {k}: "))?;
        if !line.starts_with(&format!("mpeg2 picture {k}: 64x48 poc {k} clocks ")) {
            return Err(format!("`{line}`: not picture {k}, 64x48, order count {k}"));
        }
        frame_clocks.push(word_after(line, "clocks").unwrap_or("?").to_owned());
    }
    // Every frame shown, against the reference's pictures.
    let mpics: Vec<gpu::Pic> = mp.into_iter().cloned().collect();
    let images = demo_images(j, &mpics);
    let shown = gpu::frames_are_the_pictures(&run.frames, &images, 0)?;
    let stage = |name: &str| -> String {
        find(name)
            .ok()
            .and_then(|l| word_after(l, "clocks"))
            .unwrap_or("?")
            .to_owned()
    };
    Ok(format!(
        "{} frames of the stream, every one the border or a picture of the script: {} \
         pictures, shown in {shown:?} frames each; clocks a stage: clear, JPEG and \
         rectangle {}, scroll up {}, scroll right {}; an MPEG-2 frame (wait, blit, flip): \
         {}; `{done}`; {} clocks simulated, {} instructions, in {:.1} s ({:.0} clocks a \
         second); GPU {} transfers ({} writes){}; {}",
        run.frames.len(),
        images.len(),
        stage("stage 1"),
        stage("stage 2"),
        stage("stage 3"),
        frame_clocks.join(", "),
        run.simulated,
        run.instret,
        run.secs,
        run.simulated as f64 / run.secs.max(1e-9),
        run.gpu_transfers,
        run.gpu_writes,
        run.stall
            .as_ref()
            .map_or(String::new(), |(r, worst)| format!(
                "; RAM refused {r} clocks; the most transfers of others each master (core, \
             h264_accel, GPU) waited through: {worst:?}"
            )),
        run.memory
    ))
}

/// `sw/gpu_demo.c` on the core, through the GPU's command ring only:
/// the screen cleared, a JPEG decoded and blitted scaled, a rectangle
/// filled and copied, a window scrolled up and right by overlapping
/// copies, each stage flipped to at vertical blanking, then MPEG-2
/// pictures decoded into the screen with a flip between them. The pixel
/// stream is decoded at every clock and every whole frame it showed must
/// be the border (before the first flip) or one of the pictures the
/// reference renders from the script and the decoded pictures, in order,
/// none skipped; the decoded pictures are held to ffmpeg's decodes; the
/// program's lines about the device are checked; every write on the RAM
/// data port is checked for who made it (the GPU only into its
/// framebuffers and slots, the core never there).
///
/// Would catch: the GPU at the wrong window, interrupt or memory region
/// (the program, the device tree and the RTL disagreeing); the GPU's
/// master port not reaching RAM through the arbiter, or a write by it not
/// visible to its own later reads; a command encoded wrong by the
/// program (the frame would differ from the reference's); a decoder's
/// picture not reaching the screen, or reaching it torn, out of order or
/// late; the display not taking its configuration at the flip. Would not
/// catch: anything gpu2d's own tests check and this does not repeat
/// (every clip, key, scale and pan), the two clocks' crossings (the
/// pixel clock is the system's here), or anything on a part.
///
/// Run twice, at most `RETICLE_TEST_JOBS` at once: with the RAM
/// answering in the clock, for the clocks a stage and a frame take, and
/// refusing three clocks in ten, with the arbiter's bounds checked at
/// every transfer on the real masters (the GPU's one, the core's 33).
/// Three MPEG-2 pictures (`RETICLE_RV64_SOC_PICTURES` for more): the
/// first I, B and B in display order.
#[test]
fn the_core_draws_and_plays_video_through_the_gpu() {
    let pictures = limit("RETICLE_RV64_SOC_PICTURES", 3);
    play_demo(pictures);
}

/// The same with every picture of the stream: ten, I, P and B.
#[test]
#[ignore = "a minute: the whole MPEG-2 stream through the GPU, twice"]
fn the_core_plays_the_whole_mpeg2_stream_through_the_gpu() {
    play_demo(10);
}

fn play_demo(pictures: u64) {
    let Some(dir) = example() else { return };
    let Some(program) = bare_program(&dir, "gpu_demo.c") else {
        return;
    };
    let design = design_of(&dir, Some(Top::Sim));
    let paces = [
        ("RAM answering at once", Pace::Now),
        ("RAM stalling", Pace::Stall(5)),
    ];
    let results = jobs::map(&paces, |&(_, pace)| {
        demo(&design, &dir, &program, pictures, pace)
    });
    let mut failed = Vec::new();
    for ((name, _), r) in paces.iter().zip(results) {
        match r {
            Ok(report) => println!("{name}: {report}"),
            Err(e) => {
                println!("{name}: {e}");
                failed.push(format!("{name}: {e}"));
            }
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}

// ---------------------------------------------------------------------------
// A photo album on the display's layers, driven by a program on the core
// ---------------------------------------------------------------------------

/// The photographs `sw/album.c` is given: two of the JPEG corpus's
/// generated pictures (`testdata/ip/jpeg/make.sh`: the Mandelbrot set,
/// no photograph of anything), each beside ffmpeg's decode of it.
const ALBUM_PHOTOS: [&str; 2] = ["jpeg/ff420_128x96_photo", "jpeg/ff420_192x256_portrait"];
/// The scales the album must choose for them on the 64 x 48 screen with
/// 64 x 64 slots (1/2^s): 128 x 96 at 1/2 is 64 x 48, the screen; 192 x
/// 256 at 1/4 is 48 x 64, as tall as the screen and more.
const ALBUM_SCALES: [u32; 2] = [1, 2];
/// `sw/album.c`'s background.
const C_ALBUM_BG: u16 = 0x18E3;
/// The most a reduced picture's sample may differ from ffmpeg's whole
/// picture averaged over the same squares: `tests/ip_gpu2d.rs`'s figure
/// for its album at 1/2, kept for 1/4 too, twice what was measured here
/// (3 for both pictures, at 1/2 and at 1/4, on 10 December 2026).
/// jpeg_dec's README holds its reduced decode within 1 of libjpeg's
/// scaled decode, and its whole decode within 2 of ffmpeg's; a box
/// average of ffmpeg's picture is a third way of reducing, so the bound
/// is looser than either.
const REDUCED_TOLERANCE: u8 = 6;

/// A JPEG's size from its frame header (SOF0, SOF1 or SOF2), as
/// `sw/gpu.h`'s `jpeg_size` reads it.
fn jpeg_size(s: &[u8]) -> Option<(u32, u32)> {
    let mut i = 2;
    while i + 9 <= s.len() {
        if s[i] != 0xFF {
            return None;
        }
        let seg = usize::from(s[i + 2]) << 8 | usize::from(s[i + 3]);
        if matches!(s[i + 1], 0xC0..=0xC2) {
            let h = u32::from(s[i + 5]) << 8 | u32::from(s[i + 6]);
            let w = u32::from(s[i + 7]) << 8 | u32::from(s[i + 8]);
            return Some((w, h));
        }
        i += 2 + seg;
    }
    None
}

/// A dimension at scale s, as jpeg_dec writes it: ceil(n / 2^s).
fn album_scaled(n: u32, s: u32) -> u32 {
    (n + (1 << s) - 1) >> s
}

/// `sw/album.c`'s `choose_scale`, written again from its comment: the
/// smallest picture that still covers the screen across or down, then
/// smaller still while the slot (`lw` x `lh`) cannot hold it.
fn album_scale(w: u32, h: u32, screen: (u32, u32), slot: (u32, u32)) -> Option<u32> {
    let mut s = 0;
    while s < 3 && (album_scaled(w, s + 1) >= screen.0 || album_scaled(h, s + 1) >= screen.1) {
        s += 1;
    }
    while s <= 3 && (album_scaled(w, s) > slot.0 || album_scaled(h, s) > slot.1) {
        s += 1;
    }
    (s <= 3).then_some(s)
}

/// A photograph as the album shows it: its decoded size is its surface's.
#[derive(Clone, Copy)]
struct AlbumPhoto {
    surface: gpu::Surface,
}

/// 1x and 2x as layer steps, 1.16.
const ONE: i64 = 0x1_0000;
const HALF: i64 = 0x8000;

/// `sw/album.c`'s `frame_config`, written again: frame f's background and
/// two layers, P frames a phase, on a w x h screen.
fn album_frame(f: u32, p: u32, screen: (u32, u32), a: &AlbumPhoto, b: &AlbumPhoto) -> gpu::Layers {
    let lerp = |x: i64, y: i64, k: i64| x + (y - x) * k / i64::from(p);
    let frac = |n: u32, num: i64, den: i64| (i64::from(n) << 16) * num / den;
    let view = |ph: &AlbumPhoto, alpha: i64, step: i64, cx: i64, cy: i64| gpu::Layer {
        en: true,
        bil: true,
        alpha: u8::try_from(alpha).expect("an alpha"),
        surface: Some(ph.surface),
        ox: i32::try_from(cx - i64::from(screen.0) * step / 2).expect("16.16"),
        oy: i32::try_from(cy - i64::from(screen.1) * step / 2).expect("16.16"),
        sx: u32::try_from(step).expect("1.16"),
        sy: u32::try_from(step).expect("1.16"),
    };
    let (aw, ah) = (a.surface.w, a.surface.h);
    let (bw, bh) = (b.surface.w, b.surface.h);
    let (ax0, ay0) = (frac(aw, 1, 2), frac(ah, 1, 2));
    let (ax1, ay1) = (frac(aw, 5, 8), frac(ah, 3, 8));
    let (ax2, ay2) = (frac(aw, 3, 8), frac(ah, 5, 8));
    let (bx0, by0) = (frac(bw, 1, 2), frac(bh, 3, 8));
    let (bx1, by1) = (frac(bw, 1, 2), frac(bh, 5, 8));
    let off = gpu::Layer::default();
    let l = if f == 0 {
        [view(a, 255, ONE, ax0, ay0), off]
    } else {
        let k = i64::from((f - 1) % p + 1);
        match (f - 1) / p {
            0 => [
                view(
                    a,
                    255,
                    lerp(ONE, HALF, k),
                    lerp(ax0, ax1, k),
                    lerp(ay0, ay1, k),
                ),
                off,
            ],
            1 => [
                view(a, 255, HALF, lerp(ax1, ax2, k), lerp(ay1, ay2, k)),
                off,
            ],
            2 => [
                view(a, 255, HALF, ax2, ay2),
                view(b, lerp(0, 255, k), HALF, bx0, by0),
            ],
            _ => [
                off,
                view(
                    b,
                    255,
                    lerp(HALF, ONE, k),
                    lerp(bx0, bx1, k),
                    lerp(by0, by1, k),
                ),
            ],
        }
    };
    gpu::Layers { bg: C_ALBUM_BG, l }
}

/// Holds the frames of the pixel stream to one configuration a frame:
/// after the border (the display off), frame b + k must be configuration
/// k's picture for every k, none missed and none shown twice, and every
/// frame after the last must be the last. Returns how many border frames
/// came first and how many frames showed the last configuration.
fn one_configuration_a_frame(
    frames: &[Vec<u16>],
    images: &[Vec<u16>],
    width: usize,
    border: u16,
) -> Result<(usize, usize), String> {
    let b = frames
        .iter()
        .position(|f| f.iter().any(|&p| p != border))
        .ok_or("the display showed nothing but the border")?;
    let differ = |f: &Vec<u16>, img: &Vec<u16>| {
        let at = f.iter().zip(img).position(|(x, y)| x != y).unwrap_or(0);
        format!("({}, {})", at % width, at / width)
    };
    for (k, img) in images.iter().enumerate() {
        let Some(f) = frames.get(b + k) else {
            return Err(format!(
                "{} frames after the border for {} configurations",
                frames.len() - b,
                images.len()
            ));
        };
        if f != img {
            let which = images.iter().position(|i| i == f).map_or_else(
                || "no configuration's picture: a wrong, torn or late frame".to_owned(),
                |o| format!("configuration {o}'s picture: a frame missed or shown twice"),
            );
            return Err(format!(
                "frame {} is not configuration {k}'s picture (first pixel differing {}); it is {which}",
                b + k,
                differ(f, img)
            ));
        }
    }
    let last = images.last().ok_or("no configuration")?;
    for (n, f) in frames.iter().enumerate().skip(b + images.len()) {
        if f != last {
            return Err(format!(
                "frame {n}, after the last configuration, is not its picture (first pixel \
                 differing {})",
                differ(f, last)
            ));
        }
    }
    Ok((b, frames.len() - b - images.len()))
}

/// One run of the album, every check applied; returns the report.
fn album(
    design: &Design,
    dir: &Path,
    program: &[u8],
    per_phase: u32,
    pace: Pace,
) -> Result<String, String> {
    let mut photos = Vec::new();
    for name in ALBUM_PHOTOS {
        let (Some(jpg), Some(yuv)) = (
            testdata(&format!("{name}.jpg")),
            testdata(&format!("{name}.yuv")),
        ) else {
            return Ok("skipped: no test pictures".into());
        };
        photos.push((name, jpg, yuv));
    }
    let configs = 1 + 4 * per_phase;
    let mut boxed = b"ALBUM001".to_vec();
    boxed.extend_from_slice(&u64::from(per_phase).to_le_bytes());
    boxed.extend_from_slice(&(photos.len() as u64).to_le_bytes());
    for (_, jpg, _) in &photos {
        boxed.extend_from_slice(&(jpg.len() as u64).to_le_bytes());
        boxed.extend_from_slice(jpg);
        boxed.resize(boxed.len().next_multiple_of(8), 0);
    }
    // Where the program places things in the display's region: the two
    // 64 x 48 framebuffers, two photo surfaces as large as a slot holds
    // (64 x 64), the ring.
    let screen = (RASTER.h[0] as u32, RASTER.v[0] as u32);
    let slot_px = (SIM_LAYOUTS[0].tw * 32, SIM_LAYOUTS[0].th * 32);
    let surf_bytes = (u64::from(slot_px.0) * 2 * u64::from(slot_px.1)).next_multiple_of(4096);
    let surf = [
        GPU_DISPLAY.0 + 2 * FB_BYTES,
        GPU_DISPLAY.0 + 2 * FB_BYTES + surf_bytes,
    ];
    let ring = surf[1] + surf_bytes;
    let off = |a: u64| a - gpu::RAM_BASE;
    let frame_clocks = RASTER.h.iter().sum::<u64>() * RASTER.v.iter().sum::<u64>();
    let cap = limit(
        "RETICLE_RV64_SOC_CYCLES",
        4_000_000 + 2 * frame_clocks * u64::from(configs),
    );
    let run = run_gpu(
        design,
        dir,
        program,
        GpuRun {
            boxed: &boxed,
            who: "album",
            // The GPU writes the photo surfaces and JPEG's slots, nothing
            // else; the core never writes them (it writes the ring).
            gpu_writes: vec![(off(surf[0]), off(ring)), slots(GPU_JPEG, 0, GPU_SLOTS[0])],
            keep: usize::try_from(ring - GPU_DISPLAY.0).expect("small"),
        },
        pace,
        cap,
    )?;
    let text = run.lines.join("\n");
    let has = |want: &str| -> Result<(), String> {
        if run.lines.iter().any(|l| l == want) {
            Ok(())
        } else {
            Err(format!("no line `{want}`; console:\n{text}"))
        }
    };
    let find = |prefix: &str| -> Result<&String, String> {
        run.lines
            .iter()
            .find(|l| l.starts_with(prefix))
            .ok_or_else(|| format!("no line `{prefix}...`; console:\n{text}"))
    };
    has(&gpu_found("album"))?;
    has(&gpu_registers("album"))?;
    has(&format!(
        "album: fb {:#x} {:#x} photos {:#x} {:#x} stride {} ring {ring:#x}",
        GPU_DISPLAY.0,
        GPU_DISPLAY.0 + FB_BYTES,
        surf[0],
        surf[1],
        2 * slot_px.0
    ))?;
    // Each photograph's scale, chosen from its size and the screen's, and
    // the time its decode and blit took.
    let mut shown = Vec::new();
    let mut decoded = Vec::new();
    for (k, (name, jpg, _)) in photos.iter().enumerate() {
        let (w, h) = jpeg_size(jpg).ok_or_else(|| format!("{name}: no frame header"))?;
        let s = album_scale(w, h, screen, slot_px).ok_or("a photograph too large")?;
        if s != ALBUM_SCALES[k] {
            return Err(format!(
                "{name}: scale 1/{} chosen, not 1/{}",
                1 << s,
                1 << ALBUM_SCALES[k]
            ));
        }
        let (pw, ph) = (album_scaled(w, s), album_scaled(h, s));
        has(&format!(
            "album: photo {k} {w}x{h}, {} bytes, at 1/{}: {pw}x{ph}",
            jpg.len(),
            1 << s
        ))?;
        decoded.push(
            word_after(find(&format!("album: photo {k} decoded in "))?, "in")
                .unwrap_or("?")
                .to_owned(),
        );
        shown.push((
            AlbumPhoto {
                surface: gpu::Surface {
                    base: surf[k],
                    stride: 2 * slot_px.0,
                    w: pw,
                    h: ph,
                },
            },
            (w, h, s),
        ));
    }
    let done = find("album: done")?;
    let want_done = format!("album: done, {configs} configurations, frames ");
    if !done.starts_with(&want_done)
        || !done.ends_with(&format!(", underruns 0, status 0x30, irqs {}", configs + 2))
    {
        return Err(format!(
            "`{done}`: not {configs} configurations, no underrun, STATUS the display on in \
             layer mode and nothing else, and {} interrupts (two FENCEs, a FLIP each)",
            configs + 2
        ));
    }
    let cost = find("album: a frame ")?.clone();
    // The pictures the GPU took, at their scales, against ffmpeg's whole
    // pictures averaged.
    if run.pics.len() != 2 || run.pics.iter().any(|p| p.dec != 0) {
        return Err(format!(
            "the GPU took {} pictures, not 2 JPEG ones",
            run.pics.len()
        ));
    }
    let mut within = Vec::new();
    for ((p, (ph, (w, h, s))), (name, _, yuv)) in run.pics.iter().zip(&shown).zip(&photos) {
        if (p.w, p.h, p.fmt) != (ph.surface.w, ph.surface.h, 1) {
            return Err(format!(
                "{name} at 1/{}: {}x{} format {}, not {}x{} 4:2:0",
                1 << s,
                p.w,
                p.h,
                p.fmt,
                ph.surface.w,
                ph.surface.h
            ));
        }
        let want = gpu::ffmpeg_reduced(yuv, *w as usize, *h as usize, 1 << s);
        let d = gpu::max_diff(&p.planes(), &want);
        if d > REDUCED_TOLERANCE {
            return Err(format!(
                "{name} at 1/{}: {d} from ffmpeg's picture averaged, more than {REDUCED_TOLERANCE}",
                1 << s
            ));
        }
        within.push(d);
    }
    // The surfaces: each picture blitted 1:1 by the reference, and RAM's
    // surfaces the same, pixel for pixel.
    let keep = usize::try_from(ring - GPU_DISPLAY.0).expect("small");
    let mut mem = gpu::Mem {
        base: GPU_DISPLAY.0,
        bytes: vec![0; keep],
    };
    let ram = gpu::Mem {
        base: GPU_DISPLAY.0,
        bytes: run.display.clone(),
    };
    for (k, (p, (ph, _))) in run.pics.iter().zip(&shown).enumerate() {
        let whole = gpu::Rect {
            x: 0,
            y: 0,
            w: i64::from(p.w),
            h: i64::from(p.h),
        };
        mem.yuv_blit(&ph.surface, p, whole, whole, false, 2);
        if let Some(at) = mem
            .image(&ph.surface)
            .iter()
            .zip(ram.image(&ph.surface))
            .position(|(a, b)| *a != b)
        {
            return Err(format!(
                "photo {k}'s surface differs from the reference's blit at pixel ({}, {})",
                at as u32 % p.w,
                at as u32 / p.w
            ));
        }
    }
    // Every frame of the stream: the configuration due, rendered by the
    // reference from those surfaces.
    let images: Vec<Vec<u16>> = (0..configs)
        .map(|f| {
            album_frame(f, per_phase, screen, &shown[0].0, &shown[1].0)
                .frame(&mem, screen.0, screen.1)
        })
        .collect();
    let (border, after) = one_configuration_a_frame(&run.frames, &images, screen.0 as usize, 0)?;
    Ok(format!(
        "{} frames of the stream: {border} of the border, then the {configs} configurations \
         one a frame, then the last {after} more; the pictures within {within:?} of ffmpeg's \
         averaged; decoded and blitted in {} clocks; `{cost}`; `{done}`; {} clocks simulated, \
         {} instructions, in {:.1} s ({:.0} clocks a second); GPU {} transfers ({} \
         writes){}; {}",
        run.frames.len(),
        decoded.join(" and "),
        run.simulated,
        run.instret,
        run.secs,
        run.simulated as f64 / run.secs.max(1e-9),
        run.gpu_transfers,
        run.gpu_writes,
        run.stall
            .as_ref()
            .map_or(String::new(), |(r, worst)| format!(
                "; RAM refused {r} clocks; the most transfers of others each master (core, \
             h264_accel, GPU) waited through: {worst:?}"
            )),
        run.memory
    ))
}

/// `sw/album.c` on the core, through the GPU's ring and its layer
/// registers only: two photographs decoded at a scale the program chooses
/// from each one's size and the screen's (DEC_START's JPEG scale), each
/// blitted into its own surface; then the display in layer mode, one
/// configuration a frame, committed at vertical blanking on the FLIP
/// interrupt — photo A zoomed from 1x to 2x and panned by sub-pixel
/// steps on layer 0, photo B crossfaded over it on layer 1 by its alpha,
/// then A taken away and B zoomed back out to 1x and panned. The pixel
/// stream is decoded at every clock; after the border, frame k must be
/// configuration k exactly as the reference renders it from the decoded
/// pictures (`tests/rv64_soc/gpu.rs`, written from gpu2d's README), so
/// every configuration is shown, whole, for exactly one frame, in order;
/// the decoded pictures are held to ffmpeg's whole pictures averaged
/// (`REDUCED_TOLERANCE`), and the surfaces in RAM to the reference's
/// blits pixel for pixel; the program's lines about the device, the
/// scales and the end are checked; every write on the RAM data port is
/// checked for who made it.
///
/// Would catch: a scale chosen wrong, or DEC_START's scale field encoded
/// wrong (the picture's size, the jpeg_dec layout check); a layer
/// register written wrong or in the wrong field (origin, step, alpha,
/// size, stride, base: the frame would differ from the reference's); a
/// commit taken a frame late or early, or the program missing a frame
/// (a configuration shown twice); the FLIP interrupt not reaching the
/// core (no end); the device tree's regions and the program disagreeing.
/// Would not catch: what gpu2d's own tests check and this does not repeat
/// (every corner of the layers' arithmetic, clamping, steps near 2), a
/// reduced decode wrong by less than the tolerance, a step or origin
/// wrong by so little that no sample moves by 1/256 of a pixel over the
/// 48 lines (planted: DY one 65 536th too large passed; 1/256 too large
/// failed at configuration 0), the layers' memory bandwidth at the
/// board's size (the simulations' 64 x 48 raster with RAM answering at
/// once, or stalling, never runs short), or anything on a part.
///
/// Four frames a phase, 17 configurations; twice, at most
/// `RETICLE_TEST_JOBS` at once: RAM answering at once, for the clocks,
/// and refusing three clocks in ten, the arbiter's bounds checked.
#[test]
fn the_core_shows_a_photo_album_through_the_gpu() {
    show_album(4);
}

/// The same with 24 frames a phase: 97 configurations, finer steps.
#[test]
#[ignore = "a minute: a longer album, twice"]
fn the_core_shows_a_longer_photo_album_through_the_gpu() {
    show_album(24);
}

fn show_album(per_phase: u32) {
    let Some(dir) = example() else { return };
    let Some(program) = bare_program(&dir, "album.c") else {
        return;
    };
    let design = design_of(&dir, Some(Top::Sim));
    let paces = [
        ("RAM answering at once", Pace::Now),
        ("RAM stalling", Pace::Stall(7)),
    ];
    let results = jobs::map(&paces, |&(_, pace)| {
        album(&design, &dir, &program, per_phase, pace)
    });
    let mut failed = Vec::new();
    for ((name, _), r) in paces.iter().zip(results) {
        match r {
            Ok(report) => println!("{name}: {report}"),
            Err(e) => {
                println!("{name}: {e}");
                failed.push(format!("{name}: {e}"));
            }
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}

// ---------------------------------------------------------------------------
// The board's memory map
// ---------------------------------------------------------------------------

/// The memory Linux is left on the board, in bytes: 32 MiB less the
/// GPU's three regions (README.md, "The board's memory").
const LINUX_BYTES: u64 = 0x135_8000;

/// A node's `reg` (one address and size of two cells each) in the device
/// tree's source, found by the node's name and unit address.
fn dts_reg(dts: &str, node: &str) -> Option<(u64, u64)> {
    let at = dts.find(&format!("{node} {{"))?;
    let rest = &dts[at..dts[at..].find("};")? + at];
    let reg = rest.split("reg = <").nth(1)?.split('>').next()?;
    let cells: Vec<u64> = reg
        .split_whitespace()
        .map(|c| u64::from_str_radix(c.trim_start_matches("0x"), 16))
        .collect::<Result<_, _>>()
        .ok()?;
    match cells[..] {
        [ah, al, sh, sl] => Some((ah << 32 | al, sh << 32 | sl)),
        _ => None,
    }
}

/// A parameter's default in `rtl/rv64_soc.v`'s `rv64_soc`: the board's
/// build.
fn board_parameter(rtl: &str, name: &str) -> Option<u64> {
    let at = rtl.find("module rv64_soc #(")?;
    let header = &rtl[at..at + rtl[at..].find(") (")?];
    header.lines().find_map(|l| {
        let l = l.trim().strip_prefix("parameter ")?;
        let (n, v) = l.split_once('=')?;
        (n.trim() == name).then(|| v.trim().trim_end_matches(',').parse().ok())?
    })
}

/// The device tree's memory and reserved regions against the board's
/// build in `rtl/rv64_soc.v`: the memory is the board's 32 MiB; the
/// display region holds two framebuffers of the panel's size, two photo
/// surfaces as large as a decoder slot holds and the ring; each decoder's
/// region holds its slots at the board's layout; every reserved region
/// is inside the memory and apart from every other; the GPU's node names
/// them; and what is left is `LINUX_BYTES`, the figure README.md states.
///
/// Would catch: the tree, the RTL's board parameters and README.md's
/// figures drifting apart (a layout, a slot count or a region resized in
/// one and not the others), two regions overlapping. Would not catch: a
/// region larger than it needs to be (only "at least" is asked, and the
/// Linux figure), or whether the board build fits its part.
#[test]
fn the_board_memory_map_holds_the_board_build() {
    let Some(dir) = example() else { return };
    let dts = read(&dir, "sw/rv64_soc.dts");
    let rtl = read(&dir, "rtl/rv64_soc.v");
    let p = |name: &str| {
        board_parameter(&rtl, name).unwrap_or_else(|| panic!("no parameter {name} in rv64_soc"))
    };
    let reg = |node: &str| dts_reg(&dts, node).unwrap_or_else(|| panic!("no reg for {node}"));
    let memory = reg("memory@80000000");
    assert_eq!(memory, (0x8000_0000, 32 << 20), "the board's 32 MiB");
    let layout = |d: &str| gpu::Layout {
        tw: p(&format!("{d}_TW")) as u32,
        th: p(&format!("{d}_TH")) as u32,
    };
    let (jl, ml) = (layout("JPEG"), layout("MPEG2"));
    let slot = |l: gpu::Layout| u64::from(l.frame_rows()) * 4096;
    assert_eq!(slot(jl), 1440 << 10, "README.md's JPEG slot of 1 440 KiB");
    assert_eq!(slot(ml), 648 << 10, "README.md's MPEG-2 slot of 648 KiB");
    let fb = (2 * p("H_ACTIVE") * p("V_ACTIVE")).next_multiple_of(4096);
    // The photo surfaces hold what a JPEG slot holds.
    let surface = (2 * u64::from(jl.tw * 32) * u64::from(jl.th * 32)).next_multiple_of(4096);
    let display = reg("gpu-display@818b0000");
    let jpeg = reg("gpu-jpeg@815e0000");
    let mpeg2 = reg("gpu-mpeg2@81358000");
    let h264 = reg("h264-frames@81258000");
    assert!(
        display.1 >= 2 * fb + 2 * surface + 4096,
        "the display region holds two framebuffers, two photo surfaces and the ring"
    );
    assert!(jpeg.1 >= p("GPU_JPEG_NSLOT") * slot(jl), "JPEG's slots");
    assert!(mpeg2.1 >= p("GPU_MPEG2_NSLOT") * slot(ml), "MPEG-2's slots");
    assert_eq!(
        p("GPU_H264"),
        0,
        "the board's build has no H.264 in the GPU"
    );
    let regions = [display, jpeg, mpeg2, h264];
    for (k, a) in regions.iter().enumerate() {
        assert!(
            a.0 >= memory.0 && a.0 + a.1 <= memory.0 + memory.1 && a.0 % 4096 == 0,
            "region {k} is not inside the memory, page aligned"
        );
        for b in &regions[k + 1..] {
            assert!(a.0 + a.1 <= b.0 || b.0 + b.1 <= a.0, "regions overlap");
        }
    }
    assert!(
        dts.contains("memory-region = <&gpu_display>, <&gpu_jpeg>, <&gpu_mpeg2>;")
            && dts.contains("memory-region-names = \"display\", \"jpeg\", \"mpeg2\";"),
        "the GPU's node names its three regions"
    );
    // h264-frames is `disabled`: Linux keeps it. The rest is Linux's.
    let reserved = display.1 + jpeg.1 + mpeg2.1;
    assert_eq!(memory.1 - reserved, LINUX_BYTES, "what Linux is left");
    assert_eq!(
        mpeg2.0 - memory.0,
        LINUX_BYTES,
        "Linux's is the memory below the GPU's regions"
    );
    println!(
        "board: a slot {} KiB (JPEG), {} KiB (MPEG-2); display {} KiB, JPEG {} KiB, MPEG-2 {} \
         KiB; Linux {} KiB",
        slot(jl) >> 10,
        slot(ml) >> 10,
        display.1 >> 10,
        jpeg.1 >> 10,
        mpeg2.1 >> 10,
        LINUX_BYTES >> 10
    );
}

// ---------------------------------------------------------------------------
// The display's margin in the system, with the core taking the memory
// ---------------------------------------------------------------------------

/// A program for the margin measurement: it turns the display on at
/// `GPU_DISPLAY` by the GPU's registers (stride, base, ENABLE with
/// COMMIT), then copies a 2 KiB block in RAM a doubleword at a time,
/// for ever: a load and a store every few instructions, each one a
/// random access to the memory, which is the core at its most demanding
/// short of a cache it does not have.
fn copy_loop_program() -> Vec<u32> {
    use rv::*;
    vec![
        lui(T0, 0x10020), // the GPU's registers
        addi(T1, 0, 128), // SCAN_STRIDE: a 64-pixel line
        sw(T1, T0, 0x38),
        lui(T1, 0x818B0), // SCAN_BASE (the low 32 bits of the sign-extended value)
        sw(T1, T0, 0x34),
        addi(T1, 0, 3), // SCAN_CTRL: ENABLE and COMMIT
        sw(T1, T0, 0x30),
        auipc(T2, 0x100), // from RAM + 1 MiB
        andi(T2, T2, -8),
        auipc(T3, 0x200), // to RAM + 2 MiB
        andi(T3, T3, -8),
        addi(T4, 0, 0),
        add(T5, T2, T4), // loop:
        ld(T6, T5, 0),
        add(T5, T3, T4),
        sd(T6, T5, 0),
        addi(T4, T4, 8),
        andi(T4, T4, 0x7F8),
        beq(0, 0, -24),
    ]
}

/// What the margin probe saw: for every line due once the display was
/// on, the clocks between its last doubleword and the event it was due
/// at (negative: late), as `tests/ip_gpu2d.rs` times the same lines.
#[derive(Default)]
struct Margin {
    /// The clock each line of the current frame was wholly fetched.
    done_at: Vec<Option<u64>>,
    slack: Vec<i64>,
    late: u64,
    /// Clocks each line's fetch took, first request to last word.
    fetch: Vec<u64>,
    started: Option<u64>,
    busy: bool,
    fl: u64,
    /// A frame's restart has been seen: every line from here is timed.
    armed: bool,
}

/// The display's margin on `rv64_soc_sim` built with `edits`, the RAM
/// data port shaped like the board's SDRAM and the core in
/// `copy_loop_program`, over `frames` frames from the first restart of
/// the display: (lines due, late, least and mean slack, mean and most
/// fetch, the GPU's own UNDERRUNS, core transfers, GPU transfers).
fn display_margin(dir: &Path, edits: &[(&str, &str)], frames: u64) -> MarginReport {
    let design = build_edited(dir, Some(Top::Sim.module()), edits)
        .elaboration
        .design
        .expect("a design");
    let mut soc = Soc::with(&design, dir, Top::Sim, Pace::Sdram);
    let program: Vec<u8> = copy_loop_program()
        .iter()
        .flat_map(|w| w.to_le_bytes())
        .collect();
    soc.load(0, &program);
    let [fl, ev_hit, ev_line, busy, a_en, unders] = [
        "u_scan.fl",
        "u_scan.ev_hit",
        "u_scan.ev_line",
        "u_scan.busy",
        "u_scan.a_en",
        "unders",
    ]
    .map(|n| soc.net(&format!("soc.gpu.{n}")));
    let va = RASTER.v[0];
    let vt: u64 = RASTER.v.iter().sum();
    let frame_clocks = RASTER.h.iter().sum::<u64>() * vt;
    let mut m = Margin {
        done_at: vec![None; va as usize],
        ..Margin::default()
    };
    let mut until = None;
    let mut unders0 = 0;
    let mut core0 = 0;
    while until.is_none_or(|u| soc.cycles < u) {
        assert!(soc.cycles < 40 * frame_clocks, "the display never came on");
        let b = soc.get(busy) != 0;
        if b && !m.busy {
            m.started = Some(soc.cycles);
        }
        m.busy = b;
        let f = soc.get(fl);
        if f == 0 && m.fl != 0 {
            m.done_at = vec![None; va as usize];
            if !m.armed {
                unders0 = soc.get(unders);
                core0 = soc.masters[0];
                until = Some(soc.cycles + frames * frame_clocks);
            }
            m.armed = true;
        }
        if f == m.fl + 1 && m.armed {
            m.done_at[m.fl as usize] = Some(soc.cycles);
            if let Some(t) = m.started.take() {
                m.fetch.push(soc.cycles - t);
            }
        }
        m.fl = f;
        if soc.get(ev_hit) != 0 && m.armed && soc.get(a_en) != 0 {
            let e = soc.get(ev_line);
            let due = if e + 1 < va {
                Some(e + 1)
            } else if e == vt - 1 {
                Some(0)
            } else {
                None
            };
            if let Some(n) = due {
                match m.done_at[n as usize] {
                    Some(t) => m.slack.push((soc.cycles - t) as i64),
                    None => {
                        m.late += 1;
                        m.slack.push(-1);
                    }
                }
            }
        }
        soc.step();
    }
    let on_time: Vec<i64> = m.slack.iter().copied().filter(|&s| s >= 0).collect();
    MarginReport {
        due: m.slack.len() as u64,
        late: m.late,
        least: on_time.iter().copied().min(),
        mean: on_time.iter().sum::<i64>() / on_time.len().max(1) as i64,
        fetch_mean: m.fetch.iter().sum::<u64>() / m.fetch.len().max(1) as u64,
        fetch_most: m.fetch.iter().copied().max().unwrap_or(0),
        underruns: soc.get(unders) - unders0,
        core: soc.masters[0] - core0,
        clocks: frames * frame_clocks,
    }
}

struct MarginReport {
    due: u64,
    late: u64,
    least: Option<i64>,
    mean: i64,
    fetch_mean: u64,
    fetch_most: u64,
    underruns: u64,
    /// Transfers the core had in the measured clocks.
    core: u64,
    clocks: u64,
}

impl std::fmt::Display for MarginReport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} lines due, {} late (UNDERRUNS {}); slack least {} mean {} clocks; a line's \
             fetch mean {} most {} clocks of 114; the core {} transfers in {} clocks",
            self.due,
            self.late,
            self.underruns,
            self.least.map_or("-".to_owned(), |l| l.to_string()),
            self.mean,
            self.fetch_mean,
            self.fetch_most,
            self.core,
            self.clocks
        )
    }
}

/// The arbiter as round robin over all three masters, as it was before
/// the GPU came: no priority master.
const ROUND_ROBIN: (&str, &str) = (".PRIO  (2),", ".PRIO  (3),");

/// The display's margin in the system: `rv64_soc_sim`'s 64-pixel line
/// takes 16 doublewords in 114 clocks, which on the SDRAM-shaped memory
/// (four clocks a doubleword in a run) is 56 % of the memory's time, the
/// board panel's share; the core copies memory flat out beside it. With
/// the arbiter as built (the GPU first, 16 transfers in a row) no line
/// may be late, by the test's own timing of every line and by the GPU's
/// UNDERRUNS; with the arbiter round robin, lines must be late — which
/// is the measurement behind the policy, and shows the test loads the
/// arbiter enough to tell the two apart.
///
/// Would catch: an arbiter that lets the core between the GPU's
/// transfers (the park removed, the priority lost), and any change that
/// makes the display miss its deadline beside a busy core. Would not
/// catch: the board's real memory controller (the SDRAM model is a
/// model, `tests/ip_gpu2d.rs` says of what), the core's fetches, which
/// have a port of their own here but would share the board's one memory,
/// or the GPU's engine and decoders competing with the display inside
/// the GPU (gpu2d's own margin tests).
#[test]
fn the_display_keeps_its_margin_beside_a_busy_core() {
    let Some(dir) = example() else { return };
    let cases: [(&str, Vec<(&str, &str)>); 2] = [
        ("the GPU first, 16 in a row", vec![]),
        ("round robin", vec![ROUND_ROBIN]),
    ];
    let results = jobs::map(&cases, |(_, edits)| display_margin(&dir, edits, 2));
    for ((name, _), r) in cases.iter().zip(&results) {
        println!("{name}: {r}");
    }
    let (first, rr) = (&results[0], &results[1]);
    assert!(first.due >= 90, "{} lines timed", first.due);
    assert_eq!(
        (first.late, first.underruns),
        (0, 0),
        "lines late with the GPU first: {first}"
    );
    assert!(
        rr.late > 0 && rr.underruns > 0,
        "no line late with round robin, so this test does not load the arbiter: {rr}"
    );
}

/// The same for the README's table: more frames, and the run length
/// swept.
#[test]
#[ignore = "ten seconds or so: the margin at several arbiter policies, for README.md"]
fn the_display_margin_measured_longer() {
    let Some(dir) = example() else { return };
    let runs = ["2", "4", "8", "16", "32"];
    let mut cases: Vec<(String, Vec<(String, String)>)> = runs
        .iter()
        .map(|r| {
            (
                format!("the GPU first, {r} in a row"),
                vec![(
                    "parameter GPU_RUN   = 16,".to_owned(),
                    format!("parameter GPU_RUN   = {r},"),
                )],
            )
        })
        .collect();
    cases.push((
        "round robin".to_owned(),
        vec![(ROUND_ROBIN.0.to_owned(), ROUND_ROBIN.1.to_owned())],
    ));
    let results = jobs::map(&cases, |(_, edits)| {
        let e: Vec<(&str, &str)> = edits
            .iter()
            .map(|(a, b)| (a.as_str(), b.as_str()))
            .collect();
        display_margin(&dir, &e, 6)
    });
    for ((name, _), r) in cases.iter().zip(&results) {
        println!("{name}: {r}");
    }
}

// ---------------------------------------------------------------------------
// The GPU's H.264 option
// ---------------------------------------------------------------------------

/// `rv64_soc_sim` with `GPU_H264` = 1, the option the board's part cannot
/// hold beside JPEG and MPEG-2: it elaborates, the compiled engine takes
/// it, and the GPU's `DEC_PARAMS`, read by the core, says all three
/// decoders are built with their slots (JPEG 2, MPEG-2 4, H.264 6).
///
/// Would catch: the option not elaborating or not reaching gpu2d, or a
/// decoder it builds that the compiled engine refuses. Would not catch:
/// anything about decoding H.264 through the GPU in this system (not run
/// here; `tests/ip_gpu2d.rs` decodes H.264 through the GPU alone).
#[test]
fn the_gpu_h264_option_builds() {
    let Some(dir) = example() else { return };
    let design = build_edited(
        &dir,
        Some(Top::Sim.module()),
        &[("parameter GPU_H264  = 0,", "parameter GPU_H264  = 1,")],
    )
    .elaboration
    .design
    .expect("a design");
    let mut soc = Soc::with(&design, &dir, Top::Sim, Pace::Now);
    let program = {
        use rv::*;
        vec![
            auipc(T1, 1),     // t1 = RAM + 0x1000
            lui(T0, 0x10020), // the GPU's registers
            lw(T2, T0, 0x58), // DEC_PARAMS
            sd(T2, T1, 0),
            addi(T3, 0, 1),
            sd(T3, T1, 8),
            SPIN,
        ]
    };
    let bytes: Vec<u8> = program.iter().flat_map(|w| w.to_le_bytes()).collect();
    soc.load(0, &bytes);
    for _ in 0..2_000 {
        if soc.ram[RESULTS / 8 + 1] == 1 {
            break;
        }
        soc.step();
    }
    assert_eq!(soc.ram[RESULTS / 8 + 1], 1, "the program did not finish");
    assert_eq!(
        soc.ram[RESULTS / 8],
        7 | 2 << 8 | 4 << 16 | 6 << 24,
        "DEC_PARAMS: all three decoders and their slots"
    );
}

/// A Verilog `integer` used only as a `for` index (`integer i;` in
/// `h264_tokin`, shared by several processes) is a procedural temporary,
/// not state: between two runs of a process its value is whatever the
/// last loop left, and which process ran last is the engines' own
/// ordering. The two engines legitimately disagree on it (the event-driven
/// engine still held the forced 0 at clock 0, the compiled one the loop's
/// final 4), so the whole-system comparison leaves 32-bit nets whose last
/// name component is `i`, `j` or `k` out. It would miss a real 32-bit
/// signal so named; there is none in this design.
fn is_loop_index(name: &str, width: u32) -> bool {
    width == 32 && matches!(name.rsplit('.').next(), Some("i" | "j" | "k"))
}
