//! Somebody else's test programs, on this repository's Super Nintendo.
//!
//! Everything else that tests `examples/snes` and the packages under it
//! holds them to a reading of the documentation written by the people who
//! wrote the RTL. These tests hold them to **programs written by someone
//! else**, which say for themselves whether they passed.
//!
//! The programs are gilyon's `snes-tests` (MIT): `cputest`, 1 107 or
//! 1 610 tests of the 65C816's instructions, and `spctest`, 1 368 of the
//! SPC700's. They are **not committed**; `tools/snes_tests_fetch.sh` puts
//! the release, checked against its SHA-256, in
//! `~/.cache/reticle/snes-tests/v1.4/`, or `RETICLE_SNES_TESTS` names an
//! unpacked copy. Every test here is `#[ignore]`d, and prints what is
//! missing and passes when the programs are not there — so **a green run
//! may have skipped them**.
//!
//! | Test | What runs | Whose verdict |
//! |------|-----------|---------------|
//! | `gilyon_cputest_basic_passes_on_the_console`, `gilyon_cputest_full_passes_on_the_console` | the ROM on `snes_console` — `cpu5a22`, `ppu5c77`, `snes_apu`, work RAM — in the compiled simulator | the ROM's: the word it writes to the screen, read out of the picture unit's video RAM, and the number of the test it stopped at |
//! | `gilyon_spctest_passes_on_the_sound_module` | the ROM's three SPC700 programs on `snes_apu`, put straight into sound RAM and started through the loader's jump; this file plays the main processor's side of the *result* protocol the ROM's source documents | the SPC700 programs': port 0 becomes 1 when every test of a program passed, 2 with the test's number and registers when one failed |
//! | `gilyon_spctest_uploads_through_the_console` | the same ROM whole, on the console: its 65C816 program uploading through the boot ROM slot's loader | as far as it gets within its budget of clocks: see below |
//!
//! # How a verdict is read, and why not from the picture
//!
//! Both ROMs print `Success` or `Failed` at word `$32` of a 32 x 32 tile
//! map at the bottom of video RAM, one character a tile, and the number
//! of the test under way at `$6E`. The tests read those words out of the
//! picture unit's memory through the simulator rather than decoding
//! pixels: the picture path is `tests/ip_ppu5c77.rs`'s to test, and a
//! frame of pixels is 1.4 million clocks. `cputest` also keeps the test
//! number in work RAM at `$10`, which is read to show progress.
//!
//! # What was changed in the ROM, and it is one byte
//!
//! `cputest` waits for the vertical blank once every ten tests, so that
//! the number on the screen is seen to move. That is 110 frames of
//! nothing for the basic set — 160 million clocks, hours of simulation —
//! and no part of any test. The run here changes the ten to zero, which
//! the ROM's own counter takes as 256: `lda #vblank_every_n_tests` in
//! `init_test`, found by the bytes round it, which must match in exactly
//! one place. `RETICLE_SNES_ORACLE_AS_IS=1` runs the ROM untouched.
//! Nothing else of either ROM is changed.
//!
//! # What these would and would not catch
//!
//! A wrong register, flag or memory byte after any instruction the ROMs
//! test, in any addressing mode they test it in: they compare for
//! themselves. By their own READMEs they do **not** test cycle counts or
//! any timing, interrupts, or memory-mapped registers — and `spctest`
//! not the timers or the DSP. So these are a second opinion on
//! `w65c816` and `spc700`, which the SingleStepTests vectors already
//! measure, and a first on whether the *console round them* runs a
//! program somebody else wrote: reset, the memory map, DMA to the
//! picture unit, the blanking flag, and — in the last test — the upload
//! handshake against a main processor this repository did not write.
//!
//! No test asserts a time. Each prints the clocks it took.

#![cfg(all(
    feature = "ip",
    feature = "verilog",
    feature = "sim",
    feature = "synth",
    feature = "fpga"
))]

use std::fs;
use std::path::{Path, PathBuf};

use reticle::diag::Diagnostics;
use reticle::ip::{self, PathProvider, SourceEntry};
use reticle::ir::Design;
use reticle::logic::Logic;
use reticle::sim::compiled::{CompileOptions, CompiledSim};
use reticle::sim::{MemHandle, MemoryFiles, NetHandle};
use reticle::source::SourceMap;
use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};

/// The processor's program counter and bank, for telling where a ROM
/// that prints no final word has come to rest.
const CORE: &str = "u_main.u_cpu.u_core";

/// The walk that finds the IP library's manifests.
#[path = "library_walk/mod.rs"]
mod library_walk;

// ---------------------------------------------------------------------------
// The programs
// ---------------------------------------------------------------------------

/// The release of <https://github.com/gilyon/snes-tests> the results in
/// `docs/snes.md` were measured against.
const TAG: &str = "v1.4";

/// The unpacked release, or `None` having said what is missing.
fn programs() -> Option<PathBuf> {
    let probe = "cputest/cputest-basic.sfc";
    if let Ok(root) = std::env::var("RETICLE_SNES_TESTS") {
        let dir = PathBuf::from(&root);
        if dir.join(probe).is_file() {
            return Some(dir);
        }
        eprintln!("skipped: RETICLE_SNES_TESTS is `{root}` but `{root}/{probe}` is not there");
        return None;
    }
    let var = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
    let cache = var("XDG_CACHE_HOME")
        .or_else(|| var("LOCALAPPDATA").filter(|_| cfg!(windows)))
        .map(|d| format!("{d}/reticle"))
        .or_else(|| var("HOME").map(|h| format!("{h}/.cache/reticle")));
    let found = cache
        .map(|root| PathBuf::from(root).join("snes-tests").join(TAG))
        .filter(|dir| dir.join(probe).is_file());
    if found.is_none() {
        eprintln!(
            "skipped: needs gilyon's snes-tests {TAG} (MIT); run tools/snes_tests_fetch.sh, \
             or set RETICLE_SNES_TESTS to an unpacked release"
        );
    }
    found
}

fn rom_bytes(root: &Path, rel: &str) -> Vec<u8> {
    fs::read(root.join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
}

/// `examples/snes`, when this copy of the crate has it.
fn example() -> Option<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/snes");
    if dir.join("reticle.proj").is_file() {
        Some(dir)
    } else {
        println!("skipping: examples/snes is not in this copy of the crate");
        None
    }
}

// ---------------------------------------------------------------------------
// The console
// ---------------------------------------------------------------------------

/// The source of a top that is the console with a ROM of `bytes` inside
/// it and no serial port: parameters are all it changes.
fn oracle_top(bytes: usize) -> String {
    format!(
        "module snes_oracle (
    input  wire        clk,
    input  wire        rst_n,
    input  wire [11:0] joy1,
    output wire        stopped
);
    wire        mclk_en, rom_rd, rom_late, rom_quiet;
    wire [21:0] rom_addr;
    wire        vid_valid, vid_hsync, vid_vsync, vid_hblank, vid_vblank, vid_frame;
    wire [8:0]  vid_x, vid_y;
    wire [14:0] vid_rgb;
    wire        audio_valid, uart_tx, dbg_cycle, dbg_sync, dbg_dma, dbg_refresh;
    wire [15:0] audio_l, audio_r;
    snes_console #(.ROM_BYTES({bytes}), .UART(0)) u_console (
        .clk(clk), .rst_n(rst_n), .hold(1'b0), .mclk_en(mclk_en),
        .joy1(joy1), .joy2(12'd0),
        .cart_hirom(1'b0), .cart_rom_mask(22'd{mask}),
        .cart_ram_en(1'b0), .cart_ram_mask(15'h7FFF),
        .rom_addr(rom_addr), .rom_rd(rom_rd), .rom_data(8'h00), .rom_ready(1'b0),
        .rom_late(rom_late), .rom_quiet(rom_quiet),
        .vid_valid(vid_valid), .vid_x(vid_x), .vid_y(vid_y), .vid_rgb(vid_rgb),
        .vid_hsync(vid_hsync), .vid_vsync(vid_vsync), .vid_hblank(vid_hblank),
        .vid_vblank(vid_vblank), .vid_frame(vid_frame),
        .audio_valid(audio_valid), .audio_l(audio_l), .audio_r(audio_r),
        .uart_tx(uart_tx),
        .dbg_cycle(dbg_cycle), .dbg_sync(dbg_sync), .dbg_dma(dbg_dma),
        .dbg_refresh(dbg_refresh), .dbg_stopped(stopped)
    );
endmodule
",
        mask = bytes - 1
    )
}

/// The path the wrapper is given in the project. It is not a file.
const ORACLE_TOP: &str = "oracle/snes_oracle.v";

/// The console's project with [`oracle_top`] on top of it, elaborated.
fn console_design(dir: &Path, bytes: usize) -> Design {
    assert!(bytes.is_power_of_two(), "a ROM of {bytes} bytes");
    let text = fs::read_to_string(dir.join("reticle.proj")).expect("reticle.proj");
    // Whatever versions of its packages the library holds. The project
    // names ranges, and on the commit this was written against two of
    // them were behind the library (`ppu5c77 ^0.2.0` with 0.4.0 there,
    // `snes_apu ^0.1.0` with 0.2.0): the project did not resolve at all.
    // That is the project's to put right; this test is about what the
    // packages do, and takes them as they are.
    let text: String = text
        .lines()
        .map(|line| match line.strip_prefix("depends ") {
            Some(rest) => format!(
                "depends {} *\n",
                rest.split_whitespace().next().unwrap_or_default()
            ),
            None => format!("{line}\n"),
        })
        .collect();
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let mut project =
        ip::load_project(&mut map, "reticle.proj", &text, &mut diags).expect("reticle.proj parses");
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    project.sources.push(SourceEntry {
        path: ORACLE_TOP.to_owned(),
        language: None,
        encrypted: false,
        span: project.span,
    });
    project.top = Some("snes_oracle".to_owned());

    let index = library_walk::index(dir, &project);
    let root = dir.to_path_buf();
    let top = oracle_top(bytes);
    let mut provider = PathProvider::new(".", move |path: &str| {
        if path.ends_with(ORACLE_TOP) {
            Some(top.clone())
        } else {
            fs::read_to_string(root.join(path)).ok()
        }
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
    elaboration.design.expect("the console elaborates")
}

/// The console in the compiled simulator, run many clocks at a time:
/// nothing is asked of the simulator between them, because asking costs
/// as much as a clock.
struct Console<'d> {
    sim: CompiledSim<'d>,
    joy1: NetHandle,
    stopped: NetHandle,
    pc: NetHandle,
    pbr: NetHandle,
    wram: MemHandle,
    vram_lo: MemHandle,
    aram: MemHandle,
    clocks: u64,
}

impl<'d> Console<'d> {
    fn boot(design: &'d Design, dir: &Path, rom: &[u8]) -> Console<'d> {
        let mut files = MemoryFiles::new();
        files.insert(
            "sw/hello.hex",
            fs::read_to_string(dir.join("sw/hello.hex")).expect("sw/hello.hex"),
        );
        let options = CompileOptions {
            top: Some("snes_oracle".to_owned()),
            zero_init: true,
            files: Some(Box::new(files)),
            ..CompileOptions::default()
        };
        let mut sim = CompiledSim::new(design, options).unwrap_or_else(|problems| {
            let why: Vec<String> = problems
                .iter()
                .map(|i| format!("{}: {}", i.object, i.reason))
                .collect();
            panic!(
                "the console is not eligible for the compiled simulator:\n  {}",
                why.join("\n  ")
            )
        });
        let net = |sim: &CompiledSim<'_>, name: &str| {
            sim.net(&format!("snes_oracle.{name}"))
                .unwrap_or_else(|| panic!("no net `{name}`"))
        };
        let mem = |sim: &CompiledSim<'_>, name: &str| {
            sim.memory(&format!("snes_oracle.u_console.{name}"))
                .unwrap_or_else(|| panic!("no memory `{name}`"))
        };
        let rom_mem = mem(&sim, "u_main.rom");
        for (offset, byte) in (0u64..).zip(rom) {
            assert!(sim.set_mem(rom_mem, offset, Logic::from_u64(u64::from(*byte), 8)));
        }
        let (rst_n, joy1) = (net(&sim, "rst_n"), net(&sim, "joy1"));
        sim.set(joy1, Logic::from_u64(0, 12));
        sim.set(rst_n, Logic::from_bool(false));
        sim.step();
        sim.step();
        sim.set(rst_n, Logic::from_bool(true));
        Console {
            joy1,
            stopped: net(&sim, "stopped"),
            pc: sim
                .net(&format!("snes_oracle.u_console.{CORE}.pc"))
                .expect("the core's program counter"),
            pbr: sim
                .net(&format!("snes_oracle.u_console.{CORE}.pbr"))
                .expect("the core's program bank"),
            wram: mem(&sim, "u_main.wram"),
            vram_lo: mem(&sim, "u_ppu.vram_lo"),
            aram: mem(&sim, "u_apu.ram"),
            sim,
            clocks: 0,
        }
    }

    fn run(&mut self, clocks: u64) {
        self.clocks += self.sim.run_cycles(clocks);
    }

    fn byte(&self, mem: MemHandle, at: u64) -> u8 {
        let value = self
            .sim
            .get_mem(mem, at)
            .and_then(|v| v.to_u64())
            .expect("the memory is two-state");
        u8::try_from(value).expect("a byte")
    }

    fn work_ram(&self, at: u64) -> u8 {
        self.byte(self.wram, at)
    }

    /// The characters of the tile map from word `at`: the low byte of
    /// each word, which is how both ROMs write text.
    fn screen(&self, at: u64, len: u64) -> String {
        (0..len)
            .map(|i| {
                let c = self.byte(self.vram_lo, at + i);
                if c.is_ascii_graphic() || c == b' ' {
                    char::from(c)
                } else if c == 0 {
                    ' '
                } else {
                    '?'
                }
            })
            .collect()
    }

    /// The four hexadecimal digits the ROM shows at word `at`.
    fn screen_hex(&self, at: u64) -> String {
        self.screen(at, 4)
    }

    /// Where the processor is: bank and program counter.
    fn pc(&mut self) -> u32 {
        let pc = self.sim.get(self.pc).to_u64().expect("two-state");
        let bank = self.sim.get(self.pbr).to_u64().expect("two-state");
        u32::try_from((bank << 16) | pc).expect("24 bits")
    }

    fn stopped(&mut self) -> bool {
        self.sim.get(self.stopped).to_u64() == Some(1)
    }

    /// Controller 1's A button: bit 3 of {B, Y, Select, Start, Up, Down,
    /// Left, Right, A, X, L, R}.
    fn press_a(&mut self, down: bool) {
        self.sim.set(
            self.joy1,
            Logic::from_u64(if down { 1 << 3 } else { 0 }, 12),
        );
    }
}

/// Where both ROMs write their verdict and their test number.
const VERDICT_AT: u64 = 0x32;
const NUMBER_AT: u64 = 0x6E;

/// A clock budget from the environment, or the default.
fn budget(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.replace('_', "").parse().ok())
        .unwrap_or(default)
}

// ---------------------------------------------------------------------------
// cputest
// ---------------------------------------------------------------------------

/// Changes `lda #vblank_every_n_tests` in `init_test` from ten to zero,
/// which the ROM's `dec` / `bne` takes as 256, unless
/// `RETICLE_SNES_ORACLE_AS_IS` is set. The place is found by its bytes:
/// `dec dp; bne +5; jsr abs; lda #$0A; sta dp` with the two direct-page
/// operands equal.
fn fewer_waits(rom: &mut [u8]) -> bool {
    if std::env::var_os("RETICLE_SNES_ORACLE_AS_IS").is_some() {
        return false;
    }
    let mut places = Vec::new();
    for i in 0..rom.len().saturating_sub(11) {
        let w = &rom[i..i + 11];
        if w[0] == 0xC6
            && w[2] == 0xD0
            && w[3] == 0x07
            && w[4] == 0x20
            && w[7] == 0xA9
            && w[8] == 0x0A
            && w[9] == 0x85
            && w[10] == w[1]
        {
            places.push(i + 8);
        }
    }
    assert_eq!(
        places.len(),
        1,
        "the ROM's wait every ten tests is not where this test looks for it"
    );
    rom[places[0]] = 0x00;
    true
}

/// Runs a `cputest` ROM to its verdict. A failure is recorded and the
/// A button pressed, as the ROM asks, so that the tests after it run.
fn run_cputest(rel: &str, tests: u32) {
    let Some(dir) = example() else { return };
    let Some(root) = programs() else { return };
    let mut rom = rom_bytes(&root, rel);
    let patched = fewer_waits(&mut rom);
    let design = console_design(&dir, rom.len());
    let mut console = Console::boot(&design, &dir, &rom);

    let limit = budget("RETICLE_SNES_ORACLE_CLOCKS", 2_000_000_000);
    let chunk = 200_000;
    // Each test the ROM says failed: its number and what the ROM printed.
    let mut failures: Vec<String> = Vec::new();
    let started = std::time::Instant::now();
    let mut next_report = 0;
    let verdict = loop {
        console.run(chunk);
        let number = u32::from(console.work_ram(0x10)) | (u32::from(console.work_ram(0x11)) << 8);
        if console.clocks >= next_report {
            println!(
                "{} clocks, {} s: test {number:04x}",
                console.clocks,
                started.elapsed().as_secs()
            );
            next_report = console.clocks + 5_000_000;
        }
        let word = console.screen(VERDICT_AT, 7);
        if word.starts_with("Success") {
            break "Success";
        }
        if word.starts_with("Failed") {
            let test = console.screen_hex(NUMBER_AT);
            // The ROM prints A, X, Y, P and S on five lines, or says the
            // tests ran out of order.
            let shown = [0xA1u64, 0xC1, 0xE1, 0x101, 0x121]
                .iter()
                .map(|at| console.screen(*at, 20).trim_end().to_owned())
                .filter(|line| !line.is_empty())
                .collect::<Vec<_>>();
            println!(
                "FAILED test {test} after {} clocks: {shown:?}",
                console.clocks
            );
            let out_of_order = shown.iter().any(|l| l.contains("Invalid test order"));
            failures.push(format!("test {test}: {shown:?}"));
            if out_of_order || failures.len() >= 40 {
                break "Failed";
            }
            // "Press A for next tests": held until the ROM has cleared
            // the screen, then let go.
            console.press_a(true);
            let from = console.clocks;
            while console.screen(VERDICT_AT, 6).starts_with("Failed") {
                assert!(
                    console.clocks - from < 40_000_000,
                    "the ROM does not go on after a failure"
                );
                console.run(chunk);
            }
            console.press_a(false);
        }
        if console.stopped() {
            break "the processor reached STP";
        }
        if console.clocks >= limit {
            break "out of clocks";
        }
    };
    println!("the processor is at {:06x}", console.pc());
    println!(
        "{rel}: {verdict} at test {} of {tests}, {} clocks{}",
        console.screen_hex(NUMBER_AT),
        console.clocks,
        if patched {
            ", with the ROM's wait every ten tests made every 256"
        } else {
            ", the ROM as it is"
        }
    );
    assert!(
        failures.is_empty() && verdict == "Success",
        "{rel}: {verdict}; {} test(s) failed: {failures:#?}",
        failures.len()
    );
    assert_eq!(
        console.screen_hex(NUMBER_AT),
        format!("{:04X}", tests - 1),
        "the last test's number"
    );
}

#[test]
#[ignore = "needs gilyon's snes-tests; tens of millions of clocks of the whole console"]
fn gilyon_cputest_basic_passes_on_the_console() {
    run_cputest("cputest/cputest-basic.sfc", 1107);
}

#[test]
#[ignore = "needs gilyon's snes-tests; tens of millions of clocks of the whole console"]
fn gilyon_cputest_full_passes_on_the_console() {
    run_cputest("cputest/cputest-full.sfc", 1610);
}

// ---------------------------------------------------------------------------
// spctest, on the sound module alone
// ---------------------------------------------------------------------------

/// The three SPC700 programs inside `spctest.sfc`, each loaded at `$300`.
///
/// The ROM's main routine names each with `lda #bank; ldx #addr;
/// ldy #size; jsr load_spc`, and that is where they are taken from: the
/// LoROM offset is `bank * $8000 + (addr - $8000)`.
fn spc_programs(rom: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    for i in 0..rom.len().saturating_sub(9) {
        let w = &rom[i..i + 9];
        if w[0] == 0xA9 && w[2] == 0xA2 && w[5] == 0xA0 && w[8] == 0x20 && w[4] >= 0x80 {
            let bank = usize::from(w[1]);
            let addr = usize::from(w[3]) | (usize::from(w[4]) << 8);
            let size = usize::from(w[6]) | (usize::from(w[7]) << 8);
            let at = bank * 0x8000 + (addr - 0x8000);
            // Every one of them begins `mov $f4, #$00`.
            if at + size <= rom.len() && rom[at..at + 3] == [0x8F, 0x00, 0xF4] {
                out.push(rom[at..at + size].to_vec());
            }
        }
    }
    assert_eq!(out.len(), 3, "the ROM's three SPC700 programs");
    out
}

/// `snes_apu` alone, without its DSP, elaborated from its sources.
fn apu_design() -> Option<Design> {
    const SOURCES: &[&str] = &[
        "ip/cpu/spc700/rtl/spc700.v",
        "ip/audio/sdsp/rtl/sdsp_gauss.v",
        "ip/audio/sdsp/rtl/sdsp.v",
        "ip/audio/snes_apu/rtl/snes_apu_ipl.v",
        "ip/audio/snes_apu/rtl/snes_apu.v",
    ];
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let mut files = Vec::new();
    for rel in SOURCES {
        let Ok(text) = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(rel)) else {
            println!("skipping: {rel} is not in this copy of the crate");
            return None;
        };
        let id = map.add((*rel).to_owned(), &text).expect("the source fits");
        files.push(parse_source(
            &mut map,
            id,
            Dialect::Verilog2005,
            &mut NoIncludes,
            &mut diags,
        ));
    }
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    let options = ElabOptions::new(Dialect::Verilog2005)
        .with_top("snes_apu")
        .with_param("DSP", "0");
    let refs: Vec<_> = files.iter().collect();
    let design = elaborate(&refs, &options, &mut diags);
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    Some(design.expect("a design"))
}

/// The sound module with this file as the main processor on its ports.
struct Apu<'d> {
    sim: CompiledSim<'d>,
    aclk_en: NetHandle,
    port_addr: NetHandle,
    port_din: NetHandle,
    port_dout: NetHandle,
    port_wr: NetHandle,
    ram: MemHandle,
    clocks: u64,
}

impl<'d> Apu<'d> {
    fn new(design: &'d Design) -> Apu<'d> {
        let options = CompileOptions {
            zero_init: true,
            ..CompileOptions::default()
        };
        let sim = CompiledSim::new(design, options).expect("the module compiles");
        let name = |what: &str| {
            sim.net(&format!("snes_apu.{what}"))
                .unwrap_or_else(|| panic!("no net `{what}`"))
        };
        let (rst_n, port_rd) = (name("rst_n"), name("port_rd"));
        let mut apu = Apu {
            aclk_en: name("aclk_en"),
            port_addr: name("port_addr"),
            port_din: name("port_din"),
            port_dout: name("port_dout"),
            port_wr: name("port_wr"),
            ram: sim.memory("snes_apu.ram").expect("the module's RAM"),
            clocks: 0,
            sim,
        };
        apu.sim.set(port_rd, Logic::from_bool(false));
        apu.sim.set(apu.port_wr, Logic::from_bool(false));
        apu.sim.set(apu.port_addr, Logic::from_u64(0, 2));
        apu.sim.set(apu.port_din, Logic::from_u64(0, 8));
        apu.sim.set(apu.aclk_en, Logic::from_bool(false));
        apu.sim.set(rst_n, Logic::from_bool(false));
        apu.sim.step();
        apu.sim.set(rst_n, Logic::from_bool(true));
        apu
    }

    /// One clock; `aclk_en` on every second.
    fn step(&mut self) {
        self.sim.set(
            self.aclk_en,
            Logic::from_bool(self.clocks.is_multiple_of(2)),
        );
        self.sim.step();
        self.clocks += 1;
    }

    fn write(&mut self, port: u8, value: u8) {
        self.sim
            .set(self.port_addr, Logic::from_u64(u64::from(port), 2));
        self.sim
            .set(self.port_din, Logic::from_u64(u64::from(value), 8));
        self.sim.set(self.port_wr, Logic::from_bool(true));
        self.step();
        self.sim.set(self.port_wr, Logic::from_bool(false));
    }

    fn read(&mut self, port: u8) -> u8 {
        self.sim
            .set(self.port_addr, Logic::from_u64(u64::from(port), 2));
        u8::try_from(self.sim.get(self.port_dout).to_u64().expect("two-state")).expect("a byte")
    }

    /// Clocks until `done` says so of the four ports, looking every
    /// sixteenth clock; `None` if `limit` clocks pass first.
    fn until(&mut self, limit: u64, done: impl Fn([u8; 4]) -> bool) -> Option<[u8; 4]> {
        let end = self.clocks + limit;
        while self.clocks < end {
            if self.clocks.is_multiple_of(16) {
                let ports = [self.read(0), self.read(1), self.read(2), self.read(3)];
                if done(ports) {
                    return Some(ports);
                }
            }
            self.step();
        }
        None
    }
}

/// The three SPC700 programs on the sound module, with this test doing
/// what `spctest.asm` documents the main processor as doing *after* the
/// upload: wait for port 0 to read zero, put the last test's number in
/// ports 2 and 3 and a one in port 1, and wait for port 0 to say 1 —
/// every test passed — or 2, a failure, with the registers to follow.
///
/// **The upload itself is not the ROM's here.** The programs are put in
/// sound RAM through the simulator and started with the last step of
/// the handshake, an address and a zero. The loader is entered again
/// between programs by the programs themselves, which jump to `$FFC0`.
#[test]
#[ignore = "needs gilyon's snes-tests"]
fn gilyon_spctest_passes_on_the_sound_module() {
    let Some(root) = programs() else { return };
    let Some(design) = apu_design() else { return };
    let rom = rom_bytes(&root, "spctest/spctest.sfc");
    let mut apu = Apu::new(&design);
    let mut last: u16 = 0xFFFF;
    let mut failures = Vec::new();

    for (n, program) in spc_programs(&rom).iter().enumerate() {
        // The loader is ready: at reset, and again when a program
        // jumps back to it.
        let ready = apu.until(400_000, |p| p[0] == 0xAA && p[1] == 0xBB);
        assert!(ready.is_some(), "program {n}: the loader is not ready");
        for (i, byte) in (0u64..).zip(program) {
            assert!(
                apu.sim
                    .set_mem(apu.ram, 0x300 + i, Logic::from_u64(u64::from(*byte), 8))
            );
        }
        apu.write(2, 0x00);
        apu.write(3, 0x03);
        apu.write(1, 0x00);
        apu.write(0, 0xCC);
        assert!(
            apu.until(400_000, |p| p[0] == 0xCC).is_some(),
            "program {n}: the loader does not answer the jump"
        );
        // The program's own handshake.
        assert!(
            apu.until(400_000, |p| p[0] == 0x00).is_some(),
            "program {n}: it does not start"
        );
        let [lo, hi] = last.to_le_bytes();
        apu.write(2, lo);
        apu.write(3, hi);
        apu.write(1, 0x01);
        let from = apu.clocks;
        let Some(ports) = apu.until(400_000_000, |p| p[0] == 0x01 || p[0] == 0x02) else {
            panic!(
                "program {n}: no verdict; ports read {:02x?}",
                [apu.read(0), apu.read(1), apu.read(2), apu.read(3)]
            );
        };
        let number = u16::from_le_bytes([ports[2], ports[3]]);
        println!(
            "program {n}: port 0 = {}, test {number:04x}, {} clocks",
            ports[0],
            apu.clocks - from
        );
        if ports[0] == 0x02 {
            // PSW is in port 1; a two in port 1 asks for A, X and Y.
            let psw = ports[1];
            apu.write(1, 0x02);
            let regs = apu.until(400_000, |p| p[0] == 0x03);
            failures.push(format!(
                "program {n}, test {number:04x}: PSW = {psw:02x}, A X Y = {:02x?}",
                regs.map(|p| [p[1], p[2], p[3]])
            ));
            break;
        }
        last = number;
        // "CPU sets port1 = 0", and the program goes back to the loader.
        // Port 0 first: it still holds the `$CC` that started this
        // program, which the loader would take for the next start. The
        // ROM's own main processor leaves the last index plus two there.
        apu.write(0, 0x00);
        apu.write(1, 0x00);
    }
    assert!(failures.is_empty(), "{failures:#?}");
    assert_eq!(last, 1367, "the last of the ROM's 1 368 tests");
}

// ---------------------------------------------------------------------------
// spctest, whole, on the console
// ---------------------------------------------------------------------------

/// The ROM as it is, on the console: its 65C816 program uploads its
/// three SPC700 programs — 78 KiB — through the loader in the boot ROM
/// slot, a byte and an echo at a time.
///
/// **That upload is most of the run**, and at this simulator's speed it
/// is hours. So the test has a budget of clocks
/// (`RETICLE_SNES_ORACLE_CLOCKS`, 60 million by default) and reports how
/// far it got: how many bytes of the first program are in sound RAM and
/// equal to the ROM's, and the verdict if there is one. What it asserts
/// is that the bytes that arrived are right and that the ROM has not
/// said `Failed`; **a run that ends without `Success` has not passed**,
/// and says so.
#[test]
#[ignore = "needs gilyon's snes-tests; a budget of clocks of the whole console"]
fn gilyon_spctest_uploads_through_the_console() {
    let Some(dir) = example() else { return };
    let Some(root) = programs() else { return };
    let rom = rom_bytes(&root, "spctest/spctest.sfc");
    let first = spc_programs(&rom).remove(0);
    let design = console_design(&dir, rom.len());
    let mut console = Console::boot(&design, &dir, &rom);

    let limit = budget("RETICLE_SNES_ORACLE_CLOCKS", 60_000_000);
    let mut arrived = 0usize;
    let mut verdict = String::new();
    let mut shown = 0;
    while console.clocks < limit {
        console.run(500_000);
        // Sound RAM starts as zeros, so a zero byte of the program
        // counts as arrived before it has: the figure is an upper bound
        // by the length of a run of zeros, and the program has few.
        while arrived < first.len()
            && console.byte(
                console.aram,
                0x300 + u64::try_from(arrived).expect("a short program"),
            ) == first[arrived]
        {
            arrived += 1;
        }
        if arrived / 1000 != shown {
            shown = arrived / 1000;
            println!(
                "{arrived} bytes in sound RAM after {} clocks",
                console.clocks
            );
        }
        verdict = console.screen(VERDICT_AT, 7).trim().to_owned();
        if !verdict.is_empty() {
            break;
        }
    }
    println!(
        "spctest on the console: {arrived} of the first program's {} bytes arrived in {} clocks; \
         the screen says `{verdict}`, test number `{}`",
        first.len(),
        console.clocks,
        console.screen_hex(NUMBER_AT)
    );
    assert!(arrived > 0, "nothing was uploaded");
    assert!(!verdict.starts_with("Failed"), "the ROM says Failed");
    if !verdict.starts_with("Success") {
        println!("NOT A PASS: the budget ran out before the ROM gave a verdict");
    }
}

// ---------------------------------------------------------------------------
// How fast the console simulates
// ---------------------------------------------------------------------------

/// Prints the size of the console's compiled program and how many clocks
/// a second it runs, on the program of `sw/hello.hex` and then idling at
/// its `STP`. A figure for `docs/simulation.md`; nothing is asserted of
/// it. `RETICLE_SNES_RATE_CLOCKS` sets how many clocks are timed.
#[test]
#[ignore = "prints a throughput figure; asserts nothing about it"]
fn the_console_s_simulation_rate() {
    let Some(dir) = example() else { return };
    let design = console_design(&dir, 32768);
    let mut console = Console::boot(&design, &dir, &[]);
    println!("snes_console: {}", console.sim.stats());
    let clocks = budget("RETICLE_SNES_RATE_CLOCKS", 400_000);
    let started = std::time::Instant::now();
    console.run(clocks);
    let took = started.elapsed().as_secs_f64();
    let (ran, skipped) = console.sim.activity();
    println!(
        "{clocks} clocks in {took:.2} s: {:.0} clocks a second; {ran} groups of operations \
         run and {skipped} left out",
        clocks as f64 / took
    );
    assert_eq!(console.clocks, clocks);

    // The same with nothing left out, for the ratio.
    let mut console = Console::boot(&design, &dir, &[]);
    console.sim.set_skipping(false);
    let clocks = clocks / 8;
    let started = std::time::Instant::now();
    console.run(clocks);
    let took = started.elapsed().as_secs_f64();
    println!(
        "every operation every clock: {clocks} clocks in {took:.2} s: {:.0} clocks a second",
        clocks as f64 / took
    );
}

/// The engine leaves out operations whose inputs have not changed. This
/// runs the console twice, once with that and once with every operation
/// run on every clock, and requires the two to be in the same state —
/// every net, every temporary, every register — after each of the first
/// clocks and then at intervals, and every memory at the end.
///
/// It would not catch a difference that shows only in a state the
/// program of `sw/hello.hex` does not reach in these clocks.
#[test]
fn leaving_out_idle_operations_changes_nothing_on_the_console() {
    let Some(dir) = example() else { return };
    let design = console_design(&dir, 32768);
    let mut fast = Console::boot(&design, &dir, &[]);
    let mut slow = Console::boot(&design, &dir, &[]);
    slow.sim.set_skipping(false);
    for clock in 0..30_000u64 {
        fast.run(1);
        slow.run(1);
        if clock < 3_000 || clock % 97 == 0 {
            assert_eq!(
                fast.sim.digest(false),
                slow.sim.digest(false),
                "the two runs differ after clock {clock}"
            );
        }
    }
    assert_eq!(
        fast.sim.digest(true),
        slow.sim.digest(true),
        "a memory differs"
    );
    let (ran, skipped) = fast.sim.activity();
    assert!(
        skipped > ran,
        "nothing much was left out: {ran} run, {skipped} skipped"
    );
}
