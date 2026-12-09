//! `h264_dpb`, the H.264 decoder's decoded picture buffer manager, alone:
//! random sequences of pictures against a model of clauses 8.2.1, 8.2.4
//! and 8.2.5 of ITU-T H.264 (V16, 06/2026) written in this file.
//!
//! The model is the Recommendation's own shape and not the hardware's: a
//! list of pictures with the variables the text gives them (FrameNum,
//! FrameNumWrap, PicNum, LongTermFrameIdx, PicOrderCnt), lists built by
//! sorting and modified by inserting into a vector, where the hardware
//! has sixteen slots, a scan per list entry and a shift. No other
//! decoder's source was read. A misreading both share would pass, which
//! is what `tests/ip_h264_dec.rs` is for: there the whole decoder's
//! frames are held to ffmpeg's.
//!
//! | Test | What it proves |
//! |------|----------------|
//! | `dpb_matches_the_model_on_random_sequences` | every slice's list 0, every picture's slot, order count and place in the output order, over random marking and list modification |
//! | `dpb_drops_what_an_idr_says_not_to_output` | no_output_of_prior_pics_flag, which no stream of the corpus sets |
//! | `dpb_handshakes_are_functions_of_registers` | `in_ready`, `out_valid`, `map_valid` and `disp_valid` depend on no input |

#![cfg(all(feature = "verilog", feature = "sim"))]
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    reason = "models of hardware fields: every narrowing cast here is the field width the hardware has"
)]
// The model indexes pictures by number, as the Recommendation names them.
#![allow(clippy::needless_range_loop)]

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::process::Command;

use reticle::diag::Diagnostics;
use reticle::ir::Design;
use reticle::logic::Logic;
use reticle::sim::{NetHandle, SimOptions, Simulator};
use reticle::source::SourceMap;
use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};

const SOURCE: &str = "ip/video/h264_dec/rtl/h264_dpb.v";

fn design() -> Design {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(SOURCE);
    let text = fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        .replace("\r\n", "\n");
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let id = map.add(SOURCE.to_owned(), &text).expect("fits");
    let file = parse_source(
        &mut map,
        id,
        Dialect::Verilog2005,
        &mut NoIncludes,
        &mut diags,
    );
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    let options = ElabOptions::new(Dialect::Verilog2005).with_top("h264_dpb");
    let design = elaborate(&[&file], &options, &mut diags);
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    design.expect("h264_dpb produced no design")
}

/// A small, reproducible generator, so a failure names a seed.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    fn chance(&mut self, percent: u64) -> bool {
        self.next() % 100 < percent
    }
}

// ---------------------------------------------------------------------------
// The model: pictures, as the Recommendation names their variables
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Debug)]
enum Marking {
    Unused,
    Short,
    Long,
}

#[derive(Clone, Debug)]
struct Pic {
    frame_num: i64,
    marking: Marking,
    long_term_frame_idx: i64,
}

/// A sequence's parameters.
#[derive(Clone, Copy, Debug)]
struct Seq {
    max_frame_num: i64,
    max_poc_lsb: i64,
    poc_type: u32,
    max_refs: usize,
    w_mbs: u32,
    h_mbs: u32,
    level: u32,
}

/// What a memory_management_control_operation is, decoded.
#[derive(Clone, Copy, Debug)]
enum Mmco {
    /// 1: difference_of_pic_nums_minus1.
    ShortUnused(i64),
    /// 2: long_term_pic_num.
    LongUnused(i64),
    /// 3: difference_of_pic_nums_minus1, long_term_frame_idx.
    ShortToLong(i64, i64),
    /// 4: max_long_term_frame_idx_plus1.
    MaxLong(i64),
    /// 5.
    All,
    /// 6: long_term_frame_idx.
    CurrentLong(i64),
}

/// FrameNumWrap (8-27), which is PicNum for a frame (8-28).
fn pic_num(p: &Pic, curr: i64, seq: &Seq) -> i64 {
    if p.frame_num > curr {
        p.frame_num - seq.max_frame_num
    } else {
        p.frame_num
    }
}

/// 8.2.4.2.1: the initial list 0 of a P slice, as indices into `pics`.
fn initial_list(pics: &[Pic], curr: i64, seq: &Seq) -> Vec<usize> {
    let mut short: Vec<usize> = (0..pics.len())
        .filter(|&i| pics[i].marking == Marking::Short)
        .collect();
    short.sort_by_key(|&i| std::cmp::Reverse(pic_num(&pics[i], curr, seq)));
    let mut long: Vec<usize> = (0..pics.len())
        .filter(|&i| pics[i].marking == Marking::Long)
        .collect();
    long.sort_by_key(|&i| pics[i].long_term_frame_idx);
    short.extend(long);
    short
}

/// 8.2.4.3: the list after its modification operations, each
/// (modification_of_pic_nums_idc, abs_diff_pic_num_minus1 or
/// long_term_pic_num). `None` is "no reference picture".
fn modified_list(
    pics: &[Pic],
    curr: i64,
    seq: &Seq,
    active: usize,
    ops: &[(u32, i64)],
) -> Vec<Option<usize>> {
    let mut list: Vec<Option<usize>> = initial_list(pics, curr, seq)
        .into_iter()
        .map(Some)
        .collect();
    list.resize(active, None);
    let mut pred = curr;
    for (ref_idx, &(idc, v)) in ops.iter().enumerate() {
        let target = if idc == 2 {
            (0..pics.len())
                .find(|&i| pics[i].marking == Marking::Long && pics[i].long_term_frame_idx == v)
        } else {
            // 8-34, 8-35.
            let no_wrap = if idc == 0 {
                if pred - (v + 1) < 0 {
                    pred - (v + 1) + seq.max_frame_num
                } else {
                    pred - (v + 1)
                }
            } else if pred + (v + 1) >= seq.max_frame_num {
                pred + (v + 1) - seq.max_frame_num
            } else {
                pred + (v + 1)
            };
            pred = no_wrap;
            // 8-36.
            let num = if no_wrap > curr {
                no_wrap - seq.max_frame_num
            } else {
                no_wrap
            };
            (0..pics.len())
                .find(|&i| pics[i].marking == Marking::Short && pic_num(&pics[i], curr, seq) == num)
        };
        let target = target.expect("the generator names a picture that is a reference");
        // 8-37 / 8-38: one longer, the picture in, its later copy out.
        list.insert(ref_idx, Some(target));
        let mut kept: Vec<Option<usize>> = list[..=ref_idx].to_vec();
        kept.extend(list[ref_idx + 1..].iter().filter(|e| **e != Some(target)));
        kept.resize(active + 1, None);
        kept.truncate(active);
        list = kept;
    }
    list
}

/// 8.2.5.3 and 8.2.5.4, before the current picture is added. Returns
/// (the current picture's marking and LongTermFrameIdx, whether operation
/// 5 was there).
fn mark(pics: &mut [Pic], curr: i64, seq: &Seq, ops: Option<&[Mmco]>) -> (Marking, i64, bool) {
    let mut current = (Marking::Short, 0);
    let mut five = false;
    let Some(ops) = ops else {
        // The sliding window.
        let refs = pics.iter().filter(|p| p.marking != Marking::Unused).count();
        let oldest = (0..pics.len())
            .filter(|&i| pics[i].marking == Marking::Short)
            .min_by_key(|&i| pic_num(&pics[i], curr, seq));
        if refs >= seq.max_refs.max(1)
            && let Some(i) = oldest
        {
            pics[i].marking = Marking::Unused;
        }
        return (Marking::Short, 0, false);
    };
    for op in ops {
        match *op {
            Mmco::ShortUnused(d) => {
                let x = curr - (d + 1);
                for i in 0..pics.len() {
                    if pics[i].marking == Marking::Short && pic_num(&pics[i], curr, seq) == x {
                        pics[i].marking = Marking::Unused;
                    }
                }
            }
            Mmco::LongUnused(n) => {
                for p in pics.iter_mut() {
                    if p.marking == Marking::Long && p.long_term_frame_idx == n {
                        p.marking = Marking::Unused;
                    }
                }
            }
            Mmco::ShortToLong(d, idx) => {
                let x = curr - (d + 1);
                for p in pics.iter_mut() {
                    if p.marking == Marking::Long && p.long_term_frame_idx == idx {
                        p.marking = Marking::Unused;
                    }
                }
                for i in 0..pics.len() {
                    if pics[i].marking == Marking::Short && pic_num(&pics[i], curr, seq) == x {
                        pics[i].marking = Marking::Long;
                        pics[i].long_term_frame_idx = idx;
                    }
                }
            }
            Mmco::MaxLong(plus1) => {
                for p in pics.iter_mut() {
                    if p.marking == Marking::Long && p.long_term_frame_idx > plus1 - 1 {
                        p.marking = Marking::Unused;
                    }
                }
            }
            Mmco::All => {
                for p in pics.iter_mut() {
                    p.marking = Marking::Unused;
                }
                five = true;
            }
            Mmco::CurrentLong(idx) => {
                for p in pics.iter_mut() {
                    if p.marking == Marking::Long && p.long_term_frame_idx == idx {
                        p.marking = Marking::Unused;
                    }
                }
                current = (Marking::Long, idx);
            }
        }
    }
    (current.0, current.1, five)
}

// ---------------------------------------------------------------------------
// A random sequence: its tokens and what the model expects of each
// ---------------------------------------------------------------------------

fn tok(tag: u32, data: u32) -> u32 {
    assert!(data < (1 << 24), "a token's data is 24 bits");
    (tag << 24) | data
}

/// What to check when a token leaves `h264_dpb`.
#[derive(Clone, Debug)]
enum Check {
    Nothing,
    /// SLICE_FIRST 0 of this picture: its slot is chosen.
    Start(usize),
    /// SLICE_QP: the list of this slice, as pictures.
    List(Vec<Option<usize>>),
    /// A vertical MV: the picture its refIdx names.
    Vector(usize),
    /// PIC_END of this picture.
    End(usize),
}

/// What the model says of one picture.
#[derive(Clone, Debug)]
struct Expect {
    /// PicOrderCnt, after operation 5 if it has one.
    poc: i64,
    /// Which run of pictures between IDR pictures and operations 5.
    period: usize,
    /// The pictures that are references while it is decoded.
    refs: Vec<usize>,
    idr: bool,
    no_output_of_prior_pics: bool,
}

struct Sequence {
    seq: Seq,
    tokens: Vec<(u32, Check)>,
    pictures: Vec<Expect>,
}

/// Draws `count` pictures. `swaps` lets neighbouring pictures of one
/// period trade places in output order; `drops` lets an IDR picture set
/// no_output_of_prior_pics_flag.
fn draw(rng: &mut Rng, count: usize, swaps: bool, drops: bool) -> Sequence {
    let big = swaps || rng.chance(50);
    let seq = Seq {
        max_frame_num: 1 << (4 + rng.below(3)),
        max_poc_lsb: 1 << (4 + rng.below(5)),
        poc_type: if swaps || rng.chance(60) { 0 } else { 2 },
        // Level 3 with a tiny picture: a buffer of sixteen frames, cut to
        // fourteen by the slots. Level 1 with 99 or 198 macroblocks: four
        // frames or two.
        max_refs: if big {
            1 + rng.below(6)
        } else {
            1 + rng.below(2)
        },
        w_mbs: if big { 2 } else { 11 },
        h_mbs: if big {
            2
        } else if rng.chance(50) {
            9
        } else {
            18
        },
        level: if big { 30 } else { 10 },
    };
    let log2 = |v: i64| 63 - v.leading_zeros();
    let mut tokens: Vec<(u32, Check)> = Vec::new();
    let mut pictures: Vec<Expect> = Vec::new();
    // The plan: which pictures are IDR, references, or carry operation 5.
    let mut plan: Vec<(bool, bool, bool)> = Vec::new();
    for k in 0..count {
        let idr = k == 0 || rng.chance(6);
        let prev_non_ref = plan.last().is_some_and(|p| !p.1);
        let is_ref = idr || prev_non_ref || rng.chance(80);
        let five = !idr && is_ref && rng.chance(4);
        plan.push((idr, is_ref, five));
    }
    // Output order: within a period the picture order counts rise by two,
    // and two neighbours may trade theirs.
    let mut order: Vec<i64> = Vec::new();
    {
        let mut n = 0i64;
        for p in &plan {
            // A period starts at an IDR picture, and at a picture with
            // operation 5: that one is coded with the next count of the
            // old period and then counts as 0, the first of a new one.
            if p.0 {
                n = 0;
            }
            order.push(2 * n);
            n = if p.2 { 1 } else { n + 1 };
        }
        if swaps {
            let mut k = 1;
            while k + 1 < count {
                let apart =
                    plan[k + 1].0 || plan[k].2 || plan[k + 1].2 || plan[k].0 || plan[k - 1].2;
                if !apart && rng.chance(35) {
                    order.swap(k, k + 1);
                    k += 2;
                } else {
                    k += 1;
                }
            }
        }
    }
    let mut pics: Vec<Pic> = Vec::new(); // every picture decoded, by index
    let mut frame_num = 0i64;
    let mut prev_ref_was = false;
    let mut period = 0usize;
    // 8.2.1.1's state.
    let (mut prev_msb, mut prev_lsb) = (0i64, 0i64);
    // 8.2.1.3's.
    let (mut prev_offset, mut prev_frame_num) = (0i64, 0i64);
    for k in 0..count {
        let (idr, is_ref, five) = plan[k];
        if idr {
            for p in &mut pics {
                p.marking = Marking::Unused;
            }
            frame_num = 0;
            if k > 0 {
                period += 1;
            }
        } else if prev_ref_was {
            frame_num = (frame_num + 1) % seq.max_frame_num;
        }
        let refs: Vec<usize> = (0..pics.len())
            .filter(|&i| pics[i].marking != Marking::Unused)
            .collect();
        // The picture order count the stream codes, and the one 8.2.1
        // makes of it.
        let lsb = order[k].rem_euclid(seq.max_poc_lsb);
        let delta_bottom: i64 = if seq.poc_type == 0 && rng.chance(20) {
            if rng.chance(50) { 1 } else { -1 }
        } else {
            0
        };
        let (poc, top, msb, offset);
        if seq.poc_type == 0 {
            let (pm, pl) = if idr { (0, 0) } else { (prev_msb, prev_lsb) };
            msb = if lsb < pl && pl - lsb >= seq.max_poc_lsb / 2 {
                pm + seq.max_poc_lsb
            } else if lsb > pl && lsb - pl > seq.max_poc_lsb / 2 {
                pm - seq.max_poc_lsb
            } else {
                pm
            };
            top = msb + lsb;
            poc = top.min(top + delta_bottom);
            offset = 0;
        } else {
            offset = if idr {
                0
            } else if prev_frame_num > frame_num {
                prev_offset + seq.max_frame_num
            } else {
                prev_offset
            };
            poc = if idr {
                0
            } else {
                2 * (offset + frame_num) - i64::from(!is_ref)
            };
            top = poc;
            msb = 0;
        }
        // The slices.
        if k == 0 || rng.chance(30) || idr {
            tokens.push((tok(0x01, (seq.w_mbs << 12) | seq.h_mbs), Check::Nothing));
            tokens.push((
                tok(
                    0x07,
                    (66 << 16) | (seq.level << 8) | ((seq.max_refs as u32) << 3) | 4,
                ),
                Check::Nothing,
            ));
            tokens.push((
                tok(
                    0x08,
                    (seq.poc_type << 22)
                        | (log2(seq.max_frame_num) << 17)
                        | (if seq.poc_type == 0 {
                            log2(seq.max_poc_lsb) << 12
                        } else {
                            0
                        })
                        | (1 << 10),
                ),
                Check::Nothing,
            ));
            tokens.push((tok(0x09, 0), Check::Nothing));
        } else {
            // The SPS tokens come with every picture; a decoder that only
            // read them once would pass a test that only sent them once.
            tokens.push((tok(0x01, (seq.w_mbs << 12) | seq.h_mbs), Check::Nothing));
        }
        let slices = 1 + rng.below(3);
        // The marking every slice of the picture repeats.
        let ltr = idr && rng.chance(25);
        let no_out = idr && drops && rng.chance(60);
        let mut mmco: Option<Vec<Mmco>> = None;
        let mut mmco_tokens: Vec<u32> = Vec::new();
        // 8.2.5.3 requires a short-term picture for the sliding window to
        // drop when the buffer is full: a full buffer of long-term
        // pictures has to be emptied by an operation.
        let window_cannot = refs.len() >= seq.max_refs.max(1)
            && refs.iter().all(|&i| pics[i].marking == Marking::Long);
        if is_ref && !idr && (five || window_cannot || rng.chance(40)) {
            // Draw operations against a copy, so each names what is there.
            let mut scratch = pics.clone();
            let mut ops: Vec<Mmco> = Vec::new();
            // Once operation 6 has given the current picture an index, no
            // later operation of the header may take it away again: that
            // is a stream the Recommendation does not define.
            let mut cur_long: Option<i64> = None;
            let n_ops = rng.below(4);
            for _ in 0..n_ops {
                let shorts: Vec<usize> = (0..scratch.len())
                    .filter(|&i| scratch[i].marking == Marking::Short)
                    .collect();
                let longs: Vec<usize> = (0..scratch.len())
                    .filter(|&i| scratch[i].marking == Marking::Long)
                    .collect();
                let op = match rng.below(5) {
                    0 if !shorts.is_empty() => {
                        let t = shorts[rng.below(shorts.len())];
                        Mmco::ShortUnused(frame_num - pic_num(&scratch[t], frame_num, &seq) - 1)
                    }
                    1 if !longs.is_empty() => {
                        let t = longs[rng.below(longs.len())];
                        Mmco::LongUnused(scratch[t].long_term_frame_idx)
                    }
                    2 if !shorts.is_empty() => {
                        let t = shorts[rng.below(shorts.len())];
                        let idx = rng.below(seq.max_refs) as i64;
                        if cur_long == Some(idx) {
                            continue;
                        }
                        Mmco::ShortToLong(
                            frame_num - pic_num(&scratch[t], frame_num, &seq) - 1,
                            idx,
                        )
                    }
                    3 if cur_long.is_none() => Mmco::MaxLong(rng.below(seq.max_refs + 1) as i64),
                    4 if cur_long.is_none() => {
                        let idx = rng.below(seq.max_refs) as i64;
                        cur_long = Some(idx);
                        Mmco::CurrentLong(idx)
                    }
                    _ => continue,
                };
                mark(&mut scratch, frame_num, &seq, Some(&[op]));
                ops.push(op);
            }
            if five {
                // Operation 5 is not sent with 1 or 3 (7.4.3.3): alone here.
                ops = vec![Mmco::All];
                scratch = pics.clone();
                mark(&mut scratch, frame_num, &seq, Some(&ops));
            }
            // The buffer may not hold more than max_num_ref_frames with the
            // current picture in it: drop the oldest until it fits.
            loop {
                let refs = scratch
                    .iter()
                    .filter(|p| p.marking != Marking::Unused)
                    .count();
                if refs < seq.max_refs.max(1) {
                    break;
                }
                let short = (0..scratch.len())
                    .filter(|&i| scratch[i].marking == Marking::Short)
                    .min_by_key(|&i| pic_num(&scratch[i], frame_num, &seq));
                let op = if let Some(t) = short {
                    Mmco::ShortUnused(frame_num - pic_num(&scratch[t], frame_num, &seq) - 1)
                } else {
                    let t = (0..scratch.len())
                        .find(|&i| scratch[i].marking == Marking::Long)
                        .expect("a reference to drop");
                    Mmco::LongUnused(scratch[t].long_term_frame_idx)
                };
                mark(&mut scratch, frame_num, &seq, Some(&[op]));
                ops.push(op);
            }
            for op in &ops {
                mmco_tokens.push(match *op {
                    Mmco::ShortUnused(d) => tok(0x0F, (1 << 21) | d as u32),
                    Mmco::LongUnused(n) => tok(0x0F, (2 << 21) | n as u32),
                    Mmco::ShortToLong(d, i) => tok(0x0F, (3 << 21) | ((i as u32) << 16) | d as u32),
                    Mmco::MaxLong(p) => tok(0x0F, (4 << 21) | ((p as u32) << 16)),
                    Mmco::All => tok(0x0F, 5 << 21),
                    Mmco::CurrentLong(i) => tok(0x0F, (6 << 21) | ((i as u32) << 16)),
                });
            }
            mmco = Some(ops);
        }
        for s in 0..slices {
            let p_slice = !idr && !refs.is_empty() && rng.chance(85);
            tokens.push((
                tok(
                    0x02,
                    (if p_slice { 0 } else { 2 } << 20)
                        | (u32::from(idr) << 19)
                        | (u32::from(is_ref) << 17),
                ),
                Check::Nothing,
            ));
            tokens.push((
                tok(0x06, s as u32 * 7),
                if s == 0 {
                    Check::Start(k)
                } else {
                    Check::Nothing
                },
            ));
            if seq.poc_type == 0 {
                tokens.push((tok(0x0A, lsb as u32), Check::Nothing));
                if delta_bottom != 0 {
                    tokens.push((
                        tok(0x0A, (1 << 22) | (delta_bottom as u32 & 0x3F_FFFF)),
                        Check::Nothing,
                    ));
                }
            }
            let active = if p_slice { 1 + rng.below(16) } else { 0 };
            tokens.push((
                tok(0x05, ((active.max(1) as u32 - 1) << 20) | frame_num as u32),
                Check::Nothing,
            ));
            let mut list: Vec<Option<usize>> = Vec::new();
            if p_slice {
                // List modification: operations that each name a reference.
                let mut ops: Vec<(u32, i64)> = Vec::new();
                if rng.chance(45) {
                    let mut pred = frame_num;
                    for _ in 0..1 + rng.below(active.min(5)) {
                        let t = refs[rng.below(refs.len())];
                        if pics[t].marking == Marking::Long {
                            ops.push((2, pics[t].long_term_frame_idx));
                            continue;
                        }
                        // The inverse of 8-34 to 8-36: which difference
                        // reaches this picture from the prediction.
                        let num = pic_num(&pics[t], frame_num, &seq);
                        let no_wrap = if num < 0 {
                            num + seq.max_frame_num
                        } else {
                            num
                        };
                        let (idc, diff) = if rng.chance(50) {
                            (0, (pred - no_wrap).rem_euclid(seq.max_frame_num))
                        } else {
                            (1, (no_wrap - pred).rem_euclid(seq.max_frame_num))
                        };
                        let diff = if diff == 0 { seq.max_frame_num } else { diff };
                        ops.push((idc, diff - 1));
                        pred = no_wrap;
                    }
                }
                for &(idc, v) in &ops {
                    tokens.push((tok(0x0B, (idc << 21) | v as u32), Check::Nothing));
                }
                list = modified_list(&pics, frame_num, &seq, active, &ops);
            }
            if is_ref {
                tokens.push((
                    tok(
                        0x0E,
                        (u32::from(no_out) << 2)
                            | (u32::from(ltr) << 1)
                            | u32::from(mmco.is_some()),
                    ),
                    Check::Nothing,
                ));
                for &t in &mmco_tokens {
                    tokens.push((t, Check::Nothing));
                }
            }
            tokens.push((tok(0x03, 26 << 16), Check::List(list.clone())));
            tokens.push((tok(0x04, 0), Check::Nothing));
            // A macroblock or two, with vectors through the list.
            for m in 0..1 + rng.below(2) {
                tokens.push((tok(0x10, m as u32), Check::Nothing));
                tokens.push((tok(0x11, if p_slice { 4 << 19 } else { 0 }), Check::Nothing));
                let named: Vec<usize> = (0..list.len()).filter(|&i| list[i].is_some()).collect();
                if !named.is_empty() {
                    for blk in 0..4u32 {
                        let r = named[rng.below(named.len())];
                        tokens.push((
                            tok(0x16, (blk << 19) | rng.below(1 << 16) as u32),
                            Check::Nothing,
                        ));
                        tokens.push((
                            tok(
                                0x16,
                                (blk << 19)
                                    | (1 << 18)
                                    | ((r as u32) << 13)
                                    | rng.below(1 << 13) as u32,
                            ),
                            Check::Vector(list[r].expect("a named entry")),
                        ));
                    }
                }
                tokens.push((tok(0x19, 0), Check::Nothing));
                tokens.push((tok(0x3F, 0), Check::Nothing));
            }
            tokens.push((tok(0x40, 0), Check::Nothing));
        }
        tokens.push((tok(0x41, 0), Check::End(k)));
        // The picture is decoded: marking, and what the next one starts from.
        let (marking, lt_idx, had_five) = if !is_ref {
            (Marking::Unused, 0, false)
        } else if idr {
            (if ltr { Marking::Long } else { Marking::Short }, 0, false)
        } else {
            mark(&mut pics, frame_num, &seq, mmco.as_deref())
        };
        assert_eq!(had_five, five, "the plan and the operations agree");
        if five {
            period += 1;
        }
        pictures.push(Expect {
            poc: if five { 0 } else { poc },
            period,
            refs,
            idr,
            no_output_of_prior_pics: no_out,
        });
        pics.push(Pic {
            frame_num: if five { 0 } else { frame_num },
            marking,
            long_term_frame_idx: lt_idx,
        });
        // What 8.2.5 requires of a stream, and so of this generator.
        let held = pics.iter().filter(|p| p.marking != Marking::Unused).count();
        assert!(
            held <= seq.max_refs.max(1),
            "picture {k}: {held} references with max_num_ref_frames {}: {mmco:?}",
            seq.max_refs
        );
        if five {
            // 8.2.1: the picture counts as frame_num 0 and its order count
            // moves to 0; what follows is a new period.
            let temp = top.min(top + delta_bottom);
            prev_msb = 0;
            prev_lsb = top - temp;
            prev_offset = 0;
            prev_frame_num = 0;
            frame_num = 0;
        } else {
            if seq.poc_type != 0 {
                prev_offset = offset;
                prev_frame_num = frame_num;
            }
            if is_ref && seq.poc_type == 0 {
                prev_msb = msb;
                prev_lsb = lsb;
            }
        }
        prev_ref_was = is_ref;
    }
    Sequence {
        seq,
        tokens,
        pictures,
    }
}

// ---------------------------------------------------------------------------
// The bench
// ---------------------------------------------------------------------------

struct Bench<'d> {
    sim: Simulator<'d>,
    clk: NetHandle,
}

impl<'d> Bench<'d> {
    fn new(design: &'d Design, reorder: u64) -> Bench<'d> {
        let sim = Simulator::new(design, SimOptions::default()).expect("simulates");
        let clk = sim
            .net(&format!("{}.clk", sim.top_name()))
            .expect("a clock");
        let mut b = Bench { sim, clk };
        for (n, w, v) in [
            ("clk", 1, 0),
            ("rst_n", 1, 0),
            ("in_tok", 32, 0),
            ("in_valid", 1, 0),
            ("out_ready", 1, 0),
            ("pic_done", 1, 0),
            ("reorder_max", 5, reorder),
            ("flush", 1, 0),
            ("disp_ready", 1, 0),
            ("rel_valid", 1, 0),
            ("rel_frame", 4, 0),
            ("iw_addr", 8, 0),
        ] {
            b.set(n, w, v);
        }
        b.step();
        b.step();
        b.set("rst_n", 1, 1);
        b
    }

    fn net(&self, name: &str) -> NetHandle {
        let path = format!("{}.{name}", self.sim.top_name());
        self.sim
            .net(&path)
            .unwrap_or_else(|| panic!("no net {path}"))
    }

    fn set(&mut self, name: &str, width: u32, value: u64) {
        let n = self.net(name);
        self.sim.set(n, Logic::from_u64(value, width));
    }

    fn get(&self, name: &str) -> u64 {
        self.sim
            .get(self.net(name))
            .to_u64()
            .unwrap_or_else(|| panic!("{name} holds x or z"))
    }

    fn settle(&mut self) {
        self.sim.run_for(1);
    }

    fn step(&mut self) {
        self.sim.run_for(4);
        self.sim.set(self.clk, Logic::from_u64(1, 1));
        self.sim.run_for(5);
        self.sim.set(self.clk, Logic::from_u64(0, 1));
    }
}

/// The tokens of the slice header that ends at token `at`, for a message.
///
/// `RETICLE_DPB_TRACE`, when set, also prints every header token of the
/// sequence up to there, which is what finding a marking mistake takes:
/// the picture that goes wrong is rarely the one that shows it.
fn header_of(s: &Sequence, at: usize) -> Vec<u32> {
    if std::env::var_os("RETICLE_DPB_TRACE").is_some() {
        for (t, c) in &s.tokens[..=at] {
            if matches!(
                t >> 24,
                0x02 | 0x05 | 0x07 | 0x0A | 0x0B | 0x0E | 0x0F | 0x41
            ) {
                println!("{t:08x} {c:?}");
            }
        }
    }
    let start = (0..at)
        .rev()
        .find(|&i| s.tokens[i].0 >> 24 == 0x02)
        .unwrap_or(0);
    s.tokens[start..=at].iter().map(|t| t.0).collect()
}

/// Runs one sequence through `h264_dpb` and checks everything the model
/// says. Returns the pictures in the order they were displayed.
fn run(design: &Design, s: &Sequence, reorder: u64, rng: &mut Rng, what: &str) -> Vec<usize> {
    let mut b = Bench::new(design, reorder);
    let count = s.pictures.len();
    let mut slot: Vec<Option<u64>> = vec![None; count];
    let mut shown: Vec<usize> = Vec::new();
    let mut is_shown = vec![false; count];
    let mut dropped = vec![false; count];
    let mut decoded = vec![false; count];
    // Frames the display has, oldest first, and one it gives back.
    let mut on_screen: Vec<u64> = Vec::new();
    let mut give_back: Option<u64> = None;
    let mut done_at: Option<(u64, usize)> = None;
    let (mut fed, mut passed) = (0usize, 0usize);
    let mut now = 0u64;
    let mut flushed_at: Option<u64> = None;
    loop {
        let iv = fed < s.tokens.len() && !rng.chance(20);
        b.set("in_valid", 1, u64::from(iv));
        b.set(
            "in_tok",
            32,
            u64::from(s.tokens[fed.min(s.tokens.len() - 1)].0),
        );
        let or = !rng.chance(25);
        b.set("out_ready", 1, u64::from(or));
        let dr = !rng.chance(40);
        b.set("disp_ready", 1, u64::from(dr));
        b.set("rel_valid", 1, u64::from(give_back.is_some()));
        b.set("rel_frame", 4, give_back.unwrap_or(0));
        give_back = None;
        let pulse = done_at.is_some_and(|(at, _)| at == now);
        b.set("pic_done", 1, u64::from(pulse));
        let all_in = passed == s.tokens.len() && done_at.is_none();
        b.set("flush", 1, u64::from(all_in));
        b.settle();

        // SPS_POC1 tokens (the pic_order_cnt_type 1 parameters) are read by
        // the dpb and not forwarded, so they never appear at the output.
        while passed < s.tokens.len() && s.tokens[passed].0 >> 24 == 0x1A {
            passed += 1;
        }
        let took = iv && b.get("in_ready") == 1;
        if or && b.get("out_valid") == 1 {
            let (want, check) = &s.tokens[passed];
            let got = b.get("out_tok");
            assert_eq!(
                got,
                u64::from(*want),
                "{what}: token {passed} changed or out of order"
            );
            let pic = b.get("out_tok_pic");
            match check {
                Check::Nothing => assert_eq!(pic, got, "{what}: token {passed} rewritten"),
                Check::Start(k) => {
                    let f = b.get("frame_idx");
                    // The slot must be nobody's: not a reference, not
                    // waiting for output, not with the display.
                    for (j, e) in slot.iter().enumerate() {
                        if *e != Some(f) {
                            continue;
                        }
                        let refd = !s.pictures[*k].idr && s.pictures[*k].refs.contains(&j);
                        assert!(
                            !refd,
                            "{what}: picture {k} given slot {f}, which holds reference {j}"
                        );
                        assert!(
                            !decoded[j] || is_shown[j] || dropped[j],
                            "{what}: picture {k} given slot {f}, where {j} waits for output"
                        );
                    }
                    assert!(
                        !on_screen.contains(&f),
                        "{what}: picture {k} given slot {f}, which the display has"
                    );
                    // Pictures that had it are gone from it.
                    for e in &mut slot {
                        if *e == Some(f) {
                            *e = None;
                        }
                    }
                    slot[*k] = Some(f);
                }
                Check::List(list) => {
                    assert_eq!(b.get("map_valid"), 1, "{what}: no map at SLICE_QP");
                    let frames = b.get("map_frames");
                    let used = b.get("map_used");
                    for (i, e) in list.iter().enumerate() {
                        let has = used >> i & 1 == 1;
                        assert_eq!(
                            has,
                            e.is_some(),
                            "{what}: token {passed}: ref_idx {i} of {list:?}; the slice's \
                             header is {:08x?}, the map {frames:016x} with {used:04x} used, \
                             with {:?}",
                            header_of(s, passed),
                            s.seq
                        );
                        if let Some(j) = e {
                            assert_eq!(
                                Some(frames >> (4 * i) & 15),
                                slot[*j],
                                "{what}: token {passed}: ref_idx {i} should name picture {j} \
                                 of {list:?}; the slice's header is {:08x?}, the map \
                                 {frames:016x}, the pictures' slots {:?}, with {:?}",
                                header_of(s, passed),
                                slot.iter()
                                    .enumerate()
                                    .filter_map(|(k, e)| e.map(|f| (k, f)))
                                    .collect::<Vec<_>>(),
                                s.seq
                            );
                        }
                    }
                    for i in list.len()..16 {
                        assert_eq!(used >> i & 1, 0, "{what}: ref_idx {i} past the list");
                    }
                }
                Check::Vector(j) => {
                    let f = slot[*j].expect("a reference has a slot");
                    assert_eq!(
                        pic,
                        (got & !(31 << 13)) | (f << 13),
                        "{what}: token {passed}: the vector should carry picture {j}'s slot"
                    );
                }
                Check::End(k) => {
                    done_at = Some((now + 3 + rng.below(40) as u64, *k));
                }
            }
            passed += 1;
        }
        if dr && b.get("disp_valid") == 1 {
            let f = b.get("disp_frame");
            let k = (0..count)
                .find(|&k| slot[k] == Some(f) && decoded[k] && !is_shown[k] && !dropped[k])
                .unwrap_or_else(|| panic!("{what}: slot {f} displayed, which holds nothing new"));
            let poc = b.get("disp_poc") as u32 as i32;
            assert_eq!(
                i64::from(poc),
                s.pictures[k].poc,
                "{what}: picture {k}'s order count"
            );
            is_shown[k] = true;
            shown.push(k);
            on_screen.push(f);
        }
        // The display gives a frame back some time after it has the next.
        if on_screen.len() > 1 && rng.chance(30) {
            give_back = Some(on_screen.remove(0));
        }
        b.step();
        now += 1;
        if took {
            fed += 1;
        }
        if pulse {
            let (_, k) = done_at.take().expect("a picture ending");
            decoded[k] = true;
            if s.pictures[k].no_output_of_prior_pics {
                for j in 0..k {
                    if !is_shown[j] {
                        dropped[j] = true;
                    }
                }
            }
        }
        if all_in {
            let at = *flushed_at.get_or_insert(now);
            if now - at > 2_000 {
                break;
            }
        }
        assert!(
            now < 3_000 * s.tokens.len() as u64 + 100_000,
            "{what}: stalled, {passed} of {} tokens out, status {:#04x}",
            s.tokens.len(),
            b.get("status")
        );
    }
    assert_eq!(b.get("status"), 0, "{what}: status");
    assert_eq!(b.get("disp_valid"), 0, "{what}: a frame still offered");
    for k in 0..count {
        assert!(
            is_shown[k] || dropped[k],
            "{what}: picture {k} was never displayed"
        );
    }
    shown
}

/// The order the Recommendation's output is in: by period, then by
/// picture order count.
fn in_output_order(s: &Sequence, shown: &[usize], what: &str) {
    for pair in shown.windows(2) {
        let (a, b) = (&s.pictures[pair[0]], &s.pictures[pair[1]]);
        assert!(
            (a.period, a.poc) < (b.period, b.poc),
            "{what}: picture {} (period {}, order count {}) displayed before picture {} \
             (period {}, order count {}), with {:?}",
            pair[0],
            a.period,
            a.poc,
            pair[1],
            b.period,
            b.poc,
            s.seq
        );
    }
}

/// Every slice's reference list, every picture's slot and order count,
/// and the output order, over 40 random sequences of 40 pictures.
///
/// A sequence draws its MaxFrameNum (16 to 64, so frame_num wraps many
/// times), picture order count type 0 or 2, one to six reference frames,
/// IDR pictures, non-reference pictures, one to three slices a picture
/// each with its own num_ref_idx_active (1 to 16, past the references
/// there are) and list modification of all three kinds, and marking by
/// the sliding window or by every operation 1 to 6, with long-term
/// pictures; half of them let neighbours trade places in output order,
/// and the other half use a buffer of two or four frames. The token
/// stream stalls at random on both sides, as do the display and the
/// picture's end.
///
/// Would catch: a list entry naming the wrong slot, a list too long or
/// short, a picture given a slot that holds a reference, a picture not
/// yet displayed or the frame on screen, a token changed, dropped or
/// reordered, a vector carrying the wrong slot, a picture displayed
/// twice, never, out of order or with the wrong order count, and any
/// `status` bit. Would not catch: a misreading of 8.2 that the model
/// shares, nor anything a P slice does not need (list 1).
#[test]
fn dpb_matches_the_model_on_random_sequences() {
    let design = design();
    let mut rng = Rng(0x00D9_B5EE_D5EE_D001);
    let mut shown_total = 0;
    let (mut modified, mut long_named, mut out_of_order) = (0, 0, 0);
    for case in 0..40 {
        let swaps = case % 2 == 0;
        let s = draw(&mut rng, 40, swaps, false);
        let what = format!("case {case}");
        // With neighbours trading places a display must allow one picture
        // out of order; 16 is "not known".
        let reorder = if swaps {
            [1, 2, 16][case / 2 % 3]
        } else {
            [0, 3, 16][case / 2 % 3]
        };
        let shown = run(&design, &s, reorder, &mut rng, &what);
        in_output_order(&s, &shown, &what);
        assert_eq!(shown.len(), s.pictures.len(), "{what}: pictures displayed");
        shown_total += shown.len();
        out_of_order += shown.windows(2).filter(|w| w[0] > w[1]).count();
        for (t, _) in &s.tokens {
            if t >> 24 == 0x0B {
                modified += 1;
                if (t >> 21) & 3 == 2 {
                    long_named += 1;
                }
            }
        }
    }
    println!(
        "{shown_total} pictures displayed in output order, {out_of_order} of them before a \
         picture decoded earlier; {modified} list modifications, {long_named} naming a \
         long-term picture"
    );
    // The sequences did what the test is for.
    assert!(out_of_order > 20, "no reordering was drawn");
    assert!(
        modified > 200 && long_named > 20,
        "no modification was drawn"
    );
}

/// pic_order_cnt_type 1 (8.2.1.2): the expected count from the SPS_POC1
/// tokens' offset cycle, and the output order it makes. This is the one
/// clause the model of `dpb_matches_the_model_on_random_sequences` does
/// not reach (it draws types 0 and 2), so it is pinned here on a fixed
/// sequence instead.
///
/// Four I pictures, cycle `offset_for_ref_frame` [1, 1]
/// (ExpectedDeltaPerPicOrderCntCycle 2, partial sums 1 and 2) with
/// delta_pic_order_cnt[0] 0, 3, 0, 3. 8.2.1.2 gives expectedPicOrderCnt
/// 0, 1, 2, 3 (the fourth needs picOrderCntCycleCnt 1, so the serial
/// multiply runs), and the deltas make the order counts 0, 4, 2, 6:
/// decoded in that order, displayed 0, 2, 4, 6. The same counts and the
/// same output order the system ffmpeg gives `craft_poc1_reorder`, which
/// `tests/h264_model.rs` holds the model to; here the hardware alone is
/// held to the counts and the order, with `status` staying zero (so the
/// old `status[5]`, "pic_order_cnt_type 1", is gone).
///
/// Would catch: a wrong expected count (the divide, the multiply, the
/// per-entry partial sum, offset_for_non_ref_pic), the display order not
/// following the count, an SPS_POC1 token forwarded instead of read, or
/// `status[5]` still raised. Would not catch: a non-reference picture's
/// offset (none here), or a cycle longer than one turn's worth that the
/// model does not also mis-handle.
#[test]
fn dpb_orders_a_pic_order_cnt_type1_sequence() {
    let design = design();
    let seq = Seq {
        max_frame_num: 16,
        max_poc_lsb: 16,
        poc_type: 1,
        max_refs: 4,
        w_mbs: 2,
        h_mbs: 2,
        level: 30,
    };
    let deltas = [0i64, 3, 0, 3];
    let pocs = [0i64, 4, 2, 6];
    let mut tokens: Vec<(u32, Check)> = Vec::new();
    let mut pictures: Vec<Expect> = Vec::new();
    for k in 0..4usize {
        let idr = k == 0;
        let frame_num = k as u32;
        tokens.push((tok(0x01, (seq.w_mbs << 12) | seq.h_mbs), Check::Nothing));
        tokens.push((
            tok(
                0x07,
                (66 << 16) | (seq.level << 8) | ((seq.max_refs as u32) << 3) | 4,
            ),
            Check::Nothing,
        ));
        // SPS_POC: pic_order_cnt_type 1, log2_max_frame_num 4.
        tokens.push((tok(0x08, (1 << 22) | (4 << 17) | (1 << 10)), Check::Nothing));
        // SPS_POC1: cycle length 2, offset_for_non_ref_pic 0,
        // offset_for_top_to_bottom_field 0, then the partial sums 1 and 2.
        tokens.push((tok(0x1A, 2), Check::Nothing));
        tokens.push((tok(0x1A, 0), Check::Nothing));
        tokens.push((tok(0x1A, 0), Check::Nothing));
        tokens.push((tok(0x1A, 1), Check::Nothing));
        tokens.push((tok(0x1A, 2), Check::Nothing));
        tokens.push((tok(0x09, 0), Check::Nothing));
        // I slice, a reference.
        tokens.push((
            tok(0x02, (2 << 20) | (u32::from(idr) << 19) | (1 << 17)),
            Check::Nothing,
        ));
        tokens.push((tok(0x06, 0), Check::Start(k)));
        // SLICE_POC subtype 2: delta_pic_order_cnt[0].
        tokens.push((
            tok(0x0A, (2 << 22) | (deltas[k] as u32 & 0x3F_FFFF)),
            Check::Nothing,
        ));
        tokens.push((tok(0x05, frame_num), Check::Nothing));
        tokens.push((tok(0x0E, 0), Check::Nothing));
        tokens.push((tok(0x03, 26 << 16), Check::List(vec![])));
        tokens.push((tok(0x04, 0), Check::Nothing));
        tokens.push((tok(0x10, 0), Check::Nothing));
        tokens.push((tok(0x19, 0), Check::Nothing));
        tokens.push((tok(0x3F, 0), Check::Nothing));
        tokens.push((tok(0x40, 0), Check::Nothing));
        tokens.push((tok(0x41, 0), Check::End(k)));
        pictures.push(Expect {
            poc: pocs[k],
            period: 0,
            refs: (0..k).collect(),
            idr,
            no_output_of_prior_pics: false,
        });
    }
    let s = Sequence {
        seq,
        tokens,
        pictures,
    };
    let mut rng = Rng(0x0D80_0B5E_ED00_1A01);
    let shown = run(&design, &s, 2, &mut rng, "type1");
    in_output_order(&s, &shown, "type1");
    assert_eq!(shown, vec![0, 2, 1, 3], "type1: display order");
}

/// no_output_of_prior_pics_flag (C.4.4): the pictures still waiting when
/// such an IDR picture is decoded are never displayed, and their slots
/// are free again. `reorder_max` 16 keeps pictures waiting, so there is
/// something to drop.
///
/// Would catch: a dropped picture displayed after all, or a slot that
/// stays taken (the sequence then runs out of slots and `status[3]` or
/// `[6]` rises).
#[test]
fn dpb_drops_what_an_idr_says_not_to_output() {
    let design = design();
    let mut rng = Rng(0x0D80_0B5E_ED00_0002);
    let mut dropped = 0;
    for case in 0..10 {
        let s = draw(&mut rng, 40, false, true);
        let what = format!("case {case}");
        let shown = run(&design, &s, 16, &mut rng, &what);
        in_output_order(&s, &shown, &what);
        let unique: BTreeSet<usize> = shown.iter().copied().collect();
        assert_eq!(
            unique.len(),
            shown.len(),
            "{what}: a picture displayed twice"
        );
        dropped += s.pictures.len() - shown.len();
    }
    println!("{dropped} pictures dropped by no_output_of_prior_pics_flag");
    assert!(dropped > 10, "nothing was dropped");
}

/// `in_ready`, `out_valid`, `map_valid` and `disp_valid` are functions of
/// `h264_dpb`'s registers: none depends combinationally on an input port,
/// so the handshakes around it close no loop through it.
#[cfg(all(feature = "synth", feature = "timing"))]
#[test]
fn dpb_handshakes_are_functions_of_registers() {
    use reticle::ir::hier::FlattenOptions;
    use reticle::synth::{SynthOptions, run as synth_run};
    use reticle::timing::graph::{PinDirection, PointKind, TimingGraph, flatten_for_timing};

    let mut d = design();
    let id = d.top.expect("a top");
    d.flatten(id, &FlattenOptions::default())
        .unwrap_or_else(|_| panic!("h264_dpb does not flatten"));
    d.remove_unused_modules(id);
    let id = d.top.expect("the top survives");
    let mut diags = Diagnostics::new();
    synth_run(&mut d, &SynthOptions::default(), &mut diags);
    assert!(!diags.has_errors(), "h264_dpb does not synthesise");
    let module = flatten_for_timing(&d, id).expect("a flat module");
    let graph = TimingGraph::build(&module);
    for port in ["in_ready", "out_valid", "map_valid", "disp_valid"] {
        let start = graph
            .pins
            .iter()
            .find(|p| p.port == port && p.cell_type == "port" && p.direction == PinDirection::Input)
            .unwrap_or_else(|| panic!("h264_dpb has no output port `{port}`"))
            .name
            .clone();
        let start = graph.pin_by_name(&start).expect("the pin names itself");
        let mut seen = BTreeSet::new();
        let mut queue = vec![start];
        let mut inputs = BTreeSet::new();
        while let Some(pin) = queue.pop() {
            if !seen.insert(pin.raw()) {
                continue;
            }
            if pin != start && graph.is_start(pin) {
                let kind = graph
                    .start_points
                    .iter()
                    .find(|s| s.pin == pin)
                    .map(|s| s.kind);
                if kind == Some(PointKind::Port) {
                    inputs.insert(graph.pin(pin).owner.clone());
                }
                continue;
            }
            for arc in graph.fanin(pin) {
                queue.push(arc.from);
            }
        }
        assert!(
            inputs.is_empty(),
            "h264_dpb: `{port}` depends combinationally on {inputs:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// B slices: against the software model's dumps
// ---------------------------------------------------------------------------

fn python() -> Option<&'static str> {
    match Command::new("python3").arg("--version").output() {
        Ok(o) if o.status.success() => Some("python3"),
        _ => {
            println!("skipping: python3 is not installed");
            None
        }
    }
}

/// `tools/h264_model.py dump` of a committed stream: its token dump.
fn model_tokens(py: &str, name: &str) -> String {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let scratch =
        std::env::temp_dir().join(format!("reticle-h264-dpb-{}-{name}", std::process::id()));
    fs::create_dir_all(&scratch).expect("scratch directory");
    let out = Command::new(py)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .arg(root.join("tools/h264_model.py"))
        .arg("dump")
        .arg(root.join(format!("testdata/ip/h264/{name}.264")))
        .arg(&scratch)
        .output()
        .expect("run the model");
    assert!(
        out.status.success(),
        "dump of {name} failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = fs::read_to_string(scratch.join(format!("h264_tokens_{name}.txt")))
        .expect("the token dump")
        .replace("\r\n", "\n");
    let _ = fs::remove_dir_all(&scratch);
    text
}

/// A list entry of the model: the picture's index in the dump, its
/// order count, and whether it is a long-term reference.
type Entry = Option<(usize, i64, bool)>;

/// What the model says of one slice.
#[derive(Default, Clone)]
struct ModelSlice {
    pic: usize,
    b: bool,
    lists: [Vec<Entry>; 2],
    /// By refIdxL0 then refIdxL1: w1 of the implicit weights.
    implicit: Vec<Vec<Option<i64>>>,
}

/// What a token of a dumped stream is checked for as it leaves.
enum Mark {
    Nothing,
    Start(usize),
    Lists(Box<ModelSlice>),
    End(usize),
}

/// The token dump as (token, what to check), and each picture's order
/// count and whether it starts a period (an IDR picture).
type Dumped = (Vec<(u32, Mark)>, Vec<(i64, bool)>);

fn parse_model(text: &str) -> Dumped {
    let mut toks: Vec<(u32, Mark)> = Vec::new();
    let mut pics: Vec<(i64, bool)> = Vec::new();
    let mut cur = ModelSlice::default();
    let entry = |e: &str| -> Entry {
        if e == "-" {
            return None;
        }
        let f: Vec<&str> = e.split(':').collect();
        Some((
            f[0].parse().expect("a picture"),
            f[1].parse().expect("an order count"),
            f[2] == "L",
        ))
    };
    for line in text.lines() {
        let p: Vec<&str> = line.split_whitespace().collect();
        match p.first() {
            Some(&"pic") => pics.push((p[4].parse().expect("poc"), p[10] == "1")),
            Some(&"slice") => {
                cur = ModelSlice {
                    pic: pics.len() - 1,
                    b: p[3] == "1",
                    ..ModelSlice::default()
                };
            }
            Some(&"reflist") => {
                let lx = usize::from(p[1] == "l1");
                cur.lists[lx] = p[2..].iter().map(|e| entry(e)).collect();
            }
            Some(&"implicit") => {
                let r0: usize = p[1].parse().expect("refIdxL0");
                cur.implicit.resize(r0 + 1, Vec::new());
                cur.implicit[r0] = p[2..].iter().map(|w| w.parse().ok()).collect();
            }
            Some(&"tok") => {
                let t = u32::from_str_radix(p[1], 16).expect("hex");
                let mark = match t >> 24 {
                    // Residual and samples: nothing h264_dpb reads, and
                    // most of the stream.
                    0x20 | 0x21 | 0x30 => continue,
                    0x06 if t & 0xFF_FFFF == 0 => Mark::Start(pics.len() - 1),
                    0x03 => Mark::Lists(Box::new(cur.clone())),
                    0x41 => Mark::End(pics.len() - 1),
                    _ => Mark::Nothing,
                };
                toks.push((t, mark));
            }
            _ => {}
        }
    }
    (toks, pics)
}

/// 8-197, 8-201 and 8-202 as the Recommendation writes them: the entry
/// `h264_dpb` should hold for a picture at `cur` predicted from `p0` and
/// `p1`, as {no factor, list 1's is long-term, DistScaleFactor}.
fn scale_entry(cur: i64, p0: (i64, bool), p1: (i64, bool)) -> u64 {
    let tb = (cur - p0.0).clamp(-128, 127);
    let td = (p1.0 - p0.0).clamp(-128, 127);
    if p0.1 || td == 0 {
        return 1 << 12 | u64::from(p1.1) << 11;
    }
    // The Recommendation's "/" rounds towards zero, as Rust's does.
    let tx = (16384 + (td / 2).abs()) / td;
    let dsf = ((tb * tx + 32) >> 6).clamp(-1024, 1023);
    u64::from(p1.1) << 11 | (dsf as u64 & 0x7FF)
}

/// The implicit w1 an entry of the table stands for (8.4.2.3.1).
fn implicit_w1(entry: u64) -> i64 {
    if entry >> 11 != 0 {
        return 32;
    }
    let dsf = ((entry & 0x7FF) as i64) << 53 >> 53;
    let w = dsf >> 2;
    if (-64..=128).contains(&w) { w } else { 32 }
}

/// What one stream showed, for the test's own asserts.
#[derive(Default)]
struct Seen {
    b_slices: usize,
    l1_entries: usize,
    modified_l1: usize,
    exchanged: usize,
    weights: BTreeSet<i64>,
    out_of_order: usize,
}

fn run_dump(design: &Design, name: &str, text: &str, rng: &mut Rng) -> Seen {
    let (toks, pics) = parse_model(text);
    let mut seen = Seen::default();
    let mut b = Bench::new(design, 16);
    let mut slot: Vec<Option<u64>> = vec![None; pics.len()];
    let mut decoded = vec![false; pics.len()];
    let mut shown: Vec<usize> = Vec::new();
    let mut on_screen: Vec<u64> = Vec::new();
    let mut give_back: Option<u64> = None;
    let mut done_at: Option<(u64, usize)> = None;
    let mut waiting: Option<Box<ModelSlice>> = None;
    let (mut fed, mut passed) = (0usize, 0usize);
    let mut now = 0u64;
    let mut flushed_at: Option<u64> = None;
    loop {
        // The next slice's tokens are held back until this one's lists
        // have been read: a consumer would not have let them pass either.
        let iv = fed < toks.len() && !rng.chance(10);
        b.set("in_valid", 1, u64::from(iv));
        b.set("in_tok", 32, u64::from(toks[fed.min(toks.len() - 1)].0));
        let or = waiting.is_none() && !rng.chance(20);
        b.set("out_ready", 1, u64::from(or));
        b.set("disp_ready", 1, 1);
        b.set("rel_valid", 1, u64::from(give_back.is_some()));
        b.set("rel_frame", 4, give_back.unwrap_or(0));
        give_back = None;
        let pulse = done_at.is_some_and(|(at, _)| at == now);
        b.set("pic_done", 1, u64::from(pulse));
        let all_in = passed == toks.len() && done_at.is_none();
        b.set("flush", 1, u64::from(all_in));
        b.settle();

        let took = iv && b.get("in_ready") == 1;
        if waiting.is_some() && b.get("map_valid") == 1 {
            let m = waiting.take().expect("a slice");
            let what = format!("{name}: picture {}", m.pic);
            for (lx, (frames, used)) in [("map_frames", "map_used"), ("map1_frames", "map1_used")]
                .into_iter()
                .enumerate()
            {
                let frames = b.get(frames);
                let used = b.get(used);
                let list = &m.lists[lx];
                for i in 0..16 {
                    let e = list.get(i).copied().flatten();
                    assert_eq!(
                        used >> i & 1 == 1,
                        e.is_some(),
                        "{what}: list {lx} entry {i} of {list:?}, map {frames:016x} used {used:04x}"
                    );
                    if let Some((j, _, _)) = e {
                        assert_eq!(
                            Some(frames >> (4 * i) & 15),
                            slot[j],
                            "{what}: list {lx} entry {i} should be picture {j} of {list:?}; \
                             map {frames:016x}, slots {slot:?}"
                        );
                    }
                }
            }
            if m.b {
                seen.b_slices += 1;
                seen.l1_entries = seen.l1_entries.max(m.lists[1].len());
                let (j, _, long) = m.lists[1][0].expect("RefPicList1[0]");
                assert_eq!(
                    Some(b.get("col_frame")),
                    slot[j],
                    "{what}: the co-located picture"
                );
                assert_eq!(b.get("col_short"), u64::from(!long), "{what}: col_short");
                // Every pair with weighted_bipred_idc 2, else refIdxL1 0.
                let n1 = if m.implicit.is_empty() {
                    1
                } else {
                    m.lists[1].len()
                };
                for (r0, e0) in m.lists[0].iter().enumerate() {
                    for (r1, e1) in m.lists[1].iter().enumerate().take(n1) {
                        let (Some(p0), Some(p1)) = (e0, e1) else {
                            continue;
                        };
                        b.set("iw_addr", 8, (r0 << 4 | r1) as u64);
                        b.settle();
                        let got = b.get("iw_data");
                        let want = scale_entry(pics[m.pic].0, (p0.1, p0.2), (p1.1, p1.2));
                        assert_eq!(
                            got, want,
                            "{what}: the scale factor of refIdxL0 {r0} (order count {}) and \
                             refIdxL1 {r1} ({}), the picture's {}",
                            p0.1, p1.1, pics[m.pic].0
                        );
                        if let Some(w) = m.implicit.get(r0).and_then(|row| row[r1]) {
                            assert_eq!(implicit_w1(got), w, "{what}: implicit w1 of {r0}, {r1}");
                            seen.weights.insert(w);
                        }
                    }
                }
                // 8.2.4.2.3's exchange: every short-term reference on
                // one side of the picture, and more than one.
                let poc = pics[m.pic].0;
                let refs: BTreeSet<usize> =
                    m.lists.iter().flatten().flatten().map(|e| e.0).collect();
                let before = m
                    .lists
                    .iter()
                    .flatten()
                    .flatten()
                    .filter(|e| e.1 < poc)
                    .count();
                let after = m
                    .lists
                    .iter()
                    .flatten()
                    .flatten()
                    .filter(|e| e.1 > poc)
                    .count();
                if refs.len() > 1 && (before == 0 || after == 0) {
                    seen.exchanged += 1;
                }
            }
        }
        if or && b.get("out_valid") == 1 {
            let (want, mark) = &toks[passed];
            assert_eq!(b.get("out_tok"), u64::from(*want), "{name}: token {passed}");
            match mark {
                Mark::Nothing => {
                    if want >> 24 == 0x0B && want >> 23 & 1 == 1 {
                        seen.modified_l1 += 1;
                    }
                }
                Mark::Start(k) => {
                    let f = b.get("frame_idx");
                    assert!(
                        !on_screen.contains(&f),
                        "{name}: picture {k} given the display's slot"
                    );
                    for e in &mut slot {
                        if *e == Some(f) {
                            *e = None;
                        }
                    }
                    slot[*k] = Some(f);
                }
                Mark::Lists(m) => waiting = Some(m.clone()),
                Mark::End(k) => done_at = Some((now + 3 + rng.below(20) as u64, *k)),
            }
            passed += 1;
        }
        if b.get("disp_valid") == 1 {
            let f = b.get("disp_frame");
            let k = (0..pics.len())
                .find(|&k| slot[k] == Some(f) && decoded[k] && !shown.contains(&k))
                .unwrap_or_else(|| panic!("{name}: slot {f} displayed, which holds nothing new"));
            assert_eq!(
                i64::from(b.get("disp_poc") as u32 as i32),
                pics[k].0,
                "{name}: picture {k}'s order count"
            );
            shown.push(k);
            on_screen.push(f);
        }
        if on_screen.len() > 1 {
            give_back = Some(on_screen.remove(0));
        }
        b.step();
        now += 1;
        if took {
            fed += 1;
        }
        if pulse {
            let (_, k) = done_at.take().expect("a picture ending");
            decoded[k] = true;
        }
        if all_in {
            let at = *flushed_at.get_or_insert(now);
            if now - at > 2_000 {
                break;
            }
        }
        assert!(
            now < 200 * toks.len() as u64 + 400_000,
            "{name}: stalled, {passed} of {} tokens out, status {:#04x}",
            toks.len(),
            b.get("status")
        );
    }
    assert_eq!(shown.len(), pics.len(), "{name}: pictures displayed");
    // Output order: by order count within each period an IDR picture
    // starts.
    let period = |k: usize| pics[..=k].iter().filter(|p| p.1).count();
    for w in shown.windows(2) {
        assert!(
            (period(w[0]), pics[w[0]].0) < (period(w[1]), pics[w[1]].0),
            "{name}: picture {} displayed before picture {}",
            w[0],
            w[1]
        );
        if w[0] > w[1] {
            seen.out_of_order += 1;
        }
    }
    // `h264_dpb` has nothing to say of these streams. It raised
    // `status[7]` at a B slice with temporal direct prediction
    // (SLICE_DBLK[21] clear) until `h264_mvpred` built that, 4 December
    // 2026; what is left of `status[7]` is `h264_mvpred`'s `col_miss`,
    // held low here, and direct_8x8_inference_flag 0, which no stream has.
    assert_eq!(b.get("status"), 0, "{name}: status");
    seen
}

/// Every stream of the corpus with B slices, through `h264_dpb` alone:
/// the tokens are the software model's (`tools/h264_model.py dump`, run
/// here, so this skips where there is no python3), and so are the lists
/// they are held to — the model's `reflist` lines, which name pictures,
/// and its `implicit` lines.
///
/// Asserted: both lists of every slice, P and B, entry for entry by the
/// slot the picture was given; RefPicList1[0] on `col_frame` and
/// `col_short`; every scale factor the table should hold, against 8-197
/// and 8-201 written out in this file from the order counts the model
/// prints, and the implicit weight it stands for against the model's
/// own; every picture displayed once, with its order count, in output
/// order; and `status` 0 (until 4 December 2026, 0x80 for a stream with
/// temporal direct prediction, which `h264_dpb` flagged then).
///
/// Would catch: an initial list in the wrong order or started from the
/// wrong side, list 1's exchange done when it should not be, list 1's
/// modification applied to list 0 or started from list 0's prediction,
/// a scale factor from the wrong pictures or rounded another way.
/// The exchange of list 1's first two entries is in one slice,
/// `craft_b_direct`'s last (until that stream, 3 December 2026, it was
/// in none, and this test asserted so).
/// Would not catch: a long-term picture in a B slice's list — no stream
/// has one, so the long-term bits of the table are only ever 0; nor an
/// order count wrong in the model
/// too, whose check is ffmpeg's pictures (`tests/h264_model.rs`).
#[test]
fn dpb_builds_b_lists_as_the_model_does() {
    let Some(py) = python() else { return };
    let design = design();
    let mut rng = Rng(0x00D9_B5EE_D5EE_D00B);
    let mut all = Seen::default();
    for name in [
        "b_cavlc_64x48",
        "b_cavlc_skip_64x48",
        "craft_b_syntax",
        "craft_b_direct",
        "b_pyramid_64x48",
        "b_spatial_64x48",
        "b_temporal_64x48",
        "high_mix_128x96",
    ] {
        let s = run_dump(&design, name, &model_tokens(py, name), &mut rng);
        println!(
            "{name}: {} B slices, list 1 up to {} entries, {} RPLM of list 1, {} exchanges, \
             implicit w1 {:?}, {} pictures out before one decoded earlier",
            s.b_slices, s.l1_entries, s.modified_l1, s.exchanged, s.weights, s.out_of_order
        );
        all.b_slices += s.b_slices;
        all.l1_entries = all.l1_entries.max(s.l1_entries);
        all.modified_l1 += s.modified_l1;
        all.exchanged += s.exchanged;
        all.weights.extend(s.weights);
        all.out_of_order += s.out_of_order;
    }
    assert!(all.b_slices > 20, "B slices: {}", all.b_slices);
    assert!(all.l1_entries > 1, "no list 1 of two entries");
    assert!(all.modified_l1 > 0, "no modification of list 1");
    // `craft_b_direct`'s last picture follows all its references.
    assert!(all.exchanged > 0, "no slice whose lists start equal");
    assert!(all.weights.len() > 2, "implicit weights: {:?}", all.weights);
    assert!(all.out_of_order > 0, "no reordering");
}

/// A dump in the model's format, made here: periods of an IDR picture at
/// order count 0, a P picture at `x` and a non-reference B picture at
/// `y` with two entries in each list and implicit weights, for random
/// `x` and `y` — before both references, between them, after both.
fn synthetic(rng: &mut Rng, periods: usize) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    let tok = |out: &mut String, tag: u32, data: u32| {
        let _ = writeln!(out, "tok {:08x}", tag << 24 | (data & 0xFF_FFFF));
    };
    let mut index = 0;
    for _ in 0..periods {
        let x = 1 + rng.below(400) as i64;
        let y = loop {
            let y = rng.below(1200) as i64 - 400;
            if y != 0 && y != x {
                break y;
            }
        };
        // (type, order count, frame_num, reference)
        for (kind, poc, fn_, is_ref) in [
            ("I", 0i64, 0u32, true),
            ("P", x, 1, true),
            ("B", y, 2, false),
        ] {
            let idr = kind == "I";
            let _ = writeln!(
                out,
                "pic {index} {kind} poc {poc} frame_num {fn_} ref {} idr {}",
                u8::from(is_ref),
                u8::from(idr)
            );
            let ty: u32 = match kind {
                "I" => 2,
                "P" => 0,
                _ => 1,
            };
            let _ = writeln!(out, "slice 0 type {ty}");
            // 8.2.4.2.1 and 8.2.4.2.3, as they read.
            let refs = [(index - index % 3, 0i64), (index - index % 3 + 1, x)];
            let e = |r: &(usize, i64)| format!("{}:{}:S", r.0, r.1);
            let (n0, n1) = match kind {
                "P" => {
                    let _ = writeln!(out, "reflist l0 {}", e(&refs[0]));
                    (1, 1)
                }
                "B" => {
                    let mut before: Vec<(usize, i64)> =
                        refs.iter().copied().filter(|r| r.1 < y).collect();
                    before.sort_by_key(|r| -r.1);
                    let mut after: Vec<(usize, i64)> =
                        refs.iter().copied().filter(|r| r.1 > y).collect();
                    after.sort_by_key(|r| r.1);
                    let l0: Vec<(usize, i64)> = before.iter().chain(&after).copied().collect();
                    let mut l1: Vec<(usize, i64)> = after.iter().chain(&before).copied().collect();
                    if l1 == l0 {
                        l1.swap(0, 1);
                    }
                    for (lx, l) in [l0.clone(), l1.clone()].iter().enumerate() {
                        let names: Vec<String> = l.iter().map(&e).collect();
                        let _ = writeln!(out, "reflist l{lx} {}", names.join(" "));
                    }
                    for (r0, p0) in l0.iter().enumerate() {
                        let ws: Vec<String> = l1
                            .iter()
                            .map(|p1| {
                                implicit_w1(scale_entry(y, (p0.1, false), (p1.1, false)))
                                    .to_string()
                            })
                            .collect();
                        let _ = writeln!(out, "implicit {r0} {}", ws.join(" "));
                    }
                    (2, 2)
                }
                _ => (1, 1),
            };
            tok(&mut out, 0x01, 1 << 12 | 1);
            tok(&mut out, 0x07, 77 << 16 | 30 << 8 | 2 << 3 | 0b110);
            tok(&mut out, 0x08, 4 << 17 | 16 << 12 | 1 << 10);
            tok(
                &mut out,
                0x02,
                ty << 20 | u32::from(idr) << 19 | u32::from(is_ref) << 17 | 2 << 11,
            );
            tok(&mut out, 0x06, 0);
            tok(&mut out, 0x0A, poc as u32 & 0xFFFF);
            tok(&mut out, 0x05, (n0 - 1) << 20 | (n1 - 1) << 16 | fn_);
            if is_ref {
                tok(&mut out, 0x0E, 0);
            }
            tok(&mut out, 0x03, 26 << 16);
            tok(&mut out, 0x04, 1 << 21);
            tok(&mut out, 0x40, 0);
            tok(&mut out, 0x41, 0);
            index += 1;
        }
    }
    out
}

/// DistScaleFactor and the exchange of 8.2.4.2.3 over distances and
/// orders the corpus does not have: 300 B pictures at random order
/// counts before, between and after their two references, up to 800
/// apart, so that tb and td are clipped, negative, and the factor is
/// clipped and out of the implicit weights' range.
///
/// Against 8-197, 8-201, 8-202 and 8.2.4.2.3 written out in this file,
/// by the same hand as the hardware. Would catch: a step of the division
/// or of the multiplication wrong, a sign, a clip, the rounding — "tx
/// without |td / 2|" passes the corpus's streams, whose pictures are six
/// apart at most, and fails this — and the exchange left out, for the
/// reading of it written here. Would not catch a misreading both share:
/// the streams above, and the whole decoder against ffmpeg, are that
/// check, and no stream has the exchange.
#[test]
fn dpb_scale_factors_and_the_exchange_match_the_formulas() {
    let design = design();
    let mut rng = Rng(0x00D9_B5EE_D5CA_1E00);
    let text = synthetic(&mut rng, 300);
    let s = run_dump(&design, "synthetic", &text, &mut rng);
    println!(
        "{} B slices, {} with the exchange, implicit w1 from {:?} to {:?}, {} values",
        s.b_slices,
        s.exchanged,
        s.weights.first(),
        s.weights.last(),
        s.weights.len()
    );
    assert_eq!(s.b_slices, 300);
    assert!(s.exchanged > 100, "exchanges: {}", s.exchanged);
    assert!(s.weights.len() > 60, "implicit weights: {:?}", s.weights);
}
