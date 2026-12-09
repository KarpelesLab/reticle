//! `ip/video/jpeg_dec`: the baseline JPEG decoder, simulated end to end.
//!
//! JPEG bytes go into `jpeg_dec`; every sample of every picture it offers
//! is read back out of a memory behind its `sdram_burst` port, through the
//! frame layout, at the moment it is offered, and compared three ways:
//!
//! 1. **bit for bit** with the model below, a baseline decoder written
//!    here from T.81 whose inverse DCT is `idct8`'s model (`tests/dct8`);
//!    T.81 fixes everything but the IDCT's arithmetic, so a sample that
//!    differs is a decoder defect;
//! 2. **within 1** of the same model with the real-number IDCT of H.262
//!    Annex A (which is T.81 A.3.3's) rounded: what a conforming IDCT may
//!    differ by, since `idct8`'s peak error is 1 and the level shift and
//!    clamp cannot widen it;
//! 3. **within a stated tolerance** of ffmpeg's decode, committed beside
//!    each image (`testdata/ip/jpeg/*.yuv`, made by `make.sh`): ffmpeg's
//!    IDCT is its own approximation, not `idct8`'s and not the real one,
//!    so ffmpeg's samples and a conforming decoder's differ by small
//!    amounts. The tolerance is `FFMPEG_TOLERANCE`, and the figures are
//!    printed. ffmpeg is independent of everything here: a misreading of
//!    T.81 that the model and the RTL share shows against it as a
//!    difference far larger than an IDCT's.
//!
//! | Test | What it proves |
//! |------|----------------|
//! | `model_is_within_tolerance_of_ffmpeg` | the model against ffmpeg on every image of the corpus, and the real-IDCT model within 1 of `idct8`'s; no simulation |
//! | `jpeg_dec_decodes_the_corpus` | the RTL on all fifteen images, all three comparisons, the input, memory and display stalling |
//! | `jpeg_dec_cycles_a_block` | prints the rate, counted in cycles |
//! | `jpeg_dec_decodes_motion_jpeg` | four frames of ffmpeg's Motion JPEG, offered in order, slots given back |
//! | `jpeg_dec_decodes_what_mjpeg_enc_writes` | the files `ip/video/mjpeg_enc` writes in simulation (its own test holds it to them byte for byte) |
//! | `jpeg_dec_refuses_what_it_does_not_decode` | progressive, arithmetic, 12-bit, lossless, 4:1:1 and three-scan images: the status bit each should raise, nothing shown, and the image after each decoded |
//! | `jpeg_dec_refuses_a_picture_too_large` | the layout check, at a small `TW` and `TH` |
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

use std::fs;

use dct8::{
    Drive, Layout, Memory, Patch, Rng, STALLING, STEADY, Sim, compare, design, have_ffmpeg,
    idct_model, idct_reference, memory_inputs, memory_outputs, repo,
};

const PKGS: [&str; 2] = ["ip/video/dct8_common", "ip/video/jpeg_dec"];

// ---------------------------------------------------------------------------
// The model: a baseline decoder written from T.81
// ---------------------------------------------------------------------------

/// A decoded picture, cropped as ffmpeg crops it: luma `w` x `h`, chroma
/// at its own size (ceil(w/2) for a halved dimension).
#[derive(Clone, Debug, PartialEq)]
struct Picture {
    w: u32,
    h: u32,
    /// 0 grey, 1 4:2:0, 2 4:2:2, 3 4:4:4, as `disp_fmt` says.
    fmt: u8,
    planes: Vec<(u32, u32, Vec<u8>)>,
}

/// What the model makes of one image: a picture, or the status bits the
/// decoder should raise in refusing it.
#[derive(Clone, Debug)]
enum Outcome {
    Picture(Picture),
    Refused(u8),
}

/// A Huffman table in the form F.2.2.3 decodes with.
#[derive(Clone, Default)]
struct Huff {
    maxcode: [i32; 17],
    valptr: [i32; 17],
    mincode: [i32; 17],
    vals: Vec<u8>,
}

impl Huff {
    /// C.2's code sizes and codes, and F.15's tables, from DHT's form.
    fn new(bits: &[u8; 16], vals: &[u8]) -> Huff {
        let mut h = Huff {
            maxcode: [-1; 17],
            vals: vals.to_vec(),
            ..Huff::default()
        };
        let (mut code, mut k) = (0i32, 0i32);
        for l in 1..=16 {
            let n = i32::from(bits[l - 1]);
            if n > 0 {
                h.valptr[l] = k;
                h.mincode[l] = code;
                code += n;
                k += n;
                h.maxcode[l] = code - 1;
            }
            code <<= 1;
        }
        h
    }
}

/// The bits of an entropy-coded segment, stuffing removed (F.2.2.5),
/// ending at a marker.
struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
    acc: u32,
    n: u32,
    marker: Option<u8>,
}

impl Bits<'_> {
    fn bit(&mut self) -> Option<u32> {
        if self.n == 0 {
            if self.marker.is_some() || self.pos >= self.data.len() {
                return None;
            }
            let b = self.data[self.pos];
            self.pos += 1;
            if b == 0xFF {
                let mut b2 = *self.data.get(self.pos)?;
                while b2 == 0xFF {
                    self.pos += 1;
                    b2 = *self.data.get(self.pos)?;
                }
                self.pos += 1;
                if b2 != 0 {
                    self.marker = Some(b2);
                    return None;
                }
            }
            self.acc = u32::from(b);
            self.n = 8;
        }
        self.n -= 1;
        Some((self.acc >> self.n) & 1)
    }

    fn receive(&mut self, s: u32) -> Option<i32> {
        let mut v = 0i32;
        for _ in 0..s {
            v = (v << 1) | self.bit()? as i32;
        }
        Some(v)
    }

    /// F.2.2.3's DECODE.
    fn decode(&mut self, h: &Huff) -> Option<u8> {
        let mut code = self.bit()? as i32;
        let mut l = 1;
        while code > h.maxcode[l] {
            l += 1;
            if l > 16 {
                return None;
            }
            code = (code << 1) | self.bit()? as i32;
        }
        h.vals
            .get((h.valptr[l] + code - h.mincode[l]) as usize)
            .copied()
    }

    /// Skips to the marker (the rest of the byte is padding).
    fn skip_to_marker(&mut self) -> Option<u8> {
        self.n = 0;
        while self.marker.is_none() {
            if self.bit().is_none() && self.marker.is_none() {
                return None;
            }
        }
        self.marker.take()
    }
}

/// F.2.2.1's EXTEND.
fn extend(v: i32, s: u32) -> i32 {
    if s == 0 {
        0
    } else if v < (1 << (s - 1)) {
        v - (1 << s) + 1
    } else {
        v
    }
}

/// T.81 Figure A.6: the natural position of zig-zag position k.
fn zigzag() -> [usize; 64] {
    let mut z = [0usize; 64];
    let (mut v, mut u) = (0i32, 0i32);
    for item in &mut z {
        *item = (v * 8 + u) as usize;
        if (u + v) % 2 == 0 {
            if u == 7 {
                v += 1;
            } else if v == 0 {
                u += 1;
            } else {
                u += 1;
                v -= 1;
            }
        } else if v == 7 {
            u += 1;
        } else if u == 0 {
            v += 1;
        } else {
            u -= 1;
            v += 1;
        }
    }
    z
}

/// The frame header's component.
#[derive(Clone, Copy, Default)]
struct Comp {
    id: u8,
    h: u32,
    v: u32,
    tq: usize,
    td: usize,
    ta: usize,
}

/// Decodes every image of `data` with `idct`, applying the decoder's own
/// limits, so that a refusal is predicted with its status bits. `tw`,
/// `th` are the layout the picture must fit.
fn model(data: &[u8], idct: &dyn Fn(&[i32; 64]) -> [i32; 64], tw: u32, th: u32) -> Vec<Outcome> {
    let zz = zigzag();
    let mut out = Vec::new();
    let mut i = 0usize;
    let mut q = [[0i32; 64]; 4];
    let mut dc: [Option<Huff>; 2] = [None, None];
    let mut actab: [Option<Huff>; 2] = [None, None];
    // Per image.
    let mut refused: u8 = 0;
    let mut in_image = false;
    let mut frame: Option<(u32, u32, Vec<Comp>)> = None;
    let mut dri = 0u32;
    let mut picture: Option<Picture> = None;
    let rd16 = |d: &[u8], p: usize| (u32::from(d[p]) << 8) | u32::from(d[p + 1]);
    while i + 1 < data.len() {
        if data[i] != 0xFF {
            i += 1;
            continue;
        }
        let m = data[i + 1];
        i += 2;
        match m {
            0xFF => {
                i -= 1;
                continue;
            }
            0xD8 => {
                in_image = true;
                refused = 0;
                frame = None;
                dri = 0;
                picture = None;
                continue;
            }
            0xD9 => {
                if in_image {
                    if refused != 0 {
                        out.push(Outcome::Refused(refused));
                    } else if let Some(p) = picture.take() {
                        out.push(Outcome::Picture(p));
                    }
                }
                in_image = false;
                continue;
            }
            0x00 | 0x01 | 0xD0..=0xD7 => continue,
            _ => {}
        }
        let len = rd16(data, i) as usize;
        let seg = &data[i + 2..i + len];
        i += len;
        if refused != 0 {
            continue;
        }
        match m {
            0xC2 | 0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCC..=0xCF => refused |= 1,
            0xDB => {
                let mut p = 0;
                while p < seg.len() {
                    if seg[p] >> 4 != 0 {
                        refused |= 2;
                        break;
                    }
                    let t = usize::from(seg[p] & 3);
                    for k in 0..64 {
                        q[t][zz[k]] = i32::from(seg[p + 1 + k]);
                    }
                    p += 65;
                }
            }
            0xC4 => {
                let mut p = 0;
                while p < seg.len() {
                    let (tc, th_) = (seg[p] >> 4, usize::from(seg[p] & 15));
                    if tc > 1 || th_ > 1 {
                        refused |= 4;
                        break;
                    }
                    let mut bits = [0u8; 16];
                    bits.copy_from_slice(&seg[p + 1..p + 17]);
                    let n: usize = bits.iter().map(|b| usize::from(*b)).sum();
                    let h = Huff::new(&bits, &seg[p + 17..p + 17 + n]);
                    if tc == 0 {
                        dc[th_] = Some(h);
                    } else {
                        actab[th_] = Some(h);
                    }
                    p += 17 + n;
                }
            }
            0xDD => dri = rd16(seg, 0),
            0xC0 | 0xC1 => {
                if seg[0] != 8 {
                    refused |= 2;
                    continue;
                }
                let (y, x, nf) = (rd16(seg, 1), rd16(seg, 3), seg[5]);
                let comps: Vec<Comp> = (0..usize::from(nf))
                    .map(|c| Comp {
                        id: seg[6 + 3 * c],
                        h: u32::from(seg[7 + 3 * c] >> 4),
                        v: u32::from(seg[7 + 3 * c] & 15),
                        tq: usize::from(seg[8 + 3 * c] & 3),
                        ..Comp::default()
                    })
                    .collect();
                // Every factor 1 or 2, Cb as Cr, luma at least as dense as
                // chroma, and not 4:4:0.
                let ok = x != 0
                    && y != 0
                    && (nf == 1
                        || (nf == 3
                            && comps
                                .iter()
                                .all(|c| matches!(c.h, 1 | 2) && matches!(c.v, 1 | 2))
                            && (comps[1].h, comps[1].v) == (comps[2].h, comps[2].v)
                            && comps[1].h <= comps[0].h
                            && comps[1].v <= comps[0].v
                            && !(comps[1].h == comps[0].h && comps[1].v != comps[0].v)));
                if ok {
                    frame = Some((x, y, comps));
                } else {
                    refused |= 4;
                }
            }
            0xDA => {
                let Some((x, y, mut comps)) = frame.clone() else {
                    refused |= 4;
                    continue;
                };
                let ns = usize::from(seg[0]);
                if ns != comps.len() || picture.is_some() {
                    refused |= 4;
                    continue;
                }
                for (c, comp) in comps.iter_mut().enumerate() {
                    if seg[1 + 2 * c] != comp.id
                        || seg[2 + 2 * c] >> 4 > 1
                        || seg[2 + 2 * c] & 15 > 1
                    {
                        refused |= 4;
                    }
                    comp.td = usize::from(seg[2 + 2 * c] >> 4);
                    comp.ta = usize::from(seg[2 + 2 * c] & 15);
                }
                let tail = &seg[1 + 2 * ns..];
                if tail != [0, 63, 0] {
                    refused |= 4;
                }
                if refused != 0 {
                    continue;
                }
                if comps
                    .iter()
                    .any(|c| dc[c.td & 1].is_none() || actab[c.ta & 1].is_none())
                {
                    refused |= 16;
                    continue;
                }
                let nf = comps.len();
                if nf == 1 {
                    comps[0].h = 1;
                    comps[0].v = 1;
                }
                let (h0, v0) = (comps[0].h, comps[0].v);
                let (hc, vc) = if nf == 1 {
                    (1, 1)
                } else {
                    (comps[1].h, comps[1].v)
                };
                let mx = x.div_ceil(8 * h0);
                let my = y.div_ceil(8 * v0);
                let fits = mx * h0 <= 4 * tw
                    && my * v0 <= 4 * th
                    && (nf == 1
                        || (mx * hc <= 4 * tw.div_ceil(2) && my * vc <= 4 * th.div_ceil(2)));
                if !fits {
                    refused |= 8;
                    continue;
                }
                let fmt: u8 = if nf == 1 {
                    0
                } else if h0 == hc {
                    3
                } else if v0 == vc {
                    2
                } else {
                    1
                };
                // Planes at the padded size, blocks of whole MCUs.
                let mut planes: Vec<(u32, u32, Vec<u8>)> = (0..nf)
                    .map(|c| {
                        let (pw, ph) = (mx * 8 * comps[c].h, my * 8 * comps[c].v);
                        (pw, ph, vec![0u8; (pw * ph) as usize])
                    })
                    .collect();
                let mut bits = Bits {
                    data: &data[i..],
                    pos: 0,
                    acc: 0,
                    n: 0,
                    marker: None,
                };
                let mut pred = [0i32; 3];
                let mut left = dri;
                let mut rst = 0u8;
                let mut bad = false;
                'mcus: for mcu in 0..mx * my {
                    let (ux, uy) = (mcu % mx, mcu / mx);
                    for (c, comp) in comps.iter().enumerate() {
                        let (bh, bv) = (comp.h, comp.v);
                        for b in 0..bh * bv {
                            let (bx, by) = (ux * bh + b % bh, uy * bv + b / bh);
                            let mut coef = [0i32; 64];
                            let dct = dc[comp.td].as_ref().expect("defined");
                            let act = actab[comp.ta].as_ref().expect("defined");
                            let Some(s) = bits.decode(dct) else {
                                bad = true;
                                break 'mcus;
                            };
                            if s > 11 {
                                bad = true;
                                break 'mcus;
                            }
                            let Some(v) = bits.receive(u32::from(s)) else {
                                bad = true;
                                break 'mcus;
                            };
                            // The decoder keeps the predictor in twelve bits.
                            pred[c] = ((pred[c] + extend(v, u32::from(s))) << 20) >> 20;
                            coef[0] = (pred[c] * q[comp.tq][0]).clamp(-2048, 2047);
                            let mut k = 1usize;
                            while k < 64 {
                                let Some(rs) = bits.decode(act) else {
                                    bad = true;
                                    break 'mcus;
                                };
                                let (r, s) = (usize::from(rs >> 4), u32::from(rs & 15));
                                if s == 0 {
                                    if r == 15 {
                                        k += 16;
                                        if k > 63 {
                                            bad = true;
                                            break 'mcus;
                                        }
                                        continue;
                                    }
                                    break;
                                }
                                if s > 10 || k + r > 63 {
                                    bad = true;
                                    break 'mcus;
                                }
                                k += r;
                                let Some(v) = bits.receive(s) else {
                                    bad = true;
                                    break 'mcus;
                                };
                                let n = zz[k];
                                coef[n] = (extend(v, s) * q[comp.tq][n]).clamp(-2048, 2047);
                                k += 1;
                            }
                            let f = idct(&coef);
                            let (pw, _, plane) = &mut planes[c];
                            for yy in 0..8 {
                                for xx in 0..8 {
                                    let at = ((by * 8 + yy) * *pw + bx * 8 + xx) as usize;
                                    plane[at] =
                                        (f[(yy * 8 + xx) as usize] + 128).clamp(0, 255) as u8;
                                }
                            }
                        }
                    }
                    if dri != 0 && mcu + 1 < mx * my {
                        left -= 1;
                        if left == 0 {
                            match bits.skip_to_marker() {
                                Some(mk) if (0xD0..=0xD7).contains(&mk) => {
                                    if mk != 0xD0 + rst {
                                        refused |= 32;
                                    }
                                    rst = (rst + 1) % 8;
                                    pred = [0; 3];
                                    left = dri;
                                    bits.n = 0;
                                }
                                _ => {
                                    bad = true;
                                    break 'mcus;
                                }
                            }
                        }
                    }
                }
                // Skip what the scan consumed; the next marker follows.
                i += bits.pos.saturating_sub(2);
                if bad {
                    refused |= 16;
                    continue;
                }
                // A RST out of sequence is counted, not refused.
                let late = refused & 32;
                refused &= !32;
                let crop = |c: usize, (pw, _ph, plane): &(u32, u32, Vec<u8>)| {
                    let (cw, ch) = match (c, fmt) {
                        (0, _) | (_, 3) => (x, y),
                        (_, 2) => (x.div_ceil(2), y),
                        _ => (x.div_ceil(2), y.div_ceil(2)),
                    };
                    let mut v = Vec::with_capacity((cw * ch) as usize);
                    for yy in 0..ch {
                        for xx in 0..cw {
                            v.push(plane[(yy * pw + xx) as usize]);
                        }
                    }
                    (cw, ch, v)
                };
                picture = Some(Picture {
                    w: x,
                    h: y,
                    fmt,
                    planes: planes.iter().enumerate().map(|(c, p)| crop(c, p)).collect(),
                });
                assert_eq!(late, 0, "a RST out of sequence in the corpus");
            }
            _ => {}
        }
    }
    out
}

// ---------------------------------------------------------------------------
// The corpus
// ---------------------------------------------------------------------------

fn jpeg_path(name: &str) -> std::path::PathBuf {
    let dir = repo("testdata/ip/jpeg");
    let jpg = dir.join(format!("{name}.jpg"));
    if jpg.exists() {
        jpg
    } else {
        dir.join(format!("{name}.mjpeg"))
    }
}

fn jpeg_bytes(name: &str) -> Vec<u8> {
    let p = jpeg_path(name);
    fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

/// ffmpeg's decode of `name`, split into pictures shaped like `like`.
fn ffmpeg_pictures(name: &str, like: &[Picture]) -> Vec<Vec<u8>> {
    let p = repo(&format!("testdata/ip/jpeg/{name}.yuv"));
    let raw = fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
    let mut out = Vec::new();
    let mut at = 0;
    for pic in like {
        let n: usize = pic.planes.iter().map(|(_, _, v)| v.len()).sum();
        out.push(raw[at..at + n].to_vec());
        at += n;
    }
    assert_eq!(
        at,
        raw.len(),
        "{name}: ffmpeg's decode is not the size of the pictures"
    );
    out
}

/// The images that decode, and how many pictures each holds.
const DECODES: [&str; 16] = [
    "cj_gray_48x32_1bit",
    "ff420_48x32_q3",
    "ff420_37x21_q5",
    "ff422_48x32_q2",
    "ff444_32x24_q4",
    "ff444_48x32_q4",
    "ff420_64x48_q1",
    "ff420_48x32_q31",
    "ff420_48x32_annexk",
    "cj_gray_40x24_q85",
    "cj420_48x32_rst1",
    "cj420_48x32_rst3b",
    "cj422_40x24_q90_opt",
    "cj444_24x16_q100",
    "cj_gray_27x19_rst2b",
    "ffmjpeg_48x32_4f",
];

/// The images the decoder refuses, and the status bit each raises.
const REFUSES: [(&str, u8); 6] = [
    ("cj_progressive_32x16", 1),
    ("cj_arith_32x16", 1),
    ("cj_12bit_32x16", 2),
    ("cj_lossless_32x16", 1),
    ("cj411_32x16", 4),
    ("cj_threescans_32x16", 4),
];

/// The largest difference allowed between this decoder and ffmpeg, per
/// sample: ffmpeg's IDCT approximates the transform its own way, and
/// over this corpus the two differ by at most the figure the test
/// prints (2 when it was written). Set at 3 so that a change of
/// ffmpeg's IDCT does not break the gate, and tight enough that any
/// entropy-decoding or dequantisation mistake (which moves whole blocks
/// by tens) cannot hide under it.
const FFMPEG_TOLERANCE: u32 = 2;

fn pictures(name: &str, tw: u32, th: u32) -> Vec<Picture> {
    model(&jpeg_bytes(name), &idct_model, tw, th)
        .into_iter()
        .map(|o| match o {
            Outcome::Picture(p) => p,
            Outcome::Refused(s) => panic!("{name}: the model refuses it ({s:#x})"),
        })
        .collect()
}

fn flat(p: &Picture) -> Vec<u8> {
    p.planes
        .iter()
        .flat_map(|(_, _, v)| v.iter().copied())
        .collect()
}

/// The model against ffmpeg on every image, and the model with the real
/// IDCT within 1 of the model with `idct8`'s. No simulation: this is the
/// check that the reference the RTL is held to is itself right.
///
/// Would catch: any misreading of T.81 in the model (Huffman tables, the
/// zig-zag, the DC prediction, restarts, the MCU order, the sampling) —
/// it moves samples far more than an IDCT does. Would not catch: a
/// difference smaller than the tolerance, which is the IDCT's.
#[test]
fn model_is_within_tolerance_of_ffmpeg() {
    let mut worst_all = 0;
    for name in DECODES {
        let pics = pictures(name, 64, 64);
        let real: Vec<Picture> = model(&jpeg_bytes(name), &idct_reference, 64, 64)
            .into_iter()
            .map(|o| match o {
                Outcome::Picture(p) => p,
                Outcome::Refused(_) => unreachable!(),
            })
            .collect();
        let ff = ffmpeg_pictures(name, &pics);
        for (k, (p, f)) in pics.iter().zip(&ff).enumerate() {
            let (worst, differ, n) = compare(&flat(p), f);
            let (rworst, _, _) = compare(&flat(p), &flat(&real[k]));
            let (fworst, fdiffer, _) = compare(&flat(&real[k]), f);
            println!(
                "{name} #{k}: {}x{} fmt {}: idct8 vs ffmpeg max {worst} ({differ} of {n} differ); \
                 real IDCT vs ffmpeg max {fworst} ({fdiffer} differ); idct8 vs real IDCT max {rworst}",
                p.w, p.h, p.fmt
            );
            assert!(
                worst <= FFMPEG_TOLERANCE,
                "{name} #{k}: {worst} from ffmpeg"
            );
            assert!(
                rworst <= 1,
                "{name} #{k}: idct8 is {rworst} from the real IDCT"
            );
            worst_all = worst_all.max(worst);
        }
    }
    for (name, bit) in REFUSES {
        let o = model(&jpeg_bytes(name), &idct_model, 64, 64);
        assert!(
            matches!(o.as_slice(), [Outcome::Refused(s)] if *s == bit),
            "{name}: the model says {o:?}"
        );
    }
    println!("largest difference from ffmpeg over the corpus: {worst_all}");
}

// ---------------------------------------------------------------------------
// The RTL
// ---------------------------------------------------------------------------

/// What a run produced: each picture offered (slot, poc, w, h, fmt, its
/// planes as read from memory), and `status` at the end.
struct Run {
    shown: Vec<(u32, u32, Picture)>,
    status: u64,
    cycles: u64,
}

const LAYOUT: Layout = Layout { tw: 4, th: 4 };

fn jpeg_design(patches: &[Patch<'_>], layout: Layout) -> &'static reticle::ir::Design {
    let tw = layout.tw.to_string();
    let th = layout.th.to_string();
    design(&PKGS, "jpeg_dec", patches, &[("TW", &tw), ("TH", &th)])
}

/// Feeds `stream`, runs until `QUIET` cycles pass with nothing moving,
/// and reads each offered picture out of memory as the display would.
fn run(
    design: &'static reticle::ir::Design,
    stream: &[u8],
    drive: Drive,
    layout: Layout,
) -> Result<Run, String> {
    const QUIET: u64 = 20_000;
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
    };
    let (mut fed, mut now, mut last_moved) = (0usize, 0u64, 0u64);
    let mut on_screen: Option<u32> = None;
    let mut give_back: Option<u32> = None;
    loop {
        let iv = fed < stream.len() && !rng.chance(drive.stall);
        sim.set("in_valid", 1, u64::from(iv));
        sim.set("in_byte", 8, u64::from(stream[fed.min(stream.len() - 1)]));
        sim.set("in_last", 1, u64::from(fed + 1 == stream.len()));
        let ports = memory_inputs(&mut sim, &mut mem, &mut rng, drive, now, layout)?;
        let dr = !rng.chance(drive.stall);
        sim.set("disp_ready", 1, u64::from(dr));
        sim.set("rel_valid", 1, u64::from(give_back.is_some()));
        sim.set("rel_frame", 4, u64::from(give_back.unwrap_or(0)));
        give_back = None;
        let took = iv && sim.get("in_ready") != 0;
        if memory_outputs(&mut sim, &mut mem, &ports, drive, now)? {
            last_moved = now;
        }
        if dr && sim.get("disp_valid") != 0 {
            let slot = sim.get("disp_frame") as u32;
            let poc = sim.get("disp_poc") as u32;
            let (w, h, fmt) = (
                sim.get("disp_w") as u32,
                sim.get("disp_h") as u32,
                sim.get("disp_fmt") as u8,
            );
            let dims: Vec<(u32, u32)> = match fmt {
                // Grey: the chroma planes are 128 at 4:2:0, for a display.
                0 | 1 => vec![
                    (w, h),
                    (w.div_ceil(2), h.div_ceil(2)),
                    (w.div_ceil(2), h.div_ceil(2)),
                ],
                2 => vec![(w, h), (w.div_ceil(2), h), (w.div_ceil(2), h)],
                _ => vec![(w, h), (w, h), (w, h)],
            };
            let mut planes = Vec::new();
            for (c, (pw, ph)) in dims.iter().enumerate() {
                let v = mem
                    .plane(layout, slot, c, *pw, *ph)
                    .map_err(|e| format!("picture {}: {e}", out.shown.len()))?;
                planes.push((*pw, *ph, v));
            }
            if fmt == 0 {
                for (_, _, v) in planes.drain(1..) {
                    if let Some(b) = v.iter().find(|b| **b != 128) {
                        return Err(format!(
                            "picture {}: grey chroma is {b}, not 128",
                            out.shown.len()
                        ));
                    }
                }
            }
            out.shown.push((slot, poc, Picture { w, h, fmt, planes }));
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
        if now > 50_000_000 {
            return Err("ran for fifty million cycles".into());
        }
    }
    out.status = sim.get("status");
    if fed < stream.len() {
        return Err(format!("only {fed} of {} bytes were taken", stream.len()));
    }
    Ok(out)
}

/// Runs `name` and compares every picture: with the model bit for bit,
/// with the real-IDCT model within 1, with ffmpeg within the tolerance.
fn check(design: &'static reticle::ir::Design, name: &str, drive: Drive) -> Result<Run, String> {
    let want = pictures(name, LAYOUT.tw, LAYOUT.th);
    let real: Vec<Picture> = model(&jpeg_bytes(name), &idct_reference, LAYOUT.tw, LAYOUT.th)
        .into_iter()
        .filter_map(|o| match o {
            Outcome::Picture(p) => Some(p),
            Outcome::Refused(_) => None,
        })
        .collect();
    let ff = ffmpeg_pictures(name, &want);
    let got = run(design, &jpeg_bytes(name), drive, LAYOUT).map_err(|e| format!("{name}: {e}"))?;
    if got.shown.len() != want.len() {
        return Err(format!(
            "{name}: {} pictures shown, {} decoded by the model; status {:#04x}",
            got.shown.len(),
            want.len(),
            got.status
        ));
    }
    for (k, ((_, poc, g), w)) in got.shown.iter().zip(&want).enumerate() {
        if (g.w, g.h, g.fmt) != (w.w, w.h, w.fmt) {
            return Err(format!(
                "{name} #{k}: shown as {}x{} format {}, the model says {}x{} format {}",
                g.w, g.h, g.fmt, w.w, w.h, w.fmt
            ));
        }
        for (c, ((_, _, gp), (pw, _, wp))) in g.planes.iter().zip(&w.planes).enumerate() {
            if gp != wp {
                let at = gp.iter().zip(wp).position(|(a, b)| a != b).unwrap_or(0);
                return Err(format!(
                    "{name} #{k}: plane {c} sample ({}, {}) is {}, the model says {}",
                    at as u32 % pw,
                    at as u32 / pw,
                    gp[at],
                    wp[at]
                ));
            }
        }
        let (rworst, _, _) = compare(&flat(g), &flat(&real[k]));
        let (fworst, fdiffer, n) = compare(&flat(g), &ff[k]);
        if rworst > 1 || fworst > FFMPEG_TOLERANCE {
            return Err(format!(
                "{name} #{k}: {rworst} from the real IDCT, {fworst} from ffmpeg"
            ));
        }
        println!(
            "{name} #{k} (poc {poc}): equal to the model; within {rworst} of the real IDCT; \
             within {fworst} of ffmpeg ({fdiffer} of {n} samples differ)"
        );
    }
    if got.status != 0 {
        return Err(format!("{name}: status {:#04x}", got.status));
    }
    Ok(got)
}

/// Every image of the corpus that decodes through the RTL, with the
/// input, the memory and the display holding back three cycles in ten:
/// 4:2:0, 4:2:2 and 4:4:4 in both encoders' sampling layouts, grey, odd
/// sizes, quantisers from 1 to 31, ffmpeg's optimised and Annex K
/// tables, cjpeg's optimised ones, restarts every row and every two or
/// three MCUs, and four frames of Motion JPEG.
///
/// Would catch: anything in the parser, the Huffman decoding, the
/// dequantisation, the IDCT, the block placement or the writes that
/// reaches a sample of these pictures; a picture offered before its last
/// row is in memory (it is read the cycle it is offered); a wrong
/// `disp_w`, `disp_h` or `disp_fmt`. Would not catch: anything these
/// encoders never write (a DHT with codes of 16 bits, a restart interval
/// that does not divide the MCU rows, several tables in one segment of
/// cjpeg's kind are among what they do write), nor timing on a part.
#[test]
fn jpeg_dec_decodes_the_corpus() {
    let d = jpeg_design(&[], LAYOUT);
    let results = jobs::map(&DECODES, |name| {
        check(d, name, STALLING).map(|r| (*name, r.cycles))
    });
    for r in results {
        match r {
            Ok((name, cycles)) => println!("{name}: the last picture offered at cycle {cycles}"),
            Err(e) => panic!("{e}"),
        }
    }
}

/// Cycles a block, with nothing held back: printed, not asserted (a
/// count of cycles, never a time). The 64x48 picture at quantiser 1 is
/// the densest of the corpus.
#[test]
fn jpeg_dec_cycles_a_block() {
    let d = jpeg_design(&[], LAYOUT);
    for name in ["ff420_64x48_q1", "ff420_48x32_q31"] {
        let got = check(d, name, Drive { stall: 0, ..STEADY }).unwrap_or_else(|e| panic!("{e}"));
        let p = &got.shown[0].2;
        let blocks: u32 = p
            .planes
            .iter()
            .map(|(w, h, _)| w.div_ceil(8) * h.div_ceil(8))
            .sum();
        let bytes = jpeg_bytes(name).len();
        println!(
            "{name}: {bytes} bytes, {blocks} blocks, offered at cycle {}: {} cycles a block",
            got.cycles,
            got.cycles / u64::from(blocks)
        );
    }
}

/// Four frames of ffmpeg's Motion JPEG in one stream: each offered in
/// order with `disp_poc` 0 to 3, each from a slot the display does not
/// hold, the slots given back one frame later.
#[test]
fn jpeg_dec_decodes_motion_jpeg() {
    let d = jpeg_design(&[], LAYOUT);
    let got = check(d, "ffmjpeg_48x32_4f", STALLING).unwrap_or_else(|e| panic!("{e}"));
    let pocs: Vec<u32> = got.shown.iter().map(|(_, p, _)| *p).collect();
    assert_eq!(pocs, [0, 1, 2, 3]);
    for w in got.shown.windows(2) {
        assert_ne!(w[0].0, w[1].0, "two pictures in a row from one slot");
    }
}

/// The six files of `testdata/ip/mjpeg_enc_corpus.txt`, which
/// `mjpeg_enc_writes_files_ffmpeg_decoded` holds `ip/video/mjpeg_enc`'s
/// simulated output to byte for byte: greyscale baseline at 16x16 to
/// 40x24, flat, ramps, hard edges and noise at a quantisation table of
/// all ones. Compared with the model bit for bit; ffmpeg's decodes of
/// these are not committed, so not with ffmpeg here.
#[test]
fn jpeg_dec_decodes_what_mjpeg_enc_writes() {
    let text = dct8::read_repo("testdata/ip/mjpeg_enc_corpus.txt");
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("case ") {
            files.push((
                rest.split_whitespace().next().expect("a name").to_owned(),
                Vec::new(),
            ));
        } else if let Some(hex) = line.strip_prefix("file ") {
            let f = &mut files.last_mut().expect("a case first").1;
            let hex = hex.trim();
            for k in (0..hex.len()).step_by(2) {
                f.push(u8::from_str_radix(&hex[k..k + 2], 16).expect("hex"));
            }
        }
    }
    assert_eq!(files.len(), 6);
    let d = jpeg_design(&[], Layout { tw: 2, th: 2 });
    let results = jobs::map(&files, |(name, bytes)| {
        let want = model(bytes, &idct_model, 2, 2);
        let got =
            run(d, bytes, STEADY, Layout { tw: 2, th: 2 }).map_err(|e| format!("{name}: {e}"))?;
        let [Outcome::Picture(w)] = want.as_slice() else {
            return Err(format!("{name}: the model says {want:?}"));
        };
        match got.shown.as_slice() {
            [(_, _, g)] if g.planes[0] == w.planes[0] && g.fmt == 0 => Ok(format!(
                "{name}: {}x{}, equal to the model, status {:#x}",
                w.w, w.h, got.status
            )),
            _ => Err(format!(
                "{name}: {} pictures, or a different one",
                got.shown.len()
            )),
        }
    });
    for r in results {
        println!("{}", r.unwrap_or_else(|e| panic!("{e}")));
    }
}

/// Each refused image followed, in the same stream, by an image that
/// decodes: the refusal raises its status bit, nothing of it is shown,
/// and the next image comes out whole.
///
/// Would catch: a refused frame decoded anyway (it would be shown), the
/// wrong bit, a refusal that loses the decoder's place in the stream.
/// Would not catch: a refusal of something that should decode, which
/// the decoding tests would.
#[test]
fn jpeg_dec_refuses_what_it_does_not_decode() {
    let d = jpeg_design(&[], LAYOUT);
    let good = jpeg_bytes("cj_gray_40x24_q85");
    let want = pictures("cj_gray_40x24_q85", LAYOUT.tw, LAYOUT.th);
    let results = jobs::map(&REFUSES, |(name, bit)| {
        let mut stream = jpeg_bytes(name);
        stream.extend_from_slice(&good);
        let got = run(d, &stream, STEADY, LAYOUT).map_err(|e| format!("{name}: {e}"))?;
        if got.status != u64::from(*bit) {
            return Err(format!(
                "{name}: status {:#04x}, want {bit:#04x}",
                got.status
            ));
        }
        match got.shown.as_slice() {
            [(_, _, p)] if p.planes[0] == want[0].planes[0] => Ok(format!(
                "{name}: refused with status {bit:#04x}; the next image decoded"
            )),
            _ => Err(format!("{name}: {} pictures shown", got.shown.len())),
        }
    });
    for r in results {
        println!("{}", r.unwrap_or_else(|e| panic!("{e}")));
    }
}

/// A 48x32 picture into a layout of one tile (32x32): refused with
/// status bit 3 and not shown; and a 4:4:4 picture of 48x32 into a layout
/// of 2 x 1 luma tiles, which holds its luma but whose chroma planes are
/// one tile, 32 wide.
#[test]
fn jpeg_dec_refuses_a_picture_too_large() {
    for (name, layout) in [
        ("ff420_48x32_q3", Layout { tw: 1, th: 1 }),
        ("ff444_48x32_q4", Layout { tw: 2, th: 1 }),
    ] {
        let d = jpeg_design(&[], layout);
        let got = run(d, &jpeg_bytes(name), STEADY, layout).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(got.status, 8, "{name}");
        assert!(got.shown.is_empty(), "{name}");
        let o = model(&jpeg_bytes(name), &idct_model, layout.tw, layout.th);
        assert!(
            matches!(o.as_slice(), [Outcome::Refused(8)]),
            "{name}: the model"
        );
    }
}

/// The committed `.yuv` files against what the ffmpeg here decodes, so
/// that the corpus says what it claims to. Skips, saying so, without
/// ffmpeg.
#[test]
fn ffmpeg_decodes_the_corpus_as_committed() {
    if !have_ffmpeg() {
        println!("ffmpeg is not installed: the committed decodes are compared without it");
        return;
    }
    for name in DECODES {
        let path = jpeg_path(name);
        let mut cmd = std::process::Command::new("ffmpeg");
        cmd.args(["-v", "error", "-nostdin"]);
        if name.starts_with("ffmjpeg") {
            cmd.args(["-f", "mjpeg"]);
        }
        let o = cmd
            .arg("-i")
            .arg(&path)
            .args(["-f", "rawvideo", "-"])
            .output()
            .expect("ffmpeg runs");
        assert!(o.status.success(), "{name}: ffmpeg failed");
        let committed = fs::read(repo(&format!("testdata/ip/jpeg/{name}.yuv"))).expect("committed");
        let (worst, differ, n) = compare(&o.stdout, &committed);
        assert_eq!(o.stdout.len(), committed.len(), "{name}");
        println!("{name}: this ffmpeg within {worst} of the committed decode ({differ} of {n})");
        assert!(worst <= 1, "{name}: ffmpeg here decodes differently");
    }
}

// ---------------------------------------------------------------------------
// Deliberate faults
// ---------------------------------------------------------------------------

fn fault(what: &str, name: &str, patch: Patch<'_>) {
    let d = jpeg_design(&[patch], LAYOUT);
    match check(d, name, STEADY) {
        Ok(_) => panic!("{what}: {name} still decodes"),
        Err(e) => println!("{what}: {e}"),
    }
}

/// The DC predictors not reset at a restart (E.2.4): the first block of
/// every interval after the first is off by the old prediction.
#[test]
fn fault_dc_prediction_survives_a_restart() {
    fault(
        "the predictors kept at a RST",
        "cj420_48x32_rst3b",
        (
            "jpeg_dec.v",
            "                            rst_left <= dri;\n                            pred0 <= 12'd0; pred1 <= 12'd0; pred2 <= 12'd0;",
            "                            rst_left <= dri;",
        ),
    );
}

/// Cb dequantised with the luma table. ffmpeg's encoder writes one table
/// for all three components, so only cjpeg's images (table 0 for luma, 1
/// for chroma, at a quality where they differ) can show it.
#[test]
fn fault_chroma_dequantised_with_the_luma_table() {
    fault(
        "Cb dequantised with Y's table",
        "cj420_48x32_rst3b",
        (
            "jpeg_dec.v",
            "wire [1:0]  tq_c   = (comp == 2'd0) ? tq0 : (comp == 2'd1) ? tq1 : tq2;",
            "wire [1:0]  tq_c   = (comp == 2'd0) ? tq0 : (comp == 2'd1) ? tq0 : tq2;",
        ),
    );
}

/// The two 4:2:0 luma blocks of an MCU's second row swapped.
#[test]
fn fault_luma_blocks_in_the_wrong_order() {
    fault(
        "blocks 2 and 3 swapped",
        "ff420_48x32_q3",
        (
            "jpeg_dec.v",
            "bx <= (hc ? {mcu_x[6:0], blk[0]} : mcu_x);",
            "bx <= (hc ? {mcu_x[6:0], blk[0] ^ blk[1]} : mcu_x);",
        ),
    );
}
