//! `ip/crypto/trng`, the true random number generator, in simulation.
//!
//! **Nothing here says anything about entropy.** Every test runs the
//! block with `STANDIN_NOT_ENTROPY = 1`: no ring oscillator is built and a
//! 64-bit xorshift generator with a fixed seed stands in for them, because
//! no simulator can run a ring. What these tests check is the machinery
//! around a noise source — the health tests, the start-up test, the
//! conditioner, the seed port's states, the register interface — against
//! the documents and against models written here. Whether the rings on a
//! part produce entropy, and how much, is a measurement on that part
//! (`ip/crypto/trng/README.md`, "Measuring a part").
//!
//! The block alone on the compiled simulator, its 64-bit request/ready
//! port driven as `tests/ip_riscv_clint.rs` drives that block's, and its
//! `raw`/`raw_valid` port recorded every clock: the stream of raw samples
//! the health tests and the conditioner saw, which is what the models
//! below are run on.
//!
//! | Test | What it proves | What it would not catch |
//! |------|----------------|-------------------------|
//! | `the_registers_reset_as_documented` | ID, VERSION, PARAMS, CUTOFF, CTRL, DIV and STATUS out of reset, the stand-in flagged in every register that describes the block, holes reading zero | a register the README and this test both get wrong |
//! | `the_start_up_test_is_1024_samples` | output is withheld, and the seed port says BIST, until 1024 samples have been tested; then the source runs | a start-up test that tests the wrong samples |
//! | `conditioning_is_sha256_of_consecutive_raw_samples` | every word out of DATA and the seed port is a word of SHA-256 over 1 024 consecutive raw samples (the default two blocks), bit order and padding included, each block's eight words delivered once each, blocks from disjoint windows; SAMPLES and MAXIMA match a model of the tests on the same samples | a SHA-256 bug shared with the model here (the model is checked against FIPS 180-4's "abc" vector) |
//! | `one_block_messages_and_the_fold_condition_too` | the same for MSG_BLOCKS = 1, and for COND = 0's XOR fold against its model | -- |
//! | `a_stuck_source_fails_the_repetition_count_test` | a stand-in stuck at zero: the RCT fails at its 81st sample, ERROR is sticky, nothing comes out, the seed port is DEAD, RESTART runs the start-up test again and it fails again | a stuck source whose samples the tests never see |
//! | `a_biased_source_fails_the_adaptive_proportion_test` | a stand-in giving ones 7/8 of the time fails the APT within its first window | a bias under the APT's power (any source whose bias the cutoff allows) |
//! | `an_alternating_source_fails_the_alternation_test` | 0101... passes the RCT and the APT and fails the developer-defined alternation test at 41 changes | any other periodic pattern (0011..., 001001...) |
//! | `a_source_that_dies_while_running_withholds_its_output` | output flows, then the stand-in sticks: READY falls, DATA reads zero, the seed port goes DEAD, the error interrupt rises | a failure between the last test and the output, which no test of the samples can see |
//! | `the_seed_port_walks_bist_wait_es16_and_back` | BIST at reset, WAIT, ES16 and its 16-bit halves (entropy zero outside ES16), a RESTART's BIST latched until polled after the start-up test, RAW mode's BIST | the core's side: the CSR, its access control, wipe-on-read as the core does it |
//! | `the_raw_tap_gives_consecutive_samples` | RAW mode: 32 consecutive samples a word, words contiguous when read in time, RAW_LOST counting the ones dropped, nothing out of DATA or the seed port, leaving RAW re-runs the start-up test | -- |
//! | `byte_lanes_decide_what_a_read_consumes` | a load of DIV beside DATA does not consume DATA; a load of DATA does; DIV written by lanes | -- |
//! | `the_interrupt_follows_ready_and_error` | `irq` is IE & READY or EIE & ERROR | -- |
//!
//! Two deliberate faults were put into the RTL to see these fail; the
//! README lists them.

#![cfg(all(feature = "verilog", feature = "sim"))]
#![allow(
    clippy::cast_possible_truncation,
    reason = "bus fields are the width the bus has"
)]

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use reticle::diag::Diagnostics;
use reticle::ir::Design;
use reticle::logic::Logic;
use reticle::sim::compiled::{CompileOptions, CompiledSim};
use reticle::source::SourceMap;
use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};

const ID: u64 = 0x00;
const VERSION: u64 = 0x04;
const PARAMS: u64 = 0x08;
const CUTOFF: u64 = 0x0C;
const CTRL: u64 = 0x10;
const STATUS: u64 = 0x14;
const DIV: u64 = 0x18;
const DATA: u64 = 0x1C;
const RAW: u64 = 0x20;
const RAW_LOST: u64 = 0x24;
const FAILS: u64 = 0x28;
const ALT_FAILS: u64 = 0x2C;
const SAMPLES: u64 = 0x30;
const MAXIMA: u64 = 0x34;

const EN: u32 = 1;
const RAW_MODE: u32 = 2;
const IE: u32 = 4;
const EIE: u32 = 8;
const RESTART: u32 = 0x100;

const READY: u32 = 1;
const ERROR: u32 = 2;
const STARTUP: u32 = 4;
const F_RCT: u32 = 8;
const F_APT: u32 = 16;
const F_ALT: u32 = 32;
const RAW_READY: u32 = 64;
const RUNNING: u32 = 128;
const STANDIN: u32 = 1 << 31;

const BIST: u32 = 0;
const WAIT: u32 = 1;
const ES16: u32 = 2;
const DEAD: u32 = 3;

const RCT_C: usize = 81;
const APT_C: usize = 823;

const SOURCES: [&str; 5] = [
    "ip/crypto/trng/rtl/trng_noise.v",
    "ip/crypto/trng/rtl/trng_health.v",
    "ip/crypto/trng/rtl/trng_cond.v",
    "ip/crypto/trng/rtl/trng.v",
    "ip/crypto/sha256/rtl/sha256_core.v",
];

/// A value known to fit in thirty-two bits.
fn n32(v: u64) -> u32 {
    u32::try_from(v).expect("the value fits")
}

/// The block elaborated with the stand-in and `params`, once per set.
fn design(params: &[(&str, u32)]) -> &'static Design {
    static DESIGNS: OnceLock<Mutex<BTreeMap<String, &'static Design>>> = OnceLock::new();
    let key = format!("{params:?}");
    let mut map = DESIGNS
        .get_or_init(|| Mutex::new(BTreeMap::new()))
        .lock()
        .unwrap();
    map.entry(key).or_insert_with(|| {
        let mut sources = SourceMap::new();
        let mut diags = Diagnostics::new();
        let mut files = Vec::new();
        for path in SOURCES {
            let text = fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(path))
                .expect("the source");
            let id = sources.add(path.to_owned(), &text).expect("fits");
            files.push(parse_source(
                &mut sources,
                id,
                Dialect::Verilog2005,
                &mut NoIncludes,
                &mut diags,
            ));
        }
        let mut options = ElabOptions::new(Dialect::Verilog2005)
            .with_top("trng")
            .with_param("STANDIN_NOT_ENTROPY", "1");
        for (name, value) in params {
            options = options.with_param(*name, value.to_string());
        }
        let refs: Vec<_> = files.iter().collect();
        let design = elaborate(&refs, &options, &mut diags);
        assert!(!diags.has_errors(), "{}", diags.render(&sources));
        Box::leak(Box::new(design.expect("a design")))
    })
}

struct Trng {
    sim: CompiledSim<'static>,
    /// Every raw sample the block tested, in order, since reset.
    raws: Vec<u8>,
    clocks: u64,
}

impl Trng {
    /// The block out of reset, every raw sample from then on recorded.
    fn new(params: &[(&str, u32)]) -> Trng {
        let options = CompileOptions {
            zero_init: true,
            ..CompileOptions::default()
        };
        let sim = CompiledSim::new(design(params), options).unwrap_or_else(|problems| {
            let why: Vec<String> = problems.iter().map(ToString::to_string).collect();
            panic!("the block does not qualify:\n  {}", why.join("\n  "))
        });
        let mut t = Trng {
            sim,
            raws: Vec::new(),
            clocks: 0,
        };
        for name in ["rst_n", "req", "we", "addr", "wdata", "be", "seed_rd"] {
            t.set(name, 0);
        }
        t.sim.step();
        t.sim.step();
        t.set("rst_n", 1);
        t
    }

    fn set(&mut self, name: &str, value: u64) {
        let net = self
            .sim
            .net(&format!("{}.{name}", self.sim.top_name()))
            .unwrap_or_else(|| panic!("no net {name}"));
        let width = self.sim.get(net).width();
        self.sim.set(net, Logic::from_u64(value, width));
    }

    fn get(&mut self, name: &str) -> u64 {
        let net = self
            .sim
            .net(&format!("{}.{name}", self.sim.top_name()))
            .unwrap_or_else(|| panic!("no net {name}"));
        let value = self.sim.get(net);
        value
            .to_u64()
            .unwrap_or_else(|| panic!("{name} holds x: {value}"))
    }

    /// One clock, the raw sample of this clock recorded first if there
    /// is one.
    fn clock(&mut self) {
        if self.get("raw_valid") == 1 {
            let bit = self.get("raw") as u8;
            self.raws.push(bit);
        }
        self.sim.step();
        self.clocks += 1;
    }

    fn clocks(&mut self, n: u64) {
        for _ in 0..n {
            self.clock();
        }
    }

    fn access(&mut self, we: bool, addr: u64, wdata: u64, be: u64) -> u64 {
        self.set("req", 1);
        self.set("we", u64::from(we));
        self.set("addr", addr);
        self.set("wdata", wdata);
        self.set("be", be);
        for _ in 0..4 {
            let ready = self.get("ready") == 1;
            let rdata = self.get("rdata");
            self.clock();
            if ready {
                self.set("req", 0);
                return rdata;
            }
        }
        panic!("the access at {addr:#x} was never answered");
    }

    /// A 32-bit store, as a 64-bit bus carries it.
    fn sw(&mut self, addr: u64, value: u32) {
        let shift = (addr & 4) * 8;
        self.access(
            true,
            addr & !7,
            u64::from(value) << shift,
            0xF << (addr & 4),
        );
    }

    /// A 32-bit load: only its own four byte lanes.
    fn lw(&mut self, addr: u64) -> u32 {
        let word = self.access(false, addr & !7, 0, 0xF << (addr & 4));
        n32(word >> ((addr & 4) * 8) & 0xFFFF_FFFF)
    }

    fn status(&mut self) -> u32 {
        self.lw(STATUS)
    }

    /// The seed port as a core reads it: the value of this clock, and
    /// `seed_rd` high for the clock.
    fn seed_read(&mut self) -> u32 {
        let value = n32(self.get("seed"));
        self.set("seed_rd", 1);
        self.clock();
        self.set("seed_rd", 0);
        value
    }

    fn seed_peek(&mut self) -> u32 {
        n32(self.get("seed"))
    }

    /// Clocks until `status & mask == want`, at most `limit`.
    fn until_status(&mut self, mask: u32, want: u32, limit: u64) -> u32 {
        for _ in 0..limit {
            let s = self.status();
            if s & mask == want {
                return s;
            }
        }
        panic!(
            "STATUS & {mask:#x} never became {want:#x} in {limit} reads (it is {:#x})",
            self.status()
        );
    }
}

impl Trng {
    /// Clocks until a health test signals a failure, at most `limit`:
    /// how many samples had been tested then (the failing one included),
    /// and which of the RCT, the APT and the alternation test signalled.
    fn first_failure(&mut self, limit: u64) -> (usize, [bool; 3]) {
        for _ in 0..limit {
            self.clock();
            let which = [
                self.get("u_health.rct_fail") == 1,
                self.get("u_health.apt_fail") == 1,
                self.get("u_health.alt_fail") == 1,
            ];
            if which.iter().any(|&f| f) {
                return (self.raws.len(), which);
            }
        }
        panic!("no health test failed in {limit} clocks");
    }
}

/// The three tests run on `samples` as SP 800-90B §4.4 writes them (and
/// the alternation test as `trng_health.v` defines it): the first sample
/// count, from 1, at which each fails.
fn first_failures(samples: &[u8]) -> [Option<usize>; 3] {
    let mut out = [None; 3];
    let (mut run, mut changes, mut n, mut n1) = (0usize, 0usize, 0usize, 0usize);
    for (k, &x) in samples.iter().enumerate() {
        let repeat = k > 0 && x == samples[k - 1];
        run = if repeat { run + 1 } else { 1 };
        changes = if k > 0 && !repeat { changes + 1 } else { 0 };
        n += 1;
        n1 += usize::from(x);
        if run == RCT_C && out[0].is_none() {
            out[0] = Some(k + 1);
        }
        if (n1 == APT_C || n - n1 == APT_C) && out[1].is_none() {
            out[1] = Some(k + 1);
        }
        if changes == RCT_C && out[2].is_none() {
            out[2] = Some(k + 1);
        }
        if n == 1024 {
            n = 0;
            n1 = 0;
        }
    }
    out
}

/// The block's first failure agrees with the model's on the samples it
/// was given: the same sample, the same tests.
fn first_failure_matches_the_model(t: &mut Trng) -> [bool; 3] {
    let (at, which) = t.first_failure(3000);
    let model = first_failures(&t.raws);
    let first = model.iter().flatten().min().copied();
    assert_eq!(
        Some(at),
        first,
        "the block failed at sample {at}, the model at {model:?}"
    );
    let want = model.map(|m| m == Some(at));
    assert_eq!(which, want, "which tests failed at sample {at}");
    which
}

fn opst(seed: u32) -> u32 {
    seed >> 30
}

// ---------------------------------------------------------------------------
// The reference models
// ---------------------------------------------------------------------------

/// FIPS 180-4 SHA-256 of a whole number of bytes.
fn sha256(message: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let mut m = message.to_vec();
    let bits = (message.len() as u64) * 8;
    m.push(0x80);
    while m.len() % 64 != 56 {
        m.push(0);
    }
    m.extend_from_slice(&bits.to_be_bytes());
    for block in m.chunks(64) {
        let mut w = [0u32; 64];
        for t in 0..16 {
            w[t] = u32::from_be_bytes(block[4 * t..4 * t + 4].try_into().unwrap());
        }
        for t in 16..64 {
            let s0 = w[t - 15].rotate_right(7) ^ w[t - 15].rotate_right(18) ^ (w[t - 15] >> 3);
            let s1 = w[t - 2].rotate_right(17) ^ w[t - 2].rotate_right(19) ^ (w[t - 2] >> 10);
            w[t] = w[t - 16]
                .wrapping_add(s0)
                .wrapping_add(w[t - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for t in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[t])
                .wrapping_add(w[t]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (x, y) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *x = x.wrapping_add(y);
        }
    }
    let mut out = [0u8; 32];
    for (k, word) in h.iter().enumerate() {
        out[4 * k..4 * k + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

/// The model's SHA-256 is FIPS 180-4's, on the document's one-block
/// example "abc" (Appendix B.1 of the 2002 edition, the example in the
/// examples document since).
#[test]
fn the_reference_sha256_is_fips_180_4s() {
    let d = sha256(b"abc");
    let hex: String = d.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(
        hex,
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

/// The conditioner's block from `samples` (one bit each), as eight
/// 32-bit words in the order the pool hands them out.
fn sha_block(samples: &[u8]) -> [u32; 8] {
    let bytes: Vec<u8> = samples
        .chunks(8)
        .map(|c| c.iter().fold(0u8, |acc, &b| (acc << 1) | b))
        .collect();
    let d = sha256(&bytes);
    let mut words = [0u32; 8];
    for (k, w) in words.iter_mut().enumerate() {
        *w = u32::from_be_bytes(d[4 * k..4 * k + 4].try_into().unwrap());
    }
    words
}

/// The XOR fold's block: output bit k the XOR of samples
/// fold*k .. fold*k + fold - 1, bit 0 of the stream the block's top bit.
fn fold_block(samples: &[u8], fold: usize) -> [u32; 8] {
    let mut words = [0u32; 8];
    for k in 0..256 {
        let bit = samples[fold * k..fold * k + fold]
            .iter()
            .fold(0u8, |acc, &b| acc ^ b);
        words[k / 32] |= u32::from(bit) << (31 - k % 32);
    }
    words
}

/// The health tests' telemetry on `samples`: the longest run, and the
/// largest count of either value in a completed 1024-sample window.
fn health_maxima(samples: &[u8]) -> (usize, usize) {
    let mut run = 0usize;
    let mut longest = 0usize;
    for (k, &s) in samples.iter().enumerate() {
        run = if k > 0 && s == samples[k - 1] {
            (run + 1).min(RCT_C)
        } else {
            1
        };
        longest = longest.max(run);
    }
    let apt = samples
        .as_chunks::<1024>()
        .0
        .iter()
        .map(|w| {
            let ones = w.iter().filter(|&&b| b == 1).count();
            ones.max(1024 - ones)
        })
        .max()
        .unwrap_or(0);
    (longest, apt)
}

/// Drains words from DATA and the seed port for `clocks`, returning the
/// words in the order each consumer gave them (the seed port's two
/// halves joined back into its word).
fn drain(t: &mut Trng, clocks: u64) -> (Vec<u32>, Vec<u32>) {
    let mut data = Vec::new();
    let mut seed = Vec::new();
    let mut half: Option<u32> = None;
    let end = t.clocks + clocks;
    while t.clocks < end {
        let s = t.seed_peek();
        if opst(s) == ES16 {
            let v = t.seed_read() & 0xFFFF;
            match half.take() {
                None => half = Some(v),
                Some(lo) => seed.push(lo | v << 16),
            }
        } else {
            assert_eq!(s & 0xFFFF, 0, "entropy outside ES16: {s:#x}");
            t.clock();
        }
        if t.status() & READY != 0 {
            data.push(t.lw(DATA));
        }
    }
    (data, seed)
}

/// Checks that every delivered word is a word of a block made from
/// `len` consecutive recorded samples by `model`, blocks from disjoint
/// windows in order, every block but the last delivered whole and once,
/// and each consumer's words in the pool's order. Returns the number of
/// whole blocks.
///
/// The windows are matched greedily from the first sample: a window is a
/// block when all eight of its words were delivered and not yet claimed,
/// and the next block can start no earlier than where it ends. Greedy,
/// because one word can belong to several windows: the XOR fold's
/// windows 32 * FOLD samples apart share seven words.
fn check_blocks(
    raws: &[u8],
    len: usize,
    model: &dyn Fn(&[u8]) -> [u32; 8],
    data: &[u32],
    seed: &[u32],
) -> usize {
    let mut left: HashMap<u32, usize> = HashMap::new();
    for &w in data.iter().chain(seed) {
        *left.entry(w).or_default() += 1;
    }
    let mut owner: HashMap<u32, (usize, usize)> = HashMap::new();
    let mut whole = 0;
    let mut start = 0;
    while start + len <= raws.len() {
        let words = model(&raws[start..start + len]);
        let mut need: HashMap<u32, usize> = HashMap::new();
        for &w in &words {
            *need.entry(w).or_default() += 1;
        }
        if need
            .iter()
            .all(|(w, n)| left.get(w).copied().unwrap_or(0) >= *n)
        {
            for (j, w) in words.into_iter().enumerate() {
                *left.get_mut(&w).unwrap() -= 1;
                owner.insert(w, (start, j));
            }
            whole += 1;
            start += len;
        } else {
            start += 1;
        }
    }
    // What is left is the last block, delivered in part, from one window
    // after the last whole one.
    let rest: Vec<u32> = left
        .iter()
        .flat_map(|(w, n)| std::iter::repeat_n(*w, *n))
        .collect();
    assert!(rest.len() < 8, "{} words belong to no block", rest.len());
    if !rest.is_empty() {
        let found = (start.saturating_sub(len)..=raws.len().saturating_sub(len)).find(|&s| {
            let words = model(&raws[s..s + len]);
            rest.iter().all(|w| words.contains(w))
        });
        let s = found.unwrap_or_else(|| panic!("{rest:x?} are no words of one window"));
        for (j, w) in model(&raws[s..s + len]).into_iter().enumerate() {
            if rest.contains(&w) {
                owner.insert(w, (s, j));
            }
        }
    }
    // Within each consumer, the words come in the pool's order.
    for (name, words) in [("DATA", data), ("seed", seed)] {
        let order: Vec<(usize, usize)> = words.iter().map(|w| owner[w]).collect();
        assert!(
            order.windows(2).all(|p| p[0] < p[1]),
            "{name} gave words out of order: {order:?}"
        );
    }
    whole
}

// ---------------------------------------------------------------------------
// The tests
// ---------------------------------------------------------------------------

#[test]
fn the_registers_reset_as_documented() {
    let mut t = Trng::new(&[]);
    assert_eq!(t.lw(ID), 0x474E_5254, "\"TRNG\" in memory order");
    assert_eq!(
        t.lw(VERSION),
        STANDIN | 0x0000_0100,
        "0.1.0, and the stand-in flagged"
    );
    assert_eq!(
        t.lw(PARAMS),
        STANDIN | 2 << 12 | 1 << 8 | 8,
        "NRO 8, SHA-256, two blocks a message"
    );
    assert_eq!(t.lw(CUTOFF), (APT_C as u32) << 16 | RCT_C as u32);
    assert_eq!(t.lw(CTRL), EN, "enabled out of reset, nothing else");
    assert_eq!(t.lw(DIV), 64, "SAMPLE_DIV");
    let s = t.status();
    assert_eq!(
        s,
        STANDIN | STARTUP,
        "the start-up test running, nothing ready: {s:#x}"
    );
    assert_eq!(t.seed_peek(), 1 << 23, "BIST, the stand-in's custom bit");
    for hole in [0x38, 0x3C, 0x40, 0x800, 0xFFC] {
        assert_eq!(t.lw(hole), 0, "{hole:#x} is a hole");
    }
    // The real build says none of that: VERSION and PARAMS as a part
    // would show them are the same with bit 31 clear, which
    // `tests/rv64_soc.rs` checks on the board top's elaboration.
}

#[test]
fn the_start_up_test_is_1024_samples() {
    let mut t = Trng::new(&[("SAMPLE_DIV", 1)]);
    let mut first_running = None;
    while t.clocks < 3000 {
        let seed = t.seed_peek();
        let s = t.status();
        if s & RUNNING != 0 {
            first_running = Some(t.raws.len());
            break;
        }
        assert_eq!(opst(seed), BIST, "BIST through the start-up test");
        assert_eq!(s & READY, 0, "nothing comes out during the start-up test");
    }
    let n = first_running.expect("the start-up test ends");
    // STATUS is read through the bus: up to three clocks late.
    assert!(
        (1024..=1024 + 6).contains(&n),
        "the source ran after {n} samples"
    );
    assert_eq!(t.lw(FAILS), 0);
    assert_eq!(
        opst(t.seed_peek()),
        WAIT,
        "running, nothing conditioned yet"
    );
}

#[test]
fn conditioning_is_sha256_of_consecutive_raw_samples() {
    let mut t = Trng::new(&[("SAMPLE_DIV", 1)]);
    let (data, seed) = drain(&mut t, 25_000);
    // Stopped, so that the counters and the recording agree.
    t.sw(CTRL, 0);
    let whole = check_blocks(&t.raws, 1024, &sha_block, &data, &seed);
    assert!(whole >= 8, "only {whole} whole blocks");
    println!(
        "{whole} blocks of SHA-256 over 512 samples, {} words from DATA and {} from the seed port",
        data.len(),
        seed.len()
    );
    // The telemetry, against the model on the same samples.
    let samples = t.lw(SAMPLES) as usize;
    let maxima = t.lw(MAXIMA);
    assert_eq!(samples, t.raws.len(), "SAMPLES counts what was tested");
    let (run, apt) = health_maxima(&t.raws);
    assert_eq!(maxima & 0xFFFF, run as u32, "the longest run");
    assert_eq!(maxima >> 16, apt as u32, "the largest APT count");
    assert_eq!(t.lw(FAILS), 0);
    assert_eq!(t.lw(ALT_FAILS), 0);
}

#[test]
fn one_block_messages_and_the_fold_condition_too() {
    let mut t = Trng::new(&[("SAMPLE_DIV", 1), ("MSG_BLOCKS", 1)]);
    assert_eq!(t.lw(PARAMS) & 0xF000, 1 << 12);
    let (data, seed) = drain(&mut t, 25_000);
    let whole = check_blocks(&t.raws, 512, &sha_block, &data, &seed);
    assert!(whole >= 12, "only {whole} whole one-block messages");

    let mut t = Trng::new(&[("SAMPLE_DIV", 1), ("COND", 0), ("FOLD", 3)]);
    assert_eq!(t.lw(PARAMS) & 0x00FF_F100, 3 << 16, "COND 0, FOLD 3");
    let (data, seed) = drain(&mut t, 25_000);
    let whole = check_blocks(&t.raws, 768, &|s| fold_block(s, 3), &data, &seed);
    assert!(whole >= 10, "only {whole} whole folded blocks");
}

#[test]
fn a_stuck_source_fails_the_repetition_count_test() {
    let mut t = Trng::new(&[("SAMPLE_DIV", 1), ("SIM_FAULT", 1)]);
    let which = first_failure_matches_the_model(&mut t);
    assert_eq!(t.raws.len(), RCT_C, "the 81st identical sample");
    assert_eq!(which, [true, false, false]);
    let s = t.until_status(ERROR, ERROR, 200);
    assert_ne!(s & F_RCT, 0, "the RCT failed: {s:#x}");
    assert_eq!(s & (RUNNING | READY), 0);
    let at = t.lw(SAMPLES);
    assert!(at >= RCT_C as u32, "failed after {at} samples");
    assert_eq!(t.lw(FAILS) & 0xFFFF, 1, "one run, one failure");
    assert_eq!(opst(t.seed_peek()), DEAD);
    assert_eq!(t.seed_peek() & 0xFFFF, 0);
    // Sticky: the APT fails too as its window fills, and ERROR stays.
    t.clocks(1200);
    let s = t.status();
    assert_ne!(s & ERROR, 0);
    assert_ne!(s & F_APT, 0, "793 zeros in the window: {s:#x}");
    assert_eq!(t.lw(DATA), 0);
    // RESTART clears it and runs the start-up test, which fails again.
    t.sw(CTRL, EN | RESTART);
    let s = t.status();
    assert_eq!(s & (ERROR | F_RCT | F_APT), 0, "RESTART clears: {s:#x}");
    assert_ne!(s & STARTUP, 0);
    assert_eq!(opst(t.seed_peek()), BIST);
    t.until_status(ERROR, ERROR, 200);
}

#[test]
fn a_biased_source_fails_the_adaptive_proportion_test() {
    let mut t = Trng::new(&[("SAMPLE_DIV", 1), ("SIM_FAULT", 2)]);
    let which = first_failure_matches_the_model(&mut t);
    assert!(which[1], "the APT: {which:?}");
    let s = t.until_status(ERROR, ERROR, 1200);
    assert_ne!(s & F_APT, 0, "the APT failed: {s:#x}");
    let ones = t.raws.iter().filter(|&&b| b == 1).count();
    println!(
        "biased stand-in: {ones} ones in {} samples; STATUS {s:#x}",
        t.raws.len()
    );
    assert!(t.raws.len() <= 1024 + 6, "within the first window");
    assert_eq!(opst(t.seed_peek()), DEAD);
}

#[test]
fn an_alternating_source_fails_the_alternation_test() {
    let mut t = Trng::new(&[("SAMPLE_DIV", 1), ("SIM_FAULT", 3)]);
    let which = first_failure_matches_the_model(&mut t);
    assert_eq!(which, [false, false, true]);
    let s = t.until_status(ERROR, ERROR, 200);
    assert_eq!(
        s & (F_ALT | F_RCT | F_APT),
        F_ALT,
        "only the alternation test: {s:#x}"
    );
    assert_eq!(t.lw(ALT_FAILS), 1);
    // A window of it later, the approved tests still have nothing to say.
    t.clocks(2100);
    let s = t.status();
    assert_eq!(s & (F_RCT | F_APT), 0, "{s:#x}");
    assert_eq!(t.lw(FAILS), 0);
    let maxima = t.lw(MAXIMA);
    // The longest run is the synchronisers' three reset zeros and the
    // stand-in's first zero: the first samples after reset are those.
    assert_eq!(maxima & 0xFFFF, 4, "no run but the one out of reset");
    // Half ones, but for those four zeros in the first window.
    assert!(maxima >> 16 <= 514, "half ones: {}", maxima >> 16);
}

#[test]
fn a_source_that_dies_while_running_withholds_its_output() {
    let mut t = Trng::new(&[("SAMPLE_DIV", 1), ("SIM_FAULT", 4)]);
    t.sw(CTRL, EN | IE | EIE);
    t.until_status(READY, READY, 2000);
    assert_eq!(t.get("irq"), 1, "IE and READY");
    assert_ne!(
        t.lw(DATA),
        0,
        "a word before the fault (zero is 2^-32 likely)"
    );
    let s = t.until_status(ERROR, ERROR, 3000);
    assert_ne!(s & F_RCT, 0);
    assert_eq!(s & READY, 0, "READY falls with the error");
    assert_eq!(t.lw(DATA), 0, "DATA is emptied");
    assert_eq!(t.seed_peek() >> 30, DEAD);
    assert_eq!(t.get("irq"), 1, "EIE and ERROR");
    t.sw(CTRL, EN | IE);
    assert_eq!(
        t.get("irq"),
        0,
        "no error interrupt without EIE, and no data"
    );
}

#[test]
fn the_seed_port_walks_bist_wait_es16_and_back() {
    let mut t = Trng::new(&[("SAMPLE_DIV", 1)]);
    // Polling during the start-up test changes nothing.
    for _ in 0..100 {
        assert_eq!(t.seed_read(), 1 << 23, "BIST, entropy zero");
    }
    t.until_status(RUNNING, RUNNING, 2000);
    // WAIT until the first block, then ES16; every read takes 16 bits.
    let mut states = Vec::new();
    let mut halves = Vec::new();
    while halves.len() < 40 {
        let s = t.seed_read();
        let o = opst(s);
        if states.last() != Some(&o) {
            states.push(o);
        }
        match o {
            ES16 => halves.push(s & 0xFFFF),
            WAIT => assert_eq!(s & 0xFFFF, 0),
            _ => panic!("seed {s:#x} while running"),
        }
        assert!(t.clocks < 40_000, "no entropy: {states:?}");
    }
    assert_eq!(states[..3], [WAIT, ES16, WAIT], "{states:?}");
    // Seven words of a block reach the seed port with DATA holding one:
    // fourteen halves in a row, then WAIT for the next message.
    let mut halves_dedup = halves.clone();
    halves_dedup.dedup();
    assert!(halves_dedup.len() >= 38, "repeated halves: {halves:x?}");

    // A RESTART is an alarm: BIST through the start-up test, and after
    // it, until one read sees BIST.
    t.sw(CTRL, EN | RESTART);
    assert_eq!(opst(t.seed_peek()), BIST);
    t.until_status(RUNNING, RUNNING, 2000);
    t.clocks(2000);
    assert_eq!(opst(t.seed_peek()), BIST, "latched until polled");
    assert_eq!(opst(t.seed_read()), BIST, "the poll that sees it");
    assert_ne!(opst(t.seed_peek()), BIST, "released by that poll");

    // RAW mode is the spec's noise_test: BIST, nothing out.
    t.sw(CTRL, EN | RAW_MODE);
    for _ in 0..3000 {
        assert_eq!(t.seed_read(), 1 << 23);
    }
    // EN low: BIST too, and nothing runs.
    t.sw(CTRL, 0);
    assert_eq!(opst(t.seed_peek()), BIST);
    let n = t.raws.len();
    t.clocks(100);
    assert_eq!(t.raws.len(), n, "no samples while EN is low");
}

#[test]
fn the_raw_tap_gives_consecutive_samples() {
    let mut t = Trng::new(&[("SAMPLE_DIV", 1)]);
    t.until_status(RUNNING, RUNNING, 2000);
    t.until_status(READY, READY, 2000);
    t.sw(CTRL, EN | RAW_MODE);
    let s = t.status();
    assert_eq!(s & READY, 0, "RAW mode empties DATA");
    let mut words = Vec::new();
    while words.len() < 64 {
        if t.status() & RAW_READY != 0 {
            words.push(t.lw(RAW));
        }
        assert_eq!(t.lw(DATA), 0);
    }
    assert_eq!(t.lw(RAW_LOST), 0, "read in time, none lost");
    // The words, joined, are a run of the recorded samples.
    let bits = |w: u32| -> Vec<u8> { (0..32).map(|k| ((w >> k) & 1) as u8).collect() };
    let joined: Vec<u8> = words.iter().flat_map(|&w| bits(w)).collect();
    assert!(
        t.raws.windows(joined.len()).any(|w| w == &joined[..]),
        "RAW words are consecutive samples, bit 0 the earliest"
    );
    // Not reading: words are dropped and counted.
    t.clocks(32 * 10);
    let lost = t.lw(RAW_LOST);
    assert!((8..=10).contains(&lost), "{lost} words lost");
    // Leaving RAW mode is a restart: the start-up test runs again.
    t.sw(CTRL, EN);
    let s = t.status();
    assert_ne!(s & STARTUP, 0);
    assert_eq!(t.lw(RAW_LOST), 0);
}

#[test]
fn byte_lanes_decide_what_a_read_consumes() {
    let mut t = Trng::new(&[("SAMPLE_DIV", 1)]);
    t.until_status(READY, READY, 3000);
    // DIV's lanes only: DATA stays.
    assert_eq!(t.lw(DIV), 1);
    assert_ne!(t.status() & READY, 0, "a load of DIV consumed nothing");
    // DIV written a byte at a time.
    t.access(true, DIV, 0x0000_0000_0000_3412, 0x01);
    assert_eq!(t.lw(DIV), 0x12);
    t.access(true, DIV, 0x0000_0000_0000_3400, 0x02);
    assert_eq!(t.lw(DIV), 0x3412);
    t.sw(DIV, 1);
    // A 64-bit load of the doubleword consumes DATA.
    let w = t.access(false, DIV, 0, 0xFF);
    assert_ne!(w >> 32, 0, "DATA's word, in the high half");
    // And the next word is another.
    t.until_status(READY, READY, 100);
    let v = t.lw(DATA);
    assert_ne!(u64::from(v), w >> 32);
}

#[test]
fn the_interrupt_follows_ready_and_error() {
    let mut t = Trng::new(&[("SAMPLE_DIV", 1)]);
    t.until_status(READY, READY, 3000);
    assert_eq!(t.get("irq"), 0, "IE clear");
    t.sw(CTRL, EN | IE);
    assert_eq!(t.get("irq"), 1);
    for _ in 0..200 {
        let ready = t.get("data_ok");
        assert_eq!(t.get("irq"), ready, "irq is READY with IE");
        if ready != 0 {
            t.lw(DATA);
        } else {
            t.clock();
        }
    }
    let mut t = Trng::new(&[("SAMPLE_DIV", 1), ("SIM_FAULT", 1)]);
    t.sw(CTRL, EN | EIE);
    t.until_status(ERROR, ERROR, 200);
    assert_eq!(t.get("irq"), 1, "EIE and ERROR");
}
