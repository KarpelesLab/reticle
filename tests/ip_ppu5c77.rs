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
//! | `dots_of_any_length_from_sixteen_clocks_draw_the_same` | two of those scripts again with every dot a different number of clocks long |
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
//! while a pixel is being made, none reads CGRAM or OAM on a drawn line,
//! and the line hashes cover ten lines of each mode, not a frame.

#![cfg(all(feature = "verilog", feature = "sim"))]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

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
            pix_y: net("pix_y"),
            pix_rgb: net("pix_rgb"),
            sim,
            dots,
            trace: Vec::new(),
            line: Vec::new(),
            line_y: 0,
            clocks: 0,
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
            if x == 255 {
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

    fn run(&mut self, script: &str) {
        let hex = |word: &str| u64::from_str_radix(word, 16).expect("hex");
        let dec = |word: &str| word.parse::<u64>().expect("a number");
        for raw in script.lines() {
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
                    }
                }
                "to" => {
                    let (v, h) = (dec(args[0]), dec(args[1]));
                    let mut limit = 2 * 313 * 341;
                    while (self.get(self.v), self.get(self.h)) != (v, h) {
                        self.dot();
                        limit -= 1;
                        assert!(limit > 0, "the counters never read {v}, {h}");
                    }
                }
                "s" => {
                    let flags = (self.get(self.hblank) << 3)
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
fn dots_of_any_length_from_sixteen_clocks_draw_the_same() {
    agree(&["raster", "mode0_a", "mode1_b"], Dots::Ragged(0x5C77));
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
        find: "wire       o_right = o_big && (o_px[3] ^ o_map[14]);",
        replace: "wire       o_right = o_big && o_px[3];",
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
        find: "3'd2:    colour = four ? {3'b001, map_q[28:26], c2[1:0]}",
        replace: "3'd2:    colour = four ? {3'b000, map_q[28:26], c2[1:0]}",
        scripts: &["mode0_a"],
    },
    Fault {
        name: "BG2 in front of BG1 at equal priority",
        find: "                     : (on1 && p1) ? 3'd1\n                     : (on2 && p2) ? 3'd2",
        replace: "                     : (on2 && p2) ? 3'd2\n                     : (on1 && p1) ? 3'd1",
        scripts: &["mode0_a", "mode1_a"],
    },
    Fault {
        name: "mode 1 ignores BG3's priority bit of $2105",
        find: "(one && bgmode_q[3] && on3 && p3) ? 3'd3",
        replace: "(1'b0 && bgmode_q[3] && on3 && p3) ? 3'd3",
        scripts: &["mode1_a", "mode1_b"],
    },
    Fault {
        name: "a sixteen-colour row's second plane pair is the first",
        find: "wire [14:0] o_chr_offset = o_deep ? {1'b0, o_char, out_pair, o_row}",
        replace: "wire [14:0] o_chr_offset = o_deep ? {1'b0, o_char, 1'b0, o_row}",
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
        find: ": {3'b000, map_q[44:42], col3_q};",
        replace: ": {1'b0, map_q[44:42], 2'b00, col3_q};",
        scripts: &["mode1_a", "mode1_b"],
    },
    Fault {
        name: "forced blank shows the picture",
        find: "pix_rgb   <= black_q ? 15'd0",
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
        find: "wire on2 = (four || one) && tm_q[1] && (c2 != 4'd0);",
        replace: "wire on2 = (four || one) && (c2 != 4'd0);",
        scripts: &["mode0_a", "mode1_a"],
    },
];

#[test]
fn planted_faults_are_caught() {
    let Some(text) = source() else { return };
    let mut missed = Vec::new();
    for fault in FAULTS {
        let count = text.matches(fault.find).count();
        if count != 1 {
            missed.push(format!(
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
            None => missed.push(format!(
                "{}: {:?} did not notice",
                fault.name, fault.scripts
            )),
        }
    }
    assert!(
        missed.is_empty(),
        "faults the corpus does not catch:\n{}",
        missed.join("\n")
    );
}
