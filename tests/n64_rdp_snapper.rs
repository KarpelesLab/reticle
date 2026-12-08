//! The executor's RDP against a console: the framebuffers snapper64's
//! author dumped from one.
//!
//! snapper64 (`HailToDodongo/snapper64`, MIT) is a test ROM that draws
//! with the RDP and compares each RGBA32 surface, whole, with a dump taken
//! on a console; the dumps are in its repository. This does not run the
//! ROM. It reads the ROM's test sources for how each test builds its
//! command list and names its dump — `<crc32 of the group's name>_<crc32
//! of the test's name>_<assertion>.test` — builds the same lists here,
//! hands them to the model, and compares the same bytes.
//!
//! **What that leaves out, said once:** the lists are rebuilt from a
//! reading of C++ that computes triangle coefficients in single-precision
//! floats. A slip in the rebuilding shows as a mismatch, not as a false
//! match — a picture cannot agree by accident over thousands of pixels —
//! so a match is the console's word on the model and a mismatch is either
//! the model's fault or this file's. Each group's test says which were
//! told apart and how.
//!
//! Nothing is fetched by a test. `tools/n64_snapper64_fetch.sh` puts the
//! dumps in `~/.cache/reticle/snapper64/<commit>/dumps/`, or
//! `RETICLE_SNAPPER64` names a directory holding `dumps/`. Without them
//! every test here prints why and passes, **so a green run may have
//! compared nothing**; they are `#[ignore]`d as well, because they are
//! only worth running where the dumps are:
//!
//! ```sh
//! cargo test --test n64_rdp_snapper -- --ignored --nocapture
//! ```
//!
//! With `RETICLE_SNAPPER_WITNESS=1`, and angrylion-rdp-plus built by
//! `tools/n64_angrylion_fetch.sh`, every picture is drawn by that
//! renderer too and compared with the same dump, and each group reports
//! that count as well. That is not a check of the model: it is how far
//! the other reading `tests/n64_rdp_angrylion.rs` holds the model to is
//! a console's. Measured on 2026-12-09: in every group the model matches
//! — Rect-Tri Slopes 500, Color-Combiner 1C 11, Tri Shape+CVG 3 888,
//! Span Tri 216 — it matches as well, and in every group the model does
//! not match — fill-mode triangles, the three No-Sync groups, Undefined
//! Shade — it does not either. Nothing in the counts is asserted of it.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::cast_lossless,
    clippy::cast_precision_loss,
    clippy::needless_range_loop,
    // The ROM's constants, with every figure its source gives them.
    clippy::excessive_precision,
    clippy::approx_constant
)]

mod n64;

use std::path::PathBuf;

use n64::angrylion;
use n64::rdp::{Host, Rdp};

/// The commit `tools/n64_snapper64_fetch.sh` fetches.
const SNAPPER_COMMIT: &str = "e1cd8a61fc43e87915c5f6b5cceb3493ef0a030f";

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Where the dumps are, or `None` with the reason printed.
fn dumps() -> Option<PathBuf> {
    let dir = match std::env::var_os("RETICLE_SNAPPER64") {
        Some(d) => PathBuf::from(d).join("dumps"),
        None => {
            let cache = std::env::var_os("XDG_CACHE_HOME")
                .map(PathBuf::from)
                .or_else(|| {
                    std::env::var_os("HOME")
                        .or_else(|| std::env::var_os("USERPROFILE"))
                        .map(|home| PathBuf::from(home).join(".cache"))
                })?;
            cache
                .join("reticle/snapper64")
                .join(SNAPPER_COMMIT)
                .join("dumps")
        }
    };
    if dir.is_dir() {
        Some(dir)
    } else {
        println!(
            "skipping: {} is not there; tools/n64_snapper64_fetch.sh fetches it, \
             or RETICLE_SNAPPER64 names a directory holding dumps/",
            dir.display()
        );
        None
    }
}

/// angrylion-rdp-plus's harness, when `RETICLE_SNAPPER_WITNESS` asks for
/// it to be compared with the dumps as well.
fn witness_harness() -> Option<PathBuf> {
    static H: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    H.get_or_init(|| std::env::var_os("RETICLE_SNAPPER_WITNESS").and_then(|_| angrylion::harness()))
        .clone()
}

#[test]
fn the_fetch_script_names_the_commit_this_file_does() {
    let script =
        std::fs::read_to_string(root().join("tools/n64_snapper64_fetch.sh")).expect("the script");
    assert!(script.contains(SNAPPER_COMMIT));
}

// ---------------------------------------------------------------------------
// The ROM's framework, as far as a list and a name need it
// ---------------------------------------------------------------------------

/// CRC-32, reflected, as the ROM hashes a name `[snapper64: utils/hash.h]`.
fn crc32(text: &str) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for b in text.bytes() {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg());
        }
    }
    !crc
}

/// A dump, by group, test and which assertion of the test, from one.
fn dump(dir: &std::path::Path, group: &str, test: &str, assertion: u32) -> Option<Vec<u8>> {
    let name = format!(
        "{:08X}_{:08X}_{assertion:02X}.test",
        crc32(group),
        crc32(test)
    );
    std::fs::read(dir.join(name)).ok()
}

const FB: u32 = 0x10_0000;
const LIST: u32 = 0x30_0000;

/// RDRAM for an RDP on its own.
struct Mem {
    ram: Vec<u8>,
}

impl Host for Mem {
    fn rdram(&self, addr: u32) -> u8 {
        self.ram.get(addr as usize).copied().unwrap_or(0)
    }
    fn set_rdram(&mut self, addr: u32, value: u8) {
        if let Some(b) = self.ram.get_mut(addr as usize) {
            *b = value;
        }
    }
    fn dmem_word(&self, _addr: u32) -> u32 {
        0
    }
}

/// A surface of the ROM's and the RDP drawing to it.
struct Surface {
    rdp: Rdp,
    mem: Mem,
    width: u32,
    height: u32,
    /// Bytes a pixel: 4, or 2 for the one group that draws to RGBA16.
    bpp: u32,
    /// What was done to it, in order, for angrylion-rdp-plus to do again:
    /// a clear by the processor, or a list.
    steps: Vec<Step>,
}

enum Step {
    Clear(u32),
    List(Vec<u64>),
}

fn op(n: u64) -> u64 {
    n << 56
}

fn to_10_2(v: f32) -> u64 {
    u64::from((v * 4.0) as u32)
}

/// `RDP::setScissor`. Its third field is written 21 bits wide, as the
/// ROM's helper writes it; no value here reaches the extra bits.
fn set_scissor(x0: f32, y0: f32, x1: f32, y1: f32) -> u64 {
    op(0x2D) | to_10_2(x0) << 44 | to_10_2(y0) << 32 | to_10_2(x1) << 12 | to_10_2(y1)
}

fn fill_rect(x0: f32, y0: f32, x1: f32, y1: f32) -> u64 {
    op(0x36) | to_10_2(x1) << 44 | to_10_2(y1) << 32 | to_10_2(x0) << 12 | to_10_2(y0)
}

impl Surface {
    /// `TestSurface{FMT_RGBA32, w, h}` then `attachAndClear(colour)`: the
    /// processor fills the buffer, and the RDP is pointed at it with a
    /// scissor of (0, 0, w − 1, h − 1), fill mode and a fill colour of
    /// zero `[snapper64: renderer/rdp.h, attach]`.
    fn new(width: u32, height: u32, clear: u32) -> Surface {
        Surface::sized(width, height, clear, 4)
    }

    fn sized(width: u32, height: u32, clear: u32, bpp: u32) -> Surface {
        let mut s = Surface {
            rdp: Rdp::new(),
            mem: Mem {
                ram: vec![0; 4 << 20],
            },
            width,
            height,
            bpp,
            steps: Vec::new(),
        };
        s.clear(clear);
        s.run(&[
            op(0x27),
            op(0x3F) | u64::from(bpp / 2 + 1) << 51 | u64::from(width - 1) << 32 | u64::from(FB),
            set_scissor(0.0, 0.0, (width - 1) as f32, (height - 1) as f32),
            op(0x2F) | 3 << 52,
            op(0x37),
        ]);
        s
    }

    fn clear(&mut self, value: u32) {
        self.steps.push(Step::Clear(value));
        for i in 0..self.width * self.height * self.bpp / 4 {
            let at = (FB + 4 * i) as usize;
            self.mem.ram[at..at + 4].copy_from_slice(&value.to_be_bytes());
        }
    }

    /// `DPL::runSync`: the list with a SYNC_FULL after it.
    fn run(&mut self, words: &[u64]) {
        let mut list = words.to_vec();
        list.push(op(0x29));
        self.steps.push(Step::List(list));
        let mut at = LIST as usize;
        for w in words.iter().chain(&[op(0x29)]) {
            self.mem.ram[at..at + 8].copy_from_slice(&w.to_be_bytes());
            at += 8;
        }
        self.rdp.write(0, LIST, &mut self.mem);
        self.rdp.write(1, at as u32, &mut self.mem);
    }

    fn bytes(&self) -> &[u8] {
        &self.mem.ram[FB as usize..(FB + self.bpp * self.width * self.height) as usize]
    }

    /// The same steps through angrylion-rdp-plus, and its picture. A
    /// SET_COMBINE_MODE of zero goes first, as the model starts with.
    fn witness(&self, harness: &std::path::Path) -> Vec<u8> {
        let mut lists = vec![angrylion::bytes(&[op(0x3C)])];
        let mut runs = Vec::new();
        let mut at = LIST;
        runs.push((at, at + 8));
        at += 8;
        for step in &self.steps {
            match step {
                Step::Clear(v) => runs.push((0xFFFF_FFFE, *v)),
                Step::List(list) => {
                    let b = angrylion::bytes(list);
                    runs.push((at, at + b.len() as u32));
                    at += b.len() as u32;
                    lists.push(b);
                }
            }
        }
        let all: Vec<u8> = lists.concat();
        angrylion::run(
            harness,
            &[(LIST, &all)],
            &runs,
            (FB, self.bpp * self.width * self.height),
        )
    }
}

/// What a group's comparison found.
#[derive(Default)]
struct Tally {
    /// The same for angrylion-rdp-plus, when `RETICLE_SNAPPER_WITNESS`
    /// is set and its harness is built: the witness's own agreement with
    /// the console, which is what says how far to trust it elsewhere.
    witness: Option<Box<Tally>>,
    pictures: u32,
    matching: u32,
    missing: u32,
    /// Pixels that differ, over all pictures.
    pixels: u64,
    /// The first few pictures that differ, described.
    first: Vec<String>,
}

impl Tally {
    /// Compares a surface with its dump and counts.
    fn compare(&mut self, dir: &std::path::Path, group: &str, test: &str, n: u32, s: &Surface) {
        self.compare_bytes(dir, group, test, n, s.bytes(), s.width);
        if let Some(h) = witness_harness() {
            let got = s.witness(&h);
            self.witness
                .get_or_insert_with(Box::default)
                .compare_bytes(dir, group, test, n, &got, s.width);
        }
    }

    /// The same for an RGBA32 picture that is not a surface as drawn.
    fn compare_bytes(
        &mut self,
        dir: &std::path::Path,
        group: &str,
        test: &str,
        n: u32,
        got: &[u8],
        width: u32,
    ) {
        let Some(want) = dump(dir, group, test, n) else {
            self.missing += 1;
            return;
        };
        self.pictures += 1;
        assert_eq!(got.len(), want.len(), "{group} / {test}: the dump's size");
        if got == &want[..] {
            self.matching += 1;
            return;
        }
        let mut bad = Vec::new();
        for i in 0..got.len() / 4 {
            if got[4 * i..4 * i + 4] != want[4 * i..4 * i + 4] {
                bad.push(i as u32);
            }
        }
        self.pixels += bad.len() as u64;
        if self.first.len() < 6 {
            let mut text = format!("{test} [{n}]: {} pixels differ;", bad.len());
            for &i in bad.iter().take(6) {
                let w = u32::from_be_bytes(
                    want[4 * i as usize..4 * i as usize + 4]
                        .try_into()
                        .expect("four"),
                );
                text += &format!(
                    " ({}, {}) is {:08X}, the console's {:08X};",
                    i % width,
                    i / width,
                    u32::from_be_bytes(
                        got[4 * i as usize..4 * i as usize + 4]
                            .try_into()
                            .expect("four")
                    ),
                    w
                );
            }
            self.first.push(text);
        }
    }

    fn report(&self, group: &str) {
        if let Some(w) = &self.witness {
            w.report(&format!("{group}, angrylion-rdp-plus"));
        }
        println!(
            "{group}: {} of {} pictures are the console's ({} pixels differ in the rest; {} dumps not found)",
            self.matching, self.pictures, self.pixels, self.missing
        );
        for line in &self.first {
            println!("  {line}");
        }
    }
}

// ---------------------------------------------------------------------------
// The ROM's triangle setup, in the single-precision arithmetic it uses
// ---------------------------------------------------------------------------

/// `fm_floorf`: the processor's `floor.w.s` and back.
fn floorf(x: f32) -> f32 {
    x.floor() as i32 as f32
}

/// `float_to_s16_16` `[snapper64: renderer/rdp.cpp]`.
fn s16_16(f: f32) -> u32 {
    if f >= 32768.0 {
        return 0x7FFF_FFFF;
    }
    if f < -32768.0 {
        return 0x8000_0000;
    }
    floorf(f * 65536.0) as i32 as u32
}

/// `RDP::TriParams`, the edge part.
#[derive(Clone, Copy, Debug)]
struct Tri {
    lft: bool,
    y: [i32; 3],
    xl: f32,
    xm: f32,
    xh: f32,
    isl: i32,
    ism: i32,
    ish: i32,
}

/// `RDP::triangleGen` without attributes: the vertices sorted by Y with
/// three exchanges, then `rdpq_write_edge_coeffs`.
fn triangle_gen(mut v: [[f32; 2]; 3]) -> Tri {
    if v[0][1] > v[1][1] {
        v.swap(0, 1);
    }
    if v[1][1] > v[2][1] {
        v.swap(1, 2);
    }
    if v[0][1] > v[1][1] {
        v.swap(0, 1);
    }
    let [x1, x2, x3] = [v[0][0], v[1][0], v[2][0]];
    let q = |y: f32| floorf(y * 4.0) / 4.0;
    let [y1, y2, y3] = [q(v[0][1]), q(v[1][1]), q(v[2][1])];
    let fixed = |y: f32| (floorf(y * 4.0) as i32).clamp(-4096 * 4, 4095 * 4);
    let (hx, hy, mx, my) = (x3 - x1, y3 - y1, x2 - x1, y2 - y1);
    let (lx, ly) = (x3 - x2, y3 - y2);
    let nz = hx * my - hy * mx;
    let slope = |dx: f32, dy: f32| {
        if dy.abs() > f32::MIN_POSITIVE {
            dx / dy
        } else {
            0.0
        }
    };
    let (ish, ism, isl) = (slope(hx, hy), slope(mx, my), slope(lx, ly));
    let fy = floorf(y1) - y1;
    Tri {
        lft: nz < 0.0,
        y: [fixed(v[0][1]), fixed(v[1][1]), fixed(v[2][1])],
        xl: x2,
        xm: x1 + fy * ism,
        xh: x1 + fy * ish,
        isl: s16_16(isl) as i32,
        ism: s16_16(ism) as i32,
        ish: s16_16(ish) as i32,
    }
}

/// `RDP::triangleWrite` without attributes.
fn triangle_write(p: &Tri) -> [u64; 4] {
    let y = |v: i32| (v as u64) & 0x3FFF;
    let edge = |x: f32, slope: i32| u64::from(s16_16(x)) << 32 | u64::from(slope as u32);
    [
        op(0x08) | u64::from(p.lft) << 55 | y(p.y[2]) << 32 | y(p.y[1]) << 16 | y(p.y[0]),
        edge(p.xl, p.isl),
        edge(p.xh, p.ish),
        edge(p.xm, p.ism),
    ]
}

/// 1-cycle mode with dither off and nothing else `[snapper64: the
/// OTHER_MODE of several tests]`.
const ONE_CYCLE_PLAIN: u64 = 0x2F << 56 | 3 << 38 | 3 << 36;

/// `RDPQ_COMBINER1((a, b, c, d), (0, 0, 0, 1))`: both cycles alike
/// `[libdragon: rdpq_macros.h, __rdpq_1cyc_comb_rgb]`.
fn combiner1(a: u64, b: u64, c: u64, d: u64) -> u64 {
    let rgb = a << 52 | b << 28 | c << 47 | d << 15 | a << 37 | b << 24 | c << 32 | d << 6;
    let (aa, ab, ac, ad) = (7u64, 7u64, 7u64, 6u64);
    rgb | aa << 44 | ab << 12 | ac << 41 | ad << 9 | aa << 21 | ab << 3 | ac << 18 | ad
}

// ---------------------------------------------------------------------------
// The groups
// ---------------------------------------------------------------------------

/// "RDP Rect-Tri - Slopes": a right triangle from (8, 8), 64 wide and 64
/// tall, in 1-cycle mode without anti-aliasing, white — with the slope
/// of its *lower* minor edge replaced by 250 values, and again by a
/// thousand times each. 500 pictures of 260 × 80.
///
/// **All 500 are the console's.** What that holds, found by breaking the
/// model's rules one at a time and counting the pictures that still
/// match: that without anti-aliasing the pixel's own corner sample
/// decides (2 of 500 match if any coverage draws); that a sample is
/// inside from the left edge to before the right (0 either way); the
/// chequerboard (0 inverted); the sticky bit below a quarter pixel (144
/// without); the minor edge becoming XL at YM (0 without); that clamp
/// mode without blending writes coverage less one (9 otherwise); and —
/// found by this test, the model did not have it — **that an edge is 28
/// bits and wraps**: 253 matched before.
///
/// What it does not hold, by the same count (500 still match with the
/// rule broken): sublines above YH (YH is whole here), the slope's
/// dropped low bit, crossed edges, the scissor's two rejections. And the
/// major edge is upright in every picture and YM is YH, so a slanted
/// left edge and a change of edge part-way down are not in it; they are
/// in `triangle_shapes_and_coverage`.
#[test]
#[ignore = "needs snapper64's dumps: tools/n64_snapper64_fetch.sh"]
fn rect_tri_slopes() {
    let Some(dir) = dumps() else { return };
    let group = "RDP Rect-Tri - Slopes";
    let mut tally = Tally::default();
    for i in 0..250 {
        let test = format!("Tri-Rect ISL {i}");
        let mut s = Surface::new(260, 80, 0);
        let mut p = triangle_gen([[8.0, 8.0], [72.0, 8.0], [8.0, 72.0]]);
        p.isl = i * 0x333;
        let mut list = vec![
            ONE_CYCLE_PLAIN,
            op(0x3C) | combiner1(8, 8, 16, 3),
            op(0x3A) | 0xFFFF_FFFF,
        ];
        list.extend(triangle_write(&p));
        s.run(&list);
        tally.compare(&dir, group, &test, 1, &s);
        p.isl = i * 0x333 * 1000;
        s.clear(0);
        s.run(&triangle_write(&p));
        tally.compare(&dir, group, &test, 2, &s);
    }
    tally.report(group);
    assert_eq!((tally.matching, tally.pictures), (500, 500));
}

/// "RDP Color-Combiner 1C": eleven combiner settings, each over 256 × 256
/// one-pixel rectangles whose primitive colour is X in one channel or in
/// all three, by the row, and whose primitive alpha is Y.
///
/// **All eleven are the console's**, 65 536 pixels each. Broken in turn:
/// without the rounding half 3 of 11 still match, with 384–511 saturating
/// 5, with "1" as 255 6. So the combiner's arithmetic over these inputs
/// is the console's, rounding and clamp included, and so is a one-pixel
/// rectangle's inclusion and the coverage byte of a full pixel.
///
/// Not in it: any input but PRIM, PRIM_ALPHA, ENV, 1 and 0; the alpha
/// channel, which a 32-bit image does not show; the first cycle.
#[test]
#[ignore = "needs snapper64's dumps: tools/n64_snapper64_fetch.sh"]
fn colour_combiner_one_cycle() {
    let Some(dir) = dumps() else { return };
    let group = "RDP Color-Combiner 1C";
    let mut tally = Tally::default();
    // (A, B, C, D): PRIM is 3, ENV 5, "1" 6 for A and D; zero is 8 for A
    // and B, 16 for C, 7 for D; PRIM_ALPHA is 10 for C.
    let settings = [
        (8, 8, 16, 3),
        (3, 8, 10, 7),
        (3, 8, 10, 3),
        (6, 8, 3, 3),
        (6, 3, 10, 7),
        (6, 3, 10, 3),
        (8, 3, 10, 7),
        (8, 3, 10, 3),
        (3, 8, 10, 5),
        (6, 8, 3, 5),
        (6, 3, 10, 5),
    ];
    for (a, b, c, d) in settings {
        let cc = combiner1(a, b, c, d);
        let test = format!("CC: {cc:016X}");
        let mut s = Surface::new(264, 264, 0);
        s.run(&[
            op(0x27),
            ONE_CYCLE_PLAIN,
            op(0x3C) | cc,
            op(0x3B) | 0xFFFF_FFFF,
        ]);
        for y in 0..256u32 {
            let mut list = Vec::with_capacity(512);
            for x in 0..256u32 {
                let rgb = match y % 4 {
                    0 => x << 24,
                    1 => x << 16,
                    2 => x << 8,
                    _ => x << 24 | x << 16 | x << 8,
                };
                list.push(op(0x3A) | u64::from(rgb | (y & 0xFF)));
                let (px, py) = (2.0 + x as f32, 2.0 + y as f32);
                list.push(fill_rect(px, py, px + 1.0, py + 1.0));
            }
            s.run(&list);
        }
        tally.compare(&dir, group, &test, 1, &s);
    }
    tally.report(group);
    assert_eq!((tally.matching, tally.pictures), (11, 11));
}

/// The ROM's generator `[snapper64: utils/rng.cpp]`.
struct Rng(u32);

impl Rng {
    fn u32(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0
    }
    fn signed(&mut self) -> f32 {
        (self.u32() & 0xFFFF) as f32 * (1.0 / 32768.0) - 1.0
    }
}

/// "RDP Fill Mode Tri (Sweep)" and "(Random)": triangles in **fill
/// mode**, which the wiki calls a hazard — "the patterns this creates are
/// not properly understood", and with the major edge on the right "a
/// high likelihood of deadlocking". 2 048 pictures of 128 × 128 and
/// seven of 250 × 160.
///
/// The model draws a fill-mode triangle as it draws a rectangle: every
/// pixel between a line's bounds. This counts how far that is from the
/// console: **none of the 2 055 pictures match.**
///
/// What was seen in the dumps, in a bounded look that did not end in a
/// rule. With the major edge on the right the part writes a line from
/// its right end downwards in 64-bit words, and the bytes written in the
/// two end words are not the line's own: on the simplest pictures the
/// word holding the right end has only its bytes from the right pixel's
/// last byte on, and the word holding the left end has its bytes up to
/// the left pixel's first — five bytes when that pixel is the word's
/// second, but the whole word when it is the first. A rule built from
/// that ("the two end masks exchanged") made the first picture differ by
/// 3 pixels instead of 12 and left the total where it was, 1.45 million
/// pixels: over all pictures the end words come in at least five
/// patterns for one parity of the ends, so something else — the edges'
/// positions on the other sublines, most likely — decides. That rule was
/// taken out again. The count is pinned so that it is seen when it moves.
#[test]
#[ignore = "needs snapper64's dumps: tools/n64_snapper64_fetch.sh"]
fn fill_mode_triangles() {
    let Some(dir) = dumps() else { return };
    let group = "RDP Fill Mode Tri (Sweep)";
    let mut tally = Tally::default();
    for side in 0..2 {
        for sweep_y in 0..32 {
            for sweep_x in 0..32 {
                let sx = (sweep_x as f32 / 32.0) * 2.0;
                let sy = (sweep_y as f32 / 32.0) * 2.0;
                let test = format!("Sweep {side} | {sx:.2} | {sy:.2}");
                let size = 126.0f32;
                let mut v = if side == 0 {
                    [[size - 0.25, 1.0]; 3]
                } else {
                    [[1.0, -size], [1.0, size], [1.0, size]]
                };
                if side == 0 {
                    v[2][0] -= size * sx + 4.0;
                } else {
                    v[2][0] += size * sx + 4.0;
                }
                v[0][1] += size * sy + 4.0;
                let mut s = Surface::new(128, 128, 0);
                let mut list = vec![op(0x37) | 0xFFFF_FFFF];
                list.extend(triangle_write(&triangle_gen(v)));
                s.run(&list);
                tally.compare(&dir, group, &test, 1, &s);
            }
        }
    }
    tally.report(group);
    // Pinned as found: none. A change that makes one match must say so.
    assert_eq!((tally.matching, tally.pictures), (0, 2048));

    let group = "RDP Fill Mode Tri (Random)";
    let mut tally = Tally::default();
    for seed in [
        0x3809_113Eu32,
        0x0A52_12BB,
        0xE58B_24BE,
        0x7BE6_6493,
        0x9F60_5EE7,
        0x336A_3A0A,
        0xA3A5_6459,
    ] {
        let test = format!("Random 0x{seed:08X}");
        let mut rng = Rng(seed);
        let mut s = Surface::new(250, 160, 0);
        let mut v = [[0.0f32; 2]; 3];
        for p in &mut v {
            let (x, y) = (rng.signed(), rng.signed());
            *p = [x * 250.0 + 125.0, y * 250.0 + 80.0];
        }
        let mut list = vec![op(0x37) | u64::from(rng.u32())];
        list.extend(triangle_write(&triangle_gen(v)));
        s.run(&list);
        tally.compare(&dir, group, &test, 1, &s);
    }
    tally.report(group);
    assert_eq!((tally.matching, tally.pictures), (0, 7));
}

/// "RAM 9th Bit - RDP->CPU": a triangle with three slanted edges drawn
/// white in 1-cycle mode without anti-aliasing **to a 16-bit image**, at
/// 32 sub-pixel offsets; then the ninth bits of that image read out
/// through the RDRAM test mode. Two pictures a test: the image widened
/// to RGBA32, and the three coverage bits of each pixel — the ROM takes
/// the upper byte's ninth bit as the highest, the lower byte's next and
/// the pixel's own lowest bit last — as one of eight colours.
///
/// What it holds: a 16-bit pixel as written, its coverage in the ninth
/// bits, and — the first console pictures with them — a slanted major
/// edge, a minor edge that changes part-way down, and a YH that is not
/// on a whole line. **All 64 are the console's**, as first run; with the
/// ninth bits left zero none of the 32 coverage pictures is, and with
/// any coverage drawing a pixel none of the 64.
#[test]
#[ignore = "needs snapper64's dumps: tools/n64_snapper64_fetch.sh"]
fn ninth_bit_written_by_the_rdp() {
    const PALETTE: [u32; 8] = [
        0x2828_28FF,
        0xD417_17FF,
        0xDE70_16FF,
        0xDEDB_16FF,
        0x3CCF_25FF,
        0x46DB_C5FF,
        0x2541_CFFF,
        0x9F25_CFFF,
    ];
    let Some(dir) = dumps() else { return };
    let group = "RAM 9th Bit - RDP->CPU";
    let (mut image, mut bits) = (Tally::default(), Tally::default());
    for i in 0..32 {
        let test = format!("RDP write - CPU read | {i}");
        let mut s = Surface::sized(64, 64, 0, 2);
        let offset = i as f32 * 0.03f32;
        let v = [[30.0f32, 0.0], [60.0, 33.0], [0.0, 50.0]]
            .map(|[x, y]| [x + (1.0 + offset), y + (1.0 + offset)]);
        let mut list = vec![ONE_CYCLE_PLAIN, op(0x3C) | combiner1(8, 8, 16, 6)];
        list.extend(triangle_write(&triangle_gen(v)));
        s.run(&list);
        let (mut wide, mut cvg) = (Vec::new(), Vec::new());
        for p in 0..64 * 64u32 {
            let at = FB + 2 * p;
            let w = u32::from(s.mem.ram[at as usize]) << 8 | u32::from(s.mem.ram[at as usize + 1]);
            // `color_from_packed16` then `color_to_packed32` [libdragon].
            let c = |v: u32| (v & 31) << 3 | (v & 31) >> 2;
            let rgba = c(w >> 11) << 24 | c(w >> 6) << 16 | c(w >> 1) << 8 | ((w & 1) * 0xFF);
            wide.extend(rgba.to_be_bytes());
            let three =
                u32::from(s.rdp.ninth(at)) << 2 | u32::from(s.rdp.ninth(at + 1)) << 1 | (w & 1);
            // The ROM leaves the last row of this picture as cleared.
            let colour = if p < 64 * 63 {
                PALETTE[three as usize]
            } else {
                0
            };
            cvg.extend(colour.to_be_bytes());
        }
        image.compare_bytes(&dir, group, &test, 1, &wide, 64);
        bits.compare_bytes(&dir, group, &test, 2, &cvg, 64);
    }
    image.report("RAM 9th Bit, the image");
    bits.report("RAM 9th Bit, the coverage bits");
    assert_eq!((image.matching, image.pictures), (32, 32));
    assert_eq!((bits.matching, bits.pictures), (32, 32));
}

/// `Math::sinf` `[snapper64: utils/vecMath.cpp]`, which is libdragon's
/// polynomial copied there so that it cannot change, in single precision
/// in the order written.
fn sinf(angle: f32) -> f32 {
    const PI: f32 = 3.141_592_653_59;
    let two_pi = 2.0 * PI;
    let a = angle + PI;
    // `fm_fmodf`: x − trunc(x · (1 / y)) · y.
    let mut x = (a - ((a * (1.0 / two_pi)) as i32 as f32) * two_pi) - PI;
    let pi_hi = 3.141_592_74e+00_f32;
    let pi_lo = -8.742_277_66e-08_f32;
    let s = x * x;
    let mut p = 0.0f32;
    p += 2.522_290_060_3e-6;
    p *= s;
    p += -1.735_052_064_7e-4;
    p *= s;
    p += 6.620_880_216_3e-3;
    p *= s;
    p += -1.013_211_682_4e-1;
    x = x * ((x - pi_hi) - pi_lo) * ((x + pi_hi) + pi_lo) * p;
    x
}

fn cosf(angle: f32) -> f32 {
    sinf(angle + 3.141_592_653_59_f32 / 2.0)
}

/// `toRad` and the `_deg` literal: a product in the wider type, narrowed.
fn rad(deg: f32) -> f32 {
    (f64::from(deg) * 0.017_453_292_52) as f32
}

/// "RDP Tri Shape+CVG - Rotation": a triangle turned through 36 angles,
/// with one, two or three of its corners moved round a circle through 36
/// more — 3 888 tests — drawn twice in each picture with anti-aliasing,
/// image read and forced blending: on the left with coverage clamped, on
/// the right wrapped, over a surface cleared to full coverage.
///
/// The blender is set to blend the pixel with itself, so this is not a
/// test of blending. It is one of **which pixels have any coverage and
/// how much** — the right half writes each pixel's coverage less one —
/// for triangles of every shape: slanted major edges both ways, a change
/// of minor edge at any height, corners off the pixel grid.
///
/// **All 3 888 are the console's**, as first run. With a rule broken, how
/// many still are: the minor edge never becoming XL 60, becoming it one
/// subline late 65; the walk starting at YH instead of the top of its
/// line 1 310; the slope keeping its low bit 2 356; the sticky bit
/// dropped, the chequerboard inverted, wrap mode clamping, or the
/// blender's second factor not counting one more, 0. Still all 3 888:
/// sublines above YH counting, crossed edges drawing, a line outside the
/// scissor kept, X keeping its low bit — so those four are not held.
#[test]
#[ignore = "needs snapper64's dumps: tools/n64_snapper64_fetch.sh"]
fn triangle_shapes_and_coverage() {
    let Some(dir) = dumps() else { return };
    let group = "RDP Tri Shape+CVG - Rotation";
    let mut tally = Tally::default();
    let circle = |angle: f32, radius: f32, c: [f32; 2]| {
        [c[0] + cosf(angle) * radius, c[1] + sinf(angle) * radius]
    };
    let aa_clamp = ONE_CYCLE_PLAIN | 1 << 3 | 1 << 6 | 1 << 14;
    for moved in 0..3 {
        for angle in (0..360).step_by(10) {
            for turn in (0..360).step_by(10) {
                let test = format!("Tri {angle}deg | V:{moved} | R:{turn}");
                let mut s = Surface::new(256, 128, 0xFF);
                let centre = [64.0f32, 64.0];
                let base = rad(angle as f32);
                let mut left = [0.0f32, 120.0, 240.0].map(|k| {
                    circle(
                        base + (f64::from(k) * 0.017_453_292_52) as f32,
                        48.0,
                        centre,
                    )
                });
                for i in 0..=moved {
                    let d = circle(rad((turn * (i as i32 + 1)) as f32), 20.0, [0.0, 0.0]);
                    left[i][0] += d[0];
                    left[i][1] += d[1];
                }
                let right = left.map(|[x, y]| [x + 128.0, y]);
                let mut list = vec![
                    op(0x3C) | combiner1(8, 8, 16, 3),
                    op(0x3A) | 0xFFAA_33FF,
                    aa_clamp,
                ];
                list.extend(triangle_write(&triangle_gen(left)));
                list.extend([op(0x27), op(0x3A) | 0xFFAA_33FF, aa_clamp | 1 << 8]);
                list.extend(triangle_write(&triangle_gen(right)));
                s.run(&list);
                tally.compare(&dir, group, &test, 1, &s);
            }
        }
    }
    tally.report(group);
    assert_eq!((tally.matching, tally.pictures), (3888, 3888));
}

// ---------------------------------------------------------------------------
// The groups first compared on 2026-12-03, second session
// ---------------------------------------------------------------------------

/// `RDP::triangleGen` and `triangleWrite` with `TriAttr::SHADE`: the
/// edges as [`triangle_gen`] makes them, and the shade's start, its
/// gradients along X and Y and along the major edge, as s15.16 in the
/// eight words of the command. The colours are taken in the order given
/// and the positions sorted, as the ROM's code does it; every caller here
/// gives them sorted.
fn shaded_triangle(v: [[f32; 2]; 3], colour: [[f32; 4]; 3]) -> Vec<u64> {
    let p = triangle_gen(v);
    let mut s = v;
    s.sort_by(|a, b| a[1].total_cmp(&b[1]));
    let q = |y: f32| floorf(y * 4.0) / 4.0;
    let [y1, y2, y3] = [q(s[0][1]), q(s[1][1]), q(s[2][1])];
    let (hx, hy, mx, my) = (s[2][0] - s[0][0], y3 - y1, s[1][0] - s[0][0], y2 - y1);
    let nz = hx * my - hy * mx;
    let factor = if nz.abs() > f32::MIN_POSITIVE {
        -1.0 / nz
    } else {
        0.0
    };
    let ish = if hy.abs() > f32::MIN_POSITIVE {
        hx / hy
    } else {
        0.0
    };
    let fy = floorf(y1) - y1;
    let (mut start, mut dx, mut de, mut dy) = ([0u32; 4], [0u32; 4], [0u32; 4], [0u32; 4]);
    for i in 0..4 {
        let m = (colour[1][i] - colour[0][i]) * 255.0;
        let h = (colour[2][i] - colour[0][i]) * 255.0;
        let nx = hy * m - my * h;
        let ny = mx * h - hx * m;
        let (ddx, ddy) = (nx * factor, ny * factor);
        let dde = ddy + ddx * ish;
        dx[i] = s16_16(ddx);
        dy[i] = s16_16(ddy);
        de[i] = s16_16(dde);
        start[i] = s16_16(colour[0][i] * 255.0 + fy * dde);
    }
    let mut out = triangle_write(&p).to_vec();
    out[0] |= op(0x04);
    let hi = |v: [u32; 4]| {
        u64::from(v[0] >> 16) << 48
            | u64::from(v[1] >> 16) << 32
            | u64::from(v[2] >> 16) << 16
            | u64::from(v[3] >> 16)
    };
    let lo = |v: [u32; 4]| {
        u64::from(v[0] & 0xFFFF) << 48
            | u64::from(v[1] & 0xFFFF) << 32
            | u64::from(v[2] & 0xFFFF) << 16
            | u64::from(v[3] & 0xFFFF)
    };
    out.extend([
        hi(start),
        hi(dx),
        lo(start),
        lo(dx),
        hi(de),
        hi(dy),
        lo(de),
        lo(dy),
    ]);
    out
}

/// "RDP Test-Mode - Span Tri", its first picture: **a shaded triangle**,
/// red, green and blue at its corners, in 1-cycle mode without
/// anti-aliasing, at 54 offsets down, across, up and back — 216 pictures
/// of 76 × 64, many of them cut by the scissor or starting above it.
///
/// The group is about the span buffers' test registers, which is its
/// second picture and is not compared (the model has no span buffer).
/// But the first is the only console picture found with an interpolated
/// attribute in it, so it is what holds the model's shade.
///
/// **All 216 are the console's — after the model was changed to make
/// them so.** As first compared none was: the model took the shade at
/// the major edge's whole pixel and stepped from there, and 173 233
/// pixels differed, by several units in a channel. What the pictures showed
/// is that the part corrects for where inside its pixel the edge is.
/// The rules that came out, each with the count that still match when it
/// alone is broken, are at `Rdp::attr_at`: the edge value's nine low
/// bits (12), the three-quarter-line step back up the edge (12, and 4
/// with the line's first subline used instead), the fraction of X times
/// DX (0), the start's ten low bits (6), DX's five (11).
///
/// What it does not hold: a major edge on the right or leaning outward —
/// every triangle here is one shape, moved — any step larger than these
/// (about six a pixel), and the correction a partly covered pixel gets
/// with anti-aliasing on, which these are not.
#[test]
#[ignore = "needs snapper64's dumps: tools/n64_snapper64_fetch.sh"]
fn shaded_triangles_of_the_span_buffer_group() {
    let Some(dir) = dumps() else { return };
    let group = "RDP Test-Mode - Span Tri";
    let mut tally = Tally::default();
    for kind in 0..4 {
        for i in 0..54 {
            let test = format!("Tri {kind} | {i}");
            let s = span_tri(kind, i);
            tally.compare(&dir, group, &test, 1, &s);
            // The pictures pinned below are the console's own.
            if let Some(&(_, _, pinned)) = SPAN_TRI_PINS.iter().find(|p| (p.0, p.1) == (kind, i)) {
                let want = dump(&dir, group, &test, 1).expect("the dump");
                assert_eq!(
                    fnv(&want),
                    pinned,
                    "{test}: the pin is the console's picture"
                );
            }
        }
    }
    tally.report(group);
    assert_eq!((tally.matching, tally.pictures), (216, 216));
}

/// The surface of "Tri `kind` | `i`" as the model draws it.
fn span_tri(kind: u32, i: u32) -> Surface {
    let mut s = Surface::new(76, 64, 0);
    let dir = if kind >= 2 { -1.0f32 } else { 1.0 };
    let v = [[30.0f32, 0.0], [60.0, 33.0], [0.0, 50.0]].map(|[x, y]| {
        if kind & 1 == 0 {
            [x + 8.0, y + (4.0 + i as f32 * dir)]
        } else {
            [x + (4.0 + i as f32 * dir), y + 8.0]
        }
    });
    let colour = [
        [1.0f32, 0.0, 0.0, 1.0],
        [0.0, 1.0, 0.0, 1.0],
        [0.0, 0.0, 1.0, 1.0],
    ];
    let mut list = vec![ONE_CYCLE_PLAIN, op(0x3C) | combiner1(8, 8, 16, 4)];
    list.extend(shaded_triangle(v, colour));
    s.run(&list);
    s
}

/// FNV-1a, 64 bits.
fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xCBF2_9CE4_8422_2325, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01B3)
    })
}

/// Four of the 216 pictures by their hash: one from each direction the
/// group moves its triangle. `shaded_triangles_of_the_span_buffer_group`
/// asserts that each hash is the hash of the console's dump.
const SPAN_TRI_PINS: [(u32, u32, u64); 4] = [
    (0, 0, 0x437C_68AA_E9E7_74D9),
    (1, 17, 0x52F3_53CF_687A_207C),
    (2, 3, 0xA714_66C7_5564_F759),
    (3, 2, 0x11A1_2366_FD1B_3419),
];

/// The one thing in this file that runs without the dumps: four shaded
/// triangles are still, byte for byte, pictures whose hashes are a
/// console's. It is here because the low bits the part drops while it
/// interpolates are held by those pictures and by nothing else — a model
/// that keeps the start's low ten bits passes every other test in the
/// repository — and a gate that skipped the dumps would not see them go.
///
/// It would not catch a change that happens to leave these four
/// pictures alone; the 216 are the test.
#[test]
fn four_shaded_triangles_are_still_the_console_s() {
    for (kind, i, pinned) in SPAN_TRI_PINS {
        let s = span_tri(kind, i);
        assert!(s.rdp.unimplemented.is_empty(), "{:?}", s.rdp.unimplemented);
        assert_eq!(fnv(s.bytes()), pinned, "Tri {kind} | {i}");
    }
}

/// The scene of the three "Rect No-Sync" groups: rows of rectangles that
/// grow, each drawn after its colour is set white and followed at once,
/// with no sync, by the colour set red, green and blue. Also returns each
/// rectangle's corner and size in pixels.
fn no_sync_scene(
    i: u32,
    syncs: usize,
    set: impl Fn(u32) -> u64,
    shrink: f32,
) -> (Vec<u64>, Vec<[u32; 4]>) {
    let (width, height) = (288.0f32, 180.0f32);
    let (mut bx, mut by) = (1.0f32, (i * 6 + 1) as f32);
    if i >= 10 {
        bx = ((i - 10) * 10 + 1) as f32;
        by = 8.0;
    }
    let (mut list, mut rects) = (Vec::new(), Vec::new());
    let mut pos = [0.0f32, 2.0];
    for y in 0..16 {
        pos[0] = 2.0;
        for x in 0..32 {
            let (sx, sy) = (x as f32 + bx, y as f32 + by);
            rects.push([pos[0] as u32, pos[1] as u32, sx as u32, sy as u32]);
            list.extend(std::iter::repeat_n(op(0x27), syncs));
            list.push(set(0xFFFF_FFFF));
            list.push(fill_rect(
                pos[0],
                pos[1],
                pos[0] + (sx - shrink),
                pos[1] + (sy - shrink),
            ));
            list.extend([set(0xFF00_00FF), set(0x00FF_00FF), set(0x0000_FFFF)]);
            pos[0] += sx + 1.0;
            if pos[0] + sx + 1.0 > width {
                break;
            }
        }
        pos[1] += y as f32 + by + 1.0;
        if pos[1] + y as f32 + by + 1.0 > height {
            break;
        }
    }
    (list, rects)
}

/// What the wiki says a missing sync does, applied to a picture the
/// model drew with every rectangle white `[W: Pipeline,
/// Synchronization]`: a change to a combiner input reaches the last 24
/// cycles of the primitive before it, a setter takes one cycle, and a
/// line ends with a dead cycle that counts. So of a rectangle's cycles
/// the 24th from the end is drawn red, the 23rd green and the rest blue.
///
/// **And one thing the wiki does not say, found here**: a line shorter
/// than eight pixels takes eight cycles all the same. Without that the
/// rectangles narrower than eight do not match.
fn late_colours(picture: &mut [u8], width: u32, rects: &[[u32; 4]]) {
    for &[x0, y0, w, h] in rects {
        let slots = w.max(8);
        let total = (h - 1) * (slots + 1) + slots;
        for line in 0..h {
            for px in 0..w {
                let from_end = total - (line * (slots + 1) + px);
                let colour: [u8; 3] = match from_end {
                    25.. => continue,
                    24 => [0xFF, 0, 0],
                    23 => [0, 0xFF, 0],
                    _ => [0, 0, 0xFF],
                };
                let at = 4 * ((y0 + line) * width + x0 + px) as usize;
                picture[at..at + 3].copy_from_slice(&colour);
            }
        }
    }
}

/// `RDPQ_COMBINER2`, colour only, alpha (0, 0, 0, 1) in both cycles.
fn combiner2(c0: (u64, u64, u64, u64), c1: (u64, u64, u64, u64)) -> u64 {
    c0.0 << 52
        | c0.2 << 47
        | 7 << 44
        | 7 << 41
        | c1.0 << 37
        | c1.2 << 32
        | c0.1 << 28
        | c1.1 << 24
        | 7 << 21
        | 7 << 18
        | c0.3 << 15
        | 7 << 12
        | 6 << 9
        | c1.3 << 6
        | 7 << 3
        | 6
}

/// The three "RDP Rect No-Sync" groups: a register changed behind a
/// rectangle with no SYNC_PIPE between. 20 pictures in 1-cycle mode, 40
/// in 2-cycle (the colour taken in the first cycle, then in the second),
/// 20 in fill mode.
///
/// The model has no pipeline to be behind: it draws what a synchronised
/// list means, every rectangle white, and **none of the 80 pictures is
/// that**. Pinned.
///
/// What the 1-cycle pictures are instead is what the wiki says a missing
/// sync does, and that is checked here without the model learning it:
/// [`late_colours`] repaints the model's picture by the wiki's rule and
/// **all 20 are then the console's**. So the rule is the console's, and
/// so is the model's rectangle under it. It is applied in this file and
/// not in the model because an RTL held to the model would then have to
/// have the part's pipeline, stage for stage.
///
/// The 2-cycle and fill-mode pictures were given a bounded look and no
/// rule. In 2-cycle mode a line's last eleven pixels change — the
/// wiki's 22 cycles at two a pixel — but a fit of the same shape (two
/// cycles a pixel, one or two dead cycles a line, a shortest line of 8 to
/// 18 cycles) matched at best 9 of the 20 pictures whose colour is taken
/// in the second cycle and none of the other 20. In fill mode whole
/// lines change, the last two of a rectangle: fill mode writes 64 bits at
/// a time, and its timing is another one.
#[test]
#[ignore = "needs snapper64's dumps: tools/n64_snapper64_fetch.sh"]
fn rectangles_without_their_syncs() {
    let Some(dir) = dumps() else { return };
    let env = |c: u32| op(0x3B) | u64::from(c);
    let fill = |c: u32| op(0x37) | u64::from(c);

    let group = "RDP Rect No-Sync-Env 1C";
    let (mut tally, mut ruled) = (Tally::default(), Tally::default());
    for i in 0..20 {
        let mut s = Surface::new(288, 180, 0);
        let mut list = vec![op(0x27), ONE_CYCLE_PLAIN, op(0x3C) | combiner1(8, 8, 16, 5)];
        let (scene, rects) = no_sync_scene(i, 2, env, 0.0);
        list.extend(scene);
        s.run(&list);
        let test = format!("Rect Env {i}");
        tally.compare(&dir, group, &test, 1, &s);
        let mut late = s.bytes().to_vec();
        late_colours(&mut late, 288, &rects);
        ruled.compare_bytes(&dir, group, &test, 1, &late, 288);
    }
    tally.report(group);
    ruled.report("the same with the wiki's 24 cycles applied");
    assert_eq!((tally.matching, tally.pictures), (0, 20));
    assert_eq!((ruled.matching, ruled.pictures), (20, 20));

    let group = "RDP Rect No-Sync-Env 2C";
    let mut tally = Tally::default();
    for cycle in 0..2 {
        for i in 0..20 {
            let mut s = Surface::new(288, 180, 0);
            let cc = if cycle == 0 {
                combiner2((8, 8, 16, 5), (8, 8, 16, 0))
            } else {
                combiner2((8, 8, 16, 7), (8, 8, 16, 5))
            };
            let mut list = vec![op(0x27), ONE_CYCLE_PLAIN | 1 << 52, op(0x3C) | cc];
            list.extend(no_sync_scene(i, 2, env, 0.0).0);
            s.run(&list);
            let test = format!("Rect Env {i} | In Cycle-{}", cycle + 1);
            tally.compare(&dir, group, &test, 1, &s);
        }
    }
    tally.report(group);
    assert_eq!((tally.matching, tally.pictures), (0, 40));

    let group = "RDP Rect No-Sync-Fill";
    let mut tally = Tally::default();
    for i in 0..20 {
        let mut s = Surface::new(288, 180, 0);
        let mut list = vec![ONE_CYCLE_PLAIN | 3 << 52];
        list.extend(no_sync_scene(i, 3, fill, 1.0).0);
        s.run(&list);
        tally.compare(&dir, group, &format!("Rect Env {i}"), 1, &s);
    }
    tally.report(group);
    assert_eq!((tally.matching, tally.pictures), (0, 20));
}

/// "RDP Undefined Shade 1C": 64 random triangles whose combiner asks for
/// SHADE and whose command carries none, over a surface cleared to
/// `22222200`.
///
/// The wiki calls what SHADE reads then "garbage" `[W: Hazards,
/// RH#004]`; the model gives zero and says so in `unimplemented`.
/// **None of the 64 is the console's**: its pixels are not one colour
/// but change along every line (`8CAB00`, `FFDD00`, `00FF00` on three
/// neighbours), which is what an interpolator still stepping from
/// whatever the last shaded primitive left would give. What was drawn
/// before each of these on the console is not known here, nor a list
/// this file can rebuild, so the count is pinned and left.
#[test]
#[ignore = "needs snapper64's dumps: tools/n64_snapper64_fetch.sh"]
fn a_shade_nobody_set() {
    let Some(dir) = dumps() else { return };
    let group = "RDP Undefined Shade 1C";
    let mut tally = Tally::default();
    for i in 0..64u32 {
        let mut rng = Rng(i * 0x1234 + 0x5678);
        let mut s = Surface::new(128, 128, 0x2222_2200);
        let mut v = [[0.0f32; 2]; 3];
        for p in &mut v {
            let (x, y) = (rng.signed(), rng.signed());
            *p = [x * (64.0 * 1.5) + 64.0, y * (64.0 * 1.5) + 64.0];
        }
        let mut list = vec![ONE_CYCLE_PLAIN, op(0x3C) | combiner1(8, 8, 16, 4)];
        list.extend(triangle_write(&triangle_gen(v)));
        s.run(&list);
        tally.compare(&dir, group, &format!("Random {i}"), 1, &s);
        assert_eq!(
            s.rdp.unimplemented,
            ["shade on a primitive without shade coefficients"]
        );
    }
    tally.report(group);
    assert_eq!((tally.matching, tally.pictures), (0, 64));
}
