//! What the tests of `ip/video/dct8_common`, `jpeg_dec` and `mpeg2_dec`
//! share: elaborating a package's sources, a compiled simulation of it,
//! the inverse DCT three ways (the real-number transform of H.262 Annex A,
//! the bit-exact model of `idct8`, and the IEEE 1180 random-block
//! generator), and the memory behind an `sdram_burst` client port with
//! the frame layout read back the way a display reads it.

// Each test binary uses what it needs of this.
#![allow(dead_code)]
#![allow(unreachable_pub)]

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::Path;

use reticle::diag::Diagnostics;
use reticle::ir::Design;
use reticle::logic::Logic;
use reticle::sim::NetHandle;
use reticle::sim::compiled::{CompileOptions, CompiledSim};
use reticle::source::SourceMap;
use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};

// ---------------------------------------------------------------------------
// The design
// ---------------------------------------------------------------------------

pub fn repo(rel: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(rel)
}

pub fn read_repo(rel: &str) -> String {
    let path = repo(rel);
    fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()))
        .replace("\r\n", "\n")
}

/// `frame_addr` and every source the packages' manifests list, in order.
pub fn sources(packages: &[&str]) -> Vec<String> {
    let mut out = vec!["ip/memory/sdram_burst/rtl/frame_addr.v".to_owned()];
    for pkg in packages {
        let manifest = read_repo(&format!("{pkg}/reticle.ip"));
        out.extend(
            manifest
                .lines()
                .filter_map(|l| l.strip_prefix("source "))
                .map(|p| format!("{pkg}/{}", p.trim())),
        );
    }
    out
}

/// A change to one source file before it is elaborated: (file name's
/// end, text to find, text to put there). The text must occur once.
pub type Patch<'a> = (&'a str, &'a str, &'a str);

/// Elaborates `top` from `packages`, with `patches` applied and `params`
/// overriding its parameters. Leaked, so that a compiled simulation can
/// borrow it for as long as a test likes.
pub fn design(
    packages: &[&str],
    top: &str,
    patches: &[Patch<'_>],
    params: &[(&str, &str)],
) -> &'static Design {
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let mut files = Vec::new();
    let mut applied = vec![false; patches.len()];
    for path in sources(packages) {
        let mut text = read_repo(&path);
        for (k, (file, from, to)) in patches.iter().enumerate() {
            if path.ends_with(file) {
                assert_eq!(
                    text.matches(from).count(),
                    1,
                    "{path}: `{from}` must occur exactly once to be patched"
                );
                text = text.replace(from, to);
                applied[k] = true;
            }
        }
        let id = map.add(path.clone(), &text).expect("source fits");
        files.push(parse_source(
            &mut map,
            id,
            Dialect::Verilog2005,
            &mut NoIncludes,
            &mut diags,
        ));
    }
    assert!(applied.iter().all(|a| *a), "a patch named no source file");
    assert!(
        !diags.has_errors(),
        "{top} does not parse:\n{}",
        diags.render(&map)
    );
    let mut options = ElabOptions::new(Dialect::Verilog2005).with_top(top);
    for (n, v) in params {
        options = options.with_param(*n, *v);
    }
    let refs: Vec<_> = files.iter().collect();
    let design = elaborate(&refs, &options, &mut diags);
    assert!(
        !diags.has_errors(),
        "{top} does not elaborate:\n{}",
        diags.render(&map)
    );
    Box::leak(Box::new(design.expect("no design")))
}

/// The compiled two-state simulator, by port name.
pub struct Sim {
    pub sim: CompiledSim<'static>,
    nets: HashMap<String, NetHandle>,
}

impl Sim {
    pub fn new(design: &'static Design) -> Sim {
        let options = CompileOptions {
            zero_init: true,
            ..CompileOptions::default()
        };
        let sim = CompiledSim::new(design, options).unwrap_or_else(|problems| {
            let why: Vec<String> = problems.iter().map(ToString::to_string).collect();
            panic!("the design does not qualify:\n  {}", why.join("\n  "))
        });
        Sim {
            sim,
            nets: HashMap::new(),
        }
    }

    pub fn net(&mut self, name: &str) -> NetHandle {
        if let Some(n) = self.nets.get(name) {
            return *n;
        }
        let path = format!("{}.{name}", self.sim.top_name());
        let n = self
            .sim
            .net(&path)
            .unwrap_or_else(|| panic!("no net {path}"));
        self.nets.insert(name.to_owned(), n);
        n
    }

    pub fn set(&mut self, name: &str, width: u32, value: u64) {
        let n = self.net(name);
        self.sim.set(n, Logic::from_u64(value, width));
    }

    pub fn set_wide(&mut self, name: &str, width: u32, value: u128) {
        let n = self.net(name);
        let lo = Logic::from_u64(
            u64::try_from(value & u128::from(u64::MAX)).expect("64 bits"),
            64,
        );
        let hi = Logic::from_u64(
            u64::try_from(value >> 64).expect("under 128 bits"),
            width - 64,
        );
        self.sim.set(n, hi.concat(&lo));
    }

    pub fn get(&mut self, name: &str) -> u64 {
        let n = self.net(name);
        let v = self.sim.get(n);
        v.value_words().first().copied().unwrap_or(0)
    }

    pub fn get_wide(&mut self, name: &str) -> u128 {
        let n = self.net(name);
        let v = self.sim.get(n);
        let w = v.value_words();
        let lo = u128::from(w.first().copied().unwrap_or(0));
        let hi = u128::from(w.get(1).copied().unwrap_or(0));
        lo | (hi << 64)
    }

    pub fn step(&mut self) {
        self.sim.step();
    }
}

/// A small, reproducible generator: no crate, and a failure repeats.
pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    pub fn chance(&mut self, percent: u64) -> bool {
        self.next() % 100 < percent
    }
    pub fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

// ---------------------------------------------------------------------------
// The inverse DCT
// ---------------------------------------------------------------------------

/// cos((2x + 1) u pi / 16) * C(u) / 2, the one-dimensional half of H.262
/// Annex A's 2/N C(u) C(v) with N = 8.
fn basis(x: usize, u: usize) -> f64 {
    let c = if u == 0 {
        std::f64::consts::FRAC_1_SQRT_2
    } else {
        1.0
    };
    0.5 * c * ((2 * x + 1) as f64 * u as f64 * std::f64::consts::PI / 16.0).cos()
}

/// The mathematical real-number IDCT of H.262 Annex A, `f[y*8 + x]` from
/// `coef[v*8 + u]`, evaluated as the formula separates: the double sum
/// over (u, v) is a sum over u of a sum over v, and the order changes
/// nothing but the last bits of a double.
pub fn idct_real(coef: &[i32; 64]) -> [f64; 64] {
    let mut mid = [0.0f64; 64]; // [y][u]
    for y in 0..8 {
        for u in 0..8 {
            mid[y * 8 + u] = (0..8)
                .map(|v| f64::from(coef[v * 8 + u]) * basis(y, v))
                .sum();
        }
    }
    let mut out = [0.0f64; 64];
    for y in 0..8 {
        for x in 0..8 {
            out[y * 8 + x] = (0..8).map(|u| mid[y * 8 + u] * basis(x, u)).sum();
        }
    }
    out
}

/// The forward DCT of Annex A (informative there), for the IEEE 1180
/// procedure, which makes its coefficients by transforming random samples.
pub fn fdct_real(px: &[f64; 64]) -> [f64; 64] {
    let mut mid = [0.0f64; 64]; // [v][x]
    for v in 0..8 {
        for x in 0..8 {
            mid[v * 8 + x] = (0..8).map(|y| px[y * 8 + x] * basis(y, v)).sum();
        }
    }
    let mut out = [0.0f64; 64];
    for v in 0..8 {
        for u in 0..8 {
            out[v * 8 + u] = (0..8).map(|x| mid[v * 8 + x] * basis(x, u)).sum();
        }
    }
    out
}

/// Annex A's round(): to the nearest integer, halves away from zero.
pub fn round_away(x: f64) -> i32 {
    let r = x.abs() + 0.5;
    // Within i32 for every value these tests produce.
    #[allow(clippy::cast_possible_truncation)]
    let m = r.floor() as i32;
    if x < 0.0 { -m } else { m }
}

/// The saturated mathematical integer-number IDCT f''(x, y).
pub fn idct_reference(coef: &[i32; 64]) -> [i32; 64] {
    let f = idct_real(coef);
    let mut out = [0i32; 64];
    for i in 0..64 {
        out[i] = round_away(f[i]).clamp(-256, 255);
    }
    out
}

/// `idct8`'s constants, K[n][k] = round(8192 C(k)/2 cos((2n+1) k pi/16)),
/// computed here from the formula rather than copied from the RTL.
pub fn idct_constants() -> [[i64; 8]; 8] {
    let mut k = [[0i64; 8]; 8];
    for (n, row) in k.iter_mut().enumerate() {
        for (kk, c) in row.iter_mut().enumerate() {
            *c = i64::from(round_away(basis(n, kk) * 8192.0));
        }
    }
    k
}

/// `idct8`, bit for bit: pass 1 down the columns rounded to four
/// fractional bits ((s + 2^8) >> 9), pass 2 along the rows rounded to an
/// integer ((s + 2^16) >> 17) and saturated to [-256, 255]. The RTL's
/// even/odd split computes exactly these sums, since the constants keep
/// the symmetry K[7-n][k] = (-1)^k K[n][k] after rounding.
pub fn idct_model(coef: &[i32; 64]) -> [i32; 64] {
    idct_model_with(coef, &idct_constants(), 256)
}

/// `idct_model` with other constants or another rounding offset in pass 1,
/// for the deliberate faults: what a patched `idct8` computes.
pub fn idct_model_with(coef: &[i32; 64], k: &[[i64; 8]; 8], round1: i64) -> [i32; 64] {
    let mut mid = [0i64; 64]; // [y][u]
    for u in 0..8 {
        for n in 0..8 {
            let s: i64 = (0..8).map(|v| i64::from(coef[v * 8 + u]) * k[n][v]).sum();
            mid[n * 8 + u] = (s + round1) >> 9;
        }
    }
    let mut out = [0i32; 64];
    for y in 0..8 {
        for n in 0..8 {
            let s: i64 = (0..8).map(|u| mid[y * 8 + u] * k[n][u]).sum();
            let v = ((s + 65_536) >> 17).clamp(-256, 255);
            out[y * 8 + n] = i32::try_from(v).expect("saturated");
        }
    }
    out
}

/// The constants of the reduced transform at 1/2^`sc`, written from its
/// definition (the average of T.81 A.3.3's IDCT over the s x s samples an
/// output stands for, s = 2^sc) rather than copied from the RTL: row n is
/// round(8192 * 1/s * sum over x = sn .. sn+s-1 of C(k)/2 cos((2x+1) k pi/16)).
pub fn idct_reduced_constants(sc: u32) -> Vec<[i64; 8]> {
    let s = 1usize << sc;
    (0..8 / s)
        .map(|n| {
            let mut row = [0i64; 8];
            for (k, c) in row.iter_mut().enumerate() {
                let avg: f64 = (n * s..n * s + s).map(|x| basis(x, k)).sum::<f64>() / s as f64;
                *c = i64::from(round_away(avg * 8192.0));
            }
            row
        })
        .collect()
}

/// The samples a block of a picture decoded at 1/2^`sc` becomes, `sc` 1
/// to 3: N = 8 >> sc to a side, `f[y*N + x]`.
///
/// What `idct_red` computes, written from its header rather than from its
/// code: the separable transform out[n] = sum over all eight k of F[k]
/// M[n][k] with `idct_reduced_constants`, pass 1 down the eight columns
/// rounded to four fractional bits ((s + 2^8) >> 9), pass 2 along the N
/// rows rounded to an integer ((s + 2^16) >> 17), saturated to
/// [-256, 255]. At N = 1 the average is F[0][0] / 8 exactly, and
/// `idct_red` computes that, (F[0][0] + 4) >> 3, not the two passes
/// (2896^2 / 2^26 is not quite 1/8).
pub fn idct_reduced_model(coef: &[i32; 64], sc: u32) -> Vec<i32> {
    if sc == 3 {
        return vec![((coef[0] + 4) >> 3).clamp(-256, 255)];
    }
    idct_reduced_model_with(coef, sc, &idct_reduced_constants(sc))
}

/// `idct_reduced_model` with other constants, for a deliberate fault.
pub fn idct_reduced_model_with(coef: &[i32; 64], sc: u32, m: &[[i64; 8]]) -> Vec<i32> {
    let n = 8usize >> sc;
    let mut mid = vec![0i64; n * 8]; // [n][u]
    for u in 0..8 {
        for (r, row) in m.iter().enumerate() {
            let s: i64 = (0..8).map(|v| i64::from(coef[v * 8 + u]) * row[v]).sum();
            mid[r * 8 + u] = (s + 256) >> 9;
        }
    }
    let mut out = vec![0i32; n * n];
    for y in 0..n {
        for (x, row) in m.iter().enumerate() {
            let s: i64 = (0..8).map(|u| mid[y * 8 + u] * row[u]).sum();
            let v = ((s + 65_536) >> 17).clamp(-256, 255);
            out[y * n + x] = i32::try_from(v).expect("saturated");
        }
    }
    out
}

/// The real-number reduced transform: the real-number IDCT of the block
/// averaged over each s x s square, rounded half away from zero and
/// saturated.
pub fn idct_reduced_reference(coef: &[i32; 64], sc: u32) -> Vec<i32> {
    let s = 1usize << sc;
    let n = 8 / s;
    let f = idct_real(coef);
    let mut out = Vec::with_capacity(n * n);
    for y in 0..n {
        for x in 0..n {
            let mut sum = 0.0f64;
            for yy in y * s..y * s + s {
                for xx in x * s..x * s + s {
                    sum += f[yy * 8 + xx];
                }
            }
            out.push(round_away(sum / (s * s) as f64).clamp(-256, 255));
        }
    }
    out
}

/// The pseudo-random generator of the IEEE 1180 test, as that test is
/// commonly published (it is not in any text staged with this
/// repository; the package README says so): a linear congruential
/// generator, x = x * 1103515245 + 12345 from x = 1, scaled to an
/// integer in [-l, h].
pub struct Ieee1180Rand(u64);

impl Default for Ieee1180Rand {
    fn default() -> Self {
        Ieee1180Rand(1)
    }
}

impl Ieee1180Rand {
    pub fn next(&mut self, l: i64, h: i64) -> i64 {
        self.0 = self.0.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        // Below 2^31: exact in a double.
        #[allow(clippy::cast_precision_loss)]
        let i = (self.0 & 0x7FFF_FFFE) as f64;
        #[allow(clippy::cast_precision_loss)]
        let x = i / f64::from(0x7FFF_FFFF_u32) * (l + h + 1) as f64;
        #[allow(clippy::cast_possible_truncation)]
        let j = x as i64;
        j - l
    }

    /// One test block: 64 samples in [-l, h], times `sign`, transformed
    /// forward in double precision, rounded, and limited to the twelve
    /// bits of a coefficient.
    pub fn block(&mut self, l: i64, h: i64, sign: i64) -> [i32; 64] {
        let mut px = [0.0f64; 64];
        for p in &mut px {
            #[allow(clippy::cast_precision_loss)]
            {
                *p = (self.next(l, h) * sign) as f64;
            }
        }
        let f = fdct_real(&px);
        let mut out = [0i32; 64];
        for i in 0..64 {
            out[i] = round_away(f[i]).clamp(-2048, 2047);
        }
        out
    }
}

// ---------------------------------------------------------------------------
// The frame memory
// ---------------------------------------------------------------------------

/// `frame_addr`'s parameters: the luma tiles across and down.
#[derive(Clone, Copy, Debug)]
pub struct Layout {
    pub tw: u32,
    pub th: u32,
}

impl Layout {
    /// (rows of luma, rows of one chroma plane, luma tiles across over
    /// four, chroma tiles across over four), rounded up as
    /// `ip/memory/sdram_burst/README.md`, "The frame layout", says.
    pub fn rows(self) -> (u32, u32, u32, u32) {
        let twq = self.tw.div_ceil(4);
        let ctwq = self.tw.div_ceil(2).div_ceil(4);
        (self.th * twq, self.th.div_ceil(2) * ctwq, twq, ctwq)
    }

    /// `frame_addr`, written again from that section.
    pub fn word(self, frame: u32, plane: usize, x: u32, y: u32) -> u32 {
        let (tx, ty) = (x >> 5, y >> 5);
        let (luma_rows, chroma_rows, twq, ctwq) = self.rows();
        let (base, across) = match plane {
            0 => (0, twq),
            1 => (luma_rows, ctwq),
            _ => (luma_rows + chroma_rows, ctwq),
        };
        let row = frame * (luma_rows + 2 * chroma_rows) + base + ty * across + (tx >> 2);
        let bank = (tx + 2 * ty) & 3;
        (row << 11) | (bank << 9) | ((y & 31) << 4) | ((x & 31) >> 1)
    }

    /// The frame slot a word address is in.
    pub fn slot_of(self, addr: u32) -> u32 {
        let (luma_rows, chroma_rows, _, _) = self.rows();
        (addr >> 11) / (luma_rows + 2 * chroma_rows)
    }
}

/// The memory behind two `sdram_burst` client ports, port 0 writing and
/// port 1 reading, as `tests/ip_h264_dec.rs` models it: a write is in
/// memory when its beat is taken, a read returns what is there when each
/// word is delivered, `latency` cycles after its command, and no burst
/// may cross a 512-word row or read a word nothing wrote.
#[derive(Default)]
pub struct Memory {
    pub words: HashMap<u32, u16>,
    pub writing: Option<(u32, u32, u32)>,
    pub reads: VecDeque<(u64, u32, u32)>,
    pub write_bursts: u64,
    pub read_bursts: u64,
    pub read_words: u64,
    /// Whether a write may enable one byte of a word (`wr_be` 01 or 10):
    /// a decoder writing a picture at 1/8 of its size writes one sample at
    /// a time. Off, a partial write is an error, as it is for a decoder
    /// that never makes one.
    pub byte_writes: bool,
    /// With `byte_writes`, which bytes of each word were written (bit 0
    /// the low one), so that a sample never written is still found.
    pub written: HashMap<u32, u8>,
}

impl Memory {
    /// A sample of `plane` at (x, y) in `slot`, or `None` if never written.
    pub fn sample(&self, layout: Layout, slot: u32, plane: usize, x: u32, y: u32) -> Option<u8> {
        let addr = layout.word(slot, plane, x, y);
        let w = self.words.get(&addr)?;
        if let Some(m) = self.written.get(&addr)
            && m & (1 << (x % 2)) == 0
        {
            return None;
        }
        Some(if x.is_multiple_of(2) {
            w.to_le_bytes()[0]
        } else {
            w.to_le_bytes()[1]
        })
    }

    /// A plane's `w` x `h` samples, or where the first unwritten one is.
    pub fn plane(
        &self,
        layout: Layout,
        slot: u32,
        plane: usize,
        w: u32,
        h: u32,
    ) -> Result<Vec<u8>, String> {
        let mut out = Vec::with_capacity((w * h) as usize);
        for y in 0..h {
            for x in 0..w {
                out.push(self.sample(layout, slot, plane, x, y).ok_or_else(|| {
                    format!("slot {slot} plane {plane} ({x}, {y}) never written")
                })?);
            }
        }
        Ok(out)
    }
}

/// How a run's ports are driven: the percentage of cycles each of the
/// input, the memory and the display holds back, at random, and the
/// read latency.
#[derive(Clone, Copy, Debug)]
pub struct Drive {
    pub stall: u64,
    pub latency: u64,
    pub seed: u64,
}

pub const STEADY: Drive = Drive {
    stall: 0,
    latency: 12,
    seed: 1,
};

pub const STALLING: Drive = Drive {
    stall: 30,
    latency: 20,
    seed: 7,
};

/// One cycle of the two memory ports, given what the design shows on
/// them now: read data first (set before the caller settles), then the
/// commands and beats taken. Returns whether anything moved.
pub struct Ports {
    pub cr0: bool,
    pub cr1: bool,
    pub wr: bool,
}

/// Sets this cycle's read-data and ready inputs; call before reading the
/// design's outputs.
pub fn memory_inputs(
    sim: &mut Sim,
    mem: &mut Memory,
    rng: &mut Rng,
    drive: Drive,
    now: u64,
    layout: Layout,
) -> Result<Ports, String> {
    let cr0 = !rng.chance(drive.stall);
    let cr1 = !rng.chance(drive.stall);
    sim.set("cmd_ready", 2, u64::from(cr0) | (u64::from(cr1) << 1));
    let wr = !rng.chance(drive.stall);
    sim.set("wr_ready", 2, u64::from(wr));
    let mut rv = false;
    let mut rlast = false;
    let mut rdata = 0u64;
    if let Some(&(at, addr, left)) = mem.reads.front()
        && now >= at
        && !rng.chance(drive.stall)
    {
        let word = mem.words.get(&addr).copied().ok_or_else(|| {
            format!(
                "cycle {now}: a read of {addr:#x} (slot {}), which was never written",
                layout.slot_of(addr)
            )
        })?;
        rv = true;
        rlast = left == 1;
        rdata = u64::from(word);
        mem.read_words += 1;
        if left == 1 {
            mem.reads.pop_front();
        } else {
            mem.reads[0] = (at, addr + 1, left - 1);
        }
    }
    sim.set("rd_valid", 2, u64::from(rv) << 1);
    sim.set("rd_last", 2, u64::from(rlast) << 1);
    sim.set("rd_data", 32, rdata << 16);
    Ok(Ports { cr0, cr1, wr })
}

/// Takes what the design put on the ports this cycle. Returns whether a
/// word moved.
pub fn memory_outputs(
    sim: &mut Sim,
    mem: &mut Memory,
    p: &Ports,
    drive: Drive,
    now: u64,
) -> Result<bool, String> {
    let mut moved = false;
    let cmd_valid = sim.get("cmd_valid");
    if cmd_valid & 1 != 0 && p.cr0 {
        if mem.writing.is_some() {
            return Err(format!("cycle {now}: a write command inside a burst"));
        }
        if sim.get("cmd_we") & 1 == 0 {
            return Err(format!("cycle {now}: port 0 read"));
        }
        let addr = u32::try_from(sim.get("cmd_addr") & 0xFF_FFFF).expect("24 bits");
        let len = u32::try_from(sim.get("cmd_len") & 15).expect("4 bits");
        if addr % 512 + len >= 512 {
            return Err(format!("cycle {now}: a write at {addr:#x} crosses a row"));
        }
        mem.writing = Some((addr, len, 0));
        mem.write_bursts += 1;
    }
    if cmd_valid & 2 != 0 && p.cr1 {
        if sim.get("cmd_we") & 2 != 0 {
            return Err(format!("cycle {now}: port 1 wrote"));
        }
        let addr = u32::try_from((sim.get("cmd_addr") >> 24) & 0xFF_FFFF).expect("24 bits");
        let len = u32::try_from((sim.get("cmd_len") >> 4) & 15).expect("4 bits");
        if addr % 512 + len >= 512 {
            return Err(format!("cycle {now}: a read at {addr:#x} crosses a row"));
        }
        mem.reads.push_back((now + drive.latency, addr, len + 1));
        mem.read_bursts += 1;
    }
    if sim.get("wr_valid") & 1 != 0 && p.wr {
        let Some((addr, len, k)) = mem.writing else {
            return Err(format!("cycle {now}: a write beat outside a burst"));
        };
        let be = (sim.get("wr_be") & 3) as u8;
        let word = u16::try_from(sim.get("wr_data") & 0xFFFF).expect("16 bits");
        if be != 3 && !(mem.byte_writes && be != 0) {
            return Err(format!("cycle {now}: a partial write (wr_be {be:#04b})"));
        }
        let keep = mem.words.get(&(addr + k)).copied().unwrap_or(0);
        let mask: u16 = match be {
            1 => 0x00FF,
            2 => 0xFF00,
            _ => 0xFFFF,
        };
        mem.words.insert(addr + k, (keep & !mask) | (word & mask));
        if mem.byte_writes {
            *mem.written.entry(addr + k).or_insert(0) |= be;
        }
        moved = true;
        mem.writing = (k != len).then_some((addr, len, k + 1));
    }
    Ok(moved)
}

// ---------------------------------------------------------------------------
// ffmpeg, as a black box
// ---------------------------------------------------------------------------

/// Whether `ffmpeg` runs here. A test that needs it prints why it skips.
pub fn have_ffmpeg() -> bool {
    std::process::Command::new("ffmpeg")
        .arg("-version")
        .output()
        .is_ok_and(|o| o.status.success())
}

/// Whether libjpeg's `djpeg` runs here. A test that needs it prints why it
/// skips.
pub fn have_djpeg() -> bool {
    std::process::Command::new("djpeg")
        .arg("-version")
        .output()
        .is_ok_and(|o| o.status.success())
}

/// Per-sample comparison of two pictures' planes: (largest absolute
/// difference, samples that differ, samples compared).
pub fn compare(a: &[u8], b: &[u8]) -> (u32, usize, usize) {
    let mut worst = 0u32;
    let mut differ = 0usize;
    for (x, y) in a.iter().zip(b) {
        let d = u32::from(x.abs_diff(*y));
        worst = worst.max(d);
        if d != 0 {
            differ += 1;
        }
    }
    (worst, differ, a.len().min(b.len()))
}
