//! `examples/rv64_soc/sw/linux/gpu2d`: the Linux DRM driver of the SoC's
//! 2D GPU, `gpu2d`.
//!
//! | Test | What it shows | Needs |
//! |------|---------------|-------|
//! | `the_driver_uses_the_registers_and_opcodes_the_gpu_documents` | every register offset, opcode and the `ID` the driver's source names are the ones `ip/video/gpu2d/README.md` gives | nothing |
//! | `the_driver_and_its_test_program_compile` | the driver compiles in the kernel tree `tools/rv64_soc_build.sh linux-gpu2d` configured, with `W=1` and warnings as errors, and `/init`'s program against that kernel's uapi headers | that build, `make`, clang |
//! | `linux_shows_and_draws_through_the_gpu` (ignored: about an hour) | Linux with the driver boots on `rv64_soc_sim`, the GPU and all; the driver probes, DRM registers it and the fbdev console comes up on the display; `/init` draws two pictures through the ring, halts the engine on purpose and is told EIO, draws again after the driver's reset, flips between the pictures through KMS, then shows two configurations of the overlay planes (scaled, moved, blended), and the pixel stream shows exactly those four frames | `tools/rv64_soc_build.sh linux-gpu2d` |
//!
//! The simulation is `tests/rv64_soc.rs`'s, on the compiled engine,
//! written again here in the part this needs (RAM answered in the clock
//! of the request, the console decoded from `uart_tx`); the GPU's
//! reference renderer and pixel-stream decoder are `tests/rv64_soc/gpu.rs`,
//! included unchanged.

#![cfg(all(feature = "ip", feature = "verilog", feature = "sim"))]
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "bus fields are the width the bus has; the rates are printed, not compared"
)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use reticle::diag::Diagnostics;
use reticle::ip::{self, PathProvider};
use reticle::ir::Design;
use reticle::logic::Logic;
use reticle::sim::compiled::{CompileOptions, CompiledSim};
use reticle::sim::{MemoryFiles, NetHandle};
use reticle::source::SourceMap;

/// The walk that finds the IP library's manifests.
#[path = "library_walk/mod.rs"]
mod library_walk;

/// The GPU's reference renderer and pixel-stream decoder, as
/// `tests/rv64_soc.rs` uses them; only part of it is needed here.
#[allow(dead_code)]
#[path = "rv64_soc/gpu.rs"]
mod gpu;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// The driver's directory, when this copy of the crate has it.
fn driver_dir() -> Option<PathBuf> {
    let dir = root().join("examples/rv64_soc/sw/linux/gpu2d");
    if dir.join("gpu2d_drv.c").is_file() {
        Some(dir)
    } else {
        println!("skipping: examples/rv64_soc/sw/linux/gpu2d is not in this copy of the crate");
        None
    }
}

// ---------------------------------------------------------------------------
// The source against the GPU's README
// ---------------------------------------------------------------------------

/// `#define PREFIX<NAME> <hex>` lines of a C file, by name.
fn c_defines(text: &str, prefix: &str) -> BTreeMap<String, u64> {
    let mut out = BTreeMap::new();
    for line in text.lines() {
        let mut words = line.split_whitespace();
        if words.next() != Some("#define") {
            continue;
        }
        let (Some(name), Some(value)) = (words.next(), words.next()) else {
            continue;
        };
        let Some(name) = name.strip_prefix(prefix) else {
            continue;
        };
        if let Some(hex) = value.strip_prefix("0x") {
            let v = u64::from_str_radix(hex, 16).expect("a hex value");
            out.insert(name.to_owned(), v);
        }
    }
    out
}

/// The cells of a Markdown table row, trimmed, or `None` for a line that
/// is not one.
fn cells(line: &str) -> Option<Vec<String>> {
    let line = line.trim();
    if !line.starts_with('|') {
        return None;
    }
    Some(
        line.trim_matches('|')
            .split('|')
            .map(|c| c.trim().trim_matches('`').to_owned())
            .collect(),
    )
}

#[test]
fn the_driver_uses_the_registers_and_opcodes_the_gpu_documents() {
    let Some(dir) = driver_dir() else { return };
    let readme = fs::read_to_string(root().join("ip/video/gpu2d/README.md"))
        .expect("ip/video/gpu2d/README.md");
    let source = fs::read_to_string(dir.join("gpu2d_drv.c")).expect("gpu2d_drv.c");

    // "Registers": | `0x18` | `CMD_BASE` | ... ; "Commands": | `0x01` | SET_DST | ...
    let mut registers = BTreeMap::new();
    let mut opcodes = BTreeMap::new();
    for row in readme.lines().filter_map(cells) {
        if row.len() < 3 {
            continue;
        }
        let Some(hex) = row[0].strip_prefix("0x") else {
            continue;
        };
        let Ok(value) = u64::from_str_radix(hex, 16) else {
            continue;
        };
        let name = row[1].clone();
        if name
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        {
            // The two tables are told apart by their third column: a
            // register's access, a command's words (a number first).
            if ["R", "R/W", "R/W lanes", "R / W1C lanes"].contains(&row[2].as_str()) {
                registers.insert(name, value);
            } else if row[2].chars().next().is_some_and(|c| c.is_ascii_digit()) {
                opcodes.insert(name, value);
            }
        }
    }
    assert!(
        registers.len() >= 30 && opcodes.len() >= 15,
        "the README's tables were not found: {} registers, {} opcodes",
        registers.len(),
        opcodes.len()
    );

    let regs = c_defines(&source, "GPU2D_REG_");
    let ops = c_defines(&source, "GPU2D_OP_");
    assert!(
        regs.len() >= 20 && ops.len() >= 15,
        "the driver's defines were not found"
    );
    for (name, value) in &regs {
        assert_eq!(
            registers.get(name),
            Some(value),
            "the driver's GPU2D_REG_{name} is {value:#04x}; the README says {:?}",
            registers.get(name)
        );
    }
    for (name, value) in &ops {
        assert_eq!(
            opcodes.get(name),
            Some(value),
            "the driver's GPU2D_OP_{name} is {value:#04x}; the README says {:?}",
            opcodes.get(name)
        );
    }
    // Every opcode the README lists is one the driver knows by name, so
    // that its check of a submission is written against all of them.
    for name in opcodes.keys() {
        assert!(ops.contains_key(name), "the driver has no GPU2D_OP_{name}");
    }
    let id = c_defines(&source, "GPU2D_ID_");
    assert_eq!(
        id.get("GP2D"),
        Some(&0x4750_3244),
        "the ID the driver probes for"
    );
    assert!(
        readme.contains("`0x4750_3244` (\"GP2D\")"),
        "the README's ID has moved"
    );
    println!(
        "{} registers and {} opcodes of the driver agree with the README",
        regs.len(),
        ops.len()
    );
}

// ---------------------------------------------------------------------------
// What tools/rv64_soc_build.sh builds
// ---------------------------------------------------------------------------

fn cache() -> PathBuf {
    std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
        .unwrap_or_else(|| PathBuf::from(".cache"))
        .join("reticle")
}

/// Where `tools/rv64_soc_build.sh` leaves what it builds.
fn software() -> PathBuf {
    std::env::var_os("RETICLE_RV64_SOC_SW")
        .map_or_else(|| cache().join("rv64-soc/out"), PathBuf::from)
}

fn found(program: &str) -> bool {
    Command::new(program)
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

/// Compiles `gpu2d_drv.c` as it is now in the kernel tree the build
/// configured (copying it into the build's own copy of the tree first,
/// as the build does), with `W=1` and `-Werror`; and `gpu2d_test.c`
/// against the uapi headers that build installed, with `-Wall -Wextra
/// -Werror`. Skips when that build has not been made.
#[test]
fn the_driver_and_its_test_program_compile() {
    let Some(dir) = driver_dir() else { return };
    let work = cache().join("rv64-soc");
    let src = work.join("linux-gpu2d-src");
    let build = work.join("linux-gpu2d");
    let headers = work.join("linux-gpu2d-headers/include");
    if !build.join(".config").is_file() || !src.join("Makefile").is_file() || !headers.is_dir() {
        println!(
            "skipping: {} is not configured (run `tools/rv64_soc_build.sh linux-gpu2d`)",
            build.display()
        );
        return;
    }
    if !found("make") || !found("clang") {
        println!("skipping: make or clang is not on PATH");
        return;
    }
    let target = src.join("drivers/gpu/drm/reticle-gpu2d");
    fs::create_dir_all(&target).expect("the driver's directory in the build's tree");
    for f in ["Kconfig", "Makefile", "gpu2d_drv.c", "gpu2d_drm.h"] {
        // Replaced, never written through: these are the build's copies.
        let _ = fs::remove_file(target.join(f));
        fs::copy(dir.join(f), target.join(f)).expect("copy the driver");
    }
    let out = Command::new("nice")
        .arg("make")
        .arg("-C")
        .arg(&src)
        .arg(format!("O={}", build.display()))
        .args(["ARCH=riscv", "LLVM=1", "W=1", "KCFLAGS=-Werror"])
        .arg("drivers/gpu/drm/reticle-gpu2d/gpu2d_drv.o")
        .output()
        .expect("make runs");
    assert!(
        out.status.success(),
        "the driver does not compile:\n{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let scratch = std::env::temp_dir().join(format!("reticle-gpu2d-test-{}", std::process::id()));
    fs::create_dir_all(&scratch).expect("scratch");
    let exe = scratch.join("gpu2d_init");
    let out = Command::new("clang")
        .args([
            "--target=riscv64-unknown-linux-gnu",
            "-march=rv64imac",
            "-mabi=lp64",
            "-nostdlib",
            "-static",
            "-ffreestanding",
            "-fno-pic",
            "-fuse-ld=lld",
            "-O2",
            "-Wall",
            "-Wextra",
            "-Werror",
        ])
        .arg(format!("-I{}", headers.display()))
        .arg(format!("-I{}", dir.display()))
        .arg("-o")
        .arg(&exe)
        .arg(dir.join("gpu2d_test.c"))
        .output()
        .expect("clang runs");
    let _ = fs::remove_dir_all(&scratch);
    assert!(
        out.status.success(),
        "gpu2d_test.c does not compile:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    println!("the driver and gpu2d_test.c compile without a warning");
}

// ---------------------------------------------------------------------------
// The SoC, simulated
// ---------------------------------------------------------------------------

/// Main memory: 64 MiB at 0x8000_0000 (`RAM_ABITS` = 26).
const RAM_BYTES: usize = 1 << 26;
/// Clocks per serial bit: sixteen times the divisor of 1.
const BIT: u64 = 16;

/// `rv64_soc_sim`'s raster: 64 x 48 in 114 x 56.
const RASTER: gpu::Raster = gpu::Raster {
    h: [64, 8, 8, 34],
    v: [48, 2, 2, 4],
};

/// `rv64_soc_sim` elaborated from `examples/rv64_soc/reticle.proj`.
fn soc_design(dir: &Path) -> Design {
    let text = fs::read_to_string(dir.join("reticle.proj")).expect("reticle.proj");
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let mut project =
        ip::load_project(&mut map, "reticle.proj", &text, &mut diags).expect("reticle.proj parses");
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    project.top = Some("rv64_soc_sim".to_owned());
    let index = library_walk::index(dir, &project);
    let at = dir.to_path_buf();
    let mut provider = PathProvider::new(".", move |path: &str| {
        fs::read_to_string(at.join(path)).ok()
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
    elaboration
        .design
        .expect("the project elaborates to a design")
}

/// An 8N1 receiver at `BIT` clocks a bit, fed a sample a clock.
#[derive(Default)]
struct Rx {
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
                    match t / BIT {
                        0 => {
                            if level {
                                self.at = None;
                            }
                        }
                        k @ 1..=8 => self.byte |= u8::from(level) << (k - 1),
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

/// The frames the display showed, a run of equal frames kept once with
/// its count.
#[derive(Default)]
struct Shown {
    runs: Vec<(Vec<u16>, u64)>,
}

impl Shown {
    fn push(&mut self, frame: Vec<u16>) {
        match self.runs.last_mut() {
            Some((f, n)) if *f == frame => *n += 1,
            _ => self.runs.push((frame, 1)),
        }
    }
}

/// `rv64_soc_sim` on the compiled engine, both RAM ports answered in the
/// clock of the request, the console and the pixel stream decoded.
struct Soc<'d> {
    sim: CompiledSim<'d>,
    ram: Vec<u64>,
    rx: Rx,
    console: Vec<u8>,
    cycles: u64,
    echo: bool,
    screen: gpu::Display,
    shown: Shown,
    nets: Nets,
}

struct Nets {
    i_req: NetHandle,
    i_addr: NetHandle,
    i_rdata: NetHandle,
    d_req: NetHandle,
    d_we: NetHandle,
    d_addr: NetHandle,
    d_be: NetHandle,
    d_wdata: NetHandle,
    d_rdata: NetHandle,
    uart_tx: NetHandle,
    vid: [NetHandle; 6],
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
        files.insert(
            "sw/bootrom.hex",
            fs::read_to_string(dir.join("sw/bootrom.hex")).expect("sw/bootrom.hex"),
        );
        let top = design
            .modules
            .iter()
            .map(|(_, m)| m.name.as_str().to_owned())
            .find(|m| m == "rv64_soc_sim" || m.starts_with("rv64_soc_sim$"))
            .expect("rv64_soc_sim is built");
        let sim = CompiledSim::new(
            design,
            CompileOptions {
                top: Some(top),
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
        let nets = Nets {
            i_req: net("ram_i_req"),
            i_addr: net("ram_i_addr"),
            i_rdata: net("ram_i_rdata"),
            d_req: net("ram_d_req"),
            d_we: net("ram_d_we"),
            d_addr: net("ram_d_addr"),
            d_be: net("ram_d_be"),
            d_wdata: net("ram_d_wdata"),
            d_rdata: net("ram_d_rdata"),
            uart_tx: net("uart_tx"),
            vid: [
                "vid_de",
                "vid_hs",
                "vid_vs",
                "vid_sof",
                "vid_sol",
                "vid_pixel",
            ]
            .map(net),
            pc: net("soc.base.cpu.dbg_pc"),
            instret: net("soc.base.cpu.minstret_r"),
        };
        let (rst_n, uart_rx, i_ready, d_ready) = (
            net("rst_n"),
            net("uart_rx"),
            net("ram_i_ready"),
            net("ram_d_ready"),
        );
        let mut soc = Soc {
            sim,
            ram: vec![0; RAM_BYTES / 8],
            rx: Rx {
                last: true,
                ..Rx::default()
            },
            console: Vec::new(),
            cycles: 0,
            echo: std::env::var_os("RETICLE_RV64_SOC_ECHO").is_some(),
            screen: gpu::Display::new(RASTER),
            shown: Shown::default(),
            nets,
        };
        soc.sim.set(i_ready, Logic::from_u64(1, 1));
        soc.sim.set(d_ready, Logic::from_u64(1, 1));
        soc.sim.set(uart_rx, Logic::from_u64(1, 1));
        soc.sim.set(rst_n, Logic::from_u64(0, 1));
        soc.sim.run_cycles(8);
        soc.sim.set(rst_n, Logic::from_u64(1, 1));
        soc
    }

    fn load(&mut self, bytes: &[u8]) {
        assert!(bytes.len() <= RAM_BYTES, "the image does not fit");
        for (i, chunk) in bytes.chunks(8).enumerate() {
            let mut dword = [0u8; 8];
            dword[..chunk.len()].copy_from_slice(chunk);
            self.ram[i] = u64::from_le_bytes(dword);
        }
    }

    fn get(&mut self, net: NetHandle) -> u64 {
        self.sim.get(net).to_u64().expect("two-state")
    }

    /// One clock: the RAM ports, the pixel stream, the edge, the serial
    /// line.
    fn step(&mut self) {
        let n = &self.nets;
        let (i_req, d_req) = (n.i_req, n.d_req);
        if self.get(i_req) != 0 {
            let addr = self.get(self.nets.i_addr);
            let word = self.ram[(addr >> 3) as usize];
            self.sim.set(self.nets.i_rdata, Logic::from_u64(word, 64));
        }
        if self.get(d_req) != 0 {
            let addr = self.get(self.nets.d_addr);
            let index = (addr >> 3) as usize;
            if self.get(self.nets.d_we) != 0 {
                let mask = lanes(self.get(self.nets.d_be));
                let data = self.get(self.nets.d_wdata);
                let cell = &mut self.ram[index];
                *cell = (*cell & !mask) | (data & mask);
            } else {
                let word = self.ram[index];
                self.sim.set(self.nets.d_rdata, Logic::from_u64(word, 64));
            }
        }
        let v = self
            .nets
            .vid
            .map(|n| self.sim.get(n).to_u64().expect("two-state"));
        self.screen.sample(
            v[0] != 0,
            v[1] != 0,
            v[2] != 0,
            v[3] != 0,
            v[4] != 0,
            v[5] as u16,
        );
        for f in self.screen.frames.drain(..) {
            self.shown.push(f);
        }
        self.sim.step();
        self.cycles += 1;
        let level = self.get(self.nets.uart_tx) != 0;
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

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.console).into_owned()
    }
}

/// This process's resident and peak memory, where `/proc` has them.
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

fn limit(var: &str, default: u64) -> u64 {
    std::env::var(var)
        .ok()
        .and_then(|v| v.trim().replace('_', "").parse().ok())
        .unwrap_or(default)
}

// `gpu2d_test.c`'s colours.
const C_BACK: u16 = 0x2945;
const C_RECT: u16 = 0xF800;
const C_BAR: u16 = 0x07E0;
const C_MID: u16 = 0x001F;
const C_CORNER: u16 = 0xFFE0;
const C_DIAG: u16 = 0xFFFF;
const C_AFTER: u16 = 0x07FF;

/// What the display shows at each step of `gpu2d_test.c`: A and B drawn
/// through the ring and shown by the scanout, then C and D composed by
/// the layers from the overlay planes.
struct Pictures {
    a: Vec<u16>,
    b: Vec<u16>,
    c: Vec<u16>,
    d: Vec<u16>,
}

/// Pictures A and B as `gpu2d_test.c` draws them, rendered again by the
/// GPU's reference renderer from its script (the addresses do not change
/// the pixels: two surfaces with the dumb buffers' pitch, 8-byte aligned),
/// and the frames C and D the display's layers compose from them, by the
/// reference's `Layers`.
///
/// The layers' registers for C and D are worked out here by hand from the
/// planes' rectangles in `gpu2d_test.c`, as README.md in the driver's
/// directory says a plane becomes a layer, not by the driver's code: a
/// step is `src_w / crtc_w` in 16.16, rounded down; the window starts at
/// the source's first whole pixel (its column on a doubleword, four
/// pixels) and ends at the first whole pixel past it; the origin is the
/// source's offset in the window less `crtc_x` steps.
fn pictures() -> Pictures {
    use gpu::{Layer, Layers, Rect, Surface};
    let (wu, hu) = (RASTER.h[0] as u32, RASTER.v[0] as u32);
    let (w, h) = (i64::from(wu), i64::from(hu));
    let pitch = (2 * wu).next_multiple_of(8);
    let a = Surface {
        base: gpu::RAM_BASE,
        stride: pitch,
        w: wu,
        h: hu,
    };
    let b = Surface {
        base: gpu::RAM_BASE + 0x2000,
        ..a
    };
    let mut mem = gpu::Mem {
        base: gpu::RAM_BASE,
        bytes: vec![0; 0x4000],
    };
    let r = |x, y, w, h| Rect { x, y, w, h };
    let (rw, rh) = (w / 4, h / 4);
    mem.fill(&a, r(0, 0, w, h), C_BACK);
    mem.fill(&a, r(2, 2, rw, rh), C_RECT);
    mem.copy(&a, &a, r(w - rw - 2, h - rh - 2, rw, rh), 2, 2);
    mem.fill(&a, r(0, h / 2, w, 2), C_BAR);
    mem.copy(&b, &a, r(0, 0, w, h), 0, 0);
    mem.fill(&b, r(w / 4, h / 4, w / 2, h / 2), C_MID);
    mem.fill(&b, r(-4, -4, 10, 10), C_CORNER);
    let pa = mem.image(&a);
    // The CPU's diagonal through the mapping; then the FILL after the
    // engine's reset (the whole-B FILL of C_LOST before it must have been
    // dropped with the SCALE that halted the engine).
    for i in 0..w.min(h) {
        mem.fill(&b, r(i, i, 1, 1), C_DIAG);
    }
    mem.fill(&b, r(w - 12, 2, 8, 6), C_AFTER);
    let pb = mem.image(&b);

    // C: B on the primary at 1:1 is layer 0; A's 32 x 24 at (0, 0) scaled
    // to 48 x 36 at (10, 6) is layer 1: steps 32 * 65536 / 48 = 43 690.67
    // and 24 * 65536 / 36, both 43 690; the window A's 32 x 24 from its
    // first pixel; the origin -10 and -6 steps.
    let whole = |s: Surface, alpha: u8, bil: bool| Layer {
        en: true,
        bil,
        alpha,
        surface: Some(s),
        ox: 0,
        oy: 0,
        sx: 0x1_0000,
        sy: 0x1_0000,
    };
    let c = Layers {
        bg: 0,
        l: [
            whole(b, 255, false),
            Layer {
                en: true,
                bil: true,
                alpha: 0xC0,
                surface: Some(Surface { w: 32, h: 24, ..a }),
                ox: -10 * 43_690,
                oy: -6 * 43_690,
                sx: 43_690,
                sy: 43_690,
            },
        ],
    };
    // D: the primary off. B whole on the lower overlay, alpha 0x80, is
    // layer 0. A from (2.5, 1.25), 32.5 x 24, to 48 x 36 at (-6, 20),
    // nearest, is layer 1: steps 32.5 * 65536 / 48 = 44 373.33 and 43 690;
    // the window from column 0 (2 rounded down to four pixels) and row 1
    // to column 35 and row 26 (32.5 + 2.5 and 24 + 1.25 rounded up), 35 x
    // 25; the origin 2.5 + 6 steps across and 0.25 - 20 steps down.
    let d = Layers {
        bg: 0,
        l: [
            whole(b, 0x80, true),
            Layer {
                en: true,
                bil: false,
                alpha: 0xFF,
                surface: Some(Surface {
                    base: a.base + u64::from(pitch),
                    w: 35,
                    h: 25,
                    ..a
                }),
                ox: 0x2_8000 + 6 * 44_373,
                oy: 0x4000 - 20 * 43_690,
                sx: 44_373,
                sy: 43_690,
            },
        ],
    };
    Pictures {
        a: pa,
        b: pb,
        c: c.frame(&mem, wu, hu),
        d: d.frame(&mem, wu, hu),
    }
}

/// The colours of a frame and how many pixels of each.
fn colours(frame: &[u16]) -> BTreeMap<u16, usize> {
    let mut out = BTreeMap::new();
    for &p in frame {
        *out.entry(p).or_insert(0) += 1;
    }
    out
}

/// Holds the frames shown to the program's story: the console's text
/// (black and one other colour, more of it than a cursor makes) in some
/// frame before the first picture; then each of `pictures` in turn,
/// whole, for at least a frame, the last to the end; nothing torn or half
/// drawn between, and no picture before the first. Returns a summary.
fn frames_tell_the_story(
    runs: &[(Vec<u16>, u64)],
    pictures: &[(&str, &[u16])],
) -> Result<String, String> {
    let (first_name, first) = pictures[0];
    let first_at = runs.iter().position(|(f, _)| f == first).ok_or_else(|| {
        format!(
            "picture {first_name} was never shown, in {} distinct frames",
            runs.len()
        )
    })?;
    let console = runs[..first_at].iter().find(|(f, _)| {
        let c = colours(f);
        c.len() == 2 && c.contains_key(&0) && c.iter().any(|(&k, &n)| k != 0 && n >= 40)
    });
    let Some((console, _)) = console else {
        return Err(format!(
            "no frame before {first_name} looks like console text (black and one colour): {} \
             distinct frames, colours of each: {:?}",
            first_at,
            runs[..first_at]
                .iter()
                .map(|(f, n)| (colours(f).len(), *n))
                .collect::<Vec<_>>()
        ));
    };
    if let Some((name, _)) = pictures[1..]
        .iter()
        .find(|(_, p)| runs[..first_at].iter().any(|(f, _)| f == p))
    {
        return Err(format!("picture {name} was shown before {first_name}"));
    }
    let after = &runs[first_at..];
    let same = after.len() == pictures.len()
        && after
            .iter()
            .zip(pictures)
            .all(|((f, _), (_, p))| f.as_slice() == *p);
    if !same {
        let last = pictures[pictures.len() - 1].1;
        let at = after
            .iter()
            .map(|(f, n)| {
                let which = pictures.iter().find(|(_, p)| f == p).map_or_else(
                    || {
                        let d = f.iter().zip(last).position(|(x, y)| x != y).unwrap_or(0);
                        format!("other (first pixel differing from the last picture: {d})")
                    },
                    |(name, _)| (*name).to_owned(),
                );
                format!("{which} x{n}")
            })
            .collect::<Vec<_>>();
        let want: Vec<&str> = pictures.iter().map(|(name, _)| *name).collect();
        return Err(format!(
            "from the first frame of {first_name} on, the frames were {at:?}, not {want:?}"
        ));
    }
    let counts: Vec<String> = after
        .iter()
        .zip(pictures)
        .map(|((_, n), (name, _))| format!("{name} for {n}"))
        .collect();
    Ok(format!(
        "console text before {first_name} ({} pixels of {:#06x}); then {}",
        colours(console)
            .iter()
            .find(|(k, _)| **k != 0)
            .map_or(0, |(_, n)| *n),
        colours(console)
            .keys()
            .find(|k| **k != 0)
            .copied()
            .unwrap_or(0),
        counts.join(", ")
    ))
}

/// OpenSBI and Linux with the gpu2d driver, on `rv64_soc_sim`: the GPU,
/// its decoders and the display in the simulation from reset. Runs until
/// `/init` (`gpu2d_test.c`) says it is done or fails, then three frames
/// more, and checks the kernel's lines about the device, the program's
/// lines, and every frame of the pixel stream.
///
/// What it would catch: the driver not matching the device tree, a
/// register or a command field wrong enough that the pictures differ in
/// a pixel, a flip not taken or taken torn, the flip's event never sent
/// (the program would block in `read`, and no `done`), the fence
/// interrupt not waking the waiter, a command check refusing good
/// commands or letting the two bad ones through, the console not reaching
/// the display, and any kernel warning on the way (`cut here`). The
/// engine error: the ERROR interrupt not waking the waiter or not
/// reported as EIO, `ERR_AT` or the error code misread (the driver's
/// line names both), the reset not ending or leaving the ring where the
/// driver does not expect it (the next submission would not run), the
/// fence before the error reported lost, or commands after the fault
/// carried out (B would be all `C_LOST`). The planes: a layer register,
/// step, origin or window worked out wrong enough to move a sample, the
/// alpha or the filter not reaching the layer, the primary not becoming
/// layer 0, the layers not taken together with a commit (a frame between
/// would show), or a configuration the GPU cannot show taken instead of
/// refused. What it would not: the board's raster or memory (the
/// simulation's is 64 x 48 and answers at once), the decoders through the
/// driver, an engine error other than SCALE's error 3 or one while a
/// decoder is busy, more than one client, a layer whose sample lands
/// within 1/256 of a pixel of where it should, or anything about timing
/// beyond the order of frames.
#[test]
#[ignore = "runs for about an hour: Linux to a program that draws through the GPU"]
fn linux_shows_and_draws_through_the_gpu() {
    let Some(_) = driver_dir() else { return };
    let dir = root().join("examples/rv64_soc");
    let path = software().join("opensbi_linux_gpu2d.bin");
    let Ok(firmware) = fs::read(&path) else {
        println!(
            "skipping: {} is not built (run `tools/rv64_soc_build.sh linux-gpu2d`, or set \
             RETICLE_RV64_SOC_SW)",
            path.display()
        );
        return;
    };
    let design = soc_design(&dir);
    let mut soc = Soc::new(&design, &dir);
    soc.load(&firmware);
    let cap = limit("RETICLE_RV64_SOC_CYCLES", 60_000_000);
    let every = limit("RETICLE_RV64_SOC_EVERY", 2_000_000).max(1);
    let frame = RASTER.h.iter().sum::<u64>() * RASTER.v.iter().sum::<u64>();
    let start = Instant::now();
    let mut seen = 0;
    let mut end: Option<u64> = None;
    while soc.cycles < end.unwrap_or(cap) {
        soc.step();
        if soc.cycles.is_multiple_of(every) {
            let (pc, instret) = (soc.get(soc.nets.pc), soc.get(soc.nets.instret));
            println!(
                "[{} clocks, pc {pc:#x}, {instret} instructions, {:.0} clocks/s, {} distinct \
                 frames] {}",
                soc.cycles,
                soc.cycles as f64 / start.elapsed().as_secs_f64().max(1e-9),
                soc.shown.runs.len(),
                memory_use()
            );
        }
        if end.is_none() && soc.console.len() != seen {
            seen = soc.console.len();
            if soc.console.ends_with(b"\n") {
                let text = soc.text();
                let last = text.trim_end().rsplit('\n').next().unwrap_or("");
                if last.contains("gpu2d-test: done")
                    || last.contains("gpu2d-test: error")
                    || last.contains("Kernel panic")
                {
                    end = Some(soc.cycles + 3 * frame);
                }
            }
        }
        if let Some(e) = soc.screen.error.take() {
            panic!("the pixel stream at clock {}: {e}", soc.cycles);
        }
    }
    let secs = start.elapsed().as_secs_f64();
    let text = soc.text();
    println!("{text}");
    let instret = soc.get(soc.nets.instret);
    println!(
        "{} clocks, {instret} instructions, in {secs:.0} s: {:.0} clocks a second; {} distinct \
         frames; {}",
        soc.cycles,
        soc.cycles as f64 / secs.max(1e-9),
        soc.shown.runs.len(),
        memory_use()
    );
    assert!(end.is_some(), "/init did not finish within {cap} clocks");
    assert_eq!(soc.rx.framing_errors, 0, "framing errors on uart_tx");
    let lines: Vec<&str> = text.lines().map(str::trim_end).collect();
    if let Some(e) = lines.iter().find(|l| l.contains("gpu2d-test: error")) {
        panic!("{e}");
    }
    assert!(
        !text.contains("cut here") && !text.contains("WARNING:"),
        "a kernel warning"
    );
    // The kernel's lines: the probe's own, DRM's, the fbdev console's.
    let has = |want: &str| {
        assert!(
            lines.iter().any(|l| l.contains(want)),
            "no line containing `{want}`"
        );
    };
    has("gpu2d 10020000.gpu: gpu2d version 5, 64x48 RGB565, decoders 0x3, ring at 0x");
    has(", irq 2, 2 overlay planes");
    has("Initialized gpu2d 1.0.0 for 10020000.gpu on minor 0");
    // The engine error: SCALE's error 3, at the SCALE's offset in the
    // ring. The first submission is 22 doublewords and its FENCE, so the
    // second starts at 0xb8, and its SCALE comes after a SET_SRC and a
    // SET_DST, at 0xd8.
    has("gpu2d 10020000.gpu: [drm] engine halted: error 3 at ring offset 0xd8; resetting");
    // The ring and both buffers inside the display region the driver
    // found in the tree (sw/rv64_soc.dts's gpu-display), and apart.
    let hex = |line: &str, key: &str| -> u64 {
        let at = line
            .find(key)
            .unwrap_or_else(|| panic!("no `{key}` in `{line}`"))
            + key.len();
        let digits: String = line[at..]
            .chars()
            .take_while(char::is_ascii_hexdigit)
            .collect();
        u64::from_str_radix(&digits, 16).unwrap_or_else(|_| panic!("`{key}` in `{line}`"))
    };
    let probe = lines
        .iter()
        .find(|l| l.contains("gpu2d version"))
        .expect("the probe's line");
    let (region, size, ring) = (
        hex(probe, "display region 0x"),
        hex(probe, "+0x"),
        hex(probe, "ring at 0x"),
    );
    let tree = fs::read_to_string(dir.join("sw/rv64_soc.dts")).expect("sw/rv64_soc.dts");
    assert!(
        tree.contains(&format!("gpu-display@{region:x}"))
            && tree.contains(&format!("reg = <0x0 {region:#x} 0x0 {size:#x}>")),
        "the display region {region:#x}+{size:#x} is not the tree's gpu-display"
    );
    let buffers = lines
        .iter()
        .find(|l| l.starts_with("gpu2d-test: buffers at "))
        .expect("the program's buffers");
    let (a, b) = (hex(buffers, "at 0x"), hex(buffers, "and 0x"));
    for (what, at, len) in [("ring", ring, 4096), ("A", a, 0x1800), ("B", b, 0x1800)] {
        assert!(
            at >= region && at + len <= region + size,
            "{what} at {at:#x} is outside the display region"
        );
    }
    assert!(
        a.abs_diff(b) >= 0x1800 && a.abs_diff(ring) >= 0x1000 && b.abs_diff(ring) >= 0x1000,
        "the ring and the buffers overlap"
    );
    has("gpu2d 10020000.gpu: [drm] fb0: gpu2ddrmfb frame buffer device");
    // The program's, in order.
    let story = [
        "gpu2d-test: wrote to tty1",
        "gpu2d-test: card0 is gpu2d 1.0",
        "gpu2d-test: mode 64x48, crtc ",
        "gpu2d-test: buffers at 0x",
        "gpu2d-test: fence 1 reached",
        "gpu2d-test: bad submissions refused",
        "gpu2d-test: fence 2 lost to an engine error (EIO), fence 1 still reached, fence 3 \
         reached after the reset",
        "gpu2d-test: showing A",
        "gpu2d-test: flipped to B, event sequence ",
        "gpu2d-test: planes ",
        "gpu2d-test: showing C, event sequence ",
        "gpu2d-test: three planes and an unaligned window refused",
        "gpu2d-test: showing D, event sequence ",
        "gpu2d-test: done",
    ];
    // Contained rather than first on its line: the kernel's console and
    // the program's writes share the serial line, and a kernel line can
    // land in the middle of one of the program's (the driver's line
    // about the engine error did, on 10 December 2026, after `reset`).
    let mut at = 0;
    for want in story {
        let k = lines[at..]
            .iter()
            .position(|l| l.contains(want))
            .unwrap_or_else(|| panic!("no line `{want}...` after the one before"));
        at += k + 1;
    }
    let p = pictures();
    let pictures: [(&str, &[u16]); 4] = [("A", &p.a), ("B", &p.b), ("C", &p.c), ("D", &p.d)];
    match frames_tell_the_story(&soc.shown.runs, &pictures) {
        Ok(summary) => println!("frames: {summary}"),
        Err(e) => panic!("{e}"),
    }
}

/// What the frame check would let through, on made-up frames: a torn
/// frame between two pictures, the last never reached, the first
/// missing, no console before, a picture before the first, one skipped,
/// two out of order. And the four pictures all differ, so that a frame
/// cannot pass for the wrong one.
#[test]
fn the_frame_check_refuses_what_it_should() {
    let p = pictures();
    let all = [&p.a, &p.b, &p.c, &p.d];
    for (i, x) in all.iter().enumerate() {
        for y in &all[i + 1..] {
            assert_ne!(x, y, "two of the pictures are the same");
        }
    }
    let story: [(&str, &[u16]); 4] = [("A", &p.a), ("B", &p.b), ("C", &p.c), ("D", &p.d)];
    let mut console = vec![0u16; p.a.len()];
    for px in console.iter_mut().take(60) {
        *px = 0xAD55;
    }
    let border = vec![0u16; p.a.len()];
    let good = vec![
        (border.clone(), 3),
        (console.clone(), 5),
        (p.a.clone(), 2),
        (p.b.clone(), 4),
        (p.c.clone(), 1),
        (p.d.clone(), 3),
    ];
    frames_tell_the_story(&good, &story).expect("the story as it should be");
    let mut torn = p.a.clone();
    torn[..p.a.len() / 2].copy_from_slice(&p.b[..p.a.len() / 2]);
    let mut bad = vec![
        vec![
            (console.clone(), 1),
            (p.a.clone(), 1),
            (torn, 1),
            (p.b.clone(), 1),
        ],
        vec![(console.clone(), 1), (p.a.clone(), 3)],
        vec![(console.clone(), 1), (p.b.clone(), 3)],
        vec![(border, 1), (p.a.clone(), 1), (p.b.clone(), 1)],
        vec![
            (console.clone(), 1),
            (p.b.clone(), 1),
            (p.a.clone(), 1),
            (p.b.clone(), 1),
        ],
    ];
    for runs in &mut bad {
        runs.push((p.c.clone(), 1));
        runs.push((p.d.clone(), 1));
    }
    bad.push(vec![
        (console.clone(), 1),
        (p.a.clone(), 1),
        (p.b.clone(), 1),
        (p.d.clone(), 1),
    ]);
    bad.push(vec![
        (console.clone(), 1),
        (p.a.clone(), 1),
        (p.b.clone(), 1),
        (p.c.clone(), 1),
    ]);
    bad.push(vec![
        (console, 1),
        (p.a.clone(), 1),
        (p.b.clone(), 1),
        (p.d.clone(), 1),
        (p.c.clone(), 1),
    ]);
    for (k, runs) in bad.iter().enumerate() {
        assert!(
            frames_tell_the_story(runs, &story).is_err(),
            "case {k} passed"
        );
    }
}
