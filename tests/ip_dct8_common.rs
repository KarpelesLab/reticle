//! `ip/video/dct8_common`: the inverse DCT, the inverse quantiser, the
//! bitstream window and the row writer that `jpeg_dec` and `mpeg2_dec`
//! share, and the reduced transforms and the short-row writer `jpeg_dec`
//! decodes to a fraction of the size with.
//!
//! | Test | What it proves |
//! |------|----------------|
//! | `idct8_model_meets_annex_a` | the model of `idct8` against H.262 Annex A (02/2000): the IEEE 1180 random-block statistics over 10 000 blocks of each of the six input conditions, and the Annex's requirements 1, 3 and 4 |
//! | `idct8_is_its_model` | the RTL against the model, bit for bit, on 3 000 random-test blocks, the 4 096 blocks of requirement 4, sparse blocks written in random order, F\[7\]\[7\] toggled at random, and the output stalled at random |
//! | `idct8_runs_the_whole_random_block_test` (ignored: a minute) | the 60 000 blocks through the RTL itself, statistics measured on its outputs |
//! | `idct8_takes_128_cycles_a_block` | the rate the header states, counted |
//! | `coef_iq_is_the_reconstruction_formula` | H.262 7.4.1–7.4.4 and T.81's dequantisation against a transcription of 7.4.5, every scan position both scans, matrices written in zig-zag order, and the parity of the sum |
//! | `bitwin_gives_back_the_bits_it_was_given` | random consumption from 0 to 32 bits against the bit string, some of it more than the window holds, and `clr` |
//! | `blk_wr_puts_each_row_where_frame_addr_says` | rows at random places and slots read back through the layout as `tests/ip_h264_dec.rs` writes it |
//! | `idct_red_model_is_within_1_of_the_real_reduced_transform` | the model of `idct_red` against the real-number IDCT averaged over each square, the transform its README defines, over the random-block test's blocks at 1/2, 1/4 and 1/8; no simulation |
//! | `idct_red_is_its_model` | `idct_red` against its model bit for bit, blocks of all three sizes interleaved, every non-zero coefficient written in random order, input and output stalled |
//! | `idct_red_cycles_a_block` | 49 cycles a 4x4 block and 41 a 2x2, counted; the 1x1 figure printed |
//! | `row_wr_puts_each_row_where_frame_addr_says` | rows of 8, 4, 2 and 1 samples read back through the layout, a lone sample's neighbour kept |
//! | `fault_*` | that the comparisons fail when the RTL is wrong, and which comparison sees what |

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

use dct8::{
    Drive, Ieee1180Rand, Layout, Memory, Patch, Rng, STALLING, STEADY, Sim, design, idct_model,
    idct_real, idct_reduced_model, idct_reduced_reference, idct_reference, round_away,
};

const PKG: [&str; 1] = ["ip/video/dct8_common"];

// ---------------------------------------------------------------------------
// The IEEE 1180 statistics
// ---------------------------------------------------------------------------

/// The six input conditions of the random-block test: samples in
/// [-l, h], and their negation.
const CONDITIONS: [(i64, i64, i64); 6] = [
    (256, 255, 1),
    (256, 255, -1),
    (5, 5, 1),
    (5, 5, -1),
    (300, 300, 1),
    (300, 300, -1),
];

/// The figures IEEE 1180 bounds, over `n` blocks of one condition.
#[derive(Debug, Default, Clone, Copy)]
struct Stats {
    /// Largest |error| at any position of any block (bound: 1).
    peak: i32,
    /// Largest mean square error at one position (bound: 0.06).
    pmse: f64,
    /// Mean square error over all positions (bound: 0.02).
    omse: f64,
    /// Largest |mean error| at one position (bound: 0.015).
    pme: f64,
    /// |Mean error| over all positions (bound: 0.0015).
    ome: f64,
}

impl Stats {
    fn of(errors: &[[i32; 64]]) -> Stats {
        let n = errors.len() as f64;
        let mut sum = [0i64; 64];
        let mut sq = [0i64; 64];
        let mut peak = 0;
        for e in errors {
            for i in 0..64 {
                peak = peak.max(e[i].abs());
                sum[i] += i64::from(e[i]);
                sq[i] += i64::from(e[i] * e[i]);
            }
        }
        let mut s = Stats {
            peak,
            ..Stats::default()
        };
        let mut ome = 0.0;
        for i in 0..64 {
            let m = sum[i] as f64 / n;
            let q = sq[i] as f64 / n;
            s.pmse = s.pmse.max(q);
            s.omse += q / 64.0;
            s.pme = s.pme.max(m.abs());
            ome += m / 64.0;
        }
        s.ome = f64::abs(ome);
        s
    }

    fn passes(&self) -> bool {
        self.peak <= 1
            && self.pmse <= 0.06
            && self.omse <= 0.02
            && self.pme <= 0.015
            && self.ome <= 0.0015
    }
}

/// `n` blocks of one condition, from the generator restarted at 1 as the
/// procedure does for each.
fn condition_blocks(l: i64, h: i64, sign: i64, n: usize) -> Vec<[i32; 64]> {
    let mut r = Ieee1180Rand::default();
    (0..n).map(|_| r.block(l, h, sign)).collect()
}

fn errors_against_reference(blocks: &[[i32; 64]], outs: &[[i32; 64]]) -> Vec<[i32; 64]> {
    blocks
        .iter()
        .zip(outs)
        .map(|(b, o)| {
            let r = idct_reference(b);
            let mut e = [0i32; 64];
            for i in 0..64 {
                e[i] = o[i] - r[i];
            }
            e
        })
        .collect()
}

/// Requirement 4's set F: B[0][0] = i - 2048, B[7][7] = 1 when that is
/// even, every other coefficient 0.
fn requirement_4_blocks() -> Vec<[i32; 64]> {
    (0..4096)
        .map(|i| {
            let mut b = [0i32; 64];
            b[0] = i - 2048;
            b[63] = i32::from(b[0] % 2 == 0);
            b
        })
        .collect()
}

/// Requirement 3, for one block: when every f'(x, y) is in [-384, 383],
/// f' > 256 must give 255, f' < -257 must give -256, and elsewhere the
/// output is within 2 of f''. `None` when the requirement does not
/// apply; otherwise whether it holds.
fn requirement_3(coef: &[i32; 64], out: &[i32; 64]) -> Option<bool> {
    let f = idct_real(coef);
    let fi: Vec<i32> = f.iter().map(|v| round_away(*v)).collect();
    if fi.iter().any(|v| !(-384..=383).contains(v)) {
        return None;
    }
    Some(fi.iter().zip(out).all(|(&p, &o)| {
        if p > 256 {
            o == 255
        } else if p < -257 {
            o == -256
        } else {
            (o - p.clamp(-256, 255)).abs() <= 2
        }
    }))
}

/// The model of `idct8` against H.262 Annex A, edition 02/2000, which
/// names the IEEE 1180 test and adds four numbered requirements:
///
/// 1. every output in [-256, 255];
/// 2. the IEEE 1180 test: for each of the six conditions, 10 000 blocks
///    of random samples transformed forward in double precision, rounded
///    and limited to twelve bits; the transform's outputs against the
///    saturated, rounded real-number IDCT, with the five bounds of
///    `Stats` (quoted: the test's text is not staged here, and the
///    bounds and generator are as the test is commonly published);
/// 3. the saturation behaviour, for every block of the random test it
///    applies to;
/// 4. a peak error of at most 1 over the 4 096 blocks of set F.
///
/// And an all-zero block gives an all-zero block.
///
/// Would catch: any constant, rounding or saturation choice that moves
/// the transform measurably from the real-number one — the figures for
/// 13 fractional bits in the constants and 3 between the passes fail the
/// overall mean square error, which is how 4 was chosen. Would not
/// catch: anything about the RTL, which `idct8_is_its_model` holds to
/// this model.
#[test]
fn idct8_model_meets_annex_a() {
    let mut applied3 = 0;
    for (l, h, sign) in CONDITIONS {
        let blocks = condition_blocks(l, h, sign, 10_000);
        let outs: Vec<[i32; 64]> = blocks.iter().map(idct_model).collect();
        for o in &outs {
            assert!(o.iter().all(|v| (-256..=255).contains(v)), "requirement 1");
        }
        let s = Stats::of(&errors_against_reference(&blocks, &outs));
        println!(
            "L={l} H={h} sign {sign:+}: peak {} pmse {:.4} omse {:.4} pme {:.4} ome {:.5}",
            s.peak, s.pmse, s.omse, s.pme, s.ome
        );
        assert!(s.passes(), "condition ({l}, {h}, {sign}) fails: {s:?}");
        for (b, o) in blocks.iter().zip(&outs) {
            if let Some(ok) = requirement_3(b, o) {
                applied3 += 1;
                assert!(ok, "requirement 3 fails for {b:?}");
            }
        }
    }
    println!("requirement 3 applied to {applied3} of the 60 000 blocks, and held");
    assert!(applied3 > 10_000, "requirement 3 hardly applied");
    let mut peak4 = 0;
    for b in requirement_4_blocks() {
        let r = idct_reference(&b);
        let o = idct_model(&b);
        for i in 0..64 {
            peak4 = peak4.max((o[i] - r[i]).abs());
        }
    }
    println!("requirement 4: peak error {peak4} over 4096 blocks");
    assert!(peak4 <= 1);
    assert_eq!(idct_model(&[0; 64]), [0; 64]);
}

// ---------------------------------------------------------------------------
// The RTL
// ---------------------------------------------------------------------------

/// A block for the RTL: its coefficients, and whether `c_mm` toggles
/// F[7][7].
#[derive(Clone)]
struct Job {
    coef: [i32; 64],
    mm: bool,
}

impl Job {
    /// What the RTL must output: the model of the block as toggled.
    fn want(&self) -> [i32; 64] {
        let mut c = self.coef;
        if self.mm {
            c[63] ^= 1;
        }
        idct_model(&c)
    }
}

/// Runs `jobs` through `idct8`, writing each block's non-zero
/// coefficients in a random order, and collects the rows. Also returns
/// the cycles taken.
fn run_idct(
    design: &'static reticle::ir::Design,
    jobs: &[Job],
    drive: Drive,
) -> (Vec<[i32; 64]>, u64) {
    let mut sim = Sim::new(design);
    let mut rng = Rng(drive.seed | 1);
    for (n, w) in [
        ("c_we", 1),
        ("c_addr", 6),
        ("c_data", 12),
        ("c_done", 1),
        ("c_mm", 1),
        ("c_tag", 8),
        ("o_ready", 1),
    ] {
        sim.set(n, w, 0);
    }
    sim.set("rst_n", 1, 0);
    sim.step();
    sim.set("rst_n", 1, 1);
    let mut outs = vec![[0i32; 64]; jobs.len()];
    let mut rows_seen = vec![0u8; jobs.len()];
    let mut next_job = 0usize;
    let mut writes: Vec<(usize, i32)> = Vec::new();
    let mut loading = false;
    let mut done_rows = 0usize;
    let mut cycles = 0u64;
    while done_rows < 8 * jobs.len() {
        cycles += 1;
        assert!(cycles < 2_000 * (jobs.len() as u64 + 10), "idct8 stopped");
        if !loading && next_job < jobs.len() {
            let mut w: Vec<(usize, i32)> = jobs[next_job]
                .coef
                .iter()
                .enumerate()
                .filter(|(_, c)| **c != 0)
                .map(|(i, c)| (i, *c))
                .collect();
            // A random order, and sometimes a zero written on purpose.
            for i in (1..w.len()).rev() {
                let j = rng.below(i as u64 + 1) as usize;
                w.swap(i, j);
            }
            if rng.chance(20) {
                w.push((rng.below(64) as usize, 0));
                if let Some(&(a, _)) = w.last()
                    && jobs[next_job].coef[a] != 0
                {
                    w.pop();
                }
            }
            writes = w;
            loading = true;
        }
        let c_ready = sim.get("c_ready") != 0;
        let mut we = false;
        let mut done = false;
        if loading && c_ready && !rng.chance(drive.stall) {
            if let Some((a, c)) = writes.pop() {
                we = true;
                sim.set("c_addr", 6, a as u64);
                sim.set("c_data", 12, (c as u64) & 0xFFF);
                // The last write and c_done together, half the time.
                done = writes.is_empty() && rng.chance(50);
            } else {
                done = true;
            }
        }
        sim.set("c_we", 1, u64::from(we));
        sim.set("c_done", 1, u64::from(done));
        sim.set(
            "c_mm",
            1,
            u64::from(done && jobs[next_job.min(jobs.len() - 1)].mm),
        );
        sim.set("c_tag", 8, (next_job & 0xFF) as u64);
        if done {
            loading = false;
            next_job += 1;
        }
        let ready = !rng.chance(drive.stall);
        sim.set("o_ready", 1, u64::from(ready));
        if ready && sim.get("o_valid") != 0 {
            let row = sim.get("o_row") as usize;
            let tag = sim.get("o_tag") as usize;
            let data = sim.get_wide("o_data");
            // The block this tag names: the oldest one whose rows are
            // not all out with that low byte.
            let j = (0..jobs.len())
                .find(|&j| (j & 0xFF) == tag && rows_seen[j] < 8)
                .expect("a row for a block that was not sent");
            assert_eq!(
                usize::from(rows_seen[j]),
                row,
                "block {j}: rows out of order"
            );
            for x in 0..8 {
                let v = ((data >> (9 * x)) & 0x1FF) as i32;
                outs[j][row * 8 + x] = if v >= 256 { v - 512 } else { v };
            }
            rows_seen[j] += 1;
            done_rows += 1;
        }
        sim.step();
    }
    (outs, cycles)
}

fn idct_design(patches: &[Patch<'_>]) -> &'static reticle::ir::Design {
    design(&PKG, "idct8", patches, &[])
}

/// The jobs `idct8_is_its_model` runs: random-test blocks of each
/// condition, set F, sparse blocks, F[7][7] toggled at random.
fn model_jobs(per_condition: usize) -> Vec<Job> {
    let mut rng = Rng(99);
    let mut jobs = Vec::new();
    for (l, h, sign) in CONDITIONS {
        for b in condition_blocks(l, h, sign, per_condition) {
            jobs.push(Job {
                coef: b,
                mm: rng.chance(30),
            });
        }
    }
    for b in requirement_4_blocks() {
        jobs.push(Job { coef: b, mm: false });
    }
    // Sparse blocks: a few coefficients anywhere, extremes included.
    for _ in 0..300 {
        let mut c = [0i32; 64];
        for _ in 0..rng.below(6) {
            let v = match rng.below(4) {
                0 => 2047,
                1 => -2048,
                _ => (rng.below(4095) as i32) - 2047,
            };
            c[rng.below(64) as usize] = v;
        }
        jobs.push(Job {
            coef: c,
            mm: rng.chance(50),
        });
    }
    jobs
}

fn check_against_model(outs: &[[i32; 64]], jobs: &[Job]) -> Result<(), String> {
    for (k, (o, j)) in outs.iter().zip(jobs).enumerate() {
        let want = j.want();
        if *o != want {
            let at = (0..64).find(|&i| o[i] != want[i]).expect("a difference");
            return Err(format!(
                "block {k}: f[{}][{}] is {}, the model says {} (of {} blocks)",
                at / 8,
                at % 8,
                o[at],
                want[at],
                jobs.len()
            ));
        }
    }
    Ok(())
}

/// The RTL against its model, bit for bit: 500 blocks of each random-test
/// condition, the 4 096 of requirement 4, 300 sparse ones, with F[7][7]
/// toggled at random, written in random order with a stray zero now and
/// then, and the input and output held back three cycles in ten.
///
/// Would catch: any difference between the RTL and the arithmetic the
/// model and the README describe — a constant, a rounding, a sign, the
/// transpose, the mask that makes unwritten words zero, the toggle, rows
/// out of order or for the wrong block. Would not catch: a mistake the
/// RTL and the model share, which is what `idct8_model_meets_annex_a`
/// is for.
#[test]
fn idct8_is_its_model() {
    let jobs = model_jobs(500);
    let (outs, cycles) = run_idct(idct_design(&[]), &jobs, STALLING);
    check_against_model(&outs, &jobs).unwrap_or_else(|e| panic!("{e}"));
    println!(
        "{} blocks equal to the model, {cycles} cycles with stalls",
        jobs.len()
    );
}

/// The whole random-block test, measured on the RTL's own outputs.
#[test]
#[ignore = "a minute of simulation"]
fn idct8_runs_the_whole_random_block_test() {
    let d = idct_design(&[]);
    for (l, h, sign) in CONDITIONS {
        let blocks = condition_blocks(l, h, sign, 10_000);
        let jobs: Vec<Job> = blocks
            .iter()
            .map(|b| Job {
                coef: *b,
                mm: false,
            })
            .collect();
        let (outs, _) = run_idct(d, &jobs, STEADY);
        let s = Stats::of(&errors_against_reference(&blocks, &outs));
        println!(
            "RTL, L={l} H={h} sign {sign:+}: peak {} pmse {:.4} omse {:.4} pme {:.4} ome {:.5}",
            s.peak, s.pmse, s.omse, s.pme, s.ome
        );
        assert!(
            s.passes(),
            "condition ({l}, {h}, {sign}) fails on the RTL: {s:?}"
        );
    }
}

/// 128 cycles a block in steady state: eight reads a vector, sixteen
/// vectors, and one cycle between blocks to start the next. Counted over
/// 200 blocks with the coefficients loaded ahead and the output never
/// held back, so the figure is the transform's alone.
#[test]
fn idct8_takes_128_cycles_a_block() {
    let mut rng = Rng(5);
    let jobs: Vec<Job> = (0..200)
        .map(|_| {
            let mut c = [0i32; 64];
            c[0] = (rng.below(2000) as i32) - 1000;
            Job { coef: c, mm: false }
        })
        .collect();
    let (_, cycles) = run_idct(idct_design(&[]), &jobs, Drive { stall: 0, ..STEADY });
    let per = cycles as f64 / 200.0;
    println!("{cycles} cycles for 200 blocks: {per:.1} a block");
    assert!(cycles <= 200 * 129 + 40, "{cycles} cycles for 200 blocks");
}

// ---------------------------------------------------------------------------
// coef_iq and scan8
// ---------------------------------------------------------------------------

/// H.262 Figure 7-2, scan[0][v][u], as printed: the scan position of each
/// natural place. (T.81 Figure A.6 is the same pattern.)
const FIG_7_2: [[usize; 8]; 8] = [
    [0, 1, 5, 6, 14, 15, 27, 28],
    [2, 4, 7, 13, 16, 26, 29, 42],
    [3, 8, 12, 17, 25, 30, 41, 43],
    [9, 11, 18, 24, 31, 40, 44, 53],
    [10, 19, 23, 32, 39, 45, 52, 54],
    [20, 22, 33, 38, 46, 51, 55, 60],
    [21, 34, 37, 47, 50, 56, 59, 61],
    [35, 36, 48, 49, 57, 58, 62, 63],
];

/// H.262 Figure 7-3, scan[1][v][u], as printed.
const FIG_7_3: [[usize; 8]; 8] = [
    [0, 4, 6, 20, 22, 36, 38, 52],
    [1, 5, 7, 21, 23, 37, 39, 53],
    [2, 8, 19, 24, 34, 40, 50, 54],
    [3, 9, 18, 25, 35, 41, 51, 55],
    [10, 17, 26, 30, 42, 46, 56, 60],
    [11, 16, 27, 31, 43, 47, 57, 61],
    [12, 15, 28, 32, 44, 48, 58, 62],
    [13, 14, 29, 33, 45, 49, 59, 63],
];

/// The natural address of scan position `k`, from the figures.
fn natural(alt: bool, k: usize) -> usize {
    let fig = if alt { &FIG_7_3 } else { &FIG_7_2 };
    (0..64)
        .find(|&i| fig[i / 8][i % 8] == k)
        .expect("a permutation")
}

/// H.262 7.4.5, transcribed: one coefficient before saturation.
fn reconstruct(level: i32, w: i32, qs: i32, nonintra: bool) -> i32 {
    let k = if nonintra { level.signum() } else { 0 };
    // "/" truncates toward zero (4.1), as Rust's does.
    (2 * level + k) * w * qs / 32
}

/// `coef_iq` against the reconstruction formula, for 20 000 random levels
/// across both scans, all four matrices (written in zig-zag order,
/// random values 1 to 255), the scale from 1 to 112, intra and non-intra,
/// and the W override; JPEG's use (scale 16, W the quantisation table's
/// entry) is among them. Then the parity `o_par` reports against the sum
/// of each block's outputs.
///
/// Would catch: a wrong entry in either scan table (as positions, against
/// the figures as printed), a matrix written in natural rather than
/// zig-zag order, rounding instead of truncation, k applied to intra
/// levels or to zero, saturation at the wrong bound or with the wrong
/// sign, -2048 mishandled, a wrong parity. Would not catch: a misreading
/// of 7.4 shared with the transcription above.
#[test]
fn coef_iq_is_the_reconstruction_formula() {
    let d = design(&PKG, "coef_iq", &[], &[]);
    let mut sim = Sim::new(d);
    let mut rng = Rng(3);
    for (n, w) in [
        ("m_we", 1),
        ("m_sel", 2),
        ("m_k", 6),
        ("m_data", 8),
        ("i_valid", 1),
        ("i_first", 1),
        ("i_k", 6),
        ("i_alt", 1),
        ("i_level", 12),
        ("i_wsel", 2),
        ("i_wovr", 1),
        ("i_w", 8),
        ("i_qs", 7),
        ("i_nonintra", 1),
    ] {
        sim.set(n, w, 0);
    }
    sim.set("rst_n", 1, 0);
    sim.step();
    sim.set("rst_n", 1, 1);
    // Matrices, in zig-zag order: mats[sel][natural].
    let mut mats = [[0i32; 64]; 4];
    for (sel, mat) in mats.iter_mut().enumerate() {
        for k in 0..64 {
            let v = 1 + rng.below(255) as i32;
            mat[natural(false, k)] = v;
            sim.set("m_we", 1, 1);
            sim.set("m_sel", 2, sel as u64);
            sim.set("m_k", 6, k as u64);
            sim.set("m_data", 8, v as u64);
            sim.step();
        }
    }
    sim.set("m_we", 1, 0);
    // Levels, in blocks of up to eight; expected outputs three cycles on.
    let mut expect: std::collections::VecDeque<(usize, i32, bool, i32)> = Default::default();
    let mut block_sum = 0i32;
    let mut in_block = 0;
    let mut checked = 0;
    let mut parities = 0;
    for _ in 0..20_000 {
        let first = in_block == 0;
        in_block = (in_block + 1) % 8;
        let alt = rng.chance(50);
        let k = rng.below(64) as usize;
        let level: i32 = match rng.below(6) {
            0 => -2048,
            1 => 2047,
            2 => (rng.below(21) as i32) - 10,
            _ => (rng.below(4096) as i32) - 2048,
        };
        let (wovr, wsel) = (rng.chance(20), rng.below(4) as usize);
        let wv = 1 + rng.below(255) as i32;
        let jpeg = rng.chance(25);
        let qs = if jpeg { 16 } else { 1 + rng.below(112) as i32 };
        let nonintra = !jpeg && rng.chance(50);
        let nat = natural(alt, k);
        let w = if wovr { wv } else { mats[wsel][nat] };
        let want = reconstruct(level, w, qs, nonintra).clamp(-2048, 2047);
        sim.set("i_valid", 1, 1);
        sim.set("i_first", 1, u64::from(first));
        sim.set("i_k", 6, k as u64);
        sim.set("i_alt", 1, u64::from(alt));
        sim.set("i_level", 12, (level as u64) & 0xFFF);
        sim.set("i_wsel", 2, wsel as u64);
        sim.set("i_wovr", 1, u64::from(wovr));
        sim.set("i_w", 8, wv as u64);
        sim.set("i_qs", 7, qs as u64);
        sim.set("i_nonintra", 1, u64::from(nonintra));
        expect.push_back((nat, want, first, level));
        sim.step();
        if expect.len() >= 3 {
            let (nat, want, first, level) = expect.pop_front().expect("queued");
            assert_eq!(sim.get("o_valid"), 1);
            let got = sim.get("o_coef") as i32;
            let got = if got >= 2048 { got - 4096 } else { got };
            assert_eq!(
                (sim.get("o_addr") as usize, got),
                (nat, want),
                "level {level}"
            );
            if first {
                block_sum = 0;
            }
            block_sum += got;
            assert_eq!(sim.get("o_par"), u64::from(block_sum & 1 != 0), "parity");
            checked += 1;
            parities += 1;
        }
    }
    println!("{checked} coefficients and {parities} parities as 7.4 says");
}

// ---------------------------------------------------------------------------
// bitwin
// ---------------------------------------------------------------------------

/// Feeds random bytes at random moments and consumes random amounts from 0
/// to 32, mostly no more than the window holds but one time in eight
/// whatever comes (which must empty it, a byte taken in that cycle then
/// its first), and now and then `clr`; checks `count` and every bit of
/// `peek` against the bit string, including that bits past `count` read
/// as zero. Returns how many windows were checked.
fn bitwin_against_the_bits(patches: &[Patch<'_>]) -> Result<usize, String> {
    let d = design(&PKG, "bitwin", patches, &[]);
    let mut sim = Sim::new(d);
    let mut rng = Rng(11);
    let bytes: Vec<u8> = (0..4000).map(|_| rng.next() as u8).collect();
    let bit = |i: usize| (bytes[i / 8] >> (7 - i % 8)) & 1;
    for (n, w) in [("clr", 1), ("in_byte", 8), ("in_valid", 1), ("skip", 6)] {
        sim.set(n, w, 0);
    }
    sim.set("rst_n", 1, 0);
    sim.step();
    sim.set("rst_n", 1, 1);
    let (mut fed, mut pos) = (0usize, 0usize);
    let (mut checks, mut over) = (0, 0);
    while pos + 64 < bytes.len() * 8 && fed < bytes.len() {
        let iv = rng.chance(70);
        let clr = rng.chance(1);
        sim.set("in_valid", 1, u64::from(iv));
        sim.set("in_byte", 8, u64::from(bytes[fed]));
        sim.set("clr", 1, u64::from(clr));
        let count = sim.get("count") as usize;
        if count != fed * 8 - pos {
            return Err(format!(
                "window {checks}: count {count}, {} bits are left",
                fed * 8 - pos
            ));
        }
        let peek = sim.get("peek");
        for i in 0..32 {
            let want = if i < count { bit(pos + i) } else { 0 };
            if ((peek >> (31 - i)) & 1) as u8 != want {
                return Err(format!("window {checks}: bit {i} is not {want}"));
            }
        }
        checks += 1;
        let ask = rng.below(33) as usize;
        let skip = if rng.chance(12) { ask } else { ask.min(count) };
        if skip > count {
            over += 1;
        }
        sim.set("skip", 6, skip as u64);
        let took = iv && sim.get("in_ready") != 0;
        if clr && took {
            return Err(format!("window {checks}: a byte taken in a clr cycle"));
        }
        sim.step();
        pos = if clr { fed * 8 } else { pos + skip.min(count) };
        if took {
            fed += 1;
        }
    }
    println!("{checks} windows checked over {pos} bits, {over} asked for more than they held");
    Ok(checks)
}

/// The window against the bit string it was given.
///
/// Would catch: bits in the wrong order, a byte lost or taken twice, the
/// count wrong after a cycle that both takes a byte and consumes bits, a
/// byte placed wrong when the window is asked for more than it holds
/// (`mpeg2_dec` does that at the end of a stream), `clr` leaving bits.
/// Would not catch: anything about a codec's use of it.
#[test]
fn bitwin_gives_back_the_bits_it_was_given() {
    bitwin_against_the_bits(&[]).unwrap_or_else(|e| panic!("{e}"));
}

/// The window not saturating: asked for more than it holds, it keeps a
/// count below zero (as it did before `mpeg2_dec` stopped clamping its
/// skip, when nothing asked).
#[test]
fn fault_bitwin_does_not_saturate() {
    let e = bitwin_against_the_bits(&[(
        "bitwin.v",
        "end else if (over) begin",
        "end else if (1'b0) begin",
    )])
    .expect_err("an unsaturated window passed");
    println!("{e}");
}

// ---------------------------------------------------------------------------
// blk_wr
// ---------------------------------------------------------------------------

/// 3 000 rows of random samples at random slots, planes and places,
/// written through an `sdram_burst` port that stalls three cycles in ten,
/// then every one read back through the layout written again in Rust.
///
/// Would catch: a row at the wrong place, bytes swapped within a word, a
/// beat lost, a command issued inside a burst, `idle` high with a beat
/// still to go. Would not catch: anything about `frame_addr` that the
/// test's own copy of the layout shares, which `sdram_burst`'s own test
/// holds to its README.
#[test]
fn blk_wr_puts_each_row_where_frame_addr_says() {
    let layout = Layout { tw: 10, th: 8 };
    let tw = layout.tw.to_string();
    let th = layout.th.to_string();
    let d = design(&PKG, "blk_wr", &[], &[("TW", &tw), ("TH", &th)]);
    let mut sim = Sim::new(d);
    let mut rng = Rng(17);
    for (n, w) in [
        ("r_valid", 1),
        ("r_slot", 4),
        ("r_plane", 2),
        ("r_x", 11),
        ("r_y", 11),
        ("cmd_ready", 1),
        ("wr_ready", 1),
    ] {
        sim.set(n, w, 0);
    }
    sim.set("r_data", 64, 0);
    sim.set("rst_n", 1, 0);
    sim.step();
    sim.set("rst_n", 1, 1);
    let mut mem = Memory::default();
    let mut want: std::collections::HashMap<(u32, usize, u32, u32), u8> = Default::default();
    let mut sent = 0;
    let mut row = None;
    let mut cycles = 0u64;
    while sent < 3000 || mem.writing.is_some() || sim.get("idle") == 0 {
        cycles += 1;
        assert!(cycles < 100_000, "blk_wr stopped");
        if row.is_none() && sent < 3000 {
            let slot = rng.below(4) as u32;
            let plane = rng.below(3) as usize;
            let (w, h): (u32, u32) = if plane == 0 { (320, 256) } else { (160, 128) };
            let x = 8 * rng.below(u64::from(w / 8)) as u32;
            let y = rng.below(u64::from(h)) as u32;
            let data: Vec<u8> = (0..8).map(|_| rng.next() as u8).collect();
            row = Some((slot, plane, x, y, data));
        }
        let rv = row.is_some() && rng.chance(80);
        sim.set("r_valid", 1, u64::from(rv));
        if let Some((slot, plane, x, y, data)) = &row {
            sim.set("r_slot", 4, u64::from(*slot));
            sim.set("r_plane", 2, *plane as u64);
            sim.set("r_x", 11, u64::from(*x));
            sim.set("r_y", 11, u64::from(*y));
            let v = data
                .iter()
                .rev()
                .fold(0u64, |a, b| (a << 8) | u64::from(*b));
            sim.set("r_data", 64, v);
        }
        let cr = !rng.chance(30);
        let wr = !rng.chance(30);
        sim.set("cmd_ready", 1, u64::from(cr));
        sim.set("wr_ready", 1, u64::from(wr));
        if sim.get("cmd_valid") != 0 && cr {
            assert!(mem.writing.is_none(), "a command inside a burst");
            assert_eq!(sim.get("cmd_len"), 3);
            mem.writing = Some((sim.get("cmd_addr") as u32, 3, 0));
        }
        if sim.get("wr_valid") != 0 && wr {
            let (a, len, k) = mem.writing.expect("a beat outside a burst");
            mem.words.insert(a + k, sim.get("wr_data") as u16);
            mem.writing = (k != len).then_some((a, len, k + 1));
        }
        if sim.get("idle") != 0 {
            assert!(mem.writing.is_none(), "idle with a beat to go");
        }
        if rv && sim.get("r_ready") != 0 {
            let (slot, plane, x, y, data) = row.take().expect("a row");
            for (i, b) in data.iter().enumerate() {
                want.insert((slot, plane, x + i as u32, y), *b);
            }
            sent += 1;
        }
        sim.step();
    }
    for (&(slot, plane, x, y), &b) in &want {
        assert_eq!(
            mem.sample(layout, slot, plane, x, y),
            Some(b),
            "slot {slot} plane {plane} ({x}, {y})"
        );
    }
    println!(
        "{sent} rows, {} samples where the layout says, {cycles} cycles",
        want.len()
    );
}

// ---------------------------------------------------------------------------
// idct_red: the reduced transforms
// ---------------------------------------------------------------------------

/// The model of `idct_red` against the real-number reduced transform —
/// the real-number IDCT averaged over each s x s square — on the
/// random-block test's 60 000 blocks at each of 1/2, 1/4 and 1/8, and
/// every DC alone. The constants are also checked against the header's
/// table and the symmetry the RTL relies on. No simulation.
///
/// Would catch: the model not computing the box average it is defined as
/// (a constant, a pass, a rounding, a coefficient left out), and the
/// symmetry M[N-1-n][k] = (-1)^k M[n][k] failing after rounding (the RTL
/// holds only half the rows). Would not catch: a mistake in the RTL,
/// which `idct_red_is_its_model` is for.
#[test]
fn idct_red_model_is_within_1_of_the_real_reduced_transform() {
    assert_eq!(
        dct8::idct_reduced_constants(1)[..2],
        [
            [2896, 3711, 2676, 1303, 0, -871, -1108, -738],
            [2896, 1537, -2676, -3146, 0, 2102, 1108, -306]
        ],
        "the header's table at N = 4"
    );
    assert_eq!(
        dct8::idct_reduced_constants(2)[0],
        [2896, 2624, 0, -922, 0, 616, 0, -522],
        "the header's table at N = 2"
    );
    for sc in 1..=3 {
        let m = dct8::idct_reduced_constants(sc);
        let n = m.len();
        for r in 0..n {
            for (k, &here) in m[r].iter().enumerate().take(8) {
                let sign = if k % 2 == 0 { 1 } else { -1 };
                assert_eq!(m[n - 1 - r][k], sign * here, "1/{}: the symmetry", 1 << sc);
            }
        }
    }
    for sc in 1..=3u32 {
        let mut peak = 0;
        let (mut differ, mut n) = (0usize, 0usize);
        for (l, h, sign) in CONDITIONS {
            for b in condition_blocks(l, h, sign, 10_000) {
                let m = idct_reduced_model(&b, sc);
                let r = idct_reduced_reference(&b, sc);
                for (a, c) in m.iter().zip(&r) {
                    peak = peak.max((a - c).abs());
                    differ += usize::from(a != c);
                    n += 1;
                }
            }
        }
        for dc in -2048..=2047 {
            let mut b = [0i32; 64];
            b[0] = dc;
            let m = idct_reduced_model(&b, sc);
            let r = idct_reduced_reference(&b, sc);
            assert!(m.iter().all(|v| *v == m[0]), "a DC alone is not flat");
            for (a, c) in m.iter().zip(&r) {
                peak = peak.max((a - c).abs());
            }
        }
        println!(
            "1/{}: the model within {peak} of the real reduced transform \
             ({differ} of {n} samples differ)",
            1 << sc
        );
        assert!(peak <= 1, "1/{}: {peak}", 1 << sc);
    }
}

/// A block for `idct_red`: its 64 coefficients (those outside the lowest
/// N x N are written too, and must be dropped) and its scale, 1 to 3.
#[derive(Clone)]
struct RedJob {
    coef: [i32; 64],
    sc: u32,
}

/// Runs `jobs` through `idct_red`, every non-zero coefficient of each
/// block written in a random order, and collects each block's N x N
/// samples. Also returns the cycles taken.
fn run_idct_red(
    design: &'static reticle::ir::Design,
    jobs: &[RedJob],
    drive: Drive,
) -> (Vec<Vec<i32>>, u64) {
    let mut sim = Sim::new(design);
    let mut rng = Rng(drive.seed | 1);
    for (n, w) in [
        ("c_we", 1),
        ("c_addr", 6),
        ("c_data", 12),
        ("c_done", 1),
        ("c_sc", 2),
        ("c_tag", 8),
        ("o_ready", 1),
    ] {
        sim.set(n, w, 0);
    }
    sim.set("rst_n", 1, 0);
    sim.step();
    sim.set("rst_n", 1, 1);
    let side = |j: &RedJob| 8usize >> j.sc;
    let mut outs: Vec<Vec<i32>> = jobs.iter().map(|j| vec![0; side(j) * side(j)]).collect();
    let mut rows_seen = vec![0usize; jobs.len()];
    let total: usize = jobs.iter().map(side).sum();
    let mut next_job = 0usize;
    let mut writes: Vec<(usize, i32)> = Vec::new();
    let mut loading = false;
    let mut done_rows = 0usize;
    let mut cycles = 0u64;
    while done_rows < total {
        cycles += 1;
        assert!(cycles < 200 * (jobs.len() as u64 + 10), "idct_red stopped");
        if !loading && next_job < jobs.len() {
            let mut w: Vec<(usize, i32)> = jobs[next_job]
                .coef
                .iter()
                .enumerate()
                .filter(|(_, c)| **c != 0)
                .map(|(i, c)| (i, *c))
                .collect();
            for i in (1..w.len()).rev() {
                let j = rng.below(i as u64 + 1) as usize;
                w.swap(i, j);
            }
            writes = w;
            loading = true;
        }
        let c_ready = sim.get("c_ready") != 0;
        let mut we = false;
        let mut done = false;
        if loading && c_ready && !rng.chance(drive.stall) {
            if let Some((a, c)) = writes.pop() {
                we = true;
                sim.set("c_addr", 6, a as u64);
                sim.set("c_data", 12, (c as u64) & 0xFFF);
                done = writes.is_empty() && rng.chance(50);
            } else {
                done = true;
            }
        }
        sim.set("c_we", 1, u64::from(we));
        sim.set("c_done", 1, u64::from(done));
        let j = &jobs[next_job.min(jobs.len() - 1)];
        sim.set("c_sc", 2, u64::from(j.sc));
        sim.set("c_tag", 8, (next_job & 0xFF) as u64);
        if done {
            loading = false;
            next_job += 1;
        }
        let ready = !rng.chance(drive.stall);
        sim.set("o_ready", 1, u64::from(ready));
        if ready && sim.get("o_valid") != 0 {
            let row = sim.get("o_row") as usize;
            let tag = sim.get("o_tag") as usize;
            let last = sim.get("o_last") != 0;
            let data = sim.get_wide("o_data");
            let k = (0..jobs.len())
                .find(|&k| (k & 0xFF) == tag && rows_seen[k] < side(&jobs[k]))
                .expect("a row for a block that was not sent");
            let n = side(&jobs[k]);
            assert_eq!(rows_seen[k], row, "block {k}: rows out of order");
            assert_eq!(last, row + 1 == n, "block {k}: o_last at row {row}");
            for x in 0..4 {
                let v = ((data >> (9 * x)) & 0x1FF) as i32;
                if x < n {
                    outs[k][row * n + x] = if v >= 256 { v - 512 } else { v };
                } else {
                    assert_eq!(v, 0, "block {k}: lane {x} above N = {n} is not zero");
                }
            }
            rows_seen[k] += 1;
            done_rows += 1;
        }
        sim.step();
    }
    (outs, cycles)
}

/// The blocks `idct_red_is_its_model` runs: random-test blocks of each
/// condition (all 64 coefficients, every one of which counts), sparse
/// blocks with extremes anywhere, and a DC alone at both ends, each at a
/// random scale, so blocks of different sizes follow each other.
fn red_jobs(per_condition: usize) -> Vec<RedJob> {
    let mut rng = Rng(41);
    let mut jobs = Vec::new();
    for (l, h, sign) in CONDITIONS {
        for b in condition_blocks(l, h, sign, per_condition) {
            jobs.push(RedJob {
                coef: b,
                sc: 1 + rng.below(3) as u32,
            });
        }
    }
    for _ in 0..600 {
        let mut c = [0i32; 64];
        for _ in 0..rng.below(8) {
            let v = match rng.below(4) {
                0 => 2047,
                1 => -2048,
                _ => (rng.below(4095) as i32) - 2047,
            };
            // Half of them inside the lowest 4 x 4.
            let at = if rng.chance(50) {
                (8 * rng.below(4) + rng.below(4)) as usize
            } else {
                rng.below(64) as usize
            };
            c[at] = v;
        }
        jobs.push(RedJob {
            coef: c,
            sc: 1 + rng.below(3) as u32,
        });
    }
    for dc in [-2048, 2047, -4, -5, 3, 4] {
        for sc in 1..=3 {
            let mut c = [0i32; 64];
            c[0] = dc;
            jobs.push(RedJob { coef: c, sc });
        }
    }
    jobs
}

fn red_design(patches: &[Patch<'_>]) -> &'static reticle::ir::Design {
    design(&PKG, "idct_red", patches, &[])
}

/// `idct_red` against its model, bit for bit: 300 random-test blocks of
/// each condition and 600 sparse ones at random scales, extremes and
/// the rounding's edges of a DC alone at every scale, every non-zero
/// coefficient written in a random order, the input and the output held
/// back three cycles in ten.
///
/// Would catch: a constant, a rounding, a sign, a pair of inputs read
/// from the wrong place, the transpose memory read too early, the mask
/// that makes unwritten words zero, a 1x1 overtaking an unfinished larger
/// block, blocks of 4x4 and 2x2 mixed up, `o_last` or the unused lanes
/// wrong. Would not
/// catch: a mistake the RTL and the model share, which
/// `idct_red_model_is_within_1_of_the_real_reduced_transform` is for.
#[test]
fn idct_red_is_its_model() {
    let jobs = red_jobs(300);
    let (outs, cycles) = run_idct_red(red_design(&[]), &jobs, STALLING);
    for (k, (o, j)) in outs.iter().zip(&jobs).enumerate() {
        let want = idct_reduced_model(&j.coef, j.sc);
        assert_eq!(*o, want, "block {k} at 1/{}", 1 << j.sc);
    }
    println!(
        "{} blocks equal to the model, {cycles} cycles with stalls",
        jobs.len()
    );
}

/// Cycles a block at each scale, 200 blocks each, the input loaded ahead
/// and the output never held back: 49 at 1/2 and 41 at 1/4 (asserted, as
/// counts); at 1/8 the harness's own loading binds (a write and `c_done`
/// a cycle each), and the figure is printed.
#[test]
fn idct_red_cycles_a_block() {
    let mut rng = Rng(5);
    for sc in 1..=3u32 {
        let jobs: Vec<RedJob> = (0..200)
            .map(|_| {
                let mut c = [0i32; 64];
                c[0] = (rng.below(2000) as i32) - 1000;
                RedJob { coef: c, sc }
            })
            .collect();
        let (_, cycles) = run_idct_red(red_design(&[]), &jobs, Drive { stall: 0, ..STEADY });
        println!(
            "1/{}: {cycles} cycles for 200 blocks: {:.1} a block",
            1 << sc,
            cycles as f64 / 200.0
        );
        let per = match sc {
            1 => 49,
            2 => 41,
            _ => 2,
        };
        assert!(cycles <= 200 * per + 40, "{cycles} cycles for 200 blocks");
    }
}

/// `row_wr`: rows of 8, 4, 2 and 1 samples at random places and slots,
/// widths at random, each read back through the layout, and the other
/// sample of a word written alone kept.
///
/// Would catch: a row's words in the wrong place or order, a burst of the
/// wrong length, a lone sample in the wrong byte or written over its
/// neighbour (the memory merges by `wr_be`, and most neighbours have been
/// written before), a beat lost, `idle` early. Would not catch: anything
/// about `frame_addr` that the test's own copy of the layout shares.
#[test]
fn row_wr_puts_each_row_where_frame_addr_says() {
    let layout = Layout { tw: 4, th: 4 };
    let tw = layout.tw.to_string();
    let th = layout.th.to_string();
    let d = design(&PKG, "row_wr", &[], &[("TW", &tw), ("TH", &th)]);
    let mut sim = Sim::new(d);
    let mut rng = Rng(23);
    for (n, w) in [
        ("r_valid", 1),
        ("r_slot", 4),
        ("r_plane", 2),
        ("r_x", 11),
        ("r_y", 11),
        ("r_w", 2),
        ("cmd_ready", 1),
        ("wr_ready", 1),
    ] {
        sim.set(n, w, 0);
    }
    sim.set("r_data", 64, 0);
    sim.set("rst_n", 1, 0);
    sim.step();
    sim.set("rst_n", 1, 1);
    let mut mem = Memory {
        byte_writes: true,
        ..Memory::default()
    };
    let mut want: std::collections::HashMap<(u32, usize, u32, u32), u8> = Default::default();
    let mut sent = [0u32; 4];
    let mut row = None;
    let mut cycles = 0u64;
    while sent.iter().sum::<u32>() < 4000 || mem.writing.is_some() || sim.get("idle") == 0 {
        cycles += 1;
        assert!(cycles < 200_000, "row_wr stopped");
        if row.is_none() && sent.iter().sum::<u32>() < 4000 {
            // A small area, so that words are written again and again.
            let slot = rng.below(2) as u32;
            let plane = rng.below(3) as usize;
            let rw = rng.below(4) as u32;
            let n = 8 >> rw;
            let x = n * rng.below(u64::from(64 / n)) as u32;
            let y = rng.below(16) as u32;
            let data: Vec<u8> = (0..8).map(|_| rng.next() as u8).collect();
            row = Some((slot, plane, x, y, rw, data));
        }
        let rv = row.is_some() && rng.chance(80);
        sim.set("r_valid", 1, u64::from(rv));
        if let Some((slot, plane, x, y, rw, data)) = &row {
            sim.set("r_slot", 4, u64::from(*slot));
            sim.set("r_plane", 2, *plane as u64);
            sim.set("r_x", 11, u64::from(*x));
            sim.set("r_y", 11, u64::from(*y));
            sim.set("r_w", 2, u64::from(*rw));
            let v = data
                .iter()
                .rev()
                .fold(0u64, |a, b| (a << 8) | u64::from(*b));
            sim.set("r_data", 64, v);
        }
        let cr = !rng.chance(30);
        let wr = !rng.chance(30);
        sim.set("cmd_ready", 1, u64::from(cr));
        sim.set("wr_ready", 1, u64::from(wr));
        if sim.get("cmd_valid") != 0 && cr {
            assert!(mem.writing.is_none(), "a command inside a burst");
            let len = sim.get("cmd_len") as u32;
            mem.writing = Some((sim.get("cmd_addr") as u32, len, 0));
        }
        if sim.get("wr_valid") != 0 && wr {
            let (a, len, k) = mem.writing.expect("a beat outside a burst");
            let be = sim.get("wr_be") & 3;
            let word = sim.get("wr_data") as u16;
            let keep = mem.words.get(&(a + k)).copied().unwrap_or(0);
            let mask: u16 = match be {
                1 => 0x00FF,
                2 => 0xFF00,
                3 => 0xFFFF,
                _ => panic!("a beat that writes nothing"),
            };
            mem.words.insert(a + k, (keep & !mask) | (word & mask));
            *mem.written.entry(a + k).or_insert(0) |= be as u8;
            mem.writing = (k != len).then_some((a, len, k + 1));
        }
        if sim.get("idle") != 0 {
            assert!(mem.writing.is_none(), "idle with a beat to go");
        }
        if rv && sim.get("r_ready") != 0 {
            let (slot, plane, x, y, rw, data) = row.take().expect("a row");
            for (i, b) in data.iter().take(8 >> rw).enumerate() {
                want.insert((slot, plane, x + i as u32, y), *b);
            }
            sent[rw as usize] += 1;
        }
        sim.step();
    }
    for (&(slot, plane, x, y), &b) in &want {
        assert_eq!(
            mem.sample(layout, slot, plane, x, y),
            Some(b),
            "slot {slot} plane {plane} ({x}, {y})"
        );
    }
    println!(
        "rows of 8, 4, 2, 1: {sent:?}; {} samples where the layout says, {cycles} cycles",
        want.len()
    );
}

// ---------------------------------------------------------------------------
// Deliberate faults
// ---------------------------------------------------------------------------

/// A deliberate fault: `patch` in `idct8`, and `variant`, the model with
/// the same change. Checks that the patched RTL computes exactly the
/// variant (so the variant is what the fault does), then returns the
/// comparison with the true model, and the variant's figures over the
/// whole random-block test (10 000 blocks of each condition, which is
/// cheap on the model and minutes on the RTL).
fn idct_fault(
    patch: Patch<'_>,
    variant: impl Fn(&[i32; 64]) -> [i32; 64],
) -> (Result<(), String>, Vec<Stats>) {
    let d = idct_design(&[patch]);
    let jobs = model_jobs(30);
    let (outs, _) = run_idct(d, &jobs, STEADY);
    for (k, (o, j)) in outs.iter().zip(&jobs).enumerate() {
        let mut c = j.coef;
        if j.mm {
            c[63] ^= 1;
        }
        assert_eq!(
            *o,
            variant(&c),
            "block {k}: the patched RTL is not the variant"
        );
    }
    let verdict = check_against_model(&outs, &jobs);
    let stats = CONDITIONS
        .iter()
        .map(|&(l, h, sign)| {
            let blocks = condition_blocks(l, h, sign, 10_000);
            let outs: Vec<[i32; 64]> = blocks.iter().map(&variant).collect();
            Stats::of(&errors_against_reference(&blocks, &outs))
        })
        .collect();
    (verdict, stats)
}

fn print_stats(stats: &[Stats]) {
    for s in stats {
        println!(
            "  the statistics: {s:?}, {}",
            if s.passes() { "pass" } else { "FAIL" }
        );
    }
}

/// One constant, K[1][7] = -2276, made -2275. The model comparison sees
/// it at once; the random-block statistics, over the whole test, do not
/// (asserted): the error is a fraction of a count at a few positions,
/// below the transform's own rounding. That is the argument for holding
/// the RTL to a bit-exact model and not only to the statistics.
#[test]
fn fault_one_constant_off_by_one() {
    let mut k = dct8::idct_constants();
    k[1][7] = -2275;
    // The even/odd split gives K[6][7] = -K[1][7] from the same entry.
    k[6][7] = 2275;
    let (verdict, stats) = idct_fault(
        (
            "idct8.v",
            "5'b01_111: kc = -13'sd2276;",
            "5'b01_111: kc = -13'sd2275;",
        ),
        |c| dct8::idct_model_with(c, &k, 256),
    );
    let e = verdict.expect_err("a wrong constant passed the model comparison");
    println!("the model comparison: {e}");
    print_stats(&stats);
    assert!(
        stats.iter().all(Stats::passes),
        "the statistics saw it after all"
    );
}

/// Pass 1 truncating instead of rounding (no 2^8 added before the shift):
/// a bias of a sixteenth of a count in the middle of the transform. Both
/// see it.
#[test]
fn fault_pass_1_truncates() {
    let k = dct8::idct_constants();
    let (verdict, stats) = idct_fault(("idct8.v", "(se_s + 32'sd256) >>> 9", "se_s >>> 9"), |c| {
        dct8::idct_model_with(c, &k, 0)
    });
    let e = verdict.expect_err("truncation passed the model comparison");
    print_stats(&stats);
    assert!(
        !stats.iter().all(Stats::passes),
        "truncation passed the random-block statistics"
    );
    println!("the model comparison: {e}; the statistics fail too");
}

/// F[7][7]'s toggle ignored: what a decoder without mismatch control
/// would do. Only the model comparison can see it, since the random-block
/// test never toggles.
#[test]
fn fault_mismatch_toggle_ignored() {
    let d = idct_design(&[("idct8.v", "{c_raw[11:1], c_raw[0] ^ c_tog}", "c_raw")]);
    let jobs = model_jobs(30);
    let (outs, _) = run_idct(d, &jobs, STEADY);
    let e = check_against_model(&outs, &jobs).expect_err("the toggle ignored passed");
    println!("the model comparison: {e}");
}
