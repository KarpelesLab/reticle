//! `ip/video/ppu5c77` against its model, script by script.
//!
//! `tools/ppu5c77_model.py` runs a script of register accesses and dots
//! and writes a trace: every byte read back, every sample of the
//! counters, and a hash of every line of pixels. The scripts and traces
//! are committed under `testdata/ip/ppu5c77/`; this file drives the RTL
//! with the same scripts in the compiled simulator and requires the same
//! trace, line for line. Python is needed only to regenerate.
//!
//! | Test | What it proves |
//! |------|----------------|
//! | `the_register_port_reads_back_what_the_model_says` | `vram_port`, `oam_cgram`, `status`: the three memories' access rules, the multiplier, the counter latches and their flip-flops, `wrio7`, both open-bus latches, and which of the sixty-four addresses drive the bus |
//! | `the_counters_and_flags_turn_on_the_dots_the_model_says` | `raster`: `h`, `v`, `hblank`, `vblank`, `field` and `dot_long` sampled around every edge of the first lines, and where pixels start, stop, dim and go black within a line |
//! | `mode_0_and_mode_1_lines_hash_as_the_model_says` | `mode0_*`, `mode1_*`, `scroll_latch`: ten lines each, every line under new scroll values, tile sizes, map sizes, enables and brightness |
//! | `sprites_and_their_two_limits_follow_the_model` | `sprite_limits`: 32 sprites and then 33, 34 tiles and then 35, and `$213E` read on the dot before and the dot each flag goes up; `sprites_*`: random sprites over mode 0, mode 1 and a mode with no backgrounds, every line under a new `$2101` and sometimes a new first sprite |
//! | `windows_and_colour_math_follow_the_model` | `windows_*`, `math_*`: the same scenes with every line under new window edges, enables, inversions and logic, a new sub screen, fixed colour and `$2130`/`$2131` |
//! | `modes_2_3_and_4_follow_the_model` | `mode2_*`, `mode3_*`, `mode4_*`: offset-per-tile from BG3 maps of random offsets, 256-colour tiles, direct colour by the line; half of them under sprites, windows, colour math or mosaic |
//! | `mode_7_and_mosaic_follow_the_model` | `mode7_*`: every line a new matrix, centre, scroll, flips, outside rule and EXTBG; `mosaic_*`: sizes kept for a few lines and then changed |
//! | `lines_of_512_dots_follow_the_model` | `mode5_*`, `mode6_*`: two pixels a dot, the sub screen's layers on the even ones, with interlace's half-lines, mosaic, offset-per-tile and math; `pseudo_*`: `$2133` bit 3 over modes 1 and 3 |
//! | `dots_of_any_length_from_sixteen_clocks_draw_the_same` | eight of those scripts again with every dot a different number of clocks long |
//! | `the_committed_corpus_is_what_the_model_writes` | the scripts and traces in `testdata/` are byte for byte what the model writes today |
//! | `planted_faults_are_caught` | the comparison is not vacuous: each of a list of one-line faults planted in the RTL makes a script fail |
//! | `whole_frames_follow_the_model` (`#[ignore]`) | `frame_*`: two frames each at 60 Hz, with overscan, with interlace, and at 50 Hz with interlace — the vertical blank, the OAM address reload, the short line, the extra line and the long one |
//!
//! **What this proves and what it does not.** One person wrote the model
//! and the RTL from the same documents. They are built differently — the
//! model looks a pixel up with one function call per layer, the RTL
//! pipelines eight memory reads through a slot table — so a slip in
//! either is caught: a wrong bit of an address, a priority out of order,
//! a latch that is not shared. A *misreading* of the documents made once
//! and written twice is not, and neither is anything the documents have
//! wrong. Nothing here has been compared with a console. And a script
//! only reaches what its generator emits: no script writes a register
//! while a pixel is being made or while the next line's sprite tiles are
//! being read (the model does that read in one instant, at dot 278; the
//! scripts write at dot 325), none reads CGRAM or OAM on a drawn line,
//! and the line hashes cover about ten lines of each scene, not a frame.

#![cfg(all(feature = "verilog", feature = "sim"))]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use reticle::diag::Diagnostics;
use reticle::ir::Design;
use reticle::logic::Logic;
use reticle::sim::NetHandle;
use reticle::sim::compiled::{CompileOptions, CompiledSim};
use reticle::source::SourceMap;
use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};

const SOURCE: &str = "ip/video/ppu5c77/rtl/ppu5c77.v";
const MODEL: &str = "tools/ppu5c77_model.py";

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn corpus_dir() -> PathBuf {
    root().join("testdata/ip/ppu5c77")
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The RTL as text, or `None` (with the reason printed) when this copy
/// of the crate does not carry `ip/`.
fn source() -> Option<String> {
    let text = fs::read_to_string(root().join(SOURCE)).ok();
    if text.is_none() {
        println!("skipping: {SOURCE} is not in this copy of the crate");
    }
    text
}

fn design(text: &str, pal: bool) -> Design {
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let id = map.add(SOURCE.to_owned(), text).expect("the source fits");
    let parsed = parse_source(
        &mut map,
        id,
        Dialect::Verilog2005,
        &mut NoIncludes,
        &mut diags,
    );
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    let options = ElabOptions::new(Dialect::Verilog2005)
        .with_top("ppu5c77")
        .with_param("PAL", if pal { "1" } else { "0" });
    let design = elaborate(&[&parsed], &options, &mut diags);
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    design.expect("ppu5c77 elaborates")
}

/// How many clocks each dot lasts.
#[derive(Clone, Copy)]
enum Dots {
    /// Sixteen: the console's clock plan, and the fewest the unit allows.
    Sixteen,
    /// Sixteen to twenty-four, differently every dot.
    Ragged(u64),
}

/// The unit on a bench that speaks the model's script language.
struct Bench<'d> {
    sim: CompiledSim<'d>,
    dot_en: NetHandle,
    b_addr: NetHandle,
    b_din: NetHandle,
    b_dout: NetHandle,
    b_oe: NetHandle,
    b_rd: NetHandle,
    b_wr: NetHandle,
    wrio7: NetHandle,
    h: NetHandle,
    v: NetHandle,
    hblank: NetHandle,
    vblank: NetHandle,
    field: NetHandle,
    dot_long: NetHandle,
    pix_valid: NetHandle,
    pix_x: NetHandle,
    hires: NetHandle,
    interlace: NetHandle,
    pix_y: NetHandle,
    pix_rgb: NetHandle,
    dots: Dots,
    /// The trace so far.
    trace: Vec<String>,
    /// The colours of the line being drawn, and its `pix_y`.
    line: Vec<u16>,
    line_y: u64,
    /// Clocks stepped, for the report.
    clocks: u64,
    /// The model's trace, and how much of the bench's has been held to
    /// it: a run stops at the first line that differs.
    expected: Vec<String>,
    held: usize,
    parted: bool,
}

fn bits(value: u64, width: u32) -> Logic {
    Logic::from_u64(value, width)
}

impl<'d> Bench<'d> {
    fn boot(design: &'d Design, dots: Dots) -> Bench<'d> {
        let sim = CompiledSim::new(
            design,
            CompileOptions {
                zero_init: true,
                ..CompileOptions::default()
            },
        )
        .unwrap_or_else(|problems| {
            let why: Vec<String> = problems
                .iter()
                .map(|i| format!("{}: {}", i.object, i.reason))
                .collect();
            panic!(
                "ppu5c77 is not eligible for the compiled simulator:\n  {}",
                why.join("\n  ")
            )
        });
        let net = |name: &str| {
            sim.net(&format!("ppu5c77.{name}"))
                .unwrap_or_else(|| panic!("no net `{name}`"))
        };
        let rst_n = net("rst_n");
        let mut bench = Bench {
            dot_en: net("dot_en"),
            b_addr: net("b_addr"),
            b_din: net("b_din"),
            b_dout: net("b_dout"),
            b_oe: net("b_oe"),
            b_rd: net("b_rd"),
            b_wr: net("b_wr"),
            wrio7: net("wrio7"),
            h: net("h"),
            v: net("v"),
            hblank: net("hblank"),
            vblank: net("vblank"),
            field: net("field"),
            dot_long: net("dot_long"),
            pix_valid: net("pix_valid"),
            pix_x: net("pix_x"),
            hires: net("hires"),
            interlace: net("interlace"),
            pix_y: net("pix_y"),
            pix_rgb: net("pix_rgb"),
            sim,
            dots,
            trace: Vec::new(),
            line: Vec::new(),
            line_y: 0,
            clocks: 0,
            expected: Vec::new(),
            held: 0,
            parted: false,
        };
        for (net, width, value) in [
            (bench.dot_en, 1, 0),
            (bench.b_addr, 6, 0),
            (bench.b_din, 8, 0),
            (bench.b_rd, 1, 0),
            (bench.b_wr, 1, 0),
            (bench.wrio7, 1, 1),
            (rst_n, 1, 0),
        ] {
            bench.sim.set(net, bits(value, width));
        }
        bench.sim.step();
        bench.sim.step();
        bench.sim.set(rst_n, bits(1, 1));
        bench
    }

    fn get(&mut self, net: NetHandle) -> u64 {
        self.sim.get(net).to_u64().expect("two-state")
    }

    /// One clock, and the pixel it may have produced.
    fn clock(&mut self) {
        self.sim.step();
        self.clocks += 1;
        if self.get(self.pix_valid) == 1 {
            let (x, y) = (self.get(self.pix_x), self.get(self.pix_y));
            let rgb = u16::try_from(self.get(self.pix_rgb)).expect("fifteen bits");
            if !self.line.is_empty() && (y != self.line_y || x != self.line.len() as u64) {
                self.flush();
            }
            if x != self.line.len() as u64 {
                // Not a panic: a planted fault may do this, and the trace
                // then differs from any the model writes.
                self.trace
                    .push(format!("! pixel {x} of line {y} out of turn"));
                return;
            }
            self.line_y = y;
            self.line.push(rgb);
            // A line of 512 dots has two pixels a dot.
            let last = if self.get(self.hires) == 1 { 511 } else { 255 };
            if x == last {
                self.flush();
            }
        }
    }

    /// The line so far goes to the trace: FNV-1a 64 of its colours, two
    /// bytes each, low first.
    fn flush(&mut self) {
        if self.line.is_empty() {
            return;
        }
        let mut hash: u64 = 0xCBF2_9CE4_8422_2325;
        for colour in &self.line {
            for byte in colour.to_le_bytes() {
                hash = (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01B3);
            }
        }
        self.trace
            .push(format!("l {} {} {hash:016x}", self.line_y, self.line.len()));
        self.line.clear();
    }

    fn dot(&mut self) {
        let clocks = match &mut self.dots {
            Dots::Sixteen => 16,
            Dots::Ragged(state) => {
                *state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                16 + (*state >> 60) % 9
            }
        };
        self.sim.set(self.dot_en, bits(1, 1));
        self.clock();
        self.sim.set(self.dot_en, bits(0, 1));
        for _ in 1..clocks {
            self.clock();
        }
    }

    /// A strobe and the three clocks the port asks for after it.
    fn strobe(&mut self, strobe: NetHandle) {
        self.sim.set(strobe, bits(1, 1));
        self.clock();
        self.sim.set(strobe, bits(0, 1));
        for _ in 0..3 {
            self.clock();
        }
    }

    fn write(&mut self, addr: u64, data: u64) {
        self.sim.set(self.b_addr, bits(addr, 6));
        self.sim.set(self.b_din, bits(data, 8));
        self.strobe(self.b_wr);
    }

    /// The byte on the bus before the strobe's edge, as a processor
    /// takes it, or `None` when the unit does not drive it.
    fn read(&mut self, addr: u64) -> Option<u64> {
        self.sim.set(self.b_addr, bits(addr, 6));
        self.sim.settle();
        let value = (self.get(self.b_oe) == 1).then(|| self.get(self.b_dout));
        self.strobe(self.b_rd);
        value
    }

    /// Whether the trace has parted from the model's; looks only at the
    /// lines added since it last looked.
    fn parted(&mut self) -> bool {
        while self.held < self.trace.len() {
            if self.expected.get(self.held) != Some(&self.trace[self.held]) {
                self.parted = true;
            }
            self.held += 1;
        }
        self.parted
    }

    fn run(&mut self, script: &str) {
        let hex = |word: &str| u64::from_str_radix(word, 16).expect("hex");
        let dec = |word: &str| word.parse::<u64>().expect("a number");
        for raw in script.lines() {
            if self.parted() {
                return;
            }
            let text = raw.split('#').next().expect("a line");
            let words: Vec<&str> = text.split_whitespace().collect();
            let Some((&op, args)) = words.split_first() else {
                continue;
            };
            match op {
                // The test chose the build from this line already.
                "config" => {}
                "w" => self.write(hex(args[0]), hex(args[1])),
                "wb" => {
                    for data in &args[1..] {
                        self.write(hex(args[0]), hex(data));
                    }
                }
                "wp" | "ww" => {
                    let high = hex(args[0]) + u64::from(op == "wp");
                    for data in &args[1..] {
                        self.write(hex(args[0]), hex(data) & 0xFF);
                        self.write(high, hex(data) >> 8);
                    }
                }
                "r" => {
                    let addr = hex(args[0]);
                    let line = match self.read(addr) {
                        Some(value) => format!("r {addr:02x} {value:02x}"),
                        None => format!("r {addr:02x} --"),
                    };
                    self.trace.push(line);
                }
                "io" => {
                    self.sim.set(self.wrio7, bits(dec(args[0]), 1));
                    self.clock();
                    self.clock();
                }
                "dots" => {
                    for _ in 0..dec(args[0]) {
                        self.dot();
                        if self.parted() {
                            return;
                        }
                    }
                }
                "to" => {
                    let (v, h) = (dec(args[0]), dec(args[1]));
                    let mut limit = 2 * 313 * 341;
                    while (self.get(self.v), self.get(self.h)) != (v, h) {
                        self.dot();
                        limit -= 1;
                        if limit == 0 {
                            self.trace
                                .push(format!("! the counters never read {v}, {h}"));
                        }
                        if self.parted() {
                            return;
                        }
                    }
                }
                "s" => {
                    let flags = (self.get(self.interlace) << 4)
                        | (self.get(self.hblank) << 3)
                        | (self.get(self.vblank) << 2)
                        | (self.get(self.field) << 1)
                        | self.get(self.dot_long);
                    let line = format!("s {} {} {flags:x}", self.get(self.h), self.get(self.v));
                    self.trace.push(line);
                }
                other => panic!("unknown operation `{other}`"),
            }
        }
        self.flush();
    }
}

/// A script and the trace the model wrote for it.
fn committed(name: &str) -> (String, String) {
    let dir = corpus_dir();
    (
        read(&dir.join(format!("{name}.script"))),
        read(&dir.join(format!("{name}.trace"))),
    )
}

/// Where the RTL's trace of a script first parts from the model's.
fn mismatch(text: &str, name: &str, dots: Dots) -> Option<String> {
    let (script, trace) = committed(name);
    let pal = script.lines().any(|line| line.trim() == "config pal");
    let design = design(text, pal);
    let mut bench = Bench::boot(&design, dots);
    bench.expected = trace.lines().map(str::to_owned).collect();
    bench.run(&script);
    let expected: Vec<&str> = trace.lines().collect();
    let n = expected.len().max(bench.trace.len());
    for i in 0..n {
        let model = expected
            .get(i)
            .copied()
            .unwrap_or("<the model's trace ends>");
        let rtl = bench
            .trace
            .get(i)
            .map_or("<the RTL's trace ends>", String::as_str);
        if model != rtl {
            return Some(format!(
                "{name}, trace line {}:\n  model {model}\n  rtl   {rtl}",
                i + 1
            ));
        }
    }
    println!("{name}: {n} trace lines agree, {} clocks", bench.clocks);
    None
}

fn agree(names: &[&str], dots: Dots) {
    let Some(text) = source() else { return };
    for name in names {
        if let Some(diff) = mismatch(&text, name, dots) {
            panic!("{diff}");
        }
    }
}

const REGISTERS: [&str; 3] = ["vram_port", "oam_cgram", "status"];
const PICTURES: [&str; 5] = ["scroll_latch", "mode0_a", "mode0_b", "mode1_a", "mode1_b"];
const SPRITES: [&str; 4] = ["sprite_limits", "sprites_a", "sprites_b", "sprites_c"];
const MATH: [&str; 4] = ["windows_a", "windows_b", "math_a", "math_b"];
const OFFSET: [&str; 6] = [
    "mode2_a", "mode2_b", "mode3_a", "mode3_b", "mode4_a", "mode4_b",
];
const SEVEN: [&str; 4] = ["mode7_a", "mode7_b", "mosaic_a", "mosaic_b"];
const WIDE: [&str; 6] = [
    "mode5_a", "mode5_b", "mode6_a", "mode6_b", "pseudo_a", "pseudo_b",
];
const FRAMES: [&str; 4] = [
    "frame_ntsc",
    "frame_overscan",
    "frame_interlace",
    "frame_pal",
];

#[test]
fn the_register_port_reads_back_what_the_model_says() {
    agree(&REGISTERS, Dots::Sixteen);
}

#[test]
fn the_counters_and_flags_turn_on_the_dots_the_model_says() {
    agree(&["raster"], Dots::Sixteen);
}

#[test]
fn mode_0_and_mode_1_lines_hash_as_the_model_says() {
    agree(&PICTURES, Dots::Sixteen);
}

#[test]
fn sprites_and_their_two_limits_follow_the_model() {
    agree(&SPRITES, Dots::Sixteen);
}

#[test]
fn windows_and_colour_math_follow_the_model() {
    agree(&MATH, Dots::Sixteen);
}

#[test]
fn modes_2_3_and_4_follow_the_model() {
    agree(&OFFSET, Dots::Sixteen);
}

#[test]
fn mode_7_and_mosaic_follow_the_model() {
    agree(&SEVEN, Dots::Sixteen);
}

#[test]
fn lines_of_512_dots_follow_the_model() {
    agree(&WIDE, Dots::Sixteen);
}

#[test]
fn dots_of_any_length_from_sixteen_clocks_draw_the_same() {
    agree(
        &[
            "raster",
            "mode0_a",
            "sprites_a",
            "math_b",
            "mode2_b",
            "mode7_b",
            "mode5_b",
            "pseudo_a",
        ],
        Dots::Ragged(0x5C77),
    );
}

/// Whole frames: 1.4 million clocks each.
#[test]
#[ignore = "eight frames of simulation; run with --ignored"]
fn whole_frames_follow_the_model() {
    agree(&FRAMES, Dots::Sixteen);
}

fn python() -> Option<&'static str> {
    if !root().join(MODEL).exists() {
        println!("skipping: {MODEL} is not in this copy of the crate");
        return None;
    }
    match Command::new("python3").arg("--version").output() {
        Ok(o) if o.status.success() => Some("python3"),
        _ => {
            println!("skipping: python3 is not installed");
            None
        }
    }
}

#[test]
fn the_committed_corpus_is_what_the_model_writes() {
    let Some(py) = python() else { return };
    let scratch =
        std::env::temp_dir().join(format!("reticle-ppu5c77-corpus-{}", std::process::id()));
    fs::create_dir_all(&scratch).expect("a scratch directory");
    let out = Command::new(py)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .arg(root().join(MODEL))
        .arg("corpus")
        .arg(&scratch)
        .output()
        .expect("run the model");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let names = |dir: &Path| {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
            .map(|e| {
                e.expect("an entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        names
    };
    let made = names(&scratch);
    assert_eq!(
        made,
        names(&corpus_dir()),
        "the model writes other files than testdata/ip/ppu5c77/ holds"
    );
    let stale: Vec<&String> = made
        .iter()
        .filter(|name| fs::read(scratch.join(name)).ok() != fs::read(corpus_dir().join(name)).ok())
        .collect();
    let _ = fs::remove_dir_all(&scratch);
    assert!(
        stale.is_empty(),
        "stale in testdata/ip/ppu5c77/ (run `python3 {MODEL} corpus testdata/ip/ppu5c77`): {stale:?}"
    );
    // Every script is run by some test above.
    for name in &made {
        let stem = name.rsplit_once('.').expect("an extension").0;
        assert!(
            REGISTERS.contains(&stem)
                || PICTURES.contains(&stem)
                || SPRITES.contains(&stem)
                || MATH.contains(&stem)
                || OFFSET.contains(&stem)
                || SEVEN.contains(&stem)
                || WIDE.contains(&stem)
                || FRAMES.contains(&stem)
                || stem == "raster",
            "{name} is in the corpus and no test runs it"
        );
    }
}

/// A one-line fault: text of the RTL that occurs once, what to put in its
/// place, and the scripts to look for it with, most likely first.
struct Fault {
    name: &'static str,
    find: &'static str,
    replace: &'static str,
    scripts: &'static [&'static str],
}

const FAULTS: &[Fault] = &[
    Fault {
        name: "the VRAM step of 32 is 64",
        find: "(vstep_q == 2'd1) ? 15'd32",
        replace: "(vstep_q == 2'd1) ? 15'd64",
        scripts: &["vram_port"],
    },
    Fault {
        name: "the nine-bit translation turns by two",
        find: "2'd2:    xlate = {a[14:9], a[5:0], a[8:6]};",
        replace: "2'd2:    xlate = {a[14:9], a[6:0], a[8:7]};",
        scripts: &["vram_port"],
    },
    Fault {
        name: "a VRAM read prefetches after the address steps",
        find: "                                vaddr_q <= xlate(vxlate_q, vmadd_q);\n                                vpf_q   <= 2'b01;",
        replace: "                                vaddr_q <= xlate(vxlate_q, vmadd_q + vstep);\n                                vpf_q   <= 2'b01;",
        scripts: &["vram_port"],
    },
    Fault {
        name: "VRAM is written on a drawn line",
        find: "                        if (!rendering) begin\n                            vaddr_q  <= xlate(vxlate_q, vmadd_q);",
        replace: "                        if (1'b1) begin\n                            vaddr_q  <= xlate(vxlate_q, vmadd_q);",
        scripts: &["vram_port"],
    },
    Fault {
        name: "an OAM low byte is stored when written",
        find: "wire oam_we_lo = wr_oam && !oamaddr_q[9] && oamaddr_q[0];",
        replace: "wire oam_we_lo = wr_oam && !oamaddr_q[9];",
        scripts: &["oam_cgram"],
    },
    Fault {
        name: "$2103 keeps the OAM address's low byte",
        find: "oamaddr_q   <= {b_din[0], oamrel_q[7:0], 1'b0};",
        replace: "oamaddr_q   <= {b_din[0], oamaddr_q[8:0]};",
        scripts: &["oam_cgram"],
    },
    Fault {
        name: "CGRAM's high byte reads a zero for its missing bit",
        find: "{ob2_q[7], cg_q[14:8]}",
        replace: "{1'b0, cg_q[14:8]}",
        scripts: &["oam_cgram", "status"],
    },
    Fault {
        name: "the multiplier is unsigned",
        find: "wire signed [23:0] mpy_b = {{16{m7bhi_q[7]}}, m7bhi_q};",
        replace: "wire signed [23:0] mpy_b = {16'd0, m7bhi_q};",
        scripts: &["status"],
    },
    Fault {
        name: "$210D does not load the mode 7 latch",
        find: "                        if (ofs_layer == 2'd0)\n                            m7old_q <= b_din;",
        replace: "",
        scripts: &["status"],
    },
    Fault {
        name: "$213F leaves the counter flip-flops alone",
        find: "                        oph_ff_q <= 1'b0;\n                        opv_ff_q <= 1'b0;",
        replace: "",
        scripts: &["status"],
    },
    Fault {
        name: "$2137 latches whatever wrio7 says",
        find: "                        if (wrio7) begin\n                            ophct_q   <= h_q;",
        replace: "                        if (1'b1) begin\n                            ophct_q   <= h_q;",
        scripts: &["status"],
    },
    Fault {
        name: "the horizontal blank begins a dot late",
        find: "if (h_n == 9'd274)",
        replace: "if (h_n == 9'd275)",
        scripts: &["raster"],
    },
    Fault {
        name: "pixels begin at dot 21",
        find: "wire [8:0] x_n = h_n - 9'd22;",
        replace: "wire [8:0] x_n = h_n - 9'd21;",
        scripts: &["raster"],
    },
    Fault {
        name: "brightness 15 is fifteen sixteenths",
        find: "product = {5'd0, c} * ({6'd0, n} + 10'd1);",
        replace: "product = {5'd0, c} * {6'd0, n};",
        scripts: &["raster"],
    },
    Fault {
        name: "a tile's horizontal flip is ignored in its row",
        find: "wire [2:0]  i_bit  = i_px ^ {3{!i_map[14]}};",
        replace: "wire [2:0]  i_bit  = ~i_px;",
        scripts: &["scroll_latch"],
    },
    Fault {
        name: "a 16 x 16 tile flips its halves separately",
        find: ": (o_big && (o_bit3 ^ o_map[14]));",
        replace: ": (o_big && o_bit3);",
        scripts: &["mode0_a"],
    },
    Fault {
        name: "a tall map's second screen is the third",
        find: ": o_sc[1]              ? {1'b0, o_ty[5]}",
        replace: ": o_sc[1]              ? {o_ty[5], 1'b0}",
        scripts: &["mode0_a", "mode0_b"],
    },
    Fault {
        name: "mode 0's BG2 uses BG1's palettes",
        find: "wire [7:0] n2 = four ? {3'b001, lp2_q[9:7], lp2_q[1:0]}",
        replace: "wire [7:0] n2 = four ? {3'b000, lp2_q[9:7], lp2_q[1:0]}",
        scripts: &["mode0_a"],
    },
    Fault {
        name: "BG2 in front of BG1 at equal priority",
        find: "            else if (on[0] && hi[0])           front_of = 3'd0;\n            else if (on[1] && hi[1])           front_of = 3'd1;",
        replace: "            else if (on[1] && hi[1])           front_of = 3'd1;\n            else if (on[0] && hi[0])           front_of = 3'd0;",
        scripts: &["mode0_a", "mode1_a"],
    },
    Fault {
        name: "mode 1 ignores BG3's priority bit of $2105",
        find: "wire       bg3_top  = one && bgmode_q[3];",
        replace: "wire       bg3_top  = 1'b0;",
        scripts: &["mode1_a", "mode1_b"],
    },
    Fault {
        name: "a sixteen-colour row's second plane pair is the first",
        find: ": (o_depth == 2'd1) ? {1'b0, o_char, out_pair[0], o_row}",
        replace: ": (o_depth == 2'd1) ? {1'b0, o_char, 1'b0, o_row}",
        scripts: &["mode1_a"],
    },
    Fault {
        name: "a horizontal scroll register takes its low bits from the latch",
        find: "{b_din[2:0], bgold_q[7:3], hofs_q[11 * ofs_layer + 8 +: 3]}",
        replace: "{b_din[2:0], bgold_q}",
        scripts: &["scroll_latch"],
    },
    Fault {
        name: "each scroll register has a latch of its own",
        find: "                        bgold_q <= b_din;\n",
        replace: "                        if (ofs_layer == 2'd0) bgold_q <= b_din;\n",
        scripts: &["scroll_latch"],
    },
    Fault {
        name: "a wide map has one screen",
        find: ": o_sc[0]              ? {1'b0, o_tx[5]}",
        replace: ": o_sc[0]              ? 2'b00",
        scripts: &["mode0_a", "mode0_b", "mode1_a"],
    },
    Fault {
        name: "a 16 x 16 tile's lower half is its upper",
        find: "wire       o_lower = o_big && (o_py[3] ^ o_map[15]);",
        replace: "wire       o_lower = 1'b0;",
        scripts: &["mode0_a"],
    },
    Fault {
        name: "a tile's vertical flip is ignored in its rows",
        find: "wire [2:0] o_row   = o_py[2:0] ^ {3{o_map[15]}};",
        replace: "wire [2:0] o_row   = o_py[2:0];",
        scripts: &["scroll_latch"],
    },
    Fault {
        name: "every layer's characters are at word 0",
        find: "wire [14:0] o_chr_addr = {o_nba, 12'd0} + o_chr_offset;",
        replace: "wire [14:0] o_chr_addr = o_chr_offset;",
        scripts: &["mode0_a", "mode1_a"],
    },
    Fault {
        name: "mode 1's BG3 takes sixteen-colour palettes",
        find: ": {3'b000, lp3_q[4:2], lp3_q[1:0]};",
        replace: ": {1'b0, lp3_q[4:2], 2'b00, lp3_q[1:0]};",
        scripts: &["mode1_a", "mode1_b"],
    },
    Fault {
        name: "forced blank shows the picture",
        find: "pix_rgb   <= tblack_q ? 15'd0",
        replace: "pix_rgb   <= 1'b0 ? 15'd0",
        scripts: &["raster"],
    },
    Fault {
        name: "the field flag turns over on every line",
        find: "                if (v_n == 9'd0)\n                    field_q <= !field_q;",
        replace: "                field_q <= !field_q;",
        scripts: &["raster"],
    },
    Fault {
        name: "the long dots are 322 and 327",
        find: "assign dot_long = ((h_q == 9'd323)",
        replace: "assign dot_long = ((h_q == 9'd322)",
        scripts: &["raster"],
    },
    Fault {
        name: "$2102 leaves the OAM address where it was",
        find: "                        oamaddr_q     <= {oamrel_q[8], b_din, 1'b0};\n",
        replace: "",
        scripts: &["oam_cgram"],
    },
    Fault {
        name: "a layer is drawn whatever $212C says",
        find: "wire [4:0] main_on = opaque & tm_q & ~(tmw_q & inside_q[4:0]);",
        replace: "wire [4:0] main_on = opaque & (tm_q | 5'b00010) & ~(tmw_q & inside_q[4:0]);",
        scripts: &["mode0_a", "mode1_a"],
    },
    Fault {
        name: "31 sprites to a line",
        find: "                    if (obj_count_q != 6'd32)\n                        obj_count_q <= obj_count_q + 6'd1;",
        replace: "                    if (obj_count_q != 6'd31)\n                        obj_count_q <= obj_count_q + 6'd1;",
        scripts: &["sprite_limits"],
    },
    Fault {
        name: "35 tiles to a line",
        find: "end else if (f_tiles_q == 6'd34) begin",
        replace: "end else if (f_tiles_q == 6'd35) begin",
        scripts: &["sprite_limits"],
    },
    Fault {
        name: "the time flag goes up when the tile is met, not with its line",
        find: "                        time_pend_q <= 1'b1;\n                        fs_q        <= F_IDLE;",
        replace: "                        time_over_q <= 1'b1;\n                        fs_q        <= F_IDLE;",
        scripts: &["sprite_limits"],
    },
    Fault {
        name: "a sprite's top row is on line Y",
        find: "wire [7:0] l_row   = v_q[7:0] - oam_lo_q[15:8];",
        replace: "wire [7:0] l_row   = v_q[7:0] + 8'd1 - oam_lo_q[15:8];",
        scripts: &["sprite_limits"],
    },
    Fault {
        name: "the first sprite is always sprite 0",
        find: "wire [6:0]  obj_first_n = oamrot_q ? oamaddr_q[8:2] : 7'd0;",
        replace: "wire [6:0]  obj_first_n = 7'd0;",
        scripts: &["sprites_a", "sprites_b", "sprites_c"],
    },
    Fault {
        name: "a sprite at x = -256 is off the line",
        find: "wire       l_gone  = l_x8 && (oam_lo_q[7:0] != 8'd0) && (l_right <= 9'd256);",
        replace: "wire       l_gone  = l_x8 && (l_right <= 9'd256);",
        scripts: &["sprites_a", "sprites_b", "sprites_c"],
    },
    Fault {
        name: "a sprite's horizontal flip leaves its tiles in place",
        find: "f_t_q[2:0] ^ (f_attr_q[6] ? (f_ntiles[2:0] - 3'd1) : 3'd0);",
        replace: "f_t_q[2:0];",
        scripts: &["sprites_b", "sprites_a"],
    },
    Fault {
        name: "a sprite's vertical flip turns each tile alone",
        find: "f_line ^ (f_attr_q[7] ? f_turn : 6'd0);",
        replace: "f_line ^ (f_attr_q[7] ? 6'd7 : 6'd0);",
        scripts: &["sprites_b", "sprites_a"],
    },
    Fault {
        name: "the second sprite table always follows the first",
        find: "wire [2:0] f_table  = {1'b0, obsel_q[4:3]} + 3'd1;",
        replace: "wire [2:0] f_table  = 3'd1;",
        scripts: &["sprites_b", "sprites_a"],
    },
    Fault {
        name: "a sprite's tile number carries from column into row",
        find: "wire [3:0] f_crow   = f_tile_q[7:4] + {1'b0, f_rr[5:3]};",
        replace: "wire [3:0] f_crow   = f_tile_q[7:4] + {1'b0, f_rr[5:3]} + {3'd0, f_ccol < f_tile_q[3:0]};",
        scripts: &["sprites_b", "sprites_a", "sprites_c"],
    },
    Fault {
        name: "size pair 6's small sprite is 16 x 16",
        find: "4'b110_0: obj_dims = {2'd1, 2'd2};",
        replace: "4'b110_0: obj_dims = {2'd1, 2'd1};",
        scripts: &["sprites_a", "sprites_b", "sprites_c"],
    },
    Fault {
        name: "sprite palettes start at colour 0",
        find: "wire [7:0] n5 = {1'b1, lpo_q[6:0]};",
        replace: "wire [7:0] n5 = {1'b0, lpo_q[6:0]};",
        scripts: &["sprites_b"],
    },
    Fault {
        name: "a sprite of priority 2 is behind BG1's low tiles",
        find: "            else if (on[4] && (spr == 2'd2))   front_of = L_OBJ;\n            else if (on[0])                    front_of = 3'd0;",
        replace: "            else if (on[0])                    front_of = 3'd0;\n            else if (on[4] && (spr == 2'd2))   front_of = L_OBJ;",
        scripts: &["sprites_b", "sprites_a"],
    },
    Fault {
        name: "the line buffer is never cleared",
        find: "wire       ob_clear = (st_q == 4'd14);",
        replace: "wire       ob_clear = 1'b0;",
        scripts: &["sprites_b"],
    },
    Fault {
        name: "a window's right edge is outside it",
        find: "wire in_w1 = (x_q >= wh_q[7:0])   && (x_q <= wh_q[15:8]);",
        replace: "wire in_w1 = (x_q >= wh_q[7:0])   && (x_q < wh_q[15:8]);",
        scripts: &["windows_a", "windows_b"],
    },
    Fault {
        name: "XNOR is XOR",
        find: "default: area = !(a ^ b);",
        replace: "default: area = (a ^ b);",
        scripts: &["windows_a", "windows_b"],
    },
    Fault {
        name: "window 2 is inverted by window 1's bit",
        find: "b = two ^ sel[2];",
        replace: "b = two ^ sel[0];",
        scripts: &["windows_a", "windows_b"],
    },
    Fault {
        name: "one window used alone is ignored",
        find: "            else if (sel[3])\n                area = b;",
        replace: "            else if (sel[3])\n                area = 1'b0;",
        scripts: &["windows_a", "windows_b"],
    },
    Fault {
        name: "the sub screen is masked by $212E",
        find: "wire [4:0] sub_on  = opaque_s & ts_q & ~(tsw_q & inside_q[4:0]);",
        replace: "wire [4:0] sub_on  = opaque_s & ts_q & ~(tmw_q & inside_q[4:0]);",
        scripts: &["math_a", "math_b"],
    },
    Fault {
        name: "the fixed colour behind an empty sub screen is halved",
        find: "wire m_halve   = cgadsub_q[6] && !m_black && !m_empty;",
        replace: "wire m_halve   = cgadsub_q[6] && !m_black;",
        scripts: &["math_a", "math_b"],
    },
    Fault {
        name: "a pixel clipped to black is still halved",
        find: "wire m_halve   = cgadsub_q[6] && !m_black && !m_empty;",
        replace: "wire m_halve   = cgadsub_q[6] && !m_empty;",
        scripts: &["math_a", "math_b"],
    },
    Fault {
        name: "sprites of palettes 0-3 take part in colour math",
        find: "(cgadsub_q[4] && lpo_q[6])",
        replace: "(cgadsub_q[4])",
        scripts: &["math_a", "math_b"],
    },
    Fault {
        name: "subtraction wraps below zero",
        find: "blend = diff[5] ? 5'd0 : half",
        replace: "blend = 1'b0 ? 5'd0 : half",
        scripts: &["math_a", "math_b"],
    },
    Fault {
        name: "addition wraps above 31",
        find: "sum[5] ? 5'd31 : sum[4:0];",
        replace: "sum[4:0];",
        scripts: &["math_a", "math_b"],
    },
    Fault {
        name: "$2132 sets green whatever its bit 6",
        find: "if (b_din[6]) fixed_q[9:5]   <= b_din[4:0];",
        replace: "fixed_q[9:5]   <= b_din[4:0];",
        scripts: &["math_a", "math_b"],
    },
    Fault {
        name: "math is prevented where the clip field says",
        find: "wire m_prevent = region(cgw_q[2:1], inside_q[5]);",
        replace: "wire m_prevent = region(cgw_q[4:3], inside_q[5]);",
        scripts: &["math_a", "math_b"],
    },
    Fault {
        name: "inside and outside the colour window are exchanged",
        find: "2'd1:    region = !within;\n                2'd2:    region = within;",
        replace: "2'd1:    region = within;\n                2'd2:    region = !within;",
        scripts: &["math_a", "math_b"],
    },
    Fault {
        name: "the sub screen is added whatever $2130 bit 1 says",
        find: "wire m_fixed   = !cgw_q[0] || (front_sub == L_BACK);",
        replace: "wire m_fixed   = (front_sub == L_BACK);",
        scripts: &["math_a", "math_b"],
    },
    Fault {
        name: "the backdrop takes math by BG1's bit",
        find: "                                           : cgadsub_q[front_main];",
        replace: "                                           : cgadsub_q[front_main == L_BACK ? 3'd0 : front_main];",
        scripts: &["math_a", "math_b"],
    },
    Fault {
        name: "offset per tile reaches the first tile across",
        find: "wire        i_takes = (i_sum[8:3] != 6'd0) && (in_layer[0] ? vq_hi[6] : vq_hi[5]);",
        replace: "wire        i_takes = (in_layer[0] ? vq_hi[6] : vq_hi[5]);",
        scripts: &["mode2_a", "mode4_a"],
    },
    Fault {
        name: "BG1 and BG2 take each other's offset bit",
        find: "(i_sum[8:3] != 6'd0) && (in_layer[0] ? vq_hi[6] : vq_hi[5]);",
        replace: "(i_sum[8:3] != 6'd0) && (in_layer[0] ? vq_hi[5] : vq_hi[6]);",
        scripts: &["mode2_a", "mode4_a"],
    },
    Fault {
        name: "tile n takes BG3's n-th entry",
        find: "wire [5:0]  o_before = o_sum[8:3] - 6'd1;",
        replace: "wire [5:0]  o_before = o_sum[8:3];",
        scripts: &["mode2_a", "mode4_a"],
    },
    Fault {
        name: "both layers take the entry BG1's scroll picks",
        find: "wire [8:0]  o_sum   = {1'b0, x_q} + {6'd0, o_hofs_q[2:0]};  // [8:3]: the tile across",
        replace: "wire [8:0]  o_sum   = {1'b0, x_q} + {6'd0, (o_opt ? hofs_q[2:0] : o_hofs_q[2:0])};",
        scripts: &["mode2_a", "mode2_b"],
    },
    Fault {
        name: "the vertical offset is read from BG3's first row",
        find: "wire [9:0]  opt_py   = vofs_q[29:20] + ((out_kind == K_OPTV) ? 10'd8 : 10'd0);",
        replace: "wire [9:0]  opt_py   = vofs_q[29:20];",
        scripts: &["mode2_a", "mode2_b"],
    },
    Fault {
        name: "a horizontal offset is added to the scroll, not put in its place",
        find: "wire [6:0]  o_coarse = (o_uses && o_oh[7]) ? o_oh[6:0] : o_hofs_q[9:3];",
        replace: "wire [6:0]  o_coarse = (o_uses && o_oh[7]) ? (o_oh[6:0] + o_hofs_q[9:3]) : o_hofs_q[9:3];",
        scripts: &["mode2_a", "mode4_a"],
    },
    Fault {
        name: "a vertical offset is ignored",
        find: "wire [9:0]  o_down   = (o_uses && o_ov[10]) ? o_ov[9:0] : o_vofs_q;",
        replace: "wire [9:0]  o_down   = o_vofs_q;",
        scripts: &["mode2_a", "mode4_a"],
    },
    Fault {
        name: "mode 4's one entry is a horizontal offset whatever its top bit",
        find: "opth_q[8 * in_layer[0] +: 8]   <= {i_takes && !vq_hi[7], vq_word[9:3]};",
        replace: "opth_q[8 * in_layer[0] +: 8]   <= {i_takes, vq_word[9:3]};",
        scripts: &["mode4_a", "mode4_b"],
    },
    Fault {
        name: "a 256-colour row's last plane pair is its third",
        find: "wire [14:0] o_chr_offset = (o_depth == 2'd3) ? {o_char, out_pair, o_row}",
        replace: "wire [14:0] o_chr_offset = (o_depth == 2'd3) ? {o_char, out_pair[1], 1'b0, o_row}",
        scripts: &["mode3_a", "mode4_a"],
    },
    Fault {
        name: "256 colours take the tile's palette",
        find: "                  : wide1 ? lp1_q[7:0]\n",
        replace: "                  : wide1 ? (lp1_q[7:0] + {1'b0, lp1_q[10:8], 4'd0})\n",
        scripts: &["mode3_a", "mode4_a"],
    },
    Fault {
        name: "mode 4's BG2 has sixteen-colour palettes",
        find: ": few2  ? {3'b000, lp2_q[9:7], lp2_q[1:0]}",
        replace: ": few2  ? {1'b0, lp2_q[9:7], 2'b00, lp2_q[1:0]}",
        scripts: &["mode4_a", "mode4_b"],
    },
    Fault {
        name: "modes 2 to 4 order their layers as mode 1 does",
        find: "wire [1:0] order    = seven ? 2'd2 : (four || one) ? 2'd0 : 2'd1;",
        replace: "wire [1:0] order    = seven ? 2'd2 : 2'd0;",
        scripts: &["mode2_b", "mode3_b", "mode2_a"],
    },
    Fault {
        name: "direct colour takes no bits from the tile's palette",
        find: "wire [14:0] direct   = {lp1_q[7:6], lp1_q[10], 2'b00,",
        replace: "wire [14:0] direct   = {lp1_q[7:6], 1'b0, 2'b00,",
        scripts: &["mode3_a", "mode4_a"],
    },
    Fault {
        name: "direct colour's red and green are exchanged",
        find: "                            lp1_q[5:3], lp1_q[9], 1'b0,\n                            lp1_q[2:0], lp1_q[8], 1'b0};",
        replace: "                            lp1_q[2:0], lp1_q[9], 1'b0,\n                            lp1_q[5:3], lp1_q[8], 1'b0};",
        scripts: &["mode3_a", "mode4_a"],
    },
    Fault {
        name: "direct colour reaches the sixteen-colour layer",
        find: "dmain_q    <= m_direct && (front_main == 3'd0);",
        replace: "dmain_q    <= m_direct && (front_main[2:1] == 2'd0);",
        scripts: &["mode3_a", "mode3_b"],
    },
    Fault {
        name: "the sub screen is never a direct colour",
        find: "dsub_q     <= m_direct && (front_sub == 3'd0);",
        replace: "dsub_q     <= 1'b0;",
        scripts: &["mode3_b", "mode7_b"],
    },
    Fault {
        name: "mode 7's products keep their low six bits",
        find: "wire [27:0] m7_cut = (st_q == 4'd5) ? 28'hFFFFFFF : 28'hFFFFFC0;",
        replace: "wire [27:0] m7_cut = 28'hFFFFFFF;",
        scripts: &["mode7_a", "mode7_b"],
    },
    Fault {
        name: "mode 7 takes the whole of HOFS - CX, unclipped",
        find: "wire [10:0] m7_ch = {m7_dh[13], m7_dh[9:0]};",
        replace: "wire [10:0] m7_ch = m7_dh[10:0];",
        scripts: &["mode7_a", "mode7_b"],
    },
    Fault {
        name: "mode 7's centre is not added back",
        find: "m7ay_q  <= {{7{m7y_q[12]}}, m7y_q, 8'd0};",
        replace: "m7ay_q  <= 28'd0;",
        scripts: &["mode7_a", "mode7_b"],
    },
    Fault {
        name: "mode 7's D is its C",
        find: "                        m7opy_q <= m7d_q;",
        replace: "                        m7opy_q <= m7c_q;",
        scripts: &["mode7_a", "mode7_b"],
    },
    Fault {
        name: "mode 7 does not flip across",
        find: "wire [7:0]  m7_sx = x_q ^ {8{m7sel_q[0]}};",
        replace: "wire [7:0]  m7_sx = x_q;",
        scripts: &["mode7_a", "mode7_b"],
    },
    Fault {
        name: "mode 7 does not flip down",
        find: "wire [7:0]  m7_sy = m7_line[7:0] ^ {8{m7sel_q[1]}};",
        replace: "wire [7:0]  m7_sy = m7_line[7:0];",
        scripts: &["mode7_a", "mode7_b"],
    },
    Fault {
        name: "mode 7 always wraps at the map's edge",
        find: "wire        m7_off = (m7ax_q[27:18] != 10'd0) || (m7ay_q[27:18] != 10'd0);",
        replace: "wire        m7_off = 1'b0;",
        scripts: &["mode7_a", "mode7_b"],
    },
    Fault {
        name: "outside mode 7's map is tile 0 when it should be nothing",
        find: "K_M7CHR: col1_q   <= (m7_off && (m7sel_q[3:2] == 2'd2)) ? 8'd0 : vq_hi;",
        replace: "K_M7CHR: col1_q   <= vq_hi;",
        scripts: &["mode7_a", "mode7_b"],
    },
    Fault {
        name: "outside mode 7's map is the map when it should be tile 0",
        find: "K_M7MAP: m7tile_q <= (m7_off && (m7sel_q[3:2] == 2'd3)) ? 8'd0 : vq_lo;",
        replace: "K_M7MAP: m7tile_q <= vq_lo;",
        scripts: &["mode7_a", "mode7_b"],
    },
    Fault {
        name: "mode 7's BG2 is there without EXTBG",
        find: "wire has2  = (mode != 3'd6) && (!seven || extbg_q);",
        replace: "wire has2  = (mode != 3'd6);",
        scripts: &["mode7_a", "mode7_b"],
    },
    Fault {
        name: "mode 7's BG2 keeps the byte's top bit in its colour",
        find: ": seven ? {1'b0, lp2_q[6:0]}",
        replace: ": seven ? {lp2_q[10], lp2_q[6:0]}",
        scripts: &["mode7_a", "mode7_b"],
    },
    Fault {
        name: "mode 7's low BG2 pixels are in front of BG1",
        find: "                         : on[0]                    ? 3'd0\n                         : on[4]                    ? L_OBJ\n                         : on[1]                    ? 3'd1\n                         :                            L_BACK;\n            else if (top3",
        replace: "                         : on[1]                    ? 3'd1\n                         : on[0]                    ? 3'd0\n                         : on[4]                    ? L_OBJ\n                         :                            L_BACK;\n            else if (top3",
        scripts: &["mode7_a", "mode7_b"],
    },
    Fault {
        name: "$210D does not reach mode 7's scroll",
        find: "                        if (b_addr == 6'h0D)\n                            m7hofs_q <= {b_din[4:0], m7old_q};\n",
        replace: "",
        scripts: &["mode7_a", "mode7_b"],
    },
    Fault {
        name: "mosaic blocks are one dot too wide",
        find: "mosx_q  <= ((x_n[7:0] == 8'd0) || (mosx_q == mosaic_q[7:4])) ? 4'd0",
        replace: "mosx_q  <= ((x_n[7:0] == 8'd0) || (mosx_q == mosaic_q[7:4] + 4'd1)) ? 4'd0",
        scripts: &["mosaic_a", "mosaic_b"],
    },
    Fault {
        name: "a new mosaic size cuts the block of lines short",
        find: "if ((v_n == 9'd1) || (mosv_q == mossz_q)) begin",
        replace: "if ((v_n == 9'd1) || (mosv_q >= mosaic_q[7:4])) begin",
        scripts: &["mosaic_a", "mosaic_b"],
    },
    Fault {
        name: "mosaic repeats dots but not lines",
        find: "wire [8:0]  o_line  = v_q - {5'd0, mosaic_q[out_layer] ? mosv_q : 4'd0};",
        replace: "wire [8:0]  o_line  = v_q;",
        scripts: &["mosaic_a", "mosaic_b"],
    },
    Fault {
        name: "BG2's mosaic follows BG1's bit",
        find: "lp2_q    <= (mosaic_q[1] && mos_keep) ? lp2_q : fresh2;",
        replace: "lp2_q    <= (mosaic_q[0] && mos_keep) ? lp2_q : fresh2;",
        scripts: &["mosaic_a", "mosaic_b", "mode7_b"],
    },
    Fault {
        name: "mode 7 has no mosaic down the screen",
        find: "wire [8:0]  m7_line = v_q - {5'd0, mosaic_q[0] ? mosv_q : 4'd0};",
        replace: "wire [8:0]  m7_line = v_q;",
        scripts: &["mode7_b"],
    },
    Fault {
        name: "sprites are caught in the mosaic",
        find: "                lpo_q    <= obj_q;",
        replace: "                lpo_q    <= (mosaic_q[0] && mos_keep) ? lpo_q : obj_q;",
        scripts: &["mosaic_b", "mode4_b"],
    },
    Fault {
        name: "modes 5 and 6 count a 16 x 16 tile as sixteen dots across",
        find: "wire [5:0] o_tx = (o_big && !hi56) ? o_px[9:4] : o_px[8:3];",
        replace: "wire [5:0] o_tx = o_big ? o_px[9:4] : o_px[8:3];",
        scripts: &["mode5_a", "mode6_a"],
    },
    Fault {
        name: "the main screen shows a dot's left half",
        find: "wire [2:0]  i_main  = hi56 ? i_right : i_bit;",
        replace: "wire [2:0]  i_main  = hi56 ? i_left : i_bit;",
        scripts: &["mode5_a", "mode6_a"],
    },
    Fault {
        name: "the sub screen shows a dot's right half",
        find: "col1s_q[{in_pair[0], 1'b0} +: 2] <= i_two_s;",
        replace: "col1s_q[{in_pair[0], 1'b0} +: 2] <= i_two;",
        scripts: &["mode5_a", "mode6_a"],
    },
    Fault {
        name: "a flipped tile's half-dots stay in their order",
        find: "wire [2:0]  i_left  = {i_pair, !i_map[14]};",
        replace: "wire [2:0]  i_left  = {i_pair, 1'b1};",
        scripts: &["mode5_a", "mode6_a"],
    },
    Fault {
        name: "a flipped wide tile keeps its two characters in place",
        find: "wire       o_right = hi56 ? (o_sum[2] ^ o_map[14])",
        replace: "wire       o_right = hi56 ? o_sum[2]",
        scripts: &["mode5_a", "mode6_a"],
    },
    Fault {
        name: "interlace shows the same half-lines in both fields",
        find: "{o_line, field_q && !mosaic_q[out_layer]}",
        replace: "{o_line, 1'b0}",
        scripts: &["mode5_b", "mode6_b"],
    },
    Fault {
        name: "interlace doubles the lines of every mode",
        find: "wire [9:0]  o_line2 = (hi56 && interlace_q) ?",
        replace: "wire [9:0]  o_line2 = interlace_q ?",
        scripts: &["sprites_c"],
    },
    Fault {
        name: "a mosaic block under interlace begins on the field's half-line",
        find: "{o_line, field_q && !mosaic_q[out_layer]}",
        replace: "{o_line, field_q}",
        scripts: &["mode5_b"],
    },
    Fault {
        name: "mosaic at 512 dots leaves the main screen its own half-dot",
        find: "wire [7:0]  m1 = (hi56 && mosaic_q[0]) ? {4'd0, col1s_q} : c1;",
        replace: "wire [7:0]  m1 = c1;",
        scripts: &["mode5_b"],
    },
    Fault {
        name: "the sub screen of mode 5 is drawn from the main screen's half-dots",
        find: "wire [39:0] numbers_s = !hi56 ? numbers",
        replace: "wire [39:0] numbers_s = 1'b1 ? numbers",
        scripts: &["mode5_a", "mode6_a"],
    },
    Fault {
        name: "the sub screen of mode 5 is opaque where the main screen is",
        find: "wire [4:0] opaque_s = !hi56 ? opaque",
        replace: "wire [4:0] opaque_s = 1'b1 ? opaque",
        scripts: &["mode5_a", "mode5_b", "mode6_a"],
    },
    Fault {
        name: "$2133 bit 3 does nothing",
        find: "thires_q   <= hi56 || pseudo_q;",
        replace: "thires_q   <= hi56;",
        scripts: &["pseudo_a"],
    },
    Fault {
        name: "the main screen's pixel comes out before the sub screen's",
        find: "pix_x     <= !thires_q ? {1'b0, tx_q} : {tx_q, tl_q[0]};",
        replace: "pix_x     <= !thires_q ? {1'b0, tx_q} : {tx_q, !tl_q[0]};",
        scripts: &["mode5_a"],
    },
    Fault {
        name: "a sub screen dot is not clipped with the main dot on its left",
        find: "wire [14:0] s_base  = (pclip_q && !s_first) ? 15'd0 : s_raw;",
        replace: "wire [14:0] s_base  = s_raw;",
        scripts: &["pseudo_a", "mode5_b", "pseudo_b"],
    },
    Fault {
        name: "a sub screen dot takes no colour math",
        find: "wire [14:0] s_mixed = (!pmath_q || s_first) ? s_base",
        replace: "wire [14:0] s_mixed = 1'b1 ? s_base",
        scripts: &["pseudo_a", "mode5_b"],
    },
    Fault {
        name: "a line's first sub screen dot takes the math of the line before's last",
        find: "wire        s_first = (tx_q == 8'd0);",
        replace: "wire        s_first = 1'b0;",
        scripts: &["pseudo_a", "mode5_b", "pseudo_b", "mode6_b"],
    },
    Fault {
        name: "a sub screen dot always takes the fixed colour",
        find: "wire [14:0] s_other = pfixed_q ? tfixed_q : pmainc_q;",
        replace: "wire [14:0] s_other = tfixed_q;",
        scripts: &["pseudo_a", "mode5_b", "pseudo_b"],
    },
    Fault {
        name: "a sub screen dot is halved by its own dot's rule",
        find: "blend(s_base[14:10], s_other[14:10], tsub_q, phalve_q)",
        replace: "blend(s_base[14:10], s_other[14:10], tsub_q, halve_q)",
        scripts: &["pseudo_a", "mode5_b", "pseudo_b", "mode6_b"],
    },
    Fault {
        name: "a sub screen dot goes by the main dot over it, not the one on its left",
        find: "            if (tl_q == 3'd4) begin\n                pmath_q  <= math_q;",
        replace: "            if (tl_q == 3'd2) begin\n                pmath_q  <= math_q;",
        scripts: &["pseudo_a", "mode5_b", "pseudo_b"],
    },
    Fault {
        name: "$2133 bit 1 leaves sprites their full height",
        find: "{1'b0, l_dims[1:0]} + (objil_q ? 3'd2 : 3'd3);",
        replace: "{1'b0, l_dims[1:0]} + 3'd3;",
        scripts: &["sprites_c"],
    },
    Fault {
        name: "half-height sprites show the same rows in both fields",
        find: "wire [5:0] f_line   = objil_q ? {f_row[4:0], field_q} : f_row[5:0];",
        replace: "wire [5:0] f_line   = objil_q ? {f_row[4:0], 1'b0} : f_row[5:0];",
        scripts: &["sprites_c", "mode5_b"],
    },
    Fault {
        name: "mode 6 has no offset per tile",
        find: "|| (mode == 3'd4) || (mode == 3'd6)) && !out_layer[1];",
        replace: "|| (mode == 3'd4)) && !out_layer[1];",
        scripts: &["mode6_a"],
    },
    Fault {
        name: "mode 5's BG2 is read as sixteen colours",
        find: "|| (mode == 3'd4) || (mode == 3'd5)) ? 2'd0 : 2'd1;",
        replace: "|| (mode == 3'd4)) ? 2'd0 : 2'd1;",
        scripts: &["mode5_a"],
    },
    Fault {
        name: "the interlace pin is stuck low",
        find: "assign interlace = interlace_q;",
        replace: "assign interlace = 1'b0;",
        scripts: &["raster"],
    },
];

#[test]
fn planted_faults_are_caught() {
    let Some(text) = source() else { return };
    // Four at a time: a fault is a design of its own and a run of its own.
    let next = AtomicUsize::new(0);
    let missed = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                while let Some(fault) = FAULTS.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let count = text.matches(fault.find).count();
                    if count != 1 {
                        missed.lock().expect("the list").push(format!(
                            "{}: the text to replace occurs {count} times",
                            fault.name
                        ));
                        continue;
                    }
                    let planted = text.replace(fault.find, fault.replace);
                    let caught = fault
                        .scripts
                        .iter()
                        .find(|name| mismatch(&planted, name, Dots::Sixteen).is_some());
                    match caught {
                        Some(by) => println!("{}: caught by {by}", fault.name),
                        None => missed.lock().expect("the list").push(format!(
                            "{}: {:?} did not notice",
                            fault.name, fault.scripts
                        )),
                    }
                }
            });
        }
    });
    let missed = missed.into_inner().expect("the list");
    assert!(
        missed.is_empty(),
        "faults the corpus does not catch:\n{}",
        missed.join("\n")
    );
}

// ---------------------------------------------------------------------------
// Save-state round trip.
//
// With `SS_ENABLE` set, the block exposes `ss_o`/`ss_i`/`ss_we`/`ss_en` for its
// scalar flip-flops and an addressed `ss_*` port for each of its five block
// RAMs. This test drives the block into a rich mid-flight state, streams every
// memory out and checks the stream against what was written (the read path),
// then saves the scalar vector, runs a stretch of free dots tracing `ss_o`,
// restores the vector and streams every memory back in, and replays the same
// dots: the `ss_o` trace must retrace itself exactly.
//
// What this proves: that every scalar bit named in `ss_o`/`ss_i` is both
// captured and reloaded and that the two lists pack identically (a dropped or
// mis-packed bit diverges on the first compared clock, because the restored
// state would already differ from the save); that each memory's save read port
// returns the stored word (the read-path assertions); and that the memory
// restore paths reconstruct the arrays that actually evolve during a free run
// — the sprite line buffer and the candidate list are written every rendered
// line, so a broken `ss_objbuf`/`ss_objlist` restore shows as a divergence
// through `obj_q`/`lpo_q`/`list_q`. The free continuation does no register
// writes, so the raster, the fetch and colour-math pipelines, the mode-7
// products and the sprite reader all keep evolving and one wrong bit diverges
// within a few clocks.
//
// What it does NOT prove: VRAM, CGRAM and OAM do not change during a
// write-free run, so a *symmetric* addressing fault in their out-and-in stream
// (same permutation both ways) would round-trip identical contents; the
// read-path assertions below pin the out direction against known writes, which
// is the outside check for that. A true flip-flop left out of `ss_o` entirely
// is caught only if it feeds one that is in it; the inventory was built from a
// grep of every `reg` and every memory array to be exhaustive for that reason.
// Static configuration registers written once and never read back differently
// (for instance the window-logic and map-base registers) are restored and
// held, but a free run does not exercise a divergence in them.

/// Elaborate `ppu5c77` with the save-state ports wired up.
fn design_ss(text: &str) -> Design {
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let id = map.add(SOURCE.to_owned(), text).expect("the source fits");
    let parsed = parse_source(
        &mut map,
        id,
        Dialect::Verilog2005,
        &mut NoIncludes,
        &mut diags,
    );
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    let options = ElabOptions::new(Dialect::Verilog2005)
        .with_top("ppu5c77")
        .with_param("PAL", "0")
        .with_param("SS_ENABLE", "1");
    let design = elaborate(&[&parsed], &options, &mut diags);
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    design.expect("ppu5c77 elaborates with SS_ENABLE")
}

/// The block on a bench that can drive the bus, step dots, and work the
/// save-state ports.
struct Ss<'d> {
    sim: CompiledSim<'d>,
    dot_en: NetHandle,
    b_addr: NetHandle,
    b_din: NetHandle,
    b_wr: NetHandle,
    h: NetHandle,
    v: NetHandle,
    ss_o: NetHandle,
    ss_i: NetHandle,
    ss_we: NetHandle,
    ss_en: NetHandle,
    vram_addr: NetHandle,
    vram_we: NetHandle,
    vram_wdata: NetHandle,
    vram_rdata: NetHandle,
    cgram_addr: NetHandle,
    cgram_we: NetHandle,
    cgram_wdata: NetHandle,
    cgram_rdata: NetHandle,
    oam_addr: NetHandle,
    oam_we: NetHandle,
    oam_wdata: NetHandle,
    oam_rdata: NetHandle,
    objbuf_addr: NetHandle,
    objbuf_we: NetHandle,
    objbuf_wdata: NetHandle,
    objbuf_rdata: NetHandle,
    objlist_addr: NetHandle,
    objlist_we: NetHandle,
    objlist_wdata: NetHandle,
    objlist_rdata: NetHandle,
}

impl<'d> Ss<'d> {
    fn boot(design: &'d Design) -> Ss<'d> {
        let sim = CompiledSim::new(
            design,
            CompileOptions {
                zero_init: true,
                ..CompileOptions::default()
            },
        )
        .unwrap_or_else(|problems| {
            let why: Vec<String> = problems
                .iter()
                .map(|i| format!("{}: {}", i.object, i.reason))
                .collect();
            panic!(
                "ppu5c77 (SS_ENABLE) is not eligible for the compiled simulator:\n  {}",
                why.join("\n  ")
            )
        });
        let net = |name: &str| {
            sim.net(&format!("ppu5c77.{name}"))
                .unwrap_or_else(|| panic!("no net `{name}`"))
        };
        let rst_n = net("rst_n");
        let (dot_en, b_rd, wrio7) = (net("dot_en"), net("b_rd"), net("wrio7"));
        let mut ss = Ss {
            dot_en,
            b_addr: net("b_addr"),
            b_din: net("b_din"),
            b_wr: net("b_wr"),
            h: net("h"),
            v: net("v"),
            ss_o: net("ss_o"),
            ss_i: net("ss_i"),
            ss_we: net("ss_we"),
            ss_en: net("ss_en"),
            vram_addr: net("ss_vram_addr"),
            vram_we: net("ss_vram_we"),
            vram_wdata: net("ss_vram_wdata"),
            vram_rdata: net("ss_vram_rdata"),
            cgram_addr: net("ss_cgram_addr"),
            cgram_we: net("ss_cgram_we"),
            cgram_wdata: net("ss_cgram_wdata"),
            cgram_rdata: net("ss_cgram_rdata"),
            oam_addr: net("ss_oam_addr"),
            oam_we: net("ss_oam_we"),
            oam_wdata: net("ss_oam_wdata"),
            oam_rdata: net("ss_oam_rdata"),
            objbuf_addr: net("ss_objbuf_addr"),
            objbuf_we: net("ss_objbuf_we"),
            objbuf_wdata: net("ss_objbuf_wdata"),
            objbuf_rdata: net("ss_objbuf_rdata"),
            objlist_addr: net("ss_objlist_addr"),
            objlist_we: net("ss_objlist_we"),
            objlist_wdata: net("ss_objlist_wdata"),
            objlist_rdata: net("ss_objlist_rdata"),
            sim,
        };
        for (net, width, value) in [
            (ss.dot_en, 1, 0),
            (ss.b_addr, 6, 0),
            (ss.b_din, 8, 0),
            (ss.b_wr, 1, 0),
            (b_rd, 1, 0),
            (wrio7, 1, 1),
            (ss.ss_we, 1, 0),
            (ss.ss_en, 1, 0),
            (ss.vram_we, 1, 0),
            (ss.cgram_we, 1, 0),
            (ss.oam_we, 1, 0),
            (ss.objbuf_we, 1, 0),
            (ss.objlist_we, 1, 0),
            (rst_n, 1, 0),
        ] {
            ss.sim.set(net, bits(value, width));
        }
        ss.sim.step();
        ss.sim.step();
        ss.sim.set(rst_n, bits(1, 1));
        ss
    }

    fn get(&mut self, net: NetHandle) -> u64 {
        self.sim.get(net).to_u64().expect("two-state")
    }

    fn ss(&mut self) -> Logic {
        self.sim.get(self.ss_o)
    }

    /// A bus write: a one-clock strobe and the three clocks the port asks
    /// for after it, as `Bench::strobe` does.
    fn write(&mut self, addr: u64, data: u64) {
        self.sim.set(self.b_addr, bits(addr, 6));
        self.sim.set(self.b_din, bits(data, 8));
        self.sim.set(self.b_wr, bits(1, 1));
        self.sim.step();
        self.sim.set(self.b_wr, bits(0, 1));
        for _ in 0..3 {
            self.sim.step();
        }
    }

    /// One free dot: `dot_en` for one clock, then fifteen idle clocks.
    fn dot(&mut self) {
        self.sim.set(self.dot_en, bits(1, 1));
        self.sim.step();
        self.sim.set(self.dot_en, bits(0, 1));
        for _ in 0..15 {
            self.sim.step();
        }
    }

    /// Steps free dots until the counters read `(v, h)`.
    fn run_to(&mut self, v: u64, h: u64) {
        let mut limit = 2 * 313 * 341;
        while (self.get(self.v), self.get(self.h)) != (v, h) {
            self.dot();
            limit -= 1;
            assert!(limit != 0, "the counters never reached {v}, {h}");
        }
    }

    /// Runs `dots` free dots, collecting `ss_o` after every clock.
    fn trace_free(&mut self, dots: u64) -> Vec<Logic> {
        let mut trace = Vec::with_capacity(usize::try_from(dots * 16).expect("fits"));
        for _ in 0..dots {
            self.sim.set(self.dot_en, bits(1, 1));
            self.sim.step();
            trace.push(self.ss());
            self.sim.set(self.dot_en, bits(0, 1));
            for _ in 0..15 {
                self.sim.step();
                trace.push(self.ss());
            }
        }
        trace
    }

    /// Streams a memory out through its read port: set the address, step,
    /// and the word is at `rdata`. Non-destructive — `ss_en` freezes the
    /// datapath and holds the functional read registers.
    fn mem_out(&mut self, addr: NetHandle, aw: u32, rdata: NetHandle, n: u64) -> Vec<u64> {
        self.sim.set(self.ss_en, bits(1, 1));
        let mut out = Vec::with_capacity(usize::try_from(n).expect("fits"));
        for a in 0..n {
            self.sim.set(addr, bits(a, aw));
            self.sim.step();
            out.push(self.get(rdata));
        }
        self.sim.set(self.ss_en, bits(0, 1));
        out
    }

    /// Streams a memory back in through its write port.
    fn mem_in(
        &mut self,
        addr: NetHandle,
        aw: u32,
        we: NetHandle,
        wdata: NetHandle,
        dw: u32,
        data: &[u64],
    ) {
        self.sim.set(self.ss_en, bits(1, 1));
        self.sim.set(we, bits(1, 1));
        for (a, &d) in data.iter().enumerate() {
            self.sim.set(addr, bits(a as u64, aw));
            self.sim.set(wdata, bits(d, dw));
            self.sim.step();
        }
        self.sim.set(we, bits(0, 1));
        self.sim.set(self.ss_en, bits(0, 1));
    }

    /// OAM is two arrays behind one port: `ss_oam_addr` bit 8 picks the
    /// 32-byte high table. Returns `(low words, high bytes)`.
    fn oam_out(&mut self) -> (Vec<u64>, Vec<u64>) {
        self.sim.set(self.ss_en, bits(1, 1));
        let mut lo = Vec::with_capacity(256);
        for a in 0..256u64 {
            self.sim.set(self.oam_addr, bits(a, 9));
            self.sim.step();
            lo.push(self.get(self.oam_rdata));
        }
        let mut hi = Vec::with_capacity(32);
        for a in 0..32u64 {
            self.sim.set(self.oam_addr, bits(0x100 | a, 9));
            self.sim.step();
            hi.push(self.get(self.oam_rdata) & 0xFF);
        }
        self.sim.set(self.ss_en, bits(0, 1));
        (lo, hi)
    }

    fn oam_in(&mut self, lo: &[u64], hi: &[u64]) {
        self.sim.set(self.ss_en, bits(1, 1));
        self.sim.set(self.oam_we, bits(1, 1));
        for (a, &d) in lo.iter().enumerate() {
            self.sim.set(self.oam_addr, bits(a as u64, 9));
            self.sim.set(self.oam_wdata, bits(d, 16));
            self.sim.step();
        }
        for (a, &d) in hi.iter().enumerate() {
            self.sim.set(self.oam_addr, bits(0x100 | a as u64, 9));
            self.sim.set(self.oam_wdata, bits(d, 16));
            self.sim.step();
        }
        self.sim.set(self.oam_we, bits(0, 1));
        self.sim.set(self.ss_en, bits(0, 1));
    }

    /// Restores the scalar vector: `ss_en` paused, `ss_we` for one clock.
    fn restore_scalars(&mut self, snap: &Logic) {
        self.sim.set(self.ss_i, snap.clone());
        self.sim.set(self.ss_en, bits(1, 1));
        self.sim.set(self.ss_we, bits(1, 1));
        self.sim.step();
        self.sim.set(self.ss_we, bits(0, 1));
        self.sim.set(self.ss_en, bits(0, 1));
    }
}

const VRAM_WORDS: u64 = 32768;

#[test]
fn a_saved_state_restores_and_the_block_retraces_itself() {
    let Some(text) = source() else { return };
    let design = design_ss(&text);
    let mut p = Ss::boot(&design);

    // -- Drive a rich mid-flight state. The reset leaves the block in
    //    forced blank, so VRAM is writable; load it, CGRAM and OAM, then
    //    set up a scene, lift the blank and run into an active line.

    // VRAM: fill the low 256 words with a varied, mostly-opaque pattern so
    // the sprite and background fetches land on real data and so a sprite's
    // pixels differ from row to row — the sprite line buffer then carries
    // line-specific content, which is what makes its save/restore
    // observable. Then sixteen known words at $0100 for the read-path check.
    p.write(0x00, 0x8F); // forced blank, full brightness
    p.write(0x15, 0x80); // VRAM step 1, increment on the high byte
    p.write(0x16, 0x00);
    p.write(0x17, 0x00); // word address $0000
    for i in 0..256u64 {
        let word = ((i.wrapping_mul(0x0137) ^ 0xABCD) | 0x0101) & 0xFFFF;
        p.write(0x18, word & 0xFF);
        p.write(0x19, (word >> 8) & 0xFF);
    }
    p.write(0x16, 0x00);
    p.write(0x17, 0x01); // word address $0100
    let mut vram_known: Vec<(u64, u64)> = Vec::new();
    for i in 0..16u64 {
        let lo = 0x10 + i;
        let hi = 0xA0 ^ i;
        p.write(0x18, lo);
        p.write(0x19, hi);
        vram_known.push((0x0100 + i, (hi << 8) | lo));
    }

    // CGRAM: eight entries from index $10.
    p.write(0x21, 0x10);
    let mut cgram_known: Vec<(u64, u64)> = Vec::new();
    for i in 0..8u64 {
        let value = (0x3A5 + i * 0x111) & 0x7FFF;
        p.write(0x22, value & 0xFF);
        p.write(0x22, (value >> 8) & 0x7F);
        cgram_known.push((0x10 + i, value & 0x7FFF));
    }

    // OAM: four sprites (x, y, tile, attr), placed on the lines about to be
    // drawn and with two of them past the save point's dot so their line
    // buffer pixels are read, not yet reached, during the free run.
    p.write(0x02, 0x00);
    p.write(0x03, 0x00);
    let sprites: [(u64, u64, u64, u64); 4] = [
        (0xC8, 0x00, 0x00, 0x30), // x 200, on lines 1..8, priority 3
        (0x96, 0x01, 0x02, 0x72), // x 150, flipped
        (0x28, 0x00, 0x04, 0x31), // x 40
        (0x40, 0x02, 0x06, 0x33), // x 64
    ];
    let mut oam_lo_known: Vec<(usize, u64)> = Vec::new();
    for (i, &(x, y, tile, attr)) in sprites.iter().enumerate() {
        p.write(0x04, x);
        p.write(0x04, y);
        p.write(0x04, tile);
        p.write(0x04, attr);
        oam_lo_known.push((2 * i, (y << 8) | x));
        oam_lo_known.push((2 * i + 1, (attr << 8) | tile));
    }
    // High table ($200 = word $100): byte 0 keeps sprites 0-3 small and on
    // screen (x bit 8 and size clear); bytes 1-2 are arbitrary known values.
    p.write(0x02, 0x00);
    p.write(0x03, 0x01);
    let oam_hi_vals: [u64; 3] = [0x00, 0xA5, 0x5A];
    let mut oam_hi_known: Vec<(usize, u64)> = Vec::new();
    for (i, &b) in oam_hi_vals.iter().enumerate() {
        p.write(0x04, b);
        oam_hi_known.push((i, b));
    }

    // A scene, the blank lifted, a few scroll and window writes.
    p.write(0x05, 0x01); // mode 1
    p.write(0x2C, 0x17); // BG1-3 and sprites on the main screen
    p.write(0x2D, 0x02); // BG2 on the sub screen
    p.write(0x06, 0x21); // mosaic size 2 on BG1
    p.write(0x0D, 0x34); // BG1 scroll
    p.write(0x0D, 0x01);
    p.write(0x0E, 0x12);
    p.write(0x0E, 0x00);
    p.write(0x31, 0x23); // colour math on BG1, BG2
    p.write(0x30, 0x02); // add the sub screen
    p.write(0x00, 0x0F); // lift the blank, full brightness
    p.run_to(3, 150); // an active line, mid-pixel-pipeline

    // -- The read path: stream every memory out and check the known writes.
    let vram = p.mem_out(p.vram_addr, 15, p.vram_rdata, VRAM_WORDS);
    for &(a, w) in &vram_known {
        let a = usize::try_from(a).expect("fits");
        assert_eq!(vram[a], w, "VRAM word ${a:04x} read back wrong");
    }
    let cgram = p.mem_out(p.cgram_addr, 8, p.cgram_rdata, 256);
    for &(a, w) in &cgram_known {
        let a = usize::try_from(a).expect("fits");
        assert_eq!(cgram[a], w, "CGRAM entry ${a:02x} read back wrong");
    }
    let (oam_lo, oam_hi) = p.oam_out();
    for &(a, w) in &oam_lo_known {
        assert_eq!(oam_lo[a], w, "OAM low word {a} read back wrong");
    }
    for &(a, b) in &oam_hi_known {
        assert_eq!(oam_hi[a], b, "OAM high byte {a} read back wrong");
    }
    let objbuf = p.mem_out(p.objbuf_addr, 8, p.objbuf_rdata, 256);
    let objlist = p.mem_out(p.objlist_addr, 5, p.objlist_rdata, 32);

    // -- The scalar snapshot, and a check the setup is off reset.
    let snap = p.ss();
    let reset_state = Ss::boot(&design).ss();
    assert_ne!(
        snap, reset_state,
        "setup left the block at reset; the round trip would be vacuous"
    );

    // -- Ground truth: the state each clock over a stretch of free dots.
    //    260 dots cross a whole line — pixels, the horizontal blank, and
    //    the sprite read at dot 278 — so the sprite line buffer and
    //    candidate list are rewritten and their restore is exercised.
    const DOTS: u64 = 260;
    let ground = p.trace_free(DOTS);

    // -- Restore the vector, stream every memory back, and confirm the
    //    whole scalar state matches the save.
    p.restore_scalars(&snap);
    p.mem_in(p.vram_addr, 15, p.vram_we, p.vram_wdata, 16, &vram);
    p.mem_in(p.cgram_addr, 8, p.cgram_we, p.cgram_wdata, 15, &cgram);
    p.oam_in(&oam_lo, &oam_hi);
    p.mem_in(p.objbuf_addr, 8, p.objbuf_we, p.objbuf_wdata, 9, &objbuf);
    p.mem_in(
        p.objlist_addr,
        5,
        p.objlist_we,
        p.objlist_wdata,
        7,
        &objlist,
    );
    assert_eq!(p.ss(), snap, "restore did not reproduce the saved vector");

    // -- Replay the same dots; the trace must retrace itself exactly.
    let replay = p.trace_free(DOTS);
    assert_eq!(
        ground.len(),
        replay.len(),
        "ground and replay traces differ in length"
    );
    for (i, (g, r)) in ground.iter().zip(replay.iter()).enumerate() {
        assert_eq!(g, r, "the restored block diverged at clock {i}");
    }
}
