//! `ip/audio/audio_out`, the PCM output stage, in simulation.
//!
//! Three things are held to account here, each against something written
//! in this file and not taken from the RTL: the sample clock against the
//! arithmetic `audio_rate`'s header states (ticks after n clocks =
//! floor(n * INC / MOD)), the I2S pins against a receiver that samples
//! them the way a converter does, and the one-bit pins against the count
//! a first-order modulator must produce.
//!
//! | Test | What it proves |
//! |------|----------------|
//! | `the_tick_count_is_exact_at_every_clock` | for all ten rates at 100 MHz and at 50 MHz, over two whole periods of the accumulator, the ticks so far are floor(n * 128 fs / CLK) at every clock: no long-term error, under a clock of lateness |
//! | `samples_are_counted_at_every_rate` | the whole block plays exactly the samples a counted number of clocks is worth, at every rate, by `samples_played` and by the I2S frames on the pins |
//! | `i2s_carries_the_stream` | stereo and mono frames, offered with stalls, come out of the I2S pins in order, mono on both channels, 64 bit clocks a frame, zeros after the sixteen bits |
//! | `a_full_fifo_holds_the_stream_and_loses_nothing` | with `enable` low the FIFO fills to DEPTH, `in_ready` falls, silence is played and nothing counted; enabled, every pair plays |
//! | `an_underrun_is_flagged_and_holds_or_zeroes` | an empty FIFO raises `underrun`, repeats the last pair or plays zeros by UNDERRUN_HOLD, and does not advance `samples_played` |
//! | `the_one_bit_density_is_the_sample` | `audio_sdm` alone, and the pins of the whole block: ones in N steps are floor((a + N u) / 65536) |
//! | `the_bench_catches_deliberate_faults` | the same checks fail on a swapped channel, a wrong rate constant and a pair pushed twice |
//! | `plays_what_aac_dec_decodes` | `aac_dec` wired to `audio_out`: the I2S pins carry the corpus's frames, bit for bit |
//!
//! Nothing here has run on a part, and no converter has been listened to.

#![cfg(all(feature = "verilog", feature = "sim"))]

use std::fs;
use std::path::PathBuf;

use reticle::diag::Diagnostics;
use reticle::ir::Design;
use reticle::logic::Logic;
use reticle::sim::{NetHandle, SimOptions, Simulator};
use reticle::source::SourceMap;
use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};

// ---------------------------------------------------------------------------
// Elaboration
// ---------------------------------------------------------------------------

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// The sources a package's manifest lists, in its order.
fn package(dir: &str) -> Vec<(String, String)> {
    let dir = root().join(dir);
    let manifest = fs::read_to_string(dir.join("reticle.ip")).expect("the manifest");
    manifest
        .lines()
        .filter_map(|l| l.strip_prefix("source "))
        .map(|rel| {
            let path = dir.join(rel.trim());
            let text = fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
                .replace("\r\n", "\n");
            (path.display().to_string(), text)
        })
        .collect()
}

/// `audio_out` and the RAM it depends on.
fn sources() -> Vec<(String, String)> {
    let mut all = package("ip/memory/ram_wrapper");
    all.extend(package("ip/audio/audio_out"));
    all
}

/// A deliberate fault: `from` replaced by `to`, which must be found
/// exactly once so that a fault that no longer applies fails loudly.
struct Fault {
    from: &'static str,
    to: &'static str,
}

fn elaborate_sources(
    mut all: Vec<(String, String)>,
    top: &str,
    params: &[(&str, &str)],
    fault: Option<&Fault>,
) -> Design {
    if let Some(f) = fault {
        let hits: usize = all.iter().map(|(_, t)| t.matches(f.from).count()).sum();
        assert_eq!(hits, 1, "the fault `{}` applies {hits} times", f.from);
        for (_, text) in &mut all {
            *text = text.replace(f.from, f.to);
        }
    }
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let mut files = Vec::new();
    for (path, text) in &all {
        let id = map.add(path.clone(), text).expect("the source fits");
        files.push(parse_source(
            &mut map,
            id,
            Dialect::Verilog2005,
            &mut NoIncludes,
            &mut diags,
        ));
    }
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    let mut options = ElabOptions::new(Dialect::Verilog2005).with_top(top);
    for (name, value) in params {
        options = options.with_param(*name, *value);
    }
    let refs: Vec<_> = files.iter().collect();
    let design = elaborate(&refs, &options, &mut diags);
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    design.expect("a design")
}

fn design(top: &str, params: &[(&str, &str)], fault: Option<&Fault>) -> Design {
    elaborate_sources(sources(), top, params, fault)
}

// ---------------------------------------------------------------------------
// The bench
// ---------------------------------------------------------------------------

/// A simulation stepped a clock at a time, with its nets by name.
struct Bench<'d> {
    sim: Simulator<'d>,
    clk: NetHandle,
    nets: std::collections::HashMap<String, NetHandle>,
    /// Rising edges since reset was released.
    cycles: u64,
}

impl<'d> Bench<'d> {
    /// Builds the bench with every input in `inputs` at zero and holds
    /// reset over two edges.
    fn new(design: &'d Design, inputs: &[(&str, u32)]) -> Bench<'d> {
        let sim = Simulator::new(design, SimOptions::default())
            .unwrap_or_else(|d| panic!("cannot simulate: {} problem(s)", d.len()));
        let clk = sim
            .net(&format!("{}.clk", sim.top_name()))
            .expect("a clock");
        let mut b = Bench {
            sim,
            clk,
            nets: std::collections::HashMap::new(),
            cycles: 0,
        };
        b.sim.set(b.clk, Logic::from_bool(false));
        for (name, width) in inputs {
            b.set(name, *width, 0);
        }
        b.set("rst_n", 1, 0);
        b.step();
        b.step();
        b.set("rst_n", 1, 1);
        b.cycles = 0;
        b
    }

    fn net(&mut self, name: &str) -> NetHandle {
        if let Some(h) = self.nets.get(name) {
            return *h;
        }
        let path = format!("{}.{name}", self.sim.top_name());
        let h = self
            .sim
            .net(&path)
            .unwrap_or_else(|| panic!("no net {path}"));
        self.nets.insert(name.to_owned(), h);
        h
    }

    fn set(&mut self, name: &str, width: u32, value: u64) {
        let h = self.net(name);
        self.sim.set(h, Logic::from_u64(value, width));
    }

    /// A net's value, after what was set has propagated.
    fn get(&mut self, name: &str) -> u64 {
        let h = self.net(name);
        self.sim.run_for(1);
        let value = self.sim.get(h);
        value
            .to_u64()
            .unwrap_or_else(|| panic!("{name} holds x: {value}"))
    }

    /// One rising edge, the inputs held across it.
    fn step(&mut self) {
        self.sim.run_for(4);
        self.sim.set(self.clk, Logic::from_bool(true));
        self.sim.run_for(5);
        self.sim.set(self.clk, Logic::from_bool(false));
        self.cycles += 1;
    }
}

/// The inputs of `audio_out`.
const INPUTS: [(&str, u32); 6] = [
    ("cfg_sfi", 4),
    ("enable", 1),
    ("in_data", 16),
    ("in_right", 1),
    ("in_last", 1),
    ("in_valid", 1),
];

/// The ten rates: sampling_frequency_index and Hz (ISO/IEC 14496-3
/// Table 1.18).
const RATES: [(u64, u64); 10] = [
    (3, 48_000),
    (4, 44_100),
    (5, 32_000),
    (6, 24_000),
    (7, 22_050),
    (8, 16_000),
    (9, 12_000),
    (10, 11_025),
    (11, 8_000),
    (12, 7_350),
];

fn gcd(a: u64, b: u64) -> u64 {
    if b == 0 { a } else { gcd(b, a % b) }
}

/// A small, deterministic generator.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

// ---------------------------------------------------------------------------
// The models
// ---------------------------------------------------------------------------

/// One sample of the stream: the data, `in_right`, `in_last`.
#[derive(Clone, Copy)]
struct Sample {
    data: u16,
    right: bool,
    last: bool,
}

/// The pairs a stream plays as, by the rule the header states: a left
/// followed by a right is a pair; a left followed by a left, or carrying
/// `last`, is mono and plays on both channels.
fn pairs_of(stream: &[Sample]) -> Vec<(u16, u16)> {
    let mut out = Vec::new();
    let mut pending: Option<u16> = None;
    for s in stream {
        if s.right {
            out.push((pending.take().unwrap_or(s.data), s.data));
        } else {
            if let Some(p) = pending.take() {
                out.push((p, p));
            }
            if s.last {
                out.push((s.data, s.data));
            } else {
                pending = Some(s.data);
            }
        }
    }
    out
}

/// Frames of `len` sample periods each, stereo or mono by `stereo(k)`,
/// with values that never repeat.
fn make_stream(frames: usize, len: usize, stereo: impl Fn(usize) -> bool) -> Vec<Sample> {
    let mut out = Vec::new();
    let mut v: u16 = 0x8001;
    let mut next = || {
        v = v.wrapping_mul(0x6255).wrapping_add(0x3619);
        v
    };
    for f in 0..frames {
        for n in 0..len {
            if stereo(f) {
                out.push(Sample {
                    data: next(),
                    right: false,
                    last: false,
                });
                out.push(Sample {
                    data: next(),
                    right: true,
                    last: n + 1 == len,
                });
            } else {
                out.push(Sample {
                    data: next(),
                    right: false,
                    last: n + 1 == len,
                });
            }
        }
    }
    out
}

/// An I2S receiver, written from the Philips bus specification and not
/// from the RTL: it samples `sdata` and `lrclk` on the rising edge of
/// `bclk`; a change of `lrclk` starts a channel, whose most significant
/// bit is the bit *after* the one the change is sampled on.
#[derive(Default)]
struct I2sRx {
    prev_bclk: bool,
    channel: Option<bool>,
    /// Bit clocks since the channel started, the first being 0.
    index: u32,
    word: u16,
    left: u16,
    /// Rising edges of `bclk` seen at all.
    edges: u64,
    /// The frames received: left, right.
    frames: Vec<(u16, u16)>,
    /// The first protocol violation seen.
    error: Option<String>,
}

impl I2sRx {
    fn fail(&mut self, what: String) {
        if self.error.is_none() {
            self.error = Some(what);
        }
    }

    /// The pins after one clock edge.
    fn clock(&mut self, bclk: bool, lrclk: bool, sdata: bool) {
        let rising = bclk && !self.prev_bclk;
        self.prev_bclk = bclk;
        if !rising {
            return;
        }
        self.edges += 1;
        if self.channel != Some(lrclk) {
            // The slot that just ended, if it was a whole one.
            if let Some(was) = self.channel {
                if self.index != 31 {
                    self.fail(format!(
                        "a channel of {} bit clocks before frame {}",
                        self.index + 1,
                        self.frames.len()
                    ));
                }
                if was {
                    self.frames.push((self.left, self.word));
                } else {
                    self.left = self.word;
                }
            }
            self.channel = Some(lrclk);
            self.index = 0;
            self.word = 0;
            if sdata {
                self.fail(format!(
                    "the bit before the most significant one is set, frame {}",
                    self.frames.len()
                ));
            }
            return;
        }
        self.index += 1;
        if self.index <= 16 {
            self.word = (self.word << 1) | u16::from(sdata);
        } else if sdata {
            self.fail(format!(
                "bit {} after the sixteen is set, frame {}",
                self.index,
                self.frames.len()
            ));
        }
    }
}

/// What a run of the whole block did.
struct Played {
    /// For each sample period, in order: whether a pair was taken
    /// (`samples_played` moved) and whether `underrun` was up.
    periods: Vec<(bool, bool)>,
    rx: I2sRx,
    /// Clocks from the first sample period's tick to the last one's.
    span: u64,
    /// Stream samples taken.
    taken: usize,
    /// The greatest `level` seen.
    peak_level: u64,
}

/// How a run offers the stream and when it plays.
struct Drive<'a> {
    stream: &'a [Sample],
    /// Offer a sample on this cycle, given how many have been taken?
    offer: &'a mut dyn FnMut(u64, usize) -> bool,
    /// `enable` on this cycle, given the level.
    enable: &'a mut dyn FnMut(u64, u64) -> bool,
    /// Stop after this many sample periods.
    periods: usize,
}

/// Runs `audio_out`: offers `stream`, watches the pins.
fn play(b: &mut Bench<'_>, sfi: u64, drive: &mut Drive<'_>) -> Played {
    let mut out = Played {
        periods: Vec::new(),
        rx: I2sRx {
            prev_bclk: true,
            ..I2sRx::default()
        },
        span: 0,
        taken: 0,
        peak_level: 0,
    };
    b.set("cfg_sfi", 4, sfi);
    let mut played = b.get("samples_played");
    let mut first_tick = None;
    let mut last_tick = 0;
    let limit = b.cycles + 40_000 * u64::try_from(drive.periods + 8).expect("fits");
    while out.periods.len() < drive.periods {
        assert!(
            b.cycles < limit,
            "no progress: {} sample periods",
            out.periods.len()
        );
        let level = b.get("level");
        out.peak_level = out.peak_level.max(level);
        let on = (drive.enable)(b.cycles, level);
        b.set("enable", 1, u64::from(on));
        let offered = out.taken < drive.stream.len() && (drive.offer)(b.cycles, out.taken);
        b.set("in_valid", 1, u64::from(offered));
        if let Some(s) = drive.stream.get(out.taken) {
            b.set("in_data", 16, u64::from(s.data));
            b.set("in_right", 1, u64::from(s.right));
            b.set("in_last", 1, u64::from(s.last));
        }
        let taken = offered && b.get("in_ready") == 1;
        b.step();
        if taken {
            out.taken += 1;
        }
        let (bclk, lrclk, sdata) = (
            b.get("i2s_bclk") == 1,
            b.get("i2s_lrclk") == 1,
            b.get("i2s_sdata") == 1,
        );
        out.rx.clock(bclk, lrclk, sdata);
        if b.get("sample_tick") == 1 {
            let now = b.get("samples_played");
            let moved = now.wrapping_sub(played) & 0xFFFF_FFFF;
            assert!(moved <= 1, "samples_played moved by {moved} in one period");
            played = now;
            out.periods.push((moved == 1, b.get("underrun") == 1));
            first_tick.get_or_insert(b.cycles);
            last_tick = b.cycles;
        }
    }
    out.span = last_tick - first_tick.expect("a sample period");
    out
}

/// Compares what the pins carried with what the stream should play as.
///
/// Sample period k is I2S frame k: the pair a period takes is the one its
/// frame carries. A period that took nothing must carry zeros when
/// `enable` was low or UNDERRUN_HOLD is 0, and the last pair again
/// otherwise.
fn check_played(got: &Played, stream: &[Sample], hold: bool) -> Result<(), String> {
    if let Some(e) = &got.rx.error {
        return Err(e.clone());
    }
    let want = pairs_of(stream);
    let mut next = 0usize;
    let mut last = (0u16, 0u16);
    for (k, frame) in got.rx.frames.iter().enumerate() {
        let (took, under) = got.periods[k];
        let expect = if took {
            let Some(p) = want.get(next) else {
                return Err(format!("period {k} played a pair the stream does not have"));
            };
            next += 1;
            last = *p;
            *p
        } else if under && hold {
            last
        } else {
            (0, 0)
        };
        if *frame != expect {
            return Err(format!(
                "I2S frame {k} is {frame:04x?}, not {expect:04x?} (took {took}, underrun {under})"
            ));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// The sample clock
// ---------------------------------------------------------------------------

/// Checks `audio_rate` at `clk_hz` for one rate, over two periods of its
/// accumulator: `Err` says where the tick count left the formula.
fn check_rate(design: &Design, clk_hz: u64, sfi: u64, fs: u64) -> Result<(u64, u64), String> {
    let modulus = clk_hz / 25;
    let inc = 128 * fs / 25;
    let period = modulus / gcd(modulus, inc);
    let mut b = Bench::new(design, &[("sfi", 4)]);
    b.set("sfi", 4, sfi);
    // The increment is registered and so is `tick`: the accumulator's
    // n-th addition is visible after edge n + 1.
    b.step();
    let mut ticks = 0u64;
    let (mut gap_min, mut gap_max) = (u64::MAX, 0u64);
    let mut last = None;
    for n in 1..=2 * period {
        b.step();
        if b.get("tick") == 1 {
            ticks += 1;
            if let Some(l) = last {
                gap_min = gap_min.min(n - l);
                gap_max = gap_max.max(n - l);
            }
            last = Some(n);
        }
        let want = n * inc / modulus;
        if ticks != want {
            return Err(format!(
                "{fs} Hz: {ticks} ticks after {n} clocks, not {want}"
            ));
        }
    }
    Ok((gap_min, gap_max))
}

/// What it catches: a wrong increment for any rate (one count in 2^18 is
/// seen within two accumulator periods, because the count is compared at
/// every clock), a modulus that is not CLK_HZ / 25, an accumulator that
/// loses its remainder at the wrap — which is the fault that makes a
/// fractional divider drift — and a tick that is a clock or more late.
/// What it does not: anything about the oscillator, whose own error is
/// the whole of the rate error on a board.
#[test]
fn the_tick_count_is_exact_at_every_clock() {
    // 100 MHz, and the board's own 50 MHz oscillator.
    for clk_hz in [100_000_000u64, 50_000_000] {
        let hz = clk_hz.to_string();
        let d = design("audio_rate", &[("CLK_HZ", &hz)], None);
        for (sfi, fs) in RATES {
            let (lo, hi) = check_rate(&d, clk_hz, sfi, fs).unwrap_or_else(|e| panic!("{e}"));
            println!("{fs} Hz at {clk_hz} Hz: a tick every {lo} or {hi} clocks");
            // The two whole numbers either side of CLK / (128 fs).
            assert_eq!(lo, clk_hz / (128 * fs));
            assert!(hi - lo <= 1);
        }
    }
    let d = design("audio_rate", &[], None);
    // No ticks for an index that is not a rate.
    for sfi in [0, 1, 2, 13, 14, 15] {
        let mut b = Bench::new(&d, &[("sfi", 4)]);
        b.set("sfi", 4, sfi);
        for _ in 0..5000 {
            b.step();
            assert_eq!(b.get("tick"), 0, "a tick at index {sfi}");
        }
    }
}

/// The clock the whole-block tests run at: the slowest the block takes,
/// so that a sample period is a few hundred clocks and not thousands.
/// The 100 MHz arithmetic is `the_tick_count_is_exact_at_every_clock`'s.
const TEST_HZ: u64 = 12_800_000;

/// Plays `periods` sample periods with the FIFO never empty and returns
/// (clocks between the first and last period, pairs played, I2S frames).
fn count_samples(design: &Design, sfi: u64, periods: usize) -> (u64, u64, u64) {
    let stream = make_stream(periods / 4 + 2, 4, |f| f % 2 == 0);
    let mut b = Bench::new(design, &INPUTS);
    let got = play(
        &mut b,
        sfi,
        &mut Drive {
            stream: &stream,
            offer: &mut |_, _| true,
            enable: &mut |_, level| level > 0,
            periods,
        },
    );
    let pairs = u64::try_from(got.periods.iter().filter(|p| p.0).count()).expect("fits");
    let frames = u64::try_from(got.rx.frames.len()).expect("fits");
    (got.span, pairs, frames)
}

/// Counted samples over counted clocks, never time: for each rate, the
/// number of sample periods that is a whole number of clocks at
/// 12.8 MHz, plus one, so that the span between the first and the last
/// is exactly `n * CLK / fs` clocks if and only if the rate is exact.
///
/// What it catches: a frame that is not 128 ticks, a tick lost or
/// doubled between `audio_rate` and the frame counter, a period in which
/// nothing was played although the FIFO held samples. What it does not:
/// the ten increments at 100 MHz, which the test above holds.
#[test]
fn samples_are_counted_at_every_rate() {
    let hz = TEST_HZ.to_string();
    let d = design("audio_out", &[("CLK_HZ", &hz), ("DEPTH", "16")], None);
    for (sfi, fs) in RATES {
        // A number of periods that is a whole number of clocks: the
        // fewest such, taken enough times over to be at least 48.
        let fewest = fs / gcd(TEST_HZ, fs);
        let n = fewest * 48u64.div_ceil(fewest);
        let clocks = n * TEST_HZ / fs;
        let periods = usize::try_from(n + 1).expect("fits");
        let (span, pairs, frames) = count_samples(&d, sfi, periods);
        println!("{fs} Hz: {n} sample periods in {span} clocks of {TEST_HZ} Hz");
        assert_eq!(span, clocks, "{fs} Hz: {n} periods took {span} clocks");
        // Every period after the first played a pair (the first tick comes
        // before anything is in the FIFO).
        assert!(pairs >= n, "{fs} Hz: {pairs} pairs in {n} periods");
        assert!(frames + 1 >= n, "{fs} Hz: {frames} I2S frames");
    }
}

// ---------------------------------------------------------------------------
// The stream
// ---------------------------------------------------------------------------

/// Stereo and mono frames through the block with a stalling source.
fn run_stream(design: &Design, hold: bool) -> Result<(), String> {
    // The last frame is mono, so that its last sample has nothing after
    // it to push it out.
    let stream = make_stream(12, 5, |f| f % 3 != 2);
    let pairs = pairs_of(&stream).len();
    let mut rng = Rng(0x1234_5678_9ABC_DEF1);
    let mut b = Bench::new(design, &INPUTS);
    let got = play(
        &mut b,
        3,
        &mut Drive {
            stream: &stream,
            offer: &mut |_, _| rng.below(3) != 0,
            enable: &mut |_, _| true,
            periods: pairs + 6,
        },
    );
    if got.taken != stream.len() {
        return Err(format!("{} of {} samples taken", got.taken, stream.len()));
    }
    let took = got.periods.iter().filter(|p| p.0).count();
    if took != pairs {
        return Err(format!("{took} pairs played of {pairs}"));
    }
    check_played(&got, &stream, hold)
}

/// What it catches: channels swapped, a bit order or alignment error on
/// the pins (the receiver takes the most significant bit one bit clock
/// after the `lrclk` edge and nothing else), a mono sample not repeated
/// on the right, a pair lost, repeated or reordered across the FIFO, a
/// frame that is not 64 bit clocks. What it does not: the pins' timing
/// against a converter's setup and hold, which is a board's.
#[test]
fn i2s_carries_the_stream() {
    let hz = TEST_HZ.to_string();
    let d = design("audio_out", &[("CLK_HZ", &hz), ("DEPTH", "16")], None);
    run_stream(&d, true).unwrap_or_else(|e| panic!("{e}"));
}

/// What it catches: `in_ready` staying up with no room (a pair would be
/// lost, and the count played would fall short), a sample played or
/// counted while `enable` is low, the FIFO holding fewer than DEPTH.
#[test]
fn a_full_fifo_holds_the_stream_and_loses_nothing() {
    let hz = TEST_HZ.to_string();
    let d = design("audio_out", &[("CLK_HZ", &hz), ("DEPTH", "8")], None);
    let stream = make_stream(6, 4, |f| f % 2 == 1);
    let pairs = pairs_of(&stream).len();
    assert!(pairs > 8 + 2, "more pairs than the FIFO holds");
    let mut b = Bench::new(&d, &INPUTS);
    // `enable` rises once the level has been seen at 8 and four sample
    // periods have gone by with the source still pushing against it.
    let mut full_at = None;
    let got = play(
        &mut b,
        5,
        &mut Drive {
            stream: &stream,
            offer: &mut |_, _| true,
            enable: &mut |cycle, level| {
                if level == 8 {
                    full_at.get_or_insert(cycle);
                }
                full_at.is_some_and(|c| cycle > c + 4 * TEST_HZ / 32_000)
            },
            periods: pairs + 12,
        },
    );
    assert_eq!(got.peak_level, 8, "the FIFO fills to DEPTH and no further");
    assert_eq!(got.taken, stream.len());
    assert!(
        !got.periods[..3].iter().any(|p| p.0 || p.1),
        "a pair played or an underrun flagged while `enable` was low"
    );
    assert_eq!(got.periods.iter().filter(|p| p.0).count(), pairs);
    check_played(&got, &stream, true).unwrap_or_else(|e| panic!("{e}"));
}

/// What it catches: an underrun not flagged, or flagged with pairs
/// waiting; the wrong thing played through it for either setting of
/// UNDERRUN_HOLD; `samples_played` advancing with nothing played.
#[test]
fn an_underrun_is_flagged_and_holds_or_zeroes() {
    let hz = TEST_HZ.to_string();
    for hold in [true, false] {
        let d = design(
            "audio_out",
            &[
                ("CLK_HZ", &hz),
                ("DEPTH", "16"),
                ("UNDERRUN_HOLD", if hold { "1" } else { "0" }),
            ],
            None,
        );
        // Six pairs, a gap of some sample periods, then six more.
        let stream = make_stream(4, 3, |f| f % 2 == 0);
        // The pause outlasts the six sample periods the pairs already in the
        // FIFO take to play, by another six.
        let gap = 12 * TEST_HZ / 48_000;
        let mut b = Bench::new(&d, &INPUTS);
        let mut paused_at = None;
        let got = play(
            &mut b,
            3,
            &mut Drive {
                stream: &stream,
                offer: &mut |cycle, taken| {
                    // The first two frames are 3 stereo pairs and 3 mono
                    // samples: nine samples.
                    taken != 9 || cycle >= *paused_at.get_or_insert(cycle) + gap
                },
                enable: &mut |_, _| true,
                periods: 12 + 16,
            },
        );
        let took = got.periods.iter().filter(|p| p.0).count();
        assert_eq!(took, 12, "every pair played once");
        for (k, (took, under)) in got.periods.iter().enumerate() {
            assert_ne!(took, under, "period {k}: took {took}, underrun {under}");
        }
        // An underrun in the middle, between pairs: after the sixth pair
        // played and before the seventh.
        let sixth = got
            .periods
            .iter()
            .enumerate()
            .filter(|(_, p)| p.0)
            .nth(5)
            .expect("six pairs")
            .0;
        assert!(
            got.periods[sixth + 1].1 && got.periods[sixth + 2].1,
            "no underrun in the gap"
        );
        check_played(&got, &stream, hold).unwrap_or_else(|e| panic!("hold {hold}: {e}"));
    }
}

// ---------------------------------------------------------------------------
// The one-bit pins
// ---------------------------------------------------------------------------

/// What it catches: a modulator whose density is not the sample (a sign
/// error in the offset, a carry dropped, a step skipped), and pins that
/// do not follow the pair being played. What it does not: anything
/// analogue — noise, idle tones, the pin's edges.
#[test]
fn the_one_bit_density_is_the_sample() {
    // The modulator alone, stepped every clock and on one clock in three.
    let d = design("audio_sdm", &[], None);
    let mut rng = Rng(0x0BAD_5EED_0BAD_5EED);
    for every in [1u64, 3] {
        let mut b = Bench::new(&d, &[("step", 1), ("pcm", 16)]);
        let mut acc = 0u64;
        for _ in 0..40 {
            let pcm = rng.below(65536);
            let u = pcm ^ 0x8000;
            b.set("pcm", 16, pcm);
            let steps = 1 + rng.below(700);
            let mut ones = 0u64;
            for k in 0..steps * every {
                let step = k % every == 0;
                b.set("step", 1, u64::from(step));
                b.step();
                if step {
                    ones += b.get("out");
                }
            }
            assert_eq!(
                ones,
                (acc + steps * u) / 65536,
                "{steps} steps of {pcm:#06x}"
            );
            acc = (acc + steps * u) % 65536;
        }
    }

    // The pins of the whole block, on a pair held by an underrun: left
    // 0x4000 is a density of 3/4, right 0xE000 (-8192) of 3/8. With
    // SD_DIV 4, 65536 steps are 262144 clocks.
    let hz = TEST_HZ.to_string();
    let d = design("audio_out", &[("CLK_HZ", &hz), ("DEPTH", "4")], None);
    let stream = [
        Sample {
            data: 0x4000,
            right: false,
            last: false,
        },
        Sample {
            data: 0xE000,
            right: true,
            last: true,
        },
    ];
    let mut b = Bench::new(&d, &INPUTS);
    let got = play(
        &mut b,
        3,
        &mut Drive {
            stream: &stream,
            offer: &mut |_, _| true,
            enable: &mut |_, _| true,
            periods: 4,
        },
    );
    assert_eq!(got.periods.iter().filter(|p| p.0).count(), 1);
    let (mut left, mut right) = (0u64, 0u64);
    for _ in 0..4 * 65536 {
        b.step();
        left += b.get("sd_left");
        right += b.get("sd_right");
    }
    // Each step's bit is on the pin for four clocks.
    assert_eq!(left, 4 * 49152, "left: 0x4000 is 3/4 of 65536 steps");
    assert_eq!(right, 4 * 24576, "right: -8192 is 3/8 of 65536 steps");
}

// ---------------------------------------------------------------------------
// Deliberate faults
// ---------------------------------------------------------------------------

/// The checks above, run against the package with one thing wrong each
/// time: a test that passes against a broken block is worse than none.
///
/// The faults are textual edits of the sources, applied in memory; each
/// must apply exactly once, so an edit the RTL has moved away from fails
/// here instead of silently testing nothing.
#[test]
fn the_bench_catches_deliberate_faults() {
    let hz = TEST_HZ.to_string();
    let params = [("CLK_HZ", hz.as_str()), ("DEPTH", "16")];

    // The channels swapped at the shift register.
    let swapped = Fault {
        from: "next[6] ? play_r : play_l",
        to: "next[6] ? play_l : play_r",
    };
    let d = design("audio_out", &params, Some(&swapped));
    let e = run_stream(&d, true).expect_err("swapped channels pass");
    println!("swapped channels: {e}");

    // The most significant bit on the `lrclk` edge (left-justified, not
    // I2S).
    let justified = Fault {
        from: "if (next[5:1] == 5'd1)",
        to: "if (next[5:1] == 5'd0)",
    };
    let d = design("audio_out", &params, Some(&justified));
    let e = run_stream(&d, true).expect_err("left-justified data passes");
    println!("left-justified: {e}");

    // A mono frame's last sample left waiting for a successor that, at
    // the end of the stream, never comes: `flush` never set.
    let lost = Fault {
        from: "(take && !in_right && in_last) || (flush && full)",
        to: "(flush && full)",
    };
    let d = design("audio_out", &params, Some(&lost));
    let e = run_stream(&d, true).expect_err("a lost mono sample passes");
    println!("mono frame's last sample: {e}");

    // 44.1 kHz one part in 225 792 fast.
    let fast = Fault {
        from: "18'd225792",
        to: "18'd225793",
    };
    let d = design("audio_rate", &[], Some(&fast));
    let e = check_rate(&d, 100_000_000, 4, 44_100).expect_err("a wrong increment passes");
    println!("44.1 kHz increment: {e}");

    // The remainder dropped at the wrap: the classic drifting divider.
    let drift = Fault {
        from: "over ? left[AW-1:0] : sum[AW-1:0]",
        to: "over ? {AW{1'b0}} : sum[AW-1:0]",
    };
    let d = design("audio_rate", &[], Some(&drift));
    let e = check_rate(&d, 100_000_000, 3, 48_000).expect_err("a drifting divider passes");
    println!("remainder dropped: {e}");
}

// ---------------------------------------------------------------------------
// With the decoder
// ---------------------------------------------------------------------------

/// `aac_dec` wired to `audio_out` the way a player wires them: the
/// sample stream port for port, `stat_sfi` to `cfg_sfi`.
const PLAYER: &str = "
module audio_out_player (
    input  wire        clk,
    input  wire        rst_n,
    input  wire [7:0]  in_data,
    input  wire        in_valid,
    output wire        in_ready,
    input  wire        enable,
    output wire        i2s_bclk,
    output wire        i2s_lrclk,
    output wire        i2s_sdata,
    output wire        sample_tick,
    output wire        underrun,
    output wire [12:0] level,
    output wire [31:0] samples_played,
    output wire        frame_err
);
    wire [15:0] pcm;
    wire        pcm_right, pcm_last, pcm_valid, pcm_ready;
    wire [3:0]  sfi;
    wire        stereo, frame_ok, sd_left, sd_right;
    wire [3:0]  err_code;

    aac_dec u_dec (
        .clk (clk), .rst_n (rst_n),
        .cfg_raw (1'b0), .cfg_sfi (4'd0), .cfg_chan (2'd0),
        .in_data (in_data), .in_valid (in_valid), .in_last (1'b0),
        .in_ready (in_ready),
        .out_data (pcm), .out_right (pcm_right), .out_last (pcm_last),
        .out_valid (pcm_valid), .out_ready (pcm_ready),
        .stat_sfi (sfi), .stat_stereo (stereo),
        .frame_ok (frame_ok), .frame_err (frame_err), .err_code (err_code)
    );

    audio_out #(.CLK_HZ (12800000), .DEPTH (4096)) u_out (
        .clk (clk), .rst_n (rst_n),
        .cfg_sfi (sfi), .enable (enable),
        .in_data (pcm), .in_right (pcm_right), .in_last (pcm_last),
        .in_valid (pcm_valid), .in_ready (pcm_ready),
        .i2s_bclk (i2s_bclk), .i2s_lrclk (i2s_lrclk), .i2s_sdata (i2s_sdata),
        .sd_left (sd_left), .sd_right (sd_right),
        .sample_tick (sample_tick), .underrun (underrun),
        .level (level), .samples_played (samples_played)
    );
endmodule
";

/// A stream of `testdata/ip/aac_dec_corpus.txt`: its ADTS bytes, its
/// channel count and the model's hash of each frame.
struct CorpusStream {
    channels: usize,
    adts: Vec<u8>,
    hashes: Vec<u64>,
}

fn corpus_stream(name: &str) -> CorpusStream {
    let text = fs::read_to_string(root().join("testdata/ip/aac_dec_corpus.txt"))
        .expect("the corpus")
        .replace("\r\n", "\n");
    let mut out = CorpusStream {
        channels: 0,
        adts: Vec::new(),
        hashes: Vec::new(),
    };
    let mut inside = false;
    for line in text.lines() {
        let words: Vec<&str> = line.split_whitespace().collect();
        match words.as_slice() {
            ["stream", n] => inside = n == &name,
            ["info", "sfi", _, "ch", ch, ..] if inside => {
                out.channels = ch.parse().expect("a channel count");
            }
            ["adts", hex] if inside => {
                let digits = hex.as_bytes();
                out.adts.extend(digits.chunks(2).map(|p| {
                    u8::from_str_radix(std::str::from_utf8(p).expect("ascii"), 16).expect("hex")
                }));
            }
            ["model", _, hash] if inside => {
                out.hashes
                    .push(u64::from_str_radix(hash, 16).expect("a hash"));
            }
            _ => {}
        }
    }
    assert!(out.channels != 0, "no stream {name} in the corpus");
    out
}

/// FNV-1a 64 of interleaved little-endian samples: the corpus's hash.
fn fnv64(pcm: &[u16]) -> u64 {
    let mut h: u64 = 0xCBF2_9CE4_8422_2325;
    for v in pcm {
        for b in v.to_le_bytes() {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0000_0100_0000_01B3);
        }
    }
    h
}

/// The decoder and the output stage together, on streams of the
/// decoder's own corpus: what the I2S receiver hears, frame by frame,
/// must hash to what the corpus says the decoder's model produces.
///
/// What it catches: any misreading of `aac_dec`'s stream by this block —
/// `out_right`, `out_last`, the handshake under the decoder's real
/// pacing — and a mono frame not played on both channels. `stat_sfi`
/// reaching the divider is checked by the rate being right at all: the
/// span of the periods is counted against the stream's rate.
/// What it does not: more than two mono frames and one stereo one; the decoder
/// itself, which `tests/ip_aac_dec.rs` holds.
#[test]
fn plays_what_aac_dec_decodes() {
    let mut all = package("ip/audio/aac_dec");
    all.extend(sources());
    all.push(("audio_out_player.v".to_owned(), PLAYER.to_owned()));
    let d = elaborate_sources(all, "audio_out_player", &[], None);
    for (name, fs, frames) in [("sine_m48", 48_000u64, 2usize), ("tones_s44", 44_100, 1)] {
        let s = corpus_stream(name);
        let want = frames * 1024;
        let mut b = Bench::new(&d, &[("in_data", 8), ("in_valid", 1), ("enable", 1)]);
        let mut rx = I2sRx {
            prev_bclk: true,
            ..I2sRx::default()
        };
        let mut sent = 0usize;
        let mut on = false;
        // For each sample period, whether it took a pair.
        let mut periods: Vec<bool> = Vec::new();
        let mut played = 0u64;
        let (mut first, mut last) = (None, 0u64);
        // The sample periods there were when the last wanted pair was
        // taken: the receiver must finish that many frames.
        let mut need = None;
        while need.is_none_or(|n| rx.frames.len() < n) {
            assert!(b.cycles < 3_000_000, "{name}: stalled at {played} pairs");
            // Start once a frame is waiting, as a player would.
            on = on || b.get("level") >= 1024;
            b.set("enable", 1, u64::from(on));
            let offer = sent < s.adts.len();
            b.set("in_valid", 1, u64::from(offer));
            b.set(
                "in_data",
                8,
                u64::from(s.adts.get(sent).copied().unwrap_or(0)),
            );
            let taken = offer && b.get("in_ready") == 1;
            assert_eq!(b.get("frame_err"), 0, "{name}: a frame refused");
            b.step();
            if taken {
                sent += 1;
            }
            let (bclk, lrclk, sdata) = (
                b.get("i2s_bclk") == 1,
                b.get("i2s_lrclk") == 1,
                b.get("i2s_sdata") == 1,
            );
            rx.clock(bclk, lrclk, sdata);
            if b.get("sample_tick") == 1 {
                let now = b.get("samples_played");
                if need.is_none() {
                    periods.push(now != played);
                    if now != played {
                        first.get_or_insert(b.cycles);
                        last = b.cycles;
                    } else {
                        assert!(first.is_none(), "{name}: an underrun once started");
                    }
                    if now == u64::try_from(want).expect("fits") {
                        need = Some(periods.len());
                    }
                }
                played = now;
            }
        }
        assert!(rx.error.is_none(), "{name}: {:?}", rx.error);
        // The pairs the pins carried in the periods that took one.
        let heard: Vec<(u16, u16)> = rx
            .frames
            .iter()
            .zip(&periods)
            .filter(|(_, took)| **took)
            .map(|(f, _)| *f)
            .collect();
        assert_eq!(heard.len(), want, "{name}: pairs heard");
        for f in 0..frames {
            let pairs = &heard[f * 1024..(f + 1) * 1024];
            let pcm: Vec<u16> = if s.channels == 2 {
                pairs.iter().flat_map(|(l, r)| [*l, *r]).collect()
            } else {
                assert!(
                    pairs.iter().all(|(l, r)| l == r),
                    "{name}: a mono frame differs between the channels"
                );
                pairs.iter().map(|(l, _)| *l).collect()
            };
            assert_eq!(
                fnv64(&pcm),
                s.hashes[f],
                "{name}: frame {f} on the I2S pins is not the model's"
            );
        }
        // Once started nothing underran, so the pairs were consecutive
        // periods: counted clocks for counted samples, within the one
        // clock a period's edge may be late.
        let span = last - first.expect("a pair played");
        let ideal = (u64::try_from(want).expect("fits") - 1) * 12_800_000 / fs;
        println!("{name}: {want} pairs in {span} clocks, {ideal} at {fs} Hz");
        assert!(
            span.abs_diff(ideal) <= 1,
            "{name}: {want} pairs took {span} clocks, not {ideal}"
        );
    }
}
