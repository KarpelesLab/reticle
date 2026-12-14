//! The executor's RDP against a second reading: angrylion-rdp-plus, a
//! software renderer of the RDP long held to agree with consoles, run as
//! a black box on the same command lists (`n64::angrylion`).
//!
//! **This is not a console.** Where the two agree, two readings made
//! apart agree; where they differ, something else must say which is
//! right. What says how far to trust this one is
//! `RETICLE_SNAPPER_WITNESS=1 cargo test --test n64_rdp_snapper --
//! --ignored --nocapture`: it matches a console's pictures in every
//! snapper64 group the model matches (4 615 pictures) and fails the same
//! groups the model fails. None of those pictures has a texture, a
//! depth or a blend of two colours, which is what this file is for.
//!
//! Without the harness (`tools/n64_angrylion_fetch.sh`) every test here
//! prints why and passes, **so a green run may have compared nothing.**
//!
//! | Test | What it holds |
//! |------|---------------|
//! | `the_fetch_script_names_the_commit_this_file_does` | the pin |
//! | `a_rectangle_s_coordinate_starts_where_its_edge_is`, `a_clamp_s_top_is_the_corners_whole_texels`, `a_32_bit_tile_counts_its_line_in_each_half`, `each_tap_reads_its_own_copy_of_a_palette_entry` | the four rules the model took from this reading, each on a texture whose texels say where they are, model and witness equal |
//! | `the_blender_moves_a_and_b_by_how_far_the_dz_are_apart` | the blender's rule taken from this reading: against memory's coverage, A and B moved by the dz apart, and dividing, M counting one more; a pixel a setting, model and witness equal |
//! | `alpha_compare_in_two_cycles_takes_the_next_pixel` | the rule taken from the wiki and this reading: 2-cycle alpha compare takes the next pixel's first-cycle alpha after the fixup with its coverage, one past the span at a line's end; eleven settings, model and witness equal |
//! | `shade_is_corrected_without_its_low_fourteen_bits_and_texture_not_at_all` | the rule taken from this reading for shade's correction to the first covered sample, and its finding that S, T and W have none: random anti-aliased one-line triangles, model and witness equal |
//! | `an_edge_that_leans_out_carries_texture_differently` | a disagreement left standing, pinned: a texture coordinate on a triangle whose major edge leans out |
//! | `textures`, `blender`, `depth` | random scenes of each feature, both renderers, every pixel: the counts are printed per kind and their totals pinned (at the default four scenes a kind) |
//! | `corpus` | the committed RTL corpus, each case cut at its first primitive that differs |
//!
//! What none of it catches: anything both readings have wrong. A
//! console's picture of a texture, a depth or a blend would.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::cast_lossless,
    clippy::cast_precision_loss
)]

mod n64;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use n64::angrylion;
use n64::rdp::{Host, Rdp};
use n64::rdp_corpus::{self, Case};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn harness() -> Option<PathBuf> {
    angrylion::harness()
}

#[test]
fn the_fetch_script_names_the_commit_this_file_does() {
    let script =
        std::fs::read_to_string(root().join("tools/n64_angrylion_fetch.sh")).expect("the script");
    assert!(script.contains(angrylion::COMMIT));
}

// ---------------------------------------------------------------------------
// Memory, and the two renderers
// ---------------------------------------------------------------------------

const MEM: usize = 0x1_0000;
const PROLOGUE: u32 = 0x0F00;
const TEXTURE: u32 = 0x1000;
const LIST: u32 = 0x2000;
const IMAGE: u32 = 0x4000;
const ZBUF: u32 = 0x4800;
const WIDTH: u32 = 32;
const HEIGHT: u32 = 16;

struct Mem(Vec<u8>);

impl Host for Mem {
    fn rdram(&self, addr: u32) -> u8 {
        self.0.get(addr as usize).copied().unwrap_or(0)
    }
    fn set_rdram(&mut self, addr: u32, value: u8) {
        if let Some(b) = self.0.get_mut(addr as usize) {
            *b = value;
        }
    }
    fn dmem_word(&self, _addr: u32) -> u32 {
        0
    }
}

/// RDRAM before a list runs: the list at `LIST`, the texture's bytes.
fn memory(list: &[u64], texture: Option<&[u8]>) -> Vec<u8> {
    let mut mem = vec![0u8; MEM];
    for (i, w) in list.iter().enumerate() {
        let at = LIST as usize + 8 * i;
        mem[at..at + 8].copy_from_slice(&w.to_be_bytes());
    }
    if let Some(t) = texture {
        mem[TEXTURE as usize..TEXTURE as usize + t.len()].copy_from_slice(t);
    }
    mem
}

/// The model's RDRAM after the list, or what it says it does not have.
fn on_model(list: &[u64], texture: Option<&[u8]>) -> Result<Vec<u8>, Vec<&'static str>> {
    let mut mem = Mem(memory(list, texture));
    let mut rdp = Rdp::new();
    rdp.write(0, LIST, &mut mem);
    rdp.write(1, LIST + 8 * list.len() as u32, &mut mem);
    if rdp.unimplemented.is_empty() {
        Ok(mem.0)
    } else {
        Err(rdp.unimplemented)
    }
}

/// angrylion-rdp-plus's RDRAM after the list. A SET_COMBINE_MODE of zero
/// is sent first: its combiner has no inputs selected at power-on.
fn on_witness(harness: &Path, list: &[u64], texture: Option<&[u8]>, _tag: &str) -> Vec<u8> {
    let mem = memory(list, texture);
    let prologue = angrylion::bytes(&[0x3C << 56]);
    let mut out = angrylion::run(
        harness,
        &[(0, &mem), (PROLOGUE, &prologue)],
        &[
            (PROLOGUE, PROLOGUE + 8),
            (LIST, LIST + 8 * list.len() as u32),
        ],
        (0, MEM as u32),
    );
    out[PROLOGUE as usize..PROLOGUE as usize + 8].fill(0);
    out
}

// ---------------------------------------------------------------------------
// Scenes
// ---------------------------------------------------------------------------

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        (self.next() >> 20) % n
    }
    fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }
    fn pick<T: Copy>(&mut self, from: &[T]) -> T {
        from[self.below(from.len() as u64) as usize]
    }
    /// A uniform float in [lo, hi).
    fn real(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
}

fn op(n: u64) -> u64 {
    n << 56
}

/// A scene: a list, the texture's bytes, which image and whether a
/// Z-buffer, and the feature it is about.
struct Scene {
    feature: String,
    list: Vec<u64>,
    texture: Vec<u8>,
    size: u32,
    z: bool,
}

/// SET_COLOR_IMAGE, SET_SCISSOR, and, when `z`, SET_Z_IMAGE and a
/// clear of it in fill mode to `clear`.
fn preamble(size: u64, z: Option<u32>) -> Vec<u64> {
    let mut list = Vec::new();
    if let Some(clear) = z {
        list.extend([
            op(0x3F) | 2 << 51 | u64::from(WIDTH - 1) << 32 | u64::from(ZBUF),
            op(0x2D) | u64::from(WIDTH << 2) << 12 | u64::from(HEIGHT << 2),
            op(0x2F) | 3 << 52,
            op(0x37) | u64::from(clear),
            op(0x36) | u64::from((WIDTH - 1) << 2) << 44 | u64::from((HEIGHT - 1) << 2) << 32,
            op(0x27),
        ]);
        list.push(op(0x3E) | u64::from(ZBUF));
    }
    list.extend([
        op(0x3F) | size << 51 | u64::from(WIDTH - 1) << 32 | u64::from(IMAGE),
        op(0x2D) | u64::from(WIDTH << 2) << 12 | u64::from(HEIGHT << 2),
    ]);
    list
}

/// The whole of TEXTURE's 4 KiB into TMEM as it is, through tile 7:
/// LOAD_BLOCK of 2 048 sixteen-bit texels with no line step, so that no
/// word is swapped.
fn load_all() -> Vec<u64> {
    vec![
        op(0x3D) | 2 << 51 | u64::from(TEXTURE),
        op(0x35) | 2 << 51 | 7 << 24,
        op(0x26),
        op(0x33) | 7 << 24 | 2047 << 12,
        op(0x26),
    ]
}

/// The texel formats the model has: (format, size).
const FORMATS: [(u64, u64, &str); 9] = [
    (0, 2, "RGBA16"),
    (0, 3, "RGBA32"),
    (2, 0, "CI4"),
    (2, 1, "CI8"),
    (3, 0, "IA4"),
    (3, 1, "IA8"),
    (3, 2, "IA16"),
    (4, 0, "I4"),
    (4, 1, "I8"),
];

/// SET_TILE: of a format, a line in 64-bit words, an address, a palette,
/// and per axis clamp, mirror, mask and shift.
fn set_tile(rng: &mut Rng, tile: u64, format: u64, size: u64, plain: bool) -> u64 {
    let line = rng.pick(&[1, 2, 2, 4, 4, 8]);
    let tmem = if format == 2 || size == 3 {
        rng.below(32)
    } else {
        rng.below(256)
    };
    let axis = |rng: &mut Rng| {
        if plain {
            return 0;
        }
        let shift = if rng.chance(75) { 0 } else { rng.below(16) };
        let mask = rng.pick(&[0, 0, 2, 3, 4, 5]);
        rng.below(4) << 8 | mask << 4 | shift
    };
    let (t, s) = (axis(rng), axis(rng));
    op(0x35)
        | format << 53
        | size << 51
        | line << 41
        | tmem << 32
        | tile << 24
        | rng.below(16) << 20
        | t << 10
        | s
}

fn tile_size(rng: &mut Rng, tile: u64) -> u64 {
    let (sl, tl) = (rng.below(4 << 2), rng.below(4 << 2));
    let (sh, th) = (
        sl + (4 << 2) + rng.below(28 << 2),
        tl + (4 << 2) + rng.below(12 << 2),
    );
    op(0x32) | sl << 44 | tl << 32 | tile << 24 | sh << 12 | th
}

/// A triangle's edges from three corners (x in pixels, y in quarter
/// pixels), and where its attributes start: (xh in pixels, top scanline,
/// the major edge's slope).
fn edges(v: &mut [(f64, i64); 3], attrs: u64, tile: u64) -> (Vec<u64>, (f64, f64, f64)) {
    v.sort_by_key(|&(_, y)| y);
    let fx = |x: f64| (x * 65536.0).round() as i64;
    let slope = |a: (f64, i64), b: (f64, i64)| {
        if b.1 == a.1 {
            0
        } else {
            fx((b.0 - a.0) * 4.0 / (b.1 - a.1) as f64)
        }
    };
    let (dh, dm, dl) = (slope(v[0], v[2]), slope(v[0], v[1]), slope(v[1], v[2]));
    let back = v[0].1 & 3;
    let xh = fx(v[0].0) - dh * back / 4;
    let xm = fx(v[0].0) - dm * back / 4;
    let left = xh + dh * (v[1].1 - (v[0].1 & !3)) / 4 < fx(v[1].0);
    let q = |y: i64| (y as u64) & 0x3FFF;
    let x = |v: i64, d: i64| (v as u64 & 0x0FFF_FFFF) << 32 | (d as u64 & 0x3FFF_FFFF);
    let words = vec![
        op(8 + attrs)
            | u64::from(left) << 55
            | tile << 48
            | q(v[2].1) << 32
            | q(v[1].1) << 16
            | q(v[0].1),
        x(fx(v[1].0), dl),
        x(xh, dh),
        x(xm, dm),
    ];
    (
        words,
        (
            xh as f64 / 65536.0,
            (v[0].1 >> 2) as f64,
            dh as f64 / 65536.0,
        ),
    )
}

/// Attribute words for planes: each lane `(value at (0, 0), d/dx, d/dy)`
/// in units of the 32-bit value's upper half, started at the major edge
/// on the top scanline.
fn plane_words(lanes: &[(f64, f64, f64)], at: (f64, f64, f64)) -> Vec<u64> {
    let (xh, ytop, dxhdy) = at;
    let fx = |v: f64| (v * 65536.0).round() as i64;
    let mut w = [0u64; 8];
    for (lane, &(a, gx, gy)) in lanes.iter().enumerate() {
        let start = fx(a + gx * xh + gy * ytop);
        let (dx, dy) = (fx(gx), fx(gy));
        let de = fx(gy + gx * dxhdy);
        let mut put = |value: i64, int: usize, fr: usize| {
            let v = value as u64;
            w[int] |= (v >> 16 & 0xFFFF) << (48 - 16 * lane);
            w[fr] |= (v & 0xFFFF) << (48 - 16 * lane);
        };
        put(start, 0, 2);
        put(dx, 1, 3);
        put(de, 4, 6);
        put(dy, 5, 7);
    }
    w.to_vec()
}

/// The plane through three corners' values: (value at (0, 0), d/dx, d/dy).
fn plane(p: &[(f64, f64, f64); 3]) -> (f64, f64, f64) {
    let (x0, y0, a0) = p[0];
    let (x1, y1, a1) = p[1];
    let (x2, y2, a2) = p[2];
    let det = (x1 - x0) * (y2 - y0) - (x2 - x0) * (y1 - y0);
    if det.abs() < 1e-9 {
        return (a0, 0.0, 0.0);
    }
    let gx = ((a1 - a0) * (y2 - y0) - (a2 - a0) * (y1 - y0)) / det;
    let gy = ((x1 - x0) * (a2 - a0) - (x2 - x0) * (a1 - a0)) / det;
    (a0 - gx * x0 - gy * y0, gx, gy)
}

/// Corners whose major edge, top to bottom, is upright, so that nothing
/// depends on how an attribute is carried down an edge that leans.
fn upright_corners(rng: &mut Rng, v: &mut [(f64, i64); 3]) {
    v.sort_by_key(|&(_, y)| y);
    v[2].0 = v[0].0;
    if v[2].1 - v[0].1 < 8 {
        v[2].1 = v[0].1 + 8 + rng.below(40) as i64;
    }
}

fn corners(rng: &mut Rng) -> [(f64, i64); 3] {
    [0; 3].map(|_: i32| {
        (
            rng.real(-4.0, f64::from(WIDTH) + 4.0),
            rng.below(u64::from(HEIGHT + 4) << 2) as i64 - 8,
        )
    })
}

/// A random texture: 4 KiB.
fn texture_bytes(rng: &mut Rng) -> Vec<u8> {
    (0..0x1000).map(|_| (rng.next() >> 24) as u8).collect()
}

/// The combiner as TEX0 and its alpha in both cycles: (0 - 0) * 0 + TEX0.
const COMBINE_TEX0: u64 = 0x3C << 56
    | 15 << 52
    | 31 << 47
    | 7 << 44
    | 7 << 41
    | 15 << 37
    | 31 << 32
    | 15 << 28
    | 15 << 24
    | 7 << 21
    | 7 << 18
    | 1 << 15
    | 7 << 12
    | 1 << 9
    | 1 << 6
    | 7 << 3
    | 1;

/// A textured triangle over random corners: S and T planes in texels,
/// and with perspective W from a quarter to one, S and T sent times W.
fn textured_triangle(rng: &mut Rng, tile: u64, persp: bool, upright: bool) -> Vec<u64> {
    let attrs = 2;
    let mut v = corners(rng);
    if upright {
        upright_corners(rng, &mut v);
    }
    let (words, at) = edges(&mut v, attrs, tile);
    let (s0, t0) = (rng.real(0.0, 48.0), rng.real(0.0, 24.0));
    let g = |rng: &mut Rng| rng.real(-1.5, 1.5);
    let (sx, sy, tx, ty) = (g(rng), g(rng), g(rng), g(rng));
    let w0 = rng.real(0.25, 1.0);
    let (wx, wy) = (rng.real(-0.02, 0.02), rng.real(-0.04, 0.04));
    let at_corner = |x: f64, y: f64| {
        let w = if persp {
            (w0 + wx * x + wy * y).clamp(0.05, 1.0)
        } else {
            1.0
        };
        let s = s0 + sx * x + sy * y;
        let t = t0 + tx * x + ty * y;
        // In the upper half's units: S and T s10.5 (a texel is 32), W
        // with one at 0x7FFF.
        (s * w * 32.0, t * w * 32.0, w * 32767.0)
    };
    let p: Vec<(f64, f64, (f64, f64, f64))> = v
        .iter()
        .map(|&(x, y)| (x, y as f64 / 4.0, at_corner(x, y as f64 / 4.0)))
        .collect();
    let lane = |f: fn(&(f64, f64, f64)) -> f64| {
        plane(&[
            (p[0].0, p[0].1, f(&p[0].2)),
            (p[1].0, p[1].1, f(&p[1].2)),
            (p[2].0, p[2].1, f(&p[2].2)),
        ])
    };
    let lanes = [lane(|q| q.0), lane(|q| q.1), lane(|q| q.2)];
    let mut words = words;
    words.extend(plane_words(&lanes, at));
    words
}

/// One texture scene: two to four primitives sampling tiles of one
/// format, rectangles or triangles, point sampled, filtered or averaged.
fn texture_scene(rng: &mut Rng, fmt: usize, filter: u64, prim: u64) -> Scene {
    let (format, size, fname) = FORMATS[fmt];
    let image = rng.pick(&[2, 3]);
    let texture = texture_bytes(rng);
    let mut list = preamble(image, None);
    list.extend(load_all());
    let tlut = format == 2;
    let tlut_type = u64::from(tlut && rng.chance(50));
    let persp = prim >= 3;
    let upright = prim == 1 || prim == 3;
    let modes = op(0x2F)
        | u64::from(persp) << 51
        | u64::from(tlut) << 47
        | tlut_type << 46
        | u64::from(filter != 0) << 45
        | u64::from(filter == 2) << 44
        | 1 << 43
        | 1 << 42
        | 3 << 38
        | 3 << 36;
    list.push(modes);
    list.push(COMBINE_TEX0);
    for _ in 0..2 + rng.below(3) {
        let tile = rng.below(7);
        let plain = rng.chance(30);
        list.push(op(0x28));
        list.push(set_tile(rng, tile, format, size, plain));
        list.push(tile_size(rng, tile));
        list.push(op(0x27));
        if prim == 0 {
            let x0 = rng.below(u64::from(WIDTH) << 2);
            let y0 = rng.below(u64::from(HEIGHT) << 2);
            let x1 = (x0 + 4 + rng.below(u64::from(WIDTH) << 2)).min(u64::from(WIDTH + 2) << 2);
            let y1 = (y0 + 4 + rng.below(u64::from(HEIGHT) << 2)).min(u64::from(HEIGHT + 2) << 2);
            let s = rng.below(48 << 5);
            let t = rng.below(24 << 5);
            let step = |rng: &mut Rng| match rng.below(6) {
                0 => 0x200,
                1 => 0x800,
                2 => 0x100 + rng.below(0x600),
                _ => 0x400,
            };
            let (dsdx, dtdy) = (step(rng), step(rng));
            let (s, t) = if filter == 2 && rng.chance(50) {
                (s & !31 | 16, t & !31 | 16)
            } else {
                (s, t)
            };
            list.push(
                op(0x24 + u64::from(rng.chance(25)))
                    | x1 << 44
                    | y1 << 32
                    | tile << 24
                    | x0 << 12
                    | y0,
            );
            list.push(s << 48 | t << 32 | dsdx << 16 | dtdy);
        } else {
            list.extend(textured_triangle(rng, tile, persp, upright));
        }
    }
    list.push(op(0x29));
    let filt = ["point", "bilinear", "average"][filter as usize];
    let p = [
        "rect",
        "tri upright",
        "tri leaning",
        "persp upright",
        "persp leaning",
    ][prim as usize];
    Scene {
        feature: format!("texture {fname} {filt} {p}"),
        list,
        texture,
        size: image as u32,
        z: false,
    }
}

/// A background over the whole image: a texture rectangle, point sampled
/// from an RGBA16 tile of the texture, its colour and alpha as they are,
/// not blended. Memory then holds a colour that differs pixel to pixel.
fn background(rng: &mut Rng) -> Vec<u64> {
    let mut list = load_all();
    list.extend([
        op(0x2F) | 1 << 43 | 1 << 42 | 3 << 38 | 3 << 36 | u64::from(rng.chance(50)) << 8,
        COMBINE_TEX0,
        op(0x35) | 2 << 51 | 8 << 41,
        op(0x32) | (63 << 2) << 12 | (63 << 2),
        op(0x24) | u64::from(WIDTH << 2) << 44 | u64::from(HEIGHT << 2) << 32,
        rng.below(32 << 5) << 48 | rng.below(32 << 5) << 32 | 0x400 << 16 | 0x400,
        op(0x27),
    ]);
    list
}

/// A triangle of one shade throughout (its shade coefficients constant),
/// with corners anywhere, and depth on a plane when `z`; its major edge
/// upright when `upright`, so that nothing depends on how an attribute is
/// carried down an edge that leans.
fn flat_shaded(rng: &mut Rng, z: Option<(f64, f64, f64)>, upright: bool) -> Vec<u64> {
    let mut v = corners(rng);
    if upright {
        upright_corners(rng, &mut v);
    }
    let attrs = 4 | u64::from(z.is_some());
    let (mut words, at) = edges(&mut v, attrs, 0);
    let c: Vec<(f64, f64, f64)> = (0..4).map(|_| (rng.below(256) as f64, 0.0, 0.0)).collect();
    words.extend(plane_words(&c, at));
    if let Some((a, gx, gy)) = z {
        // Depth, s15.16: one lane, its two words.
        let w = plane_words(&[(a, gx, gy)], at);
        let join = |int: u64, frac: u64| (int >> 48) << 16 | frac >> 48;
        let start = join(w[0], w[2]);
        let dx = join(w[1], w[3]);
        let de = join(w[4], w[6]);
        let dy = join(w[5], w[7]);
        words.push(start << 32 | dx);
        words.push(de << 32 | dy);
    }
    words
}

/// SET_COMBINE_MODE for the blender's scenes: both cycles from SHADE,
/// PRIM and ENV, the second cycle taking the first's result in 2-cycle
/// mode.
fn blend_combine(rng: &mut Rng, two: bool) -> u64 {
    // (A - B) * C + D for colour and alpha, as indices of the inputs.
    let pick_rgb = |rng: &mut Rng| -> (u64, u64, u64, u64) {
        match rng.below(4) {
            0 => (15, 15, 31, 4),
            1 => (15, 15, 31, 3),
            2 => (4, 3, 10, 3),  // (shade - prim) * env alpha + prim
            _ => (3, 15, 4, 15), // prim * shade
        }
    };
    let pick_a = |rng: &mut Rng| -> (u64, u64, u64, u64) {
        match rng.below(3) {
            0 => (7, 7, 7, 4),
            1 => (7, 7, 7, 3),
            _ => (4, 7, 3, 7),
        }
    };
    let (a0, b0, c0, d0) = pick_rgb(rng);
    let (aa0, ab0, ac0, ad0) = pick_a(rng);
    let ((a1, b1, c1, d1), (aa1, ab1, ac1, ad1)) = if two {
        if rng.chance(50) {
            ((15, 15, 31, 0), (7, 7, 7, 0))
        } else {
            ((0, 15, 4, 15), (0, 7, 4, 7))
        }
    } else {
        ((a0, b0, c0, d0), (aa0, ab0, ac0, ad0))
    };
    op(0x3C)
        | a0 << 52
        | c0 << 47
        | aa0 << 44
        | ac0 << 41
        | a1 << 37
        | c1 << 32
        | b0 << 28
        | b1 << 24
        | aa1 << 21
        | ac1 << 18
        | d0 << 15
        | ab0 << 12
        | ad0 << 9
        | d1 << 6
        | ab1 << 3
        | ad1
}

/// One blender scene: a background, then triangles and rectangles of one
/// colour each through the blender with its sixteen select bits, its
/// enables and the coverage modes at random, in 1-cycle or 2-cycle mode.
fn blend_scene(rng: &mut Rng, two: bool, kind: u64) -> Scene {
    let image = rng.pick(&[2, 3]);
    let texture = texture_bytes(rng);
    let mut list = preamble(image, None);
    list.extend(background(rng));
    list.extend([
        op(0x38) | rng.next() >> 32,
        op(0x39) | rng.next() >> 32,
        op(0x3A) | rng.next() >> 32,
        op(0x3B) | rng.next() >> 32,
    ]);
    let force = kind & 1 != 0;
    let aa = kind & 2 != 0;
    for _ in 0..2 + rng.below(3) {
        let selects = rng.next() >> 20 & 0xFFFF;
        // Memory as an input wants image read: without it what the part
        // reads is not described, and the model reads nothing. Memory's
        // colour is select 1 of P and M (the selects' bits 15-12 and
        // 7-4), its coverage select 1 of B (3-0). (This looked at P and
        // A until 2026-12-09, so M as memory sometimes went without.)
        let reads_memory = [14, 12, 6, 4, 2, 0].iter().any(|&k| selects >> k & 3 == 1);
        let modes = op(0x2F)
            | u64::from(two) << 52
            | 3 << 38
            | 3 << 36
            | selects << 16
            | u64::from(force) << 14
            | u64::from(rng.chance(30)) << 13
            | u64::from(rng.chance(30)) << 12
            | rng.below(4) << 8
            | u64::from(rng.chance(30)) << 7
            | u64::from(reads_memory || aa || rng.chance(50)) << 6
            | u64::from(aa) << 3
            | u64::from(rng.chance(20));
        list.push(op(0x27));
        list.push(modes);
        list.push(blend_combine(rng, two));
        list.push(op(0x3A) | rng.next() >> 32);
        if rng.chance(25) {
            // A rectangle: its shade is nothing, so the combiner must not
            // read SHADE; make it PRIM.
            list.push(
                op(0x3C)
                    | 15 << 52
                    | 31 << 47
                    | 7 << 44
                    | 7 << 41
                    | 15 << 37
                    | 31 << 32
                    | 15 << 28
                    | 15 << 24
                    | 7 << 21
                    | 7 << 18
                    | 3 << 15
                    | 7 << 12
                    | 3 << 9
                    | if two { 0 } else { 3 } << 6
                    | 7 << 3
                    | if two { 0 } else { 3 },
            );
            let x0 = rng.below(u64::from(WIDTH) << 2);
            let y0 = rng.below(u64::from(HEIGHT) << 2);
            let x1 = (x0 + 4 + rng.below(u64::from(WIDTH) << 2)).min(u64::from(WIDTH) << 2);
            let y1 = (y0 + 4 + rng.below(u64::from(HEIGHT) << 2)).min(u64::from(HEIGHT) << 2);
            list.push(op(0x36) | x1 << 44 | y1 << 32 | x0 << 12 | y0);
        } else {
            list.extend(flat_shaded(rng, None, true));
        }
    }
    list.push(op(0x29));
    let c = if two { "2-cycle" } else { "1-cycle" };
    let f = if force { "force_blend" } else { "no force" };
    let a = if aa { "AA" } else { "no AA" };
    Scene {
        feature: format!("blend {c} {f} {a}"),
        list,
        texture,
        size: image as u32,
        z: false,
    }
}

/// One depth scene: the Z-buffer cleared, a background drawn without
/// depth, then triangles with depth (or the primitive's) compared and
/// written in one of the four modes.
fn z_scene(rng: &mut Rng, mode: u64, source: bool, upright: bool) -> Scene {
    let image = rng.pick(&[2, 3]);
    let texture = texture_bytes(rng);
    let clear = if rng.chance(50) {
        0xFFFC_FFFC
    } else {
        (rng.next() >> 32) as u32
    };
    let mut list = preamble(image, Some(clear));
    list.extend(background(rng));
    for _ in 0..3 + rng.below(4) {
        let compare = rng.chance(85);
        let update = rng.chance(85);
        let aa = rng.chance(40);
        let modes = op(0x2F)
            | 3 << 38
            | 3 << 36
            | mode << 10
            | u64::from(rng.chance(30)) << 8
            | u64::from(rng.chance(50)) << 6
            | u64::from(update) << 5
            | u64::from(compare) << 4
            | u64::from(aa) << 3
            | u64::from(source) << 2;
        list.push(op(0x27));
        list.push(modes);
        list.push(
            op(0x3C)
                | 15 << 52
                | 31 << 47
                | 7 << 44
                | 7 << 41
                | 15 << 37
                | 31 << 32
                | 15 << 28
                | 15 << 24
                | 7 << 21
                | 7 << 18
                | 4 << 15
                | 7 << 12
                | 4 << 9
                | 4 << 6
                | 7 << 3
                | 4,
        );
        if source {
            let z = rng.below(1 << 15);
            let bit = 1 << rng.below(16);
            let dz = rng.pick(&[0, 1, 16, bit]);
            list.push(op(0x2E) | z << 16 | dz);
        }
        // Depth from 0 to the farthest, changing up to 2 048 a pixel.
        let a = rng.real(0.0, 32767.0);
        let g = |rng: &mut Rng| rng.real(-1.0, 1.0) * f64::from(1 << rng.below(12));
        let (gx, gy) = (g(rng), g(rng));
        list.extend(flat_shaded(
            rng,
            Some((a - gx * 16.0 - gy * 8.0, gx, gy)),
            upright,
        ));
    }
    list.push(op(0x29));
    let names = ["opaque", "interpenetrating", "transparent", "decal"];
    Scene {
        feature: format!(
            "z {} {} {}",
            names[mode as usize],
            if source { "prim" } else { "pixel" },
            if upright { "upright" } else { "any edge" }
        ),
        list,
        texture,
        size: image as u32,
        z: true,
    }
}

// ---------------------------------------------------------------------------
// Comparison
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Tally {
    scenes: u32,
    scenes_equal: u32,
    skipped: u32,
    pixels: u64,
    colour_equal: u64,
    cvg_equal: u64,
    z_words: u64,
    z_equal: u64,
    worst: Option<String>,
}

fn compare(h: &Path, scene: &Scene, tag: &str, tally: &mut Tally) {
    let Ok(model) = on_model(&scene.list, Some(&scene.texture)) else {
        tally.skipped += 1;
        return;
    };
    let alp = on_witness(h, &scene.list, Some(&scene.texture), tag);
    tally.scenes += 1;
    let bytes = if scene.size == 3 { 4 } else { 2 };
    let mut equal = true;
    let mut first = None;
    for p in 0..WIDTH * HEIGHT {
        let at = (IMAGE + bytes * p) as usize;
        let m = &model[at..at + bytes as usize];
        let a = &alp[at..at + bytes as usize];
        if m.iter().all(|&b| b == 0) && a.iter().all(|&b| b == 0) {
            continue;
        }
        tally.pixels += 1;
        let (mc, ac, mv, av) = if bytes == 4 {
            (
                u32::from_be_bytes([0, m[0], m[1], m[2]]),
                u32::from_be_bytes([0, a[0], a[1], a[2]]),
                m[3],
                a[3],
            )
        } else {
            let (mw, aw) = (
                u16::from_be_bytes([m[0], m[1]]),
                u16::from_be_bytes([a[0], a[1]]),
            );
            (
                u32::from(mw >> 1),
                u32::from(aw >> 1),
                (mw & 1) as u8,
                (aw & 1) as u8,
            )
        };
        tally.colour_equal += u64::from(mc == ac);
        tally.cvg_equal += u64::from(mv == av);
        if mc != ac || mv != av {
            equal = false;
            first.get_or_insert((p % WIDTH, p / WIDTH, mc, mv, ac, av));
        }
    }
    if scene.z {
        for p in 0..WIDTH * HEIGHT {
            let at = (ZBUF + 2 * p) as usize;
            tally.z_words += 1;
            if model[at..at + 2] == alp[at..at + 2] {
                tally.z_equal += 1;
            } else {
                equal = false;
            }
        }
    }
    if equal {
        tally.scenes_equal += 1;
    } else {
        let w = tally.worst.get_or_insert_with(String::new);
        if w.len() < 200 {
            w.push_str(&format!(
                " {}:{first:x?}",
                tag.rsplit('-').next().unwrap_or("")
            ));
        }
    }
}

fn report(tallies: &BTreeMap<String, Tally>) {
    for (k, t) in tallies {
        println!(
            "{k:36} scenes {:3}/{:3} skip {:2}  colour {:6}/{:6}  cvg {:6}/{:6}  z {:6}/{:6}  {}",
            t.scenes_equal,
            t.scenes,
            t.skipped,
            t.colour_equal,
            t.pixels,
            t.cvg_equal,
            t.pixels,
            t.z_equal,
            t.z_words,
            t.worst.as_deref().unwrap_or("")
        );
    }
}

/// Scenes equal and scenes compared, over every tally.
fn totals(tallies: &BTreeMap<String, Tally>) -> (u32, u32) {
    tallies
        .values()
        .fold((0, 0), |(e, n), t| (e + t.scenes_equal, n + t.scenes))
}

/// How many scenes of each kind: four, or `RETICLE_ANGRYLION_SCENES`.
/// The totals are pinned only at four.
fn count() -> u64 {
    std::env::var("RETICLE_ANGRYLION_SCENES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(4)
}

#[test]
fn blender() {
    let Some(h) = harness() else { return };
    let mut tallies = BTreeMap::new();
    for two in [false, true] {
        for kind in 0..4 {
            for i in 0..4 * count() {
                let mut rng = Rng(0x0B1E_4D00 ^ u64::from(two) << 40 ^ kind << 32 ^ i);
                for _ in 0..4 {
                    rng.next();
                }
                let scene = blend_scene(&mut rng, two, kind);
                let tag = format!("{}-{i}", scene.feature.replace(' ', "_"));
                let t = tallies.entry(scene.feature.clone()).or_default();
                compare(&h, &scene, &tag, t);
            }
        }
    }
    report(&tallies);
    if count() == 4 {
        assert_eq!(totals(&tallies), (101, 102), "the pinned agreement moved");
    }
}

#[test]
fn depth() {
    let Some(h) = harness() else { return };
    let mut tallies = BTreeMap::new();
    for mode in 0..4 {
        for source in [false, true] {
            for upright in [true, false] {
                for i in 0..4 * count() {
                    let mut rng = Rng(0x0D3F_7400
                        ^ mode << 40
                        ^ u64::from(source) << 36
                        ^ u64::from(upright) << 32
                        ^ i);
                    for _ in 0..4 {
                        rng.next();
                    }
                    let scene = z_scene(&mut rng, mode, source, upright);
                    let tag = format!("{}-{i}", scene.feature.replace(' ', "_"));
                    let t = tallies.entry(scene.feature.clone()).or_default();
                    compare(&h, &scene, &tag, t);
                }
            }
        }
    }
    report(&tallies);
    if count() == 4 {
        assert_eq!(totals(&tallies), (185, 231), "the pinned agreement moved");
    }
}

#[test]
fn textures() {
    let Some(h) = harness() else { return };
    let mut tallies = BTreeMap::new();
    for fmt in 0..FORMATS.len() {
        for filter in 0..3 {
            for prim in 0..5 {
                for i in 0..count() {
                    let mut rng =
                        Rng(0x1234_5678 ^ (fmt as u64) << 40 ^ filter << 32 ^ prim << 24 ^ i);
                    for _ in 0..4 {
                        rng.next();
                    }
                    let scene = texture_scene(&mut rng, fmt, filter, prim);
                    let tag = format!("{}-{i}", scene.feature.replace(' ', "_"));
                    let t = tallies.entry(scene.feature.clone()).or_default();
                    compare(&h, &scene, &tag, t);
                }
            }
        }
    }
    report(&tallies);
    if count() == 4 {
        assert_eq!(totals(&tallies), (289, 540), "the pinned agreement moved");
    }
}

// ---------------------------------------------------------------------------
// The corpus, bisected
// ---------------------------------------------------------------------------

#[test]
fn corpus() {
    let Some(h) = harness() else { return };
    let text =
        std::fs::read_to_string(root().join("testdata/ip/n64_rdp_corpus.txt")).expect("the corpus");
    let cases: Vec<Case> = rdp_corpus::parse(&text);
    let mut agree = 0;
    for case in &cases {
        let tex = case.texture.map(rdp_corpus::texture_bytes);
        let mut at = 0;
        let mut found = None;
        let (mut modes, mut size) = (0u64, 0u64);
        while at < case.list.len() {
            let w = case.list[at];
            let n = n64::rdp::command_words(w);
            let o = w >> 56 & 0x3F;
            at += n;
            if o == 0x2F {
                modes = w;
            }
            if o == 0x3F {
                size = w >> 51 & 3;
            }
            if !(0x08..=0x0F).contains(&o) && !matches!(o, 0x24 | 0x25 | 0x36) {
                continue;
            }
            let Ok(m) = on_model(&case.list[..at], tex.as_deref()) else {
                break;
            };
            let a = on_witness(&h, &case.list[..at], tex.as_deref(), "bisect");
            let (from, to) = rdp_corpus::WINDOW;
            let d: Vec<u32> = (2 * from..2 * to)
                .filter(|&i| m[i as usize] != a[i as usize])
                .collect();
            if !d.is_empty() {
                let cycle = ["1-cycle", "2-cycle", "copy", "fill"][(modes >> 52 & 3) as usize];
                found = Some(format!(
                    "command {} ({o:02x}), {cycle}, a {}-bit image: {} bytes differ, the first at {:x}",
                    at - n,
                    4 << size,
                    d.len(),
                    d[0]
                ));
                break;
            }
        }
        agree += u32::from(found.is_none());
        println!(
            "{:14} {}",
            case.name,
            found.unwrap_or_else(|| "agree".into())
        );
    }
    assert_eq!((agree, cases.len()), (31, 91), "the pinned agreement moved");
}

/// TMEM where every sixteen-bit texel says where it is: texel k is
/// RGBA16 with k's upper five bits in red, the next five in green and
/// the lowest in blue's top bit.
fn index_texture() -> Vec<u8> {
    let mut t = Vec::new();
    for k in 0..2048u16 {
        let v = (k >> 6) << 11 | (k >> 1 & 31) << 6 | (k & 1) << 5 | 1;
        t.extend(v.to_be_bytes());
    }
    t
}

fn index_of(px: &[u8]) -> i32 {
    i32::from(px[0] >> 3) << 6 | i32::from(px[1] >> 3) << 1 | i32::from(px[2] >> 7)
}

/// A rectangle over row 0 sampling an index texture through tile 0 from
/// S at `s` by `dsdx` a pixel, point sampled; the TMEM index each pixel
/// took, on the model and the witness.
fn probe(h: &Path, tile: u64, size: u64, s: i64, dsdx: i64) -> (Vec<i32>, Vec<i32>) {
    let mut list = preamble(3, None);
    list.extend(load_all());
    list.push(op(0x2F) | 1 << 43 | 1 << 42 | 3 << 38 | 3 << 36);
    list.push(COMBINE_TEX0);
    list.push(op(0x28));
    list.push(op(0x35) | tile);
    list.push(op(0x32) | size);
    list.push(op(0x27));
    list.push(op(0x24) | u64::from(WIDTH << 2) << 44 | 4 << 32);
    list.push((s as u64 & 0xFFFF) << 48 | (dsdx as u64 & 0xFFFF) << 16 | 0x400);
    list.push(op(0x29));
    let texture = index_texture();
    let m = on_model(&list, Some(&texture)).unwrap();
    let a = on_witness(h, &list, Some(&texture), "probe");
    let row = |img: &[u8]| {
        (0..WIDTH)
            .map(|x| {
                let at = (IMAGE + 4 * x) as usize;
                if img[at..at + 4] == [0; 4] {
                    -1
                } else {
                    index_of(&img[at..at + 4])
                }
            })
            .collect()
    };
    (row(&m), row(&a))
}

/// Load RGBA32 through its own tile and read it back through another.
/// Each source word occupies four bytes per half. The base and pitch
/// are in eight-byte units per half. Cover both loads and both row parities.
#[test]
fn rgba32_loads_and_sampling_agree_on_the_base_and_pitch() {
    let Some(h) = harness() else { return };
    let texture: Vec<u8> = (0..32u8)
        .flat_map(|n| [n * 7 + 8, 248 - n * 6, n * 3 + 9, 255])
        .collect();
    for block in [false, true] {
        for base in [0u64, 1, 8] {
            let mut list = preamble(3, None);
            let tile = op(0x35) | 3 << 51 | base << 32;
            list.extend([
                op(0x3d) | 3 << 51 | 7 << 32 | u64::from(TEXTURE),
                tile | if block { 0 } else { 2 << 41 } | 7 << 24,
                op(0x26),
                if block {
                    op(0x33) | 7 << 24 | 31 << 12 | 512
                } else {
                    op(0x34) | 7 << 24 | 28 << 12 | 12
                },
                op(0x27),
                op(0x2f) | 1 << 43 | 1 << 42 | 3 << 38 | 3 << 36,
                COMBINE_TEX0,
                op(0x28),
                tile | 2 << 41,
                op(0x32) | 28 << 12 | 12,
                op(0x27),
                op(0x24) | 32 << 44 | 16 << 32,
                0x400 << 16 | 0x400,
                op(0x29),
            ]);
            let m = on_model(&list, Some(&texture)).unwrap();
            let a = on_witness(&h, &list, Some(&texture), "rgba32-load");
            for y in 0..4 {
                for x in 0..8 {
                    let at = (IMAGE + 4 * (y * WIDTH + x)) as usize;
                    assert_eq!(
                        &m[at..at + 3],
                        &a[at..at + 3],
                        "block {block}, base {base}, x {x}, y {y}"
                    );
                }
            }
        }
    }
}

#[test]
fn a_32_bit_tile_counts_its_line_in_each_half() {
    let Some(h) = harness() else { return };
    for (tmem, line) in [(0u64, 4u64), (8, 2), (16, 3), (1, 1)] {
        let mut list = preamble(3, None);
        list.extend(load_all());
        list.push(op(0x2F) | 1 << 43 | 1 << 42 | 3 << 38 | 3 << 36);
        list.push(COMBINE_TEX0);
        list.push(op(0x28));
        list.push(op(0x35) | 3 << 51 | line << 41 | tmem << 32);
        list.push(op(0x32) | (63 << 2) << 12 | (63 << 2));
        list.push(op(0x27));
        list.push(op(0x24) | u64::from(WIDTH << 2) << 44 | 16 << 32);
        list.push(0x400 << 16 | 0x400);
        list.push(op(0x29));
        let texture = index_texture();
        let m = on_model(&list, Some(&texture)).unwrap();
        let a = on_witness(&h, &list, Some(&texture), "rgba32");
        println!("tmem {tmem} line {line}");
        for y in 0..4 {
            let k = |img: &[u8], x: u32| {
                let at = (IMAGE + 4 * (y * WIDTH + x)) as usize;
                let v = u16::from_be_bytes([img[at], img[at + 1]]);
                i32::from(v >> 11) << 6 | i32::from(v >> 6 & 31) << 1 | i32::from(v >> 5 & 1)
            };
            let (mk, ak): (Vec<i32>, Vec<i32>) = (
                (0..4).map(|x| k(&m, x)).collect(),
                (0..4).map(|x| k(&a, x)).collect(),
            );
            println!("  t {y}: model {mk:?} witness {ak:?}");
            assert_eq!(mk, ak, "tmem {tmem} line {line} row {y}");
        }
    }
}

#[test]
fn a_rectangle_s_coordinate_starts_where_its_edge_is() {
    let Some(h) = harness() else { return };
    for (x0, y0) in [
        (8u64, 8u64),
        (9, 8),
        (10, 8),
        (11, 8),
        (12, 9),
        (8, 10),
        (8, 11),
        (8, 12),
    ] {
        let rect = op(0x24) | (24u64 << 2) << 44 | (8u64 << 2) << 32 | x0 << 12 | y0;
        // Row of the first drawn line.
        let mut list = preamble(3, None);
        list.extend(load_all());
        list.push(op(0x2F) | 1 << 43 | 1 << 42 | 3 << 38 | 3 << 36);
        list.push(COMBINE_TEX0);
        list.push(op(0x35) | 2 << 51 | 8 << 41);
        list.push(op(0x32) | (63 << 2) << 12 | (63 << 2));
        list.push(rect);
        list.push(0x400 << 16 | 0x400);
        list.push(op(0x29));
        let texture = index_texture();
        let m = on_model(&list, Some(&texture)).unwrap();
        let a = on_witness(&h, &list, Some(&texture), "start");
        let first = |img: &[u8]| {
            for y in 0..HEIGHT {
                for x in 0..WIDTH {
                    let at = (IMAGE + 4 * (y * WIDTH + x)) as usize;
                    if img[at..at + 4] != [0; 4] {
                        let k = index_of(&img[at..at + 4]);
                        return (x, y, k % 32, k / 32);
                    }
                }
            }
            (0, 0, 0, 0)
        };
        println!(
            "x0 {} y0 {}: model first (x, y, s, t) {:?} witness {:?}",
            x0 as f64 / 4.0,
            y0 as f64 / 4.0,
            first(&m),
            first(&a)
        );
        assert_eq!(first(&m), first(&a));
    }
}

fn tlut_texture() -> Vec<u8> {
    // Low TMEM: CI8 indices 0, 1, 2, ... ; upper: entry i copy c is
    // RGBA16 with red = i & 31, green = c * 8 + 1, blue = (i >> 5) | 16.
    let mut texture = vec![0u8; 4096];
    for (i, b) in texture[..2048].iter_mut().enumerate() {
        *b = i as u8;
    }
    for i in 0..256usize {
        for c in 0..4usize {
            let v: u16 = ((i as u16 & 31) << 11)
                | ((c as u16 * 8 + 1) << 6)
                | (((i as u16 >> 5) | 16) << 1)
                | 1;
            let at = 2048 + i * 8 + c * 2;
            texture[at..at + 2].copy_from_slice(&v.to_be_bytes());
        }
    }
    texture
}

#[test]
fn each_tap_reads_its_own_copy_of_a_palette_entry() {
    let Some(h) = harness() else { return };
    let texture = tlut_texture();
    for (fmt, size, tt, pal, st) in [
        (2u64, 1u64, 0u64, 0u64, 0u64),
        (2, 1, 0, 0, 16 << 16),
        (2, 1, 0, 0, 8 << 16),
        (2, 1, 0, 0, 16),
        (2, 1, 0, 0, 8),
        (2, 1, 0, 0, 16 << 16 | 16),
        (0, 2, 0, 0, 16 << 16 | 16),
        (0, 3, 0, 0, 0),
        (3, 2, 0, 0, 0),
        (4, 1, 0, 0, 0),
        (3, 0, 0, 0, 0),
    ] {
        for filt in [0u64, 1 << 45, 3 << 44] {
            let mut list = preamble(3, None);
            list.extend(load_all());
            list.push(op(0x2F) | filt | 1 << 47 | tt << 46 | 1 << 43 | 1 << 42 | 3 << 38 | 3 << 36);
            list.push(COMBINE_TEX0);
            list.push(op(0x35) | fmt << 53 | size << 51 | 8 << 41 | pal << 20);
            list.push(op(0x32) | (63 << 2) << 12 | (63 << 2));
            list.push(op(0x24) | (8u64 << 2) << 44 | (2u64 << 2) << 32);
            list.push(st << 32 | 0x400 << 16 | 0x400);
            list.push(op(0x29));
            let m = on_model(&list, Some(&texture));
            let a = on_witness(&h, &list, Some(&texture), "tlut");
            println!("fmt {fmt} size {size} type {tt} pal {pal} st {st:x} filt {filt:x}");
            for y in 0..2 {
                for x in 0..4 {
                    let at = (IMAGE + 4 * (y * WIDTH + x)) as usize;
                    let mm = m.as_ref().expect("the model draws it")[at..at + 4].to_vec();
                    println!(
                        "  ({x},{y}) model {mm:02x?} witness {:02x?}",
                        &a[at..at + 4]
                    );
                    assert_eq!(mm, &a[at..at + 4]);
                }
            }
        }
    }
}

/// Pixels equal, pixels differing, the first difference (x, y, model's
/// T, witness's T), and row 4 as (x, model's T, witness's T).
type TriT = (u32, u32, Option<(u32, u32, i32, i32)>, Vec<(u32, i32, i32)>);

/// A triangle with S nothing and T's four coefficients given raw, in
/// texels, point sampled from the index texture.
fn tri_raw(h: &Path, mut v: [(f64, i64); 3], t: [f64; 4]) -> TriT {
    let (mut words, _) = edges(&mut v, 2, 0);
    let fx = |x: f64| (x * 32.0 * 65536.0).round() as i64 as u64;
    let mut w = [0u64; 8];
    let lane = 1;
    for (int, frac, val) in [
        (0, 2, t[0] + 0.25),
        (1, 3, t[1]),
        (4, 6, t[2]),
        (5, 7, t[3]),
    ] {
        let v = fx(val);
        w[int] |= (v >> 16 & 0xFFFF) << (48 - 16 * lane);
        w[frac] |= (v & 0xFFFF) << (48 - 16 * lane);
    }
    words.extend(w);
    let mut list = preamble(3, None);
    list.extend(load_all());
    list.push(op(0x2F) | 1 << 43 | 1 << 42 | 3 << 38 | 3 << 36);
    list.push(COMBINE_TEX0);
    list.push(op(0x35) | 2 << 51 | 8 << 41);
    list.push(op(0x32) | (1023 << 2) << 12 | (1023 << 2));
    list.extend(&words);
    list.push(op(0x29));
    let texture = index_texture();
    let m = on_model(&list, Some(&texture)).unwrap();
    let a = on_witness(h, &list, Some(&texture), "trit");
    let (mut same, mut diff, mut first) = (0, 0, None);
    let mut row = Vec::new();
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            let at = (IMAGE + 4 * (y * WIDTH + x)) as usize;
            let (mm, aa) = (&m[at..at + 4], &a[at..at + 4]);
            if mm == [0; 4] && aa == [0; 4] {
                continue;
            }
            if y == 4 {
                row.push((x, index_of(mm) / 32, index_of(aa) / 32));
            }
            if mm == aa {
                same += 1;
            } else {
                diff += 1;
                first.get_or_insert((x, y, index_of(mm) / 32, index_of(aa) / 32));
            }
        }
    }
    (same, diff, first, row)
}

#[test]
fn an_edge_that_leans_out_carries_texture_differently() {
    let Some(h) = harness() else { return };
    let mut differ = Vec::new();
    let tri = [(20.0, 0i64), (31.0, 24i64), (5.0, 60i64)];
    for t in [
        [16.0, 0.25, 0.0, 0.0],
        [2.0, 0.25, 0.0, 0.0],
        [0.0, 0.25, 0.0, 0.0],
        [16.0, 0.125, 0.0, 0.0],
        [16.0, 0.375, 0.0, 0.0],
        [16.0, 0.75, 0.0, 0.0],
        [16.0, 1.0, 0.0, 0.0],
        [16.0, 0.03125, 0.0, 0.0],
    ] {
        let r = tri_raw(&h, tri, t);
        println!(
            "T {t:?}: same {} diff {} first {:?}\n   row4 {:?}",
            r.0, r.1, r.2, r.3
        );
        differ.push(r.1);
    }
    // Pinned: the two readings part here, and nothing decides which is
    // the console's. A change to either side shows.
    assert_eq!(differ, [134, 134, 93, 0, 134, 134, 134, 0]);
}

#[test]
fn a_clamp_s_top_is_the_corners_whole_texels() {
    let Some(h) = harness() else { return };
    // RGBA16, line 8 words (32 texels), clamp S, no mask.
    for (sl, sh) in [
        (0u64, 40u64),
        (7, 98),
        (6, 98),
        (5, 97),
        (4, 99),
        (3, 96),
        (1, 2),
    ] {
        let tile = 2 << 51 | 8 << 41 | 1 << 9;
        let size = sl << 44 | sh << 12 | 40;
        // S from -2 texels by a quarter texel a pixel.
        let start = (sh as i64 / 4 - 3) * 32;
        let (m, a) = probe(&h, tile, size, start, 0x100);
        println!("sl {sl} sh {sh}\n m {m:?}\n a {a:?}");
        assert_eq!(m, a, "corners {sl} and {sh}");
    }
}

/// The blender against memory's coverage, one pixel a setting: on a
/// 32-bit image of sixteen by sixteen at [`TEXTURE`], whose memory starts
/// green with a coverage of three (one in the right half), each line is
/// first given a depth whose dz is two to the line's number; then each
/// pixel of the left half is blended forced, under a full rectangle,
/// and each of the right half dividing, under a triangle that covers
/// part of it — at a primitive depth whose dz is two to the column's
/// number, depth compared, with B memory's coverage.
///
/// The two readings agree on every pixel since 2026-12-09, when the
/// model took the second reading's rule (`docs/n64.md` section 10): A
/// and B are moved right by how far the pixel's dz is above memory's and
/// memory's above the pixel's; and dividing, M counts one more and not
/// four. On the model's rule before that, 255 of the 256 pixels differ
/// (measured when this was written).
///
/// What it does not hold: which of the two is the console's, which no
/// document read and no capture says.
#[test]
fn the_blender_moves_a_and_b_by_how_far_the_dz_are_apart() {
    let Some(h) = harness() else { return };
    let mut image = vec![0u8; 0x1000];
    for p in 0..256 {
        let cvg = if p % 16 < 8 { 3 } else { 1 };
        image[4 * p..4 * p + 4].copy_from_slice(&[0, 0xFF, 0, cvg << 5]);
    }
    let selects: u64 = 1 << 6 | 1 << 4 | 1 << 2 | 1;
    let mut list = vec![
        op(0x3F) | 3 << 51 | 15 << 32 | u64::from(TEXTURE),
        op(0x2D) | (16 << 2) << 12 | (16 << 2),
        op(0x3E) | u64::from(ZBUF),
        // PRIMITIVE's colour and alpha, both cycles.
        op(0x3C)
            | 15 << 52
            | 31 << 47
            | 7 << 44
            | 7 << 41
            | 15 << 37
            | 31 << 32
            | 15 << 28
            | 15 << 24
            | 7 << 21
            | 7 << 18
            | 3 << 15
            | 7 << 12
            | 3 << 9
            | 3 << 6
            | 7 << 3
            | 3,
    ];
    for y in 0..16u64 {
        // The line's depth and dz, memory's colour and coverage kept.
        list.extend([
            op(0x27),
            op(0x2F) | 3 << 38 | 3 << 36 | 3 << 8 | 1 << 6 | 1 << 5 | 1 << 2,
            op(0x3A) | 0x00FF_00FF,
            op(0x2E) | 0x4000 << 16 | 1 << y,
            op(0x36) | (16 << 2) << 44 | ((y + 1) << 2) << 32 | y << 2,
            op(0x27),
            op(0x2F)
                | 3 << 38
                | 3 << 36
                | selects << 16
                | 1 << 14
                | 1 << 6
                | 1 << 4
                | 1 << 3
                | 1 << 2,
            op(0x3A) | 0xFF00_00BC,
        ]);
        // Forced, in front by a little.
        for x in 0..8u64 {
            list.push(op(0x2E) | 0x3FF0 << 16 | 1 << (2 * x));
            list.push(op(0x36) | ((x + 1) << 2) << 44 | ((y + 1) << 2) << 32 | x << 12 | y << 2);
        }
        list.extend([
            op(0x27),
            op(0x2F) | 3 << 38 | 3 << 36 | selects << 16 | 1 << 6 | 1 << 4 | 1 << 3 | 1 << 2,
        ]);
        // Dividing, at memory's depth: part of the pixel covered.
        for x in 8..16u64 {
            list.push(op(0x2E) | 0x4000 << 16 | 1 << (2 * (x - 8) + 1));
            let (fx, fy) = (x as f64, (y * 4) as i64);
            let mut v = [(fx + 0.01, fy), (fx + 0.99, fy + 1), (fx + 0.01, fy + 2)];
            list.extend(edges(&mut v, 0, 0).0);
        }
    }
    list.push(op(0x29));
    assert!(LIST + 8 * list.len() as u32 <= ZBUF, "the list fits");
    let m = on_model(&list, Some(&image)).expect("the model has it all");
    let a = on_witness(&h, &list, Some(&image), "dz");
    let mut values = std::collections::BTreeSet::new();
    for y in 0..16u32 {
        let row = |img: &[u8]| -> Vec<String> {
            (0..16u32)
                .map(|x| {
                    let at = (TEXTURE + 4 * (16 * y + x)) as usize;
                    format!("{:02x}{:02x}", img[at], img[at + 1])
                })
                .collect()
        };
        let (mr, ar) = (row(&m), row(&a));
        println!("dz 2^{y:2}: {}", ar.join(" "));
        values.extend(ar.iter().cloned());
        assert_eq!(mr, ar, "line {y}");
    }
    // Not one value throughout: the shifts were reached.
    assert!(values.len() > 12, "{values:?}");
}

/// A setting of `alpha_compare_in_two_cycles_takes_the_next_pixel`: its
/// name, 2-cycle mode, the fixup's bits, each cycle's alpha selects, the
/// primitives, the scissor's right and whether a texture is loaded.
type CompareSetting = (
    &'static str,
    u64,
    u64,
    [u64; 4],
    [u64; 4],
    Vec<u64>,
    u64,
    bool,
);

/// Alpha compare in 2-cycle mode: "Alpha compare uses the output of the
/// first combiner cycle of the next pixel as the value to compare to the
/// threshold" `[W: Commands, Set Other Modes, Hazards]`, and the witness
/// does just that — the next in the walker's order, to the right with
/// the major edge on the left and to the left with it on the right,
/// after the alpha fixup with that pixel's own coverage; at a line's
/// last pixel in that order, the pixel one past the span, which has
/// none. Model and witness draw the same pixels in every setting since
/// 2026-12-09, when the model took the rule (`docs/n64.md` section 10).
/// **Before it**, when the model compared the pixel's own last cycle,
/// the first three settings differed in 32, 2 and 32 pixels and the
/// fourth, 1-cycle mode, in none: this test pinned that.
///
/// Each setting is a list of its own over four lines of a 32-bit image:
/// two triangles, the major edge on the left and then on the right,
/// the first cycle's alpha SHADE's rising 16 a pixel to the right, the
/// second cycle's ENVIRONMENT's, 0xC0; the threshold 0x80. Settings:
/// plain, `alpha_cvg_select`, `cvg_x_alpha`, both, 1-cycle mode with
/// SHADE's alpha in both cycles; the first cycle SHADE's alpha plus
/// ENVIRONMENT's, which runs past 255 into the nine bits' clamp to 255
/// and then to 0; the same triangles under a scissor that ends their
/// lines early, so that the pixel one past is past the scissor; and the
/// first cycle TEX0's alpha, random IA16 texels, on a rectangle and on
/// two triangles, so that it is the next pixel's texel that is read.
/// What it would not catch: a rule for pixels the walker does not reach
/// at all, or one that only a depth or memory's coverage would show.
#[test]
fn alpha_compare_in_two_cycles_takes_the_next_pixel() {
    let Some(h) = harness() else { return };
    // Alpha's (A, B, C, D) in each cycle; the colour is PRIMITIVE's.
    let combine = |a0: [u64; 4], a1: [u64; 4]| {
        op(0x3C)
            | 15 << 52
            | 31 << 47
            | a0[0] << 44
            | a0[2] << 41
            | 15 << 37
            | 31 << 32
            | 15 << 28
            | 15 << 24
            | a1[0] << 21
            | a1[2] << 18
            | 3 << 15
            | a0[1] << 12
            | a0[3] << 9
            | 3 << 6
            | a1[1] << 3
            | a1[3]
    };
    const SHADE: [u64; 4] = [7, 7, 7, 4];
    const ENV: [u64; 4] = [7, 7, 7, 5];
    const SHADE_ENV: [u64; 4] = [4, 7, 6, 5];
    const TEX0: [u64; 4] = [7, 7, 7, 1];
    // attrs: 4 shade, 2 texture; S one texel a pixel, T one a line.
    let triangle = |v: [(f64, i64); 3], attrs: u64| {
        let mut v = v;
        let (mut words, at) = edges(&mut v, attrs, 0);
        if attrs & 4 != 0 {
            words.extend(plane_words(
                &[
                    (200.0, 0.0, 0.0),
                    (100.0, 0.0, 0.0),
                    (50.0, 0.0, 0.0),
                    (4.0, 16.0, 0.0),
                ],
                at,
            ));
        }
        if attrs & 2 != 0 {
            words.extend(plane_words(
                &[(0.0, 32.0, 0.0), (0.0, 0.0, 32.0), (0.0, 0.0, 0.0)],
                at,
            ));
        }
        words
    };
    let pair = |attrs: u64| {
        let mut w = triangle([(0.0, 0), (31.9, 4), (0.0, 8)], attrs);
        w.extend(triangle([(31.9, 8), (0.0, 12), (31.9, 16)], attrs));
        w
    };
    // (name, 2-cycle, other modes' fixup bits, first cycle, last cycle,
    // the primitives, a scissor's right in pixels, textured).
    let (acs, cxa) = (1u64 << 13, 1u64 << 12);
    let settings: Vec<CompareSetting> = vec![
        ("plain", 1, 0, SHADE, ENV, pair(4), 32, false),
        ("alpha_cvg_select", 1, acs, SHADE, ENV, pair(4), 32, false),
        ("cvg_x_alpha", 1, cxa, SHADE, ENV, pair(4), 32, false),
        ("both", 1, acs | cxa, SHADE, ENV, pair(4), 32, false),
        ("1-cycle", 0, 0, SHADE, SHADE, pair(4), 32, false),
        ("past 255", 1, 0, SHADE_ENV, ENV, pair(4), 32, false),
        ("scissored", 1, 0, SHADE, ENV, pair(4), 20, false),
        (
            "scissored, cvg_x_alpha",
            1,
            cxa,
            SHADE,
            ENV,
            pair(4),
            20,
            false,
        ),
        (
            "TEX0 on a rectangle",
            1,
            0,
            TEX0,
            ENV,
            vec![
                op(0x24) | (32 << 2) << 44 | (4 << 2) << 32,
                0x400 << 16 | 0x400,
            ],
            32,
            true,
        ),
        ("TEX0 on triangles", 1, 0, TEX0, ENV, pair(2), 32, true),
        (
            "TEX0 on triangles, cvg_x_alpha",
            1,
            cxa,
            TEX0,
            ENV,
            pair(2),
            32,
            true,
        ),
    ];
    let mut rng = Rng(0x00A1_FAC0);
    let texture = texture_bytes(&mut rng);
    let mut differ = Vec::new();
    for (name, two, fixup, a0, a1, prims, right, textured) in settings {
        let mut list = preamble(3, None);
        list.push(op(0x2D) | (right << 2) << 12 | u64::from(HEIGHT << 2));
        if textured {
            list.extend(load_all());
            // IA16, a line of 32 texels, masked to 32 both ways.
            list.push(op(0x35) | 3 << 53 | 2 << 51 | 8 << 41 | 5 << 14 | 5 << 4);
        }
        list.extend([
            op(0x3A) | 0xAABB_CC40,
            op(0x3B) | 0x1122_33C0,
            op(0x39) | 0x0000_0080,
            combine(a0, a1),
            op(0x2F) | two << 52 | 1 << 43 | 1 << 42 | 3 << 38 | 3 << 36 | 2 << 8 | fixup | 1,
        ]);
        list.extend(prims);
        list.push(op(0x29));
        let m = on_model(&list, Some(&texture)).expect("the model has it");
        let a = on_witness(&h, &list, Some(&texture), "alpha compare");
        let (mut n, mut drawn) = (0, 0);
        for y in 0..4 {
            for x in 0..WIDTH {
                let at = (IMAGE + 4 * (y * WIDTH + x)) as usize;
                n += u32::from((m[at + 3] != 0) != (a[at + 3] != 0));
                drawn += u32::from(a[at + 3] != 0);
            }
        }
        println!("{name:32} drawn by the witness {drawn:3}, by one reading and not the other {n}");
        let image =
            |img: &[u8]| img[IMAGE as usize..(IMAGE + 4 * WIDTH * HEIGHT) as usize].to_vec();
        differ.push(n + u32::from(image(&m) != image(&a)));
        // The compare took something away and left something.
        assert!(drawn > 0 && drawn < 4 * right as u32 - 4, "{name}: {drawn}");
    }
    assert!(differ.iter().all(|&n| n == 0), "{differ:?}");
}

/// The depth compare's slack where the stored depth is coarse, as a
/// decal that is drawn only within it: each line is memory at one depth
/// with a dz of two to the line's number (or, the other way round, the
/// pixel's dz so), and each pixel along it is a power of two of steps in
/// front of it or behind it. Model and witness draw the same pixels at
/// every depth since 2026-12-09, when the model took the witness's rule:
/// where the stored depth's exponent is one of the three lowest, memory's
/// dz counts twice over and at least twice the format's step there
/// (`docs/n64.md` section 10). Before it, at 0x2000, 0x4000 and 0x6000
/// they differed; at 0x7000 and above they agreed.
#[test]
fn memory_s_dz_widens_where_the_depth_is_coarse() {
    let Some(h) = harness() else { return };
    for (memory_rows, at, behind) in [
        (true, 0x2000u64, false),
        (true, 0x4000, false),
        (true, 0x6000, true),
        (true, 0x7000, false),
        (true, 0x7F00, true),
        (false, 0x4000, false),
    ] {
        let mut list = preamble(3, None);
        list.push(op(0x3E) | u64::from(ZBUF));
        list.push(op(0x3C) | 3 << 6 | 3);
        for y in 0..16u64 {
            let (dm, dp) = if memory_rows { (y, 0) } else { (0, y) };
            list.extend([
                op(0x27),
                op(0x2F) | 3 << 38 | 3 << 36 | 2 << 8 | 1 << 5 | 1 << 2,
                op(0x3A) | 0x0000_FFFF,
                op(0x2E) | at << 16 | 1 << dm,
                op(0x36) | (16 << 2) << 44 | ((y + 1) << 2) << 32 | y << 2,
                op(0x27),
                op(0x2F) | 3 << 38 | 3 << 36 | 2 << 8 | 3 << 10 | 1 << 4 | 1 << 2,
                op(0x3A) | 0xFF00_00FF,
            ]);
            for x in 0..16u64 {
                let d = 1u64 << x;
                let z = if behind {
                    (at + d).min(0x7FFF)
                } else {
                    at.saturating_sub(d)
                };
                list.push(op(0x2E) | z << 16 | 1 << dp);
                list.push(
                    op(0x36) | ((x + 1) << 2) << 44 | ((y + 1) << 2) << 32 | x << 14 | y << 2,
                );
            }
        }
        list.push(op(0x29));
        let m = on_model(&list, None).expect("the model has it");
        let a = on_witness(&h, &list, None, "slack");
        let drawn = |img: &[u8]| -> Vec<String> {
            (0..16u32)
                .map(|y| {
                    (0..16u32)
                        .map(|x| {
                            if img[(IMAGE + 4 * (y * WIDTH + x)) as usize] == 0xFF {
                                '#'
                            } else {
                                '.'
                            }
                        })
                        .collect()
                })
                .collect()
        };
        let (dm, da) = (drawn(&m), drawn(&a));
        println!("memory's dz {memory_rows} at {at:#x} behind {behind}: {da:?}");
        assert_eq!(
            dm, da,
            "memory's dz {memory_rows} at {at:#x} behind {behind}"
        );
    }
}

/// One-line anti-aliased triangles, both edges upright, sixteen to a
/// scene, each starting zero to three sublines down from a left edge at
/// a whole pixel or a fraction of one, so that most pixels are
/// corrected to a sample below or right of their corner: shade (kind 0
/// its colour, 1 its alpha as the colour), or a texture whose texels say
/// where they are with S (2), T (3) or W under perspective (4) moving by
/// a texel or more a quarter of a pixel. Every coefficient's low bits
/// are random.
fn corrected_scene(rng: &mut Rng, kind: u64) -> Vec<u64> {
    let mut list = preamble(3, None);
    if kind >= 2 {
        list.extend(load_all());
    }
    // Anti-aliased, forced P * 0 + M * 1 with M the pixel: its colour as
    // it comes.
    let modes = 3 << 38 | 3 << 36 | 3 << 26 | 3 << 24 | 2 << 18 | 2 << 16 | 1 << 14 | 1 << 3;
    list.push(op(0x2F) | modes | 1 << 43 | 1 << 42 | u64::from(kind == 4) << 51);
    // (A - B) * C + D: SHADE; 1 * SHADE's alpha; TEX0. Alpha is SHADE's.
    let (a, c, d) = [(15, 31, 4), (6, 11, 7), (15, 31, 1)][kind.min(2) as usize];
    list.push(
        op(0x3C)
            | a << 52
            | c << 47
            | 7 << 44
            | 7 << 41
            | a << 37
            | c << 32
            | 15 << 28
            | 15 << 24
            | 7 << 21
            | 7 << 18
            | d << 15
            | 7 << 12
            | 4 << 9
            | d << 6
            | 7 << 3
            | 4,
    );
    if kind >= 2 {
        list.push(op(0x35) | 2 << 51 | 8 << 41);
        list.push(op(0x32) | (1023 << 2) << 12 | (1023 << 2));
    }
    let fx = |x: f64| (x * 65536.0).round() as i64 as u64 & 0x0FFF_FFFF;
    let signed = |rng: &mut Rng, m: u64| if rng.chance(50) { m } else { m.wrapping_neg() };
    // Eight words of four lanes of (start, DX, DE, DY), 32 bits each.
    let words = |lanes: &[[u64; 4]; 4]| {
        let mut w = [0u64; 8];
        for (lane, v) in lanes.iter().enumerate() {
            let at = 48 - 16 * lane;
            for (int, frac, v) in [(0, 2, v[0]), (1, 3, v[1]), (4, 6, v[2]), (5, 7, v[3])] {
                w[int] |= (v >> 16 & 0xFFFF) << at;
                w[frac] |= (v & 0xFFFF) << at;
            }
        }
        w
    };
    let texels = |t: f64| (t * 32.0 * 65536.0).round() as i64 as u64;
    for l in 0..16u64 {
        let left = rng.chance(67);
        let frac = if rng.chance(50) {
            rng.below(256) as f64 / 256.0
        } else {
            0.0
        };
        let x0 = rng.below(6) as f64 + frac;
        let x1 = x0 + 4.0 + rng.below(10) as f64 + rng.below(4) as f64 / 4.0;
        let (xh, xm) = if left { (x0, x1) } else { (x1, x0) };
        let (top, bottom) = (4 * l + rng.below(4), 4 * l + 4);
        list.extend([
            op(if kind >= 2 { 0x0E } else { 0x0C })
                | u64::from(left) << 55
                | bottom << 32
                | bottom << 16
                | top,
            fx(xm) << 32,
            fx(xh) << 32,
            fx(xm) << 32,
        ]);
        let mut shade = [[0u64; 4]; 4];
        for lane in &mut shade {
            let bits = rng.pick(&[8, 14, 16, 18, 20]);
            let dx = rng.next() & ((1 << bits) - 1);
            let dx = signed(rng, dx);
            let bits = rng.pick(&[8, 14, 16, 18, 20]);
            let dy = rng.next() & ((1 << bits) - 1);
            let dy = signed(rng, dy);
            *lane = [(64 + rng.below(128)) << 16 | rng.below(1 << 16), dx, dy, dy];
        }
        list.extend(words(&shade));
        if kind >= 2 {
            let mut tex = [[0u64; 4]; 4];
            let along = texels(0.25 + rng.below(8) as f64 / 4.0);
            let along = signed(rng, along);
            let down = texels(2.0 + rng.below(9) as f64 / 2.0);
            let down = signed(rng, down);
            let low = rng.below(1 << 16);
            match kind {
                2 => tex[0] = [texels(40.0) | low, along, down, down],
                3 => tex[1] = [texels(20.0) | low, along, down, down],
                _ => {
                    // T 16 texels times W; W about a half, moving by a
                    // thirty-second to an eighth a line.
                    let dw = (0x400 + rng.below(0xC00)) << 16 | low;
                    let dw = signed(rng, dw);
                    tex[1][0] = 0x200 << 16;
                    tex[2] = [(0x3000 + rng.below(0x2000)) << 16 | low, 0, dw, dw];
                }
            }
            list.extend(words(&tex));
        }
    }
    list.push(op(0x29));
    list
}

/// Shade's correction to the first covered sample, and no correction of
/// the texture coordinates, as this reading has them (`docs/n64.md`
/// section 10): over random anti-aliased one-line triangles, every pixel
/// of model and witness equal. Under the model's rule before, shade
/// corrected with all 32 bits, 430 of 598 colour pixels and 535 of 596
/// alpha ones were equal (tried). S, T and W were not corrected before
/// either; with a correction of all 32 bits put in the model, they
/// were equal in 121 of 575, 197 of 628 and 225 of 611 (tried), so this
/// sees a correction put in.
#[test]
fn shade_is_corrected_without_its_low_fourteen_bits_and_texture_not_at_all() {
    let Some(h) = harness() else { return };
    let texture = index_texture();
    let mut rng = Rng(0x00C0_77EC);
    for (kind, what) in ["shade", "shade's alpha", "S", "T", "W"].iter().enumerate() {
        let (mut same, mut drawn) = (0, 0);
        for _ in 0..4 {
            let list = corrected_scene(&mut rng, kind as u64);
            let tex = (kind >= 2).then_some(&texture[..]);
            let m = on_model(&list, tex).expect("the model has it");
            let a = on_witness(&h, &list, tex, "corrected");
            for p in 0..(WIDTH * HEIGHT) as usize {
                let at = IMAGE as usize + 4 * p;
                let (pm, pa) = (&m[at..at + 4], &a[at..at + 4]);
                if pm != [0; 4] || pa != [0; 4] {
                    drawn += 1;
                    same += usize::from(pm == pa);
                }
            }
        }
        println!("{what}: {same} of {drawn} pixels equal");
        assert_eq!(same, drawn, "{what}");
    }
}
