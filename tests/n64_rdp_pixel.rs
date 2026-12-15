//! The executor's RDP past flat primitives: attributes on triangles,
//! texture with perspective and the filter, the second texture and level
//! of detail, 2-cycle mode's blender, blending that divides, depth, and
//! dither. `tests/n64_rdp.rs` has the registers, the commands, the edge
//! walker and everything flat.
//!
//! **None of this file compares anything with a console.** What a
//! console holds of these rules is in `tests/n64_rdp_snapper.rs` (shade's
//! interpolation, 216 pictures) and nowhere else: no console picture
//! found has a texture, a depth or a blend of two different colours in
//! it. The tests here identify their evidence.
//!
//! * **against arithmetic** done another way in the test — a plane
//!   evaluated in floating point, a division done exactly;
//! * **two roads through the model** that must agree — a textured
//!   triangle and a textured rectangle of the same picture;
//! * **against a value libdragon's own tests assert** on a console, for
//!   a list rebuilt here from reading how libdragon builds it;
//! * **against a second renderer**, angrylion-rdp-plus, for the
//!   combiner's inputs in the second cycle;
//! * **pins**: values worked out by hand from the rule as the model
//!   states it, so that an RTL can be held to them and a change is seen.
//!   A pin shows nothing about the part.
//!
//! | Test | What it asserts | What it would not catch |
//! |------|-----------------|-------------------------|
//! | `combined_has_a_different_sign_at_the_multiplier` | how each RGB input reads the first cycle's result at 255, 256, 383 and 384 | alpha and any mistake shared with the second renderer |
//! | `shade_is_the_plane_the_coefficients_describe` | four triangles — major edge left and right, leaning each way, YH off the line: every pixel's red and green are within 1.5 of the plane through the coefficients, evaluated in floating point at the pixel | the masks of low bits, which move a value by less than one and which only the console's pictures hold; that the part walks a right-major span this way |
//! | `a_partly_covered_pixel_takes_shade_at_its_first_covered_sample` | with anti-aliasing, an edge at 2.5: pixel 2 has the value at 2.5, not at 2.0 | that the part's correction is this one: `[R]` |
//! | `a_textured_triangle_is_the_textured_rectangle` | two triangles tiling a square draw the picture a texture rectangle draws, texel for texel; and again with perspective on and W of one, and of a half with S and T halved | a fault in what both share — the tile, TMEM, the texel's decode; anything about an edge off the pixel grid |
//! | `the_reciprocal_is_within_its_bound_of_the_true_quotient` | S / W over every W and a spread of S: the model's quotient is never more than 3 from the exact one, and exact for W of one and of a power of two | that the part's table is this one. It is not known to be |
//! | `the_filter_weighs_three_texels` | six coordinates on a 4 × 2 texture, each result worked out by hand: both triangles of the filter, the exact texel, `mid_texel`, and the clamp at the tile's edge | that the weights and the rounding are the part's: `[R]` |
//! | `two_cycle_mode_has_two_textures_and_level_of_detail` | TEX1 in the first cycle is the next tile; TEX0 in the second cycle is that same texture and TEX1 the next pixel's; a triangle's level picks the tile, the fraction is LOD_FRACTION, and neither happens in 1-cycle mode | the wiki states the two hazards; everything about LOD is `[R]` |
//! | `the_blender_passes_meet_libdragon_s_assertions` | the two results `test_rdpq_fog` asserts and the one `test_rdpq_blender` asserts for two passes; and that one unit less of alpha makes the second pass blend | more than those settings. The lists are rebuilt from libdragon's RSP source, not captured |
//! | `an_edge_without_force_blend_divides` | an anti-aliased edge over memory: equal colours stay equal, and one value by hand | the part's divider: the quotient is `[chosen]` |
//! | `coverage_times_alpha_and_alpha_from_coverage` | the coverage written with `cvg_x_alpha`, and the blend made with `alpha_cvg_select` | `[R]` |
//! | `depth_is_compressed_compared_and_written` | the format both ways over every word; the four Z modes on rectangles at primitive depth; a triangle's own depth and dz as written | that the compare is the part's: `[R]`, and simpler than the part where memory's dz is concerned |
//! | `dither_raises_a_channel_past_the_matrix` | the two matrices of the wiki over a 4 × 4 block | what one does with an entry: `[R]` |

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::cast_lossless,
    clippy::cast_precision_loss,
    clippy::needless_range_loop
)]

mod n64;

use n64::rdp::{Host, Rdp};

struct Mem {
    ram: Vec<u8>,
}

impl Mem {
    fn new() -> Mem {
        Mem {
            ram: vec![0; 1 << 20],
        }
    }
    fn word16(&self, addr: u32) -> u16 {
        u16::from(self.ram[addr as usize]) << 8 | u16::from(self.ram[addr as usize + 1])
    }
    fn word32(&self, addr: u32) -> u32 {
        u32::from(self.word16(addr)) << 16 | u32::from(self.word16(addr + 2))
    }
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

const LIST: u32 = 0x8_0000;
const FB: u32 = 0x1000;
const ZB: u32 = 0x2_0000;
const TEX: u32 = 0x4_0000;
/// Pixels a row of every image here.
const W: u32 = 32;

fn run(rdp: &mut Rdp, mem: &mut Mem, words: &[u64]) {
    for (i, w) in words.iter().enumerate() {
        let at = LIST as usize + 8 * i;
        mem.ram[at..at + 8].copy_from_slice(&w.to_be_bytes());
    }
    rdp.write(0, LIST, mem);
    rdp.write(1, LIST + 8 * words.len() as u32, mem);
}

fn op(n: u64) -> u64 {
    n << 56
}
fn fill_rect(l: u64, t: u64, r: u64, b: u64) -> u64 {
    op(0x36) | r << 46 | b << 34 | l << 14 | t << 2
}
fn other_modes(bits: u64) -> u64 {
    op(0x2F) | bits
}
fn set_tile(index: u64, format: u64, size: u64, line: u64, tmem: u64, rest: u64) -> u64 {
    op(0x35) | format << 53 | size << 51 | line << 41 | tmem << 32 | index << 24 | rest
}
fn extent(code: u64, index: u64, sl: u64, tl: u64, sh: u64, th: u64) -> u64 {
    op(code) | sl << 44 | tl << 32 | index << 24 | sh << 12 | th
}
/// A texture rectangle over whole pixels, S and T s10.5, steps s5.10.
fn tex_rect(tile: u64, l: u64, t: u64, r: u64, b: u64, st: [i16; 4]) -> [u64; 2] {
    let w = |v: i16| u64::from(v as u16);
    [
        op(0x24) | r << 46 | b << 34 | tile << 24 | l << 14 | t << 2,
        w(st[0]) << 48 | w(st[1]) << 32 | w(st[2]) << 16 | w(st[3]),
    ]
}
fn combine(c0: [u64; 8], c1: [u64; 8]) -> u64 {
    op(0x3C)
        | c0[0] << 52
        | c0[2] << 47
        | c0[4] << 44
        | c0[6] << 41
        | c1[0] << 37
        | c1[2] << 32
        | c0[1] << 28
        | c1[1] << 24
        | c1[4] << 21
        | c1[6] << 18
        | c0[3] << 15
        | c0[5] << 12
        | c0[7] << 9
        | c1[3] << 6
        | c1[5] << 3
        | c1[7]
}

/// The combiner's selects: (RGB A, B, C, D; alpha A, B, C, D).
const ZERO: [u64; 8] = [8, 8, 16, 7, 7, 7, 7, 7];
const PRIM: [u64; 8] = [8, 8, 16, 3, 7, 7, 7, 3];
const SHADE: [u64; 8] = [8, 8, 16, 4, 7, 7, 7, 4];
const TEX0: [u64; 8] = [8, 8, 16, 1, 7, 7, 7, 1];
/// (COMBINED − COMBINED) · COMBINED + COMBINED, as libdragon passes a
/// first cycle through a second.
const PASS: [u64; 8] = [0; 8];

const NO_DITHER: u64 = 3 << 38 | 3 << 36;
const TWO_CYCLE: u64 = 1 << 52;
const BI_LERP: u64 = 3 << 42;
const FULL_CVG: u64 = 2 << 8;

/// A triangle's edges, 16.16 and quarter lines.
#[derive(Clone, Copy)]
struct Shape {
    left_major: bool,
    yh: i32,
    ym: i32,
    yl: i32,
    xh: i32,
    dxhdy: i32,
    xm: i32,
    dxmdy: i32,
    xl: i32,
    dxldy: i32,
}

/// The four words of a triangle of `code`, for tile `tile` and highest
/// level `level`.
fn triangle(code: u64, tile: u64, level: u64, e: &Shape) -> Vec<u64> {
    let y = |v: i32| (v as u64) & 0x3FFF;
    let x = |v: i32, d: i32| (v as u64 & 0x0FFF_FFFF) << 32 | (d as u64 & 0x3FFF_FFFF);
    vec![
        op(code)
            | u64::from(e.left_major) << 55
            | level << 51
            | tile << 48
            | y(e.yl) << 32
            | y(e.ym) << 16
            | y(e.yh),
        x(e.xl, e.dxldy),
        x(e.xh, e.dxhdy),
        x(e.xm, e.dxmdy),
    ]
}

/// Eight coefficient words from four attributes, each (start, DX, DE,
/// DY) as 32 bits.
fn attr_words(lanes: [[i32; 4]; 4]) -> [u64; 8] {
    let pack = |which: usize, hi: bool| {
        lanes.iter().fold(0u64, |acc, lane| {
            let v = lane[which];
            acc << 16 | u64::from((if hi { v >> 16 } else { v }) as u16)
        })
    };
    [
        pack(0, true),
        pack(1, true),
        pack(0, false),
        pack(1, false),
        pack(2, true),
        pack(3, true),
        pack(2, false),
        pack(3, false),
    ]
}

/// The two depth words: start, DX, DE, DY.
fn z_words(z: [i32; 4]) -> [u64; 2] {
    let w = |hi: i32, lo: i32| u64::from(hi as u32) << 32 | u64::from(lo as u32);
    [w(z[0], z[1]), w(z[2], z[3])]
}

/// An RDP drawing to a 32-bit image of 32 × 32, every pixel in the
/// scissor, with `modes` and a combiner.
fn start(modes: u64, c0: [u64; 8], c1: [u64; 8]) -> (Rdp, Mem) {
    start_sized(3, modes, c0, c1)
}

fn start_sized(size: u64, modes: u64, c0: [u64; 8], c1: [u64; 8]) -> (Rdp, Mem) {
    let (mut rdp, mut mem) = (Rdp::new(), Mem::new());
    run(
        &mut rdp,
        &mut mem,
        &[
            op(0x3F) | size << 51 | u64::from(W - 1) << 32 | u64::from(FB),
            op(0x3E) | u64::from(ZB),
            op(0x2D) | u64::from(W << 2) << 12 | u64::from(W << 2),
            other_modes(modes),
            combine(c0, c1),
        ],
    );
    (rdp, mem)
}

fn pixel(mem: &Mem, x: u32, y: u32) -> u32 {
    mem.word32(FB + 4 * (W * y + x))
}

/// Cycle one adds ENVIRONMENT to PRIMITIVE. Feed the resulting
/// 255, 256, 383 and 384 to each input of the second cycle. The
/// multiplier takes 256 as -256, the subtractor as +256. At 384
/// both see -128. Checked against the second renderer.
#[test]
fn combined_has_a_different_sign_at_the_multiplier() {
    let first = [6, 15, 5, 3, 7, 7, 7, 3];
    let cases = [
        ([0, 15, 5, 7], [128, 128, 192, 0]),
        ([15, 0, 5, 7], [0, 0, 255, 65]),
        ([3, 15, 0, 7], [127, 0, 0, 0]),
        ([15, 15, 5, 0], [255, 255, 255, 0]),
    ];
    for ([a, b, c, d], expected) in cases {
        let (mut rdp, mut mem) = start(TWO_CYCLE | NO_DITHER, first, [a, b, c, d, 7, 7, 7, 3]);
        for ((p, e), want) in [(127, 128), (128, 128), (255, 128), (255, 129)]
            .into_iter()
            .zip(expected)
        {
            run(
                &mut rdp,
                &mut mem,
                &[
                    op(0x3A) | p << 24 | 255,
                    op(0x3B) | e << 24 | 255,
                    fill_rect(0, 0, 8, 1),
                ],
            );
            assert_eq!(pixel(&mem, 2, 0) >> 24, want, "{a} {b} {c} {d}, {}", p + e);
        }
    }
}

const ONE: i32 = 1 << 16;

/// Tenths, as 16.16.
fn tenths(n: i32) -> i32 {
    n * ONE / 10
}

/// Four triangles between lines 2.25 and 22: the major edge on the left
/// and on the right, leaning each way.
fn four_shapes() -> [Shape; 4] {
    let shape = |left_major: bool, xh: i32, dxhdy: i32, xm: i32, dxmdy: i32| Shape {
        left_major,
        yh: 9,
        ym: 22 << 2,
        yl: 22 << 2,
        xh,
        dxhdy,
        xm,
        dxmdy,
        xl: xm + 20 * dxmdy,
        dxldy: 0,
    };
    [
        shape(true, 16 * ONE, tenths(-6), 16 * ONE + tenths(3), tenths(7)),
        shape(true, 8 * ONE, tenths(4), 8 * ONE + tenths(3), tenths(11)),
        shape(false, 16 * ONE, tenths(6), 16 * ONE - tenths(3), tenths(-7)),
        shape(
            false,
            24 * ONE,
            tenths(-4),
            24 * ONE - tenths(3),
            tenths(-11),
        ),
    ]
}

#[test]
fn shade_is_the_plane_the_coefficients_describe() {
    // Red climbs 3 a pixel and 1 a line from 100; green falls 2.5 a pixel
    // and climbs 2 a line from 150.
    let planes = [
        (100 * ONE, 3 * ONE, ONE),
        (150 * ONE, -5 * ONE / 2, 2 * ONE),
    ];
    let mut checked = 0;
    for (n, e) in four_shapes().iter().enumerate() {
        let (mut rdp, mut mem) = start(NO_DITHER | FULL_CVG, ZERO, SHADE);
        let lane = |(start, dx, dy): (i32, i32, i32)| {
            let de = dy + ((i64::from(dx) * i64::from(e.dxhdy)) >> 16) as i32;
            [start, dx, de, dy]
        };
        let mut words = triangle(0x0C, 0, 0, e);
        words.extend(attr_words([
            lane(planes[0]),
            lane(planes[1]),
            [0; 4],
            [0; 4],
        ]));
        run(&mut rdp, &mut mem, &words);
        assert!(rdp.unimplemented.is_empty(), "{:?}", rdp.unimplemented);
        for y in 0..W {
            for x in 0..W {
                let p = pixel(&mem, x, y);
                if p & 0xFF == 0 {
                    continue;
                }
                checked += 1;
                for (ch, &(start, dx, dy)) in planes.iter().enumerate() {
                    // The start is the value at (xh, floor(yh)).
                    let want = (f64::from(start)
                        + f64::from(dx) * (f64::from(x) - f64::from(e.xh) / 65536.0)
                        + f64::from(dy) * (f64::from(y) - 2.0))
                        / 65536.0;
                    let got = f64::from(p >> (24 - 8 * ch) & 0xFF);
                    assert!(
                        (got - want.floor()).abs() <= 1.5,
                        "shape {n}, pixel ({x}, {y}), channel {ch}: {got} for {want}"
                    );
                }
            }
        }
    }
    assert!(checked > 400, "{checked} pixels were looked at");
}

#[test]
fn a_partly_covered_pixel_takes_shade_at_its_first_covered_sample() {
    // An upright left edge at 2.5, lines 1 to 5, to 8.0: with
    // anti-aliasing pixel 2 is drawn, half covered. Red is 0x40 at the
    // edge and climbs 0x10 a pixel.
    let e = Shape {
        left_major: true,
        yh: 1 << 2,
        ym: 5 << 2,
        yl: 5 << 2,
        xh: 2 * ONE + ONE / 2,
        dxhdy: 0,
        xm: 8 * ONE,
        dxmdy: 0,
        xl: 8 * ONE,
        dxldy: 0,
    };
    let draw = |aa: u64| {
        let (mut rdp, mut mem) = start(NO_DITHER | FULL_CVG | aa, ZERO, SHADE);
        let mut words = triangle(0x0C, 0, 0, &e);
        words.extend(attr_words([
            [0x40 * ONE, 0x10 * ONE, 0, 0],
            [0; 4],
            [0; 4],
            [0; 4],
        ]));
        run(&mut rdp, &mut mem, &words);
        assert!(rdp.unimplemented.is_empty(), "{:?}", rdp.unimplemented);
        [2, 3, 4].map(|x| pixel(&mem, x, 2) >> 24)
    };
    // Without anti-aliasing pixel 2's corner is outside and it is not
    // drawn; pixel 3 is half a pixel from the edge.
    assert_eq!(draw(0), [0, 0x48, 0x58]);
    // With it pixel 2 is drawn, and its shade is the one at its first
    // covered sample, which is the edge: 0x40 and not the 0x38 of its
    // corner.
    assert_eq!(draw(1 << 3), [0x40, 0x48, 0x58]);
}

/// An 8 × 8 RGBA16 texture, every texel different, in tile 0.
fn load_rgba16(list: &mut Vec<u64>, mem: &mut Mem) {
    for t in 0..8u32 {
        for s in 0..8u32 {
            let v = (s * 4) << 11 | (t * 4) << 6 | ((s + t) * 2) << 1 | 1;
            let at = (TEX + 2 * (8 * t + s)) as usize;
            mem.ram[at..at + 2].copy_from_slice(&(v as u16).to_be_bytes());
        }
    }
    list.extend([
        op(0x3D) | 2 << 51 | 7 << 32 | u64::from(TEX),
        set_tile(7, 0, 2, 0, 0, 0),
        // 64 texels in rows of two words.
        extent(0x33, 7, 0, 0, 63, 0x400),
        set_tile(0, 0, 2, 2, 0, 0),
        extent(0x32, 0, 0, 0, 7 << 2, 7 << 2),
    ]);
}

#[test]
fn a_textured_triangle_is_the_textured_rectangle() {
    let picture = |mem: &Mem| -> Vec<u32> {
        (4..12)
            .flat_map(|y| (4..12).map(move |x| (x, y)))
            .map(|(x, y)| pixel(mem, x, y))
            .collect()
    };
    let modes = NO_DITHER | FULL_CVG | BI_LERP;
    let (mut rdp, mut mem) = start(modes, ZERO, TEX0);
    let mut list = Vec::new();
    load_rgba16(&mut list, &mut mem);
    list.extend(tex_rect(0, 4, 4, 12, 12, [0, 0, 1 << 10, 1 << 10]));
    run(&mut rdp, &mut mem, &list);
    assert!(rdp.unimplemented.is_empty(), "{:?}", rdp.unimplemented);
    let want = picture(&mem);
    assert_eq!(want[0] >> 8, 0x00_0000, "texel (0, 0)");
    assert_eq!(want[63] >> 8, 0xE7_E7E7, "texel (7, 7)");
    assert_eq!(
        want.iter().collect::<std::collections::BTreeSet<_>>().len(),
        64
    );

    // The square as two triangles along its diagonal, (4, 4) to (12, 12),
    // which is the major edge of both: on the left of the upper one and
    // on the right of the lower. S is one texel a pixel and T one a line,
    // from zero at (4, 4); `scale` is what S and T are multiplied by and
    // `w` what they are then divided by.
    let triangles = |persp: u64, scale: i32, w: i32| {
        let (mut rdp, mut mem) = start(modes | persp, ZERO, TEX0);
        let mut list = Vec::new();
        load_rgba16(&mut list, &mut mem);
        let texel = (1 << 21) / scale;
        let coefficients = attr_words([
            [0, texel, texel, 0],
            [0, 0, texel, texel],
            [w << 16, 0, 0, 0],
            [0; 4],
        ]);
        let upper = Shape {
            left_major: true,
            yh: 4 << 2,
            ym: 4 << 2,
            yl: 12 << 2,
            xh: 4 * ONE,
            dxhdy: ONE,
            xm: 4 * ONE,
            dxmdy: 0,
            xl: 12 * ONE,
            dxldy: 0,
        };
        let lower = Shape {
            left_major: false,
            ym: 12 << 2,
            xl: 4 * ONE,
            ..upper
        };
        for e in [upper, lower] {
            list.extend(triangle(0x0A, 0, 0, &e));
            list.extend(coefficients);
        }
        run(&mut rdp, &mut mem, &list);
        assert!(rdp.unimplemented.is_empty(), "{:?}", rdp.unimplemented);
        picture(&mem)
    };
    assert_eq!(triangles(0, 1, 0), want, "without perspective");
    assert_eq!(triangles(1 << 51, 1, 0x7FFF), want, "W of one");
    assert_eq!(triangles(1 << 51, 2, 0x4000), want, "W of a half");
}

#[test]
fn the_reciprocal_is_within_its_bound_of_the_true_quotient() {
    let mut worst = 0;
    for w in 1..=0x7FFF {
        for s in [-0x8000, -12_345, -1, 0, 1, 33, 1024, 9_999, 0x7FFF] {
            let exact = ((i64::from(s) << 15).div_euclid(i64::from(w))).clamp(-0x8000, 0x7FFF);
            let (got, same) = Rdp::divide(s, s, w);
            assert_eq!(got, same, "S and T share the reciprocal");
            let error = (i64::from(got) - exact).abs();
            worst = worst.max(error);
            if w.count_ones() == 1 {
                assert_eq!(error, 0, "{s} / {w}: a power of two is exact");
            }
        }
    }
    // The bound, as measured: pinned so that a change to the table is
    // seen. It is this model's, not the console's.
    assert!(worst <= 3, "the worst error is {worst}");
    // W of one leaves a coordinate of a tile's size as it is.
    for s in -4096..4096 {
        assert_eq!(Rdp::divide(s, -s, 0x7FFF), (s, -s));
    }
    // No W, or a negative one: the coordinate goes to its end.
    assert_eq!(Rdp::divide(5, -5, 0), (0x7FFF, -0x8000));
    assert_eq!(Rdp::divide(5, -5, -1), (0x7FFF, -0x8000));
}

/// One pixel of a 4 × 2 I8 texture at (s, t), s10.5, filtered; `tile`
/// is the tile's clamp, mirror, mask and shift bits.
fn filtered(modes: u64, tile: u64, s: i16, t: i16) -> u32 {
    let rows: [[u8; 4]; 2] = [[0, 64, 128, 255], [32, 200, 160, 224]];
    let (mut rdp, mut mem) = start(NO_DITHER | FULL_CVG | BI_LERP | modes, ZERO, TEX0);
    for (r, row) in rows.iter().enumerate() {
        let at = TEX as usize + 8 * r;
        mem.ram[at..at + 4].copy_from_slice(row);
    }
    let mut list = vec![
        op(0x3D) | 1 << 51 | 7 << 32 | u64::from(TEX),
        set_tile(7, 4, 1, 0, 0, 0),
        extent(0x33, 7, 0, 0, 15, 0x800),
        set_tile(0, 4, 1, 1, 0, tile),
        extent(0x32, 0, 0, 0, 3 << 2, 1 << 2),
    ];
    list.extend(tex_rect(0, 0, 0, 1, 1, [s, t, 0, 0]));
    run(&mut rdp, &mut mem, &list);
    assert!(rdp.unimplemented.is_empty(), "{:?}", rdp.unimplemented);
    let p = pixel(&mem, 0, 0);
    assert_eq!(p >> 24, p >> 16 & 0xFF, "an intensity is grey");
    p >> 24
}

#[test]
fn the_filter_weighs_three_texels() {
    let filter = 1 << 45;
    // Point sampled: the texel the coordinate is in.
    assert_eq!(filtered(0, 0, 24 + 32, 8), 64);
    // On a texel exactly: that texel.
    assert_eq!(filtered(filter, 0, 32, 32), 200);
    // A quarter along and a quarter down from (0, 0): the fractions add
    // to less than one, so it is 0 + (8 · 64 + 8 · 32 + 16) >> 5.
    assert_eq!(filtered(filter, 0, 8, 8), 24);
    // Seven eighths along and down: they add to more, so it is from the
    // far corner, 200 + (4 · (32 − 200) + 4 · (64 − 200) + 16) >> 5 —
    // where the near corner's rule would give 84.
    assert_eq!(filtered(filter, 0, 28, 28), 162);
    // The middle: 200 + (16 · (32 − 200) + 16 · (64 − 200) + 16) >> 5
    // by the far corner's rule, and the mean of the four with mid_texel.
    assert_eq!(filtered(filter, 0, 16, 16), 48);
    assert_eq!(filtered(filter | 1 << 44, 0, 16, 16), 74);
    // Two and a half texels along: 128 + (16 · 127 + 16) >> 5.
    assert_eq!(filtered(filter, 0, 80, 0), 192);
    // Three and a half: past the tile's last texel, which a tile with
    // no mask clamps to, and a clamped coordinate has no fraction.
    assert_eq!(filtered(filter, 0, 112, 0), 255);
    assert_eq!(filtered(filter, 0, -8, 0), 0);
    // The same place on a tile masked to four texels and not clamped:
    // the neighbour is texel 4, which the mask makes texel 0 —
    // 255 + (16 · (0 − 255) + 16) >> 5 — and the mirror makes texel 3.
    assert_eq!(filtered(filter, 2 << 4, 112, 0), 128);
    assert_eq!(filtered(filter, 2 << 4 | 1 << 8, 112, 0), 255);
}

/// Three tiles of one grey each — 0x20, 0x60, 0xA0 — eight texels wide
/// and wrapping.
fn load_three_greys(list: &mut Vec<u64>, mem: &mut Mem) {
    for (i, grey) in [0x20u8, 0x60, 0xA0].iter().enumerate() {
        mem.ram[TEX as usize + 8 * i..TEX as usize + 8 * i + 8].fill(*grey);
    }
    list.extend([
        op(0x3D) | 1 << 51 | 23 << 32 | u64::from(TEX),
        set_tile(7, 4, 1, 0, 0, 0),
        extent(0x33, 7, 0, 0, 23, 0x800),
    ]);
    for i in 0..3 {
        // A line of one word at TMEM word i; S masked to three bits.
        list.push(set_tile(i, 4, 1, 1, i, 3 << 4));
        list.push(extent(0x32, i, 0, 0, 7 << 2, 0));
    }
}

#[test]
fn two_cycle_mode_has_two_textures_and_level_of_detail() {
    let modes = NO_DITHER | FULL_CVG | BI_LERP;
    let rect = |modes: u64, c0: [u64; 8], c1: [u64; 8]| {
        let (mut rdp, mut mem) = start(modes, c0, c1);
        let mut list = vec![op(0x3A) | 0x80 << 32];
        load_three_greys(&mut list, &mut mem);
        list.extend(tex_rect(0, 0, 0, 4, 1, [0, 0, 1 << 10, 0]));
        run(&mut rdp, &mut mem, &list);
        (pixel(&mem, 1, 0) >> 24, rdp.unimplemented)
    };
    // (TEX1 − TEX0) · PRIM_LOD_FRAC + TEX0 with a fraction of a half,
    // passed through the second cycle: halfway from tile 0 to tile 1.
    let lerp = [2, 1, 14, 1, 7, 7, 7, 7];
    assert_eq!(rect(modes | TWO_CYCLE, lerp, PASS), (0x40, vec![]));
    // In the second cycle TEX0 is the second texture.
    assert_eq!(rect(modes | TWO_CYCLE, ZERO, TEX0), (0x60, vec![]));
    // And TEX1 there is the first texture of the next pixel, which the
    // line's last pixel does not have.
    let tex1 = [8, 8, 16, 2, 7, 7, 7, 7];
    assert_eq!(
        rect(modes | TWO_CYCLE, ZERO, tex1),
        (
            0x20,
            vec!["TEX1 where it is the next pixel's and the line has none, which is garbage"]
        )
    );
    // In 1-cycle mode TEX0 is the first texture and there is no second.
    assert_eq!(rect(modes, ZERO, TEX0), (0x20, vec![]));

    // Level of detail, on the upper triangle of a square with S moving
    // `step` thirty-seconds of a texel a pixel, and a highest level of 2.
    let lod_in = |modes: u64, step: i32, c0: [u64; 8], c1: [u64; 8]| {
        let (mut rdp, mut mem) = start(modes | 1 << 48, c0, c1);
        let mut list = Vec::new();
        load_three_greys(&mut list, &mut mem);
        let e = Shape {
            left_major: true,
            yh: 4 << 2,
            ym: 4 << 2,
            yl: 12 << 2,
            xh: 4 * ONE,
            dxhdy: ONE,
            xm: 4 * ONE,
            dxmdy: 0,
            xl: 12 * ONE,
            dxldy: 0,
        };
        list.extend(triangle(0x0A, 0, 2, &e));
        list.extend(attr_words([
            [0, step << 16, step << 16, 0],
            [0; 4],
            [0; 4],
            [0; 4],
        ]));
        run(&mut rdp, &mut mem, &list);
        assert!(rdp.unimplemented.is_empty(), "{:?}", rdp.unimplemented);
        pixel(&mem, 8, 6) >> 24
    };
    let lod = |modes: u64, step: i32, c0: [u64; 8]| lod_in(modes, step, c0, PASS);
    let two = modes | TWO_CYCLE;
    let fraction = [6, 8, 13, 7, 7, 7, 7, 7];
    // Half a texel a pixel: magnified. The first tile, fraction 0.
    assert_eq!(lod(two, 16, TEX0), 0x20);
    assert_eq!(lod(two, 16, fraction), 0);
    // Two texels a pixel: level 1 exactly.
    assert_eq!(lod(two, 64, TEX0), 0x60);
    assert_eq!(lod(two, 64, fraction), 0);
    // Three: level 1 and a half, and TEX1 is level 2.
    assert_eq!(lod(two, 96, TEX0), 0x60);
    assert_eq!(lod(two, 96, fraction), 0x80);
    assert_eq!(lod(two, 96, [8, 8, 16, 2, 7, 7, 7, 7]), 0xA0);
    // Eight: beyond the highest level, which both textures then are.
    assert_eq!(lod(two, 256, TEX0), 0xA0);
    assert_eq!(lod(two, 256, [8, 8, 16, 2, 7, 7, 7, 7]), 0xA0);
    assert_eq!(lod(two, 256, fraction), 0xFF);
    // In 1-cycle mode the level does not move the tile: two texels a
    // pixel is still the first tile.
    assert_eq!(lod_in(modes, 64, ZERO, TEX0), 0x20);
}

#[test]
fn the_blender_passes_meet_libdragon_s_assertions() {
    // `test_rdpq_fog`: shade of (255, 0, 255) with alpha a half, fog
    // (0, 255, 0), blend colour (0, 0, 255). libdragon sends 2-cycle
    // mode with force_blend; the first pass is the fog — (IN, SHADE
    // alpha, FOG, 1 − A) — and the second the blender the test asked
    // for, (IN, IN alpha, BLEND, 1 − A); and it replaces the combiner by
    // one whose alpha is one `[libdragon: rsp_rdpq.inc]`. `alpha` is the
    // combiner's alpha here, through the primitive colour.
    let fog = |alpha: u64| {
        let blender = 2 << 26 | 3 << 22 | 2 << 20;
        let (mut rdp, mut mem) = start(
            NO_DITHER | FULL_CVG | TWO_CYCLE | 1 << 14 | blender,
            // Colour SHADE, alpha PRIMITIVE.
            [8, 8, 16, 4, 7, 7, 7, 3],
            PASS,
        );
        let e = Shape {
            left_major: true,
            yh: 0,
            ym: 16 << 2,
            yl: 16 << 2,
            xh: 0,
            dxhdy: 0,
            xm: 16 * ONE,
            dxmdy: 0,
            xl: 16 * ONE,
            dxldy: 0,
        };
        let mut list = vec![
            op(0x38) | 0x00FF_00FF,
            op(0x39) | 0x0000_FFFF,
            op(0x3A) | alpha,
        ];
        list.extend(triangle(0x0C, 0, 0, &e));
        list.extend(attr_words([
            [255 * ONE, 0, 0, 0],
            [0; 4],
            [255 * ONE, 0, 0, 0],
            [127 * ONE + ONE / 2, 0, 0, 0],
        ]));
        run(&mut rdp, &mut mem, &list);
        assert!(rdp.unimplemented.is_empty(), "{:?}", rdp.unimplemented);
        pixel(&mem, 5, 5)
    };
    // What the test asserts: the fog's 15 and 17 thirty-seconds, and a
    // second pass that changes nothing — not 0x73 and 0x7B.
    assert_eq!(fog(0xFF), 0x7787_77E0);
    // The rule that makes it so is about an alpha of 255 exactly: one
    // less, and the second pass takes thirty-one thirty-seconds of the
    // first and one of the blend colour.
    assert_eq!(fog(0xFE), 0x7382_7BE0);

    // `test_rdpq_blender`, its two-pass case, on a 16-bit image: a
    // texel of 0xAAAA, blend colour 0x30 and fog alpha 0xFF. The first
    // pass, (IN, 0, BLEND, 1 − A), makes the blend colour; the second,
    // (first, FOG alpha, BLEND, 1), nearly doubles it. libdragon asserts
    // the 16-bit pixel of (0x5F, 0x5F, 0x5F) with its last bit set.
    let blender = 3 << 26 | 2 << 22 | 1 << 24 | 2 << 20 | 2 << 16;
    let (mut rdp, mut mem) = start_sized(
        2,
        NO_DITHER | FULL_CVG | BI_LERP | TWO_CYCLE | 1 << 14 | blender,
        TEX0,
        PASS,
    );
    mem.ram[TEX as usize..TEX as usize + 128].fill(0xAA);
    let mut list = vec![
        op(0x39) | 0x3030_30FF,
        op(0x38) | 0xEEEE_EEFF,
        op(0x3D) | 2 << 51 | 7 << 32 | u64::from(TEX),
        set_tile(7, 0, 2, 0, 0, 0),
        extent(0x33, 7, 0, 0, 63, 0x400),
        set_tile(0, 0, 2, 2, 0, 0),
        extent(0x32, 0, 0, 0, 7 << 2, 7 << 2),
    ];
    list.extend(tex_rect(0, 4, 4, 12, 12, [0, 0, 1 << 10, 1 << 10]));
    run(&mut rdp, &mut mem, &list);
    assert!(rdp.unimplemented.is_empty(), "{:?}", rdp.unimplemented);
    let want = 11 << 11 | 11 << 6 | 11 << 1 | 1;
    assert_eq!(mem.word16(FB + 2 * (W * 5 + 5)), want);
    assert_eq!(mem.word16(FB + 2 * (W * 3 + 5)), 0, "outside the rectangle");
}

#[test]
fn an_edge_without_force_blend_divides() {
    // Anti-aliasing, image read, coverage clamped; the blender is
    // (IN, IN alpha, MEMORY, memory coverage) and the alpha the blender
    // sees is the pixel's coverage (alpha_cvg_select). A rectangle from
    // 2.5 to 6.0 over memory of `under` with coverage `below`: pixel 2
    // is half covered, coverage 4 of 8.
    let edge = |colour: u32, under: u32, below: u32| {
        let (mut rdp, mut mem) = start(
            NO_DITHER | 1 << 3 | 1 << 6 | 1 << 13 | 1 << 22 | 1 << 18,
            ZERO,
            PRIM,
        );
        for x in 0..8 {
            let at = (FB + 4 * (W + x)) as usize;
            mem.ram[at..at + 4].copy_from_slice(&(under << 8 | below << 5).to_be_bytes());
        }
        run(
            &mut rdp,
            &mut mem,
            &[
                op(0x3A) | u64::from(colour << 8 | 0xFF),
                op(0x36) | 24 << 44 | 8 << 32 | 10 << 12 | 4,
            ],
        );
        assert!(rdp.unimplemented.is_empty(), "{:?}", rdp.unimplemented);
        (pixel(&mem, 2, 1), pixel(&mem, 3, 1))
    };
    // A is the coverage's 4 of 8 as five bits, 16; B is memory's 3, as
    // 12 — but no depth is compared, so memory's dz is 15 and the
    // rectangle's 0, and B is moved right by fifteen to its low two bits
    // alone, 3; M counts one more: (P · 16 + M · 4) / 20. (This was
    // (P · 16 + M · 16) / 32, 0x606020, with M counting four more and
    // nothing moved; both rules are angrylion-rdp-plus's, docs/n64.md
    // section 10.)
    let (half, whole) = edge(0x40_8000, 0x80_4040, 3);
    assert_eq!(half >> 8, 0x4C_730C);
    // The coverages add: 4 and 3 are 7.
    assert_eq!(half & 0xFF, 7 << 5);
    // The pixel beside it is wholly covered: it overflows, and does not
    // blend.
    assert_eq!(whole, 0x40_8000 << 8 | 7 << 5);
    // The same colour above and below stays that colour.
    assert_eq!(edge(0x12_3456, 0x12_3456, 1).0 >> 8, 0x12_3456);

    // color_on_cvg: the edge pixel, which does not overflow, writes the
    // blender's M input — memory — and only its coverage changes; the
    // whole pixel beside it is written as before.
    let (mut rdp, mut mem) = start(
        NO_DITHER | 1 << 3 | 1 << 6 | 1 << 7 | 1 << 13 | 1 << 22 | 1 << 18,
        ZERO,
        PRIM,
    );
    for x in 0..8 {
        let at = (FB + 4 * (W + x)) as usize;
        mem.ram[at..at + 4].copy_from_slice(&0x8040_4060u32.to_be_bytes());
    }
    run(
        &mut rdp,
        &mut mem,
        &[
            op(0x3A) | 0x4080_00FF,
            op(0x36) | 24 << 44 | 8 << 32 | 10 << 12 | 4,
        ],
    );
    assert_eq!(pixel(&mem, 2, 1), 0x8040_40E0);
    assert_eq!(pixel(&mem, 3, 1), 0x4080_00E0);

    // Forced, with memory's coverage as B: an alpha of 0x88 is 17 of 32,
    // which loses its low two bits, 16; a coverage of 3 is 12, moved right
    // by fifteen — no depth compared, memory's dz 15 and the rectangle's
    // 0 — to nothing, which gains its low two bits and one more: 4. (This
    // was sixteen of each, 0x606060, with nothing moved, which is still
    // the rule where the two dz are equal; docs/n64.md section 10.)
    let (mut rdp, mut mem) = start(
        NO_DITHER | FULL_CVG | 1 << 6 | 1 << 14 | 1 << 22 | 1 << 18,
        ZERO,
        PRIM,
    );
    mem.ram[FB as usize..FB as usize + 4].copy_from_slice(&0x8080_8060u32.to_be_bytes());
    run(
        &mut rdp,
        &mut mem,
        &[op(0x3A) | 0x4040_4088, fill_rect(0, 0, 1, 1)],
    );
    assert_eq!(pixel(&mem, 0, 0), 0x3030_30E0);
    assert!(rdp.unimplemented.is_empty(), "{:?}", rdp.unimplemented);
}

#[test]
fn coverage_times_alpha_and_alpha_from_coverage() {
    // A full pixel with a combiner alpha of a half, cvg_x_alpha: the
    // coverage becomes 4 of 8, and clamp mode without blending writes it
    // less one.
    let (mut rdp, mut mem) = start(NO_DITHER | 1 << 12, ZERO, PRIM);
    run(
        &mut rdp,
        &mut mem,
        &[op(0x3A) | 0x1020_3080, fill_rect(0, 0, 4, 4)],
    );
    assert_eq!(pixel(&mem, 1, 1), 0x1020_3060);
    // An alpha of 255 counts as a whole: coverage stays 8.
    let (mut rdp, mut mem) = start(NO_DITHER | 1 << 12, ZERO, PRIM);
    run(
        &mut rdp,
        &mut mem,
        &[op(0x3A) | 0x1020_30FF, fill_rect(0, 0, 4, 4)],
    );
    assert_eq!(pixel(&mem, 1, 1), 0x1020_30E0);
    // With alpha_cvg_select as well the product is the blender's alpha:
    // forced, (IN, IN alpha, BLEND, 1 − A) takes 16 and 16 of 32.
    let (mut rdp, mut mem) = start(
        NO_DITHER | FULL_CVG | 1 << 12 | 1 << 13 | 1 << 14 | 2 << 22,
        ZERO,
        PRIM,
    );
    run(
        &mut rdp,
        &mut mem,
        &[
            op(0x39) | 0x8080_8000,
            op(0x3A) | 0x4040_4080,
            fill_rect(0, 0, 4, 4),
        ],
    );
    assert_eq!(pixel(&mem, 1, 1), 0x6060_60E0);
    assert!(rdp.unimplemented.is_empty(), "{:?}", rdp.unimplemented);
    // Alpha compare sees the alpha after the fixup: with
    // alpha_cvg_select a whole pixel's is 255 whatever the combiner
    // made, and passes a threshold of 0x80 that the combiner's 0x10
    // would not.
    let compare = |modes: u64| {
        let (mut rdp, mut mem) = start(NO_DITHER | FULL_CVG | 1 | modes, ZERO, PRIM);
        run(
            &mut rdp,
            &mut mem,
            &[
                op(0x39) | 0x80,
                op(0x3A) | 0x4040_4010,
                fill_rect(0, 0, 4, 4),
            ],
        );
        pixel(&mem, 1, 1)
    };
    assert_eq!(compare(0), 0);
    assert_eq!(compare(1 << 13), 0x4040_40E0);
}

#[test]
fn depth_is_compressed_compared_and_written() {
    // The format: every word decodes to a depth that encodes to it, and
    // a larger word is a farther depth.
    let mut last = None;
    for word in (0..=0xFFFCu16).step_by(4) {
        let z = Rdp::z_decode(word);
        assert_eq!(Rdp::z_encode(z), word, "word {word:#06x}");
        assert!(last.is_none_or(|l| l < z), "word {word:#06x} is in order");
        last = Some(z);
    }
    assert_eq!(Rdp::z_decode(0), 0);
    assert_eq!(Rdp::z_decode(0xFFFC), 0x3_FFFF);
    // The nearer half keeps eleven bits of seventeen, the farthest 2048
    // values all of theirs.
    assert_eq!(Rdp::z_encode(0x1_FFFF), 0x1FFC);
    assert_eq!(Rdp::z_encode(0x2_0000), 0x2000);
    assert_eq!(Rdp::z_decode(Rdp::z_encode(0x1_2345)), 0x1_2340);
    assert_eq!(Rdp::z_decode(Rdp::z_encode(0x3_F801)), 0x3_F801);

    // Rectangles at primitive depth over a Z-buffer of the farthest
    // depth: (mode, depth, dz) each drawing a new colour, and what the
    // pixel and the Z word are after.
    let z_at = |mem: &Mem| mem.word16(ZB + 2 * (W + 1));
    let scene = |steps: &[(u64, u64, u64, bool)]| {
        let (mut rdp, mut mem) = start(NO_DITHER | FULL_CVG, ZERO, PRIM);
        for i in 0..W * 4 {
            let at = (ZB + 2 * i) as usize;
            mem.ram[at..at + 2].copy_from_slice(&0xFFFCu16.to_be_bytes());
        }
        let mut out = Vec::new();
        for (n, &(mode, z, dz, update)) in steps.iter().enumerate() {
            let modes =
                NO_DITHER | FULL_CVG | 1 << 4 | 1 << 2 | mode << 10 | u64::from(update) << 5;
            run(
                &mut rdp,
                &mut mem,
                &[
                    other_modes(modes),
                    op(0x2E) | z << 16 | dz,
                    op(0x3A) | (n as u64 + 1) << 24 | 0xFF,
                    fill_rect(0, 0, 4, 4),
                ],
            );
            out.push((pixel(&mem, 1, 1) >> 24, z_at(&mem)));
        }
        assert!(rdp.unimplemented.is_empty(), "{:?}", rdp.unimplemented);
        out
    };
    // Opaque: the first is in front of the farthest depth and is
    // written, 0x1000 << 3 being 0x200 of mantissa; a farther one loses;
    // a nearer one wins.
    assert_eq!(
        scene(&[
            (0, 0x1000, 1, true),
            (0, 0x2000, 1, true),
            (0, 0x0800, 1, true)
        ]),
        [(1, 0x0800), (1, 0x0800), (3, 0x0400)]
    );
    // Without z_update the pixel is drawn and the depth is not.
    assert_eq!(scene(&[(0, 0x1000, 1, false)]), [(1, 0xFFFC)]);
    // A decal is drawn on what is at its own depth to within dz, and
    // not on the empty buffer. 0x1000 is stored where the format is
    // coarse, so memory's dz is widened to at least twice its step, 0x80
    // of depth (docs/n64.md section 10): 0x80 away is drawn — this said
    // it was not, before the widening — and 0x100 away is not; with a
    // dz of 0x20, which is 0x100 of depth, it is.
    assert_eq!(
        scene(&[
            (3, 0x1000, 1, true),
            (0, 0x1000, 1, true),
            (3, 0x1000, 1, false),
            (3, 0x1010, 1, false),
            (3, 0x1020, 1, false),
            (3, 0x1020, 0x20, false),
        ]),
        [
            (0, 0xFFFC),
            (2, 0x0800),
            (3, 0x0800),
            (4, 0x0800),
            (4, 0x0800),
            (6, 0x0800)
        ]
    );
    // Transparent: in front only, equal is not.
    assert_eq!(
        scene(&[
            (0, 0x1000, 1, true),
            (2, 0x1000, 1, true),
            (2, 0x0FFF, 1, true)
        ]),
        [(1, 0x0800), (1, 0x0800), (3, 0x07FC)]
    );

    // A triangle's own depth: 0x8000 at its corner, climbing 3 a pixel
    // in the upper half — 24 of depth — and nothing a line. dz is 3,
    // which rounds up to 4: exponent 2, in the ninth bits.
    let (mut rdp, mut mem) = start(NO_DITHER | FULL_CVG | 1 << 5, ZERO, PRIM);
    let e = Shape {
        left_major: true,
        yh: 0,
        ym: 8 << 2,
        yl: 8 << 2,
        xh: 0,
        dxhdy: 0,
        xm: 8 * ONE,
        dxmdy: 0,
        xl: 8 * ONE,
        dxldy: 0,
    };
    let mut list = triangle(0x09, 0, 0, &e);
    list.extend(z_words([0x1000 << 16, 3 << 16, 0, 0]));
    run(&mut rdp, &mut mem, &list);
    assert!(rdp.unimplemented.is_empty(), "{:?}", rdp.unimplemented);
    let at = |x: u32| ZB + 2 * (W * 2 + x);
    // Pixel 0 is 0x8000 and pixel 4 is 0x8000 + 4 · 24 = 0x8060, whose
    // mantissa is 0x201.
    assert_eq!(mem.word16(at(0)), 0x0800);
    assert_eq!(mem.word16(at(4)), 0x0804);
    assert_eq!((rdp.ninth(at(4)), rdp.ninth(at(4) + 1)), (true, false));

    // The farthest depth there is, over a buffer cleared to it: not in
    // front of it, and drawn all the same.
    let (mut rdp, mut mem) = start(NO_DITHER | FULL_CVG | 1 << 4, ZERO, PRIM);
    for i in 0..W * 8 {
        let at = (ZB + 2 * i) as usize;
        mem.ram[at..at + 2].copy_from_slice(&0xFFFCu16.to_be_bytes());
    }
    let mut list = vec![op(0x3A) | 0x1122_33FF];
    list.extend(triangle(0x09, 0, 0, &e));
    list.extend(z_words([0x7FFF_FFFF, 0, 0, 0]));
    run(&mut rdp, &mut mem, &list);
    assert_eq!(pixel(&mem, 2, 2), 0x1122_33E0);

    // An anti-aliased edge over a surface: a rectangle from 2.5, whose
    // pixel 2 is half covered over memory of coverage 3 and pixel 3
    // whole. `z` is its depth; the surface is at 0x1000, dz 1.
    let edge = |z: u64| {
        let aa = NO_DITHER | 1 << 3 | 1 << 6 | 1 << 13 | 1 << 22 | 1 << 18;
        let (mut rdp, mut mem) = start(aa | 1 << 4 | 1 << 2, ZERO, PRIM);
        for x in 0..8 {
            let at = (FB + 4 * (W + x)) as usize;
            mem.ram[at..at + 4].copy_from_slice(&0x8040_4060u32.to_be_bytes());
            let at = (ZB + 2 * (W + x)) as usize;
            mem.ram[at..at + 2].copy_from_slice(&0x0800u16.to_be_bytes());
        }
        run(
            &mut rdp,
            &mut mem,
            &[
                op(0x2E) | z << 16 | 1,
                op(0x3A) | 0x4080_00FF,
                op(0x36) | 24 << 44 | 8 << 32 | 10 << 12 | 4,
            ],
        );
        assert!(rdp.unimplemented.is_empty(), "{:?}", rdp.unimplemented);
        (pixel(&mem, 2, 1), pixel(&mem, 3, 1))
    };
    // One unit behind the surface, which is within dz: the whole pixel
    // is not in front and loses; the edge pixel is "nearer" and is
    // blended in, as an edge.
    assert_eq!(edge(0x1001), (0x6060_20E0, 0x8040_4060));
    // Well in front: both are drawn, and the edge pixel is not blended —
    // it is not an edge of the surface behind it, being in front of it
    // by more than dz.
    assert_eq!(edge(0x0800), (0x4080_0060, 0x4080_00E0));
}

#[test]
fn dither_raises_a_channel_past_the_matrix() {
    // The wiki's two matrices, by row.
    let magic = [[0, 6, 1, 7], [4, 2, 5, 3], [3, 5, 2, 4], [7, 1, 6, 0]];
    let bayer = [[0, 4, 1, 5], [4, 0, 5, 1], [3, 7, 2, 6], [7, 3, 6, 2]];
    for (which, matrix) in [(0u64, magic), (1, bayer)] {
        let (mut rdp, mut mem) = start(which << 38 | 3 << 36 | FULL_CVG, ZERO, PRIM);
        // Red's low bits are 4, green's 0, blue is past 247.
        run(
            &mut rdp,
            &mut mem,
            &[op(0x3A) | 0x8440_FBFF, fill_rect(0, 0, 4, 4)],
        );
        assert!(rdp.unimplemented.is_empty(), "{:?}", rdp.unimplemented);
        for y in 0..4 {
            for x in 0..4 {
                let up = 4 > matrix[y][x];
                let red: u32 = if up { 0x88 } else { 0x84 };
                let blue: u32 = if 3 > matrix[y][x] { 0xFF } else { 0xFB };
                assert_eq!(
                    pixel(&mem, x as u32, y as u32),
                    red << 24 | 0x40 << 16 | blue << 8 | 0xE0,
                    "matrix {which} at ({x}, {y})"
                );
            }
        }
    }
}
