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
//! | `lemon_cputest_roms_mark_every_result_pass` | Peter Lemon's `CPUTest` ROMs (no licence: fetched and run only) on the console | the ROM's: no `FAIL` on the screen, and an end — a jump to itself, `STP`, or `WAI` with nothing to wake it — after the reset `CPUMSC` asks for |
//! | `lemon_spc700_programs_count_every_test_on_the_sound_module` | the sound program of an SPC700 ROM of that set on `snes_apu` alone, for the second it waits between tests | the program's: the test's number on port 0, bit 7 set on a failure |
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
    rst_n: NetHandle,
    stopped: NetHandle,
    /// The core's `waiting`: WAI is waiting for an interrupt.
    /// `cpu5a22` has it as `dbg_waiting`, which the console leaves
    /// unconnected, so it is read inside the core.
    waiting: NetHandle,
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
            rst_n,
            stopped: net(&sim, "stopped"),
            waiting: sim
                .net(&format!("snes_oracle.u_console.{CORE}.waiting"))
                .expect("the core's waiting"),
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

    fn waiting(&mut self) -> bool {
        self.sim.get(self.waiting).to_u64() == Some(1)
    }

    /// The reset button: two clocks of `rst_n` low. The memories keep
    /// what they hold, as a console's do.
    fn reset(&mut self) {
        self.sim.set(self.rst_n, Logic::from_bool(false));
        self.run(2);
        self.sim.set(self.rst_n, Logic::from_bool(true));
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
            // "Press A for next tests": the ROM waits for the button
            // down and then for it up again, each as the automatic read
            // sees it, once a frame. Three frames down, then up, and the
            // ROM clears the screen and goes on.
            console.press_a(true);
            console.run(4_500_000);
            console.press_a(false);
            let from = console.clocks;
            while console.screen(VERDICT_AT, 6).starts_with("Failed") {
                assert!(
                    console.clocks - from < 40_000_000,
                    "the ROM does not go on after a failure"
                );
                console.run(chunk);
            }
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

// ---------------------------------------------------------------------------
// Peter Lemon's CPUTest ROMs
// ---------------------------------------------------------------------------

/// The commit of <https://github.com/PeterLemon/SNES> that
/// `tools/snes_lemon_fetch.sh` fetches. **The repository has no licence**:
/// by the owner's decision (`docs/snes.md` section 9.6) these are fetched
/// and run and nothing of them is committed.
const LEMON_COMMIT: &str = "350b394e86ec5d62f600b5cbf64cdce3721bb6ef";

/// The directory holding `CPUTest`, or `None` having said what is missing.
fn lemon() -> Option<PathBuf> {
    let probe = "CPUTest/CPU/ADC/CPUADC.sfc";
    let dir = match std::env::var("RETICLE_LEMON_SNES") {
        Ok(root) => PathBuf::from(root),
        Err(_) => {
            let home = std::env::var("XDG_CACHE_HOME")
                .ok()
                .filter(|v| !v.is_empty())
                .or_else(|| std::env::var("HOME").ok().map(|h| format!("{h}/.cache")))?;
            PathBuf::from(home)
                .join("reticle/peterlemon-snes")
                .join(LEMON_COMMIT)
        }
    };
    if dir.join(probe).is_file() {
        Some(dir)
    } else {
        eprintln!(
            "skipped: needs Peter Lemon's CPUTest ROMs (no licence: fetch and run only); \
             run tools/snes_lemon_fetch.sh or set RETICLE_LEMON_SNES"
        );
        None
    }
}

/// What one of these ROMs came to.
struct LemonRun {
    /// Results the ROM marked PASS, counted as they appeared.
    passes: usize,
    failed: bool,
    /// It came to an end: a jump to itself, or the processor stopped by
    /// `STP` or waiting in `WAI` with nothing to wake it (see `how`).
    ended: bool,
    /// How it ended, or why it did not.
    how: &'static str,
    /// Resets this harness gave because the ROM asked for one.
    resets: usize,
    clocks: u64,
}

/// Where in a tile map of 1 024 characters `word` is written.
fn find_text(map: &[u8], word: &[u8]) -> Vec<usize> {
    map.windows(word.len())
        .enumerate()
        .filter(|(_, w)| *w == word)
        .map(|(i, _)| i)
        .collect()
}

/// The column every one of these ROMs prints a result's `PASS` in: all
/// 1 139 `PrintText(Pass, ...)` of the fetched sources write to column
/// 25 of their row. A `PASS` anywhere else is other text — `CPUMSC`'s
/// "** Please Reset To PASS STP **" was counted as a result before this
/// was looked at.
const RESULT_COLUMN: usize = 25;

/// The console's clocks in one `SPCWaitSHIFTMS(256, 2)` of the SPC700
/// ROMs' programs: 256 passes of timer 0 at a target of 32, 32 x 128
/// processor cycles each, 1 048 576 cycles
/// (`tests/ip_snes_apu.rs`, `the_test_roms_millisecond_wait_takes_a_second`,
/// measures that), at two `aclk_en` a cycle and one `aclk_en` in
/// 2^24 / 399 955 clocks: 87.97 million. Rounded up.
const SPC_WAIT_CLOCKS: u64 = 88_000_000;

/// How long the processor must be seen waiting in `WAI`, at every look,
/// before that is taken as the end: four frames of the console's clocks,
/// in which an enabled NMI would have woken it four times.
const WAI_END: u64 = 4 * 1_364 * 262 * 4;

/// Whether `pc` is in a `jmp` to itself in a 32 KiB LoROM image.
fn at_self_jump(rom: &[u8], pc: u32) -> bool {
    (0..4u32).any(|back| {
        let at = usize::try_from(pc.wrapping_sub(back) & 0x7FFF).expect("fifteen bits");
        at + 2 < rom.len()
            && rom[at] == 0x4C
            && (usize::from(rom[at + 1]) | (usize::from(rom[at + 2]) << 8)) & 0x7FFF == at
    })
}

/// Runs one ROM. Each prints a table, a page at a time, with `PASS` or
/// `FAIL` beside every result, in a tile map at word `$7C00` of video
/// RAM; after a `FAIL` it stops where it is, and after the last `PASS`
/// it sits on `Loop: jmp Loop`. So: no `FAIL` on the screen, and the
/// processor on a jump to itself.
///
/// Two other ends are taken as ends, because a ROM can come to rest in
/// them: the processor stopped by `STP` (`dbg_stopped`), and waiting in
/// `WAI` at every look for [`WAI_END`] clocks. `CPUMSC` tests `STP` by
/// executing it, having printed "** Please Reset To PASS STP **": the
/// person is to press reset, and the ROM, finding the flags it saved in
/// work RAM before the `STP`, prints the test's `PASS`. So when the
/// processor stops and the screen asks for a reset, this presses it,
/// once — the memories keep what they hold, as a console's do — and runs
/// on. A second stop, or a stop nobody asked to be reset from, is the
/// end.
fn run_lemon(design: &Design, dir: &Path, rom: &[u8], limit: u64) -> LemonRun {
    let mut console = Console::boot(design, dir, rom);
    let started = std::time::Instant::now();
    let mut shown: Vec<usize> = Vec::new();
    let mut run = LemonRun {
        passes: 0,
        failed: false,
        ended: false,
        how: "out of clocks",
        resets: 0,
        clocks: 0,
    };
    let mut on_jump = 0;
    let mut waiting_since: Option<u64> = None;
    while console.clocks < limit {
        console.run(50_000);
        let map: Vec<u8> = (0..0x400)
            .map(|i| console.byte(console.vram_lo, 0x7C00 + i))
            .collect();
        let now: Vec<usize> = find_text(&map, b"PASS")
            .into_iter()
            .filter(|at| at % 32 == RESULT_COLUMN)
            .collect();
        let new = now.iter().filter(|p| !shown.contains(p)).count();
        if new > 0 {
            run.passes += new;
            println!(
                "  PASS {} at {} clocks, {} s",
                run.passes,
                console.clocks,
                started.elapsed().as_secs()
            );
        }
        shown = now;
        if !find_text(&map, b"FAIL").is_empty() {
            run.failed = true;
            run.how = "FAIL on the screen";
            break;
        }
        if console.stopped() {
            if run.resets == 0 && !find_text(&map, b"Please Reset").is_empty() {
                println!(
                    "  the processor reached STP after {} clocks and the screen asks for a \
                     reset: pressing it",
                    console.clocks
                );
                console.reset();
                run.resets += 1;
                continue;
            }
            run.ended = true;
            run.how = "the processor reached STP";
            break;
        }
        if console.waiting() {
            let since = *waiting_since.get_or_insert(console.clocks);
            if console.clocks - since >= WAI_END {
                run.ended = true;
                run.how = "the processor waits in WAI and nothing wakes it";
                break;
            }
        } else {
            waiting_since = None;
        }
        on_jump = if at_self_jump(rom, console.pc()) {
            on_jump + 1
        } else {
            0
        };
        if on_jump >= 4 {
            run.ended = true;
            run.how = "a jump to itself";
            break;
        }
    }
    run.clocks = console.clocks;
    run
}

/// Every ROM of `CPUTest/CPU` and `CPUTest/SPC700`, or those whose names
/// `RETICLE_LEMON_ONLY` lists (`CPUADC,SPC700INC`). The SPC700 ones
/// upload a program to the sound module with their own uploader — the
/// second main processor not written here to drive the loader.
///
/// The count of `PASS` is taken by looking at the screen every 50 000
/// clocks and is printed beside the number the ROM's source has; a page
/// cleared between two looks would be undercounted, so the count is
/// reported and the verdict is the other two things.
///
/// The budget is 150 million clocks a ROM, and for an SPC700 ROM 88
/// million more for each wait between tests in its sound program: 1.4
/// to 2.6 billion. `RETICLE_SNES_ORACLE_CLOCKS` sets one budget for all.
#[test]
#[ignore = "needs Peter Lemon's CPUTest ROMs; up to fifty frames of the whole console each, \
            and the SPC700 ones a second of the console for each test"]
fn lemon_cputest_roms_mark_every_result_pass() {
    let Some(dir) = example() else { return };
    let Some(root) = lemon() else { return };
    let only: Option<Vec<String>> = std::env::var("RETICLE_LEMON_ONLY")
        .ok()
        .map(|v| v.split(',').map(|s| s.trim().to_owned()).collect());
    let limit = std::env::var("RETICLE_SNES_ORACLE_CLOCKS")
        .ok()
        .and_then(|v| v.replace('_', "").parse::<u64>().ok());
    let design = console_design(&dir, 32768);
    let mut names = Vec::new();
    for group in ["CPU", "SPC700"] {
        let mut tests: Vec<String> = fs::read_dir(root.join("CPUTest").join(group))
            .expect("the fetched directory")
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .collect();
        tests.sort();
        for t in tests {
            let name = format!("{group}{t}");
            if only.as_ref().is_none_or(|o| o.contains(&name)) {
                names.push((format!("CPUTest/{group}/{t}/{name}"), name));
            }
        }
    }
    let mut bad = Vec::new();
    for (path, name) in &names {
        let Ok(rom) = fs::read(root.join(format!("{path}.sfc"))) else {
            continue;
        };
        let source = fs::read_to_string(root.join(format!("{path}.asm"))).unwrap_or_default();
        let expected = source.matches("PrintText(Pass").count();
        // The sound processor's program waits about a second between
        // tests (see `SPC_WAIT_CLOCKS`), so its ROM is given that much
        // more for each wait its source has.
        let waits = fs::read_to_string(root.join(format!("{path}_spc.asm")))
            .map(|s| s.matches("SPCWaitSHIFTMS(256, 2)").count())
            .unwrap_or(0);
        let limit =
            limit.unwrap_or(150_000_000 + SPC_WAIT_CLOCKS * u64::try_from(waits).expect("a count"));
        let started = std::time::Instant::now();
        let run = run_lemon(&design, &dir, &rom, limit);
        println!(
            "{name}: {}; ended by {}{}; {} PASS seen of {expected} in the source; {} clocks, {} s",
            if run.failed {
                "FAIL on the screen"
            } else if run.ended {
                "ran to its end with no FAIL"
            } else {
                "did not reach its end"
            },
            run.how,
            if run.resets > 0 {
                ", after the reset it asked for"
            } else {
                ""
            },
            run.passes,
            run.clocks,
            started.elapsed().as_secs()
        );
        if run.failed || !run.ended || run.passes == 0 {
            bad.push(name.clone());
        }
    }
    assert!(!names.is_empty(), "no ROM was chosen");
    assert!(bad.is_empty(), "these did not pass: {bad:?}");
}

/// The sound program inside one of Peter Lemon's SPC700 ROMs: the bytes
/// its 65C816 program uploads to `$0200`, and nothing else.
///
/// It is found the way the ROM's own uploader reads it: the program
/// begins with the ROM's `SPC_INIT` (`mov $F2, #$6C; mov $F3, #$20;
/// mov $F2, #$4C; mov $F3, #$00`), which must be in the ROM once; the
/// uploader's loop reads it with `lda.l` at that address and ends at
/// the size in the `cpx` that follows.
fn lemon_spc_program(rom: &[u8]) -> Vec<u8> {
    const INIT: [u8; 12] = [
        0x8F, 0x6C, 0xF2, 0x8F, 0x20, 0xF3, 0x8F, 0x4C, 0xF2, 0x8F, 0x00, 0xF3,
    ];
    let starts: Vec<usize> = (0..rom.len().saturating_sub(INIT.len()))
        .filter(|i| rom[*i..].starts_with(&INIT))
        .collect();
    assert_eq!(starts.len(), 1, "the sound program's start");
    let start = starts[0];
    let [lo, hi] = u16::try_from(0x8000 + start)
        .expect("in bank 0")
        .to_le_bytes();
    let read = rom
        .windows(4)
        .position(|w| w == [0xBF, lo, hi, 0x00])
        .expect("the uploader's lda.l of the program");
    let cpx = (read + 4..read + 40)
        .find(|i| rom[*i] == 0xE0)
        .expect("the uploader's cpx of the size");
    let size = usize::from(rom[cpx + 1]) | (usize::from(rom[cpx + 2]) << 8);
    rom[start..start + size].to_vec()
}

/// One of Peter Lemon's SPC700 ROMs' sound programs on `snes_apu` alone,
/// for long enough to finish. `RETICLE_LEMON_ONLY` names the ROMs, as
/// above; by default `SPC700INC`.
///
/// On the console these ROMs need a second of the part's time for each
/// test — the sound program waits so between tests
/// (`tests/ip_snes_apu.rs`, `the_test_roms_millisecond_wait_takes_a_second`)
/// — which at the console's simulated rate is most of a day. The sound
/// program does not wait for the main processor at all: it runs a test,
/// writes the test's number to port 0 if it passed and the number with
/// bit 7 set if it failed, and waits a second. So the verdict it gives
/// the main processor can be read straight off port 0 on the module
/// alone, put in sound RAM through the simulator and started with the
/// loader's jump, as `gilyon_spctest_passes_on_the_sound_module` does.
///
/// It asserts that port 0 counts 1, 2, … up to the number of tests the
/// program's source has, with nothing between and bit 7 never set. That
/// is the ROM's own verdict, read before the main processor reads it;
/// **it is not the ROM's screen**, and the upload through the console is
/// not part of it. It would catch an SPC700 instruction these programs
/// test giving the wrong result or flags, and a timer that never ends a
/// wait. It would not catch a timer that ends a wait too soon; the gaps
/// it prints would show one.
#[test]
#[ignore = "needs Peter Lemon's CPUTest ROMs; a million processor cycles for each test"]
fn lemon_spc700_programs_count_every_test_on_the_sound_module() {
    let Some(root) = lemon() else { return };
    let Some(design) = apu_design() else { return };
    let only: Vec<String> = std::env::var("RETICLE_LEMON_ONLY")
        .map(|v| v.split(',').map(|s| s.trim().to_owned()).collect())
        .unwrap_or_else(|_| vec!["SPC700INC".to_owned()]);
    let mut bad = Vec::new();
    for name in only.iter().filter(|n| n.starts_with("SPC700")) {
        let t = &name["SPC700".len()..];
        let dir = root.join(format!("CPUTest/SPC700/{t}"));
        let rom = fs::read(dir.join(format!("{name}.sfc"))).expect("the ROM");
        let source = fs::read_to_string(dir.join(format!("{name}_spc.asm")))
            .expect("the sound program's source");
        let tests = u8::try_from(source.matches("SPCWaitSHIFTMS(256, 2)").count()).expect("few");
        let program = lemon_spc_program(&rom);

        let mut apu = Apu::new(&design);
        assert!(
            apu.until(400_000, |p| p[0] == 0xAA && p[1] == 0xBB)
                .is_some(),
            "{name}: the loader is not ready"
        );
        for (i, byte) in (0u64..).zip(&program) {
            assert!(
                apu.sim
                    .set_mem(apu.ram, 0x200 + i, Logic::from_u64(u64::from(*byte), 8))
            );
        }
        apu.write(2, 0x00);
        apu.write(3, 0x02);
        apu.write(1, 0x00);
        apu.write(0, 0xCC);
        let from = apu.clocks;
        // A second of the part is 1 048 576 processor cycles, four clocks
        // each here; one more than there are tests, and some.
        let limit = (u64::from(tests) + 1) * 4_300_000;
        let mut seen: Vec<(u8, u64)> = Vec::new();
        let mut last = apu.read(0);
        while apu.clocks - from < limit {
            let left = limit - (apu.clocks - from);
            let Some(ports) = apu.until(left, |p| p[0] != last) else {
                break;
            };
            last = ports[0];
            seen.push((last, apu.clocks - from));
            println!(
                "  {name}: port 0 = {last:02x} after {} clocks",
                apu.clocks - from
            );
            if last != 0xCC && (last & 0x80 != 0 || last == tests) {
                break;
            }
        }
        // The loader's echo of the jump may come first.
        let counted: Vec<(u8, u64)> = seen.into_iter().filter(|(v, _)| *v != 0xCC).collect();
        let values: Vec<u8> = counted.iter().map(|(v, _)| *v).collect();
        let gaps: Vec<u64> = counted.windows(2).map(|w| (w[1].1 - w[0].1) / 4).collect();
        println!(
            "{name}: port 0 went {values:02x?}; {} of {tests} tests reported passed; processor \
             cycles from each report to the next: {gaps:?}",
            values.iter().filter(|v| **v & 0x80 == 0).count(),
        );
        if values != (1..=tests).collect::<Vec<u8>>() {
            bad.push(format!("{name}: port 0 went {values:02x?}"));
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}
