//! `ip/video/frame_scanout`, the display's frame reader, in simulation.
//!
//! The block sits between two things this file models, each written from
//! its package's text and not from the RTL under test:
//!
//! * **the memory**: a behavioural stand-in for one `sdram_burst` client
//!   port, honouring the port's contract in
//!   `ip/memory/sdram_burst/README.md` — `cmd_ready` a register that is
//!   never up on consecutive cycles, a queue of eight, read data in order
//!   with no flow control and `rd_last`, a burst inside one 512-word row
//!   — holding frames in the tiled layout that README defines. It is
//!   **not** the controller and not an SDRAM: no rows are opened, no
//!   refresh happens, and what a burst costs the real controller beyond
//!   its words is not in it.
//! * **the raster**: `video_timing`'s contract (`x`, `y`, `de` move on a
//!   `pix_en` edge; the colour for a pixel is due by the next one), driven
//!   from here so that a raster can be small or start where a test wants;
//!   `fills_vga_outs_socket` uses the real `vga_out` instead.
//!
//! The two clocks are simulated at an irrational-looking ratio (2500 to
//! 3367, which is 100 MHz to 74.25 MHz) so that their edges drift through
//! each other. A simulation has no metastability: what is proved about
//! the crossings is that the design is right for every *ordering* of
//! edges met, not that a synchroniser resolves.
//!
//! | Test | What it proves |
//! |------|----------------|
//! | `ycbcr_rgb_is_the_readmes_arithmetic` | the converter, both matrices, against the integer formulas of the README on edge values and 20 000 random pixels |
//! | `the_arithmetic_is_within_one_of_ffmpeg` | those formulas against ffmpeg's `scale`/`format=rgb24` on 1024 colours and a random 32 x 16 picture, by a committed reference |
//! | `shows_the_frame_at_every_pixel` | every pixel of whole frames, memory idle and stalling, one pixel a clock and one in five |
//! | `crops_and_centres` | a cropped picture smaller than the raster in a border, and one larger than it |
//! | `a_flip_is_never_mid_frame` | `slot` changed at arbitrary instants: every frame is all one slot, the one `disp_slot` named at the flip |
//! | `late_says_when_the_memory_did_not_keep_up` | a memory that stops answers `late`; one that does not, never |
//! | `the_720p60_line_costs_what_the_readme_says` | at CEA-861 720p60 timing: bursts, words and cycles a line, measured, and the first lines of the picture |
//! | `the_720x1280_panel_line_costs_what_the_readme_says` | the same for a 720 x 1280 portrait raster stored in 23 x 40 tiles |
//! | `yuv420_rgb_is_the_same_arithmetic_on_a_stream` | the upsampling and conversion as a valid/ready pixel stream, both handshakes stalling |
//! | `fills_vga_outs_socket` | wired to the real `vga_out` at 640 x 480: the pins carry the picture |
//! | `the_bench_catches_deliberate_faults` | the checks above fail on seven planted faults |
//!
//! Nothing here has run on a part, and no monitor has shown a picture.

#![cfg(all(feature = "verilog", feature = "sim"))]

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::PathBuf;

use reticle::diag::Diagnostics;
use reticle::ir::Design;
use reticle::logic::Logic;
use reticle::sim::{NetHandle, SimOptions, Simulator};
use reticle::source::SourceMap;
use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};

// ---------------------------------------------------------------------------
// Elaboration
// ---------------------------------------------------------------------------

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(rel: &str) -> (String, String) {
    let path = root().join(rel);
    let text = fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        .replace("\r\n", "\n");
    (rel.to_owned(), text)
}

/// The sources a package's manifest lists, in its order.
fn package(dir: &str) -> Vec<(String, String)> {
    let (_, manifest) = read(&format!("{dir}/reticle.ip"));
    manifest
        .lines()
        .filter_map(|l| l.strip_prefix("source "))
        .map(|rel| read(&format!("{dir}/{}", rel.trim())))
        .collect()
}

/// `frame_scanout` and what it depends on.
fn sources() -> Vec<(String, String)> {
    let mut all = package("ip/memory/ram_wrapper");
    all.extend(package("ip/util/cdc_sync"));
    all.push(read("ip/memory/sdram_burst/rtl/frame_addr.v"));
    all.extend(package("ip/video/frame_scanout"));
    all
}

/// A deliberate fault: `from` replaced by `to`, which must be found
/// exactly once so that a fault that no longer applies fails loudly.
struct Fault {
    from: &'static str,
    to: &'static str,
}

fn elaborate_sources(
    mut all: Vec<(String, String)>,
    top: &str,
    params: &[(&str, String)],
    fault: Option<&Fault>,
) -> Design {
    if let Some(f) = fault {
        let hits: usize = all.iter().map(|(_, t)| t.matches(f.from).count()).sum();
        assert_eq!(hits, 1, "the fault `{}` applies {hits} times", f.from);
        for (_, text) in &mut all {
            *text = text.replace(f.from, f.to);
        }
    }
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let mut files = Vec::new();
    for (path, text) in &all {
        let id = map.add(path.clone(), text).expect("the source fits");
        files.push(parse_source(
            &mut map,
            id,
            Dialect::Verilog2005,
            &mut NoIncludes,
            &mut diags,
        ));
    }
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    let mut options = ElabOptions::new(Dialect::Verilog2005).with_top(top);
    for (name, value) in params {
        options = options.with_param(*name, value.as_str());
    }
    let refs: Vec<_> = files.iter().collect();
    let design = elaborate(&refs, &options, &mut diags);
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    design.expect("a design")
}

/// A small, deterministic generator.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

fn n32(v: usize) -> u32 {
    u32::try_from(v).expect("small")
}

fn n64(v: usize) -> u64 {
    u64::try_from(v).expect("small")
}

fn us(v: u64) -> usize {
    usize::try_from(v).expect("small")
}

// ---------------------------------------------------------------------------
// The colour conversion: the README's arithmetic, written again
// ---------------------------------------------------------------------------

/// A matrix's luma weights as (Kr, Kb, Kg) over a common denominator:
/// BT.709's 0.2126, 0.0722, 0.7152 or BT.601's 0.299, 0.114, 0.587.
fn weights(bt709: bool) -> (i64, i64, i64, i64) {
    if bt709 {
        (2126, 722, 7152, 10_000)
    } else {
        (299, 114, 587, 1000)
    }
}

/// The five constants, computed from the weights as the README says:
/// the real coefficient times 4096, rounded to nearest. In exact
/// rational arithmetic, so that no floating point decides a rounding.
fn constants(bt709: bool) -> [i64; 5] {
    let (kr, kb, kg, d) = weights(bt709);
    let round = |num: i64, den: i64| (2 * num + den) / (2 * den);
    [
        round(255 * 4096, 219),
        round(2 * (d - kr) * 255 * 4096, d * 224),
        round(2 * kb * (d - kb) * 255 * 4096, kg * d * 224),
        round(2 * kr * (d - kr) * 255 * 4096, kg * d * 224),
        round(2 * (d - kb) * 255 * 4096, d * 224),
    ]
}

/// One pixel by the README's integer formulas.
fn convert(bt709: bool, y: u8, cb: u8, cr: u8) -> [u8; 3] {
    let [ky, krv, kgu, kgv, kbu] = constants(bt709);
    let (y, cb, cr) = (i64::from(y) - 16, i64::from(cb) - 128, i64::from(cr) - 128);
    let clip = |v: i64| u8::try_from((v >> 12).clamp(0, 255)).expect("clipped");
    [
        clip(ky * y + krv * cr + 2048),
        clip(ky * y - kgu * cb - kgv * cr + 2048),
        clip(ky * y + kbu * cb + 2048),
    ]
}

// ---------------------------------------------------------------------------
// Pictures and the memory
// ---------------------------------------------------------------------------

/// A stored frame: every sample a hash of where it is, so that a sample
/// read from the wrong place is wrong.
#[derive(Clone, Copy)]
struct Stored {
    slot: u32,
    seed: u64,
}

impl Stored {
    /// Plane 0 luma, 1 Cb, 2 Cr, in the plane's own coordinates.
    fn sample(self, plane: u32, x: usize, y: usize) -> u8 {
        let mut h = self.seed
            ^ (u64::from(plane) << 40)
            ^ (n64(x) << 20)
            ^ n64(y)
            ^ (u64::from(self.slot) << 50);
        h = h.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        h ^= h >> 29;
        h = h.wrapping_mul(0xBF58_476D_1CE4_E5B9);
        h ^= h >> 32;
        u8::try_from(h & 0xFF).expect("a byte")
    }
}

/// The word address of a sample in the tiled layout, written from
/// `ip/memory/sdram_burst/README.md`, "The frame layout", for a stored
/// frame of `tiles` = (TW, TH) luma tiles: tile (tx, ty) in bank
/// (tx + 2 ty) mod 4, row frame * FRAME_ROWS + plane base + ty * TQ +
/// tx / 4, the word inside the tile (y % 32) * 16 + (x % 32) / 2; the
/// address {row, bank, column}. At (40, 23) the rows are the README's
/// 230, 60 and 350.
fn frame_word(tiles: (u32, u32), frame: u32, plane: u32, x: usize, y: usize) -> u32 {
    let (x, y) = (n32(x), n32(y));
    let (tx, ty) = (x / 32, y / 32);
    let (tw, th) = tiles;
    let (tq, ctq) = (tw.div_ceil(4), tw.div_ceil(2).div_ceil(4));
    let (luma_rows, chroma_rows) = (th * tq, th.div_ceil(2) * ctq);
    let (base, tq) = match plane {
        0 => (0, tq),
        1 => (luma_rows, ctq),
        _ => (luma_rows + chroma_rows, ctq),
    };
    let row = frame * (luma_rows + 2 * chroma_rows) + base + ty * tq + tx / 4;
    let bank = (tx + 2 * ty) % 4;
    let column = (y % 32) * 16 + (x % 32) / 2;
    (row << 11) | (bank << 9) | column
}

/// How the memory behaves beyond the contract.
#[derive(Clone, Copy)]
struct MemoryPace {
    /// Cycles from a command to its first word.
    latency: u64,
    /// One cycle in this many is somebody else's (0: none).
    busy_one_in: u64,
    /// Refuse commands and data from this cycle, for this many.
    stop: (u64, u64),
}

const IDLE: MemoryPace = MemoryPace {
    latency: 12,
    busy_one_in: 0,
    stop: (0, 0),
};

/// The memory behind one `sdram_burst` client port.
struct Memory {
    /// The stored frames' luma tiles across and down.
    tiles: (u32, u32),
    words: HashMap<u32, u16>,
    pace: MemoryPace,
    rng: Rng,
    /// (address, cycle its first word may come), sixteen words each.
    queue: VecDeque<(u32, u64)>,
    /// Words of the head burst already given.
    beat: u32,
    /// `cmd_ready` this cycle: a register in the controller.
    ready: bool,
    bursts: u64,
    words_read: u64,
    /// The first contract violation.
    error: Option<String>,
}

impl Memory {
    fn new(pace: MemoryPace) -> Memory {
        Memory::with_tiles(pace, (40, 23))
    }

    fn with_tiles(pace: MemoryPace, tiles: (u32, u32)) -> Memory {
        Memory {
            tiles,
            words: HashMap::new(),
            pace,
            rng: Rng(0x5D8A_11C3_9E42_7B01),
            queue: VecDeque::new(),
            beat: 0,
            ready: false,
            bursts: 0,
            words_read: 0,
            error: None,
        }
    }

    /// Stores the part of `pic` the luma rectangle covers, and its chroma.
    fn store(&mut self, pic: Stored, x0: usize, y0: usize, w: usize, h: usize) {
        let mut put = |plane: u32, x: usize, y: usize| {
            let a = frame_word(self.tiles, pic.slot, plane, x, y);
            let lo = u16::from(pic.sample(plane, x & !1, y));
            let hi = u16::from(pic.sample(plane, x | 1, y));
            self.words.insert(a, lo | (hi << 8));
        };
        for y in y0..y0 + h {
            for x in (x0 & !1..x0 + w).step_by(2) {
                put(0, x, y);
            }
        }
        for y in y0 / 2..(y0 + h).div_ceil(2) {
            for x in ((x0 / 2) & !1..(x0 + w).div_ceil(2)).step_by(2) {
                put(1, x, y);
                put(2, x, y);
            }
        }
    }

    /// A word nothing stored: a hash of its address, never a constant.
    fn word(&self, addr: u32) -> u16 {
        self.words.get(&addr).copied().unwrap_or_else(|| {
            let h = u64::from(addr).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 40;
            u16::try_from(h & 0xFFFF).expect("16 bits")
        })
    }

    fn stopped(&self, cycle: u64) -> bool {
        cycle >= self.pace.stop.0 && cycle < self.pace.stop.0 + self.pace.stop.1
    }

    /// One cycle: the command the block offers, and what the port gives
    /// back this cycle as (`rd_valid`, `rd_data`, `rd_last`). `cmd_ready`
    /// for this cycle is `self.ready`, read before the call.
    fn cycle(&mut self, cycle: u64, cmd: Option<(bool, u32, u32)>) -> (bool, u16, bool) {
        let mut took = false;
        if let Some((we, addr, len)) = cmd
            && self.ready
        {
            took = true;
            if we {
                self.error.get_or_insert(format!("a write to {addr:#x}"));
            }
            if len != 15 {
                self.error
                    .get_or_insert(format!("a burst of {} words", len + 1));
            }
            if addr % 512 + len > 511 {
                self.error.get_or_insert(format!(
                    "a burst at {addr:#x} of {} words crosses a row",
                    len + 1
                ));
            }
            self.queue.push_back((addr, cycle + self.pace.latency));
            self.bursts += 1;
        }
        let other = self.pace.busy_one_in != 0 && self.rng.below(self.pace.busy_one_in) == 0;
        let hold = self.stopped(cycle) || other;
        let mut out = (false, 0, false);
        if let Some(&(addr, at)) = self.queue.front()
            && cycle >= at
            && !hold
        {
            out = (true, self.word(addr + self.beat), self.beat == 15);
            self.words_read += 1;
            if self.beat == 15 {
                self.queue.pop_front();
                self.beat = 0;
            } else {
                self.beat += 1;
            }
        }
        // Never ready on consecutive cycles after a grant, never with
        // eight queued.
        self.ready = !took && self.queue.len() < 8 && !self.stopped(cycle + 1);
        out
    }
}

// ---------------------------------------------------------------------------
// The raster
// ---------------------------------------------------------------------------

/// A raster's size: active and total, and how many `pix_clk` cycles a
/// pixel lasts.
#[derive(Clone, Copy)]
struct Raster {
    h_active: usize,
    h_total: usize,
    v_active: usize,
    v_total: usize,
    /// `pix_en` is high one cycle in this many.
    div: u64,
    /// The period of `pix_clk`, in simulation time units.
    pix_period: u64,
    /// The stored frame's luma tiles: `frame_addr`'s TW and TH.
    tiles: (u32, u32),
}

/// What `frame_scanout` is told, as sampled at a flip.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Config {
    enable: bool,
    slot: u32,
    pic_w: usize,
    pic_h: usize,
    crop_x: usize,
    crop_y: usize,
}

/// The colour the README says is at raster position (x, y): the picture
/// centred, cropped to the raster from its top left, BORDER around it.
fn expected(
    ras: Raster,
    cfg: &Config,
    stored: &[Stored],
    bt709: bool,
    border: [u8; 3],
    x: usize,
    y: usize,
) -> [u8; 3] {
    if !cfg.enable || cfg.pic_w == 0 || cfg.pic_h == 0 {
        return border;
    }
    let (vw, vh) = (cfg.pic_w.min(ras.h_active), cfg.pic_h.min(ras.v_active));
    let (ox, oy) = ((ras.h_active - vw) / 2, (ras.v_active - vh) / 2);
    if x < ox || x >= ox + vw || y < oy || y >= oy + vh {
        return border;
    }
    let (fx, fy) = (cfg.crop_x + x - ox, cfg.crop_y + y - oy);
    let pic = stored
        .iter()
        .find(|s| s.slot == cfg.slot)
        .expect("a stored slot");
    convert(
        bt709,
        pic.sample(0, fx, fy),
        pic.sample(1, fx / 2, fy / 2),
        pic.sample(2, fx / 2, fy / 2),
    )
}

// ---------------------------------------------------------------------------
// The bench: two clocks
// ---------------------------------------------------------------------------

/// The periods of `clk` and `pix_clk`, in simulation time units: 100 MHz
/// and 74.25 MHz.
const SYS_PERIOD: u64 = 2500;
const PIX_PERIOD: u64 = 3367;

#[derive(Clone, Copy, PartialEq)]
enum Edge {
    Sys,
    Pix,
}

struct Bench<'d> {
    sim: Simulator<'d>,
    nets: HashMap<String, NetHandle>,
    now: u64,
    next_sys: u64,
    next_pix: u64,
    periods: (u64, u64),
    sys_cycles: u64,
}

impl<'d> Bench<'d> {
    fn new(design: &'d Design, periods: (u64, u64)) -> Bench<'d> {
        let sim = Simulator::new(design, SimOptions::default())
            .unwrap_or_else(|d| panic!("cannot simulate: {} problem(s)", d.len()));
        Bench {
            sim,
            nets: HashMap::new(),
            now: 0,
            next_sys: periods.0,
            next_pix: periods.1 + 700,
            periods,
            sys_cycles: 0,
        }
    }

    fn net(&mut self, name: &str) -> NetHandle {
        if let Some(h) = self.nets.get(name) {
            return *h;
        }
        let path = format!("{}.{name}", self.sim.top_name());
        let h = self
            .sim
            .net(&path)
            .unwrap_or_else(|| panic!("no net {path}"));
        self.nets.insert(name.to_owned(), h);
        h
    }

    fn set(&mut self, name: &str, width: u32, value: u64) {
        let h = self.net(name);
        self.sim.set(h, Logic::from_u64(value, width));
    }

    fn get(&mut self, name: &str) -> u64 {
        self.peek(name)
            .unwrap_or_else(|| panic!("{name} holds x or z"))
    }

    /// A net's value, or `None` while any bit of it is unknown.
    fn peek(&mut self, name: &str) -> Option<u64> {
        let h = self.net(name);
        self.sim.get(h).to_u64()
    }

    /// Runs to just before the next rising edge of either clock and says
    /// which. Everything is settled; the caller reads outputs, sets that
    /// domain's inputs and calls `fire`.
    fn approach(&mut self) -> Edge {
        let (edge, at) = if self.next_sys <= self.next_pix {
            (Edge::Sys, self.next_sys)
        } else {
            (Edge::Pix, self.next_pix)
        };
        if at > self.now + 2 {
            self.sim.run_for(at - 2 - self.now);
            self.now = at - 2;
        }
        edge
    }

    /// The rising edge `approach` announced.
    fn fire(&mut self, edge: Edge) {
        let clk = self.net(if edge == Edge::Sys { "clk" } else { "pix_clk" });
        self.sim.run_for(1);
        self.sim.set(clk, Logic::from_bool(true));
        self.sim.run_for(1);
        self.sim.set(clk, Logic::from_bool(false));
        self.sim.run_for(1);
        self.now += 3;
        match edge {
            Edge::Sys => {
                self.next_sys += self.periods.0;
                self.sys_cycles += 1;
            }
            Edge::Pix => self.next_pix += self.periods.1,
        }
    }
}

/// What a run saw.
#[derive(Default)]
struct Seen {
    /// Pixels compared.
    pixels: u64,
    /// The first pixel that was not the expected colour.
    wrong: Option<String>,
    /// The compared frames that had a wrong pixel, by number.
    wrong_in: Vec<usize>,
    /// Frames whose every pixel was compared.
    frames: usize,
    /// The configuration each compared frame was read with.
    configs: Vec<Config>,
    /// `late` pulses.
    late: u64,
    /// Flips seen outside vertical blanking, or twice in a frame.
    bad_flips: u64,
    /// For each fetch (a stretch of the block's `busy`): the `clk` cycle
    /// it began, how long it lasted, and the bursts it made.
    fetches: Vec<(u64, u64, u64)>,
    /// The `clk` cycle of each line event as the pixel side raised it.
    events: Vec<u64>,
    memory_error: Option<String>,
}

/// One run of the block.
struct Run<'a> {
    ras: Raster,
    bt709: bool,
    border: [u8; 3],
    stored: &'a [Stored],
    pace: MemoryPace,
    /// The configuration to present, by `clk` cycle.
    config: &'a mut dyn FnMut(u64) -> Config,
    /// Where the raster starts.
    start: (usize, usize),
    /// Stop after this many whole frames compared, or this many lines of
    /// the first frame.
    frames: usize,
    lines: Option<usize>,
}

/// The parameters of `frame_scanout` for a raster.
fn params(ras: Raster, bt709: bool, border: [u8; 3]) -> Vec<(&'static str, String)> {
    let b = u32::from(border[0]) << 16 | u32::from(border[1]) << 8 | u32::from(border[2]);
    vec![
        ("H_ACTIVE", ras.h_active.to_string()),
        ("V_ACTIVE", ras.v_active.to_string()),
        ("MATRIX", u8::from(bt709).to_string()),
        ("BORDER", b.to_string()),
        ("TW", ras.tiles.0.to_string()),
        ("TH", ras.tiles.1.to_string()),
    ]
}

fn scanout(ras: Raster, bt709: bool, border: [u8; 3], fault: Option<&Fault>) -> Design {
    elaborate_sources(
        sources(),
        "frame_scanout",
        &params(ras, bt709, border),
        fault,
    )
}

fn store_all(mem: &mut Memory, stored: &[Stored], w: usize, h: usize) {
    for s in stored {
        mem.store(*s, 0, 0, w, h);
    }
}

/// Runs `frame_scanout` between the memory and a raster, comparing every
/// active pixel with `expected` under the configuration its frame was
/// flipped to. `mem` comes with the frames already stored.
fn run(design: &Design, mem: &mut Memory, r: &mut Run<'_>) -> Seen {
    let ras = r.ras;
    let mut b = Bench::new(design, (SYS_PERIOD, ras.pix_period));
    let mut seen = Seen::default();
    mem.pace = r.pace;

    for (name, width) in [
        ("clk", 1),
        ("pix_clk", 1),
        ("rst_n", 1),
        ("pix_rst_n", 1),
        ("enable", 1),
        ("slot", 5),
        ("pic_w", 11),
        ("pic_h", 11),
        ("crop_x", 11),
        ("crop_y", 11),
        ("cmd_ready", 1),
        ("rd_valid", 1),
        ("rd_data", 16),
        ("rd_last", 1),
        ("pix_en", 1),
        ("de", 1),
        ("x", 12),
        ("y", 12),
    ] {
        b.set(name, width, 0);
    }
    for _ in 0..6 {
        let e = b.approach();
        b.fire(e);
    }
    b.set("rst_n", 1, 1);
    b.set("pix_rst_n", 1, 1);
    b.sys_cycles = 0;

    // The raster.
    let (mut h, mut v) = r.start;
    let mut phase = 0u64;
    // The configuration presented on the last `clk` edge, the one in
    // force for the frame being shown, and the one flipped to for the
    // next.
    let mut presented = (r.config)(0);
    let mut showing: Option<Config> = None;
    let mut coming: Option<Config> = None;
    let mut flipped_this_frame = false;
    let mut lines_done = 0usize;
    // The fetch being timed.
    let mut busy_since: Option<(u64, u64)> = None;
    let limit = n64(ras.h_total * ras.v_total) * (n64(r.frames) + 3) * ras.div * 4 + 100_000;
    let mut edges = 0u64;

    loop {
        edges += 1;
        assert!(edges < limit, "no end: {} frames compared", seen.frames);
        let edge = b.approach();
        match edge {
            Edge::Sys => {
                let cycle = b.sys_cycles;
                // What the block did on the last edge.
                if b.get("late") == 1 {
                    seen.late += 1;
                }
                if b.get("flip") == 1 {
                    // Sampled on the edge before: `presented`.
                    let in_blanking =
                        v >= ras.v_active || (v == ras.v_active - 1 && h >= ras.h_active);
                    if !in_blanking || flipped_this_frame {
                        seen.bad_flips += 1;
                    }
                    flipped_this_frame = true;
                    let slot = n32(us(b.get("disp_slot")));
                    let on = b.get("disp_on") == 1;
                    assert_eq!(slot, presented.slot, "disp_slot is not the slot sampled");
                    assert_eq!(
                        on,
                        presented.enable && presented.pic_w != 0 && presented.pic_h != 0
                    );
                    coming = Some(presented);
                }
                let busy = b.get("busy") == 1;
                match (busy, busy_since) {
                    (true, None) => busy_since = Some((cycle, mem.bursts)),
                    (false, Some((since, bursts))) => {
                        seen.fetches
                            .push((since, cycle - since, mem.bursts - bursts));
                        busy_since = None;
                    }
                    _ => {}
                }
                // The port.
                let cmd = (b.get("cmd_valid") == 1).then(|| {
                    (
                        b.get("cmd_we") == 1,
                        n32(us(b.get("cmd_addr"))),
                        n32(us(b.get("cmd_len"))),
                    )
                });
                let ready = mem.ready;
                let (valid, data, last) = mem.cycle(cycle, cmd);
                b.set("cmd_ready", 1, u64::from(ready));
                b.set("rd_valid", 1, u64::from(valid));
                b.set("rd_data", 16, u64::from(data));
                b.set("rd_last", 1, u64::from(last));
                // The configuration.
                presented = (r.config)(cycle);
                b.set("enable", 1, u64::from(presented.enable));
                b.set("slot", 5, u64::from(presented.slot));
                b.set("pic_w", 11, n64(presented.pic_w));
                b.set("pic_h", 11, n64(presented.pic_h));
                b.set("crop_x", 11, n64(presented.crop_x));
                b.set("crop_y", 11, n64(presented.crop_y));
            }
            Edge::Pix => {
                let en = phase == 0;
                let de = h < ras.h_active && v < ras.v_active;
                b.set("pix_en", 1, u64::from(en));
                b.set("de", 1, u64::from(de));
                b.set("x", 12, n64(h));
                b.set("y", 12, n64(v));
                if en
                    && de
                    && let Some(cfg) = &showing
                {
                    // The colour is due by this edge: let the
                    // position reach the outputs, then read them.
                    b.sim.run_for(1);
                    b.now += 1;
                    // An unknown colour is a wrong one.
                    let got = [b.peek("r"), b.peek("g"), b.peek("b")];
                    let want = expected(ras, cfg, r.stored, r.bt709, r.border, h, v);
                    seen.pixels += 1;
                    if got != want.map(|c| Some(u64::from(c))) {
                        if seen.wrong.is_none() {
                            seen.wrong = Some(format!(
                                "pixel ({h}, {v}) of frame {}: {got:?}, not {want:?}",
                                seen.frames
                            ));
                        }
                        if seen.wrong_in.last() != Some(&seen.frames) {
                            seen.wrong_in.push(seen.frames);
                        }
                    }
                }
                if en && h == ras.h_active {
                    seen.events.push(b.sys_cycles);
                }
            }
        }
        b.fire(edge);
        if edge == Edge::Pix {
            phase = (phase + 1) % ras.div;
            if phase == 0 {
                h += 1;
                if h == ras.h_total {
                    h = 0;
                    if showing.is_some() && v < ras.v_active {
                        lines_done += 1;
                    }
                    v += 1;
                    if v == ras.v_total {
                        v = 0;
                        if let Some(shown) = showing {
                            seen.frames += 1;
                            seen.configs.push(shown);
                        }
                        showing = coming.take();
                        flipped_this_frame = false;
                        lines_done = 0;
                    }
                }
            }
            if seen.frames >= r.frames || r.lines.is_some_and(|n| lines_done >= n) {
                break;
            }
        }
    }
    seen.memory_error = mem.error.take();
    seen
}

/// A run's verdict on the picture: `Err` with the first thing wrong.
fn verdict(seen: &Seen) -> Result<(), String> {
    if let Some(e) = &seen.memory_error {
        return Err(format!("the port: {e}"));
    }
    if let Some(e) = &seen.wrong {
        return Err(e.clone());
    }
    if seen.bad_flips != 0 {
        return Err(format!("{} flip(s) outside blanking", seen.bad_flips));
    }
    if seen.pixels == 0 {
        return Err("no pixel compared".to_owned());
    }
    Ok(())
}

/// A raster small enough to compare whole frames of: 96 x 20 active.
const SMALL: Raster = Raster {
    h_active: 96,
    h_total: 96 + 72,
    v_active: 20,
    v_total: 20 + 5,
    div: 1,
    pix_period: PIX_PERIOD,
    tiles: (40, 23),
};

const GREY: [u8; 3] = [0x12, 0x34, 0x56];

fn fixed(cfg: Config) -> impl FnMut(u64) -> Config {
    move |_| cfg
}

/// Whole frames of a picture the size of the raster.
fn whole_frames(
    design: &Design,
    ras: Raster,
    bt709: bool,
    pace: MemoryPace,
    frames: usize,
) -> Result<Seen, String> {
    let stored = [Stored {
        slot: 3,
        seed: 0x1111,
    }];
    let mut mem = Memory::new(pace);
    store_all(&mut mem, &stored, ras.h_active, ras.v_active);
    let cfg = Config {
        enable: true,
        slot: 3,
        pic_w: ras.h_active,
        pic_h: ras.v_active,
        crop_x: 0,
        crop_y: 0,
    };
    let seen = run(
        design,
        &mut mem,
        &mut Run {
            ras,
            bt709,
            border: GREY,
            stored: &stored,
            pace,
            config: &mut fixed(cfg),
            start: (0, 0),
            frames,
            lines: None,
        },
    );
    verdict(&seen)?;
    Ok(seen)
}

// ---------------------------------------------------------------------------
// The colour conversion
// ---------------------------------------------------------------------------

/// Runs `ycbcr_rgb` over `pixels` and compares with `convert`.
fn check_converter(design: &Design, bt709: bool, pixels: &[[u8; 3]]) -> Result<(), String> {
    let mut sim = Simulator::new(design, SimOptions::default())
        .unwrap_or_else(|d| panic!("cannot simulate: {} problem(s)", d.len()));
    let net = |sim: &Simulator<'_>, n: &str| {
        sim.net(&format!("{}.{n}", sim.top_name()))
            .unwrap_or_else(|| panic!("no net {n}"))
    };
    let (clk, en) = (net(&sim, "clk"), net(&sim, "en"));
    let ins = [net(&sim, "y"), net(&sim, "cb"), net(&sim, "cr")];
    let outs = [net(&sim, "r"), net(&sim, "g"), net(&sim, "b")];
    sim.set(clk, Logic::from_bool(false));
    sim.set(en, Logic::from_bool(true));
    // Two steps of latency: the output after the edge that takes pixel k
    // is pixel k - 1's.
    for k in 0..=pixels.len() {
        let p = pixels.get(k).copied().unwrap_or([0; 3]);
        for (h, v) in ins.iter().zip(p) {
            sim.set(*h, Logic::from_u64(u64::from(v), 8));
        }
        sim.run_for(4);
        sim.set(clk, Logic::from_bool(true));
        sim.run_for(4);
        sim.set(clk, Logic::from_bool(false));
        sim.run_for(1);
        if k >= 1 {
            let src = pixels[k - 1];
            let want = convert(bt709, src[0], src[1], src[2]);
            let got = outs.map(|h| sim.get(h).to_u64().expect("no x"));
            if got != want.map(u64::from) {
                return Err(format!(
                    "(Y, Cb, Cr) = {src:?} converts to {got:?}, not {want:?}"
                ));
            }
        }
    }
    Ok(())
}

/// The fourteen values at the edges of the ranges, cubed, and random
/// pixels after them.
fn converter_pixels() -> Vec<[u8; 3]> {
    const EDGE: [u8; 14] = [
        0, 1, 15, 16, 17, 128, 234, 235, 236, 239, 240, 241, 254, 255,
    ];
    let mut out = Vec::new();
    for y in EDGE {
        for cb in EDGE {
            for cr in EDGE {
                out.push([y, cb, cr]);
            }
        }
    }
    let mut rng = Rng(0xC010_0AB1_E5EE_D001);
    for _ in 0..20_000 {
        let v = rng.next();
        out.push([
            u8::try_from(v & 0xFF).expect("a byte"),
            u8::try_from(v >> 8 & 0xFF).expect("a byte"),
            u8::try_from(v >> 16 & 0xFF).expect("a byte"),
        ]);
    }
    out
}

fn converter(bt709: bool, fault: Option<&Fault>) -> Design {
    elaborate_sources(
        sources(),
        "ycbcr_rgb",
        &[("MATRIX", u8::from(bt709).to_string())],
        fault,
    )
}

/// What it catches: a wrong constant (the test's are computed from Kr and
/// Kb, the RTL's are written as numbers), a sign, the rounding, the clip
/// at either end, a channel fed the wrong chroma. What it does not: all
/// 2^24 inputs — 22 744 are tried — so a fault confined to a handful of
/// inputs away from every edge could pass.
#[test]
fn ycbcr_rgb_is_the_readmes_arithmetic() {
    // The README's table of constants is these.
    assert_eq!(constants(true), [4769, 7343, 873, 2183, 8652]);
    assert_eq!(constants(false), [4769, 6537, 1605, 3330, 8263]);
    let pixels = converter_pixels();
    for bt709 in [true, false] {
        let d = converter(bt709, None);
        check_converter(&d, bt709, &pixels).unwrap_or_else(|e| panic!("BT.709 {bt709}: {e}"));
    }
}

fn hex(text: &str) -> Vec<u8> {
    text.as_bytes()
        .chunks(2)
        .map(|p| u8::from_str_radix(std::str::from_utf8(p).expect("ascii"), 16).expect("hex"))
        .collect()
}

/// The README's arithmetic against ffmpeg, as a black box, through
/// `testdata/ip/frame_scanout_ffmpeg.txt` (ffmpeg 9.0.1 wrote it;
/// `tools/frame_scanout_ref.py` writes it again).
///
/// What it catches: a formula that is not the conversion the rest of the
/// world means by "BT.709 limited to full" — a wrong matrix, swapped
/// chroma, the wrong range — and, on the random picture, chroma placed
/// differently from ffmpeg's default (each chroma sample over its 2 x 2
/// luma samples). The tolerance is one: ffmpeg's default path and this
/// one round differently, and half the pixels differ by one. What it
/// does not: which of the two is nearer the real-valued answer.
#[test]
fn the_arithmetic_is_within_one_of_ffmpeg() {
    let (_, text) = read("testdata/ip/frame_scanout_ffmpeg.txt");
    let within =
        |ours: [u8; 3], theirs: &[u8]| ours.iter().zip(theirs).all(|(a, b)| a.abs_diff(*b) <= 1);
    let mut patches = 0;
    let mut exact = 0;
    let mut picture: HashMap<&str, Vec<u8>> = HashMap::new();
    let mut size = (0usize, 0usize);
    for line in text.lines() {
        let w: Vec<&str> = line.split_whitespace().collect();
        match w.as_slice() {
            ["patch", y, cb, cr, bt709, bt601] => {
                let p: Vec<u8> = [y, cb, cr]
                    .iter()
                    .map(|v| v.parse().expect("a sample"))
                    .collect();
                for (matrix, theirs) in [(true, hex(bt709)), (false, hex(bt601))] {
                    let ours = convert(matrix, p[0], p[1], p[2]);
                    assert!(
                        within(ours, &theirs),
                        "{p:?}, BT.709 {matrix}: {ours:?} here, {theirs:?} from ffmpeg"
                    );
                    exact += usize::from(ours[..] == theirs[..]);
                }
                patches += 1;
            }
            ["picture", w, h] => size = (w.parse().expect("w"), h.parse().expect("h")),
            [key, data] if matches!(*key, "luma" | "cb" | "cr" | "bt709" | "bt601") => {
                picture.insert(*key, hex(data));
            }
            _ => {}
        }
    }
    assert_eq!(patches, 1024);
    println!("{exact} of 2048 patch colours equal ffmpeg's, the rest one away");
    let (w, h) = size;
    assert_eq!((w, h), (32, 16));
    for (matrix, key) in [(true, "bt709"), (false, "bt601")] {
        let theirs = &picture[key];
        for y in 0..h {
            for x in 0..w {
                let c = (y / 2) * (w / 2) + x / 2;
                let ours = convert(
                    matrix,
                    picture["luma"][y * w + x],
                    picture["cb"][c],
                    picture["cr"][c],
                );
                let at = (y * w + x) * 3;
                assert!(
                    within(ours, &theirs[at..at + 3]),
                    "{key} ({x}, {y}): {ours:?} here, {:?} from ffmpeg",
                    &theirs[at..at + 3]
                );
            }
        }
    }
}

// ---------------------------------------------------------------------------
// The picture
// ---------------------------------------------------------------------------

/// What it catches: any pixel of a frame that is not the stored sample
/// converted — a tile line fetched from the wrong address or into the
/// wrong buffer, the buffers swapped a line early or late, chroma a line
/// or a sample out, the pipeline a pixel early or late at the left edge,
/// a burst lost when the memory stalls — because every stored sample is
/// a hash of its position and every pixel of several frames is compared.
/// What it does not: metastability, which a simulation has none of; and
/// a memory that breaks its contract.
#[test]
fn shows_the_frame_at_every_pixel() {
    for bt709 in [true, false] {
        let d = scanout(SMALL, bt709, GREY, None);
        let seen = whole_frames(&d, SMALL, bt709, IDLE, 3).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(seen.pixels, 3 * 96 * 20);
        assert_eq!(seen.late, 0, "late with an idle memory");
    }
    // The memory slow to answer and busy half its cycles with other
    // clients' traffic, on a raster whose line leaves room for that.
    let wide = Raster {
        h_total: 96 + 200,
        ..SMALL
    };
    let d = scanout(wide, true, GREY, None);
    let slow = MemoryPace {
        latency: 30,
        busy_one_in: 2,
        stop: (0, 0),
    };
    let seen = whole_frames(&d, wide, true, slow, 2).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(seen.late, 0, "late although every fetch fitted its line");

    // A pixel every five clocks, as `dvi_tx` gives them.
    let fifth = Raster {
        h_total: 96 + 24,
        div: 5,
        ..SMALL
    };
    let d = scanout(fifth, true, GREY, None);
    let seen = whole_frames(&d, fifth, true, IDLE, 2).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(seen.late, 0);
}

/// One configuration shown for two frames.
fn show(design: &Design, ras: Raster, cfg: Config, stored: &[Stored]) -> Result<Seen, String> {
    let mut mem = Memory::new(IDLE);
    for s in stored {
        mem.store(*s, cfg.crop_x, cfg.crop_y, cfg.pic_w, cfg.pic_h);
    }
    let seen = run(
        design,
        &mut mem,
        &mut Run {
            ras,
            bt709: true,
            border: GREY,
            stored,
            pace: IDLE,
            config: &mut fixed(cfg),
            start: (0, 0),
            frames: 2,
            lines: None,
        },
    );
    verdict(&seen)?;
    Ok(seen)
}

/// What it catches: the crop offsets applied to the wrong plane or not
/// halved for chroma, a picture not centred or centred by the wrong
/// size, picture where border should be and the reverse, a picture wider
/// or taller than the raster read past what is shown, and a first tile
/// that the crop starts in the middle of (crop_x = 38 is six samples
/// into the second luma tile and nineteen into the first chroma one).
/// What it does not: odd offsets or sizes, which the block does not
/// take.
#[test]
fn crops_and_centres() {
    let d = scanout(SMALL, true, GREY, None);
    let stored = [Stored {
        slot: 9,
        seed: 0x2222,
    }];
    let base = Config {
        enable: true,
        slot: 9,
        pic_w: 40,
        pic_h: 12,
        crop_x: 38,
        crop_y: 6,
    };
    let mut bursts = Vec::new();
    for cfg in [
        base,
        // Across a tile boundary both ways, and down across one.
        Config {
            pic_w: 70,
            pic_h: 18,
            crop_x: 26,
            crop_y: 22,
            ..base
        },
        // Larger than the raster each way.
        Config {
            pic_w: 160,
            pic_h: 44,
            crop_x: 2,
            crop_y: 2,
            ..base
        },
        // Wider than the raster and shorter.
        Config {
            pic_w: 130,
            pic_h: 8,
            crop_x: 0,
            crop_y: 40,
            ..base
        },
        // Nothing to show: border everywhere, and no reads at all.
        Config {
            enable: false,
            ..base
        },
    ] {
        let seen = show(&d, SMALL, cfg, &stored).unwrap_or_else(|e| panic!("{cfg:?}: {e}"));
        assert_eq!(seen.late, 0, "{cfg:?}");
        bursts.push(seen.fetches.iter().map(|f| f.2).sum::<u64>());
    }
    assert_eq!(bursts[4], 0, "reads with `enable` low");
    assert!(bursts[0] > 0);
}

/// What it catches: a frame read partly from one slot and partly from
/// another (the comparison is against one slot for the whole frame, the
/// one `disp_slot` named at the flip), a flip outside vertical blanking
/// or twice in a frame, a `disp_slot` that is not the `slot` sampled.
/// `slot` changes here every 2311 `clk` cycles, which is not a multiple
/// of anything about the raster, so the changes fall all through the
/// frame. What it does not: a `slot` that changes in the very cycle it
/// is sampled being metastable — it is in `clk`'s own domain, where the
/// DPB manager must be.
#[test]
fn a_flip_is_never_mid_frame() {
    let d = scanout(SMALL, true, GREY, None);
    let stored = [
        Stored { slot: 1, seed: 0xA },
        Stored { slot: 2, seed: 0xB },
        Stored {
            slot: 22,
            seed: 0xC,
        },
    ];
    let mut mem = Memory::new(IDLE);
    store_all(&mut mem, &stored, 96, 20);
    let mut config = |cycle: u64| Config {
        enable: true,
        slot: [1, 2, 22][us(cycle / 2311 % 3)],
        pic_w: 96,
        pic_h: 20,
        crop_x: 0,
        crop_y: 0,
    };
    let seen = run(
        &d,
        &mut mem,
        &mut Run {
            ras: SMALL,
            bt709: true,
            border: GREY,
            stored: &stored,
            pace: IDLE,
            config: &mut config,
            start: (0, 0),
            frames: 9,
            lines: None,
        },
    );
    verdict(&seen).unwrap_or_else(|e| panic!("{e}"));
    let mut slots: Vec<u32> = seen.configs.iter().map(|c| c.slot).collect();
    println!("the slots of nine frames: {slots:?}");
    slots.sort_unstable();
    slots.dedup();
    assert_eq!(slots, [1, 2, 22], "every slot was shown");
}

/// What it catches: `late` stuck low when a fetch overran its line (the
/// memory stops for three line periods in the middle of a frame), and a
/// block that does not recover: the frame the stop falls in is wrong,
/// and the two after it must be right again. That `late` stays low when
/// nothing overran is asserted by every other test here.
#[test]
fn late_says_when_the_memory_did_not_keep_up() {
    let d = scanout(SMALL, true, GREY, None);
    let stored = [Stored {
        slot: 3,
        seed: 0x1111,
    }];
    let line = n64(SMALL.h_total) * PIX_PERIOD / SYS_PERIOD;
    let frame = line * n64(SMALL.v_total);
    // Frame 0 is border (nothing flipped yet); the stop is in the second
    // frame of picture.
    let pace = MemoryPace {
        stop: (2 * frame + 8 * line, 3 * line),
        ..IDLE
    };
    let mut mem = Memory::new(pace);
    store_all(&mut mem, &stored, 96, 20);
    let cfg = Config {
        enable: true,
        slot: 3,
        pic_w: 96,
        pic_h: 20,
        crop_x: 0,
        crop_y: 0,
    };
    let seen = run(
        &d,
        &mut mem,
        &mut Run {
            ras: SMALL,
            bt709: true,
            border: GREY,
            stored: &stored,
            pace,
            config: &mut fixed(cfg),
            start: (0, 0),
            frames: 4,
            lines: None,
        },
    );
    assert!(
        seen.late >= 2,
        "{} late pulses for three lines lost",
        seen.late
    );
    println!("{} late pulses; {:?}", seen.late, seen.wrong);
    assert_eq!(
        seen.wrong_in,
        [1],
        "the frame the memory stopped in is wrong, and no other"
    );
}

// ---------------------------------------------------------------------------
// 720p60
// ---------------------------------------------------------------------------

/// CEA-861's 1280 x 720 at 60 Hz, as `video_timing` MODE 2 has it.
const HD: Raster = Raster {
    h_active: 1280,
    h_total: 1650,
    v_active: 720,
    v_total: 750,
    div: 1,
    pix_period: PIX_PERIOD,
    tiles: (40, 23),
};

/// A 720 x 1280 portrait panel at 60 Hz, stored in 23 x 40 tiles. The
/// blanking is a guess (80 pixels and 20 lines): the panel's own belongs
/// to its display client. 800 x 1300 x 60 is 62.4 MHz.
const PORTRAIT: Raster = Raster {
    h_active: 720,
    h_total: 800,
    v_active: 1280,
    v_total: 1300,
    div: 1,
    pix_period: 4006,
    tiles: (23, 40),
};

/// The first `lines` lines of a picture the size of the raster, from the
/// flip before them, against a memory of the given pace.
fn first_lines(design: &Design, ras: Raster, pace: MemoryPace, lines: usize) -> Seen {
    let stored = [Stored {
        slot: 5,
        seed: 0x7200,
    }];
    let mut mem = Memory::with_tiles(pace, ras.tiles);
    mem.store(stored[0], 0, 0, ras.h_active, lines + 4);
    let cfg = Config {
        enable: true,
        slot: 5,
        pic_w: ras.h_active,
        pic_h: ras.v_active,
        crop_x: 0,
        crop_y: 0,
    };
    run(
        design,
        &mut mem,
        &mut Run {
            ras,
            bt709: true,
            border: [0; 3],
            stored: &stored,
            pace,
            config: &mut fixed(cfg),
            // Just before the event that ends the last active line.
            start: (ras.h_active - 10, ras.v_active - 1),
            frames: 1,
            lines: Some(lines),
        },
    )
}

/// The SDRAM traffic of 720p60, counted: what the README's bandwidth
/// figures are, and the test that they stay true.
///
/// What it catches: a line that asks for more or fewer bursts than its
/// 40 luma and 20 chroma tile lines, a fetch that does not fit its line
/// with the memory to itself or with half the cycles taken by others,
/// and wrong pixels at full width (`LAW`, `CAW` and the tile counters at
/// their real sizes, which the small rasters do not reach). What it does
/// not: what the real controller adds to a burst — row activation, the
/// CAS latency, refresh — which is `sdram_burst`'s measurement and not
/// in this memory; nor a whole frame, of which the first eight lines are
/// shown.
#[test]
fn the_720p60_line_costs_what_the_readme_says() {
    line_cost("1280 x 720", HD, 40, 20);
}

/// The same for the board's panel: 720 x 1280, portrait, stored in
/// 23 x 40 tiles. A line of 720 touches 23 luma tile lines (the last
/// half used) and 12 chroma ones.
///
/// Beyond what the 720p test catches: `frame_addr` at a `TW` and `TH`
/// that are not its defaults (the memory's addresses are computed from
/// the README's formulas at 23 x 40, so a block that still read the
/// 40 x 23 layout would show the wrong samples), a width that is not a
/// whole number of tiles, and a raster taller than 1023 lines. What it
/// does not: the panel's real blanking, which is assumed here.
#[test]
fn the_720x1280_panel_line_costs_what_the_readme_says() {
    line_cost("720 x 1280", PORTRAIT, 23, 12);
}

/// Shows the first eight lines of a raster-sized picture and counts what
/// each line's fetch cost, with the memory idle and half busy.
fn line_cost(name: &str, ras: Raster, luma: u64, chroma: u64) {
    let d = scanout(ras, true, [0; 3], None);
    let line = n64(ras.h_total) * ras.pix_period / SYS_PERIOD;
    for (what, pace) in [
        ("the memory idle", IDLE),
        (
            "half the cycles taken by other clients",
            MemoryPace {
                busy_one_in: 2,
                ..IDLE
            },
        ),
    ] {
        let seen = first_lines(&d, ras, pace, 8);
        verdict(&seen).unwrap_or_else(|e| panic!("{name}, {what}: {e}"));
        assert_eq!(seen.pixels, 8 * n64(ras.h_active));
        // The fetches: Cb 0 alone, then a luma line and a chroma line
        // each.
        assert_eq!(
            seen.fetches[0].2, chroma,
            "the first fetch is one chroma line"
        );
        let full: Vec<_> = seen.fetches[1..].iter().collect();
        assert!(full.len() >= 8);
        for f in &full {
            assert_eq!(f.2, luma + chroma, "bursts in a line's fetch");
        }
        let longest = full.iter().map(|f| f.1).max().expect("fetches");
        let shortest = full.iter().map(|f| f.1).min().expect("fetches");
        println!(
            "{name}, {what}: {} bursts and {} words a line; a line's fetch takes \
             {shortest} to {longest} clk cycles of the {line} in a line at 100 MHz; {} late",
            luma + chroma,
            16 * (luma + chroma),
            seen.late
        );
        if pace.busy_one_in == 0 {
            assert_eq!(seen.late, 0, "{name}, {what}: late");
            assert!(
                longest < line,
                "{name}, {what}: a fetch of {longest} cycles"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// The conversion as a stream
// ---------------------------------------------------------------------------

/// Runs lines of random samples through `yuv420_rgb` with both
/// handshakes stalling at random, and compares what comes out, in order,
/// with `convert` of each pixel and the chroma of the even pixel before
/// it.
fn check_stream(design: &Design, bt709: bool) -> Result<(), String> {
    let mut sim = Simulator::new(design, SimOptions::default())
        .unwrap_or_else(|d| panic!("cannot simulate: {} problem(s)", d.len()));
    let net = |sim: &Simulator<'_>, n: &str| {
        sim.net(&format!("{}.{n}", sim.top_name()))
            .unwrap_or_else(|| panic!("no net {n}"))
    };
    let get = |sim: &Simulator<'_>, h: NetHandle| sim.get(h).to_u64();
    let [clk, rst_n, in_valid, in_ready, in_sol, out_valid, out_ready] = [
        "clk",
        "rst_n",
        "in_valid",
        "in_ready",
        "in_sol",
        "out_valid",
        "out_ready",
    ]
    .map(|n| net(&sim, n));
    let ins = ["in_y", "in_cb", "in_cr"].map(|n| net(&sim, n));
    let outs = ["out_r", "out_g", "out_b"].map(|n| net(&sim, n));
    let bit = Logic::from_bool;
    let edge = |sim: &mut Simulator<'_>| {
        sim.run_for(4);
        sim.set(clk, bit(true));
        sim.run_for(4);
        sim.set(clk, bit(false));
        sim.run_for(1);
    };

    // The pixels to send: (sol, y, cb, cr as presented), and what each
    // must become. Odd pixels present chroma that must not be used.
    let mut rng = Rng(0x0420_0420_0420_0420);
    let mut byte = || u8::try_from(rng.next() >> 20 & 0xFF).expect("a byte");
    let mut send = Vec::new();
    let mut want = Vec::new();
    for width in [16usize, 7, 2, 1, 33, 64] {
        let mut shared = (0u8, 0u8);
        for x in 0..width {
            let (y, cb, cr) = (byte(), byte(), byte());
            if x % 2 == 0 {
                shared = (cb, cr);
            }
            send.push((x == 0, y, cb, cr));
            want.push(convert(bt709, y, shared.0, shared.1));
        }
    }

    sim.set(clk, bit(false));
    sim.set(rst_n, bit(false));
    sim.set(in_valid, bit(false));
    sim.set(out_ready, bit(false));
    sim.set(in_sol, bit(false));
    for h in ins {
        sim.set(h, Logic::from_u64(0, 8));
    }
    edge(&mut sim);
    edge(&mut sim);
    sim.set(rst_n, bit(true));

    let mut stall = Rng(0x57A1_1057_A110_57A1);
    let (mut sent, mut got) = (0usize, 0usize);
    let mut cycles = 0u64;
    while got < want.len() {
        cycles += 1;
        if cycles > 40 * n64(want.len()) {
            return Err(format!("stalled: {sent} sent, {got} received"));
        }
        let offer = sent < send.len() && stall.below(4) != 0;
        let accept = stall.below(3) != 0;
        sim.set(in_valid, bit(offer));
        sim.set(out_ready, bit(accept));
        if let Some(&(sol, y, cb, cr)) = send.get(sent) {
            sim.set(in_sol, bit(sol));
            for (h, v) in ins.iter().zip([y, cb, cr]) {
                sim.set(*h, Logic::from_u64(u64::from(v), 8));
            }
        }
        sim.run_for(1);
        let took = offer && get(&sim, in_ready) == Some(1);
        if accept && get(&sim, out_valid) == Some(1) {
            let rgb = outs.map(|h| get(&sim, h));
            if rgb != want[got].map(|c| Some(u64::from(c))) {
                return Err(format!(
                    "pixel {got} of the stream is {rgb:?}, not {:?}",
                    want[got]
                ));
            }
            got += 1;
        }
        edge(&mut sim);
        if took {
            sent += 1;
        }
    }
    if sent != send.len() {
        return Err(format!("{sent} of {} pixels taken", send.len()));
    }
    Ok(())
}

fn stream(bt709: bool, fault: Option<&Fault>) -> Design {
    elaborate_sources(
        sources(),
        "yuv420_rgb",
        &[("MATRIX", u8::from(bt709).to_string())],
        fault,
    )
}

/// What it catches: a pixel lost, repeated or reordered under either
/// handshake's stalls (the skid register is exercised whenever the
/// output stalls with a pixel on offer), an odd pixel using the chroma
/// presented with it instead of its even neighbour's, the parity not
/// restarted by `in_sol` after a line of odd width, and any difference
/// from `ycbcr_rgb`'s arithmetic. What it does not: vertical
/// replication, which is the caller's.
#[test]
fn yuv420_rgb_is_the_same_arithmetic_on_a_stream() {
    for bt709 in [true, false] {
        let d = stream(bt709, None);
        check_stream(&d, bt709).unwrap_or_else(|e| panic!("BT.709 {bt709}: {e}"));
    }
}

// ---------------------------------------------------------------------------
// With the real raster
// ---------------------------------------------------------------------------

/// `frame_scanout` in `vga_out`'s socket, the way a design wires them.
const WITH_VGA: &str = "
module frame_scanout_vga (
    input  wire        clk,
    input  wire        rst_n,
    input  wire        enable,
    input  wire [4:0]  slot,
    input  wire [10:0] pic_w,
    input  wire [10:0] pic_h,
    input  wire [10:0] crop_x,
    input  wire [10:0] crop_y,
    output wire        late,
    output wire        cmd_valid,
    input  wire        cmd_ready,
    output wire        cmd_we,
    output wire [23:0] cmd_addr,
    output wire [3:0]  cmd_len,
    input  wire        rd_valid,
    input  wire [15:0] rd_data,
    input  wire        rd_last,
    input  wire        pix_clk,
    input  wire        pix_rst_n,
    output wire        de,
    output wire [11:0] x,
    output wire [11:0] y,
    output wire [7:0]  vga_r,
    output wire [7:0]  vga_g,
    output wire [7:0]  vga_b,
    output wire        vga_hsync,
    output wire        vga_vsync
);
    wire        frame, flip, disp_on;
    wire [4:0]  disp_slot;
    wire [7:0]  r, g, b;

    vga_out #(.MODE (0), .BPC (8)) u_vga (
        .clk (pix_clk), .rst_n (pix_rst_n), .pix_en (1'b1),
        .de (de), .frame (frame), .x (x), .y (y),
        .r (r), .g (g), .b (b),
        .vga_r (vga_r), .vga_g (vga_g), .vga_b (vga_b),
        .vga_hsync (vga_hsync), .vga_vsync (vga_vsync)
    );

    frame_scanout #(.H_ACTIVE (640), .V_ACTIVE (480)) u_scan (
        .clk (clk), .rst_n (rst_n),
        .enable (enable), .slot (slot),
        .pic_w (pic_w), .pic_h (pic_h), .crop_x (crop_x), .crop_y (crop_y),
        .flip (flip), .disp_slot (disp_slot), .disp_on (disp_on), .late (late),
        .cmd_valid (cmd_valid), .cmd_ready (cmd_ready), .cmd_we (cmd_we),
        .cmd_addr (cmd_addr), .cmd_len (cmd_len),
        .rd_valid (rd_valid), .rd_data (rd_data), .rd_last (rd_last),
        .pix_clk (pix_clk), .pix_rst_n (pix_rst_n), .pix_en (1'b1),
        .de (de), .x (x), .y (y),
        .r (r), .g (g), .b (b)
    );
endmodule
";

/// The block wired to the real `vga_out` (and so the real
/// `video_timing`) at 640 x 480, with a 400 x 300 picture: what the VGA
/// pins carry is compared, not what this file's raster asked for.
///
/// What it catches: a misreading of the socket by this file's raster
/// model that the block shares — when `x` and `de` move against
/// `pix_en`, where `x` is during blanking, which line `y` names while
/// `x` is past the active part — since here the raster is the display
/// IP's own. `vga_out` registers its pins, so a pixel is on them one
/// clock after the raster named it. What it does not: 800 x 600 and
/// 1280 x 720 through `video_timing` itself, and `dvi_tx`, whose socket
/// is the same with `pix_en` one cycle in five (the raster model runs
/// that).
#[test]
fn fills_vga_outs_socket() {
    let mut all = package("ip/video/dvi_tx");
    all.extend(package("ip/video/vga_out"));
    all.extend(sources());
    all.push(("frame_scanout_vga.v".to_owned(), WITH_VGA.to_owned()));
    let d = elaborate_sources(all, "frame_scanout_vga", &[], None);
    let ras = Raster {
        h_active: 640,
        h_total: 800,
        v_active: 480,
        v_total: 525,
        div: 1,
        pix_period: PIX_PERIOD,
        tiles: (40, 23),
    };
    let stored = [Stored {
        slot: 4,
        seed: 0x640,
    }];
    let cfg = Config {
        enable: true,
        slot: 4,
        pic_w: 400,
        pic_h: 300,
        crop_x: 80,
        crop_y: 34,
    };
    let mut mem = Memory::new(IDLE);
    mem.store(stored[0], cfg.crop_x, cfg.crop_y, cfg.pic_w, cfg.pic_h);

    // `clk` and `pix_clk` at the same nominal rate, out of phase: a board
    // with one 25 MHz oscillator and two buffers.
    let mut b = Bench::new(&d, (PIX_PERIOD, PIX_PERIOD));
    for (name, width, value) in [
        ("clk", 1, 0),
        ("pix_clk", 1, 0),
        ("rst_n", 1, 0),
        ("pix_rst_n", 1, 0),
        ("enable", 1, 1),
        ("slot", 5, 4),
        ("pic_w", 11, 400),
        ("pic_h", 11, 300),
        ("crop_x", 11, 80),
        ("crop_y", 11, 34),
        ("cmd_ready", 1, 0),
        ("rd_valid", 1, 0),
        ("rd_data", 16, 0),
        ("rd_last", 1, 0),
    ] {
        b.set(name, width, value);
    }
    for _ in 0..6 {
        let e = b.approach();
        b.fire(e);
    }
    b.set("rst_n", 1, 1);
    b.set("pix_rst_n", 1, 1);
    b.sys_cycles = 0;

    // The raster position the pins are showing: the one named a clock
    // ago.
    let mut named: Option<(usize, usize)> = None;
    let mut frames_started = 0;
    let (mut compared, mut late) = (0u64, 0u64);
    loop {
        let edge = b.approach();
        match edge {
            Edge::Sys => {
                late += b.get("late");
                let cmd = (b.get("cmd_valid") == 1).then(|| {
                    (
                        b.get("cmd_we") == 1,
                        n32(us(b.get("cmd_addr"))),
                        n32(us(b.get("cmd_len"))),
                    )
                });
                let ready = mem.ready;
                let (valid, data, last) = mem.cycle(b.sys_cycles, cmd);
                b.set("cmd_ready", 1, u64::from(ready));
                b.set("rd_valid", 1, u64::from(valid));
                b.set("rd_data", 16, u64::from(data));
                b.set("rd_last", 1, u64::from(last));
            }
            Edge::Pix => {
                // The pins now, for the position named before the last
                // edge; and the position being named now.
                let pins = [b.get("vga_r"), b.get("vga_g"), b.get("vga_b")];
                let (x, y) = (us(b.get("x")), us(b.get("y")));
                let de = b.get("de") == 1;
                if let Some((px, py)) = named {
                    // The second frame: the first is before any flip.
                    if frames_started == 2 {
                        let want = expected(ras, &cfg, &stored, true, [0; 3], px, py);
                        assert_eq!(pins, want.map(u64::from), "the pins for ({px}, {py})");
                        compared += 1;
                    }
                }
                named = de.then_some((x, y));
                if x == 0 && y == 0 {
                    frames_started += 1;
                }
            }
        }
        if frames_started == 3 {
            break;
        }
        b.fire(edge);
    }
    assert!(mem.error.is_none(), "{:?}", mem.error);
    assert_eq!(compared, 640 * 480, "every pixel of a frame");
    assert_eq!(late, 0);
}

// ---------------------------------------------------------------------------
// Deliberate faults
// ---------------------------------------------------------------------------

/// The checks above against the package with one thing wrong each time.
/// The faults are textual edits of the sources, applied in memory; each
/// must apply exactly once.
#[test]
fn the_bench_catches_deliberate_faults() {
    let picture = |fault: &Fault| -> String {
        let d = scanout(SMALL, true, GREY, Some(fault));
        whole_frames(&d, SMALL, true, IDLE, 2)
            .err()
            .unwrap_or_else(|| panic!("`{}` passes", fault.to))
    };
    // The chroma buffers swapped with the luma ones' rhythm: chroma a
    // line pair out on every other pair of lines.
    let e = picture(&Fault {
        from: "p_cbuf <= next_pic[1];",
        to: "p_cbuf <= next_pic[0];",
    });
    println!("chroma buffer: {e}");
    // The two samples of a word the wrong way round.
    let e = picture(&Fault {
        from: "y_hi ? l_word[15:8]  : l_word[7:0]",
        to: "y_hi ? l_word[7:0]  : l_word[15:8]",
    });
    println!("byte order: {e}");
    // The pipeline filled with one step too few: the picture a pixel
    // late.
    let e = picture(&Fault {
        from: "(prime != 5'd0) && (prime < 5'd5)",
        to: "(prime != 5'd0) && (prime < 5'd4)",
    });
    println!("pipeline fill: {e}");

    let pixels = converter_pixels();
    // The rounding left out.
    let d = converter(
        true,
        Some(&Fault {
            from: "KY * ys + 24'sd2048",
            to: "KY * ys",
        }),
    );
    let e = check_converter(&d, true, &pixels).expect_err("no rounding passes");
    println!("rounding: {e}");
    // The stream's parity never restarted at a line's start: after a
    // line of odd width every pixel takes its neighbour's chroma.
    let d = stream(
        true,
        Some(&Fault {
            from: "wire       is_odd = odd && !in_sol;",
            to: "wire       is_odd = odd;",
        }),
    );
    let e = check_stream(&d, true).expect_err("a parity that ignores in_sol passes");
    println!("in_sol: {e}");
    // The skid register never filled: a pixel taken during a stall lost.
    let d = stream(
        true,
        Some(&Fault {
            from: "skid_v <= 1'b1;",
            to: "skid_v <= 1'b0;",
        }),
    );
    let e = check_stream(&d, true).expect_err("a lost pixel passes");
    println!("skid: {e}");
    // One constant one count out, in the last of twelve fractional bits.
    let d = converter(
        true,
        Some(&Fault {
            from: "15'sd7343",
            to: "15'sd7344",
        }),
    );
    let e = check_converter(&d, true, &pixels).expect_err("a wrong constant passes");
    println!("KRV + 1: {e}");
}
