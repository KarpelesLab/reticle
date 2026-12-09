//! `ip/video/gpu2d`, the 2D GPU, in simulation.
//!
//! The GPU sits between three things this file models, each written from
//! `ip/video/gpu2d/README.md` and not from the RTL under test:
//!
//! * **the CPU**: a driver on the slave port that keeps its handshake
//!   (request held until `ready`), writes commands into a ring in memory
//!   and moves `CMD_TAIL`, and waits for interrupts;
//! * **the memory**: one master-port slave holding RAM, which answers a
//!   request after a number of clocks set by a *pace* — at random, or
//!   shaped like the board's 16-bit SDRAM behind a controller (see
//!   [`Pace::Sdram`] for exactly what that model is and is not) — and
//!   checks, every clock, that a request is held unchanged until it is
//!   answered, is in RAM, and reads only doublewords the test said the
//!   GPU may read;
//! * **the display client**: every pixel clock of the stream is decoded
//!   against the raster the parameters describe — every `de`, `hs`, `vs`,
//!   `sof` and `sol` — and every active pixel against the framebuffer as
//!   it was at the vertical blanking the frame was taken at.
//!
//! **A reference renderer** written from the README computes the whole
//! expected memory for every command. After a test's commands, every byte
//! of RAM — not only the destination — is compared with it, so a write
//! outside a rectangle is caught as surely as a wrong pixel inside it.
//!
//! The two clocks are simulated at 2500 to 3367 (100 MHz to 74.25 MHz),
//! or at the panel's assumed 100 to 62.4 MHz, so that their edges drift
//! through each other. A simulation has no metastability: what is shown
//! about the crossings is that the design is right for every *ordering*
//! of edges met.
//!
//! | Test | What it proves |
//! |------|----------------|
//! | `registers_say_what_they_are` | ID, VERSION, SIZE, PARAMS; every register's width and byte lanes; the same through a 32-bit slave port |
//! | `fills_clip_and_cover_every_lane` | random fills: every lane alignment, widths 0 to 70, rectangles off every edge, odd strides and bases, compared byte for byte |
//! | `copies_overlap_in_every_direction` | overlapping copies within one surface in all eight directions and none, wider than a row buffer so that segments are crossed, every alignment |
//! | `copy_key_leaves_the_destination` | the colour key, over copies that overlap and that do not |
//! | `scales_nearest_and_bilinear` | up and down, integer and not, 1 to 1, one pixel to many and many to one, clipped at the destination, key on nearest; both filters |
//! | `bad_commands_halt_and_reset_recovers` | each error code, ERR_AT, the interrupt, nothing written after; a reset, and the next commands right |
//! | `soft_reset_mid_blit_keeps_the_bus` | a reset while a request is out: nothing withdrawn, nothing after it, and the next commands right |
//! | `display_shows_every_pixel` | pan by every pixel phase, a stride wider than the line, wrap, display off, at one pixel a clock and one in two |
//! | `flips_only_at_vsync` | double buffering by FLIP with wait, the CPU committing at random instants: every frame whole and from one buffer, the flip in the frame after its commit |
//! | `scanout_margin_under_sdram_bandwidth` | 720-pixel lines at the panel's assumed timing, the blitter running flat out, the SDRAM-shaped memory: no line late, and the margin measured |
//! | `the_bench_catches_deliberate_faults` | each of the checks above fails on a planted fault |
//!
//! Nothing here has run on a part, and no panel has shown a picture.

#![cfg(all(feature = "verilog", feature = "sim"))]

mod jobs;

use std::collections::VecDeque;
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

fn sources() -> Vec<(String, String)> {
    let mut all = package("ip/memory/ram_wrapper");
    all.extend(package("ip/util/cdc_sync"));
    all.extend(package("ip/video/gpu2d"));
    all
}

/// A deliberate fault: `from` replaced by `to`, found exactly once so
/// that a fault that no longer applies fails loudly.
#[derive(Clone, Copy)]
struct Fault {
    from: &'static str,
    to: &'static str,
}

/// The raster and the build parameters a test runs with.
#[derive(Clone, Copy, Debug)]
struct Config {
    dw: u32,
    h: [u32; 4],
    v: [u32; 4],
    lines: u32,
    lb_pix: u32,
    border: u16,
}

impl Config {
    fn h_total(&self) -> u32 {
        self.h.iter().sum()
    }

    fn v_total(&self) -> u32 {
        self.v.iter().sum()
    }
}

/// A small raster for the drawing tests: 32 x 16 in 48 x 20.
const SMALL: Config = Config {
    dw: 64,
    h: [32, 4, 4, 8],
    v: [16, 1, 1, 2],
    lines: 2,
    lb_pix: 64,
    border: 0x1234,
};

fn design(cfg: Config, fault: Option<Fault>) -> Design {
    let mut all = sources();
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
    let params = [
        ("DW", cfg.dw),
        ("AW", 32),
        ("H_ACTIVE", cfg.h[0]),
        ("H_FP", cfg.h[1]),
        ("H_SYNC", cfg.h[2]),
        ("H_BP", cfg.h[3]),
        ("V_ACTIVE", cfg.v[0]),
        ("V_FP", cfg.v[1]),
        ("V_SYNC", cfg.v[2]),
        ("V_BP", cfg.v[3]),
        ("LINES", cfg.lines),
        ("LB_PIX", cfg.lb_pix),
        ("BORDER", u32::from(cfg.border)),
    ];
    let mut options = ElabOptions::new(Dialect::Verilog2005).with_top("gpu2d");
    let values: Vec<(&str, String)> = params.iter().map(|(n, v)| (*n, v.to_string())).collect();
    for (name, value) in &values {
        options = options.with_param(*name, value.as_str());
    }
    let refs: Vec<_> = files.iter().collect();
    let design = elaborate(&refs, &options, &mut diags);
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    design.expect("a design")
}

/// A small, deterministic generator.
#[derive(Clone)]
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

    fn range(&mut self, lo: i64, hi: i64) -> i64 {
        lo + i64::try_from(self.below(u64::try_from(hi - lo + 1).expect("a range"))).expect("small")
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }

    fn u16(&mut self) -> u16 {
        u16::try_from(self.next() >> 48).expect("sixteen bits")
    }
}

fn us(v: u64) -> usize {
    usize::try_from(v).expect("small")
}

fn i(v: u32) -> i64 {
    i64::from(v)
}

// ---------------------------------------------------------------------------
// Surfaces, commands and the reference renderer (README.md, "Commands")
// ---------------------------------------------------------------------------

const RAM_BASE: u64 = 0x8000_0000;
const RAM_SIZE: usize = 1 << 20;

#[derive(Clone, Copy, Debug)]
struct Surface {
    base: u64,
    stride: u32,
    w: u32,
    h: u32,
}

#[derive(Clone, Copy, Debug)]
struct Rect {
    x: i64,
    y: i64,
    w: i64,
    h: i64,
}

impl Rect {
    fn word(&self) -> u64 {
        let f = |v: i64| u64::try_from(v & 0xFFFF).expect("sixteen bits");
        f(self.x) | f(self.y) << 16 | f(self.w) << 32 | f(self.h) << 48
    }
}

#[derive(Clone, Debug)]
enum Cmd {
    Nop,
    Dst(Surface),
    Src(Surface),
    Fill(Rect, u16),
    Copy {
        dst: Rect,
        sx: i64,
        sy: i64,
        key: Option<u16>,
    },
    Scale {
        dst: Rect,
        src: Rect,
        bil: bool,
        key: Option<u16>,
    },
    Flip {
        base: u64,
        wait: bool,
    },
    WaitVsync,
    Fence(u32),
    Raw(Vec<u64>),
}

fn surface_words(op: u64, s: &Surface) -> Vec<u64> {
    vec![
        op | (s.base & 0xFFFF_FFFF) << 32,
        u64::from(s.stride) | u64::from(s.w) << 16 | u64::from(s.h) << 32,
    ]
}

impl Cmd {
    fn words(&self) -> Vec<u64> {
        let key = |k: Option<u16>| k.map_or(0, |c| 1 << 8 | u64::from(c) << 16);
        match self {
            Cmd::Nop => vec![0],
            Cmd::Dst(s) => surface_words(1, s),
            Cmd::Src(s) => surface_words(2, s),
            Cmd::Fill(r, c) => vec![3 | u64::from(*c) << 16, r.word()],
            Cmd::Copy {
                dst,
                sx,
                sy,
                key: k,
            } => vec![
                4 | key(*k),
                dst.word(),
                Rect {
                    x: *sx,
                    y: *sy,
                    w: 0,
                    h: 0,
                }
                .word(),
            ],
            Cmd::Scale {
                dst,
                src,
                bil,
                key: k,
            } => vec![5 | key(*k) | u64::from(*bil) << 9, dst.word(), src.word()],
            Cmd::Flip { base, wait } => vec![6 | u64::from(*wait) << 8 | base << 32],
            Cmd::WaitVsync => vec![7],
            Cmd::Fence(v) => vec![8 | u64::from(*v) << 32],
            Cmd::Raw(w) => w.clone(),
        }
    }
}

/// The renderer's state: the surfaces, and what a command did.
#[derive(Clone, Copy, Debug, Default)]
struct RefState {
    dst: Option<Surface>,
    src: Option<Surface>,
}

/// An error a command stops the GPU with (README.md, "Errors").
#[derive(Clone, Copy, Debug, PartialEq)]
enum Halt {
    Opcode,
    Wide,
    Outside,
}

impl Halt {
    fn code(self) -> u64 {
        match self {
            Halt::Opcode => 1,
            Halt::Wide => 2,
            Halt::Outside => 3,
        }
    }
}

fn px(mem: &[u8], s: &Surface, x: i64, y: i64) -> u16 {
    let a = us(s.base - RAM_BASE) + us(u64::try_from(y * i(s.stride) + 2 * x).expect("inside"));
    u16::from_le_bytes([mem[a], mem[a + 1]])
}

fn put(mem: &mut [u8], s: &Surface, x: i64, y: i64, c: u16) {
    let a = us(s.base - RAM_BASE) + us(u64::try_from(y * i(s.stride) + 2 * x).expect("inside"));
    mem[a..a + 2].copy_from_slice(&c.to_le_bytes());
}

/// COPY's and FILL's clip (README.md, "Clipping"): both corners moved in
/// by the most either is off the top or left, then the size cut to what
/// fits both surfaces. FILL is the copy of a surface onto itself.
fn clip(d: &Surface, s: &Surface, r: Rect, sx: i64, sy: i64) -> Option<(Rect, i64, i64)> {
    let ox = 0.max(-r.x).max(-sx);
    let oy = 0.max(-r.y).max(-sy);
    let (dx, sx, dy, sy) = (r.x + ox, sx + ox, r.y + oy, sy + oy);
    let w = (r.w - ox).min(i(d.w) - dx).min(i(s.w) - sx);
    let h = (r.h - oy).min(i(d.h) - dy).min(i(s.h) - sy);
    (w > 0 && h > 0).then_some((Rect { x: dx, y: dy, w, h }, sx, sy))
}

/// The four neighbours' weights and positions of one destination
/// coordinate (README.md, "The arithmetic"): the top-left sample, whether
/// the next one is the same (clamped), and the 8-bit fraction.
fn sample(step: u64, i: i64, size: i64, bil: bool) -> (i64, bool, u64) {
    let u = i64::try_from(step / 2 + u64::try_from(i).expect("non-negative") * step).expect("fits");
    if !bil {
        return (u >> 16, true, 0);
    }
    let v = u - 32768;
    let x0 = v >> 16;
    let f = u64::try_from((v >> 8) & 255).expect("a byte");
    if v < 0 {
        (0, true, f)
    } else {
        (x0, x0 == size - 1, f)
    }
}

/// One channel by the README's formula.
fn blend(c: [u64; 4], fx: u64, fy: u64) -> u64 {
    (c[0] * (256 - fx) * (256 - fy)
        + c[1] * fx * (256 - fy)
        + c[2] * (256 - fx) * fy
        + c[3] * fx * fy
        + 32768)
        >> 16
}

/// One command on the expected memory. `Err` is the error it halts with.
fn render(mem: &mut [u8], st: &mut RefState, cmd: &Cmd, lb_pix: u32) -> Result<(), Halt> {
    match cmd {
        Cmd::Nop | Cmd::Flip { .. } | Cmd::WaitVsync | Cmd::Fence(_) => {}
        Cmd::Dst(s) => st.dst = Some(*s),
        Cmd::Src(s) => st.src = Some(*s),
        Cmd::Raw(w) => {
            if !matches!(w[0] & 0xFF, 0 | 7 | 8) {
                return Err(Halt::Opcode);
            }
        }
        Cmd::Fill(r, c) => {
            let d = st.dst.expect("a destination");
            if let Some((r, _, _)) = clip(&d, &d, *r, r.x, r.y) {
                for y in r.y..r.y + r.h {
                    for x in r.x..r.x + r.w {
                        put(mem, &d, x, y, *c);
                    }
                }
            }
        }
        Cmd::Copy { dst, sx, sy, key } => {
            let (d, s) = (st.dst.expect("a destination"), st.src.expect("a source"));
            if let Some((r, sx, sy)) = clip(&d, &s, *dst, *sx, *sy) {
                // As if the whole source were read first.
                let mut pix = Vec::new();
                for y in 0..r.h {
                    for x in 0..r.w {
                        pix.push(px(mem, &s, sx + x, sy + y));
                    }
                }
                for y in 0..r.h {
                    for x in 0..r.w {
                        let c = pix[us(u64::try_from(y * r.w + x).expect("index"))];
                        if Some(c) != *key {
                            put(mem, &d, r.x + x, r.y + y, c);
                        }
                    }
                }
            }
        }
        Cmd::Scale { dst, src, bil, key } => {
            let (d, s) = (st.dst.expect("a destination"), st.src.expect("a source"));
            if dst.w == 0 || dst.h == 0 || src.w == 0 || src.h == 0 {
                return Ok(());
            }
            if src.x < 0 || src.y < 0 || src.x + src.w > i(s.w) || src.y + src.h > i(s.h) {
                return Err(Halt::Outside);
            }
            if src.w > i(lb_pix) - 3 || src.h > 16383 {
                return Err(Halt::Wide);
            }
            let step_x =
                (u64::try_from(src.w).expect("w") << 16) / u64::try_from(dst.w).expect("w");
            let step_y =
                (u64::try_from(src.h).expect("h") << 16) / u64::try_from(dst.h).expect("h");
            let (i0, i1) = (0.max(-dst.x), dst.w.min(i(d.w) - dst.x));
            let (j0, j1) = (0.max(-dst.y), dst.h.min(i(d.h) - dst.y));
            let mut out = Vec::new();
            for j in j0..j1 {
                let (y0, ys, fy) = sample(step_y, j, src.h, *bil);
                let y1 = if ys { y0 } else { y0 + 1 };
                for ii in i0..i1 {
                    let (x0, xs, fx) = sample(step_x, ii, src.w, *bil);
                    let x1 = if xs { x0 } else { x0 + 1 };
                    let n = [
                        px(mem, &s, src.x + x0, src.y + y0),
                        px(mem, &s, src.x + x1, src.y + y0),
                        px(mem, &s, src.x + x0, src.y + y1),
                        px(mem, &s, src.x + x1, src.y + y1),
                    ];
                    if !*bil && Some(n[0]) == *key {
                        continue;
                    }
                    let ch = |sh: u32, m: u16| {
                        let c = n.map(|p| u64::from((p >> sh) & m));
                        u16::try_from(blend(c, fx, fy)).expect("a channel") << sh
                    };
                    out.push((dst.x + ii, dst.y + j, ch(11, 31) | ch(5, 63) | ch(0, 31)));
                }
            }
            for (x, y, c) in out {
                put(mem, &d, x, y, c);
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// The memory model
// ---------------------------------------------------------------------------

/// How fast the memory answers.
#[derive(Clone, Copy, Debug)]
enum Pace {
    /// Answers once `min` clocks have passed, then each clock with a
    /// chance of `stall` percent of waiting another.
    Random { min: u32, stall: u64 },
    /// Shaped like the board's W9825G6KH (16 bits, 100 MHz) behind a
    /// controller that a 64-bit request/ready port reaches through a
    /// bridge. **This is a model of the bandwidth, not of `sdram_burst`**:
    ///
    /// * a doubleword is four 16-bit words: 4 clocks of data;
    /// * a request that continues the one before it (the next doubleword,
    ///   same direction, asked for within 4 clocks of the last transfer)
    ///   is answered 4 clocks after that transfer: the bridge keeps the
    ///   burst going, reading ahead or draining posted writes, so the
    ///   port's own gap between requests costs nothing;
    /// * any other read is answered 4 + 5 clocks after it is seen, for
    ///   the data, the CAS latency (3) and the controller (2); any other
    ///   write 4 + 1;
    /// * a request to a bank whose open row is another costs 4 more
    ///   (tRP + tRCD, 2 + 2 clocks at 100 MHz); rows are 1 KiB, banks the
    ///   next two address bits (`sdram_burst`'s {row, bank, column});
    /// * every 780 clocks (7.8 µs) a refresh takes 8 clocks, closes every
    ///   row and ends any burst;
    /// * another master (the CPU) holds the memory for `other` percent of
    ///   all clocks, in accesses of 10 clocks begun at random, each
    ///   ending any burst and closing a row;
    /// * while the memory is busy with a refresh or the other master, a
    ///   waiting request's answer moves a clock later for each clock.
    Sdram { other: u64 },
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Req {
    addr: u64,
    we: bool,
    wdata: u64,
    be: u64,
}

struct Memory {
    ram: Vec<u8>,
    /// One bit a doubleword: the GPU may read it.
    readable: Vec<bool>,
    pace: Pace,
    rng: Rng,
    pending: Option<Req>,
    /// Clocks the pending request has waited, and what it costs; for the
    /// SDRAM model, the clock it is due instead.
    waited: u32,
    cost: u32,
    due: u64,
    // The SDRAM model's state.
    last: Option<(u64, bool, u64)>,
    rows: [Option<u64>; 4],
    busy_until: u64,
    next_refresh: u64,
    // Counts.
    reads: u64,
    writes: u64,
    error: Option<String>,
}

impl Memory {
    fn new(pace: Pace, seed: u64) -> Memory {
        let mut rng = Rng(seed | 1);
        let ram = (0..RAM_SIZE).map(|_| (rng.next() >> 56) as u8).collect();
        Memory {
            ram,
            readable: vec![false; RAM_SIZE / 8],
            pace,
            rng,
            pending: None,
            waited: 0,
            cost: 0,
            due: 0,
            last: None,
            rows: [None; 4],
            busy_until: 0,
            next_refresh: 780,
            reads: 0,
            writes: 0,
            error: None,
        }
    }

    /// Lets the GPU read the doublewords holding bytes `a .. a + n`.
    fn allow(&mut self, a: u64, n: u64) {
        let lo = us((a - RAM_BASE) / 8);
        let hi = us((a - RAM_BASE + n).div_ceil(8));
        for w in &mut self.readable[lo..hi] {
            *w = true;
        }
    }

    fn allow_surface(&mut self, s: &Surface) {
        self.allow(s.base, u64::from(s.stride) * u64::from(s.h));
    }

    /// The clock the SDRAM model answers a request first seen at `now`.
    fn sdram_due(&mut self, r: &Req, now: u64) -> u64 {
        let off = r.addr - RAM_BASE;
        let bank = us((off >> 10) & 3);
        let row = off >> 12;
        let open = self.rows[bank] == Some(row);
        self.rows[bank] = Some(row);
        match self.last {
            Some((a, we, t)) if a + 8 == r.addr && we == r.we && now <= t + 4 && open => {
                now.max(t + 4)
            }
            _ => now + 3 + if r.we { 1 } else { 5 } + if open { 0 } else { 4 },
        }
    }

    /// The memory's clock: the request the GPU presents (if any) and
    /// whether it is answered at this edge, and with what.
    fn cycle(&mut self, now: u64, req: Option<Req>) -> Result<Option<u64>, String> {
        if let Pace::Sdram { other } = self.pace {
            if now >= self.next_refresh {
                self.next_refresh += 780;
                self.busy_until = self.busy_until.max(now) + 8;
                self.rows = [None; 4];
                self.last = None;
            }
            // Begun with a chance q a free clock, a 10-clock access keeps
            // the memory busy 10q / (1 + 10q) of the time: `other` percent
            // for q = other / (10 (100 - other)).
            if now >= self.busy_until && self.rng.below(10 * (100 - other)) < other {
                self.busy_until = now + 10;
                self.rows[us(self.rng.below(4))] = None;
                self.last = None;
            }
        }
        let Some(r) = req else {
            if self.pending.is_some() {
                return Err(format!("clock {now}: a request was withdrawn before ready"));
            }
            return Ok(None);
        };
        match self.pending {
            Some(p) if p != r => {
                return Err(format!(
                    "clock {now}: a request changed before ready: {p:x?} became {r:x?}"
                ));
            }
            Some(_) => self.waited += 1,
            None => {
                let off = r
                    .addr
                    .checked_sub(RAM_BASE)
                    .filter(|o| *o + 8 <= RAM_SIZE as u64);
                let Some(off) = off else {
                    return Err(format!("clock {now}: {:#x} is not RAM", r.addr));
                };
                if r.addr % 8 != 0 {
                    return Err(format!("clock {now}: {:#x} is not aligned", r.addr));
                }
                if !r.we && !self.readable[us(off / 8)] {
                    return Err(format!(
                        "clock {now}: a read of {:#x}, which the GPU had no business reading",
                        r.addr
                    ));
                }
                self.pending = Some(r);
                self.waited = 0;
                match self.pace {
                    Pace::Random { min, .. } => self.cost = min,
                    Pace::Sdram { .. } => self.due = self.sdram_due(&r, now),
                }
            }
        }
        let answer = match self.pace {
            Pace::Random { stall, .. } => self.waited >= self.cost && !self.rng.chance(stall),
            Pace::Sdram { .. } => {
                if now < self.busy_until {
                    self.due += 1;
                }
                now >= self.due && now >= self.busy_until
            }
        };
        if !answer {
            return Ok(None);
        }
        self.pending = None;
        self.last = Some((r.addr, r.we, now));
        let base = us(r.addr - RAM_BASE);
        if r.we {
            for lane in 0..8 {
                if r.be >> lane & 1 != 0 {
                    self.ram[base + lane] = r.wdata.to_le_bytes()[lane];
                }
            }
            self.writes += 1;
            Ok(Some(0))
        } else {
            self.reads += 1;
            let mut b = [0u8; 8];
            b.copy_from_slice(&self.ram[base..base + 8]);
            Ok(Some(u64::from_le_bytes(b)))
        }
    }
}

// ---------------------------------------------------------------------------
// The display client
// ---------------------------------------------------------------------------

/// What the display was showing a frame with: the active configuration,
/// read at the vertical blanking it was taken at.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Scan {
    en: bool,
    base: u64,
    stride: u64,
    whi: u64,
    wsz: u64,
    wrap: bool,
}

/// The expected frame for a configuration and a memory.
fn frame_of(cfg: &Config, scan: &Scan, mem: &[u8]) -> Vec<u16> {
    let (w, h) = (us(u64::from(cfg.h[0])), us(u64::from(cfg.v[0])));
    if !scan.en {
        return vec![cfg.border; w * h];
    }
    let mut out = Vec::with_capacity(w * h);
    let mut la = scan.base;
    for _ in 0..h {
        for x in 0..w {
            let a = us(la - RAM_BASE) + 2 * x;
            out.push(u16::from_le_bytes([mem[a], mem[a + 1]]));
        }
        la += scan.stride;
        if scan.wrap && la >= scan.whi {
            la -= scan.wsz;
        }
    }
    out
}

#[derive(Default)]
struct Video {
    /// Pixel clocks since the first start of frame.
    k: Option<u64>,
    /// Frames queued by vertical blankings, waiting for their start.
    queue: VecDeque<(Scan, Vec<u16>)>,
    /// The frame being shown.
    current: Option<(Scan, Vec<u16>)>,
    /// Frames whose every pixel was compared, with what they showed.
    frames: Vec<(Scan, Vec<u16>)>,
    pixels: u64,
    /// Count wrong pixels instead of stopping at the first: for runs
    /// that measure how late lines are, whose pixels are then wrong.
    tolerate: bool,
    wrong: u64,
    error: Option<String>,
}

// ---------------------------------------------------------------------------
// The bench
// ---------------------------------------------------------------------------

const SYS_PERIOD: u64 = 2500;
const PIX_PERIOD: u64 = 3367;

/// Register offsets (README.md, "Registers").
mod reg {
    pub(super) const ID: u32 = 0x00;
    pub(super) const VERSION: u32 = 0x04;
    pub(super) const CTRL: u32 = 0x08;
    pub(super) const STATUS: u32 = 0x0C;
    pub(super) const PEND: u32 = 0x10;
    pub(super) const EN: u32 = 0x14;
    pub(super) const CMD_BASE: u32 = 0x18;
    pub(super) const CMD_SIZE: u32 = 0x1C;
    pub(super) const CMD_HEAD: u32 = 0x20;
    pub(super) const CMD_TAIL: u32 = 0x24;
    pub(super) const FENCE: u32 = 0x28;
    pub(super) const ERR_AT: u32 = 0x2C;
    pub(super) const SCAN_CTRL: u32 = 0x30;
    pub(super) const SCAN_BASE: u32 = 0x34;
    pub(super) const SCAN_STRIDE: u32 = 0x38;
    pub(super) const SCAN_WLO: u32 = 0x3C;
    pub(super) const SCAN_WHI: u32 = 0x40;
    pub(super) const SCAN_CUR: u32 = 0x44;
    pub(super) const FRAMES: u32 = 0x48;
    pub(super) const UNDERRUNS: u32 = 0x4C;
    pub(super) const SIZE: u32 = 0x50;
    pub(super) const PARAMS: u32 = 0x54;
}

/// PEND bits.
const P_CMD: u64 = 1;
const P_VSYNC: u64 = 2;
const P_FLIP: u64 = 4;
const P_ERROR: u64 = 8;
const P_UNDER: u64 = 16;

/// Where the command ring lives in every test.
const RING: u64 = RAM_BASE + 0xF_0000;
const RING_SIZE: u64 = 0x800;

struct Pins {
    clk: NetHandle,
    pix_clk: NetHandle,
    pix_ce: NetHandle,
    s_req: NetHandle,
    s_we: NetHandle,
    s_addr: NetHandle,
    s_wdata: NetHandle,
    s_be: NetHandle,
    s_rdata: NetHandle,
    s_ready: NetHandle,
    m_req: NetHandle,
    m_we: NetHandle,
    m_addr: NetHandle,
    m_wdata: NetHandle,
    m_be: NetHandle,
    m_rdata: NetHandle,
    m_ready: NetHandle,
    irq: NetHandle,
    de: NetHandle,
    hs: NetHandle,
    vs: NetHandle,
    sof: NetHandle,
    sol: NetHandle,
    pixel: NetHandle,
    vsync: NetHandle,
    a_en: NetHandle,
    a_base: NetHandle,
    a_stride: NetHandle,
    a_whi: NetHandle,
    a_wsz: NetHandle,
    a_wrap: NetHandle,
}

/// What the scanout margin probe saw.
#[derive(Default)]
struct Margin {
    /// The clock each line of the current frame was wholly fetched.
    done_at: Vec<Option<u64>>,
    /// For each due line: clocks between its last word and its deadline.
    slack: Vec<i64>,
    /// Lines fetched ahead of the one due, at each deadline.
    ahead: Vec<i64>,
    late: u64,
    fl: u64,
    /// Clocks each line's fetch took, from the scanout's first request
    /// for it to its last word.
    fetch: Vec<u64>,
    started: Option<u64>,
    busy: bool,
    /// A frame's restart has been seen: every line from here is timed.
    armed: bool,
    /// The GPU's own count of late lines when the probe armed.
    unders0: u64,
    // The probes.
    busy_net: Option<NetHandle>,
    fl_net: Option<NetHandle>,
    ev_hit: Option<NetHandle>,
    ev_line: Option<NetHandle>,
}

struct Bench<'d> {
    sim: Simulator<'d>,
    p: Pins,
    cfg: Config,
    now: u64,
    next_sys: u64,
    next_pix: u64,
    periods: (u64, u64),
    /// `clk` cycles so far.
    cyc: u64,
    /// `pix_ce` pattern: high one pixel clock in this many.
    ce_every: u64,
    pix_n: u64,
    ce_was: bool,
    mem: Memory,
    /// The CPU's access in progress: (offset, we, data, be).
    access: Option<(u32, bool, u64, u64)>,
    done: Option<u64>,
    video: Video,
    margin: Option<Margin>,
    /// Transfers on the master port by who asked (scanout, engine).
    xfers: [u64; 2],
}

fn get(sim: &Simulator<'_>, n: NetHandle, what: &str) -> u64 {
    sim.get(n)
        .to_u64()
        .unwrap_or_else(|| panic!("{what} holds x or z"))
}

impl<'d> Bench<'d> {
    fn new(design: &'d Design, cfg: Config, pace: Pace, seed: u64) -> Bench<'d> {
        Bench::with_periods(design, cfg, pace, seed, (SYS_PERIOD, PIX_PERIOD))
    }

    fn with_periods(
        design: &'d Design,
        cfg: Config,
        pace: Pace,
        seed: u64,
        periods: (u64, u64),
    ) -> Bench<'d> {
        let sim = Simulator::new(design, SimOptions::default())
            .unwrap_or_else(|d| panic!("cannot simulate: {} problem(s)", d.len()));
        let n = |name: &str| {
            let path = format!("{}.{name}", sim.top_name());
            sim.net(&path).unwrap_or_else(|| panic!("no net {path}"))
        };
        let p = Pins {
            clk: n("clk"),
            pix_clk: n("pix_clk"),
            pix_ce: n("pix_ce"),
            s_req: n("s_req"),
            s_we: n("s_we"),
            s_addr: n("s_addr"),
            s_wdata: n("s_wdata"),
            s_be: n("s_be"),
            s_rdata: n("s_rdata"),
            s_ready: n("s_ready"),
            m_req: n("m_req"),
            m_we: n("m_we"),
            m_addr: n("m_addr"),
            m_wdata: n("m_wdata"),
            m_be: n("m_be"),
            m_rdata: n("m_rdata"),
            m_ready: n("m_ready"),
            irq: n("irq"),
            de: n("vid_de"),
            hs: n("vid_hs"),
            vs: n("vid_vs"),
            sof: n("vid_sof"),
            sol: n("vid_sol"),
            pixel: n("vid_pixel"),
            vsync: n("u_scan.vsync"),
            a_en: n("u_scan.a_en"),
            a_base: n("u_scan.a_base"),
            a_stride: n("u_scan.a_stride"),
            a_whi: n("u_scan.a_whi"),
            a_wsz: n("u_scan.a_wsz"),
            a_wrap: n("u_scan.a_wrap"),
        };
        let mut b = Bench {
            sim,
            p,
            cfg,
            now: 0,
            next_sys: periods.0,
            next_pix: periods.1 + 700,
            periods,
            cyc: 0,
            ce_every: 1,
            pix_n: 0,
            ce_was: false,
            mem: Memory::new(pace, seed),
            access: None,
            done: None,
            video: Video::default(),
            margin: None,
            xfers: [0; 2],
        };
        let dw = cfg.dw;
        let rst_n = b.n("rst_n");
        let pix_rst_n = b.n("pix_rst_n");
        for (n, w) in [
            (b.p.s_req, 1),
            (b.p.s_we, 1),
            (b.p.s_addr, 12),
            (b.p.s_wdata, dw),
            (b.p.s_be, dw / 8),
            (b.p.m_rdata, 64),
            (b.p.m_ready, 1),
            (b.p.clk, 1),
            (b.p.pix_clk, 1),
            (b.p.pix_ce, 1),
            (rst_n, 1),
            (pix_rst_n, 1),
        ] {
            b.sim.set(n, Logic::from_u64(0, w));
        }
        b.sim.run_for(10);
        b.sim.set(rst_n, Logic::from_u64(1, 1));
        b.sim.set(pix_rst_n, Logic::from_u64(1, 1));
        b.sim.set(b.p.pix_ce, Logic::from_u64(1, 1));
        b.sim.run_for(10);
        b.now = 20;
        // The first frame after reset is shown with the display off.
        let off = Scan {
            en: false,
            base: 0,
            stride: 0,
            whi: 0,
            wsz: 0,
            wrap: false,
        };
        b.video.queue.push_back((off, frame_of(&cfg, &off, &[])));
        b.mem.allow(RING, RING_SIZE);
        b
    }

    fn n(&self, name: &str) -> NetHandle {
        let path = format!("{}.{name}", self.sim.top_name());
        self.sim
            .net(&path)
            .unwrap_or_else(|| panic!("no net {path}"))
    }

    fn g(&self, n: NetHandle) -> u64 {
        get(&self.sim, n, "a net")
    }

    fn set(&mut self, n: NetHandle, w: u32, v: u64) {
        self.sim.set(n, Logic::from_u64(v, w));
    }

    /// Runs one edge of either clock. `Err` is a broken rule.
    fn step(&mut self) -> Result<(), String> {
        let sys = self.next_sys <= self.next_pix;
        let at = if sys { self.next_sys } else { self.next_pix };
        if at > self.now + 2 {
            self.sim.run_for(at - 2 - self.now);
            self.now = at - 2;
        }
        if sys {
            self.sys_before()?;
        } else {
            self.pix_before();
        }
        let clk = if sys { self.p.clk } else { self.p.pix_clk };
        self.sim.run_for(1);
        self.sim.set(clk, Logic::from_bool(true));
        self.sim.run_for(1);
        self.sim.set(clk, Logic::from_bool(false));
        self.sim.run_for(1);
        self.now += 3;
        if sys {
            self.next_sys += self.periods.0;
            self.cyc += 1;
            if self.done.is_some() {
                self.access = None;
            }
        } else {
            self.next_pix += self.periods.1;
        }
        if let Some(e) = self.mem.error.take().or_else(|| self.video.error.take()) {
            return Err(e);
        }
        Ok(())
    }

    /// Everything in `clk`'s domain before its edge.
    fn sys_before(&mut self) -> Result<(), String> {
        // The CPU's port.
        let dw = self.cfg.dw;
        let (sreq, swe, soff, swd, sbe) = match self.access {
            Some((o, we, wd, be)) => (1, u64::from(we), u64::from(o), wd, be),
            None => (0, 0, 0, 0, 0),
        };
        self.set(self.p.s_req, 1, sreq);
        self.set(self.p.s_we, 1, swe);
        self.set(self.p.s_addr, 12, soff);
        self.set(self.p.s_wdata, dw, swd);
        self.set(self.p.s_be, dw / 8, sbe);
        self.set(self.p.m_ready, 1, 0);
        self.sim.run_for(1);
        self.done = None;
        if self.access.is_some() && self.g(self.p.s_ready) != 0 {
            self.done = Some(self.g(self.p.s_rdata));
        }

        // The memory's port.
        let req = (self.g(self.p.m_req) != 0).then(|| Req {
            addr: self.g(self.p.m_addr),
            we: self.g(self.p.m_we) != 0,
            wdata: if self.g(self.p.m_we) != 0 {
                self.g(self.p.m_wdata)
            } else {
                0
            },
            be: self.g(self.p.m_be),
        });
        if let Some(v) = self.mem.cycle(self.cyc, req)? {
            self.set(self.p.m_rdata, 64, v);
            self.set(self.p.m_ready, 1, 1);
            let who = usize::from(self.g(self.n_grant()) & 2 != 0);
            self.xfers[who] += 1;
        }

        // A vertical blanking: the frame to come, as memory is now.
        if self.g(self.p.vsync) != 0 {
            let scan = Scan {
                en: self.g(self.p.a_en) != 0,
                base: self.g(self.p.a_base) << 1,
                stride: self.g(self.p.a_stride) << 3,
                whi: self.g(self.p.a_whi) << 3,
                wsz: self.g(self.p.a_wsz) << 3,
                wrap: self.g(self.p.a_wrap) != 0,
            };
            let frame = frame_of(&self.cfg, &scan, &self.mem.ram);
            self.video.queue.push_back((scan, frame));
        }
        if self.margin.is_some() {
            self.probe_margin();
        }
        Ok(())
    }

    fn n_grant(&self) -> NetHandle {
        self.n("u_arb.grant")
    }

    /// The margin probe: when each line was wholly fetched, and how long
    /// before it was due.
    fn probe_margin(&mut self) {
        let mut m = self.margin.take().expect("a probe");
        let fl_net = *m.fl_net.get_or_insert_with(|| self.n("u_scan.fl"));
        let ev_hit = *m.ev_hit.get_or_insert_with(|| self.n("u_scan.ev_hit"));
        let ev_line = *m.ev_line.get_or_insert_with(|| self.n("u_scan.ev_line"));
        let busy_net = *m.busy_net.get_or_insert_with(|| self.n("u_scan.busy"));
        let busy = self.g(busy_net) != 0;
        if busy && !m.busy {
            m.started = Some(self.cyc);
        }
        m.busy = busy;
        let fl = self.g(fl_net);
        let va = u64::from(self.cfg.v[0]);
        if m.done_at.len() != us(va) {
            m.done_at = vec![None; us(va)];
        }
        if fl == 0 && m.fl != 0 {
            m.done_at = vec![None; us(va)];
            if !m.armed {
                m.unders0 = self.g(self.n("unders"));
            }
            m.armed = true;
        }
        if fl == m.fl + 1 && m.armed {
            m.done_at[us(m.fl)] = Some(self.cyc);
            if let Some(t) = m.started.take() {
                m.fetch.push(self.cyc - t);
            }
        }
        m.fl = fl;
        if self.g(ev_hit) != 0 {
            let e = self.g(ev_line);
            let due = if e + 1 < va {
                Some(e + 1)
            } else if e == u64::from(self.cfg.v_total()) - 1 {
                Some(0)
            } else {
                None
            };
            if let Some(n) = due
                && m.armed
                && self.g(self.p.a_en) != 0
            {
                match m.done_at[us(n)] {
                    Some(t) => m.slack.push(i64::try_from(self.cyc - t).expect("small")),
                    None => {
                        m.late += 1;
                        m.slack.push(-1);
                    }
                }
                m.ahead
                    .push(i64::try_from(fl).expect("small") - i64::try_from(n).expect("small"));
            }
        }
        self.margin = Some(m);
    }

    /// Everything in `pix_clk`'s domain before its edge: the stream the
    /// last edge produced, if it was a pixel's, and this edge's enable.
    fn pix_before(&mut self) {
        if self.ce_was {
            self.sample();
        }
        self.pix_n += 1;
        let ce = self.pix_n.is_multiple_of(self.ce_every);
        self.set(self.p.pix_ce, 1, u64::from(ce));
        self.ce_was = ce;
    }

    fn sample(&mut self) {
        let de = self.g(self.p.de) != 0;
        let hs = self.g(self.p.hs) != 0;
        let vs = self.g(self.p.vs) != 0;
        let sof = self.g(self.p.sof) != 0;
        let sol = self.g(self.p.sol) != 0;
        let pixel = u16::try_from(self.g(self.p.pixel)).expect("sixteen bits");
        let cfg = self.cfg;
        let v = &mut self.video;
        if v.error.is_some() {
            return;
        }
        if v.k.is_none() {
            if !sof {
                return;
            }
            v.k = Some(0);
        }
        let k = v.k.expect("started");
        let (ht, vt) = (u64::from(cfg.h_total()), u64::from(cfg.v_total()));
        let (hp, vp) = (k % ht, (k / ht) % vt);
        let [ha, hfp, hsw, _] = cfg.h.map(u64::from);
        let [va, vfp, vsw, _] = cfg.v.map(u64::from);
        let want_de = hp < ha && vp < va;
        let want_hs = hp >= ha + hfp && hp < ha + hfp + hsw;
        let want_vs = vp >= va + vfp && vp < va + vfp + vsw;
        let want_sof = hp == 0 && vp == 0;
        let want_sol = hp == 0 && vp < va;
        // The syncs are active low at the parameters the tests use.
        let got = (de, !hs, !vs, sof, sol);
        let want = (want_de, want_hs, want_vs, want_sof, want_sol);
        if got != want {
            v.error = Some(format!(
                "pixel clock {k} ({hp}, {vp}): (de, hs, vs, sof, sol) {got:?}, not {want:?}"
            ));
            return;
        }
        if want_sof {
            if let Some(f) = v.current.take() {
                v.frames.push(f);
            }
            match v.queue.pop_front() {
                Some(f) => v.current = Some(f),
                None => {
                    v.error = Some(format!(
                        "a frame began at pixel clock {k} with no vsync before it"
                    ));
                    return;
                }
            }
            if !v.queue.is_empty() {
                v.error = Some(format!("two vsyncs before the frame at pixel clock {k}"));
                return;
            }
        }
        if de {
            let (_, frame) = v.current.as_ref().expect("a frame");
            let want = frame[us(vp * ha + hp)];
            if pixel != want && v.tolerate {
                v.wrong += 1;
            } else if pixel != want {
                v.error = Some(format!(
                    "frame {}: pixel ({hp}, {vp}) is {pixel:#06x}, not {want:#06x}",
                    v.frames.len()
                ));
                return;
            }
            v.pixels += 1;
        }
        v.k = Some(k + 1);
    }

    fn sys_cycle(&mut self) -> Result<(), String> {
        let c = self.cyc;
        while self.cyc == c {
            self.step()?;
        }
        Ok(())
    }

    fn idle(&mut self, cycles: u64) -> Result<(), String> {
        for _ in 0..cycles {
            self.sys_cycle()?;
        }
        Ok(())
    }

    /// One register access, start to finish.
    fn access(&mut self, off: u32, we: bool, data: u64, be: u64) -> Result<u64, String> {
        self.access = Some((off, we, data, be));
        loop {
            self.sys_cycle()?;
            if let Some(v) = self.done {
                return Ok(v);
            }
        }
    }

    /// A 32-bit register: on a 64-bit port the doubleword's half its
    /// offset names, under that half's lanes.
    fn rd(&mut self, off: u32) -> Result<u64, String> {
        if self.cfg.dw == 64 {
            let hi = off & 4 != 0;
            let v = self.access(off & !7, false, 0, if hi { 0xF0 } else { 0x0F })?;
            Ok(if hi { v >> 32 } else { v & 0xFFFF_FFFF })
        } else {
            self.access(off, false, 0, 0xF)
        }
    }

    fn wr(&mut self, off: u32, v: u64) -> Result<(), String> {
        if self.cfg.dw == 64 {
            let hi = off & 4 != 0;
            let (d, be) = if hi { (v << 32, 0xF0) } else { (v, 0x0F) };
            self.access(off & !7, true, d, be).map(|_| ())
        } else {
            self.access(off, true, v, 0xF).map(|_| ())
        }
    }

    fn irq(&self) -> bool {
        self.g(self.p.irq) != 0
    }

    /// Waits for `irq`, at most `limit` clocks.
    fn wait_irq(&mut self, limit: u64) -> Result<(), String> {
        let from = self.cyc;
        while !self.irq() {
            self.sys_cycle()?;
            if self.cyc - from > limit {
                let st = self.rd(reg::STATUS)?;
                let pend = self.rd(reg::PEND)?;
                return Err(format!(
                    "no interrupt in {limit} clocks (STATUS {st:#x}, PEND {pend:#x})"
                ));
            }
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// The driver
// ---------------------------------------------------------------------------

/// A program's view: the ring, and the expected memory beside the real.
struct Driver {
    tail: u64,
    expect: Vec<u8>,
    st: RefState,
    lb_pix: u32,
    fence: u32,
    /// The first command the GPU will halt on, by the reference.
    halt: Option<Halt>,
}

impl Driver {
    fn new(b: &mut Bench<'_>) -> Result<Driver, String> {
        b.wr(reg::CMD_BASE, RING)?;
        b.wr(reg::CMD_SIZE, RING_SIZE)?;
        b.wr(reg::CMD_TAIL, 0)?;
        b.wr(reg::EN, P_CMD | P_ERROR)?;
        b.wr(reg::CTRL, 1)?;
        Ok(Driver {
            tail: 0,
            expect: b.mem.ram.clone(),
            st: RefState::default(),
            lb_pix: b.cfg.lb_pix,
            fence: 0,
            halt: None,
        })
    }

    /// Writes commands into the ring, waiting for room, and moves the
    /// tail once; the reference renders them as it goes.
    fn push(&mut self, b: &mut Bench<'_>, cmds: &[Cmd]) -> Result<(), String> {
        let words: Vec<u64> = cmds.iter().flat_map(Cmd::words).collect();
        assert!(
            (words.len() as u64) * 8 < RING_SIZE,
            "too many commands at once"
        );
        loop {
            let head = b.rd(reg::CMD_HEAD)?;
            let free = (head + RING_SIZE - self.tail - 8) % RING_SIZE;
            if free >= words.len() as u64 * 8 {
                break;
            }
            b.idle(20)?;
        }
        for w in words {
            let a = us(RING - RAM_BASE + self.tail);
            b.mem.ram[a..a + 8].copy_from_slice(&w.to_le_bytes());
            self.expect[a..a + 8].copy_from_slice(&w.to_le_bytes());
            self.tail = (self.tail + 8) % RING_SIZE;
        }
        for c in cmds {
            if self.halt.is_none()
                && let Err(h) = render(&mut self.expect, &mut self.st, c, self.lb_pix)
            {
                self.halt = Some(h);
            }
        }
        b.wr(reg::CMD_TAIL, self.tail)
    }

    /// A FENCE, and the wait for it; then every byte of memory compared.
    fn finish(&mut self, b: &mut Bench<'_>, limit: u64) -> Result<(), String> {
        self.fence += 1;
        let f = self.fence;
        self.push(b, &[Cmd::Fence(f)])?;
        loop {
            b.wait_irq(limit)?;
            let pend = b.rd(reg::PEND)?;
            if pend & P_ERROR != 0 {
                return Err(format!("the GPU halted: STATUS {:#x}", b.rd(reg::STATUS)?));
            }
            if pend & P_CMD != 0 {
                b.wr(reg::PEND, P_CMD)?;
                let got = b.rd(reg::FENCE)?;
                if got == u64::from(f) {
                    break;
                }
            }
        }
        self.compare(b)
    }

    fn compare(&self, b: &Bench<'_>) -> Result<(), String> {
        let bad: Vec<usize> = (0..RAM_SIZE)
            .filter(|&a| b.mem.ram[a] != self.expect[a])
            .collect();
        if let Some(&a) = bad.first() {
            return Err(format!(
                "{} bytes of memory differ; the first at {:#x}: {:#04x}, not {:#04x}",
                bad.len(),
                RAM_BASE + a as u64,
                b.mem.ram[a],
                self.expect[a]
            ));
        }
        Ok(())
    }
}

/// A surface whose bytes the GPU may read.
fn surface(b: &mut Bench<'_>, off: u64, stride: u32, w: u32, h: u32) -> Surface {
    let s = Surface {
        base: RAM_BASE + off,
        stride,
        w,
        h,
    };
    b.mem.allow_surface(&s);
    s
}

/// Turns the display on with a configuration, committed for the next
/// vertical blanking.
fn show(b: &mut Bench<'_>, base: u64, stride: u64, wrap: Option<(u64, u64)>) -> Result<(), String> {
    b.wr(reg::SCAN_BASE, base)?;
    b.wr(reg::SCAN_STRIDE, stride)?;
    let (lo, hi) = wrap.unwrap_or((0, 0));
    b.wr(reg::SCAN_WLO, lo)?;
    b.wr(reg::SCAN_WHI, hi)?;
    b.wr(reg::SCAN_CTRL, 3)
}

// ---------------------------------------------------------------------------
// The drawing tests
// ---------------------------------------------------------------------------

/// A destination and a source, with odd strides and a base that is not
/// doubleword aligned, the display reading a third.
fn drawing_bench(
    design: &Design,
    cfg: Config,
    pace: Pace,
    seed: u64,
) -> Result<(Bench<'_>, Driver, Surface, Surface), String> {
    let mut b = Bench::new(design, cfg, pace, seed);
    let d = surface(&mut b, 0x1002, 2 * 97 + 6, 97, 41);
    let s = surface(&mut b, 0x8006, 2 * 83 + 2, 83, 37);
    let fb = surface(&mut b, 0x2_0000, 64, 32, 16);
    let mut drv = Driver::new(&mut b)?;
    show(&mut b, fb.base, 64, None)?;
    drv.push(&mut b, &[Cmd::Dst(d), Cmd::Src(s)])?;
    Ok((b, drv, d, s))
}

fn fills(design: &Design, pace: Pace, seed: u64) -> Result<u64, String> {
    let (mut b, mut drv, _, _) = drawing_bench(design, SMALL, pace, seed)?;
    let mut rng = Rng(seed ^ 0x55);
    let mut n = 0;
    // Every lane alignment and width 0..9 along one row, then random
    // rectangles, many off an edge.
    let mut cmds = Vec::new();
    for x in 0..4 {
        for w in 0..10 {
            cmds.push(Cmd::Fill(
                Rect {
                    x: x + 12 * w,
                    y: x,
                    w,
                    h: 2,
                },
                rng.u16(),
            ));
        }
    }
    for _ in 0..40 {
        let r = Rect {
            x: rng.range(-20, 100),
            y: rng.range(-10, 45),
            w: rng.range(0, 70),
            h: rng.range(0, 12),
        };
        cmds.push(Cmd::Fill(r, rng.u16()));
    }
    // Wholly outside, and the largest rectangle there is.
    cmds.push(Cmd::Fill(
        Rect {
            x: -5,
            y: 3,
            w: 5,
            h: 4,
        },
        0xFFFF,
    ));
    cmds.push(Cmd::Fill(
        Rect {
            x: 97,
            y: 3,
            w: 5,
            h: 4,
        },
        0xFFFF,
    ));
    cmds.push(Cmd::Fill(
        Rect {
            x: -32768,
            y: -32768,
            w: 65535,
            h: 3,
        },
        0x0F0F,
    ));
    for chunk in cmds.chunks(20) {
        drv.push(&mut b, chunk)?;
        n += chunk.len() as u64;
    }
    drv.finish(&mut b, 200_000)?;
    eprintln!(
        "fills {pace:?}: {n} commands, {} clocks, {} reads, {} writes, {} frames, {} pixels",
        b.cyc,
        b.mem.reads,
        b.mem.writes,
        b.video.frames.len(),
        b.video.pixels
    );
    Ok(n)
}

#[test]
fn fills_clip_and_cover_every_lane() {
    let design = design(SMALL, None);
    let paces = [
        (Pace::Random { min: 0, stall: 0 }, 1),
        (Pace::Random { min: 1, stall: 40 }, 2),
    ];
    let results = jobs::map(&paces, |(pace, seed)| fills(&design, *pace, *seed));
    for r in results {
        let n = r.unwrap_or_else(|e| panic!("{e}"));
        assert!(n > 80);
    }
}

// ---------------------------------------------------------------------------
// Registers
// ---------------------------------------------------------------------------

fn registers(design: &Design, cfg: Config) -> Result<(), String> {
    let mut b = Bench::new(design, cfg, Pace::Random { min: 0, stall: 0 }, 3);
    let want = |name: &str, got: u64, want: u64| {
        if got == want {
            Ok(())
        } else {
            Err(format!("{name} reads {got:#x}, not {want:#x}"))
        }
    };
    want("ID", b.rd(reg::ID)?, 0x4750_3244)?;
    want("VERSION", b.rd(reg::VERSION)?, 1)?;
    want(
        "SIZE",
        b.rd(reg::SIZE)?,
        u64::from(cfg.v[0]) << 16 | u64::from(cfg.h[0]),
    )?;
    let lg = |v: u32| u64::from(v.trailing_zeros());
    want(
        "PARAMS",
        b.rd(reg::PARAMS)?,
        32 | lg(cfg.lb_pix) << 8 | lg(cfg.lines) << 12 | u64::from(cfg.dw) << 16,
    )?;
    // Every writable register holds the bits README.md says and no more.
    for (name, off, mask) in [
        ("EN", reg::EN, 0x1F),
        ("CMD_BASE", reg::CMD_BASE, 0xFFFF_FFF8),
        ("CMD_SIZE", reg::CMD_SIZE, 0xFFF8),
        ("CMD_TAIL", reg::CMD_TAIL, 0xFFF8),
        ("SCAN_BASE", reg::SCAN_BASE, 0xFFFF_FFFE),
        ("SCAN_STRIDE", reg::SCAN_STRIDE, 0xFFF8),
        ("SCAN_WLO", reg::SCAN_WLO, 0xFFFF_FFF8),
        ("SCAN_WHI", reg::SCAN_WHI, 0xFFFF_FFF8),
    ] {
        b.wr(off, 0xFFFF_FFFF)?;
        want(name, b.rd(off)?, mask)?;
        b.wr(off, 0)?;
        want(name, b.rd(off)?, 0)?;
    }
    // A byte lane at a time.
    let dw = cfg.dw;
    let (o, sh) = if dw == 64 {
        (reg::CMD_BASE & !7, 8 * (reg::CMD_BASE & 4))
    } else {
        (reg::CMD_BASE, 0)
    };
    b.access(o, true, 0x1234_5678u64 << sh, 0b0010 << (sh / 8))?;
    want("CMD_BASE after one lane", b.rd(reg::CMD_BASE)?, 0x5600)?;
    b.wr(reg::CMD_BASE, 0)?;
    // The read-only and the empty offsets ignore writes.
    for off in [
        reg::ID,
        reg::STATUS,
        reg::CMD_HEAD,
        reg::FENCE,
        reg::ERR_AT,
        reg::SIZE,
    ] {
        let before = b.rd(off)?;
        b.wr(off, 0xFFFF_FFFF)?;
        want("a read-only register", b.rd(off)?, before)?;
    }
    for off in [0x58, 0x5C, 0xFC, 0x100, 0x800, 0xFFC] {
        b.wr(off, 0xFFFF_FFFF)?;
        want(&format!("offset {off:#x}"), b.rd(off)?, 0)?;
    }
    // CTRL and SCAN_CTRL: what they keep.
    b.wr(reg::CTRL, 1)?;
    want("CTRL", b.rd(reg::CTRL)?, 1)?;
    b.wr(reg::CTRL, 0)?;
    b.wr(reg::SCAN_CTRL, 1)?;
    want("SCAN_CTRL", b.rd(reg::SCAN_CTRL)?, 1)?;
    // A 64-bit access reads two registers.
    if dw == 64 {
        want(
            "ID and VERSION",
            b.access(0, false, 0, 0xFF)?,
            1 << 32 | 0x4750_3244,
        )?;
    }
    // VSYNC pends every frame; EN gates irq; a write of ones clears.
    let frame = u64::from(cfg.h_total() * cfg.v_total()) * PIX_PERIOD / SYS_PERIOD + 10;
    b.idle(frame)?;
    want("PEND after a frame", b.rd(reg::PEND)? & P_VSYNC, P_VSYNC)?;
    if b.irq() {
        return Err("irq with EN zero".into());
    }
    b.wr(reg::EN, P_VSYNC)?;
    b.idle(2)?;
    if !b.irq() {
        return Err("no irq with VSYNC pending and enabled".into());
    }
    b.wr(reg::EN, 0)?;
    b.wr(reg::PEND, P_VSYNC)?;
    if b.rd(reg::PEND)? & P_VSYNC != 0 {
        return Err("VSYNC still pending after a write of one".into());
    }
    let f0 = b.rd(reg::FRAMES)?;
    b.idle(3 * frame)?;
    let f1 = b.rd(reg::FRAMES)?;
    if !(2..=4).contains(&(f1 - f0)) {
        return Err(format!("FRAMES went {f0} to {f1} in three frames"));
    }
    want("UNDERRUNS", b.rd(reg::UNDERRUNS)?, 0)?;
    Ok(())
}

#[test]
fn registers_say_what_they_are() {
    let cfgs = [SMALL, Config { dw: 32, ..SMALL }];
    let designs: Vec<Design> = cfgs.iter().map(|c| design(*c, None)).collect();
    let items: Vec<usize> = (0..cfgs.len()).collect();
    for r in jobs::map(&items, |&k| registers(&designs[k], cfgs[k])) {
        r.unwrap_or_else(|e| panic!("{e}"));
    }
}

// ---------------------------------------------------------------------------
// COPY
// ---------------------------------------------------------------------------

/// Overlapping copies within the destination surface in all eight
/// directions and in none, wide enough to cross row-buffer segments,
/// then copies between the two surfaces with clipping on either side.
fn copies(design: &Design, pace: Pace, seed: u64, key: bool) -> Result<u64, String> {
    let (mut b, mut drv, d, s) = drawing_bench(design, SMALL, pace, seed)?;
    let mut rng = Rng(seed ^ 0x77);
    let mut n = 0;
    let k = |rng: &mut Rng| key.then(|| 0x8000 | (rng.u16() & 7));
    // Some key-coloured pixels in both surfaces.
    if key {
        let mut cmds = Vec::new();
        for surf in [d, s] {
            cmds.push(Cmd::Dst(surf));
            for _ in 0..25 {
                let r = Rect {
                    x: rng.range(0, 80),
                    y: rng.range(0, 35),
                    w: rng.range(1, 9),
                    h: rng.range(1, 4),
                };
                cmds.push(Cmd::Fill(r, 0x8000 | (rng.u16() & 7)));
            }
        }
        cmds.push(Cmd::Dst(d));
        drv.push(&mut b, &cmds)?;
    }
    drv.push(&mut b, &[Cmd::Src(d)])?;
    for (dxs, dys) in [
        (1, 0),
        (-1, 0),
        (0, 1),
        (0, -1),
        (1, 1),
        (1, -1),
        (-1, 1),
        (-1, -1),
        (0, 0),
    ] {
        for _ in 0..2 {
            let w = rng.range(1, 90);
            let h = rng.range(1, 14);
            let sx = rng.range(0, 96 - w);
            let sy = rng.range(0, 40 - h);
            let (mx, my) = (rng.range(1, 7), rng.range(1, 5));
            let dst = Rect {
                x: sx + dxs * mx,
                y: sy + dys * my,
                w,
                h,
            };
            let key = k(&mut rng);
            drv.push(&mut b, &[Cmd::Copy { dst, sx, sy, key }])?;
            n += 1;
        }
    }
    // A band shifted by one pixel each way, wider than a segment.
    for dx in [1, -1] {
        let dst = Rect {
            x: 5 + dx,
            y: 7,
            w: 85,
            h: 3,
        };
        let key = k(&mut rng);
        drv.push(
            &mut b,
            &[Cmd::Copy {
                dst,
                sx: 5,
                sy: 7,
                key,
            }],
        )?;
        n += 1;
    }
    drv.push(&mut b, &[Cmd::Src(s)])?;
    for _ in 0..12 {
        let dst = Rect {
            x: rng.range(-30, 100),
            y: rng.range(-10, 45),
            w: rng.range(0, 95),
            h: rng.range(0, 12),
        };
        let (sx, sy) = (rng.range(-20, 85), rng.range(-8, 40));
        let key = k(&mut rng);
        drv.push(&mut b, &[Cmd::Copy { dst, sx, sy, key }])?;
        n += 1;
    }
    drv.finish(&mut b, 400_000)?;
    eprintln!(
        "copies {pace:?} key {key}: {n} copies, {} clocks, {} reads, {} writes, {} frames",
        b.cyc,
        b.mem.reads,
        b.mem.writes,
        b.video.frames.len()
    );
    Ok(n)
}

#[test]
fn copies_overlap_in_every_direction() {
    let design = design(SMALL, None);
    let runs = [
        (Pace::Random { min: 0, stall: 0 }, 11),
        (Pace::Random { min: 2, stall: 30 }, 12),
    ];
    for r in jobs::map(&runs, |(pace, seed)| copies(&design, *pace, *seed, false)) {
        r.unwrap_or_else(|e| panic!("{e}"));
    }
}

#[test]
fn copy_key_leaves_the_destination() {
    let design = design(SMALL, None);
    let runs = [
        (Pace::Random { min: 0, stall: 20 }, 21),
        (Pace::Random { min: 0, stall: 0 }, 22),
    ];
    for r in jobs::map(&runs, |(pace, seed)| copies(&design, *pace, *seed, true)) {
        r.unwrap_or_else(|e| panic!("{e}"));
    }
}

// ---------------------------------------------------------------------------
// SCALE
// ---------------------------------------------------------------------------

/// Source and destination sizes: up and down by integers and not, one
/// to one, one pixel to many and many to one, and the widest source a
/// 64-pixel row buffer takes.
const SCALES: &[(i64, i64, i64, i64)] = &[
    (7, 5, 16, 12),
    (16, 12, 7, 5),
    (13, 9, 5, 4),
    (1, 1, 9, 7),
    (9, 7, 1, 1),
    (37, 23, 37, 23),
    (20, 10, 41, 21),
    (41, 21, 20, 10),
    (61, 3, 61, 30),
    (3, 30, 30, 3),
    (10, 10, 30, 30),
];

fn scales(design: &Design, pace: Pace, seed: u64, bil: bool) -> Result<u64, String> {
    let (mut b, mut drv, d, s) = drawing_bench(design, SMALL, pace, seed)?;
    let mut rng = Rng(seed ^ 0x99);
    let mut n = 0;
    for &(sw, sh, dw, dh) in SCALES {
        let src = Rect {
            x: rng.range(0, 83 - sw),
            y: rng.range(0, 37 - sh),
            w: sw,
            h: sh,
        };
        let dst = Rect {
            x: rng.range(0, 97 - dw),
            y: rng.range(0, 41 - dh),
            w: dw,
            h: dh,
        };
        drv.push(
            &mut b,
            &[Cmd::Scale {
                dst,
                src,
                bil,
                key: None,
            }],
        )?;
        n += 1;
    }
    // Clipped at every edge of the destination.
    for (x, y) in [(-7, 3), (90, 3), (10, -6), (10, 37), (-9, -9), (93, 38)] {
        let src = Rect {
            x: 4,
            y: 2,
            w: 13,
            h: 9,
        };
        let dst = Rect { x, y, w: 20, h: 14 };
        drv.push(
            &mut b,
            &[Cmd::Scale {
                dst,
                src,
                bil,
                key: None,
            }],
        )?;
        n += 1;
    }
    // The key, which nearest honours and bilinear ignores, over a source
    // painted with key-coloured pixels.
    let mut cmds = vec![Cmd::Dst(s)];
    for _ in 0..20 {
        let r = Rect {
            x: rng.range(0, 30),
            y: rng.range(0, 20),
            w: rng.range(1, 6),
            h: rng.range(1, 4),
        };
        cmds.push(Cmd::Fill(r, 0x07E0));
    }
    cmds.push(Cmd::Dst(d));
    cmds.push(Cmd::Scale {
        dst: Rect {
            x: 3,
            y: 2,
            w: 50,
            h: 30,
        },
        src: Rect {
            x: 0,
            y: 0,
            w: 30,
            h: 20,
        },
        bil,
        key: Some(0x07E0),
    });
    drv.push(&mut b, &cmds)?;
    n += 1;
    drv.finish(&mut b, 600_000)?;
    eprintln!(
        "scales {pace:?} bilinear {bil}: {n} scales, {} clocks, {} reads, {} writes",
        b.cyc, b.mem.reads, b.mem.writes
    );
    Ok(n)
}

#[test]
fn scales_nearest_and_bilinear() {
    let design = design(SMALL, None);
    let runs = [
        (Pace::Random { min: 0, stall: 0 }, 31, false),
        (Pace::Random { min: 0, stall: 0 }, 32, true),
        (Pace::Random { min: 1, stall: 35 }, 33, true),
    ];
    for r in jobs::map(&runs, |(pace, seed, bil)| {
        scales(&design, *pace, *seed, *bil)
    }) {
        r.unwrap_or_else(|e| panic!("{e}"));
    }
}

// ---------------------------------------------------------------------------
// Errors and reset
// ---------------------------------------------------------------------------

/// One bad command between good ones: the GPU stops on it with its code
/// and ring offset, writes nothing after it, and a reset brings it back.
fn bad_command(design: &Design, bad: &Cmd, halt: Halt) -> Result<(), String> {
    let pace = Pace::Random { min: 0, stall: 10 };
    let (mut b, mut drv, d, s) = drawing_bench(design, SMALL, pace, 41)?;
    let fill = |x, y, c| Cmd::Fill(Rect { x, y, w: 20, h: 5 }, c);
    drv.push(&mut b, &[fill(1, 1, 0x1111)])?;
    let at = drv.tail;
    drv.push(&mut b, &[bad.clone(), fill(3, 9, 0x2222), Cmd::Fence(99)])?;
    if drv.halt != Some(halt) {
        return Err(format!(
            "the reference says {:?}, the test {halt:?}",
            drv.halt
        ));
    }
    b.wait_irq(100_000)?;
    let pend = b.rd(reg::PEND)?;
    if pend & P_ERROR == 0 || pend & P_CMD != 0 {
        return Err(format!("PEND {pend:#x} after a bad command"));
    }
    let status = b.rd(reg::STATUS)?;
    if status & 2 == 0 || (status >> 8) & 3 != halt.code() {
        return Err(format!("STATUS {status:#x} after {halt:?}"));
    }
    let err_at = b.rd(reg::ERR_AT)?;
    if err_at != at {
        return Err(format!("ERR_AT {err_at:#x}, not {at:#x}"));
    }
    b.idle(500)?;
    drv.compare(&b)?;
    // The reset: the ring starts again from 0.
    b.wr(reg::CTRL, 3)?;
    while b.rd(reg::CTRL)? & 2 != 0 {}
    let (st, head, tail) = (
        b.rd(reg::STATUS)?,
        b.rd(reg::CMD_HEAD)?,
        b.rd(reg::CMD_TAIL)?,
    );
    if st & 3 != 0 || head != 0 || tail != 0 {
        return Err(format!(
            "after the reset STATUS {st:#x}, CMD_HEAD {head:#x}, CMD_TAIL {tail:#x}"
        ));
    }
    b.wr(reg::PEND, P_ERROR)?;
    drv.tail = 0;
    drv.halt = None;
    drv.push(&mut b, &[Cmd::Dst(d), Cmd::Src(s), fill(5, 5, 0x3333)])?;
    drv.finish(&mut b, 100_000)
}

fn scale_cmd(src: Rect, bil: bool) -> Cmd {
    Cmd::Scale {
        dst: Rect {
            x: 0,
            y: 0,
            w: 10,
            h: 10,
        },
        src,
        bil,
        key: None,
    }
}

#[test]
fn bad_commands_halt_and_reset_recovers() {
    let design = design(SMALL, None);
    let r = |x, w| Rect { x, y: 0, w, h: 4 };
    let cases = [
        (Cmd::Raw(vec![0x42]), Halt::Opcode),
        (Cmd::Raw(vec![0xFFFF_FF10]), Halt::Opcode),
        (scale_cmd(r(80, 4), true), Halt::Outside),
        (scale_cmd(r(-1, 4), false), Halt::Outside),
        (scale_cmd(r(0, 62), false), Halt::Wide),
    ];
    for res in jobs::map(&cases, |(c, h)| bad_command(&design, c, *h)) {
        res.unwrap_or_else(|e| panic!("{e}"));
    }
}

#[test]
fn soft_reset_mid_blit_keeps_the_bus() {
    let design = design(SMALL, None);
    let run = || -> Result<(), String> {
        let pace = Pace::Random { min: 3, stall: 50 };
        let (mut b, mut drv, d, s) = drawing_bench(&design, SMALL, pace, 51)?;
        let whole = Rect {
            x: 0,
            y: 0,
            w: 97,
            h: 41,
        };
        drv.finish(&mut b, 100_000)?;
        let old = b.mem.ram.clone();
        // Not through the reference: what survives is checked by hand.
        let start = drv.tail;
        for (k, w) in Cmd::Fill(whole, 0xABCD).words().iter().enumerate() {
            let a = us(RING - RAM_BASE + start) + 8 * k;
            b.mem.ram[a..a + 8].copy_from_slice(&w.to_le_bytes());
        }
        b.wr(reg::CMD_TAIL, start + 16)?;
        // Wait for a write of the engine's to be out on the bus.
        let grant = b.n_grant();
        let mut spins = 0;
        while spins < 300 || !(b.g(b.p.m_req) != 0 && b.g(b.p.m_we) != 0 && b.g(grant) == 2) {
            b.sys_cycle()?;
            spins += 1;
        }
        b.wr(reg::CTRL, 3)?;
        while b.rd(reg::CTRL)? & 2 != 0 {}
        let writes = b.mem.writes;
        b.idle(2000)?;
        if b.mem.writes != writes {
            return Err("the engine wrote after its reset".into());
        }
        // Every pixel of the surface is the old one or the fill's; every
        // other byte outside the ring is the old one.
        let ring = us(RING - RAM_BASE)..us(RING - RAM_BASE + RING_SIZE);
        let mut done = 0;
        for (a, &was) in old.iter().enumerate().take(RAM_SIZE) {
            if ring.contains(&a) || b.mem.ram[a] == was {
                continue;
            }
            let off = (a as u64 + RAM_BASE).wrapping_sub(d.base);
            let inside =
                off < u64::from(d.stride) * u64::from(d.h) && off % u64::from(d.stride) < 2 * 97;
            let fill = 0xABCDu16.to_le_bytes()[us(off % 2)];
            if !inside || b.mem.ram[a] != fill {
                return Err(format!(
                    "byte {:#x} changed to {:#04x}",
                    a as u64 + RAM_BASE,
                    b.mem.ram[a]
                ));
            }
            done += 1;
        }
        if done == 0 || done >= 2 * 97 * 41 {
            return Err(format!(
                "the reset came after {done} bytes of the fill, not during it"
            ));
        }
        // Then the ring from 0 again, and everything right.
        drv.tail = 0;
        drv.expect = b.mem.ram.clone();
        let copy = Cmd::Copy {
            dst: Rect {
                x: 3,
                y: 2,
                w: 40,
                h: 9,
            },
            sx: 0,
            sy: 0,
            key: None,
        };
        drv.push(
            &mut b,
            &[Cmd::Dst(d), Cmd::Src(s), Cmd::Fill(whole, 0x1357), copy],
        )?;
        drv.finish(&mut b, 200_000)
    };
    run().unwrap_or_else(|e| panic!("{e}"));
}

// ---------------------------------------------------------------------------
// The display
// ---------------------------------------------------------------------------

/// The configuration the CPU committed, as the display should take it.
fn committed(base: u64, stride: u64, wrap: Option<(u64, u64)>, en: bool) -> Scan {
    let (lo, hi) = wrap.unwrap_or((0, 0));
    Scan {
        en,
        base,
        stride,
        whi: hi,
        wsz: hi.wrapping_sub(lo) & 0xFFFF_FFF8,
        wrap: hi > lo,
    }
}

fn display(design: &Design, ce_every: u64, seed: u64) -> Result<usize, String> {
    let cfg = SMALL;
    let mut b = Bench::new(design, cfg, Pace::Random { min: 0, stall: 30 }, seed);
    b.ce_every = ce_every;
    // A framebuffer of 20 lines of 56 pixels.
    let stride = 112;
    let fb = RAM_BASE + 0x3_0000;
    b.mem.allow(fb, stride * 21);
    let frame = u64::from(cfg.h_total() * cfg.v_total()) * PIX_PERIOD * ce_every / SYS_PERIOD;
    let mut checks = Vec::new();
    let mut set =
        |b: &mut Bench<'_>, base: u64, wrap: Option<(u64, u64)>, en: bool| -> Result<(), String> {
            b.wr(reg::PEND, P_FLIP)?;
            show(b, base, stride, wrap)?;
            if !en {
                b.wr(reg::SCAN_CTRL, 2)?;
            }
            let from = b.cyc;
            while b.rd(reg::PEND)? & P_FLIP == 0 {
                if b.cyc - from > 2 * frame + 100 {
                    return Err("no flip within two frames of a commit".into());
                }
            }
            if b.rd(reg::SCAN_CTRL)? & 2 != 0 {
                return Err("COMMIT still set after the flip".into());
            }
            let cur = b.rd(reg::SCAN_CUR)?;
            if en && cur != base {
                return Err(format!("SCAN_CUR {cur:#x}, not {base:#x}"));
            }
            let first = b.video.frames.len() + 2;
            b.idle(3 * frame)?;
            checks.push((
                first,
                b.video.frames.len(),
                committed(base, stride, wrap, en),
            ));
            Ok(())
        };
    // Aligned; panned by one, two and three pixels; down by lines; the
    // ring wrapping; and off.
    set(&mut b, fb, None, true)?;
    for px in 1..4 {
        set(&mut b, fb + 2 * px, None, true)?;
    }
    set(&mut b, fb + 3 * stride + 10, None, true)?;
    let wrap = Some((fb, fb + 20 * stride));
    set(&mut b, fb + 13 * stride, wrap, true)?;
    set(&mut b, fb + 19 * stride + 4, wrap, true)?;
    set(&mut b, fb, wrap, false)?;
    for (from, to, want) in &checks {
        if to <= from {
            return Err("no whole frame compared after a flip".into());
        }
        for (k, (scan, _)) in b.video.frames[*from..*to].iter().enumerate() {
            let scan = if want.en {
                *scan
            } else {
                Scan { en: false, ..*want }
            };
            if scan != *want {
                return Err(format!(
                    "frame {}: shown with {scan:x?}, committed {want:x?}",
                    from + k
                ));
            }
        }
    }
    let unders = b.rd(reg::UNDERRUNS)?;
    if unders != 0 {
        return Err(format!("{unders} lines late"));
    }
    eprintln!(
        "display, pix_ce one in {ce_every}: {} frames, {} pixels compared",
        b.video.frames.len(),
        b.video.pixels
    );
    Ok(b.video.frames.len())
}

#[test]
fn display_shows_every_pixel() {
    let design = design(SMALL, None);
    let runs = [(1, 61), (2, 62)];
    for r in jobs::map(&runs, |(ce, seed)| display(&design, *ce, *seed)) {
        let frames = r.unwrap_or_else(|e| panic!("{e}"));
        assert!(frames >= 24, "{frames} frames");
    }
}

/// Double buffering by the command list: draw into the back buffer,
/// FLIP to it with wait, draw into the other. Then the CPU committing
/// pans at random instants.
fn flips(design: &Design, seed: u64) -> Result<usize, String> {
    let cfg = SMALL;
    let mut b = Bench::new(design, cfg, Pace::Random { min: 0, stall: 25 }, seed);
    let bufs = [
        surface(&mut b, 0x4_0000, 64, 32, 16),
        surface(&mut b, 0x4_8000, 64, 32, 16),
    ];
    // Room to pan into: four lines more of each.
    b.mem.allow(bufs[0].base, 64 * 21);
    b.mem.allow(bufs[1].base, 64 * 21);
    let s = surface(&mut b, 0x8006, 2 * 83 + 2, 83, 37);
    let mut drv = Driver::new(&mut b)?;
    show(&mut b, bufs[0].base, 64, None)?;
    // WAIT_VSYNC waits for one each.
    let f0 = b.rd(reg::FRAMES)?;
    drv.push(
        &mut b,
        &[Cmd::Nop, Cmd::WaitVsync, Cmd::WaitVsync, Cmd::Nop],
    )?;
    drv.finish(&mut b, 100_000)?;
    let f1 = b.rd(reg::FRAMES)?;
    if f1 - f0 < 2 {
        return Err(format!("two WAIT_VSYNCs finished in {} frames", f1 - f0));
    }
    let mut rng = Rng(seed);
    // The picture each flip showed, with its buffer.
    let mut pictures: Vec<(u64, Vec<u16>)> = Vec::new();
    let pic = |mem: &[u8], buf: &Surface| -> Vec<u16> {
        (0..16)
            .flat_map(|y| (0..32).map(move |x| (x, y)))
            .map(|(x, y)| px(mem, buf, x, y))
            .collect()
    };
    for k in 0..8 {
        let back = bufs[(k + 1) % 2];
        let whole = Rect {
            x: 0,
            y: 0,
            w: 32,
            h: 16,
        };
        let mut cmds = vec![Cmd::Dst(back), Cmd::Src(s), Cmd::Fill(whole, rng.u16())];
        for _ in 0..3 {
            let src = Rect {
                x: rng.range(0, 60),
                y: rng.range(0, 20),
                w: rng.range(4, 20),
                h: rng.range(2, 15),
            };
            let dst = Rect {
                x: rng.range(-4, 28),
                y: rng.range(-4, 12),
                w: rng.range(4, 24),
                h: rng.range(2, 12),
            };
            let bil = rng.chance(50);
            cmds.push(Cmd::Scale {
                dst,
                src,
                bil,
                key: None,
            });
        }
        drv.push(&mut b, &cmds)?;
        pictures.push((back.base, pic(&drv.expect, &back)));
        drv.push(
            &mut b,
            &[Cmd::Flip {
                base: back.base,
                wait: true,
            }],
        )?;
    }
    drv.finish(&mut b, 400_000)?;
    let frame = u64::from(cfg.h_total() * cfg.v_total()) * PIX_PERIOD / SYS_PERIOD;
    b.idle(2 * frame)?;
    // Every frame shown is a whole picture: the last one flipped to its
    // buffer before the frame, in order.
    let mut next = 0;
    for (f, (scan, data)) in b.video.frames.iter().enumerate() {
        if !scan.en || (next == 0 && scan.base == bufs[0].base) {
            continue;
        }
        let k = pictures
            .iter()
            .position(|(base, p)| *base == scan.base && p == data)
            .ok_or_else(|| format!("frame {f} is not one of the finished pictures"))?;
        if k + 1 < next {
            return Err(format!("frame {f} went back to picture {k}"));
        }
        next = k + 1;
    }
    if next != pictures.len() {
        return Err(format!(
            "the last picture shown was {next} of {}",
            pictures.len()
        ));
    }
    // The CPU commits at random instants; a commit shows from the frame
    // after the vertical blanking that takes it, and stays.
    let mut seen = b.video.frames.len();
    let mut commits = 0;
    for _ in 0..6 {
        b.idle(rng.below(frame))?;
        let base = bufs[us(rng.below(2))].base + 2 * rng.below(4) + 64 * rng.below(4);
        b.wr(reg::SCAN_BASE, base)?;
        b.wr(reg::SCAN_CTRL, 3)?;
        while b.rd(reg::SCAN_CTRL)? & 2 != 0 {}
        b.idle(frame + frame / 2)?;
        let after = &b.video.frames[seen..];
        match after.iter().position(|(sc, _)| sc.base == base) {
            Some(p) if after[p..].iter().all(|(sc, _)| sc.base == base) => commits += 1,
            _ => return Err(format!("the commit of {base:#x} did not show and stay")),
        }
        seen = b.video.frames.len();
    }
    eprintln!(
        "flips: {} frames, {} pictures and {commits} commits, every frame whole",
        b.video.frames.len(),
        pictures.len()
    );
    Ok(b.video.frames.len())
}

#[test]
fn flips_only_at_vsync() {
    let design = design(SMALL, None);
    let seeds = [71, 72];
    for r in jobs::map(&seeds, |seed| flips(&design, *seed)) {
        let frames = r.unwrap_or_else(|e| panic!("{e}"));
        assert!(frames > 12, "{frames} frames");
    }
}

// ---------------------------------------------------------------------------
// The scanout's margin
// ---------------------------------------------------------------------------

/// The panel's line: 720 active pixels of 800, at 62.4 MHz, with
/// `clk` at 100 MHz (README.md, "The board"). The blanking is assumed,
/// as `frame_scanout`'s README assumes it; the panel's own belongs to
/// the DSI client. 24 active lines stand for the 1280: the margin is a
/// property of a line, and a whole 1280-line frame would cost a million
/// pixel clocks of simulation for nothing more.
fn panel(lines: u32) -> Config {
    Config {
        dw: 64,
        h: [720, 24, 16, 40],
        v: [24, 2, 1, 1],
        lines,
        lb_pix: 2048,
        border: 0,
    }
}

const PANEL_PERIODS: (u64, u64) = (10_000, 16_026);

/// What a margin run measured.
#[derive(Debug)]
struct MarginReport {
    lines: u32,
    other: u64,
    frames: usize,
    due: usize,
    late: u64,
    wrong: u64,
    min_slack: i64,
    avg_slack: i64,
    min_ahead: i64,
    fetch_max: u64,
    fetch_avg: u64,
    line_period: u64,
    scan_xfers: u64,
    engine_xfers: u64,
    clocks: u64,
}

/// The display showing a 720-pixel-wide framebuffer while the engine
/// fills, scales bilinearly and copies flat out in other surfaces, the
/// memory shaped like the board's SDRAM with another master taking
/// `other` percent of its clocks.
fn margin(
    design: &Design,
    lines: u32,
    other: u64,
    frames: usize,
    strict: bool,
) -> Result<MarginReport, String> {
    let cfg = panel(lines);
    let mut b = Bench::with_periods(design, cfg, Pace::Sdram { other }, 81, PANEL_PERIODS);
    b.video.tolerate = !strict;
    let fb = surface(&mut b, 0, 1440, 720, 24);
    let a = surface(&mut b, 0x1_0000, 1440, 720, 24);
    let small = surface(&mut b, 0x2_0000, 720, 360, 12);
    let mut drv = Driver::new(&mut b)?;
    show(&mut b, fb.base, 1440, None)?;
    let whole = Rect {
        x: 0,
        y: 0,
        w: 720,
        h: 24,
    };
    let work = [
        Cmd::Dst(a),
        Cmd::Src(small),
        Cmd::Fill(whole, 0x1234),
        Cmd::Scale {
            dst: whole,
            src: Rect {
                x: 0,
                y: 0,
                w: 360,
                h: 12,
            },
            bil: true,
            key: None,
        },
        Cmd::Src(a),
        Cmd::Copy {
            dst: Rect {
                x: 3,
                y: 1,
                w: 700,
                h: 22,
            },
            sx: 0,
            sy: 0,
            key: None,
        },
    ];
    // The display is on from the second frame; measure from the third.
    let line = u64::from(cfg.h_total()) * PANEL_PERIODS.1 / PANEL_PERIODS.0;
    while b.video.frames.len() < 2 {
        b.idle(200)?;
    }
    b.margin = Some(Margin::default());
    let (s0, e0) = (b.xfers[0], b.xfers[1]);
    let c0 = b.cyc;
    while b.video.frames.len() < 2 + frames {
        // Keep the engine's queue from running dry.
        if b.rd(reg::CMD_HEAD)? == drv.tail {
            drv.push(&mut b, &work)?;
        }
        b.idle(500)?;
    }
    let m = b.margin.take().expect("the probe");
    let pend = b.rd(reg::PEND)?;
    let unders = b.rd(reg::UNDERRUNS)? - m.unders0;
    if unders != m.late || (m.late > 0 && pend & P_UNDER == 0) {
        return Err(format!(
            "UNDERRUNS counted {unders} and PEND is {pend:#x}; the probe timed {} late",
            m.late
        ));
    }
    let (scan_xfers, engine_xfers, clocks) = (b.xfers[0] - s0, b.xfers[1] - e0, b.cyc - c0);
    // The engine's work is checked, byte for byte, where nothing is
    // expected to be late; where the display is behind it may hold the
    // engine off for as long as it stays behind.
    if strict {
        drv.finish(&mut b, 5_000_000)?;
    }
    let n = m.fetch.len().max(1) as u64;
    Ok(MarginReport {
        lines,
        other,
        frames,
        due: m.slack.len(),
        late: m.late,
        wrong: b.video.wrong,
        min_slack: m.slack.iter().copied().min().unwrap_or(0),
        avg_slack: m.slack.iter().sum::<i64>()
            / i64::try_from(m.slack.len().max(1)).expect("small"),
        min_ahead: m.ahead.iter().copied().min().unwrap_or(0),
        fetch_max: m.fetch.iter().copied().max().unwrap_or(0),
        fetch_avg: m.fetch.iter().sum::<u64>() / n,
        line_period: line,
        scan_xfers,
        engine_xfers,
        clocks,
    })
}

fn print_margin(r: &MarginReport) {
    eprintln!(
        "margin, {} lines buffered, other master {}%: {} frames, {} lines due, {} late \
         ({} pixels wrong); \
         slack {} clocks at least, {} on average, least lines ahead {}; \
         a line's fetch {} clocks at most, \
         {} on average, of a {}-clock line; transfers: scanout {}, engine {}, in {} clocks",
        r.lines,
        r.other,
        r.frames,
        r.due,
        r.late,
        r.wrong,
        r.min_slack,
        r.avg_slack,
        r.min_ahead,
        r.fetch_max,
        r.fetch_avg,
        r.line_period,
        r.scan_xfers,
        r.engine_xfers,
        r.clocks
    );
}

#[test]
fn scanout_margin_under_sdram_bandwidth() {
    let d4 = design(panel(4), None);
    let d2 = design(panel(2), None);
    let runs = [(4, 10), (2, 10)];
    let reports = jobs::map(&runs, |&(lines, other)| {
        let d = if lines == 4 { &d4 } else { &d2 };
        margin(d, lines, other, 2, true)
    });
    for r in reports {
        let r = r.unwrap_or_else(|e| panic!("{e}"));
        print_margin(&r);
        assert!(r.due >= 24, "{} lines due", r.due);
        assert_eq!(r.late, 0, "a line was late");
        assert!(r.engine_xfers > 1000, "the engine hardly ran");
    }
}

/// The same, with the other master taking a quarter of the memory, and
/// longer: reported, for the README's table.
#[test]
#[ignore = "longer margin runs for the README's table; a minute or two"]
fn scanout_margin_measured_longer() {
    let d4 = design(panel(4), None);
    let d2 = design(panel(2), None);
    let runs = [(4, 10), (2, 10), (4, 25), (2, 25), (4, 40), (2, 40)];
    let reports = jobs::map(&runs, |&(lines, other)| {
        let d = if lines == 4 { &d4 } else { &d2 };
        margin(d, lines, other, 6, false)
    });
    for r in reports {
        print_margin(&r.unwrap_or_else(|e| panic!("{e}")));
    }
}

// ---------------------------------------------------------------------------
// Deliberate faults
// ---------------------------------------------------------------------------

/// Which check a fault is for.
#[derive(Clone, Copy, Debug)]
enum Check {
    Fills,
    Copies,
    CopyKey,
    Nearest,
    Bilinear,
    Display,
    Flips,
    BadCommand,
    Margin,
}

fn run_check(design: &Design, check: Check, cfg: Config) -> Result<(), String> {
    let quick = Pace::Random { min: 0, stall: 0 };
    match check {
        Check::Fills => fills(design, quick, 1).map(|_| ()),
        Check::Copies => copies(design, quick, 11, false).map(|_| ()),
        Check::CopyKey => copies(design, quick, 22, true).map(|_| ()),
        Check::Nearest => scales(design, quick, 31, false).map(|_| ()),
        Check::Bilinear => scales(design, quick, 32, true).map(|_| ()),
        Check::Display => display(design, 1, 61).map(|_| ()),
        Check::Flips => flips(design, 71).map(|_| ()),
        Check::BadCommand => bad_command(design, &Cmd::Raw(vec![0x42]), Halt::Opcode),
        Check::Margin => {
            let r = margin(design, cfg.lines, 10, 2, true)?;
            if r.late == 0 {
                Ok(())
            } else {
                Err(format!("{} lines late", r.late))
            }
        }
    }
}

const FAULTS: &[(&str, Fault, Check)] = &[
    (
        "COPY never goes backwards",
        Fault {
            from: "rev   <= drow > srow;\n                ro    <= (drow > srow) ? ch[15:0] - 1'b1 : 16'd0;",
            to: "rev   <= 1'b0;\n                ro    <= 16'd0;",
        },
        Check::Copies,
    ),
    (
        "COPY clipped a pixel past the destination's right edge",
        Fault {
            from: "wire signed [17:0] rw_d = lw_d - cx;",
            to: "wire signed [17:0] rw_d = lw_d - cx + 18'sd1;",
        },
        Check::Copies,
    ),
    (
        "FILL's left clip a pixel short",
        Fault {
            from: "ox <= (mx1 > 0) ? mx1 : 18'sd0;",
            to: "ox <= (mx1 > 0) ? mx1 - 18'sd1 : 18'sd0;",
        },
        Check::Fills,
    ),
    (
        "a run's last doubleword never written",
        Fault {
            from: "wire s4_emit = s4_v && (s4_ln == 2'd3 || s4_last);",
            to: "wire s4_emit = s4_v && (s4_ln == 2'd3);",
        },
        Check::Fills,
    ),
    (
        "the key compared with the right-hand neighbour",
        Fault {
            from: "(paP == m_colour)",
            to: "(pbP == m_colour)",
        },
        Check::CopyKey,
    ),
    (
        "nearest samples at the left edge, not the centre",
        Fault {
            from: "ux0 <= {2'b00, step_x[29:1]} + mul_p[31:0];",
            to: "ux0 <= mul_p[31:0];",
        },
        Check::Nearest,
    ),
    (
        "bilinear green not rounded",
        Fault {
            from: "+ s3_h1g * wy1 + 23'd32768;",
            to: "+ s3_h1g * wy1;",
        },
        Check::Bilinear,
    ),
    (
        "the row cache never misses",
        Fault {
            from: "wire          t_hit0 = tv0 && (tag0 == ya);",
            to: "wire          t_hit0 = tv0;",
        },
        Check::Bilinear,
    ),
    (
        "the ring wraps a line late",
        Fault {
            from: "(nxt[AW-1:3] >= a_whi)",
            to: "(nxt[AW-1:3] > a_whi)",
        },
        Check::Display,
    ),
    (
        "the pan's pixel phase ignored",
        Fault {
            from: "lane1 <= pidx[1:0];",
            to: "lane1 <= hc[1:0];",
        },
        Check::Display,
    ),
    (
        "a commit taken at any line, not at vsync",
        Fault {
            from: "                    lim  <= e_next + LIM0;\n",
            to: "                    lim  <= e_next + LIM0;\n                    if (p_commit) begin taken <= 1'b1; a_en <= p_en; \
                 a_base <= p_base; a_stride <= p_stride; a_whi <= p_whi; \
                 a_wsz <= p_whi - p_wlo; a_wrap <= p_whi > p_wlo; \
                 la <= p_base + (la - a_base); end\n",
        },
        Check::Flips,
    ),
    (
        "FLIP's wait does not wait",
        Fault {
            from: "S_WFLIP: if (taken) state <= S_IDLE;",
            to: "S_WFLIP: state <= S_IDLE;",
        },
        Check::Flips,
    ),
    (
        "a reset leaves the ring's tail",
        Fault {
            from: "assign rst_done = rst_go;",
            to: "assign rst_done = 1'b0;",
        },
        Check::BadCommand,
    ),
    (
        "the arbiter serves the engine first",
        Fault {
            from: "for (i = NC - 1; i >= 0; i = i - 1)",
            to: "for (i = 0; i < NC; i = i + 1)",
        },
        Check::Margin,
    ),
];

#[test]
fn the_bench_catches_deliberate_faults() {
    let results = jobs::map(FAULTS, |(name, fault, check)| {
        let cfg = if matches!(check, Check::Margin) {
            panel(2)
        } else {
            SMALL
        };
        let d = design(cfg, Some(*fault));
        let r =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run_check(&d, *check, cfg)));
        let said = match r {
            Ok(Ok(())) => None,
            Ok(Err(e)) => Some(e),
            Err(p) => Some(
                p.downcast_ref::<String>()
                    .cloned()
                    .or_else(|| p.downcast_ref::<&str>().map(|s| (*s).to_owned()))
                    .unwrap_or_else(|| "a panic".to_owned()),
            ),
        };
        (*name, *check, said)
    });
    let mut missed = Vec::new();
    for (name, check, said) in results {
        match said {
            Some(e) => eprintln!("caught: {name} ({check:?}): {e}"),
            None => missed.push(name),
        }
    }
    assert!(missed.is_empty(), "faults no check noticed: {missed:?}");
}
