//! `ip/video/mpeg2_dec`: the MPEG-2 video decoder, simulated end to end.
//!
//! An elementary stream goes into `mpeg2_dec`; every sample of every
//! picture it offers is read back out of a memory behind its two
//! `sdram_burst` ports (port 0 writes, port 1 reads the references), at
//! the moment it is offered, and compared three ways:
//!
//! 1. **bit for bit** with the model below, an H.262 decoder written here
//!    from the Recommendation, whose inverse DCT is `idct8`'s model
//!    (`tests/dct8`). Everything else in H.262's decoding is exact, so a
//!    sample that differs is a decoder defect;
//! 2. against the same model with the real-number IDCT of Annex A,
//!    rounded: the figures are printed. Unlike JPEG, H.262 predicts
//!    from earlier pictures, so an IDCT's rounding differences carry into
//!    the pictures predicted from it and grow along a GOP — which is what
//!    mismatch control (7.4.4) and Annex A's refresh rule bound, and what
//!    these numbers show;
//! 3. **within a stated tolerance** of ffmpeg's decode, committed beside
//!    each stream (`testdata/ip/mpeg2/*.yuv`, made by `make.sh`). ffmpeg's
//!    IDCT is its own, and the drift from it grows along a GOP the same
//!    way. `FFMPEG_TOLERANCE` bounds the largest difference and
//!    `FFMPEG_PSNR` the least PSNR of a picture against ffmpeg's; any
//!    syntax or prediction defect shared by the model and the RTL moves
//!    whole macroblocks and fails both by far.
//!
//! | Test | What it proves |
//! |------|----------------|
//! | `model_is_within_tolerance_of_ffmpeg` | the model against ffmpeg on every stream, and the drift between `idct8` and the real IDCT; no simulation |
//! | `mpeg2_dec_decodes_the_corpus` | the RTL on every stream that decodes, all three comparisons, display order, ports and display stalling |
//! | `mpeg2_dec_cycles_a_macroblock` | prints the rate, counted in cycles |
//! | `mpeg2_dec_refuses_what_it_does_not_decode` | field prediction, MPEG-1, 4:2:2, a field picture (a stream's picture_structure rewritten): the status bit each raises, nothing of it shown |
//! | `mpeg2_dec_refuses_a_run_past_the_block` | a bit flipped so that a run passes the 64th coefficient: status bit 3, and what is shown the model's |
//! | `ffmpeg_decodes_the_corpus_as_committed` | the committed decodes are what the ffmpeg here writes (skips without ffmpeg) |
//! | `fault_*` | that the comparisons fail when the RTL is wrong |

#![cfg(all(feature = "verilog", feature = "sim"))]
// Testbench arithmetic between simulator words, sample values and indices
// whose ranges the ports' widths fix: a checked conversion at each would
// bury the comparisons.
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap
)]

mod dct8;
mod jobs;
mod mpeg2_vlc;

use std::fs;

use dct8::{
    Drive, Layout, Memory, Patch, Rng, STALLING, STEADY, Sim, compare, design, have_ffmpeg,
    idct_model, idct_reference, memory_inputs, memory_outputs, repo,
};
use mpeg2_vlc::Dct;

const PKGS: [&str; 2] = ["ip/video/dct8_common", "ip/video/mpeg2_dec"];

// ---------------------------------------------------------------------------
// The model: H.262 frame pictures, written from the Recommendation
// ---------------------------------------------------------------------------

/// A picture: three planes at their padded size, and the displayed size.
#[derive(Clone)]
struct Frame {
    w: usize,
    h: usize,
    /// Padded width of luma, whole macroblocks.
    pw: usize,
    p: [Vec<u8>; 3],
}

impl Frame {
    fn new(w: usize, h: usize, pw: usize, ph: usize) -> Frame {
        Frame {
            w,
            h,
            pw,
            p: [vec![0; pw * ph], vec![0; pw * ph / 4], vec![0; pw * ph / 4]],
        }
    }

    fn stride(&self, c: usize) -> usize {
        if c == 0 { self.pw } else { self.pw / 2 }
    }

    /// The displayed part as ffmpeg writes I420: luma w x h, chroma
    /// ceil(w/2) x ceil(h/2).
    fn i420(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for c in 0..3 {
            let (w, h) = if c == 0 {
                (self.w, self.h)
            } else {
                (self.w.div_ceil(2), self.h.div_ceil(2))
            };
            for y in 0..h {
                out.extend_from_slice(&self.p[c][y * self.stride(c)..y * self.stride(c) + w]);
            }
        }
        out
    }
}

/// A bit reader over an elementary stream.
struct Bits<'a> {
    d: &'a [u8],
    pos: usize,
}

impl Bits<'_> {
    fn peek(&self, n: usize) -> u32 {
        let mut v = 0u32;
        for i in 0..n {
            let b = self.pos + i;
            let bit = self.d.get(b / 8).map_or(0, |x| (x >> (7 - b % 8)) & 1);
            v = (v << 1) | u32::from(bit);
        }
        v
    }
    fn get(&mut self, n: usize) -> u32 {
        let v = self.peek(n);
        self.pos += n;
        v
    }
    /// next_start_code(), then the code's value; None at the end.
    fn start_code(&mut self) -> Option<u8> {
        self.pos = self.pos.div_ceil(8) * 8;
        while self.pos / 8 + 4 <= self.d.len() {
            if self.peek(24) == 1 {
                self.pos += 24;
                return Some(self.get(8) as u8);
            }
            self.pos += 8;
        }
        None
    }
    fn vlc<T: Copy>(&mut self, t: &[(&str, T)]) -> Option<T> {
        for (code, v) in t {
            let n = code.len();
            if format!("{:0n$b}", self.peek(n)) == *code {
                self.pos += n;
                return Some(*v);
            }
        }
        None
    }
}

/// T.81 Figure A.6 is H.262 Figure 7-2; Figure 7-3 is the alternate scan.
/// The natural position of scan position k, from the figures as printed
/// (scan[v][u] = k).
fn scans() -> [[usize; 64]; 2] {
    const F72: [[usize; 8]; 8] = [
        [0, 1, 5, 6, 14, 15, 27, 28],
        [2, 4, 7, 13, 16, 26, 29, 42],
        [3, 8, 12, 17, 25, 30, 41, 43],
        [9, 11, 18, 24, 31, 40, 44, 53],
        [10, 19, 23, 32, 39, 45, 52, 54],
        [20, 22, 33, 38, 46, 51, 55, 60],
        [21, 34, 37, 47, 50, 56, 59, 61],
        [35, 36, 48, 49, 57, 58, 62, 63],
    ];
    const F73: [[usize; 8]; 8] = [
        [0, 4, 6, 20, 22, 36, 38, 52],
        [1, 5, 7, 21, 23, 37, 39, 53],
        [2, 8, 19, 24, 34, 40, 50, 54],
        [3, 9, 18, 25, 35, 41, 51, 55],
        [10, 17, 26, 30, 42, 46, 56, 60],
        [11, 16, 27, 31, 43, 47, 57, 61],
        [12, 15, 28, 32, 44, 48, 58, 62],
        [13, 14, 29, 33, 45, 49, 59, 63],
    ];
    let mut s = [[0usize; 64]; 2];
    for v in 0..8 {
        for u in 0..8 {
            s[0][F72[v][u]] = v * 8 + u;
            s[1][F73[v][u]] = v * 8 + u;
        }
    }
    s
}

/// 6.3.11's default intra matrix, natural order, as printed.
const DEFAULT_INTRA: [i32; 64] = [
    8, 16, 19, 22, 26, 27, 29, 34, 16, 16, 22, 24, 27, 29, 34, 37, 19, 22, 26, 27, 29, 34, 34, 38,
    22, 22, 26, 27, 29, 34, 37, 40, 22, 26, 27, 29, 32, 35, 40, 48, 26, 27, 29, 32, 35, 40, 48, 58,
    26, 27, 29, 34, 38, 46, 56, 69, 27, 29, 35, 38, 46, 56, 69, 83,
];

/// Table 7-6, q_scale_type 1.
const NONLINEAR: [i32; 32] = [
    0, 1, 2, 3, 4, 5, 6, 7, 8, 10, 12, 14, 16, 18, 20, 22, 24, 28, 32, 36, 40, 44, 48, 52, 56, 64,
    72, 80, 88, 96, 104, 112,
];

/// What the model makes of a stream: the pictures in display order, and
/// the status bits the decoder should end with.
struct Decoded {
    frames: Vec<Frame>,
    status: u8,
    /// Motion codes of +16 read with f > 1 and a residual other than
    /// f - 1: those whose sign changes the vector after the wrap.
    plus16: usize,
}

thread_local! {
    /// `Decoded::plus16`, counted while `model` runs.
    static PLUS16: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Slices abandoned for corrupt data, and of them those abandoned for
    /// a run past the 64th coefficient, while `model` runs.
    static CORRUPT: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
}

/// The picture-level parameters.
#[derive(Clone, Copy, Default)]
struct Pic {
    ptype: u32,
    f: [[u32; 2]; 2],
    dcprec: u32,
    fpfd: bool,
    cmv: bool,
    qst: bool,
    ivlc: bool,
    alt: bool,
    structure: u32,
}

/// One block's coefficients, dequantised (7.4), mismatch controlled, and
/// inverse transformed.
#[allow(clippy::too_many_arguments)]
fn block(
    b: &mut Bits<'_>,
    intra: bool,
    cc: usize,
    pic: &Pic,
    qs: i32,
    wi: &[i32; 64],
    wn: &[i32; 64],
    dcp: &mut [i32; 3],
    scan: &[usize; 64],
    idct: &dyn Fn(&[i32; 64]) -> [i32; 64],
) -> Option<[i32; 64]> {
    let mut f = [0i32; 64];
    let mut n;
    let mut sum = 0i32;
    let sat = |v: i32| v.clamp(-2048, 2047);
    if intra {
        let size = if cc == 0 {
            b.vlc(mpeg2_vlc::DCL)?
        } else {
            b.vlc(mpeg2_vlc::DCC)?
        } as usize;
        let diff = if size == 0 {
            0
        } else {
            let v = b.get(size) as i32;
            let half = 1 << (size - 1);
            if v >= half { v } else { v + 1 - 2 * half }
        };
        dcp[cc] += diff;
        let dc = sat(dcp[cc] * (8 >> pic.dcprec));
        f[0] = dc;
        sum += dc;
        n = 1;
    } else {
        n = 0;
    }
    let table = if intra && pic.ivlc {
        mpeg2_vlc::DCT1
    } else {
        mpeg2_vlc::DCT0
    };
    let mut first = !intra;
    loop {
        let (run, level) = if first && b.peek(1) == 1 {
            b.get(1);
            let s = b.get(1);
            (0usize, if s == 1 { -1 } else { 1 })
        } else {
            match b.vlc(table)? {
                Dct::Eob => break,
                Dct::Esc => {
                    let run = b.get(6) as usize;
                    let l = b.get(12) as i32;
                    (run, if l >= 2048 { l - 4096 } else { l })
                }
                Dct::Rl(r, l) => {
                    let s = b.get(1);
                    (
                        usize::from(r),
                        if s == 1 { -i32::from(l) } else { i32::from(l) },
                    )
                }
            }
        };
        first = false;
        n += run;
        if n > 63 {
            CORRUPT.with(|c| c.set((c.get().0, c.get().1 + 1)));
            return None;
        }
        let at = scan[n];
        let v = if intra {
            level * wi[at] * qs * 2 / 32
        } else {
            (2 * level + level.signum()) * wn[at] * qs / 32
        };
        let v = sat(v);
        f[at] = v;
        sum += v;
        n += 1;
    }
    if sum & 1 == 0 {
        f[63] ^= 1;
    }
    Some(idct(&f))
}

/// A prediction block (7.6.4): `n` x `n` samples of plane `c` of `r`
/// at (x0, y0), half samples by the flags.
fn predict(r: &Frame, c: usize, x0: i32, y0: i32, hx: bool, hy: bool, n: usize) -> Vec<i32> {
    let s = r.stride(c);
    let at = |x: i32, y: i32| i32::from(r.p[c][y as usize * s + x as usize]);
    let mut out = Vec::with_capacity(n * n);
    for y in 0..n as i32 {
        for x in 0..n as i32 {
            let (px, py) = (x0 + x, y0 + y);
            out.push(match (hx, hy) {
                (false, false) => at(px, py),
                (true, false) => (at(px, py) + at(px + 1, py) + 1) >> 1,
                (false, true) => (at(px, py) + at(px, py + 1) + 1) >> 1,
                (true, true) => {
                    (at(px, py) + at(px + 1, py) + at(px, py + 1) + at(px + 1, py + 1) + 2) >> 2
                }
            });
        }
    }
    out
}

/// The three planes' prediction for macroblock (mx, my) from `r` with
/// the luminance vector (vx, vy) in half samples.
fn mc(r: &Frame, mx: usize, my: usize, vx: i32, vy: i32) -> [Vec<i32>; 3] {
    // DIV 2 for luminance; / 2 (toward zero) for chrominance first.
    let (cvx, cvy) = (vx / 2, vy / 2);
    [
        predict(
            r,
            0,
            (mx * 16) as i32 + (vx >> 1),
            (my * 16) as i32 + (vy >> 1),
            vx & 1 != 0,
            vy & 1 != 0,
            16,
        ),
        predict(
            r,
            1,
            (mx * 8) as i32 + (cvx >> 1),
            (my * 8) as i32 + (cvy >> 1),
            cvx & 1 != 0,
            cvy & 1 != 0,
            8,
        ),
        predict(
            r,
            2,
            (mx * 8) as i32 + (cvx >> 1),
            (my * 8) as i32 + (cvy >> 1),
            cvx & 1 != 0,
            cvy & 1 != 0,
            8,
        ),
    ]
}

/// Decodes a stream with `idct`, applying the decoder's own limits so
/// that its refusals and status bits are predicted too. `tw`, `th` are
/// the frame layout.
#[allow(clippy::too_many_lines)]
fn model(data: &[u8], idct: &dyn Fn(&[i32; 64]) -> [i32; 64], tw: usize, th: usize) -> Decoded {
    let scan = scans();
    let mut b = Bits { d: data, pos: 0 };
    let mut out = Decoded {
        frames: Vec::new(),
        status: 0,
        plus16: 0,
    };
    PLUS16.with(|c| c.set(0));
    CORRUPT.with(|c| c.set((0, 0)));
    let (mut hsize, mut vsize, mut prog) = (0usize, 0usize, true);
    let (mut seq_hdr, mut seq_ok) = (false, false);
    let mut wi = DEFAULT_INTRA;
    let mut wn = [16i32; 64];
    let mut pic = Pic::default();
    let (mut pic_ok, mut pce) = (false, false);
    let mut fwd: Option<Frame> = None;
    let mut bwd: Option<(Frame, bool)> = None; // and whether shown
    let mut cur: Option<Frame> = None;
    let mut cur_bad = false;
    let mut cur_anchor = false;
    let mut code = b.start_code();
    // Ends the picture being decoded, if any.
    let end_picture = |cur: &mut Option<Frame>,
                       cur_bad: bool,
                       cur_anchor: bool,
                       bwd: &mut Option<(Frame, bool)>,
                       out: &mut Decoded| {
        if let Some(f) = cur.take()
            && !cur_bad
        {
            if cur_anchor {
                *bwd = Some((f, false));
            } else {
                out.frames.push(f);
            }
        }
    };
    while let Some(c) = code {
        if cur.is_some() && (c == 0 || c > 0xAF) {
            end_picture(&mut cur, cur_bad, cur_anchor, &mut bwd, &mut out);
        }
        match c {
            0xB3 => {
                hsize = b.get(12) as usize;
                vsize = b.get(12) as usize;
                b.get(8);
                b.get(30);
                wi = DEFAULT_INTRA;
                wn = [16; 64];
                if b.get(1) == 1 {
                    for k in 0..64 {
                        wi[scan[0][k]] = b.get(8) as i32;
                    }
                }
                if b.get(1) == 1 {
                    for k in 0..64 {
                        wn[scan[0][k]] = b.get(8) as i32;
                    }
                }
                seq_hdr = true;
                seq_ok = false;
            }
            0xB5 => match b.get(4) {
                1 => {
                    b.get(8);
                    prog = b.get(1) == 1;
                    let cf = b.get(2);
                    hsize |= (b.get(2) as usize) << 12;
                    vsize |= (b.get(2) as usize) << 12;
                    if cf == 1 {
                        seq_ok = seq_hdr;
                    } else {
                        out.status |= 1;
                        seq_ok = false;
                    }
                    seq_hdr = false;
                }
                3 => {
                    for which in 0..4 {
                        if b.get(1) == 1 {
                            for k in 0..64 {
                                let v = b.get(8) as i32;
                                match which {
                                    0 => wi[scan[0][k]] = v,
                                    1 => wn[scan[0][k]] = v,
                                    _ => {}
                                }
                            }
                        }
                    }
                }
                5 | 9 | 10 => {
                    out.status |= 1;
                    seq_ok = false;
                    pic_ok = false;
                }
                8 => {
                    pic.f = [[b.get(4), b.get(4)], [b.get(4), b.get(4)]];
                    pic.dcprec = b.get(2);
                    pic.structure = b.get(2);
                    b.get(1);
                    pic.fpfd = b.get(1) == 1;
                    pic.cmv = b.get(1) == 1;
                    pic.qst = b.get(1) == 1;
                    pic.ivlc = b.get(1) == 1;
                    pic.alt = b.get(1) == 1;
                    pce = true;
                    if pic.structure != 3 {
                        out.status |= 1;
                        pic_ok = false;
                    }
                }
                _ => {}
            },
            0x00 => {
                b.get(10);
                pic.ptype = b.get(3);
                pce = false;
                cur_bad = false;
                if !seq_ok {
                    out.status |= 1;
                    pic_ok = false;
                } else {
                    pic_ok = matches!(pic.ptype, 1..=3);
                    if !pic_ok {
                        out.status |= 1;
                    }
                }
            }
            0xB7 => {
                if let Some((f, shown)) = bwd.take()
                    && !shown
                {
                    out.frames.push(f);
                }
                fwd = None;
            }
            0x01..=0xAF => {
                let mbw = hsize.div_ceil(16);
                let mbh = if prog {
                    vsize.div_ceil(16)
                } else {
                    2 * vsize.div_ceil(32)
                };
                if cur.is_none() {
                    if !(pic_ok && pce) {
                        code = b.start_code();
                        continue;
                    }
                    if mbw > 2 * tw || mbh > 2 * th {
                        out.status |= 4;
                        pic_ok = false;
                        code = b.start_code();
                        continue;
                    }
                    if (pic.ptype == 2 && bwd.is_none())
                        || (pic.ptype == 3 && (fwd.is_none() || bwd.is_none()))
                    {
                        out.status |= 16;
                        pic_ok = false;
                        code = b.start_code();
                        continue;
                    }
                    cur_anchor = pic.ptype != 3;
                    if cur_anchor {
                        if let Some((f, shown)) = bwd.take() {
                            if !shown {
                                out.frames.push(f.clone());
                            }
                            fwd = Some(f);
                        } else {
                            fwd = None;
                        }
                    }
                    cur = Some(Frame::new(hsize, vsize, mbw * 16, mbh * 16));
                } else if cur_bad {
                    code = b.start_code();
                    continue;
                }
                let ok = slice(
                    &mut b,
                    c,
                    &pic,
                    &wi,
                    &wn,
                    &scan,
                    idct,
                    cur.as_mut().expect("a picture"),
                    fwd.as_ref(),
                    bwd.as_ref().map(|(f, _)| f),
                    (mbw, mbh),
                );
                if let Err(bit) = ok {
                    if bit == 8 {
                        CORRUPT.with(|c| c.set((c.get().0 + 1, c.get().1)));
                    }
                    out.status |= bit;
                    cur_bad = true;
                    if cur_anchor {
                        fwd = None;
                        bwd = None;
                    }
                }
            }
            _ => {}
        }
        code = b.start_code();
    }
    end_picture(&mut cur, cur_bad, cur_anchor, &mut bwd, &mut out);
    if let Some((f, false)) = bwd {
        out.frames.push(f);
    }
    out.plus16 = PLUS16.with(std::cell::Cell::get);
    out
}

/// One slice (6.2.4 and 6.2.5), into `cur`. `Err` is the status bit.
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn slice(
    b: &mut Bits<'_>,
    code: u8,
    pic: &Pic,
    wi: &[i32; 64],
    wn: &[i32; 64],
    scan: &[[usize; 64]; 2],
    idct: &dyn Fn(&[i32; 64]) -> [i32; 64],
    cur: &mut Frame,
    fwd: Option<&Frame>,
    bwd: Option<&Frame>,
    (mbw, mbh): (usize, usize),
) -> Result<(), u8> {
    let row = usize::from(code) - 1;
    if row >= mbh {
        return Err(8);
    }
    let mut qsc = b.get(5) as i32;
    if qsc == 0 {
        return Err(8);
    }
    if b.peek(1) == 1 {
        b.get(9);
        while b.get(1) == 1 {
            b.get(8);
        }
    } else {
        b.get(1);
    }
    let reset = 128 << pic.dcprec;
    let mut dcp = [reset; 3];
    let mut pmv = [[0i32; 2]; 2];
    let (mut last_f, mut last_b) = (false, false);
    let mut pos: Option<(usize, usize)> = None;
    let qs = |qsc: i32| {
        if pic.qst {
            NONLINEAR[qsc as usize]
        } else {
            2 * qsc
        }
    };
    loop {
        if b.peek(23) == 0 {
            return Ok(());
        }
        let mut inc = 0usize;
        while b.peek(11) == 0b000_0000_1000 {
            b.get(11);
            inc += 33;
        }
        let v = b.vlc(mpeg2_vlc::MBA).ok_or(8u8)?;
        if v == 34 {
            return Err(8);
        }
        inc += usize::from(v);
        // Skipped macroblocks (7.6.6), then the coded one.
        let (mx, my) = match pos {
            None => {
                if inc > mbw {
                    return Err(8);
                }
                (inc - 1, row)
            }
            Some((px, py)) => {
                if inc > 1 && pic.ptype == 1 {
                    return Err(8);
                }
                let mut p = (px, py);
                for _ in 1..inc {
                    p = if p.0 + 1 == mbw {
                        (0, p.1 + 1)
                    } else {
                        (p.0 + 1, p.1)
                    };
                    if p.1 >= mbh {
                        return Err(8);
                    }
                    let (f, bw, vf, vb) = if pic.ptype == 2 {
                        pmv = [[0; 2]; 2];
                        (true, false, [0, 0], [0, 0])
                    } else {
                        (last_f, last_b, pmv[0], pmv[1])
                    };
                    dcp = [reset; 3];
                    let pred = combine(fwd, bwd, f, bw, p, vf, vb);
                    put(cur, p, false, &pred, &[None, None, None, None, None, None]);
                }
                let n = if p.0 + 1 == mbw {
                    (0, p.1 + 1)
                } else {
                    (p.0 + 1, p.1)
                };
                if n.1 >= mbh {
                    return Err(8);
                }
                n
            }
        };
        pos = Some((mx, my));
        let t = b
            .vlc(match pic.ptype {
                1 => mpeg2_vlc::MBT_I,
                2 => mpeg2_vlc::MBT_P,
                _ => mpeg2_vlc::MBT_B,
            })
            .ok_or(8u8)?;
        let (q, f, bw, p, intra) = (t & 16 != 0, t & 8 != 0, t & 4 != 0, t & 2 != 0, t & 1 != 0);
        if (f || bw) && !pic.fpfd && b.get(2) != 0b10 {
            return Err(2);
        }
        let dct_type = !pic.fpfd && (intra || p) && b.get(1) == 1;
        if q {
            qsc = b.get(5) as i32;
            if qsc == 0 {
                return Err(8);
            }
        }
        // Motion vectors (7.6.3.1), frame-based.
        for (s, pmv_s) in pmv.iter_mut().enumerate() {
            if !((s == 0 && (f || (intra && pic.cmv))) || (s == 1 && bw)) {
                continue;
            }
            for (t, pmv_st) in pmv_s.iter_mut().enumerate() {
                let fc = pic.f[s][t];
                let rsize = fc - 1;
                let mc = i32::from(b.vlc(mpeg2_vlc::MCODE).ok_or(8u8)?);
                let delta = if fc == 1 || mc == 0 {
                    mc
                } else {
                    let r = b.get(rsize as usize) as i32;
                    if mc == 16 && r != (1 << rsize) - 1 {
                        PLUS16.with(|c| c.set(c.get() + 1));
                    }
                    let d = ((mc.abs() - 1) << rsize) + r + 1;
                    if mc < 0 { -d } else { d }
                };
                let f16 = 16 << rsize;
                let mut v = *pmv_st + delta;
                if v < -f16 {
                    v += 2 * f16;
                }
                if v > f16 - 1 {
                    v -= 2 * f16;
                }
                *pmv_st = v;
            }
        }
        if intra && pic.cmv {
            b.get(1);
        }
        let cbp = if p {
            let c = b.vlc(mpeg2_vlc::CBP).ok_or(8u8)?;
            if c == 0 {
                return Err(8);
            }
            c
        } else if intra {
            63
        } else {
            0
        };
        if (intra && !pic.cmv) || (pic.ptype == 2 && !intra && !f) {
            pmv = [[0; 2]; 2];
        }
        if !intra {
            dcp = [reset; 3];
        }
        last_f = f;
        last_b = bw;
        // The blocks.
        let mut res: [Option<[i32; 64]>; 6] = [None; 6];
        for (i, r) in res.iter_mut().enumerate() {
            if cbp & (1 << (5 - i)) != 0 {
                let cc = if i < 4 { 0 } else { i - 3 };
                *r = Some(
                    block(
                        b,
                        intra,
                        cc,
                        pic,
                        qs(qsc),
                        wi,
                        wn,
                        &mut dcp,
                        &scan[usize::from(pic.alt)],
                        idct,
                    )
                    .ok_or(8u8)?,
                );
            }
        }
        let pred = if intra {
            [vec![0; 256], vec![0; 64], vec![0; 64]]
        } else {
            let fw = f || pic.ptype == 2;
            combine(fwd, bwd, fw, bw, (mx, my), pmv[0], pmv[1])
        };
        put(cur, (mx, my), dct_type, &pred, &res);
    }
}

/// The prediction of a macroblock: forward, backward, or their average
/// (7.6.7.1).
fn combine(
    fwd: Option<&Frame>,
    bwd: Option<&Frame>,
    f: bool,
    b: bool,
    (mx, my): (usize, usize),
    vf: [i32; 2],
    vb: [i32; 2],
) -> [Vec<i32>; 3] {
    let pf = f.then(|| mc(fwd.expect("a forward reference"), mx, my, vf[0], vf[1]));
    let pb = b.then(|| mc(bwd.expect("a backward reference"), mx, my, vb[0], vb[1]));
    match (pf, pb) {
        (Some(a), Some(c)) => {
            let avg = |x: &Vec<i32>, y: &Vec<i32>| {
                x.iter().zip(y).map(|(p, q)| (p + q + 1) >> 1).collect()
            };
            [avg(&a[0], &c[0]), avg(&a[1], &c[1]), avg(&a[2], &c[2])]
        }
        (Some(a), None) => a,
        (None, Some(c)) => c,
        (None, None) => panic!("a macroblock with no prediction"),
    }
}

/// Prediction plus residual (7.6.8), with the field DCT's row order
/// (6.1.3) for luminance.
fn put(
    cur: &mut Frame,
    (mx, my): (usize, usize),
    field: bool,
    pred: &[Vec<i32>; 3],
    res: &[Option<[i32; 64]>; 6],
) {
    for (i, r) in res.iter().enumerate() {
        for y in 0..8 {
            for x in 0..8 {
                let v = r.map_or(0, |r| r[y * 8 + x]);
                let (c, px, py) = if i < 4 {
                    let py = if field {
                        2 * y + i / 2
                    } else {
                        8 * (i / 2) + y
                    };
                    (0, 8 * (i % 2) + x, py)
                } else {
                    (i - 3, x, y)
                };
                let pw = if c == 0 { 16 } else { 8 };
                let p = pred[c][py * pw + px];
                let s = cur.stride(c);
                let (bx, by) = if c == 0 {
                    (mx * 16, my * 16)
                } else {
                    (mx * 8, my * 8)
                };
                cur.p[c][(by + py) * s + bx + px] = (p + v).clamp(0, 255) as u8;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// The corpus
// ---------------------------------------------------------------------------

fn stream(name: &str) -> Vec<u8> {
    let dir = repo("testdata/ip/mpeg2");
    let m2v = dir.join(format!("{name}.m2v"));
    let p = if m2v.exists() {
        m2v
    } else {
        dir.join(format!("{name}.m1v"))
    };
    fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

fn ffmpeg_frames(name: &str, like: &[Frame]) -> Vec<Vec<u8>> {
    let p = repo(&format!("testdata/ip/mpeg2/{name}.yuv"));
    let raw = fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
    let n = like.first().map_or(0, |f| f.i420().len());
    assert_eq!(
        raw.len(),
        n * like.len(),
        "{name}: ffmpeg's decode is not the model's frame count"
    );
    raw.chunks(n).map(<[u8]>::to_vec).collect()
}

const DECODES: [&str; 9] = [
    "ip_64x48",
    "ipb_64x48",
    "vlc1_alt_48x32",
    "nlq_dc10_48x32",
    "ildct_64x48",
    "pan_64x48",
    "pan16_64x48",
    "odd_40x24",
    "matrix_48x32",
];

/// The largest difference allowed from ffmpeg at any sample, and the
/// least PSNR of a picture against ffmpeg's. The drift between two IDCTs
/// grows along a GOP; the figures measured are printed.
const FFMPEG_TOLERANCE: u32 = 3;
const FFMPEG_PSNR: f64 = 50.0;

fn psnr(a: &[u8], b: &[u8]) -> f64 {
    let se: f64 = a
        .iter()
        .zip(b)
        .map(|(x, y)| {
            let d = f64::from(*x) - f64::from(*y);
            d * d
        })
        .sum();
    if se == 0.0 {
        return 99.0;
    }
    10.0 * (255.0 * 255.0 * a.len() as f64 / se).log10()
}

/// The model against ffmpeg on every stream; and the model with the real
/// IDCT against the model with `idct8`'s, which is the drift a
/// conforming IDCT may show. No simulation.
///
/// Would catch: any misreading of H.262 in the model — a table, a scan,
/// a quantiser formula, the vector arithmetic, the skipped macroblocks,
/// display order — since each moves whole blocks far beyond the
/// tolerance. Would not catch: a difference smaller than the tolerance.
#[test]
fn model_is_within_tolerance_of_ffmpeg() {
    for name in DECODES {
        let m = model(&stream(name), &idct_model, 4, 4);
        assert_eq!(m.status, 0, "{name}: status {:#x}", m.status);
        let real = model(&stream(name), &idct_reference, 4, 4);
        let ff = ffmpeg_frames(name, &m.frames);
        let mut worst = (0u32, 99.0f64, 0u32);
        for (k, (f, g)) in m.frames.iter().zip(&ff).enumerate() {
            let a = f.i420();
            let (w, d, n) = compare(&a, g);
            let p = psnr(&a, g);
            let (rw, _, _) = compare(&a, &real.frames[k].i420());
            println!(
                "{name} #{k}: idct8 vs ffmpeg max {w}, {d} of {n} differ, {p:.1} dB; vs the real IDCT max {rw}"
            );
            worst = (worst.0.max(w), worst.1.min(p), worst.2.max(rw));
        }
        println!(
            "{name}: {} frames; from ffmpeg at most {} ({:.1} dB at worst); from the real IDCT at most {}",
            m.frames.len(),
            worst.0,
            worst.1,
            worst.2
        );
        assert!(
            worst.0 <= FFMPEG_TOLERANCE && worst.1 >= FFMPEG_PSNR,
            "{name}: {worst:?}"
        );
        // The one stream made to hold a motion code of +16 whose sign
        // matters must still hold one, or `fault_plus_16_as_minus_16`
        // proves nothing.
        if name == "pan16_64x48" {
            assert!(m.plus16 > 0, "{name}: no motion code of +16 that matters");
        }
    }
}

// ---------------------------------------------------------------------------
// The RTL
// ---------------------------------------------------------------------------

const LAYOUT: Layout = Layout { tw: 2, th: 2 };

fn mpeg2_design(patches: &[Patch<'_>]) -> &'static reticle::ir::Design {
    let tw = LAYOUT.tw.to_string();
    let th = LAYOUT.th.to_string();
    design(&PKGS, "mpeg2_dec", patches, &[("TW", &tw), ("TH", &th)])
}

struct Run {
    shown: Vec<(u32, u32, Vec<u8>)>,
    status: u64,
    cycles: u64,
    read_words: u64,
}

/// Feeds `data` and reads each offered picture out of memory as a display
/// would, until nothing has moved for a while.
fn run(design: &'static reticle::ir::Design, data: &[u8], drive: Drive) -> Result<Run, String> {
    const QUIET: u64 = 30_000;
    let mut sim = Sim::new(design);
    let mut rng = Rng(drive.seed | 1);
    for (n, w) in [
        ("in_byte", 8),
        ("in_valid", 1),
        ("in_last", 1),
        ("cmd_ready", 2),
        ("wr_ready", 2),
        ("rd_valid", 2),
        ("rd_data", 32),
        ("rd_last", 2),
        ("disp_ready", 1),
        ("rel_valid", 1),
        ("rel_frame", 4),
    ] {
        sim.set(n, w, 0);
    }
    sim.set("rst_n", 1, 0);
    sim.step();
    sim.set("rst_n", 1, 1);
    let mut mem = Memory::default();
    let mut out = Run {
        shown: Vec::new(),
        status: 0,
        cycles: 0,
        read_words: 0,
    };
    let (mut fed, mut now, mut last_moved) = (0usize, 0u64, 0u64);
    let mut on_screen: Option<u32> = None;
    let mut give_back: Option<u32> = None;
    loop {
        let iv = fed < data.len() && !rng.chance(drive.stall);
        sim.set("in_valid", 1, u64::from(iv));
        sim.set("in_byte", 8, u64::from(data[fed.min(data.len() - 1)]));
        sim.set("in_last", 1, u64::from(fed + 1 == data.len()));
        let ports = memory_inputs(&mut sim, &mut mem, &mut rng, drive, now, LAYOUT)?;
        let dr = !rng.chance(drive.stall);
        sim.set("disp_ready", 1, u64::from(dr));
        sim.set("rel_valid", 1, u64::from(give_back.is_some()));
        sim.set("rel_frame", 4, u64::from(give_back.unwrap_or(0)));
        give_back = None;
        let took = iv && sim.get("in_ready") != 0;
        let read_before = mem.read_words;
        if memory_outputs(&mut sim, &mut mem, &ports, drive, now)? || mem.read_words != read_before
        {
            last_moved = now;
        }
        if sim.get("cmd_valid") != 0 {
            last_moved = now;
        }
        if dr && sim.get("disp_valid") != 0 {
            let slot = sim.get("disp_frame") as u32;
            let poc = sim.get("disp_poc") as u32;
            let (w, h) = (sim.get("disp_w") as u32, sim.get("disp_h") as u32);
            let mut pic = Vec::new();
            for (c, (pw, ph)) in [
                (w, h),
                (w.div_ceil(2), h.div_ceil(2)),
                (w.div_ceil(2), h.div_ceil(2)),
            ]
            .iter()
            .enumerate()
            {
                pic.extend(
                    mem.plane(LAYOUT, slot, c, *pw, *ph)
                        .map_err(|e| format!("picture {}: {e}", out.shown.len()))?,
                );
            }
            out.shown.push((slot, poc, pic));
            out.cycles = now;
            give_back = on_screen.replace(slot);
            last_moved = now;
        }
        sim.step();
        now += 1;
        if took {
            fed += 1;
            last_moved = now;
        }
        if now - last_moved > QUIET {
            break;
        }
        if now > 100_000_000 {
            return Err("ran for a hundred million cycles".into());
        }
    }
    out.status = sim.get("status");
    out.read_words = mem.read_words;
    if fed < data.len() {
        let mut state = String::new();
        for n in [
            "st",
            "wcount",
            "d_v",
            "r_ph",
            "r_go",
            "r_b",
            "r_r",
            "d_pat",
            "d_intra",
            "o_valid",
            "wr_rr",
            "mc_busy",
            "pic_act",
            "disp_valid",
            "free_slot",
            "mx",
            "my",
            "bk",
            "blk_inflight",
        ] {
            state.push_str(&format!(" {n}={}", sim.get(n)));
        }
        return Err(format!(
            "only {fed} of {} bytes were taken, {} pictures shown, status {:#04x}; inside:{state}",
            data.len(),
            out.shown.len(),
            out.status
        ));
    }
    Ok(out)
}

/// Runs `name` and compares every picture, in display order.
fn check(design: &'static reticle::ir::Design, name: &str, drive: Drive) -> Result<Run, String> {
    let data = stream(name);
    let want = model(&data, &idct_model, LAYOUT.tw as usize, LAYOUT.th as usize);
    let ff = ffmpeg_frames(name, &want.frames);
    let got = run(design, &data, drive).map_err(|e| format!("{name}: {e}"))?;
    if got.shown.len() != want.frames.len() {
        return Err(format!(
            "{name}: {} pictures shown, the model decodes {}; status {:#04x}",
            got.shown.len(),
            want.frames.len(),
            got.status
        ));
    }
    let mut worst = (0u32, 99.0f64);
    for (k, ((_, poc, g), w)) in got.shown.iter().zip(&want.frames).enumerate() {
        let wv = w.i420();
        if *g != wv {
            let at = g.iter().zip(&wv).position(|(a, b)| a != b).unwrap_or(0);
            return Err(format!(
                "{name} #{k} (poc {poc}): sample {at} of the I420 picture is {}, the model says {}",
                g[at], wv[at]
            ));
        }
        let (fw, _, _) = compare(g, &ff[k]);
        worst = (worst.0.max(fw), worst.1.min(psnr(g, &ff[k])));
    }
    if worst.0 > FFMPEG_TOLERANCE || worst.1 < FFMPEG_PSNR {
        return Err(format!("{name}: {worst:?} from ffmpeg"));
    }
    if got.status != u64::from(want.status) {
        return Err(format!(
            "{name}: status {:#04x}, the model says {:#04x}",
            got.status, want.status
        ));
    }
    println!(
        "{name}: {} pictures equal to the model, within {} of ffmpeg ({:.1} dB at worst), the last \
         offered at cycle {}, {} reference words read",
        got.shown.len(),
        worst.0,
        worst.1,
        got.cycles,
        got.read_words
    );
    Ok(got)
}

/// Every stream that decodes, through the RTL, with the input, both memory
/// ports and the display holding back three cycles in ten.
///
/// Would catch: anything in the parser, the VLC tables, the inverse
/// quantiser, the IDCT, motion vectors, the prediction fetch and
/// interpolation, the averaging, field DCT row order, skipped
/// macroblocks, reference slots or display order that reaches a sample;
/// a picture offered before its last row is written; a reference read
/// before it was written (the memory refuses it). Would not catch: what
/// ffmpeg's encoder never writes — concealment vectors, slices that
/// start mid-row, a macroblock_escape — nor timing on a part.
#[test]
fn mpeg2_dec_decodes_the_corpus() {
    let d = mpeg2_design(&[]);
    let results = jobs::map(&DECODES, |name| check(d, name, STALLING).map(|_| ()));
    for r in results {
        r.unwrap_or_else(|e| panic!("{e}"));
    }
}

/// Cycles a macroblock with nothing held back and a read latency of 12:
/// printed, not asserted (a count of cycles, never a time).
#[test]
fn mpeg2_dec_cycles_a_macroblock() {
    let d = mpeg2_design(&[]);
    for name in ["ip_64x48", "ipb_64x48", "pan_64x48"] {
        let got = check(d, name, Drive { stall: 0, ..STEADY }).unwrap_or_else(|e| panic!("{e}"));
        let mbs = got.shown.len() as u64 * 12;
        println!(
            "{name}: {mbs} macroblocks, the last picture offered at cycle {}: {} cycles a macroblock",
            got.cycles,
            got.cycles / mbs
        );
    }
}

/// A stream whose first picture coding extension says "top field"
/// (picture_structure 01): every picture of it a field picture as far as
/// the decoder can tell.
fn field_picture_stream() -> Vec<u8> {
    let mut d = stream("ip_64x48");
    let mut i = 0;
    while i + 8 < d.len() {
        if d[i..i + 4] == [0, 0, 1, 0xB5] && d[i + 4] >> 4 == 8 {
            // picture_structure is bits 1:0 of the extension's fourth byte
            // after the start code (f_codes 16 bits, dc precision 2 bits).
            d[i + 6] = (d[i + 6] & 0xFC) | 0x01;
        }
        i += 1;
    }
    d
}

/// Field prediction (status bit 1), MPEG-1 and 4:2:2 (bit 0), field
/// pictures (bit 0): each raises its bit and shows nothing that the model
/// does not.
#[test]
fn mpeg2_dec_refuses_what_it_does_not_decode() {
    let d = mpeg2_design(&[]);
    let cases: Vec<(&str, Vec<u8>, u64)> = vec![
        ("ilme_64x48", stream("ilme_64x48"), 2),
        ("mpeg1_64x48", stream("mpeg1_64x48"), 1),
        ("yuv422_64x48", stream("yuv422_64x48"), 1),
        ("field pictures", field_picture_stream(), 1),
    ];
    let results = jobs::map(&cases, |(name, data, bit)| {
        let want = model(data, &idct_model, LAYOUT.tw as usize, LAYOUT.th as usize);
        let got = run(d, data, STEADY).map_err(|e| format!("{name}: {e}"))?;
        if got.status & bit == 0 || got.status != u64::from(want.status) {
            return Err(format!(
                "{name}: status {:#04x}, the model {:#04x}, want bit {bit:#x}",
                got.status, want.status
            ));
        }
        if got.shown.len() != want.frames.len() {
            return Err(format!(
                "{name}: {} shown, the model {}",
                got.shown.len(),
                want.frames.len()
            ));
        }
        for (k, ((_, _, g), w)) in got.shown.iter().zip(&want.frames).enumerate() {
            if *g != w.i420() {
                return Err(format!("{name}: picture {k} differs from the model"));
            }
        }
        Ok(format!(
            "{name}: status {:#04x}, {} pictures shown (the model agrees)",
            got.status,
            got.shown.len()
        ))
    });
    for r in results {
        println!("{}", r.unwrap_or_else(|e| panic!("{e}")));
    }
}

/// A run past the 64th coefficient (corrupt data, which 7.2.2.1's
/// syntax cannot hold), made by flipping one bit of `ip_64x48`'s first
/// I picture: bits 440 and 443 of the file, two flips after which the
/// model abandons a slice for that reason and no other (it asserts so).
/// The RTL must refuse each with status bit 3 and show exactly what the
/// model shows: the rest of the stream decodes, and the P pictures
/// after the damaged I picture are refused with bit 4.
///
/// Would catch: the run not refused, where the block carrying on changes
/// what is shown (bit 443 does: found by trying the fault below on each
/// such flip in turn; at bit 440 the damaged block fails anyway a code
/// later); a macroblock abandoned at a damaged block left unfinished,
/// which stops the decoder (both bits); the damaged picture offered.
/// Would not catch: one code more or less consumed after the run, which
/// the search for the next start code hides unless that code holds it.
#[test]
fn mpeg2_dec_refuses_a_run_past_the_block() {
    for r in run_past_the_block(&[]) {
        println!("{}", r.unwrap_or_else(|e| panic!("{e}")));
    }
}

/// `mpeg2_dec_refuses_a_run_past_the_block`'s two streams through the
/// RTL with `patches`.
fn run_past_the_block(patches: &[Patch<'_>]) -> Vec<Result<String, String>> {
    let clean = stream("ip_64x48");
    let d = mpeg2_design(patches);
    [440usize, 443]
        .iter()
        .map(|&bit| {
            let mut data = clean.clone();
            data[bit / 8] ^= 0x80 >> (bit % 8);
            let want = model(&data, &idct_model, LAYOUT.tw as usize, LAYOUT.th as usize);
            let (slices, far) = CORRUPT.with(std::cell::Cell::get);
            assert!(
                far > 0 && far == slices && want.status & 8 != 0,
                "bit {bit}: the model abandons {slices} slice(s), {far} for a run past the block"
            );
            let got = run(d, &data, STALLING).map_err(|e| format!("bit {bit}: {e}"))?;
            if got.status != u64::from(want.status) {
                return Err(format!(
                    "bit {bit}: status {:#04x}, the model {:#04x}",
                    got.status, want.status
                ));
            }
            if got.shown.len() != want.frames.len() {
                return Err(format!(
                    "bit {bit}: {} pictures shown, the model {}",
                    got.shown.len(),
                    want.frames.len()
                ));
            }
            for (k, ((_, _, g), w)) in got.shown.iter().zip(&want.frames).enumerate() {
                if *g != w.i420() {
                    return Err(format!("bit {bit}: picture {k} differs from the model"));
                }
            }
            Ok(format!(
                "bit {bit} flipped: status {:#04x}, {} pictures shown (the model agrees)",
                got.status,
                got.shown.len()
            ))
        })
        .collect()
}

/// The committed decodes against what the ffmpeg here writes. Skips
/// without ffmpeg.
#[test]
fn ffmpeg_decodes_the_corpus_as_committed() {
    if !have_ffmpeg() {
        println!("ffmpeg is not installed: the committed decodes are compared without it");
        return;
    }
    for name in DECODES {
        let o = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-nostdin", "-i"])
            .arg(repo(&format!("testdata/ip/mpeg2/{name}.m2v")))
            .args(["-f", "rawvideo", "-pix_fmt", "yuv420p", "-"])
            .output()
            .expect("ffmpeg runs");
        let committed =
            fs::read(repo(&format!("testdata/ip/mpeg2/{name}.yuv"))).expect("committed");
        assert_eq!(o.stdout.len(), committed.len(), "{name}");
        let (worst, differ, n) = compare(&o.stdout, &committed);
        println!("{name}: this ffmpeg within {worst} of the committed decode ({differ} of {n})");
        assert!(worst <= 1, "{name}");
    }
}

// ---------------------------------------------------------------------------
// Deliberate faults
// ---------------------------------------------------------------------------

fn fault(what: &str, name: &str, patch: Patch<'_>) {
    let d = mpeg2_design(&[patch]);
    match check(d, name, STEADY) {
        Ok(_) => panic!("{what}: {name} still decodes"),
        Err(e) => println!("{what}: {e}"),
    }
}

/// Mismatch control left out: F[7][7] never toggled.
#[test]
fn fault_no_mismatch_control() {
    fault(
        "no mismatch control",
        "ipb_64x48",
        ("mpeg2_dec.v", "blk_mm <= ~iq_par;", "blk_mm <= 1'b0;"),
    );
}

/// The chrominance vector halved with DIV (toward minus infinity), as the
/// luminance one is, instead of / (toward zero).
#[test]
fn fault_chroma_vector_rounded_down() {
    fault(
        "chroma vector DIV 2",
        "pan_64x48",
        (
            "mpeg2_mc.v",
            "wire signed [13:0] cvx = (svx + {13'd0, svx[13]}) >>> 1;",
            "wire signed [13:0] cvx = svx >>> 1;",
        ),
    );
}

/// The bidirectional average rounded down.
#[test]
fn fault_average_rounded_down() {
    fault(
        "(a + b) >> 1",
        "ipb_64x48",
        (
            "mpeg2_mc.v",
            "u = ({1'b0, o_old[8*j +: 8]} + {1'b0, outrow[8*j +: 8]} + 9'd1) >> 1;",
            "u = ({1'b0, o_old[8*j +: 8]} + {1'b0, outrow[8*j +: 8]}) >> 1;",
        ),
    );
}

/// Field DCT's rows written as frame rows.
#[test]
fn fault_field_dct_as_frame() {
    fault(
        "dct_type ignored",
        "ildct_64x48",
        (
            "mpeg2_dec.v",
            "wire [3:0]  p_row   = r_lum ? (d_dct ? {r_r, r_b[1]} : {r_b[1], r_r}) : {1'b0, r_r};",
            "wire [3:0]  p_row   = r_lum ? {r_b[1], r_r} : {1'b0, r_r};",
        ),
    );
}

/// motion_code +16 taken as -16, as the decoder took it until the sign
/// was read from the code's last bit (`mcode` is five bits, and both are
/// 5'b10000). Differs after the wrap only with f > 1 and a residual other
/// than f - 1, which `pan16_64x48` was made to hold.
#[test]
fn fault_plus_16_as_minus_16() {
    fault(
        "+16 as -16",
        "pan16_64x48",
        (
            "mpeg2_dec.v",
            "mvneg <= mcode[4] & ~((mcode == 5'b10000) & ~peek[21]);",
            "mvneg <= mcode[4];",
        ),
    );
}

/// A run past the 64th coefficient not refused: its level placed where
/// the run wraps to and the block carried on.
#[test]
fn fault_run_past_the_block_taken() {
    let patch = (
        "mpeg2_dec.v",
        "ac_far <= t_esc ? esc_far : run_far;",
        "ac_far <= 1'b0;",
    );
    let errs: Vec<String> = run_past_the_block(&[patch])
        .into_iter()
        .filter_map(Result::err)
        .collect();
    assert!(
        !errs.is_empty(),
        "a run past the block taken: still decodes as the model"
    );
    println!("a run past the block taken: {}", errs.join("; "));
}

/// The blocks after a damaged one left unsent, as the decoder was until
/// 10 December 2026: the reconstruction waits for them and the picture
/// never ends.
#[test]
fn fault_abandoned_macroblock_left_unfinished() {
    let patch = (
        "mpeg2_dec.v",
        "bk <= bk + 3'd1;\n                st <= S_BLK;",
        "bk <= bk + 3'd1;\n                st <= pic_bad ? S_ERR : S_BLK;",
    );
    let errs: Vec<String> = run_past_the_block(&[patch])
        .into_iter()
        .filter_map(Result::err)
        .collect();
    assert!(
        !errs.is_empty(),
        "an abandoned macroblock left unfinished: still decodes as the model"
    );
    println!(
        "an abandoned macroblock left unfinished: {}",
        errs.join("; ")
    );
}
