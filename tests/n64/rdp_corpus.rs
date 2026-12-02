//! Command lists for the RDP and what the executor's RDP (`rdp.rs`) makes
//! of them: the corpus `ip/video/n64_rdp` is held to.
//!
//! A case is a list in RDRAM, a sequence of reads and writes of the DP
//! registers, and what must be true afterwards — every register read,
//! the interrupt, and every sixteen-bit word of a window round the image
//! with its two ninth bits. The lists are generated: a fixed seed, so the
//! file is the same every time, and only what the RTL builds — fill mode
//! on 8-, 16- and 32-bit images, 1-cycle mode on 16- and 32-bit ones,
//! flat or shaded, without texture, image read, blending or depth — with
//! every other command present and to be skipped at its right length.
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
    /// Whether the DP interrupt is raised at the end.
    pub irq: bool,
    /// The window's words that are not zero, by word address: sixteen
    /// bits, and above them the upper byte's ninth bit and the lower's.
    pub out: BTreeMap<u32, u32>,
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
    let mut mem = Mem(vec![0; 0x1_0000]);
    for (i, w) in case.list.iter().enumerate() {
        let at = LIST as usize + 8 * i;
        mem.0[at..at + 8].copy_from_slice(&w.to_be_bytes());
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
    assert!(
        rdp.unimplemented.is_empty(),
        "{}: the model drew what it says it does not have: {:?}",
        case.name,
        rdp.unimplemented
    );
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
        assert!(
            *b == 0 || in_list || (WINDOW.0..WINDOW.1).contains(&w),
            "{}: the executor wrote byte {i:#x}, outside the window",
            case.name
        );
    }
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
    if shaded && rng.chance(50) {
        words.extend(shade_words(rng));
    }
    while words.len() < command_words(words[0]) {
        words.push(rng.next());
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
    list.push(op(0x29));
    // The list is handed over in one piece, or END is moved along it.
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
    let mut case = Case {
        name,
        list,
        accesses,
        ..Case::default()
    };
    run_on_executor(&mut case);
    case
}

/// The registers on their own: masking, START held while pending, an
/// empty transfer, FREEZE pausing and resuming, FLUSH, and a command
/// split over two writes of END.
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

/// The corpus: the registers, the small print, then `count` generated
/// cases of each of the seven kinds from `seed`.
pub fn cases(count: u32, seed: u64, prims: u64) -> Vec<Case> {
    let mut all = vec![registers(), small_print()];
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
    }
    all
}

/// The corpus as text, LF line ends.
pub fn render(cases: &[Case]) -> String {
    let mut out = String::from(
        "# The RDP's corpus: written by tests/n64/rdp_corpus.rs, never by hand.\n\
         # case NAME / l WORD64.. the list / w REG VALUE, r REG VALUE the accesses /\n\
         # i the interrupt / o WORDADDR WORD18.. the window's words that are not zero.\n",
    );
    for case in cases {
        let _ = writeln!(out, "case {}", case.name);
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
