//! Command lists for the RDP and what the executor's RDP (`rdp.rs`) makes
//! of them: the corpus `ip/video/n64_rdp` is held to.
//!
//! A case is a list in RDRAM, a sequence of reads and writes of the DP
//! registers, and what must be true afterwards — every register read,
//! the interrupt, and every sixteen-bit word of a window round the image
//! with its two ninth bits. The lists are generated: a fixed seed, so the
//! file is the same every time, and only what the RTL builds — fill mode
//! on 8-, 16- and 32-bit images, copy mode on a 16-bit one, 1-cycle mode
//! on 16- and 32-bit ones, flat, shaded or textured at level 0, with
//! image read, the blender, depth and dither or without — with every
//! other command present and to be skipped at its right length.
//!
//! **Nothing in a case may be something the model itself does not have**:
//! [`run_on_executor`] fails when [`Rdp::unimplemented`] names anything,
//! so that the RTL is never held to a pixel the model drew while saying
//! it could not. The generator therefore keeps to combiner inputs that
//! exist, and gives SHADE only to triangles that carry it.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use super::rdp::{Host, Rdp, command_words};

/// Where a case's list is, in bytes.
pub const LIST: u32 = 0x2000;
/// Where its image is.
pub const IMAGE: u32 = 0x4000;
/// Where a case that loads textures has 4 KiB of something to load.
pub const TEXTURE: u32 = 0x1000;
/// The window compared afterwards, as sixteen-bit word addresses: the
/// image and a margin either side, where nothing may be written.
pub const WINDOW: (u32, u32) = (0x3F00 / 2, 0x5000 / 2);

/// One access of a DP register.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Access {
    /// A write, or a read whose `value` is what must come back.
    pub write: bool,
    /// Register 0 to 7.
    pub reg: u32,
    /// The value written or expected.
    pub value: u32,
}

/// A case and its expected end.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Case {
    /// Its name.
    pub name: String,
    /// The list, 64-bit words from [`LIST`].
    pub list: Vec<u64>,
    /// The accesses, in order; each is made when the RDP is idle.
    pub accesses: Vec<Access>,
    /// The seed of the bytes at [`TEXTURE`] before the list runs, if the
    /// case has any there: [`texture_bytes`] of it.
    pub texture: Option<u64>,
    /// Whether the DP interrupt is raised at the end.
    pub irq: bool,
    /// The window's words that are not zero, by word address: sixteen
    /// bits, and above them the upper byte's ninth bit and the lower's.
    pub out: BTreeMap<u32, u32>,
}

/// The 4 KiB a case with this seed has at [`TEXTURE`].
pub fn texture_bytes(seed: u64) -> Vec<u8> {
    let mut rng = Rng(seed | 1);
    (0..0x1000).map(|_| (rng.next() >> 24) as u8).collect()
}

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

/// Runs a case's list and accesses on the executor and fills in what it
/// expects: the value of every read, the interrupt, the window.
pub fn run_on_executor(case: &mut Case) {
    let lacks = try_on_executor(case);
    assert!(
        lacks.is_empty(),
        "{}: the model drew what it says it does not have: {lacks:?}",
        case.name
    );
}

/// [`run_on_executor`], but what the model says it does not have is
/// returned and not a failure, and nothing is filled in when it says
/// anything.
fn try_on_executor(case: &mut Case) -> Vec<&'static str> {
    let mut mem = Mem(vec![0; 0x1_0000]);
    for (i, w) in case.list.iter().enumerate() {
        let at = LIST as usize + 8 * i;
        mem.0[at..at + 8].copy_from_slice(&w.to_be_bytes());
    }
    let texture = case.texture.map(texture_bytes);
    if let Some(bytes) = &texture {
        mem.0[TEXTURE as usize..TEXTURE as usize + bytes.len()].copy_from_slice(bytes);
    }
    let mut rdp = Rdp::new();
    case.irq = false;
    for a in &mut case.accesses {
        if a.write {
            case.irq |= rdp.write(a.reg, a.value, &mut mem);
        } else {
            a.value = rdp.read(a.reg);
        }
    }
    if !rdp.unimplemented.is_empty() {
        return rdp.unimplemented;
    }
    assert!(
        LIST + 8 * case.list.len() as u32 <= 2 * WINDOW.0,
        "{}: the list runs into the window",
        case.name
    );
    case.out.clear();
    for w in WINDOW.0..WINDOW.1 {
        let word = u32::from(mem.0[2 * w as usize]) << 8 | u32::from(mem.0[2 * w as usize + 1]);
        let ninth = u32::from(rdp.ninth(2 * w)) << 1 | u32::from(rdp.ninth(2 * w + 1));
        if word != 0 || ninth != 0 {
            case.out.insert(w, ninth << 16 | word);
        }
    }
    for (i, b) in mem.0.iter().enumerate() {
        let w = i as u32 / 2;
        let in_list = (LIST..LIST + 8 * case.list.len() as u32).contains(&(i as u32));
        let as_loaded = texture
            .as_ref()
            .and_then(|t| t.get(i.wrapping_sub(TEXTURE as usize)))
            == Some(b);
        assert!(
            *b == 0 || in_list || as_loaded || (WINDOW.0..WINDOW.1).contains(&w),
            "{}: the executor wrote byte {i:#x}, outside the window",
            case.name
        );
    }
    Vec::new()
}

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
}

fn op(n: u64) -> u64 {
    n << 56
}

/// SET_OTHER_MODES for a cycle type, with the bits the RTL reads drawn
/// at random and those it does not build left clear. Alpha compare is
/// set for one list in `compare` of a hundred.
fn other_modes(rng: &mut Rng, cycle: u64, compare: u64) -> u64 {
    let mut m = cycle << 52 | 3 << 38 | 3 << 36;
    // The blender's first input: memory, which reads as black here, less
    // often than the three that draw something.
    m |= [0, 0, 0, 2, 2, 3, 3, 1][rng.below(8) as usize] << 30;
    m |= rng.below(4) << 8; // coverage destination
    m |= rng.below(2) << 3; // anti-aliasing
    if rng.chance(compare) {
        m |= 1; // alpha compare against the blend colour
    }
    op(0x2F) | m
}

/// SET_COMBINE_MODE, and whether it reads SHADE: selects among the
/// inputs the RTL has, the ones that read as nothing among them. Never
/// TEX0, TEX1, noise or LOD_FRACTION, which the model would have to
/// report, and SHADE only when `shade` allows it.
fn combine(rng: &mut Rng, shade: bool) -> (u64, bool) {
    let pick = |rng: &mut Rng, from: &[u64], more: &[u64]| {
        let n = from.len() + if shade { more.len() } else { 0 };
        let i = rng.below(n as u64) as usize;
        if i < from.len() {
            from[i]
        } else {
            more[i - from.len()]
        }
    };
    let a = pick(rng, &[0, 3, 5, 6, 8, 15], &[4, 4, 4]);
    let b = pick(rng, &[0, 3, 5, 6, 7, 8, 12], &[4, 4, 4]);
    let c = pick(
        rng,
        &[0, 3, 5, 6, 7, 10, 12, 14, 15, 16, 31],
        &[4, 4, 4, 11, 11],
    );
    let d = pick(rng, &[0, 3, 5, 6, 7], &[4, 4]);
    let (aa, ab, ad) = (
        pick(rng, &[0, 3, 5, 6, 7], &[4, 4]),
        pick(rng, &[0, 3, 5, 6, 7], &[4, 4]),
        pick(rng, &[0, 3, 5, 6, 7], &[4, 4]),
    );
    let ac = pick(rng, &[3, 5, 6, 7], &[4, 4]);
    let reads = [a, b, c, d, aa, ab, ac, ad].contains(&4) || c == 11;
    // The second cycle's fields, which 1-cycle mode uses; the first's at random.
    let first = rng.next() & 0x00FF_FE00_F003_FE00;
    (
        op(0x3C)
            | first
            | a << 37
            | c << 32
            | b << 24
            | aa << 21
            | ac << 18
            | d << 6
            | ab << 3
            | ad,
        reads,
    )
}

fn scissor(rng: &mut Rng, width: u64, height: u64) -> u64 {
    let (w4, h4) = (width << 2, height << 2);
    let (l, t, r, b) = if rng.chance(65) {
        (0, 0, w4, h4)
    } else {
        let l = rng.below(w4 / 2);
        let t = rng.below(h4 / 2);
        (l, t, l + rng.below(w4 - l + 1), t + rng.below(h4 - t + 1))
    };
    let field = if rng.chance(15) { 2 | rng.below(2) } else { 0 };
    op(0x2D) | l << 44 | t << 32 | field << 24 | r << 12 | b
}

/// FILL_RECTANGLE, anywhere, with something in the bits where a texture
/// rectangle has its tile: this one's tile is 0 whatever they are.
fn rectangle_at(rng: &mut Rng, width: u64, height: u64) -> u64 {
    let x0 = rng.below((width + 2) << 2);
    let y0 = rng.below((height + 2) << 2);
    let x1 = (x0 + rng.below(width << 2)).min(0xFFF);
    let y1 = (y0 + rng.below(height << 2)).min(0xFFF);
    op(0x36) | x1 << 44 | y1 << 32 | rng.below(8) << 24 | x0 << 12 | y0
}

fn rectangle(rng: &mut Rng, width: u64, height: u64) -> Vec<u64> {
    let x0 = rng.below((width + 2) << 2);
    let y0 = rng.below((height + 2) << 2);
    let x1 = (x0 + rng.below(width << 2)).min(0xFFF);
    let y1 = (y0 + rng.below(height << 2)).min(0xFFF);
    let coords = x1 << 44 | y1 << 32 | x0 << 12 | y0;
    match rng.below(3) {
        0 => vec![
            op(0x24 + rng.below(2)) | rng.below(8) << 24 | coords,
            rng.next(),
        ],
        _ => vec![op(0x36) | coords],
    }
}

/// Eight words of shade coefficients for a picture that varies: each
/// channel starts in or a little outside its range and changes by up to
/// eight a pixel, a line and down the edge, all with fractions.
fn shade_words(rng: &mut Rng) -> [u64; 8] {
    let mut words = [0u64; 8];
    for lane in 0..4 {
        let start = rng.below(320 << 16) as i64 - (32 << 16);
        let mut put = |value: i64, int: usize, frac: usize| {
            let v = value as u64;
            words[int] |= (v >> 16 & 0xFFFF) << (48 - 16 * lane);
            words[frac] |= (v & 0xFFFF) << (48 - 16 * lane);
        };
        put(start, 0, 2);
        for (int, frac) in [(1, 3), (4, 6), (5, 7)] {
            put(rng.below(16 << 16) as i64 - (8 << 16), int, frac);
        }
    }
    words
}

/// A triangle command: mostly a real triangle's coefficients, sometimes
/// arbitrary ones, with any of the three attribute blocks after it —
/// and always shade's when `shaded`, which is then as often a picture
/// that varies as it is any 512 bits.
fn triangle(rng: &mut Rng, width: u64, height: u64, shaded: bool) -> Vec<u64> {
    let attrs = if rng.chance(30) { rng.below(8) } else { 0 } | if shaded { 4 } else { 0 };
    let mut words = edges(rng, width, height, attrs);
    if shaded && rng.chance(50) {
        words.extend(shade_words(rng));
    }
    while words.len() < command_words(words[0]) {
        words.push(rng.next());
    }
    words
}

/// A triangle command's first four words: mostly a real triangle's
/// edges, sometimes arbitrary ones.
fn edges(rng: &mut Rng, width: u64, height: u64, attrs: u64) -> Vec<u64> {
    let mut words = Vec::new();
    let q = |v: i64| (v as u64) & 0x3FFF;
    let x = |v: i64, d: i64| (v as u64 & 0x0FFF_FFFF) << 32 | (d as u64 & 0x3FFF_FFFF);
    if rng.chance(15) {
        let y = |rng: &mut Rng| rng.below(height << 3) as i64 - (height as i64) * 2;
        let xx = |rng: &mut Rng| (rng.below((width + 8) << 16) as i64) - (4 << 16);
        let d = |rng: &mut Rng| rng.below(8 << 16) as i64 - (4 << 16);
        words.push(
            op(8 + attrs) | rng.below(2) << 55 | q(y(rng)) << 32 | q(y(rng)) << 16 | q(y(rng)),
        );
        for _ in 0..3 {
            let (a, b) = (xx(rng), d(rng));
            words.push(x(a, b));
        }
    } else {
        // Three corners in quarter pixels, sorted by Y; X at sixteen bits.
        let mut v: Vec<(i64, i64)> = (0..3)
            .map(|_| {
                (
                    rng.below((width + 8) << 16) as i64 - (4 << 16),
                    rng.below((height + 4) << 2) as i64 - 8,
                )
            })
            .collect();
        v.sort_by_key(|&(_, y)| y);
        let slope = |a: (i64, i64), b: (i64, i64)| {
            if b.1 == a.1 {
                0
            } else {
                ((b.0 - a.0) * 4 / (b.1 - a.1)).clamp(-(1 << 29), (1 << 29) - 1)
            }
        };
        let (dh, dm, dl) = (slope(v[0], v[2]), slope(v[0], v[1]), slope(v[1], v[2]));
        // Both upper edges are given where the top scanline begins.
        let back = v[0].1 & 3;
        let xh = v[0].0 - dh * back / 4;
        let xm = v[0].0 - dm * back / 4;
        let left = xh + dh * (v[1].1 - (v[0].1 & !3)) / 4 < v[1].0;
        words.push(
            op(8 + attrs) | u64::from(left) << 55 | q(v[2].1) << 32 | q(v[1].1) << 16 | q(v[0].1),
        );
        words.push(x(v[1].0, dl));
        words.push(x(xh, dh));
        words.push(x(xm, dm));
    }
    words
}

/// One generated case: an image of `size` (1, 2 or 3 for 8, 16 and 32
/// bits) drawn to in fill mode or 1-cycle mode, in the latter with SHADE
/// in the combiner or without. While the combiner reads SHADE every
/// primitive is a shaded triangle: on anything else the part reads what
/// the last one left, and the model reports that and gives zero.
fn generated(name: String, seed: u64, fill: bool, size: u64, shade: bool, prims: u64) -> Case {
    let mut rng = Rng(seed | 1);
    for _ in 0..8 {
        rng.next();
    }
    // Any width: an odd one puts a row's first byte anywhere in a word.
    let width = 8 + rng.below(25);
    let height = 16;
    let cycle = if fill { 3 } else { 0 };
    let compare = if shade { 30 } else { 10 };
    let (first, mut reads) = combine(&mut rng, shade);
    let mut list = vec![
        op(0x3F) | size << 51 | (width - 1) << 32 | u64::from(IMAGE),
        scissor(&mut rng, width, height),
        other_modes(&mut rng, cycle, compare),
        first,
        op(0x37) | rng.next() >> 32,
        op(0x38) | rng.next() >> 32,
        op(0x39) | rng.next() >> 32,
        op(0x3A) | rng.next() >> 24,
        op(0x3B) | rng.next() >> 32,
        op(0x2A) | rng.next() >> 8,
        op(0x2B) | rng.next() >> 8,
        op(0x2C) | rng.next() >> 8,
    ];
    for _ in 0..prims {
        match rng.below(20) {
            0..=6 if !reads => list.extend(rectangle(&mut rng, width, height)),
            0..=13 => list.extend(triangle(&mut rng, width, height, reads)),
            14 => list.push(scissor(&mut rng, width, height)),
            15 => list.push(other_modes(&mut rng, cycle, compare)),
            16 => {
                let (word, r) = combine(&mut rng, shade);
                list.push(word);
                reads = r;
            }
            17 => {
                // A colour, or the conversion and key constants.
                let which = [0x37, 0x38, 0x39, 0x3A, 0x3B, 0x2A, 0x2B, 0x2C][rng.below(8) as usize];
                let bits = if which == 0x3A { 24 } else { 32 };
                list.push(op(which) | rng.next() >> bits);
            }
            // The commands this stage does not use, to be taken at their
            // length and otherwise left alone; and the ones that do
            // nothing at all.
            18 => {
                let which = [0x26, 0x27, 0x28, 0x2E, 0x32, 0x35, 0x3D, 0x3E][rng.below(8) as usize];
                list.push(op(which) | rng.next() >> 8);
            }
            _ => {
                let which = [0x00, 0x07, 0x10, 0x1F, 0x23, 0x31][rng.below(6) as usize];
                list.push(op(which) | rng.next() >> 8);
            }
        }
        if rng.chance(4) {
            list.push(op(0x29));
        }
    }
    handed_over(name, list, &mut rng, None)
}

/// A generated list as a case: a SYNC_FULL at its end, handed over in one
/// piece or with END moved along it, every register read afterwards.
fn handed_over(name: String, list: Vec<u64>, rng: &mut Rng, texture: Option<u64>) -> Case {
    let mut case = handed_over_unrun(name, list, rng, texture);
    run_on_executor(&mut case);
    case
}

/// [`handed_over`] without the executor's run.
fn handed_over_unrun(
    name: String,
    mut list: Vec<u64>,
    rng: &mut Rng,
    texture: Option<u64>,
) -> Case {
    list.push(op(0x29));
    let end = LIST + 8 * list.len() as u32;
    let mut accesses = vec![Access {
        write: true,
        reg: 0,
        value: LIST,
    }];
    if rng.chance(50) {
        let mut at = LIST;
        while at < end {
            at = (at + 8 * (1 + rng.below(12) as u32)).min(end);
            accesses.push(Access {
                write: true,
                reg: 1,
                value: at,
            });
        }
    } else {
        accesses.push(Access {
            write: true,
            reg: 1,
            value: end,
        });
    }
    for reg in 0..8 {
        accesses.push(Access {
            write: false,
            reg,
            value: 0,
        });
    }
    Case {
        name,
        list,
        accesses,
        texture,
        ..Case::default()
    }
}

fn pick(rng: &mut Rng, from: &[u64]) -> u64 {
    from[rng.below(from.len() as u64) as usize]
}

/// SET_TILE for `tile` with texels of `size`: any format, a short line,
/// an address mostly among the first words of TMEM — where the loads put
/// things — or, for a palette's load tile, in its upper half; masks,
/// mirrors and shifts of every kind, the plain ones most often.
fn set_tile(rng: &mut Rng, tile: u64, size: u64, upper: bool) -> u64 {
    let line = pick(rng, &[0, 1, 1, 2, 2, 3, 4, 8, 9]);
    let tmem = if upper {
        256 + rng.below(256)
    } else if rng.chance(75) {
        rng.below(48)
    } else {
        rng.below(512)
    };
    let axis = |rng: &mut Rng| {
        let shift = if rng.chance(70) { 0 } else { rng.below(16) };
        rng.below(4) << 8 | pick(rng, &[0, 0, 2, 3, 4, 5, 6, 10]) << 4 | shift
    };
    let (t, s_axis) = (axis(rng), axis(rng));
    op(0x35)
        | rng.below(5) << 53
        | size << 51
        | line << 41
        | tmem << 32
        | tile << 24
        | rng.below(16) << 20
        | t << 10
        | s_axis
}

/// SET_TEXTURE_IMAGE: any size and width, somewhere in the case's
/// texture, at an odd address as readily as an even one.
fn texture_image(rng: &mut Rng) -> u64 {
    op(0x3D)
        | rng.below(5) << 53
        | rng.below(4) << 51
        | rng.below(64) << 32
        | (u64::from(TEXTURE) + rng.below(0x800))
}

/// LOAD_BLOCK: up to three hundred texels and any DxT, the ones that
/// step a line every few words most often; now and then one that loads
/// nothing, because its end is before its start or it is too long.
fn load_block(rng: &mut Rng, tile: u64) -> u64 {
    let sl = rng.below(8);
    let sh = match rng.below(20) {
        0 => sl.saturating_sub(1 + rng.below(4)),
        1 => sl + 2048 + rng.below(8),
        _ => sl + rng.below(300),
    };
    let dxt = match rng.below(6) {
        0 => rng.below(4096),
        n => [0, 0x800, 0x400, 0x200, 0x155][n as usize - 1],
    };
    op(0x33) | sl << 44 | rng.below(4) << 32 | tile << 24 | sh << 12 | dxt
}

/// LOAD_TILE: a rectangle of up to forty texels by twelve rows, its
/// corners with fractions that are dropped.
fn load_tile(rng: &mut Rng, tile: u64) -> u64 {
    let sl = rng.below(16 << 2);
    let tl = rng.below(8 << 2);
    let sh = if rng.chance(5) {
        sl / 2
    } else {
        sl + rng.below(40 << 2)
    };
    let th = tl + rng.below(12 << 2);
    op(0x34) | sl << 44 | tl << 32 | tile << 24 | sh << 12 | th
}

/// LOAD_TLUT: up to 256 entries.
fn load_tlut(rng: &mut Rng, tile: u64) -> u64 {
    let sl = rng.below(64 << 2);
    let sh = (sl + rng.below(256 << 2)).min(0xFFF);
    op(0x30) | sl << 44 | rng.below(4 << 2) << 32 | tile << 24 | sh << 12 | rng.below(4096)
}

/// A texture rectangle's two words: any corners, S and T a little way
/// into a texture or a little before it, and the steps copy mode is
/// meant for — four texels a step along, one down — most often.
fn texture_rectangle(rng: &mut Rng, width: u64, height: u64, tile: u64) -> Vec<u64> {
    let x0 = rng.below((width + 2) << 2);
    let y0 = rng.below((height + 2) << 2);
    let x1 = (x0 + rng.below(width << 2)).min(0xFFF);
    let y1 = (y0 + rng.below(height << 2)).min(0xFFF);
    let coord = |rng: &mut Rng, texels: u64| {
        let v = rng.below(texels << 5) as i64 - if rng.chance(15) { 16 << 5 } else { 0 };
        v as u64 & 0xFFFF
    };
    let (s, t) = (coord(rng, 64), coord(rng, 32));
    let dsdx = match rng.below(8) {
        0 => rng.next() & 0xFFFF,
        1 => 0x400,
        2 => 0x800,
        _ => 0x1000,
    };
    let dtdy = match rng.below(8) {
        0 => rng.next() & 0xFFFF,
        1 => 0x800,
        _ => 0x400,
    };
    vec![
        op(0x24 + u64::from(rng.chance(25))) | x1 << 44 | y1 << 32 | tile << 24 | x0 << 12 | y0,
        s << 48 | t << 32 | dsdx << 16 | dtdy,
    ]
}

/// One generated case of copy mode on a 16-bit image: tiles set, TMEM
/// loaded by all three loads from a texture image that moves about, and
/// rectangles copied out of it, with and without a palette.
///
/// The model has copy mode from a 16-bit texel — a tile of that size, or
/// a smaller one through a palette — and reports anything else, so a
/// rectangle's tile is always one that fits the mode, set that way just
/// before if none is. No triangles: what one draws in copy mode is not
/// described.
fn copied(name: String, seed: u64, prims: u64) -> Case {
    let mut rng = Rng(seed | 1);
    for _ in 0..8 {
        rng.next();
    }
    let width = 8 + rng.below(25);
    let height = 16;
    let mut tlut = rng.chance(40);
    let modes = |rng: &mut Rng, tlut: bool| {
        op(0x2F)
            | 2 << 52
            | u64::from(tlut) << 47
            | rng.below(2) << 46
            | 3 << 38
            | 3 << 36
            | u64::from(rng.chance(25))
    };
    let fits = |size: u64, tlut: bool| if tlut { size <= 1 } else { size == 2 };
    let mut sizes = [0u64; 8];
    let mut list = vec![
        op(0x3F) | 2 << 51 | (width - 1) << 32 | u64::from(IMAGE),
        op(0x2D) | width << 14 | height << 2,
        modes(&mut rng, tlut),
        op(0x39) | rng.next() >> 32,
    ];
    for tile in 0..8 {
        sizes[tile as usize] = pick(&mut rng, &[0, 1, 2, 2, 2, 3]);
        list.push(set_tile(&mut rng, tile, sizes[tile as usize], false));
    }
    // All of TMEM first, so that a texel is seldom nothing: 2 048
    // sixteen-bit texels from the texture's start through tile 7 at
    // address 0, which is then set again like the others.
    list.push(op(0x3D) | 2 << 51 | 63 << 32 | u64::from(TEXTURE));
    list.push(op(0x35) | 2 << 51 | 7 << 24);
    list.push(op(0x33) | 7 << 24 | 2047 << 12);
    list.push(texture_image(&mut rng));
    list.push(set_tile(&mut rng, 7, sizes[7], false));
    // A plain rectangle across the top two lines, with 5 where a texture
    // rectangle names its tile: it is tile 0's first texel all the same.
    if !fits(sizes[0], tlut) {
        sizes[0] = if tlut { 1 } else { 2 };
        list.push(set_tile(&mut rng, 0, sizes[0], false));
    }
    list.push(op(0x36) | width << 46 | 8 << 32 | 5 << 24);
    for _ in 0..prims {
        let tile = rng.below(8);
        match rng.below(20) {
            0..=7 => {
                // A rectangle, from a tile the mode can copy; FILL_RECTANGLE
                // is one from tile 0 at texel nothing.
                let plain = rng.chance(12);
                let tile = if plain { 0 } else { tile };
                if !fits(sizes[tile as usize], tlut) {
                    sizes[tile as usize] = if tlut { rng.below(2) } else { 2 };
                    list.push(set_tile(&mut rng, tile, sizes[tile as usize], false));
                }
                if plain {
                    list.push(rectangle_at(&mut rng, width, height));
                } else {
                    list.extend(texture_rectangle(&mut rng, width, height, tile));
                }
            }
            8 | 9 => list.push(load_block(&mut rng, tile)),
            10 | 11 => list.push(load_tile(&mut rng, tile)),
            12 | 13 => {
                // A palette, most often through a tile that points at
                // TMEM's upper half, where palettes are read.
                if rng.chance(70) {
                    sizes[tile as usize] = pick(&mut rng, &[0, 1, 2, 3]);
                    list.push(set_tile(&mut rng, tile, sizes[tile as usize], true));
                }
                list.push(load_tlut(&mut rng, tile));
            }
            14 | 15 => {
                sizes[tile as usize] = pick(&mut rng, &[0, 1, 2, 2, 2, 3]);
                list.push(set_tile(&mut rng, tile, sizes[tile as usize], false));
            }
            16 => list.push(op(0x32) | (rng.next() >> 8 & !(7 << 24)) | tile << 24),
            17 => list.push(texture_image(&mut rng)),
            18 => {
                tlut = rng.chance(50);
                list.push(modes(&mut rng, tlut));
            }
            _ => match rng.below(4) {
                0 => list.push(scissor(&mut rng, width, height)),
                1 => list.push(op(0x39) | rng.next() >> 32),
                2 => list.push(op(0x29)),
                _ => {
                    list.push(op(pick(&mut rng, &[0x00, 0x26, 0x27, 0x28, 0x31])) | rng.next() >> 8)
                }
            },
        }
    }
    handed_over(name, list, &mut rng, Some(seed))
}

/// Whether the model has a texel of this format and size: every one
/// through a palette; without, RGBA at 16 and 32 bits, IA at 4, 8 and 16,
/// and at 4 and 8 bits everything else but an 8-bit YUV, as intensity.
fn texel_fits(format: u64, size: u64, tlut: bool) -> bool {
    tlut || match size {
        0 => true,
        1 => format != 1,
        2 => format == 0 || format == 3,
        _ => format == 0,
    }
}

/// SET_TILE for a tile that is sampled: as [`set_tile`], of a format
/// given, its address among the first words of TMEM.
fn sampled_tile(rng: &mut Rng, tile: u64, format: u64, size: u64) -> u64 {
    let line = pick(rng, &[0, 1, 1, 2, 2, 3, 4, 8, 9]);
    let tmem = if rng.chance(85) {
        rng.below(48)
    } else {
        rng.below(512)
    };
    // Clamp and mirror, a mask, a shift.
    let axis = |rng: &mut Rng| {
        let shift = if rng.chance(70) { 0 } else { rng.below(16) };
        rng.below(4) << 8 | pick(rng, &[0, 0, 2, 3, 4, 5, 6, 10]) << 4 | shift
    };
    let (t, s_axis) = (axis(rng), axis(rng));
    op(0x35)
        | format << 53
        | size << 51
        | line << 41
        | tmem << 32
        | tile << 24
        | rng.below(16) << 20
        | t << 10
        | s_axis
}

/// SET_TILE_SIZE: a corner within eight texels of nothing and an extent
/// of up to forty by twenty from it, in quarters of a texel; one in five
/// is any 48 bits, its far corner before its near one as readily as not.
fn tile_size(rng: &mut Rng, tile: u64) -> u64 {
    if rng.chance(20) {
        return op(0x32) | (rng.next() >> 8 & !(7 << 24)) | tile << 24;
    }
    let (sl, tl) = (rng.below(8 << 2), rng.below(8 << 2));
    let (sh, th) = (sl + rng.below(40 << 2), tl + rng.below(20 << 2));
    op(0x32) | sl << 44 | tl << 32 | tile << 24 | sh << 12 | th
}

/// SET_OTHER_MODES for a textured list in 1-cycle mode, and whether it
/// reads texels through the palette: the bits of [`other_modes`], and
/// perspective, the filter, `mid_texel`, the palette and its kind at
/// random. `bi_lerp` is always set — clear, the filter is a YUV
/// converter, which the model does not have — and `tex_lod_en` never,
/// because the RTL draws level 0 whatever it says.
fn texture_modes(rng: &mut Rng) -> (u64, bool) {
    let mut m = 3 << 38 | 3 << 36 | 1 << 43;
    // The blender's first input: the combiner's colour, mostly.
    m |= [0, 0, 0, 0, 0, 2, 3, 1][rng.below(8) as usize] << 30;
    m |= rng.below(4) << 8;
    m |= rng.below(2) << 3;
    if rng.chance(35) {
        m |= 1;
    }
    let tlut = rng.chance(30);
    m |= u64::from(tlut) << 47 | rng.below(2) << 46;
    m |= rng.below(2) << 51;
    m |= u64::from(rng.chance(60)) << 45;
    m |= rng.below(2) << 44;
    (op(0x2F) | m, tlut)
}

/// SET_COMBINE_MODE for a textured list, and whether it reads SHADE:
/// TEX0 and its alpha among the inputs, as often as all the others
/// together, and SHADE among them in one setting of three. Never TEX1,
/// which the model reports on a line's last pixel, nor noise, nor
/// LOD_FRACTION.
fn texture_combine(rng: &mut Rng) -> (u64, bool) {
    let shade = rng.chance(33);
    let pick = |rng: &mut Rng, from: &[u64]| {
        let v = pick(rng, from);
        if shade || (v != 4 && v != 11) { v } else { 1 }
    };
    let a = pick(rng, &[0, 1, 1, 1, 1, 3, 4, 5, 6, 8]);
    let b = pick(rng, &[0, 1, 1, 1, 3, 4, 5, 6, 7, 8]);
    let c = pick(
        rng,
        &[0, 1, 1, 1, 3, 4, 5, 6, 7, 8, 8, 8, 10, 11, 12, 14, 15, 16],
    );
    let d = pick(rng, &[0, 1, 1, 1, 3, 4, 5, 6, 7]);
    let (aa, ab, ad) = (
        pick(rng, &[0, 1, 1, 1, 3, 4, 5, 6, 7]),
        pick(rng, &[0, 1, 1, 1, 3, 4, 5, 6, 7]),
        pick(rng, &[0, 1, 1, 1, 3, 4, 5, 6, 7]),
    );
    let ac = pick(rng, &[1, 1, 1, 3, 4, 5, 6, 7]);
    let reads = [a, b, c, d, aa, ab, ac, ad].contains(&4) || c == 11;
    let first = rng.next() & 0x00FF_FE00_F003_FE00;
    (
        op(0x3C)
            | first
            | a << 37
            | c << 32
            | b << 24
            | aa << 21
            | ac << 18
            | d << 6
            | ab << 3
            | ad,
        reads,
    )
}

/// Eight words of texture coefficients for a picture: S and T start from
/// sixteen texels before a texture to eighty into it and move up to two
/// texels a pixel, a line and down the edge; W starts between an eighth
/// and one and moves slowly. The fourth lane is anything.
fn texture_words(rng: &mut Rng) -> [u64; 8] {
    let mut words = [0u64; 8];
    for lane in 0..3 {
        let (start, step) = if lane == 2 {
            (0x1000_0000 + rng.below(0x6FFF_0000) as i64, 0x0040_0000)
        } else {
            (rng.below(96 << 21) as i64 - (16 << 21), 4 << 21)
        };
        let mut put = |value: i64, int: usize, frac: usize| {
            let v = value as u64;
            words[int] |= (v >> 16 & 0xFFFF) << (48 - 16 * lane);
            words[frac] |= (v & 0xFFFF) << (48 - 16 * lane);
        };
        put(start, 0, 2);
        for (int, frac) in [(1, 3), (4, 6), (5, 7)] {
            put(rng.below(step as u64) as i64 - step / 2, int, frac);
        }
    }
    for w in &mut words {
        *w |= rng.next() & 0xFFFF;
    }
    words
}

/// A triangle that carries texture coefficients, and shade's when
/// `shaded`: each block as often a picture as any 512 bits. Its tile and
/// its level, which is not used, are in the first word.
fn textured_triangle(rng: &mut Rng, width: u64, height: u64, shaded: bool, tile: u64) -> Vec<u64> {
    let attrs = 2 | if shaded { 4 } else { 0 } | u64::from(rng.chance(20));
    let mut words = edges(rng, width, height, attrs);
    words[0] |= rng.below(8) << 51 | tile << 48;
    if shaded {
        if rng.chance(50) {
            words.extend(shade_words(rng));
        } else {
            words.extend((0..8).map(|_| rng.next()));
        }
    }
    if rng.chance(65) {
        words.extend(texture_words(rng));
    }
    while words.len() < command_words(words[0]) {
        words.push(rng.next());
    }
    words
}

/// A texture rectangle for 1-cycle mode: S and T a little way into a
/// texture or before it — at a whole texel, anywhere, or, three times in
/// ten, both at the middle of one, where `mid_texel` averages — or, now
/// and then, S within twenty texels of the most it can be, which it then
/// passes and comes back below nothing; and steps of a texel a pixel
/// most often, of a half, of two, or of anything.
fn sampled_rectangle(rng: &mut Rng, width: u64, height: u64, tile: u64) -> Vec<u64> {
    let x0 = rng.below((width + 2) << 2);
    let y0 = rng.below((height + 2) << 2);
    let x1 = (x0 + rng.below(width << 2)).min(0xFFF);
    let y1 = (y0 + rng.below(height << 2)).min(0xFFF);
    let middle = rng.chance(30);
    let coord = |rng: &mut Rng, texels: u64| {
        let v = rng.below(texels << 5) as i64 - if rng.chance(15) { 16 << 5 } else { 0 };
        let v = if middle {
            (v & !31) | 16
        } else if rng.chance(33) {
            v & !31
        } else {
            v
        };
        v as u64 & 0xFFFF
    };
    let (mut s, t) = (coord(rng, 48), coord(rng, 24));
    if rng.chance(8) {
        s = 0x7FFF - rng.below(20 << 5);
    }
    let step = |rng: &mut Rng| match rng.below(8) {
        0 => rng.next() & 0xFFFF,
        1 => 0x200,
        2 => 0x800,
        3 => rng.below(0x800),
        _ => 0x400,
    };
    let (dsdx, dtdy) = (step(rng), step(rng));
    vec![
        op(0x24 + u64::from(rng.chance(25))) | x1 << 44 | y1 << 32 | tile << 24 | x0 << 12 | y0,
        s << 48 | t << 32 | dsdx << 16 | dtdy,
    ]
}

/// One generated case of textured primitives in 1-cycle mode, on an
/// image of `size`, of `prims` commands: TMEM loaded whole and then again in pieces, tiles
/// of every format the model has and every clamp, mirror, mask and
/// shift, and rectangles and triangles sampled out of them — point
/// sampled and filtered, with perspective and without, through a
/// palette and not.
///
/// A primitive's tile is made one whose texels the model has, just
/// before, if it is not. While the combiner reads SHADE every primitive
/// is a triangle with shade and texture both.
fn textured(name: String, seed: u64, size: u64, prims: u64) -> Case {
    let mut rng = Rng(seed | 1);
    for _ in 0..8 {
        rng.next();
    }
    let width = 8 + rng.below(25);
    let height = 16;
    let (modes, mut tlut) = texture_modes(&mut rng);
    let (first, mut reads) = texture_combine(&mut rng);
    let mut list = vec![
        op(0x3F) | size << 51 | (width - 1) << 32 | u64::from(IMAGE),
        scissor(&mut rng, width, height),
        modes,
        first,
        op(0x38) | rng.next() >> 32,
        op(0x39) | rng.next() >> 32,
        op(0x3A) | rng.next() >> 24,
        op(0x3B) | rng.next() >> 32,
        op(0x2A) | rng.next() >> 8,
        op(0x2B) | rng.next() >> 8,
        op(0x2C) | rng.next() >> 8,
    ];
    // All of TMEM, as a copy list has it, through tile 7.
    list.push(op(0x3D) | 2 << 51 | 63 << 32 | u64::from(TEXTURE));
    list.push(op(0x35) | 2 << 51 | 7 << 24);
    list.push(op(0x33) | 7 << 24 | 2047 << 12);
    list.push(texture_image(&mut rng));
    let mut kinds = [(0u64, 0u64); 8];
    for tile in 0..8 {
        kinds[tile as usize] = (rng.below(5), rng.below(4));
        let (format, size) = kinds[tile as usize];
        list.push(sampled_tile(&mut rng, tile, format, size));
        list.push(tile_size(&mut rng, tile));
    }
    for _ in 0..prims {
        let tile = rng.below(8);
        match rng.below(20) {
            0..=11 => {
                let which = rng.below(12);
                let plain = !reads && which < 2;
                let tile = if plain { 0 } else { tile };
                let kind = &mut kinds[tile as usize];
                if !texel_fits(kind.0, kind.1, tlut) {
                    // Of the tile's size if a format of it will do.
                    kind.0 = if kind.1 == 1 {
                        4
                    } else {
                        pick(&mut rng, &[0, 0, 3])
                    };
                    if !texel_fits(kind.0, kind.1, tlut) {
                        kind.0 = 0;
                    }
                    let (format, size) = *kind;
                    list.push(sampled_tile(&mut rng, tile, format, size));
                }
                if plain {
                    list.push(rectangle_at(&mut rng, width, height));
                } else if !reads && which < 7 {
                    list.extend(sampled_rectangle(&mut rng, width, height, tile));
                } else {
                    list.extend(textured_triangle(&mut rng, width, height, reads, tile));
                }
            }
            12 | 13 => {
                kinds[tile as usize] = (rng.below(5), rng.below(4));
                let (format, size) = kinds[tile as usize];
                list.push(sampled_tile(&mut rng, tile, format, size));
            }
            14 => list.push(tile_size(&mut rng, tile)),
            15 => match rng.below(4) {
                0 => list.push(load_block(&mut rng, tile)),
                1 => list.push(load_tile(&mut rng, tile)),
                2 => list.push(load_tlut(&mut rng, tile)),
                _ => list.push(texture_image(&mut rng)),
            },
            16 => {
                let (word, t) = texture_modes(&mut rng);
                list.push(word);
                tlut = t;
            }
            17 => {
                let (word, r) = texture_combine(&mut rng);
                list.push(word);
                reads = r;
            }
            18 => {
                let which = [0x38, 0x39, 0x3A, 0x3B, 0x2A, 0x2B, 0x2C][rng.below(7) as usize];
                let bits = if which == 0x3A { 24 } else { 32 };
                list.push(op(which) | rng.next() >> bits);
            }
            _ => match rng.below(3) {
                0 => list.push(scissor(&mut rng, width, height)),
                1 => list.push(op(0x29)),
                _ => {
                    list.push(op(pick(&mut rng, &[0x00, 0x26, 0x27, 0x28, 0x31])) | rng.next() >> 8)
                }
            },
        }
    }
    handed_over(name, list, &mut rng, Some(seed))
}

/// SET_OTHER_MODES for a list that blends, in 1-cycle or 2-cycle mode;
/// whether it reads texels through the palette; and whether the blender
/// reads SHADE's alpha. The texture's bits as [`texture_modes`] has
/// them, both `bi_lerp`s set; all sixteen bits of the blender's
/// selects at random; and `force_blend`, image read, `cvg_x_alpha`,
/// `alpha_cvg_select` and `color_on_cvg` each at random. Never depth,
/// alpha dither or `tex_lod_en`. `shade` is whether SHADE's alpha may be
/// a blender input: where it may not, that select is the combiner's.
fn blend_modes(rng: &mut Rng, two: bool, shade: bool) -> (u64, bool, bool) {
    let mut m = u64::from(two) << 52 | 3 << 38 | 3 << 36 | 1 << 43 | 1 << 42;
    let mut selects = rng.below(1 << 16);
    for at in [8, 10] {
        if !shade && selects >> at & 3 == 2 {
            selects &= !(3 << at);
        }
    }
    let reads = selects >> 10 & 3 == 2 || (two && selects >> 8 & 3 == 2);
    m |= selects << 16;
    m |= rng.below(4) << 8;
    m |= rng.below(2) << 3;
    if rng.chance(25) {
        m |= 1;
    }
    m |= u64::from(rng.chance(50)) << 14;
    m |= u64::from(rng.chance(30)) << 13;
    m |= u64::from(rng.chance(30)) << 12;
    m |= u64::from(rng.chance(20)) << 7;
    m |= u64::from(rng.chance(65)) << 6;
    let tlut = rng.chance(30);
    m |= u64::from(tlut) << 47 | rng.below(2) << 46;
    m |= rng.below(2) << 51;
    m |= u64::from(rng.chance(50)) << 45;
    m |= rng.below(2) << 44;
    (op(0x2F) | m, tlut, reads)
}

/// SET_COMBINE_MODE with both cycles meant, and whether it reads SHADE.
/// The first cycle reads TEX0, TEX1 — the second texture — and the
/// rest; the second reads COMBINED and its alpha, TEX0 and the rest.
/// **Never TEX1 in the second cycle**, which is the next pixel's and
/// which the model reports on a line's last pixel: the directed case
/// `next_texel` has that. Nor noise, nor LOD_FRACTION, which alpha's C
/// reads at select 0.
fn blend_combine(rng: &mut Rng) -> (u64, bool) {
    let shade = rng.chance(33);
    let mut reads = false;
    let mut word = op(0x3C);
    // (A, B, C, D, alpha A, alpha B, alpha C, alpha D) and where each goes.
    let places = [
        [52, 28, 47, 15, 44, 12, 41, 9],
        [37, 24, 32, 6, 21, 3, 18, 0],
    ];
    for (cycle, at) in places.iter().enumerate() {
        let tex: &[u64] = if cycle == 0 {
            &[1, 1, 2, 2]
        } else {
            &[0, 0, 1, 1]
        };
        let mut choose = |rng: &mut Rng, from: &[u64]| {
            let n = rng.below((from.len() + tex.len()) as u64) as usize;
            let v = if n < tex.len() {
                tex[n]
            } else {
                from[n - tex.len()]
            };
            if !shade && (v == 4 || v == 11) {
                return 3;
            }
            reads |= v == 4 || v == 11;
            v
        };
        let a = choose(rng, &[3, 4, 5, 6, 8]);
        let b = choose(rng, &[3, 4, 5, 6, 7, 8]);
        let c = choose(rng, &[3, 4, 5, 6, 8, 10, 11, 12, 14, 15, 16]);
        let c = match (cycle, c, rng.below(6)) {
            // TEX0's alpha, the second texture's, COMBINED's.
            (0, _, 0) => 8,
            (0, _, 1) => 9,
            (1, _, 0) => 7,
            (1, _, 1) => 8,
            _ => c,
        };
        let d = choose(rng, &[3, 4, 5, 6, 7]);
        let aa = choose(rng, &[3, 4, 5, 6, 7]);
        let ab = choose(rng, &[3, 4, 5, 6, 7]);
        // Alpha's C at 0 is LOD_FRACTION.
        let ac = match choose(rng, &[3, 4, 5, 6, 7]) {
            0 => 1,
            v => v,
        };
        let ad = choose(rng, &[3, 4, 5, 6, 7]);
        for (v, shift) in [a, b, c, d, aa, ab, ac, ad].into_iter().zip(at) {
            word |= v << shift;
        }
    }
    (word, reads)
}

/// One generated case of the whole pixel pipeline as far as the RTL has
/// it — textures, one or both cycles of the combiner, the alpha fixup,
/// image read and the blender — on an image of `size`: a textured
/// list as [`textured`] makes one, with [`blend_modes`] and
/// [`blend_combine`] for its modes. In 2-cycle mode the tile after a
/// primitive's is its second texture, and is made one whose texels the
/// model has, too.
fn blended(name: String, seed: u64, size: u64, two: bool, prims: u64) -> Case {
    let mut case = blended_unrun(name, seed, size, two, prims, false);
    run_on_executor(&mut case);
    case
}

/// [`blended`], not yet run on the executor, and with depth when `z`
/// says: a Z-buffer at [`ZBUF`] cleared in fill mode to a value or four
/// before anything is drawn; each SET_OTHER_MODES with
/// [`depth_modes`]'s bits; SET_PRIM_DEPTH among the colours; and, while
/// a pixel's depth is its triangle's, every primitive a triangle that
/// carries depth.
fn blended_unrun(name: String, seed: u64, size: u64, two: bool, prims: u64, z: bool) -> Case {
    let mut rng = Rng(seed | 1);
    for _ in 0..8 {
        rng.next();
    }
    let width = 8 + rng.below(25);
    let height = 16;
    let (first, mut reads_c) = blend_combine(&mut rng);
    let shade = rng.chance(25);
    let (mut modes, mut tlut, mut reads_m) = blend_modes(&mut rng, two, shade);
    let mut zpix = false;
    let mut list = Vec::new();
    if z {
        list.extend(depth_clear(&mut rng, width, height));
        (modes, zpix) = depth_modes(&mut rng, modes);
    }
    list.extend([
        op(0x3F) | size << 51 | (width - 1) << 32 | u64::from(IMAGE),
        scissor(&mut rng, width, height),
        modes,
        first,
        op(0x38) | rng.next() >> 32,
        op(0x39) | rng.next() >> 32,
        op(0x3A) | rng.next() >> 24,
        op(0x3B) | rng.next() >> 32,
        op(0x2A) | rng.next() >> 8,
        op(0x2B) | rng.next() >> 8,
        op(0x2C) | rng.next() >> 8,
    ]);
    if z {
        list.push(op(0x3E) | u64::from(ZBUF));
        list.push(prim_depth(&mut rng));
    }
    list.push(op(0x3D) | 2 << 51 | 63 << 32 | u64::from(TEXTURE));
    list.push(op(0x35) | 2 << 51 | 7 << 24);
    list.push(op(0x33) | 7 << 24 | 2047 << 12);
    list.push(texture_image(&mut rng));
    let mut kinds = [(0u64, 0u64); 8];
    for tile in 0..8 {
        kinds[tile as usize] = (rng.below(5), rng.below(4));
        let (format, size) = kinds[tile as usize];
        list.push(sampled_tile(&mut rng, tile, format, size));
        list.push(tile_size(&mut rng, tile));
    }
    for _ in 0..prims {
        let tile = rng.below(8);
        // A pixel's depth from its triangle wants a triangle that has it.
        let reads = reads_c || reads_m || zpix;
        match rng.below(20) {
            0..=11 => {
                let which = rng.below(12);
                let plain = !reads && which < 2;
                let tile = if plain { 0 } else { tile };
                for t in [tile, (tile + 1) & 7] {
                    if t != tile && !two {
                        continue;
                    }
                    let kind = &mut kinds[t as usize];
                    if !texel_fits(kind.0, kind.1, tlut) {
                        kind.0 = if kind.1 == 1 {
                            4
                        } else {
                            pick(&mut rng, &[0, 0, 3])
                        };
                        if !texel_fits(kind.0, kind.1, tlut) {
                            kind.0 = 0;
                        }
                        let (format, size) = *kind;
                        list.push(sampled_tile(&mut rng, t, format, size));
                    }
                }
                if plain {
                    list.push(rectangle_at(&mut rng, width, height));
                } else if !reads && which < 7 {
                    list.extend(sampled_rectangle(&mut rng, width, height, tile));
                } else if z {
                    let shaded = reads_c || reads_m;
                    list.extend(depth_triangle(&mut rng, width, height, shaded, tile));
                } else {
                    list.extend(textured_triangle(&mut rng, width, height, reads, tile));
                }
            }
            12 | 13 => {
                kinds[tile as usize] = (rng.below(5), rng.below(4));
                let (format, size) = kinds[tile as usize];
                list.push(sampled_tile(&mut rng, tile, format, size));
            }
            14 => list.push(tile_size(&mut rng, tile)),
            15 => match rng.below(4) {
                0 => list.push(load_block(&mut rng, tile)),
                1 => list.push(load_tile(&mut rng, tile)),
                2 => list.push(load_tlut(&mut rng, tile)),
                _ => list.push(texture_image(&mut rng)),
            },
            16 => {
                let shade = rng.chance(25);
                let (mut word, t, r) = blend_modes(&mut rng, two, shade);
                if z {
                    (word, zpix) = depth_modes(&mut rng, word);
                }
                list.push(word);
                tlut = t;
                reads_m = r;
            }
            17 => {
                let (word, r) = blend_combine(&mut rng);
                list.push(word);
                reads_c = r;
            }
            18 if z && rng.chance(40) => list.push(prim_depth(&mut rng)),
            18 => {
                let which = [0x38, 0x39, 0x3A, 0x3B, 0x2A, 0x2B, 0x2C][rng.below(7) as usize];
                let bits = if which == 0x3A { 24 } else { 32 };
                list.push(op(which) | rng.next() >> bits);
            }
            _ => match rng.below(3) {
                0 => list.push(scissor(&mut rng, width, height)),
                1 => list.push(op(0x29)),
                _ => {
                    list.push(op(pick(&mut rng, &[0x00, 0x26, 0x27, 0x28, 0x31])) | rng.next() >> 8)
                }
            },
        }
    }
    handed_over_unrun(name, list, &mut rng, Some(seed))
}

/// Where a list with depth has its Z-buffer: after the largest image,
/// inside the window.
pub const ZBUF: u32 = 0x4800;

/// The Z-buffer cleared before a list with depth draws: in fill mode, as
/// a game clears it, the whole of it to the farthest depth or to any two
/// words, then up to three rectangles of it to any — so that memory's
/// depth, and its dz, whose low two bits fill mode's ninth bits make
/// the word's lowest, are of every kind. The colour image is left at
/// the Z-buffer; the list sets its own next.
fn depth_clear(rng: &mut Rng, width: u64, height: u64) -> Vec<u64> {
    let fill_value = |rng: &mut Rng| {
        if rng.chance(50) {
            0xFFFC_FFFC
        } else {
            rng.next() >> 32
        }
    };
    let mut list = vec![
        op(0x3F) | 2 << 51 | (width - 1) << 32 | u64::from(ZBUF),
        op(0x2D) | (width << 2) << 12 | height << 2,
        op(0x2F) | 3 << 52,
        op(0x37) | fill_value(rng),
        op(0x36) | ((width - 1) << 2) << 44 | ((height - 1) << 2) << 32,
    ];
    for _ in 0..rng.below(4) {
        list.push(op(0x37) | fill_value(rng));
        let (x0, y0) = (rng.below(width), rng.below(height));
        let (x1, y1) = (x0 + rng.below(width - x0), y0 + rng.below(height - y0));
        list.push(op(0x36) | (x1 << 2) << 44 | (y1 << 2) << 32 | (x0 << 2) << 12 | y0 << 2);
    }
    list
}

/// Depth's bits of SET_OTHER_MODES over `modes`, and whether a pixel's
/// depth is then its triangle's: the primitive's depth three times in
/// ten, compare and update each three times in four, the four modes —
/// interpenetrating least, since a list in which it meets a pixel whose
/// coverage overflows in front of memory is one the model cannot draw —
/// and the colour's dither by the magic square, by the Bayer matrix or
/// not at all. Never noise, nor alpha dither.
fn depth_modes(rng: &mut Rng, modes: u64) -> (u64, bool) {
    let source = rng.chance(30);
    let compare = rng.chance(75);
    let update = rng.chance(75);
    let mode = pick(rng, &[0, 0, 0, 1, 2, 2, 3, 3, 3]);
    let dither = pick(rng, &[0, 1, 3]);
    let m = modes & !(3 << 38)
        | dither << 38
        | mode << 10
        | u64::from(update) << 5
        | u64::from(compare) << 4
        | u64::from(source) << 2;
    (m, (compare || update) && !source)
}

/// SET_PRIM_DEPTH: any sixteen bits of depth, and a delta of nothing, of
/// one bit, under 64, or any.
fn prim_depth(rng: &mut Rng) -> u64 {
    let z = rng.below(1 << 16);
    let dz = match rng.below(4) {
        0 => 0,
        1 => 1 << rng.below(16),
        2 => rng.below(1 << 16),
        _ => rng.below(64),
    };
    op(0x2E) | z << 16 | dz
}

/// Two words of depth coefficients for a picture: a depth from nothing
/// to the farthest, and changes along X, down the edge and along Y from
/// a sixteenth of a unit to thousands a pixel; one time in eight the
/// start is any 32 bits, below nothing as often as not, where the depth
/// is nothing.
fn depth_words(rng: &mut Rng) -> [u64; 2] {
    let start = if rng.chance(12) {
        rng.next() as u32
    } else {
        rng.below(1 << 31) as u32
    };
    let step = |rng: &mut Rng| {
        let size = 1u64 << pick(rng, &[12, 16, 20, 20, 24, 24, 27]);
        (rng.below(2 * size) as i64 - size as i64) as u32
    };
    let (dx, de, dy) = (step(rng), step(rng), step(rng));
    [
        u64::from(start) << 32 | u64::from(dx),
        u64::from(de) << 32 | u64::from(dy),
    ]
}

/// A triangle that carries texture and depth coefficients, and shade's
/// when `shaded`: each block as often a picture as any bits, depth
/// three times in four.
fn depth_triangle(rng: &mut Rng, width: u64, height: u64, shaded: bool, tile: u64) -> Vec<u64> {
    let attrs = 3 | if shaded { 4 } else { 0 };
    let mut words = edges(rng, width, height, attrs);
    words[0] |= rng.below(8) << 51 | tile << 48;
    if shaded {
        if rng.chance(50) {
            words.extend(shade_words(rng));
        } else {
            words.extend((0..8).map(|_| rng.next()));
        }
    }
    if rng.chance(65) {
        words.extend(texture_words(rng));
    } else {
        words.extend((0..8).map(|_| rng.next()));
    }
    if rng.chance(75) {
        words.extend(depth_words(rng));
    } else {
        words.extend((0..2).map(|_| rng.next()));
    }
    words
}

/// [`blended_unrun`] with depth, run on the executor. A list the model
/// cannot draw — one where an interpenetrating surface whose coverage
/// overflows is in front of memory — is made again from the next of a
/// run of seeds.
fn zbuffered(name: String, seed: u64, size: u64, two: bool, prims: u64) -> Case {
    for attempt in 0..64u64 {
        let mut case = blended_unrun(
            name.clone(),
            seed.wrapping_add(attempt << 20),
            size,
            two,
            prims,
            true,
        );
        let lacks = try_on_executor(&mut case);
        if lacks.is_empty() {
            return case;
        }
        assert!(
            lacks == ["what an interpenetrating surface does to coverage"],
            "{name}: the model drew what it says it does not have: {lacks:?}"
        );
    }
    panic!("{name}: no list in 64 that the model can draw")
}

/// TEX1 where it is the first texture of the line's next pixel: in
/// 1-cycle mode, and in the second cycle of two. The model reports the
/// pixel whose next has no coverage, which is where the part reads
/// garbage, so a generated list cannot have this: every line ends. But
/// the next pixel may be covered and not drawn. Without anti-aliasing a
/// pixel is drawn when its own corner is covered, and:
///
/// * with the major edge on the left the next pixel is the one to the
///   right, and a right edge that leans two pixels a line leaves the
///   pixel after the last drawn one with a sample inside it on a lower
///   subline;
/// * with the major edge on the right the next pixel is the one to the
///   left, and a left edge a quarter of a pixel past a corner leaves
///   that pixel covered but for its corner.
///
/// Four triangles of four lines, those two shapes in each mode. In
/// 1-cycle mode the colour is TEX1. In 2-cycle mode the first cycle is
/// TEX0 and TEX1 mixed by the primitive colour's alpha — the pixel's
/// two textures — and the second is that, the second texture again as
/// TEX0, and the next pixel's first as TEX1; it is filtered. Lines are
/// longer than a piece of the buffer, so that a piece ends inside one.
fn next_texel() -> Case {
    // S a texel a pixel, T a texel a line; W nothing that is read.
    let texture = [0, 0x0020 << 48, 0, 0, 0x0020 << 32, 0x0020 << 32, 0, 0];
    let left = |tile: u64, line: u64| {
        let mut w = vec![
            op(0x0A)
                | 1 << 55
                | tile << 48
                | (4 * line + 16) << 32
                | (4 * line + 16) << 16
                | (4 * line),
            13 << 48,
            2 << 48,
            (4 << 16 | 0x8000) << 32 | 0x2_0000,
        ];
        w.extend(texture);
        w
    };
    let right = |tile: u64, line: u64| {
        let mut w = vec![
            op(0x0A) | tile << 48 | (4 * line + 16) << 32 | (4 * line + 16) << 16 | (4 * line),
            (4 << 16 | 0x4000) << 32,
            13 << 48,
            (4 << 16 | 0x4000) << 32,
        ];
        w.extend(texture);
        w
    };
    let mut list = vec![
        op(0x3F) | 3 << 51 | 15 << 32 | u64::from(IMAGE),
        op(0x2D) | (16 << 2) << 12 | (16 << 2),
        op(0x3D) | 2 << 51 | 63 << 32 | u64::from(TEXTURE),
        op(0x35) | 2 << 51 | 7 << 24,
        op(0x33) | 7 << 24 | 2047 << 12,
        // Two tiles of sixteen texels by sixteen, apart in TMEM.
        op(0x35) | 2 << 51 | 4 << 41 | 4 << 14 | 4 << 4,
        op(0x35) | 2 << 51 | 4 << 41 | 64 << 32 | 1 << 24 | 4 << 14 | 4 << 4,
        op(0x3A) | 0x1234_5660,
        op(0x3B) | 0x80C0_40FF,
        // 1-cycle: TEX1, colour and alpha.
        op(0x2F) | 1 << 43 | 3 << 38 | 3 << 36 | 2 << 8,
        op(0x3C) | 2 << 6 | 2,
    ];
    list.extend(left(0, 0));
    list.extend(right(0, 4));
    // 2-cycle, filtered: (TEX0 - TEX1) * PRIMITIVE's alpha + TEX1, then
    // (TEX1 - COMBINED) * ENVIRONMENT + TEX0.
    list.push(op(0x2F) | 1 << 52 | 1 << 45 | 1 << 43 | 1 << 42 | 3 << 38 | 3 << 36 | 2 << 8);
    list.push(
        op(0x3C) | 1 << 52 | 10 << 47 | 2 << 28 | 2 << 15 | 2 << 9 | 2 << 37 | 5 << 32 | 1 << 6 | 2,
    );
    list.extend(left(0, 8));
    list.extend(right(0, 12));
    list.push(op(0x29));
    let end = LIST + 8 * list.len() as u32;
    let mut case = Case {
        name: "next_texel".to_owned(),
        list,
        accesses: vec![
            Access {
                write: true,
                reg: 0,
                value: LIST,
            },
            Access {
                write: true,
                reg: 1,
                value: end,
            },
        ],
        texture: Some(0x7E81),
        ..Case::default()
    };
    run_on_executor(&mut case);
    case
}

/// The blender's and the second cycle's small print: what the generated
/// lists reached only by chance, or not at all, when they were first run
/// against the RTL's deliberate faults. On a 16-bit image:
///
/// * a textured background in wrap mode over memory read as nothing, so
///   that every pixel's colour differs and its coverage is nothing;
/// * an anti-aliased triangle over it whose edge pixels blend, dividing,
///   with B memory's coverage and an A whose low two bits are not zero —
///   which loses them only when the blend is not divided;
/// * another, with B nothing and A between eight and eleven, so that the
///   divisor is the third of the blender's reciprocals, read over a
///   background of many colours;
/// * in 2-cycle mode, two textured rectangles whose first cycle reads
///   TEX1's alpha, which is the second texture's, and COMBINED's alpha,
///   which is nothing in a first cycle (the part's is the pixel
///   before's, `[W: Hazards, RH#003]`; the model's is nothing, and so
///   is the RTL's);
/// * and in 2-cycle mode a rectangle that reads no texture, whose pixels
///   come three clocks apart as well.
fn blend_print() -> Case {
    let aa_blend = |b: u64| op(0x2F) | 1 << 43 | 1 << 42 | 3 << 38 | 3 << 36 | b | 1 << 6 | 1 << 3;
    let mut list = vec![
        op(0x3F) | 2 << 51 | 15 << 32 | u64::from(IMAGE),
        op(0x2D) | (16 << 2) << 12 | (16 << 2),
        op(0x3D) | 2 << 51 | 63 << 32 | u64::from(TEXTURE),
        op(0x35) | 2 << 51 | 7 << 24,
        op(0x33) | 7 << 24 | 2047 << 12,
        // Two tiles of sixteen texels by sixteen, apart in TMEM.
        op(0x35) | 2 << 51 | 4 << 41 | 4 << 14 | 4 << 4,
        op(0x35) | 2 << 51 | 4 << 41 | 64 << 32 | 1 << 24 | 4 << 14 | 4 << 4,
        op(0x3A) | 0xC070_304C,
        op(0x3B) | 0x2090_E0B7,
        // The background: TEX0, image read, coverage wrapped to nothing.
        op(0x2F) | 1 << 43 | 1 << 42 | 3 << 38 | 3 << 36 | 1 << 8 | 1 << 6,
        op(0x3C) | 1 << 6 | 1,
        op(0x24) | (16 << 2) << 44 | (16 << 2) << 32,
        0x400 << 16 | 0x400,
        // PRIMITIVE, whose alpha is 0x4C: A is 9.
        op(0x3C) | 3 << 6 | 3,
        // P the combiner's, A its alpha, M memory, B memory's coverage.
        aa_blend(1 << 22 | 1 << 20 | 1 << 18 | 1 << 16),
        op(0x08) | 1 << 55 | 24 << 32 | 24 << 16,
        0x6_8000 << 32,
        0x1_4000 << 32 | 0xC000,
        0x6_8000 << 32 | 0x1_8000,
        // B nothing: the divisor is (2 + 0 + 1) * 4.
        aa_blend(1 << 22 | 1 << 20 | 3 << 18 | 3 << 16),
        op(0x08) | 1 << 55 | 48 << 32 | 48 << 16 | 24,
        0x8_4000 << 32,
        0x2_8000 << 32 | 0x6000,
        0x8_4000 << 32 | 0xFFFF_8000,
    ];
    // 2-cycle, textured, the blender passing the colour through.
    let two_tex = op(0x2F) | 1 << 52 | 1 << 43 | 1 << 42 | 3 << 38 | 3 << 36;
    // A first cycle of (PRIMITIVE - ENVIRONMENT) * C and an alpha of
    // PRIMITIVE's; a second cycle that is COMBINED.
    let first = |c: u64| {
        op(0x3C) | 3 << 52 | c << 47 | 7 << 44 | 7 << 41 | 5 << 28 | 7 << 15 | 7 << 12 | 3 << 9
    };
    let second = 3 << 37 | 3 << 32 | 3 << 24 | 7 << 21 | 7 << 18 | 7 << 3;
    list.extend([
        two_tex,
        // C is TEX1's alpha.
        first(9) | second,
        op(0x24) | (16 << 2) << 44 | (13 << 2) << 32 | (12 << 2),
        0x400 << 16 | 0x400,
        // C is COMBINED's alpha.
        first(7) | second,
        op(0x24) | (16 << 2) << 44 | (14 << 2) << 32 | (13 << 2),
        0x400 << 16 | 0x400,
        // No texture: C is the primitive's alpha.
        first(10) | second,
        op(0x36) | (16 << 2) << 44 | (16 << 2) << 32 | (14 << 2),
        op(0x29),
    ]);
    let end = LIST + 8 * list.len() as u32;
    let mut case = Case {
        name: "blend_print".to_owned(),
        list,
        accesses: vec![
            Access {
                write: true,
                reg: 0,
                value: LIST,
            },
            Access {
                write: true,
                reg: 1,
                value: end,
            },
        ],
        texture: Some(0xB1E7),
        ..Case::default()
    };
    run_on_executor(&mut case);
    case
}

/// The blender against memory's coverage where memory's dz and the
/// pixel's differ, which the generated lists reach only by chance: on a
/// 32-bit image of sixteen by sixteen, an anti-aliased triangle written
/// with its coverage wrapped, so that its slanted right edge leaves
/// memory with coverage from one to seven; then a second whose left
/// edge runs a quarter of a pixel to the right of that one, blending
/// without `force_blend` — dividing — with B memory's coverage. No depth
/// is compared, so memory's dz is 15 and the triangle's 0: B is moved
/// right by fifteen, to its low two bits alone, and the divisor must be
/// taken from it after that (angrylion-rdp-plus, `docs/n64.md` section
/// 10). Below them, over a background of no coverage: a 2-cycle
/// rectangle whose first pass, with B nothing, must not divide — since
/// M counts one more dividing or not, B as one less A no longer shows
/// it — and an anti-aliased triangle dividing white by white with B all
/// of it and A one, whose quotient, 255 · 33 / 32, wraps to 6.
fn blend_dz_print() -> Case {
    let modes = |b: u64| op(0x2F) | 3 << 38 | 3 << 36 | 1 << 6 | 1 << 3 | b;
    let list = vec![
        op(0x3F) | 3 << 51 | 15 << 32 | u64::from(IMAGE),
        op(0x2D) | (16 << 2) << 12 | (16 << 2),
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
        op(0x3A) | 0x30C0_60FF,
        // Coverage wrapped, nothing blended: memory's coverage is the
        // samples the edge covers.
        modes(1 << 8),
        op(0x08) | 1 << 55 | 32 << 32 | 32 << 16,
        0x2_4CCC << 32,
        0,
        0x2_4CCC << 32 | 0xE666,
        // P the combiner's, A its alpha (0x9C: 19), M memory, B memory's
        // coverage; the right edge on the scissor's.
        op(0x3A) | 0xE020_909C,
        modes(1 << 22 | 1 << 20 | 1 << 18 | 1 << 16),
        op(0x08) | 32 << 32 | 32 << 16,
        0x2_8CCC << 32 | 0xE666,
        0x10_0000 << 32,
        0x2_8CCC << 32 | 0xE666,
        // The lower half: a background of no coverage, wrapped.
        op(0x27),
        op(0x3A) | 0x8040_C0FF,
        modes(1 << 8),
        op(0x36) | (16 << 2) << 44 | (16 << 2) << 32 | (8 << 2),
        // 2-cycle, not forced: the first pass, P the combiner's, A its
        // alpha, M memory, B nothing, never divides; the second, which
        // overflows and does not blend, passes it on.
        op(0x27),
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
            | 3 << 9,
        op(0x3A) | 0xE020_909C,
        modes(1 << 52 | 3 << 24 | 1 << 22 | 3 << 18),
        op(0x36) | (16 << 2) << 44 | (12 << 2) << 32 | (8 << 2),
        // Dividing with B all of it and A one: P and M white, so that
        // the quotient, 255 · 33 / 32, wraps to 6.
        op(0x27),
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
        op(0x38) | 0xFFFF_FFFF,
        op(0x39) | 0xFFFF_FFFF,
        op(0x3A) | 0x0000_000F,
        modes(2 << 30 | 2 << 28 | 3 << 22 | 3 << 20 | 2 << 18 | 2 << 16),
        op(0x08) | 1 << 55 | 64 << 32 | 64 << 16 | 48,
        0x3_4CCC << 32,
        0,
        0x3_4CCC << 32 | 0xE666,
        op(0x29),
    ];
    let end = LIST + 8 * list.len() as u32;
    let mut case = Case {
        name: "blend_dz_print".to_owned(),
        list,
        accesses: vec![
            Access {
                write: true,
                reg: 0,
                value: LIST,
            },
            Access {
                write: true,
                reg: 1,
                value: end,
            },
        ],
        ..Case::default()
    };
    run_on_executor(&mut case);
    case
}

/// 2-cycle mode's first pass, which takes memory's colour and coverage
/// from the pixel before in the walker's order `[W: Commands, Set Other
/// Modes, Hazards]` — every pixel of the span reads it, drawn or not,
/// and at a line's start it is the last the walker read before, on the
/// line above or in the primitive before (angrylion-rdp-plus,
/// `docs/n64.md` section 10). On a 16-bit image of 32 by 16 over a
/// background of IA16 texels, whose alpha times the coverage makes
/// memory's coverage differ pixel to pixel, the first pass gives memory
/// (P the input, A nothing, M memory, B all of it) and the second
/// passes it on:
///
/// * a triangle with its major edge on the left, wider than a piece;
/// * one with it on the right, whose pieces read a pixel past their end;
/// * a pixel drawn in 1-cycle mode, then a rectangle whose first pixel
///   takes that pixel's memory;
/// * and a rectangle whose first pass reads memory's coverage as B, at a
///   primitive depth whose dz is 15 — memory's when no depth is compared
///   — so that nothing is moved.
fn two_cycle_prev_print() -> Case {
    let two = |selects: u64, more: u64| {
        op(0x2F) | 1 << 52 | 3 << 38 | 3 << 36 | selects << 16 | 1 << 6 | 2 << 8 | more
    };
    // P0 the input, A0 nothing, M0 memory, B0 all of it; the second
    // cycle's P the input.
    let give_memory = 3 << 10 | 1 << 6 | 2 << 2;
    // P0 the blend colour, A0 nothing, M0 the blend colour, B0 memory's
    // coverage.
    let give_coverage = 2 << 14 | 3 << 10 | 2 << 6 | 1 << 2;
    let list = vec![
        op(0x3F) | 2 << 51 | 31 << 32 | u64::from(IMAGE),
        op(0x2D) | (32 << 2) << 12 | (16 << 2),
        op(0x3D) | 2 << 51 | 63 << 32 | u64::from(TEXTURE),
        op(0x35) | 2 << 51 | 7 << 24,
        op(0x33) | 7 << 24 | 2047 << 12,
        // IA16, a line of 32 texels, masked to 32 both ways.
        op(0x35) | 3 << 53 | 2 << 51 | 8 << 41 | 5 << 14 | 5 << 4,
        // The background: TEX0, its alpha times the coverage.
        op(0x2F) | 1 << 43 | 1 << 42 | 3 << 38 | 3 << 36 | 1 << 12,
        op(0x3C) | 1 << 15 | 1 << 9 | 1 << 6 | 1,
        op(0x24) | (32 << 2) << 44 | (16 << 2) << 32,
        0x400 << 16 | 0x400,
        op(0x27),
        op(0x3C) | 3 << 15 | 3 << 9,
        op(0x3A) | 0x4080_C0FF,
        op(0x39) | 0xFFFF_FF00,
        two(give_memory, 0),
        // The major edge on the left, from 0.5 to 31.5 at its widest.
        op(0x08) | 1 << 55 | 20 << 32 | 8 << 16 | 1,
        0x1F_8000 << 32 | 0xFFFF_0000,
        0x8000 << 32,
        0x8000 << 32 | 0x7_8000,
        // On the right.
        op(0x08) | 40 << 32 | 28 << 16 | 21,
        0x1_0000 << 32 | 0x2_0000,
        0x1F_C000 << 32,
        0x1F_C000 << 32 | 0xFFF8_0000,
        // A pixel in 1-cycle mode, then a rectangle from the left.
        op(0x27),
        op(0x2F) | 3 << 38 | 3 << 36 | 1 << 6,
        op(0x3C) | 3 << 15 | 3 << 9 | 3 << 6 | 3,
        op(0x36) | (30 << 2) << 44 | (11 << 2) << 32 | (29 << 2) << 12 | (10 << 2),
        op(0x27),
        op(0x3C) | 3 << 15 | 3 << 9,
        two(give_memory, 0),
        op(0x36) | (20 << 2) << 44 | (13 << 2) << 32 | (2 << 2) << 12 | (11 << 2),
        // Memory's coverage, at a dz of 15.
        op(0x27),
        op(0x2E) | 0x8000,
        two(give_coverage, 1 << 2),
        op(0x36) | (32 << 2) << 44 | (16 << 2) << 32 | (13 << 2),
        op(0x29),
    ];
    let end = LIST + 8 * list.len() as u32;
    let mut case = Case {
        name: "two_cycle_prev_print".to_owned(),
        list,
        accesses: vec![
            Access {
                write: true,
                reg: 0,
                value: LIST,
            },
            Access {
                write: true,
                reg: 1,
                value: end,
            },
        ],
        texture: Some(0x2C1E),
        ..Case::default()
    };
    run_on_executor(&mut case);
    case
}

/// Shade's start where the major edge is part of the way into its pixel:
/// the edge's eight bits of fraction times DX **without its low nine
/// bits** are taken off (angrylion-rdp-plus, measured over 8 644 pixels
/// of one-line triangles on an upright edge, `docs/n64.md` section 10;
/// the model kept bit 8 until 2026-12-09). On a 32-bit image of 32, a
/// triangle a line, flat on top, its edge at X 4 and a fraction, red's
/// start and DX those of seven pixels the two rules were seen to part
/// on, the line long enough to reach each.
fn frac_print() -> Case {
    let lines: [(u64, i64, i64); 7] = [
        (0x9E, 0x6D_9F70, 0x1_6F1C),
        (0xF0, 0x91_BB13, 0x1_87B1),
        (0xE6, 0x71_B39A, -0x1_E271),
        (0x8E, 0x67_4E8D, 0x2FCE),
        (0xEC, 0x73_A9BF, -0x1_2669),
        (0xC8, 0x8D_F11F, -0x8EBE),
        (0x99, 0x89_0931, -0xA6B0),
    ];
    let mut list = vec![
        op(0x3F) | 3 << 51 | 31 << 32 | u64::from(IMAGE),
        op(0x2D) | (32 << 2) << 12 | (16 << 2),
        op(0x2F) | 3 << 38 | 3 << 36,
        // SHADE.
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
    ];
    for (y, &(f, start, dx)) in lines.iter().enumerate() {
        let y = y as u64;
        let x0 = 4 << 16 | f << 8;
        let mut w = [0u64; 8];
        for (int, frac, v) in [(0, 2, start), (1, 3, dx)] {
            w[int] |= (v as u64 >> 16 & 0xFFFF) << 48;
            w[frac] |= (v as u64 & 0xFFFF) << 48;
        }
        list.extend([
            // Left major: XH and XM at the edge, XL from 31.5 back to it
            // over the line.
            op(0x0C) | 1 << 55 | (4 * y + 4) << 32 | (4 * y) << 16 | (4 * y),
            0x1F_8000 << 32 | ((x0 as i64 - 0x1F_8000) as u64 & 0x3FFF_FFFF),
            x0 << 32,
            x0 << 32,
        ]);
        list.extend(w);
    }
    list.push(op(0x29));
    let end = LIST + 8 * list.len() as u32;
    let mut case = Case {
        name: "frac_print".to_owned(),
        list,
        accesses: vec![
            Access {
                write: true,
                reg: 0,
                value: LIST,
            },
            Access {
                write: true,
                reg: 1,
                value: end,
            },
        ],
        ..Case::default()
    };
    run_on_executor(&mut case);
    case
}

/// SET_COMBINE_MODE from each cycle's selects: RGB's A, B, C and D, then
/// alpha's.
fn combine_word(c0: [u64; 8], c1: [u64; 8]) -> u64 {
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

/// 2-cycle mode's alpha compare, which takes the first cycle's alpha of
/// the next pixel in the walker's order after the fixup with that
/// pixel's coverage, and at a line's end the pixel one past the span
/// (the wiki, angrylion-rdp-plus; `docs/n64.md` section 10). On an
/// image of `size` (2 or 3), 32 pixels by 16, threshold 0x80:
///
/// * over a background of IA16 texels, a shaded triangle three lines
///   high and nearly the image's width, its major edge on the left, the
///   first cycle's alpha SHADE's in steps of 44 a pixel, so that the
///   verdict changes along the line and across the end of each piece —
///   where the pixel after the piece is the next piece's first — its
///   blender's first pass the pixel before's memory, which a pixel that
///   is not drawn must not change;
/// * the same with the major edge on the right, `cvg_x_alpha` and
///   `alpha_cvg_select`, whose line's last pixel in the walker's order
///   is its leftmost, and the one past it the pixel before the line;
///   its colour SHADE's, which shows a step too many or too few;
/// * a textured triangle with both textures in the first cycle, its
///   alpha TEX0's, and its depth written, which the verdict gates too;
/// * `next_texel`'s two triangles in 2-cycle mode with TEX1 the next
///   pixel's first texture, with the edge on the left and on the right;
///   and the one on the left again, further right, without a second
///   texture, where the texture's pipeline runs a pixel ahead and the
///   last pixel before a piece's end fetches the next piece's first.
fn alpha_next_print(size: u64) -> Case {
    let lanes = |values: [(i64, i64); 4]| {
        let mut w = [0u64; 8];
        for (lane, &(start, dx)) in values.iter().enumerate() {
            let mut put = |v: i64, int: usize, frac: usize| {
                w[int] |= (v as u64 >> 16 & 0xFFFF) << (48 - 16 * lane);
                w[frac] |= (v as u64 & 0xFFFF) << (48 - 16 * lane);
            };
            put(start << 16, 0, 2);
            put(dx, 1, 3);
            put(1 << 16, 4, 6);
            put(1 << 16, 5, 7);
        }
        w
    };
    // Three lines from `line`, 0.5 to 31.5, the major edge on the left
    // or the right.
    let wide = |attrs: u64, left: bool, line: u64| {
        let (xh, xm) = if left {
            (0x8000, 0x1F_8000)
        } else {
            (0x1F_8000, 0x8000)
        };
        vec![
            op(8 + attrs)
                | u64::from(left) << 55
                | (4 * line + 12) << 32
                | (4 * line + 12) << 16
                | (4 * line),
            xm << 32,
            xh << 32,
            xm << 32,
        ]
    };
    let texture = [0, 0x0020 << 48, 0, 0, 0x0020 << 32, 0x0020 << 32, 0, 0];
    let next = |left: bool, line: u64, dx: u64| {
        let mut w = if left {
            vec![
                op(0x0A) | 1 << 55 | (4 * line + 16) << 32 | (4 * line + 16) << 16 | (4 * line),
                (13 + dx) << 48,
                (2 + dx) << 48,
                ((4 + dx) << 16 | 0x8000) << 32 | 0x2_0000,
            ]
        } else {
            vec![
                op(0x0A) | (4 * line + 16) << 32 | (4 * line + 16) << 16 | (4 * line),
                (4 << 16 | 0x4000) << 32,
                13 << 48,
                (4 << 16 | 0x4000) << 32,
            ]
        };
        w.extend(texture);
        w
    };
    let two =
        |more: u64| op(0x2F) | 1 << 52 | 1 << 43 | 1 << 42 | 3 << 38 | 3 << 36 | 2 << 8 | 1 | more;
    let mut list = vec![
        op(0x3F) | size << 51 | 31 << 32 | u64::from(IMAGE),
        op(0x2D) | (32 << 2) << 12 | (16 << 2),
        op(0x3E) | u64::from(ZBUF),
        op(0x3D) | 2 << 51 | 63 << 32 | u64::from(TEXTURE),
        op(0x35) | 2 << 51 | 7 << 24,
        op(0x33) | 7 << 24 | 2047 << 12,
        // IA16 and RGBA16, sixteen texels by sixteen, apart in TMEM.
        op(0x35) | 3 << 53 | 2 << 51 | 4 << 41 | 4 << 14 | 4 << 4,
        op(0x35) | 2 << 51 | 4 << 41 | 64 << 32 | 1 << 24 | 4 << 14 | 4 << 4,
        // A background of IA16 texels, its alpha times the coverage.
        op(0x35) | 3 << 53 | 2 << 51 | 8 << 41 | 128 << 32 | 2 << 24 | 5 << 14 | 5 << 4,
        op(0x2F) | 1 << 43 | 1 << 42 | 3 << 38 | 3 << 36 | 1 << 12,
        op(0x3C) | 1 << 15 | 1 << 9 | 1 << 6 | 1,
        op(0x24) | (32 << 2) << 44 | (16 << 2) << 32 | 2 << 24,
        0x400 << 16 | 0x400,
        op(0x27),
        op(0x3A) | 0x1234_5660,
        op(0x3B) | 0x80C0_40C0,
        op(0x39) | 0x0000_0080,
        // SHADE, then COMBINED with ENVIRONMENT's alpha; the blender's
        // first pass memory's colour, the pixel before's.
        combine_word([15, 15, 31, 4, 7, 7, 7, 4], [15, 15, 31, 0, 7, 7, 7, 5]),
        two(1 << 6 | (3 << 10 | 1 << 6 | 2 << 2) << 16),
    ];
    let shade = |a: (i64, i64)| lanes([(0x20, 7 << 16), (200, -0x5_8000), (0x80, 0x3_4000), a]);
    list.extend(wide(4, true, 0));
    list.extend(shade((0, 44 << 16)));
    list.extend([op(0x27), two(1 << 13 | 1 << 12)]);
    list.extend(wide(4, false, 3));
    list.extend(shade((100, 37 << 16)));
    // TEX0 and the second texture mixed, alpha TEX0's; depth written.
    list.extend([
        op(0x27),
        combine_word([2, 1, 10, 1, 7, 7, 7, 1], [15, 15, 31, 0, 7, 7, 7, 5]),
        two(1 << 5),
    ]);
    list.extend(wide(3, true, 6));
    list.extend(texture);
    list.extend([
        0x1234_0000u64 << 32 | 0x0013_4567,
        0x0100_0000u64 << 32 | 0x0100_0000,
    ]);
    // next_texel's: (TEX0 - TEX1) * PRIMITIVE's alpha + TEX1, then
    // (TEX1 - COMBINED) * ENVIRONMENT + TEX0, filtered.
    list.extend([
        op(0x27),
        two(1 << 45),
        op(0x3C) | 1 << 52 | 10 << 47 | 2 << 28 | 2 << 15 | 2 << 9 | 2 << 37 | 5 << 32 | 1 << 6 | 2,
    ]);
    list.extend(next(true, 8, 0));
    list.extend(next(false, 12, 0));
    // TEX1 the next pixel's in the second cycle and no second texture:
    // TEX0, then (TEX1 - COMBINED) * ENVIRONMENT + COMBINED.
    list.extend([
        op(0x27),
        two(0),
        combine_word([15, 15, 31, 1, 7, 7, 7, 1], [2, 0, 5, 0, 7, 7, 7, 5]),
    ]);
    list.extend(next(true, 8, 16));
    list.push(op(0x29));
    let end = LIST + 8 * list.len() as u32;
    let mut case = Case {
        name: format!("alpha_next_print{}", 8 << size >> 1),
        list,
        accesses: vec![
            Access {
                write: true,
                reg: 0,
                value: LIST,
            },
            Access {
                write: true,
                reg: 1,
                value: end,
            },
        ],
        texture: Some(0x5A17),
        ..Case::default()
    };
    run_on_executor(&mut case);
    case
}

/// Depth's step along a line, which keeps all of DzDx where shade's drops
/// its low five bits (angrylion-rdp-plus, `docs/n64.md` section 10): a
/// triangle two lines high across a 16-bit image of 32, its depth where
/// the format keeps every value, 0x7F80 and 7 168 of 8 192 towards the
/// next, rising by DzDx 0x3F a pixel — so that the depth written moves
/// on by one some way along the line only if its low five bits count.
fn depth_step_print() -> Case {
    let list = vec![
        op(0x3F) | 2 << 51 | 31 << 32 | u64::from(ZBUF),
        op(0x2D) | (32 << 2) << 12 | (4 << 2),
        op(0x2F) | 3 << 52,
        op(0x37) | 0xFFFC_FFFC,
        op(0x36) | (31 << 2) << 44 | (3 << 2) << 32,
        op(0x27),
        op(0x3F) | 2 << 51 | 31 << 32 | u64::from(IMAGE),
        op(0x3E) | u64::from(ZBUF),
        op(0x3C) | 3 << 6 | 3,
        op(0x3A) | 0x8040_C0FF,
        op(0x2F) | 3 << 38 | 3 << 36 | 1 << 5,
        op(0x09) | 1 << 55 | 8 << 32 | 8 << 16,
        0x20_0000 << 32,
        0,
        0x20_0000 << 32,
        (0x7F80_0000u64 + 0x1C00) << 32 | 0x3F,
        0,
        op(0x29),
    ];
    let end = LIST + 8 * list.len() as u32;
    let mut case = Case {
        name: "depth_step_print".to_owned(),
        list,
        accesses: vec![
            Access {
                write: true,
                reg: 0,
                value: LIST,
            },
            Access {
                write: true,
                reg: 1,
                value: end,
            },
        ],
        ..Case::default()
    };
    run_on_executor(&mut case);
    case
}

/// Depth at a line's first pixel far from the major edge: with the edge
/// on the right at X 32, the line's first pixel is 32 pixels before it,
/// and depth there is the edge's less 32 times all of DzDx — its low five
/// bits too, as the model has it. A 16-bit image of 32 by 2 over a
/// Z-buffer, depth written, where the format keeps every value: 0x7F80
/// and sixteen of 8 192 towards the next, so that the depth written is
/// one less across the line only if DzDx's low five bits, 31, are
/// counted for every pixel back to the edge.
fn depth_start_print() -> Case {
    let list = vec![
        op(0x3F) | 2 << 51 | 31 << 32 | u64::from(ZBUF),
        op(0x2D) | (32 << 2) << 12 | (2 << 2),
        op(0x2F) | 3 << 52,
        op(0x37) | 0xFFFC_FFFC,
        op(0x36) | (31 << 2) << 44 | (1 << 2) << 32,
        op(0x27),
        op(0x3F) | 2 << 51 | 31 << 32 | u64::from(IMAGE),
        op(0x3E) | u64::from(ZBUF),
        op(0x3C) | 3 << 6 | 3,
        op(0x3A) | 0x8040_C0FF,
        op(0x2F) | 3 << 38 | 3 << 36 | 1 << 5,
        op(0x09) | 8 << 32 | 8 << 16,
        0,
        0x20_0000 << 32,
        0,
        (0x7F80_0000u64 + 0x10) << 32 | 0x1F,
        0,
        op(0x29),
    ];
    let end = LIST + 8 * list.len() as u32;
    let mut case = Case {
        name: "depth_start_print".to_owned(),
        list,
        accesses: vec![
            Access {
                write: true,
                reg: 0,
                value: LIST,
            },
            Access {
                write: true,
                reg: 1,
                value: end,
            },
        ],
        ..Case::default()
    };
    run_on_executor(&mut case);
    case
}

/// A triangle's dz (angrylion-rdp-plus, `docs/n64.md` section 10): the
/// sizes of DzDx's and DzDy's upper halves, a negative one's its ones'
/// complement, summed, and the number of bits the sum takes, held to
/// 15. A 16-bit image of 32 by 8 over a Z-buffer, depth written and not
/// compared, a line four pixels long for each sum: nothing (dz 1, which
/// the ninth bits show), 8 from DzDx (dz 16, where a power of two at or
/// above the sum is 8), -8.0 of DzDx (7, dz 8, where its negation is 8),
/// -4.0 of each (6, dz 8), and one past 0x7FFF (dz held to 15).
fn dz_print() -> Case {
    let mut list = vec![
        op(0x3F) | 2 << 51 | 31 << 32 | u64::from(ZBUF),
        op(0x2D) | (32 << 2) << 12 | (8 << 2),
        op(0x2F) | 3 << 52,
        op(0x37) | 0xFFFC_FFFC,
        op(0x36) | (31 << 2) << 44 | (7 << 2) << 32,
        op(0x27),
        op(0x3F) | 2 << 51 | 31 << 32 | u64::from(IMAGE),
        op(0x3E) | u64::from(ZBUF),
        op(0x3C) | 3 << 6 | 3,
        op(0x3A) | 0x8040_C0FF,
        op(0x2F) | 3 << 38 | 3 << 36 | 1 << 5,
    ];
    let whole = |v: i64| (v << 16) as u32 as u64;
    for (y, dx, dy) in [
        (0u64, 0u64, 0u64),
        (1, whole(8), 0),
        (2, whole(-8), 0),
        (3, whole(-4), whole(-4)),
        (4, whole(1), 0x7FFF_8000),
    ] {
        // Major edge upright on the left at X 4, four pixels, one line;
        // depth a half of the way, DzDy also DzDe.
        list.extend([
            op(0x09) | 1 << 55 | (4 * y + 4) << 32 | (4 * y + 4) << 16 | (4 * y),
            8 << 48,
            4 << 48,
            8 << 48,
            0x4000_0000 << 32 | dx,
            dy << 32 | dy,
        ]);
    }
    list.push(op(0x29));
    let end = LIST + 8 * list.len() as u32;
    let mut case = Case {
        name: "dz_print".to_owned(),
        list,
        accesses: vec![
            Access {
                write: true,
                reg: 0,
                value: LIST,
            },
            Access {
                write: true,
                reg: 1,
                value: end,
            },
        ],
        ..Case::default()
    };
    run_on_executor(&mut case);
    case
}

/// Shade corrected to the first covered sample (angrylion-rdp-plus,
/// `docs/n64.md` section 10), on a 32-bit image of 32 by 8: four lines
/// anti-aliased, each starting one to three sublines down with the
/// major edge upright on the left at a whole pixel, so that every pixel
/// is corrected a quarter across or none and one to three down — by the
/// value's bits 31:14 and DX's and DY's, over four, rounded down. The
/// first two lines' coefficients were chosen so that each of these
/// differs in some pixel: all 32 bits of each (the rule before), the
/// correction rounded up, the value rounded at its bit 13, DY's bit 14
/// dropped, the sum's two low bits kept.
fn shade_value_print() -> Case {
    let mut list = vec![
        op(0x3F) | 3 << 51 | 31 << 32 | u64::from(IMAGE),
        op(0x2D) | (32 << 2) << 12 | (8 << 2),
        // (0 - 0) * 0 + SHADE, colour and alpha, both cycles.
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
        // Anti-aliased, no dither, forced P * 0 + M * 1 with M the pixel:
        // its colour as it comes.
        op(0x2F) | 3 << 38 | 3 << 36 | 3 << 26 | 3 << 24 | 2 << 18 | 2 << 16 | 1 << 14 | 1 << 3,
    ];
    let word = |v: u32| u64::from(v);
    let first = [
        (0x0098_B4E0, 0x0006_B135, 0x0001_3BDF),
        (0x0041_C472, 0xFFFC_22CF, 0xFFFD_26AB),
        (0x00AD_1CBC, 0x0007_652F, 0x0007_57D5),
    ];
    let second = [
        (0x00BA_BE7E, 0xFFFF_5DA4, 0xFFF2_62A9),
        (0x0084_042D, 0x0006_6661, 0xFFF0_0FD1),
        (0x0098_2B1E, 0xFFFE_5773, 0x0008_C0E9),
    ];
    for (y, k, lanes) in [
        (0u64, 3u64, first),
        (1, 3, second),
        (2, 1, first),
        (3, 2, second),
    ] {
        list.extend([
            op(0x0C) | 1 << 55 | (4 * y + 4) << 32 | (4 * y + 4) << 16 | (4 * y + k),
            12 << 48,
            4 << 48,
            12 << 48,
        ]);
        // Shade's eight words; alpha is the first lane's again, and DE
        // is DY.
        let mut w = [0u64; 8];
        for (lane, &(start, dx, dy)) in lanes.iter().chain(&lanes[..1]).enumerate() {
            let at = 48 - 16 * lane;
            for (int, frac, v) in [(0, 2, start), (1, 3, dx), (4, 6, dy), (5, 7, dy)] {
                w[int] |= (word(v) >> 16) << at;
                w[frac] |= (word(v) & 0xFFFF) << at;
            }
        }
        list.extend(w);
    }
    list.push(op(0x29));
    let end = LIST + 8 * list.len() as u32;
    let mut case = Case {
        name: "shade_value_print".to_owned(),
        list,
        accesses: vec![
            Access {
                write: true,
                reg: 0,
                value: LIST,
            },
            Access {
                write: true,
                reg: 1,
                value: end,
            },
        ],
        ..Case::default()
    };
    run_on_executor(&mut case);
    case
}

/// A triangle's depth where the value is corrected and where it is out
/// of range (angrylion-rdp-plus, `docs/n64.md` section 10), on a 16-bit
/// image of 32 by 8 over a Z-buffer, depth written and not compared:
///
/// * six lines anti-aliased, each starting one to three sublines down
///   with the major edge upright on the left, at depths the format
///   keeps exactly, so that every pixel is corrected to a sample below
///   its corner — by the value's bits 31:10 and DzDx's and DzDy's, over
///   four, rounded down, which on some pixels is a unit less than with
///   all their bits, and on the sixth line's is a unit more than
///   without DzDy's bit 10;
/// * a line whose depth climbs by 2 047 a pixel from 30 000, so that the
///   value's top two bits go 01, 10, 11 and back to 00 along it: the
///   farthest, then nothing, then depth again.
fn depth_value_print() -> Case {
    let mut list = vec![
        op(0x3F) | 2 << 51 | 31 << 32 | u64::from(ZBUF),
        op(0x2D) | (32 << 2) << 12 | (8 << 2),
        op(0x2F) | 3 << 52,
        op(0x37) | 0xFFFC_FFFC,
        op(0x36) | (31 << 2) << 44 | (7 << 2) << 32,
        op(0x27),
        op(0x3F) | 2 << 51 | 31 << 32 | u64::from(IMAGE),
        op(0x3E) | u64::from(ZBUF),
        op(0x3C) | 3 << 6 | 3,
        op(0x3A) | 0x8040_C0FF,
        op(0x2F) | 3 << 38 | 3 << 36 | 1 << 5 | 1 << 3,
    ];
    let word = |v: i64| v as u32 as u64;
    // One line: (y, sublines down, X in 16.16, pixels, start, DzDx, DzDy).
    let line = |list: &mut Vec<u64>, y: u64, k: u64, x: i64, w: i64, z: [i64; 3]| {
        let xr = x + (w << 16);
        list.extend([
            op(0x09) | 1 << 55 | (4 * y + 4) << 32 | (4 * y + 4) << 16 | (4 * y + k),
            word(xr) << 32,
            word(x) << 32,
            word(xr) << 32,
            word(z[0]) << 32 | word(z[1]),
            word(z[2]) << 32 | word(z[2]),
        ]);
    };
    for (y, k, f, z) in [
        (0u64, 3u64, 0xF961i64, [0x7F58_6713i64, 0x5_3F4D, 0x6_DECD]),
        (1, 3, 0xE84E, [0x7F58_86DD, 0x5E2C, 0xD198]),
        (2, 2, 0x7826, [0x7F58_EBAD, 0x3_997D, 0x2_B708]),
        (3, 1, 0xE662, [0x7F58_7D0D, 0x3_0F4F, 0x5_4A98]),
        (4, 3, 0x8000, [0x7F68_6713, -0x5_3F4D, -0x6_DECD]),
        // Three of DzDy's 2^10 three quarters down is two: the value two
        // short of a unit of depth comes to it exactly.
        (5, 3, 0, [0x7F5F_F800, 0, 0xC00]),
    ] {
        line(&mut list, y, k, (4 << 16) + f, 4, z);
    }
    list.extend([op(0x27), op(0x2F) | 3 << 38 | 3 << 36 | 1 << 5]);
    line(&mut list, 6, 0, 2 << 16, 28, [30000 << 16, 2047 << 16, 0]);
    list.push(op(0x29));
    let end = LIST + 8 * list.len() as u32;
    let mut case = Case {
        name: "depth_value_print".to_owned(),
        list,
        accesses: vec![
            Access {
                write: true,
                reg: 0,
                value: LIST,
            },
            Access {
                write: true,
                reg: 1,
                value: end,
            },
        ],
        ..Case::default()
    };
    run_on_executor(&mut case);
    case
}

/// Depth's and dither's small print, on a 16-bit image over a Z-buffer
/// cleared to the farthest depth:
///
/// * TEX1 where it is the next pixel's first texture, with the major
///   edge on the right, on a triangle whose depth is written: the
///   texture's attributes then start a pixel before the line's first,
///   and depth's must not;
/// * dither by each matrix under a scissor that keeps one field, where
///   the matrix's row is Y's bits 2:1, over a texture of many colours.
fn depth_print() -> Case {
    let texture = [0, 0x0020 << 48, 0, 0, 0x0020 << 32, 0x0020 << 32, 0, 0];
    let mut list = vec![
        op(0x3F) | 2 << 51 | 15 << 32 | u64::from(ZBUF),
        op(0x2D) | (16 << 2) << 12 | (16 << 2),
        op(0x2F) | 3 << 52,
        op(0x37) | 0xFFFC_FFFC,
        op(0x36) | (15 << 2) << 44 | (15 << 2) << 32,
        op(0x3F) | 2 << 51 | 15 << 32 | u64::from(IMAGE),
        op(0x3E) | u64::from(ZBUF),
        op(0x3D) | 2 << 51 | 63 << 32 | u64::from(TEXTURE),
        op(0x35) | 2 << 51 | 7 << 24,
        op(0x33) | 7 << 24 | 2047 << 12,
        op(0x35) | 2 << 51 | 4 << 41 | 4 << 14 | 4 << 4,
        // 1-cycle, TEX1, depth from the triangle compared and written.
        op(0x2F) | 1 << 43 | 3 << 38 | 3 << 36 | 2 << 8 | 1 << 5 | 1 << 4,
        op(0x3C) | 2 << 6 | 2,
        // Right major, four lines, as `next_texel`'s.
        op(0x0B) | 16 << 32 | 16 << 16,
        (4 << 16 | 0x4000) << 32,
        13 << 48,
        (4 << 16 | 0x4000) << 32,
    ];
    list.extend(texture);
    // A depth an eighth of the way, 2 048 units deeper a pixel.
    list.extend([0x1000_0000_0100_0000, 0]);
    // Dither under a scissor that keeps odd lines, then even ones.
    for (field, dither) in [(3u64, 0u64), (2, 1)] {
        list.extend([
            op(0x2D) | field << 24 | (16 << 2) << 12 | (16 << 2),
            op(0x2F) | 1 << 43 | dither << 38 | 3 << 36,
            op(0x3C) | 1 << 6 | 1,
            op(0x24) | (16 << 2) << 44 | (16 << 2) << 32 | (5 << 2),
            0x0123 << 48 | 0x0456 << 32 | 0x0400 << 16 | 0x0400,
        ]);
    }
    list.push(op(0x29));
    let end = LIST + 8 * list.len() as u32;
    let mut case = Case {
        name: "depth_print".to_owned(),
        list,
        accesses: vec![
            Access {
                write: true,
                reg: 0,
                value: LIST,
            },
            Access {
                write: true,
                reg: 1,
                value: end,
            },
        ],
        texture: Some(0xD17E),
        ..Case::default()
    };
    run_on_executor(&mut case);
    case
}

/// The depth compare's small print, on a 16-bit image: what the lists
/// with depth did not reach when their faults were first run. A
/// Z-buffer whose upper half holds depth 0x8040 with dz nothing, and
/// whose lower half holds the farthest; a background of the primitive
/// colour with no coverage, in wrap mode over memory read as nothing;
/// then, comparing and never writing depth:
///
/// * two decal rectangles at the primitive's depth with a slack of 64,
///   one exactly the slack in front of memory, which is still
///   "farther", and one exactly the slack behind, still "nearer";
/// * an anti-aliased interpenetrating triangle at memory's own depth,
///   over that coverage of nothing, blending: its edges do not overflow
///   and pass as nearer, which a transparent surface would not, and its
///   inside overflows and is not in front, so the model draws it;
/// * an anti-aliased opaque triangle far in front of the farthest depth,
///   whose edges pass but must not blend;
/// * an opaque and a transparent triangle whose own depth is the
///   farthest there is, over the farthest: neither is in front, and
///   both pass because memory is the farthest.
fn zbuffer_print() -> Case {
    // Four lines from `y`, the left edge leaning in by three quarters of
    // a pixel a line, the right by half of one.
    let tri = |op_n: u64, y: u64| {
        [
            op(op_n) | 1 << 55 | (4 * y + 16) << 32 | (4 * y + 16) << 16 | (4 * y),
            0xE_8000 << 32 | 0x3FFF_8000,
            0x1_4000 << 32 | 0xC000,
            0xE_8000 << 32 | 0x3FFF_8000,
        ]
    };
    // Compare, never update; anti-aliased; the combiner's colour by its
    // alpha against memory, which is read; coverage wrapped.
    let aa = |mode: u64, source: u64| {
        op(0x2F)
            | 3 << 38
            | 3 << 36
            | 1 << 22
            | 1 << 20
            | mode << 10
            | 1 << 8
            | 1 << 6
            | 1 << 4
            | source << 2
            | 1 << 3
    };
    let mut list = vec![
        op(0x3F) | 2 << 51 | 15 << 32 | u64::from(ZBUF),
        op(0x2D) | (16 << 2) << 12 | (16 << 2),
        op(0x2F) | 3 << 52,
        op(0x37) | 0x0804_0804,
        op(0x36) | (15 << 2) << 44 | (7 << 2) << 32,
        op(0x37) | 0xFFFC_FFFC,
        op(0x36) | (15 << 2) << 44 | (15 << 2) << 32 | (8 << 2),
        op(0x3F) | 2 << 51 | 15 << 32 | u64::from(IMAGE),
        op(0x3E) | u64::from(ZBUF),
        // The background: PRIMITIVE, image read, coverage wrapped.
        op(0x2F) | 3 << 38 | 3 << 36 | 1 << 8 | 1 << 6,
        op(0x3C) | 3 << 6 | 3,
        op(0x3A) | 0x8040_C0FF,
        op(0x36) | (16 << 2) << 44 | (16 << 2) << 32,
        // Decals at the primitive's depth, a slack of 64: 0x8000 and 0x8080.
        op(0x3A) | 0x10F0_2080,
        op(0x2F) | 3 << 38 | 3 << 36 | 3 << 10 | 1 << 4 | 1 << 2,
        op(0x2E) | 0x1000 << 16 | 8,
        op(0x36) | (16 << 2) << 44 | (2 << 2) << 32,
        op(0x2E) | 0x1010 << 16 | 8,
        op(0x36) | (16 << 2) << 44 | (4 << 2) << 32 | (2 << 2),
        // Interpenetrating, at memory's depth, blended by alpha 0x80.
        op(0x3A) | 0xF020_1080,
        op(0x2E) | 0x1008 << 16 | 8,
        aa(1, 1),
    ];
    list.extend(tri(0x08, 4));
    // Opaque, far in front of the farthest.
    list.extend([op(0x2E) | 0x0100 << 16, aa(0, 1)]);
    list.extend(tri(0x08, 8));
    // A triangle's own depth, the farthest: opaque, then transparent.
    for (mode, y) in [(0u64, 12u64), (2, 14)] {
        list.push(aa(mode, 0));
        list.extend(tri(0x09, y));
        list.extend([0x7FFF_F000_0000_0000, 0]);
    }
    list.push(op(0x29));
    let end = LIST + 8 * list.len() as u32;
    let mut case = Case {
        name: "zbuffer_print".to_owned(),
        list,
        accesses: vec![
            Access {
                write: true,
                reg: 0,
                value: LIST,
            },
            Access {
                write: true,
                reg: 1,
                value: end,
            },
        ],
        ..Case::default()
    };
    run_on_executor(&mut case);
    case
}

/// The registers on their own: masking, START held while pending, an
/// empty transfer, FREEZE pausing and resuming, FLUSH, and a command
/// split over two writes of END.
/// What two rules turn on that the generated cases reached only by
/// chance, and stopped reaching when the corpus was made again on
/// 2026-12-09 (texture coordinates changed under it):
///
/// * memory's dz, whose two low bits are a depth word's ninth bits:
///   a row written at the primitive's depth with a dz of 4 (its code
///   0b0010, the ninth bits differing), one with a dz of 64 (0b0110),
///   then each compared, as a decal, with pixels a step deeper apiece —
///   one and eight — so that the slack memory's dz gives decides where
///   along the row they stop being drawn. At that depth, 0x1000, the
///   format is coarse and memory's dz is widened (since 2026-12-09,
///   `docs/n64.md` section 10), so the rows hold the widening; the same
///   again at 0x7800, where the format is fine and nothing is widened,
///   with a row a step nearer apiece too, holds the slack's edges, and a
///   row at 0x7000, whose exponent is the fourth, where nothing is
///   widened there either;
/// * COMBINED's alpha as the colour's C in the second cycle: the
///   primitive's colour times its alpha, 0x80.
fn slack_print() -> Case {
    let rect = |x0: u64, y0: u64, x1: u64, y1: u64| {
        op(0x36) | (x1 << 2) << 44 | (y1 << 2) << 32 | (x0 << 2) << 12 | y0 << 2
    };
    let mut list = vec![
        op(0x3F) | 2 << 51 | 15 << 32 | u64::from(ZBUF),
        op(0x2D) | (16 << 2) << 12 | (16 << 2),
        op(0x2F) | 3 << 52,
        op(0x37) | 0xFFFC_FFFC,
        op(0x36) | (15 << 2) << 44 | (8 << 2) << 32,
        op(0x3F) | 2 << 51 | 15 << 32 | u64::from(IMAGE),
        op(0x3E) | u64::from(ZBUF),
        op(0x3C) | 3 << 6 | 3,
        op(0x3A) | 0x8040_C0FF,
        // Written, not compared, at the primitive's depth.
        op(0x2F) | 3 << 38 | 3 << 36 | 1 << 5 | 1 << 2,
        op(0x2E) | 0x1000 << 16 | 4,
        rect(0, 0, 16, 1),
        op(0x2E) | 0x1000 << 16 | 64,
        rect(0, 1, 16, 2),
        op(0x2E) | 0x7800 << 16 | 4,
        rect(0, 4, 16, 5),
        rect(0, 6, 16, 7),
        op(0x2E) | 0x7800 << 16 | 64,
        rect(0, 5, 16, 6),
        op(0x2E) | 0x7000 << 16 | 4,
        rect(0, 7, 16, 8),
        // Compared as decals, not written, a pixel a step deeper each:
        // a decal is drawn while within the slack of memory's depth.
        op(0x27),
        op(0x3A) | 0x20F0_40FF,
        op(0x2F) | 3 << 38 | 3 << 36 | 3 << 10 | 1 << 4 | 1 << 2,
    ];
    for (row, at, step) in [
        (0u64, 0x1000u64, 1i64),
        (1, 0x1000, 8),
        (4, 0x7800, 1),
        (5, 0x7800, 8),
        (6, 0x7800, -1),
        (7, 0x7000, 1),
    ] {
        for k in 0..16u64 {
            let z = at.wrapping_add_signed(k as i64 * step);
            list.push(op(0x2E) | z << 16);
            list.push(rect(k, row, k + 1, row + 1));
        }
    }
    // 2-cycle: the first cycle PRIMITIVE and its alpha; the second
    // PRIMITIVE times COMBINED's alpha, and COMBINED's alpha.
    list.extend([
        op(0x27),
        op(0x2F) | 1 << 52 | 3 << 38 | 3 << 36,
        op(0x3C)
            | 15 << 52
            | 31 << 47
            | 7 << 44
            | 7 << 41
            | 3 << 37
            | 7 << 32
            | 15 << 28
            | 15 << 24
            | 7 << 21
            | 7 << 18
            | 3 << 15
            | 7 << 12
            | 3 << 9
            | 7 << 6
            | 7 << 3,
        op(0x3A) | 0x8040_C080,
        rect(0, 2, 16, 4),
        op(0x29),
    ]);
    let end = LIST + 8 * list.len() as u32;
    let mut case = Case {
        name: "slack_print".to_owned(),
        list,
        accesses: vec![
            Access {
                write: true,
                reg: 0,
                value: LIST,
            },
            Access {
                write: true,
                reg: 1,
                value: end,
            },
        ],
        ..Case::default()
    };
    run_on_executor(&mut case);
    case
}

fn registers() -> Case {
    let list = vec![
        op(0x3F) | 2 << 51 | 7 << 32 | u64::from(IMAGE),
        op(0x2D) | 32 << 12 | 32,
        op(0x2F) | 3 << 52,
        op(0x37) | 0x1235_ABCE,
        op(0x36) | 28 << 44 | 12 << 32 | 4 << 12 | 4,
        op(0x24) | 20 << 44 | 28 << 32 | 8 << 12 | 20,
        0x0123_4567_89AB_CDEF,
        op(0x29),
        op(0x37) | 0xFFFF_FFFF,
        op(0x36) | 8 << 44 | 4,
    ];
    let w = |reg: u32, value: u32| Access {
        write: true,
        reg,
        value,
    };
    let all = |a: &mut Vec<Access>| {
        for reg in 0..4 {
            a.push(Access {
                write: false,
                reg,
                value: 0,
            });
        }
    };
    let mut a = Vec::new();
    all(&mut a);
    // Frozen: the masks, and START held.
    a.push(w(3, 8));
    for v in [0x00FF_FFFF, 0x12FF_FFF7, 0] {
        a.push(w(0, v));
        a.push(w(1, v));
        all(&mut a);
    }
    a.push(w(0, 0x1238));
    a.push(w(0, 0x12_3450));
    all(&mut a);
    a.push(w(1, 0x1238));
    all(&mut a);
    a.push(w(3, 4));
    all(&mut a);
    // An empty transfer, then the list a piece at a time, the texture
    // rectangle's two words apart.
    a.push(w(0, LIST));
    a.push(w(1, LIST));
    all(&mut a);
    for words in [3u32, 6, 7, 8] {
        a.push(w(1, LIST + 8 * words));
        all(&mut a);
    }
    // The SYNC_FULL has lowered PIPE_BUSY; END written again where it
    // is starts a transfer of nothing, which raises it.
    a.push(w(1, LIST + 64));
    all(&mut a);
    // Frozen, END moves and nothing runs; thawed, it does.
    a.push(w(3, 8));
    a.push(w(1, LIST + 80));
    all(&mut a);
    a.push(w(3, 4));
    all(&mut a);
    // FLUSH ends a transfer without running it.
    a.push(w(3, 0x20));
    a.push(w(0, LIST));
    a.push(w(1, LIST + 80));
    all(&mut a);
    a.push(w(3, 0x10 | 2));
    all(&mut a);
    a.push(w(3, 1));
    all(&mut a);
    let mut case = Case {
        name: "registers".to_owned(),
        list,
        accesses: a,
        ..Case::default()
    };
    run_on_executor(&mut case);
    case
}

/// Rules too fine for a generated list to trip over: a left edge exactly
/// on a pixel's corner whose slope is all in the bit that is dropped, so
/// that the edge stays where it is and the corner stays covered.
fn small_print() -> Case {
    let sum = [6, 15, 5, 3, 7, 7, 7, 3];
    let list = vec![
        op(0x3F) | 3 << 51 | 7 << 32 | u64::from(IMAGE),
        op(0x2D) | 32 << 12 | 64,
        op(0x2F) | 3 << 38 | 3 << 36 | 2 << 30 | 2 << 8,
        op(0x39) | 0x1234_56FF,
        // Left major, Y 0 to 16; XL and XM 3.0, XH 1.0 with a slope of 4.
        op(0x08) | 1 << 55 | 64 << 32 | 64 << 16,
        3 << 48,
        1 << 48 | 4,
        3 << 48,
        // Fill mode: edges crossed by a quarter inside pixel 5 — the left
        // at 5.5, the right at 5.25 — which the bounds alone would draw.
        op(0x2F) | 3 << 52,
        op(0x37) | 0xFFFF_FFFF,
        op(0x08) | 1 << 55 | 8 << 32 | 8 << 16,
        0x5_4000 << 32,
        0x5_8000 << 32,
        0x5_4000 << 32,
        // A K4 below zero as the combiner's B: (0 - -128) * 128 is a
        // quarter in red, and nothing if K4 were read as 384.
        op(0x2F) | 3 << 38 | 3 << 36 | 2 << 8,
        op(0x2C) | 0x180 << 9 | 0x1C0,
        op(0x3A) | 0x8040_20FF,
        op(0x3C) | 3 << 32 | 7 << 24 | 6 << 21 | 3 << 18,
        op(0x36) | 28 << 44 | 48 << 32 | 16 << 12 | 40,
        // Cycle one adds ENVIRONMENT to PRIMITIVE, giving 255, 256
        // and 383. Cycle two takes COMBINED as A, B and C in turn.
        op(0x2F) | 1 << 52 | 3 << 38 | 3 << 36,
        op(0x3A) | 0x7F80_FFFF,
        op(0x3B) | 0x8080_80FF,
        combine_word(sum, [0, 15, 5, 7, 7, 7, 7, 3]),
        op(0x36) | 32 << 44 | 52 << 32 | 48,
        combine_word(sum, [15, 0, 5, 7, 7, 7, 7, 3]),
        op(0x36) | 32 << 44 | 56 << 32 | 52,
        combine_word(sum, [3, 15, 0, 7, 7, 7, 7, 3]),
        op(0x36) | 32 << 44 | 60 << 32 | 56,
        // Green now reaches 384, or -128 for both ports.
        op(0x3A) | 0xFEFF_00FF,
        op(0x3B) | 0x8181_81FF,
        combine_word(sum, [0, 15, 5, 7, 7, 7, 7, 3]),
        op(0x36) | 32 << 44 | 64 << 32 | 60,
        op(0x29),
    ];
    let end = LIST + 8 * list.len() as u32;
    let mut case = Case {
        name: "small_print".to_owned(),
        list,
        accesses: vec![
            Access {
                write: true,
                reg: 0,
                value: LIST,
            },
            Access {
                write: true,
                reg: 1,
                value: end,
            },
        ],
        ..Case::default()
    };
    run_on_executor(&mut case);
    case
}

/// The perspective divider's table, entry by entry: a strip sixty-four
/// pixels wide across which W goes from a half to one by a 128th a
/// pixel — an entry a pixel — and down which it gains a quarter of that
/// a line, so that four lines interpolate each entry at four places. S
/// and T are a half throughout, which makes the quotient the reciprocal
/// itself, sixteen bits; and three strips show all of them: S through a
/// tile that shifts it left five places and keeps six bits, so that the
/// texel across is the reciprocal's low six bits, and T as it is, or
/// shifted right five places, through a mask of five — bits 5 to 9, or
/// 10 to 14 — as the row. The texels are 2 048 of sixteen bits, as any,
/// point sampled to a 32-bit image.
fn reciprocal() -> Case {
    let mut list = vec![
        op(0x3F) | 3 << 51 | 63 << 32 | u64::from(IMAGE),
        op(0x2D) | (64 << 2) << 12 | (12 << 2),
        // 1-cycle, perspective, point sampled; TEX0 as it is.
        op(0x2F) | 1 << 51 | 1 << 43 | 3 << 38 | 3 << 36 | 2 << 8,
        op(0x3C) | 1 << 6 | 1,
        op(0x3D) | 2 << 51 | 63 << 32 | u64::from(TEXTURE),
        op(0x35) | 2 << 51 | 7 << 24,
        op(0x33) | 7 << 24 | 2047 << 12,
        // Sixty-four texels by thirty-two.
        op(0x35) | 2 << 51 | 16 << 41 | 5 << 14 | 6 << 4 | 11,
        op(0x35) | 2 << 51 | 16 << 41 | 1 << 24 | 5 << 14 | 5 << 10 | 6 << 4 | 11,
    ];
    for strip in 0..2u64 {
        // Left major, upright at 0 and at 64, four lines from line 4 * strip.
        let (top, bottom) = (16 * strip, 16 * strip + 16);
        list.extend([
            op(0x0A) | 1 << 55 | strip << 48 | bottom << 32 | bottom << 16 | top,
            64 << 48,
            0,
            64 << 48,
            // S, T and W at the corner; their steps along the line: W's a 128th.
            0x4000_4000_4000_0000,
            0x0000_0000_0100_0000,
            0,
            0,
            // Their steps down the edge, which is upright: W's a quarter of that.
            0x0000_0000_0040_0000,
            0x0000_0000_0040_0000,
            0,
            0,
        ]);
    }
    list.push(op(0x29));
    let end = LIST + 8 * list.len() as u32;
    let mut case = Case {
        name: "reciprocal".to_owned(),
        list,
        accesses: vec![
            Access {
                write: true,
                reg: 0,
                value: LIST,
            },
            Access {
                write: true,
                reg: 1,
                value: end,
            },
        ],
        texture: Some(0x5EED),
        ..Case::default()
    };
    run_on_executor(&mut case);
    case
}

/// Texture rules a generated list seldom meets, a rectangle each, eight
/// pixels wide, from 2 048 sixteen-bit texels:
///
/// * lines 0 to 3: filtered with `mid_texel`, every pixel at the exact
///   middle of four texels, whose mean it is — rounded;
/// * lines 4 to 7: the same without `mid_texel`, which is the far
///   corner and half of each neighbour;
/// * lines 8 and 9: S half a texel from the most sixteen bits hold, so
///   that the second pixel is below nothing, through a tile that clamps
///   because it has no mask: its far corner, then its near one;
/// * lines 10 and 11: a tile whose far corner is before its near one,
///   which clamps everything past the near one to texel nothing;
/// * lines 12 and 13: S an eighth of a texel into the clamping tile's
///   far corner's own texel, which is clamped already and so has no
///   fraction for the filter.
fn texture_print() -> Case {
    let filtered = op(0x2F) | 1 << 45 | 1 << 43 | 3 << 38 | 3 << 36 | 2 << 8;
    let step = 0x400 << 16 | 0x400;
    let list = vec![
        op(0x3F) | 3 << 51 | 15 << 32 | u64::from(IMAGE),
        op(0x2D) | (16 << 2) << 12 | (16 << 2),
        op(0x3D) | 2 << 51 | 63 << 32 | u64::from(TEXTURE),
        op(0x35) | 2 << 51 | 7 << 24,
        op(0x33) | 7 << 24 | 2047 << 12,
        // Sixteen texels by sixteen, masked; the same with no mask across;
        // and one that clamps across, from texel 21 back to texel 4.
        op(0x35) | 2 << 51 | 4 << 41 | 4 << 14 | 4 << 4,
        op(0x35) | 2 << 51 | 4 << 41 | 1 << 24 | 4 << 14,
        op(0x32) | 1 << 24 | (15 << 2) << 12 | (15 << 2),
        op(0x35) | 2 << 51 | 4 << 41 | 2 << 24 | 4 << 14 | 1 << 9 | 4 << 4,
        op(0x32) | (21 << 2) << 44 | 2 << 24 | (4 << 2) << 12 | (15 << 2),
        op(0x3C) | 1 << 6 | 1,
        filtered | 1 << 44,
        op(0x24) | (8 << 2) << 44 | (4 << 2) << 32,
        16 << 48 | 16 << 32 | step,
        filtered,
        op(0x24) | (8 << 2) << 44 | (8 << 2) << 32 | (4 << 2),
        16 << 48 | 16 << 32 | step,
        op(0x24) | (8 << 2) << 44 | (10 << 2) << 32 | 1 << 24 | (8 << 2),
        0x7FF0 << 48 | 16 << 32 | step,
        op(0x24) | (8 << 2) << 44 | (12 << 2) << 32 | 2 << 24 | (10 << 2),
        (30 << 5) << 48 | 16 << 32 | step,
        op(0x24) | (8 << 2) << 44 | (14 << 2) << 32 | 1 << 24 | (12 << 2),
        (15 << 5 | 4) << 48 | 16 << 32 | 0x400,
        op(0x29),
    ];
    let end = LIST + 8 * list.len() as u32;
    let mut case = Case {
        name: "texture_print".to_owned(),
        list,
        accesses: vec![
            Access {
                write: true,
                reg: 0,
                value: LIST,
            },
            Access {
                write: true,
                reg: 1,
                value: end,
            },
        ],
        texture: Some(0xF11E),
        ..Case::default()
    };
    run_on_executor(&mut case);
    case
}

/// The corpus: the registers, the small print, the reciprocal, the
/// texture's small print, the next pixel's texel, the blender's small
/// print, then `count` generated
/// cases of each of the seven kinds from `seed`, and as many of copy
/// mode.
pub fn cases(count: u32, seed: u64, prims: u64) -> Vec<Case> {
    let mut all = vec![
        registers(),
        small_print(),
        reciprocal(),
        texture_print(),
        next_texel(),
        blend_print(),
        blend_dz_print(),
        two_cycle_prev_print(),
        alpha_next_print(2),
        alpha_next_print(3),
        frac_print(),
        depth_step_print(),
        depth_start_print(),
        dz_print(),
        depth_value_print(),
        shade_value_print(),
        depth_print(),
        zbuffer_print(),
        slack_print(),
    ];
    for n in 0..count {
        for (kind, fill, size, shade) in [
            ("fill8", true, 1, false),
            ("fill16", true, 2, false),
            ("fill32", true, 3, false),
            ("cycle16", false, 2, false),
            ("cycle32", false, 3, false),
            ("shade16", false, 2, true),
            ("shade32", false, 3, true),
        ] {
            let s = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15).wrapping_add(
                u64::from(n) * 131 + size * 7 + u64::from(fill) + 3 * u64::from(shade),
            );
            all.push(generated(
                format!("{kind}_{n}"),
                s,
                fill,
                size,
                shade,
                prims,
            ));
        }
        let s = seed
            .wrapping_mul(0x9E37_79B9_7F4A_7C15)
            .wrapping_add(u64::from(n) * 131 + 1000);
        all.push(copied(format!("copy16_{n}"), s, prims));
        for (kind, size) in [("tex16", 2), ("tex32", 3)] {
            let s = seed
                .wrapping_mul(0x9E37_79B9_7F4A_7C15)
                .wrapping_add(u64::from(n) * 131 + 2000 + 16 * size);
            all.push(textured(format!("{kind}_{n}"), s, size, 2 * prims));
        }
        for (kind, size, two) in [
            ("blend16", 2, false),
            ("blend32", 3, false),
            ("two16", 2, true),
            ("two32", 3, true),
        ] {
            let s = seed
                .wrapping_mul(0x9E37_79B9_7F4A_7C15)
                .wrapping_add(u64::from(n) * 131 + 3000 + 16 * size + 128 * u64::from(two));
            all.push(blended(format!("{kind}_{n}"), s, size, two, prims * 3 / 2));
        }
        for (kind, size, two) in [
            ("depth16", 2, false),
            ("depth32", 3, false),
            ("ztwo16", 2, true),
            ("ztwo32", 3, true),
        ] {
            let s = seed
                .wrapping_mul(0x9E37_79B9_7F4A_7C15)
                .wrapping_add(u64::from(n) * 131 + 4000 + 16 * size + 128 * u64::from(two));
            all.push(zbuffered(
                format!("{kind}_{n}"),
                s,
                size,
                two,
                prims * 3 / 2,
            ));
        }
    }
    all
}

/// The corpus as text, LF line ends.
pub fn render(cases: &[Case]) -> String {
    let mut out = String::from(
        "# The RDP's corpus: written by tests/n64/rdp_corpus.rs, never by hand.\n\
         # case NAME / t SEED of the bytes at 0x1000 / l WORD64.. the list /\n\
         # w REG VALUE, r REG VALUE the accesses /\n\
         # i the interrupt / o WORDADDR WORD18.. the window's words that are not zero.\n",
    );
    for case in cases {
        let _ = writeln!(out, "case {}", case.name);
        if let Some(seed) = case.texture {
            let _ = writeln!(out, "t {seed:x}");
        }
        for chunk in case.list.chunks(4) {
            out.push('l');
            for w in chunk {
                let _ = write!(out, " {w:016x}");
            }
            out.push('\n');
        }
        for a in &case.accesses {
            let _ = writeln!(
                out,
                "{} {} {:x}",
                if a.write { 'w' } else { 'r' },
                a.reg,
                a.value
            );
        }
        let _ = writeln!(out, "i {}", u8::from(case.irq));
        let mut run: Option<(u32, Vec<u32>)> = None;
        let flush = |run: &mut Option<(u32, Vec<u32>)>, out: &mut String| {
            if let Some((at, words)) = run.take() {
                let _ = write!(out, "o {at:x}");
                for w in words {
                    let _ = write!(out, " {w:x}");
                }
                out.push('\n');
            }
        };
        for (&at, &word) in &case.out {
            match &mut run {
                Some((start, words)) if *start + words.len() as u32 == at && words.len() < 16 => {
                    words.push(word);
                }
                _ => {
                    flush(&mut run, &mut out);
                    run = Some((at, vec![word]));
                }
            }
        }
        flush(&mut run, &mut out);
        out.push_str("end\n");
    }
    out
}

/// Reads the text back.
pub fn parse(text: &str) -> Vec<Case> {
    let mut cases = Vec::new();
    let mut case = Case::default();
    let hex = |w: &str| u64::from_str_radix(w, 16).expect("a hexadecimal word");
    for line in text.lines() {
        let mut words = line.split_whitespace();
        match words.next() {
            Some("case") => {
                case = Case {
                    name: words.next().expect("a name").to_owned(),
                    ..Case::default()
                };
            }
            Some("l") => case.list.extend(words.map(hex)),
            Some(kind @ ("w" | "r")) => {
                let reg = hex(words.next().expect("a register")) as u32;
                let value = hex(words.next().expect("a value")) as u32;
                case.accesses.push(Access {
                    write: kind == "w",
                    reg,
                    value,
                });
            }
            Some("t") => case.texture = Some(hex(words.next().expect("a seed"))),
            Some("i") => case.irq = words.next() == Some("1"),
            Some("o") => {
                let at = hex(words.next().expect("an address")) as u32;
                for (i, w) in words.enumerate() {
                    case.out.insert(at + i as u32, hex(w) as u32);
                }
            }
            Some("end") => cases.push(std::mem::take(&mut case)),
            _ => {}
        }
    }
    cases
}
