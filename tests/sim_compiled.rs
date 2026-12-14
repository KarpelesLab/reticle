//! Compiled fast mode against the event simulator.
//!
//! A fast simulator that is subtly wrong is worse than no fast simulator,
//! so the deliverable of `sim::compiled` is as much this file as the
//! engine. Three things happen here:
//!
//! | Test | What it does |
//! |------|--------------|
//! | `the_two_engines_agree_on_every_eligible_design` | runs the *same* design through both engines for thousands of seeded random input vectors, comparing every net and every memory element after every cycle |
//! | `the_eligibility_census_is_the_one_in_the_golden_file` | records, per module of every corpus design, whether it qualifies and if not exactly why |
//! | `cycles_per_second` (`#[ignore]`) | measures both engines on a handful of designs; the numbers in `docs/simulation.md` come from it |
//!
//! The corpora are `testdata/sim/*.rtl`, `testdata/synth/*.rtl` (which
//! includes the `.synth.rtl` and `.cells.rtl` netlists, so the cell form is
//! covered as well as the process form) and, when the Verilog frontend is
//! compiled in, the `ip/` library.
//!
//! # Lining the two engines up
//!
//! Compiled mode is two-state, so before a comparison can mean anything
//! the event simulator has to start from a state the compiled engine can
//! represent: after time zero, every net and every memory element is
//! rewritten with its unknown bits cleared, which is exactly what
//! `zero_init` does on the compiled side. From then on the harness drives
//! the top module's input ports once per cycle and holds them across the
//! clock edge, which is the discipline compiled mode documents for
//! asynchronous resets.
//!
//! Set `UPDATE_EXPECT=1` to rewrite the census golden file.

#![cfg(feature = "sim")]

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use reticle::ir::{Design, Polarity, PortDir};
use reticle::logic::Logic;
use reticle::sim::compiled::{CompileOptions, CompiledSim, Ineligible, ProgramStats, check};
use reticle::sim::{MemHandle, NetHandle, SimOptions, Simulator};
use reticle::source::SourceMap;

// ---------------------------------------------------------------------------
// Support
// ---------------------------------------------------------------------------

/// xorshift64*, so every run uses the same vectors.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Rng {
        Rng(if seed == 0 {
            0x9E37_79B9_7F4A_7C15
        } else {
            seed
        })
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// A random two-state vector of `width` bits, biased towards the
    /// all-zero and all-one corners a counter or a reset cares about.
    fn bits(&mut self, width: u32) -> Logic {
        match self.next_u64() % 8 {
            0 => Logic::zero(width),
            1 => Logic::ones(width),
            _ => {
                let words = (width as usize).div_ceil(64).max(1);
                let mut out = Logic::zero(width);
                for w in 0..words {
                    let v = self.next_u64();
                    for b in 0..64u32 {
                        let bit = u32::try_from(w).expect("word index fits") * 64 + b;
                        if bit >= width {
                            break;
                        }
                        out.set_bit(bit, reticle::logic::Bit::from_bool((v >> b) & 1 == 1));
                    }
                }
                out
            }
        }
    }
}

fn testdata(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(rel)
}

/// Every `.rtl` file of a corpus directory, sorted.
fn rtl_files(dir: &str) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = fs::read_dir(testdata(dir))
        .unwrap_or_else(|e| panic!("{dir}: {e}"))
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "rtl"))
        .collect();
    out.sort();
    out
}

fn parse_rtl(path: &Path) -> Option<Design> {
    let text = fs::read_to_string(path).ok()?;
    let mut map = SourceMap::new();
    let file = map.add(path.display().to_string(), &text).ok()?;
    Design::parse_text(&text, file).ok()
}

/// A value with every `x` and `z` bit read as zero.
fn two_state(value: &Logic) -> Logic {
    let words: Vec<u64> = value
        .value_words()
        .iter()
        .zip(value.unknown_words())
        .map(|(v, u)| v & !u)
        .collect();
    let unknown = vec![0u64; words.len()];
    Logic::from_planes(value.width(), value.is_signed(), words, unknown)
}

/// The compiled engine's view of two values being the same: same width,
/// same bits, and nothing unknown on either side. An `x` in the event
/// simulator is a divergence, not an excuse: compiled mode promised there
/// would not be one.
fn same(a: &Logic, b: &Logic) -> bool {
    a.width() == b.width()
        && !a.has_unknown()
        && !b.has_unknown()
        && a.value_words() == b.value_words()
}

/// One design measured or compared.
struct Subject {
    label: String,
    design: Design,
    top: String,
}

fn corpus() -> Vec<Subject> {
    let mut out = Vec::new();
    for dir in ["testdata/sim", "testdata/sim/compiled", "testdata/synth"] {
        for path in rtl_files(dir) {
            let Some(design) = parse_rtl(&path) else {
                continue;
            };
            let file = path
                .file_name()
                .expect("a file")
                .to_string_lossy()
                .into_owned();
            let tops: Vec<String> = design
                .modules
                .iter()
                .map(|(_, m)| m.name.to_string())
                .collect();
            for top in tops {
                out.push(Subject {
                    label: format!("{dir}/{file}:{top}"),
                    design: design.clone(),
                    top,
                });
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// The equivalence run
// ---------------------------------------------------------------------------

/// What one equivalence run covered.
struct Covered {
    cycles: u64,
    nets: usize,
    mem_elems: usize,
    /// The compiled engine's state at the end is not the one it started
    /// in: something happened.
    moved: bool,
}

/// Both engines on one design, lined up on the same start.
struct Pair<'d> {
    sim: Simulator<'d>,
    csim: CompiledSim<'d>,
    nets: Vec<(String, NetHandle)>,
    mems: Vec<(String, MemHandle)>,
    mem_elems: usize,
    /// The input ports of the top that are not clocks, with their widths.
    inputs: Vec<(NetHandle, u32)>,
    /// The clock nets the testbench drives, each once.
    clocks: Vec<NetHandle>,
}

/// Checks `top` of `design` and starts both engines from the same state.
///
/// Returns `Err` with the obstacles when the design does not qualify.
fn line_up(subject: &Subject) -> Result<Pair<'_>, Vec<Ineligible>> {
    let options = CompileOptions {
        top: Some(subject.top.clone()),
        zero_init: true,
        ..CompileOptions::default()
    };
    let plan = check(&subject.design, options)?;
    let mut all_clocks: Vec<NetHandle> = plan.clocks().into_iter().map(|(h, _)| h).collect();
    all_clocks.dedup();
    let state: Vec<NetHandle> = plan.state_nets().into_iter().map(|(_, h)| h).collect();
    let mut csim = plan.compile();
    // A clock out of logic is not driven; its inputs are. Nor is one out
    // of a register, which the design drives itself.
    let clocks: Vec<NetHandle> = all_clocks
        .iter()
        .copied()
        .filter(|h| csim.is_settable(*h) && !state.contains(h))
        .collect();

    let mut sim = Simulator::new(
        &subject.design,
        SimOptions {
            top: Some(subject.top.clone()),
            ..SimOptions::default()
        },
    )
    .expect("the compiled check already elaborated this design");
    sim.run_until(0);

    // Start the event simulator from a state two states can represent,
    // then copy that state into the compiled engine, so both begin the
    // first cycle identical. Copying this way round matters for an
    // asynchronous reset: the event simulator applies one the moment the
    // reset input settles, before any edge, and compiled mode samples it
    // at the edge.
    let nets = sim.nets();
    for (_, h) in &nets {
        let value = two_state(&sim.get(*h));
        sim.set(*h, value);
    }
    let mems: Vec<(String, MemHandle)> = sim.memories();
    let mut mem_elems = 0;
    for (_, m) in &mems {
        for i in 0..sim.mem_len(*m) {
            let index = u64::try_from(i).expect("memory index fits");
            if let Some(v) = sim.get_mem(*m, index) {
                sim.set_mem(*m, index, two_state(&v));
            }
            mem_elems += 1;
        }
    }
    sim.run_for(1);
    for (_, h) in &nets {
        if csim.is_settable(*h) {
            csim.set(*h, two_state(&sim.get(*h)));
        }
    }
    for (i, (_, m)) in mems.iter().enumerate() {
        let handle = csim.memories()[i].1;
        for e in 0..sim.mem_len(*m) {
            let index = u64::try_from(e).expect("memory index fits");
            if let Some(v) = sim.get_mem(*m, index) {
                csim.set_mem(handle, index, two_state(&v));
            }
        }
    }
    // The event simulator has already run whatever edges lining up made
    // (a ripple counter's stages, cleared from `x`, fall and toggle the
    // next): the compiled engine starts from where they left it.
    csim.accept_clocks();

    // The top module's input ports, minus the clocks, are what the
    // testbench drives.
    let top_module = subject
        .design
        .module_by_name(&subject.top)
        .expect("the top exists");
    let m = &subject.design.modules[top_module];
    let inputs: Vec<(NetHandle, u32)> = m
        .ports
        .iter()
        .filter(|p| p.dir == PortDir::In)
        .filter_map(|p| {
            let name = m.nets.get(p.net)?.name.to_string();
            let handle = sim.net(&format!("{}.{name}", subject.top))?;
            Some(handle)
        })
        .filter(|h| !clocks.contains(h))
        .map(|h| {
            let width = sim.get(h).width();
            (h, width)
        })
        .collect();
    Ok(Pair {
        sim,
        csim,
        nets,
        mems,
        mem_elems,
        inputs,
        clocks,
    })
}

impl Pair<'_> {
    /// Asserts that every net, and every memory element if `with_mems`,
    /// is the same in both engines.
    fn agree(&mut self, label: &str, when: &str, with_mems: bool) {
        for (name, h) in &self.nets {
            let want = self.sim.get(*h);
            if want.width() == 0 {
                continue;
            }
            let got = self.csim.get(*h);
            assert!(
                same(&want, &got),
                "{label}: net {name} diverged {when}\n  event    = {want}\n  compiled = {got}",
            );
        }
        if !with_mems {
            return;
        }
        for (name, mh) in &self.mems {
            for i in 0..self.sim.mem_len(*mh) {
                let index = u64::try_from(i).expect("memory index fits");
                let want = self.sim.get_mem(*mh, index).expect("in range");
                let got = self.csim.get_mem(*mh, index).expect("in range");
                assert!(
                    same(&want, &got),
                    "{label}: {name}[{i}] diverged {when}\n  event    = {want}\n  compiled = {got}",
                );
            }
        }
    }

    /// Drives every non-clock input with a random value, in both engines.
    fn drive_inputs(&mut self, rng: &mut Rng) {
        for (h, width) in &self.inputs {
            let value = rng.bits(*width);
            self.sim.set(*h, value.clone());
            self.csim.set(*h, value);
        }
    }
}

/// Runs `top` of `design` through both engines for `cycles` cycles and
/// compares every net and every memory element after each one.
///
/// A design with one clock edge is driven as a one-clock testbench drives
/// compiled mode: the inputs while the clock is idle, then
/// [`CompiledSim::step`]. A design with several goes to [`compare_clocks`].
///
/// Returns `Err` with the obstacles when the design does not qualify.
fn compare(subject: &Subject, cycles: u64, seed: u64) -> Result<Covered, Vec<Ineligible>> {
    let mut pair = line_up(subject)?;
    let clock = pair.csim.clock();
    let edges = pair.csim.clocks();
    if edges.len() > 1 || edges.iter().any(|(_, p)| *p == Polarity::Any) {
        return Ok(run_clocks(pair, &subject.label, cycles, seed));
    }
    let clock_rising = pair.csim.clocks().first().map(|(_, p)| *p == Polarity::Pos);

    let (idle, active) = match clock_rising {
        Some(false) => (Logic::ones(1), Logic::zero(1)),
        _ => (Logic::zero(1), Logic::ones(1)),
    };
    let start = pair.csim.digest(true);
    let mut rng = Rng::new(seed);
    let mut ran = 0;
    for cycle in 0..cycles {
        pair.drive_inputs(&mut rng);
        // Before the edge: the settle has to agree, which is what decides
        // what the edge captures.
        if let Some(clk) = clock {
            pair.sim.set(clk, idle.clone());
            pair.csim.set(clk, idle.clone());
        }
        pair.sim.run_for(1);
        pair.csim.settle();
        pair.agree(
            &subject.label,
            &format!("before the edge of cycle {cycle}"),
            false,
        );
        if let Some(clk) = clock {
            pair.sim.set(clk, active.clone());
            pair.csim.set(clk, active.clone());
        }
        pair.sim.run_for(1);
        pair.csim.step();
        ran = cycle + 1;
        pair.agree(&subject.label, &format!("at cycle {cycle}"), true);
        if pair.sim.finished() || pair.csim.finished() {
            break;
        }
    }
    Ok(Covered {
        cycles: ran,
        nets: pair.nets.len(),
        mem_elems: pair.mem_elems,
        moved: pair.csim.digest(true) != start,
    })
}

/// Runs `top` of `design` through both engines for `slots` time slots,
/// driving the clocks as the testbench of a multi-clock design does:
/// [`CompiledSim::set`] on each clock and [`CompiledSim::advance`].
///
/// A quarter of the slots change every non-clock input and no clock; the
/// rest flip each clock with even odds (at least one), so two or more
/// clocks often change in one slot: simultaneous edges, rising and
/// falling mixed. Every net and memory element is compared after every
/// slot. Inputs never change in the slot of a clock edge, where the event
/// simulator's answer would depend on the order it runs processes in.
fn compare_clocks(subject: &Subject, slots: u64, seed: u64) -> Result<Covered, Vec<Ineligible>> {
    Ok(run_clocks(line_up(subject)?, &subject.label, slots, seed))
}

/// The run of [`compare_clocks`], on a pair already lined up.
fn run_clocks(mut pair: Pair<'_>, label: &str, slots: u64, seed: u64) -> Covered {
    let start = pair.csim.digest(true);
    let mut rng = Rng::new(seed);
    let mut ran = 0;
    let clocks = pair.clocks.clone();
    let mut together = 0u64;
    for slot in 0..slots {
        let what = if clocks.is_empty() || rng.next_u64().is_multiple_of(4) {
            pair.drive_inputs(&mut rng);
            "inputs".to_owned()
        } else {
            let mut flip: Vec<bool> = clocks
                .iter()
                .map(|_| rng.next_u64().is_multiple_of(2))
                .collect();
            if !flip.contains(&true) {
                let one = usize::try_from(rng.next_u64() % clocks.len() as u64).expect("fits");
                flip[one] = true;
            }
            let mut names = Vec::new();
            for (clk, f) in clocks.iter().zip(&flip) {
                if !*f {
                    continue;
                }
                let now = pair.sim.get(*clk);
                let next = Logic::from_bool(two_state(&now).to_u64() == Some(0));
                pair.sim.set(*clk, next.clone());
                pair.csim.set(*clk, next);
                names.push(pair.sim.net_name(*clk).to_owned());
            }
            if names.len() > 1 {
                together += 1;
            }
            names.join(" and ")
        };
        pair.sim.run_for(1);
        pair.csim.advance();
        ran = slot + 1;
        pair.agree(
            label,
            &format!("in slot {slot}, which changed {what}"),
            true,
        );
        if pair.sim.finished() || pair.csim.finished() {
            break;
        }
    }
    assert!(
        clocks.len() < 2 || ran < 100 || together > 0,
        "{label}: no two clocks ever changed together"
    );
    Covered {
        cycles: ran,
        nets: pair.nets.len(),
        mem_elems: pair.mem_elems,
        moved: pair.csim.digest(true) != start,
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[test]
fn the_two_engines_agree_on_every_eligible_design() {
    let mut checked = 0;
    let mut cycles = 0u64;
    let mut comparisons = 0u64;
    for (i, subject) in corpus().iter().enumerate() {
        let seed = 0x5EED_0000 + u64::try_from(i).expect("corpus fits");
        match compare(subject, 2_000, seed) {
            Ok(covered) => {
                checked += 1;
                cycles += covered.cycles;
                comparisons += covered.cycles
                    * u64::try_from(covered.nets + covered.mem_elems).expect("counts fit");
            }
            Err(_) => continue,
        }
    }
    assert!(
        checked >= 15,
        "only {checked} corpus designs qualified; the eligibility check has become too strict"
    );
    println!("{checked} designs, {cycles} cycles, {comparisons} value comparisons");
}

/// A wire between two blocks sharing the same input clock must not
/// force a single-clock bench to generate explicit edges. Both registers
/// sample the pre-edge value, including through two levels of wiring.
#[test]
fn a_wire_copy_of_an_input_clock_is_the_same_edge() {
    let text = "module copies
  net %clk u1 wire
  net %first u1 wire
  net %second u1 wire
  net %a u4 reg
  net %b u4 reg
  port clk in %clk
  port a out %a
  port b out %b
  assign %first = %clk
  assign %second = %first
  process pa seq posedge %clk
    %a <= add(%a, 4'd1)
  end
  process pb seq posedge %second
    %b <= %a
  end
end
";
    for (source, direct) in [
        (text.to_owned(), true),
        (text.replace("= %first", "= not(%first)"), false),
    ] {
        let mut map = SourceMap::new();
        let file = map.add("copies.rtl", source.clone()).unwrap();
        let design = Design::parse_text(&source, file).expect("parses");
        let mut sim = CompiledSim::new(
            &design,
            CompileOptions {
                zero_init: true,
                ..CompileOptions::default()
            },
        )
        .expect("eligible");
        if direct {
            assert_eq!(sim.clock(), sim.net("copies.clk"));
            let a = sim.net("copies.a").unwrap();
            let b = sim.net("copies.b").unwrap();
            for i in 0..12 {
                sim.step();
                assert_eq!(sim.get(a).to_u64(), Some(i + 1));
                assert_eq!(sim.get(b).to_u64(), Some(i));
            }
        } else {
            assert_eq!(sim.clocks().len(), 2);
            assert!(sim.clock().is_none());
        }
    }
}

/// The one-clock designs of the corpus again, driven the way a
/// multi-clock testbench drives compiled mode: the clock set like any
/// input and [`CompiledSim::advance`] taking whichever edge that made,
/// so a falling edge of a rising-edge design must do nothing, and a
/// slot of input changes alone must too.
///
/// It would catch `advance` firing on the wrong edge or on none, or
/// leaving a register uncommitted; it would not catch anything that only
/// several clocks can show, which is the next test's.
#[test]
fn advancing_one_clock_by_hand_agrees_with_the_event_simulator() {
    let mut checked = 0;
    for (i, subject) in corpus().iter().enumerate() {
        let seed = 0xADA0_0000 + u64::try_from(i).expect("corpus fits");
        if let Ok(covered) = compare_clocks(subject, 600, seed) {
            assert!(covered.cycles >= 1);
            checked += 1;
        }
    }
    assert!(checked >= 15, "only {checked} corpus designs qualified");
}

/// Every module of `testdata/sim/compiled/multi_clock.rtl` through both
/// engines for twenty thousand time slots each, the clocks flipped at
/// random so that edges of different clocks, and both edges of one, keep
/// landing in the same slot.
///
/// It would catch a domain run on another domain's edge, a register
/// committed when its domain did not fire (or not committed when it
/// did), a domain that sees another's commit from the same slot, a value
/// shared between two domains' edges by common subexpression elimination,
/// a process on two edges run twice when both come together, and a
/// generated clock's edge (from a gate on an input) missed in a slot of
/// input changes. It would not catch an input changed in the slot of an
/// edge, which the event simulator itself answers by process order, nor
/// two domains writing one memory element in the same slot, which none of
/// these modules does.
#[test]
fn several_clocks_agree_under_random_stimulus() {
    let design = parse_rtl(&testdata("testdata/sim/compiled/multi_clock.rtl"))
        .expect("testdata/sim/compiled/multi_clock.rtl parses");
    let tops: Vec<String> = design
        .modules
        .iter()
        .map(|(_, m)| m.name.to_string())
        .collect();
    assert_eq!(tops.len(), 6);
    for (i, top) in tops.iter().enumerate() {
        let subject = Subject {
            label: format!("multi_clock.rtl:{top}"),
            design: design.clone(),
            top: top.clone(),
        };
        let pair = line_up(&subject).unwrap_or_else(|p| panic!("{top} is not eligible: {p:?}"));
        assert!(
            pair.csim.clocks().len() >= 2,
            "{top} has one clock edge: {:?}",
            pair.csim.clocks()
        );
        let covered = run_clocks(pair, &subject.label, 20_000, 0x2C1C_0000 + i as u64);
        assert_eq!(covered.cycles, 20_000, "{top} stopped early");
        assert!(covered.moved, "{top}: nothing moved");
    }
}

// ---------------------------------------------------------------------------
// Clocks the design makes itself
// ---------------------------------------------------------------------------

fn generated_clock_design() -> Design {
    parse_rtl(&testdata("testdata/sim/compiled/generated_clock.rtl"))
        .expect("testdata/sim/compiled/generated_clock.rtl parses")
}

/// One design on the event simulator, every net cleared to zero, as
/// [`line_up`] does without the compiled side.
fn event_from_zero<'d>(design: &'d Design, top: &str) -> Simulator<'d> {
    let mut sim = Simulator::new(
        design,
        SimOptions {
            top: Some(top.to_owned()),
            ..SimOptions::default()
        },
    )
    .expect("elaborates");
    sim.run_until(0);
    for (_, h) in sim.nets() {
        let width = sim.get(h).width();
        sim.set(h, Logic::zero(width));
    }
    sim.run_for(1);
    sim
}

fn event_value(sim: &mut Simulator<'_>, top: &str, net: &str) -> u64 {
    let h = sim
        .net(&format!("{top}.{net}"))
        .unwrap_or_else(|| panic!("{top}.{net}"));
    sim.get(h).to_u64().expect("two-state")
}

/// What the event simulator does with an edge the design makes itself,
/// pinned before the compiled engine was taught to copy it.
///
/// A register's commit that changes a clock wakes that clock's processes
/// in the next delta of the *same* time slot, after every non-blocking
/// assignment of the delta before has landed: a ripple counter, each
/// stage on the falling edge of the one before, has counted a whole clock
/// edge by the end of the slot that edge is in, carries included, and a
/// process on a divided clock reads the count the same slot committed.
///
/// What it would catch: an engine that takes a generated edge a slot
/// late, or not at all, or before the commit that made it. It pins the
/// event simulator, not the compiled engine; the random comparisons below
/// are what hold the two together.
#[test]
fn the_event_simulator_takes_a_generated_edge_in_the_slot_that_made_it() {
    let design = generated_clock_design();

    // Clearing the stages from `x` is a falling edge of each, so the
    // count does not start at zero; it counts from wherever it starts.
    let mut sim = event_from_zero(&design, "ripple");
    let clk = sim.net("ripple.clk").expect("clk");
    let start = event_value(&mut sim, "ripple", "count");
    for n in 1..=40u64 {
        sim.set(clk, Logic::from_bool(true));
        sim.run_for(1);
        let count = (start + n) % 16;
        assert_eq!(event_value(&mut sim, "ripple", "count"), count, "edge {n}");
        sim.set(clk, Logic::from_bool(false));
        sim.run_for(1);
        assert_eq!(event_value(&mut sim, "ripple", "count"), count);
        // `q3` rises as the count reaches 8, and `snap` takes the stages
        // as the same slot left them.
        if count == 8 {
            assert_eq!(event_value(&mut sim, "ripple", "snap"), 8, "edge {n}");
        }
    }

    // `d2` rises at every other rising edge of `clk`; `by3` runs in that
    // slot and `d3` rises one `d2` edge in three, one round later still.
    let mut sim = event_from_zero(&design, "divide");
    let clk = sim.net("divide.clk").expect("clk");
    let d = sim.net("divide.d").expect("d");
    sim.set(d, Logic::from_u64(1, 4));
    let mut d3 = Vec::new();
    for _ in 0..12 {
        sim.set(clk, Logic::from_bool(true));
        sim.run_for(1);
        d3.push(event_value(&mut sim, "divide", "d3"));
        sim.set(clk, Logic::from_bool(false));
        sim.run_for(1);
    }
    assert_eq!(d3, [0, 0, 1, 1, 0, 0, 0, 0, 1, 1, 0, 0]);
    // `fall2` took `fast` as the twelfth edge's commit left it, 12, xor
    // `d`; `rise3` added `fast + a2`, four bits wide, at the third edge
    // (3 + 3) and the ninth (9 + 8 ^ 1), each as that slot's earlier
    // rounds left them. Read a round early, they would be 2 + 3 and
    // 8 + 9.
    assert_eq!(event_value(&mut sim, "divide", "a2"), 12 ^ 1);
    assert_eq!(
        event_value(&mut sim, "divide", "a3"),
        6 + (9 + (8 ^ 1)) % 16
    );
}

/// The race that keeps a read through logic off the compiled engine,
/// shown on the event simulator itself.
///
/// `b` runs at the edge of `div`, a register `a` toggles, and reads
/// `cnt`, which `a` counts in the same commit: directly, through one
/// gate, and through two. Directly it always reads the new count. Through
/// one gate it reads the old count or the new one by which of `a`'s two
/// assignments comes first, because the gate's driver and `b` are queued
/// in the order the assignments land; through two it reads the old one,
/// because the second gate is queued only after `b`. No compiled engine
/// can copy that, so the read through logic is refused, and this test
/// says why.
///
/// What it would catch: the event simulator's scheduling changing under
/// the refusal, so that the refusal no longer has a reason (or the reason
/// changed shape). It would not catch anything in the compiled engine
/// beyond the refusal itself.
#[test]
fn a_read_through_logic_at_a_generated_edge_is_a_race() {
    let template = "\
module probe
  net %c u1 wire
  net %k u4 wire
  net %div u1 reg
  net %cnt u4 reg
  net %near u4 wire
  net %far u4 wire
  net %qreg u4 reg
  net %qnear u4 reg
  net %qfar u4 reg
  port c in %c
  port k in %k
  assign %near = xor(%cnt, %k)
  assign %far = xor(%near, %k)
  process a seq posedge %c
    ORDER
  end
  process b seq posedge %div
    %qreg <= %cnt
    %qnear <= %near
    %qfar <= %far
  end
end
";
    let div_first = "%div <= not(%div)\n    %cnt <= add(%cnt, 4'd1)";
    let cnt_first = "%cnt <= add(%cnt, 4'd1)\n    %div <= not(%div)";
    for (order, near) in [(div_first, 0), (cnt_first, 1)] {
        let text = template.replace("ORDER", order);
        let mut map = SourceMap::new();
        let file = map.add("probe.rtl", &text).expect("adds");
        let design = Design::parse_text(&text, file).expect("parses");
        let mut sim = event_from_zero(&design, "probe");
        let c = sim.net("probe.c").expect("c");
        sim.set(c, Logic::from_bool(true));
        sim.run_for(1);
        assert_eq!(event_value(&mut sim, "probe", "div"), 1);
        assert_eq!(event_value(&mut sim, "probe", "cnt"), 1);
        assert_eq!(event_value(&mut sim, "probe", "qreg"), 1, "{order}");
        assert_eq!(event_value(&mut sim, "probe", "qnear"), near, "{order}");
        assert_eq!(event_value(&mut sim, "probe", "qfar"), 0, "{order}");

        let options = CompileOptions {
            zero_init: true,
            ..CompileOptions::default()
        };
        let problems = check(&design, options).expect_err("a race is refused");
        let mut named: Vec<String> = problems.iter().map(|p| p.reason.to_string()).collect();
        named.sort();
        assert_eq!(named.len(), 2, "{named:?}");
        assert!(
            named[0].starts_with("probe.far, read on probe.div"),
            "{named:?}"
        );
        assert!(
            named[1].starts_with("probe.near, read on probe.div"),
            "{named:?}"
        );
    }
}

/// Every module of `testdata/sim/compiled/generated_clock.rtl` that
/// qualifies, through both engines for twenty thousand time slots each,
/// the input clock flipped at random and the inputs changed in a quarter
/// of the slots; every net and memory element is compared after every
/// slot. The values the designs are about are asserted to have moved, so
/// that a run in which no generated edge ever fired would not pass.
///
/// What it would catch: a generated edge taken a slot late or not at all
/// (the next slot's state differs at once), a later round reading the
/// state from before the earlier round's commit, a round that commits
/// domains that did not fire, a cascade cut short (the ripple counter's
/// carries), a reset found in a round but landed a round late, or forced
/// before the round's edges read the register it clears (`resync`, and
/// only that module).
///
/// What it would not: the side effects of combinational processes run
/// again in every round (none of these modules has one, and the event
/// simulator's count of them is its own anyway); a glitch, a clock that changes and changes back
/// within one settle, which the event simulator may see as two edges and
/// the compiled engine never sees, since it looks at settled values only
/// (none of these clocks has two paths from one change, which is what
/// makes one); a domain firing twice in one slot; an input changed in the
/// slot of an edge, which the event simulator answers by process order;
/// and anything in `racy`, which is refused.
#[test]
fn generated_clocks_agree_under_random_stimulus() {
    let design = generated_clock_design();
    let racy = Subject {
        label: "generated_clock.rtl:racy".into(),
        design: design.clone(),
        top: "racy".into(),
    };
    let problems = line_up(&racy).err().expect("racy is refused");
    assert!(
        problems
            .iter()
            .any(|p| p.object == "process racy.top"
                && p.reason.to_string().starts_with("racy.count")),
        "{problems:?}"
    );
    let moving: [(&str, &[&str]); 4] = [
        ("divide", &["d3", "a3", "b3", "a2"]),
        ("gated", &["q", "r", "s"]),
        ("ripple", &["snap", "count"]),
        ("resync", &["snap", "cnt"]),
    ];
    for (i, (top, watch)) in moving.iter().enumerate() {
        let subject = Subject {
            label: format!("generated_clock.rtl:{top}"),
            design: design.clone(),
            top: (*top).to_owned(),
        };
        let pair = line_up(&subject).unwrap_or_else(|p| panic!("{top} is not eligible: {p:?}"));
        assert_eq!(pair.clocks.len(), 1, "{top} has one input clock");
        let watched: Vec<NetHandle> = watch
            .iter()
            .map(|n| pair.csim.net(&format!("{top}.{n}")).expect("a net"))
            .collect();
        let mut pair = pair;
        let start: Vec<Logic> = watched.iter().map(|h| pair.csim.get(*h)).collect();
        let mut changed = vec![false; watched.len()];
        let mut rng = Rng::new(0x6E4C_0000 + i as u64);
        let clk = pair.clocks[0];
        for slot in 0..20_000u64 {
            let what = if rng.next_u64().is_multiple_of(4) {
                pair.drive_inputs(&mut rng);
                "inputs"
            } else {
                let now = two_state(&pair.sim.get(clk)).to_u64() == Some(1);
                let next = Logic::from_bool(!now);
                pair.sim.set(clk, next.clone());
                pair.csim.set(clk, next);
                "the clock"
            };
            pair.sim.run_for(1);
            pair.csim.advance();
            pair.agree(
                &subject.label,
                &format!("in slot {slot}, which changed {what}"),
                true,
            );
            for (k, h) in watched.iter().enumerate() {
                changed[k] |= pair.csim.get(*h) != start[k];
            }
        }
        for (k, n) in watch.iter().enumerate() {
            assert!(changed[k], "{top}.{n} never moved");
        }
        assert!(
            !pair.csim.finished(),
            "{top} stopped: {:?}",
            pair.csim.messages()
        );
    }
}

#[test]
fn a_long_run_of_random_vectors_stays_identical() {
    // The corpus sweep is broad but shallow; this one is deep. Five
    // thousand cycles each on the designs with the most state.
    for (file, top) in [
        ("testdata/synth/counter_en.rtl", "counter_en"),
        ("testdata/synth/fsm.rtl", "fsm"),
        ("testdata/synth/ram_regread.rtl", "ram_regread"),
        ("testdata/synth/adder_tree.rtl", "adder_tree"),
        ("testdata/synth/casez_priority.rtl", "casez_priority"),
        ("testdata/synth/blocking_ssa.rtl", "blocking_ssa"),
    ] {
        let design = parse_rtl(&testdata(file)).unwrap_or_else(|| panic!("{file} parses"));
        let subject = Subject {
            label: format!("{file}:{top}"),
            design,
            top: top.to_owned(),
        };
        let covered = compare(&subject, 5_000, 0xC0FF_EE01)
            .unwrap_or_else(|p| panic!("{file}:{top} is not eligible: {p:?}"));
        assert!(covered.cycles >= 1);
    }
}

/// Every `.v` file of the in-crate IP library, elaborated together so
/// cross-block instances resolve.
///
/// The blocks sit at `ip/<category>/<package>/rtl/`, so this walks for
/// `rtl` directories rather than assuming a depth. It read `ip/*/rtl/`
/// before the packages were grouped into categories, and that version was
/// put back and run against the new tree to see what it would have done:
/// `does not elaborate on its own` for all fourteen blocks and then
/// `only 0 IP blocks qualified for compiled mode` from the caller below.
/// That assertion is why it is a failure and not a loop that quietly ran
/// zero times.
#[cfg(feature = "verilog")]
fn library(top: &str) -> Option<Design> {
    use reticle::diag::Diagnostics;
    use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};
    {
        /// Every `rtl` directory at or under `dir`, sorted, so the file
        /// order a run sees does not depend on the filesystem's.
        fn rtl_dirs(dir: &Path, out: &mut Vec<PathBuf>) {
            let Ok(entries) = fs::read_dir(dir) else {
                return;
            };
            let mut children: Vec<PathBuf> = entries
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.is_dir())
                .collect();
            children.sort();
            for child in children {
                if child.file_name().is_some_and(|n| n == "rtl") {
                    out.push(child);
                } else {
                    rtl_dirs(&child, out);
                }
            }
        }

        let root = testdata("ip");
        let mut sources: Vec<(String, String)> = Vec::new();
        let mut dirs: Vec<PathBuf> = Vec::new();
        rtl_dirs(&root, &mut dirs);
        for rtl in dirs {
            let Ok(entries) = fs::read_dir(&rtl) else {
                continue;
            };
            let mut files: Vec<PathBuf> = entries
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.extension().is_some_and(|x| x == "v"))
                .collect();
            files.sort();
            for f in files {
                let text = fs::read_to_string(&f).ok()?;
                sources.push((f.display().to_string(), text));
            }
        }
        let mut map = SourceMap::new();
        let mut diags = Diagnostics::new();
        let mut parsed = Vec::with_capacity(sources.len());
        for (path, text) in &sources {
            let id = map.add(path.clone(), text).ok()?;
            parsed.push(parse_source(
                &mut map,
                id,
                Dialect::Verilog2005,
                &mut NoIncludes,
                &mut diags,
            ));
        }
        if diags.has_errors() {
            return None;
        }
        let options = ElabOptions::new(Dialect::Verilog2005).with_top(top);
        let refs: Vec<_> = parsed.iter().collect();
        let design = elaborate(&refs, &options, &mut diags);
        if diags.has_errors() { None } else { design }
    }
}

/// The blocks worth trying: the small ones of `ip/`. `cdc_pulse`,
/// `ram_sdp` and `fifo_async` have two clocks each, and were refused until
/// compiled mode had clock domains; they are run as [`compare_clocks`]
/// runs them.
#[cfg(feature = "verilog")]
const BLOCKS: &[&str] = &[
    "uart_tx",
    "uart_rx",
    "uart",
    "fifo_sync",
    "pwm",
    "timer",
    "cdc_sync",
    "ram_sp",
    "ram_sdp",
    "spi_master",
    "i2c_master",
    "axil_gpio",
    "cdc_pulse",
    "fifo_async",
];

#[cfg(feature = "verilog")]
#[test]
fn the_two_engines_agree_on_the_eligible_ip_blocks() {
    let mut qualified = Vec::new();
    for (i, top) in BLOCKS.iter().enumerate() {
        let Some(design) = library(top) else {
            println!("ip {top}: does not elaborate on its own");
            continue;
        };
        let subject = Subject {
            label: format!("ip:{top}"),
            design,
            top: (*top).to_owned(),
        };
        let seed = 0xABCD_0000_u64 + u64::try_from(i).expect("fits");
        match compare(&subject, 2_000, seed) {
            Ok(_) => qualified.push(*top),
            Err(problems) => {
                let mut why: Vec<String> = problems
                    .iter()
                    .map(|p| format!("{}: {}", p.object, p.reason))
                    .collect();
                why.sort();
                why.dedup();
                println!("ip {top}: refused - {}", why.join("; "));
            }
        }
    }
    assert!(
        qualified.len() >= 5,
        "only {} IP blocks qualified for compiled mode",
        qualified.len()
    );
    for two_clocks in ["cdc_pulse", "ram_sdp", "fifo_async"] {
        assert!(
            qualified.contains(&two_clocks),
            "{two_clocks} has two clocks and should run in compiled mode"
        );
    }
    println!("IP blocks in compiled mode: {}", qualified.join(", "));
}

/// `ip/memory/fifo_async` with its resets released, written and read at
/// random on two clocks that drift against each other (each flips in a
/// slot with its own odds, so their edges keep landing together and
/// apart), both engines compared after every slot.
///
/// The corpus-style run drives the resets at random too, which keeps
/// the FIFO near empty; this one asserts that words were written, read
/// and that the FIFO went full and empty, so the Gray-code pointers
/// crossing the two domains were exercised. It would catch a read domain
/// that sees the write domain's commit from the same slot (the pointer
/// synchronisers would be a stage short), and a domain committed when it
/// did not fire. It would not catch an input changed in the slot of an
/// edge, which the testbench here never does.
#[cfg(feature = "verilog")]
#[test]
fn a_dual_clock_fifo_agrees_while_it_carries_data() {
    let design = library("fifo_async").expect("fifo_async elaborates");
    let subject = Subject {
        label: "ip:fifo_async".to_owned(),
        design,
        top: "fifo_async".to_owned(),
    };
    let mut pair =
        line_up(&subject).unwrap_or_else(|p| panic!("fifo_async is not eligible: {p:?}"));
    let net = |pair: &Pair<'_>, name: &str| {
        pair.sim
            .net(&format!("fifo_async.{name}"))
            .unwrap_or_else(|| panic!("no net {name}"))
    };
    let wr_clk = net(&pair, "wr_clk");
    let rd_clk = net(&pair, "rd_clk");
    let wr_en = net(&pair, "wr_en");
    let rd_en = net(&pair, "rd_en");
    let wr_data = net(&pair, "wr_data");
    let wr_full = net(&pair, "wr_full");
    let rd_empty = net(&pair, "rd_empty");
    let width = pair.sim.get(wr_data).width();
    let drive = |pair: &mut Pair<'_>, h: NetHandle, v: Logic| {
        pair.sim.set(h, v.clone());
        pair.csim.set(h, v);
    };
    // Reset both sides, then release.
    for name in ["wr_rst_n", "rd_rst_n"] {
        let h = net(&pair, name);
        drive(&mut pair, h, Logic::zero(1));
    }
    pair.sim.run_for(1);
    pair.csim.advance();
    pair.agree(&subject.label, "in reset", true);
    for name in ["wr_rst_n", "rd_rst_n"] {
        let h = net(&pair, name);
        drive(&mut pair, h, Logic::ones(1));
    }
    pair.sim.run_for(1);
    pair.csim.advance();

    let mut rng = Rng::new(0xF1F0_0001);
    let (mut writes, mut reads, mut fulls, mut empties, mut together) = (0, 0, 0, 0, 0);
    for slot in 0..40_000u32 {
        // Inputs in a slot of their own; the write side favours writing in
        // the first half and reading in the second, so it fills and drains.
        if slot % 3 == 0 {
            let fill = (slot / 4_000) % 2 == 0;
            let (pw, pr) = if fill { (3, 1) } else { (1, 3) };
            let w = rng.next_u64() % 4 < pw;
            let r = rng.next_u64() % 4 < pr;
            drive(&mut pair, wr_en, Logic::from_bool(w));
            drive(&mut pair, rd_en, Logic::from_bool(r));
            drive(&mut pair, wr_data, rng.bits(width));
            pair.sim.run_for(1);
            pair.csim.advance();
            pair.agree(
                &subject.label,
                &format!("after the inputs of slot {slot}"),
                false,
            );
            continue;
        }
        let flip_wr = !rng.next_u64().is_multiple_of(3);
        let flip_rd = rng.next_u64() % 5 < 2;
        if flip_wr && flip_rd {
            together += 1;
        }
        let rising_wr = flip_wr && pair.sim.get(wr_clk).to_u64() == Some(0);
        let rising_rd = flip_rd && pair.sim.get(rd_clk).to_u64() == Some(0);
        if rising_wr && pair.csim.get(wr_en).to_u64() == Some(1) {
            if pair.csim.get(wr_full).to_u64() == Some(1) {
                fulls += 1;
            } else {
                writes += 1;
            }
        }
        if rising_rd && pair.csim.get(rd_en).to_u64() == Some(1) {
            if pair.csim.get(rd_empty).to_u64() == Some(1) {
                empties += 1;
            } else {
                reads += 1;
            }
        }
        for (clk, flip) in [(wr_clk, flip_wr), (rd_clk, flip_rd)] {
            if flip {
                let v = pair.sim.get(clk).to_u64() == Some(0);
                drive(&mut pair, clk, Logic::from_bool(v));
            }
        }
        pair.sim.run_for(1);
        pair.csim.advance();
        pair.agree(
            &subject.label,
            &format!("after the edges of slot {slot}"),
            true,
        );
    }
    println!(
        "fifo_async: {writes} writes, {reads} reads, {fulls} writes refused full, \
         {empties} reads refused empty, {together} slots with both clocks"
    );
    assert!(writes > 1_000 && reads > 1_000, "too little traffic");
    assert!(
        fulls > 0 && empties > 0,
        "the FIFO never filled or never drained"
    );
    assert!(together > 1_000);
}

#[test]
fn the_eligibility_census_is_the_one_in_the_golden_file() {
    let mut report = String::new();
    report.push_str(
        "# Which corpus modules run in compiled fast mode, and why the rest do not.\n\
         # Rewritten by `UPDATE_EXPECT=1 cargo test --features sim eligibility`.\n",
    );
    let mut last_file = String::new();
    for subject in corpus() {
        let (file, top) = subject
            .label
            .rsplit_once(':')
            .expect("the label has a module");
        if file != last_file {
            let _ = writeln!(report, "\n{file}");
            last_file = file.to_owned();
        }
        let options = CompileOptions {
            top: Some(subject.top.clone()),
            zero_init: true,
            ..CompileOptions::default()
        };
        match check(&subject.design, options) {
            Ok(plan) => {
                let s = plan.stats();
                let resets = if s.reset_ops > 0 {
                    format!(", {} reset ops", s.reset_ops)
                } else {
                    String::new()
                };
                let edges = plan.clocks().len();
                let clocks = if edges > 1 {
                    format!(", {edges} clock edges")
                } else {
                    String::new()
                };
                let _ = writeln!(
                    report,
                    "  {top}: eligible ({} comb ops, {} edge ops{resets}, {} registers, {} bits{clocks})",
                    s.comb_ops, s.seq_ops, s.registers, s.state_bits
                );
            }
            Err(problems) => {
                let mut lines: BTreeSet<String> = problems
                    .iter()
                    .map(|p| format!("{}: {}", p.object, p.reason))
                    .collect();
                let first = lines.pop_first().unwrap_or_default();
                let _ = writeln!(report, "  {top}: refused - {first}");
                for extra in lines {
                    let _ = writeln!(report, "      also {extra}");
                }
            }
        }
    }
    golden("testdata/sim/compiled_eligibility.txt", &report);
}

// ---------------------------------------------------------------------------
// Asynchronous resets, between edges and at them
// ---------------------------------------------------------------------------

/// Both engines on one design, driven in lockstep a step at a time and
/// compared after every step: every net, every memory element.
///
/// [`compare`] drives every input once a cycle while the clock is low, so
/// a reset there only ever changes between edges. This drives one input
/// at a time, settling after each, and can also change one in the same
/// time slot as the clock's rising edge, which is the other place a reset
/// can change.
struct Lockstep<'d> {
    label: String,
    event: Simulator<'d>,
    fast: CompiledSim<'d>,
    clk: NetHandle,
    nets: Vec<(String, NetHandle)>,
    mems: Vec<(String, MemHandle, MemHandle)>,
    /// What has been done, for the message when the two disagree.
    log: Vec<String>,
}

impl<'d> Lockstep<'d> {
    fn new(design: &'d Design, top: &str) -> Lockstep<'d> {
        let fast = CompiledSim::new(
            design,
            CompileOptions {
                top: Some(top.to_owned()),
                zero_init: true,
                ..CompileOptions::default()
            },
        )
        .unwrap_or_else(|p| panic!("{top} is not eligible: {p:?}"));
        let mut event = Simulator::new(
            design,
            SimOptions {
                top: Some(top.to_owned()),
                ..SimOptions::default()
            },
        )
        .expect("the compiled check already elaborated this design");
        event.run_until(0);
        // The same start as `compare`: the event simulator's time zero
        // with every unknown bit cleared, copied into the compiled engine.
        let nets = event.nets();
        for (_, h) in &nets {
            let value = two_state(&event.get(*h));
            event.set(*h, value);
        }
        let mut mems = Vec::new();
        for (i, (name, m)) in event.memories().into_iter().enumerate() {
            for e in 0..event.mem_len(m) {
                let index = u64::try_from(e).expect("fits");
                if let Some(v) = event.get_mem(m, index) {
                    event.set_mem(m, index, two_state(&v));
                }
            }
            mems.push((name, m, fast.memories()[i].1));
        }
        event.run_for(1);
        let clk = event
            .net(&format!("{top}.clk"))
            .unwrap_or_else(|| panic!("{top} has no clk"));
        let mut run = Lockstep {
            label: top.to_owned(),
            event,
            fast,
            clk,
            nets,
            mems,
            log: Vec::new(),
        };
        for (_, h) in &run.nets {
            if run.fast.is_settable(*h) {
                run.fast.set(*h, two_state(&run.event.get(*h)));
            }
        }
        for (_, em, fm) in &run.mems {
            for e in 0..run.event.mem_len(*em) {
                let index = u64::try_from(e).expect("fits");
                if let Some(v) = run.event.get_mem(*em, index) {
                    run.fast.set_mem(*fm, index, two_state(&v));
                }
            }
        }
        run.compare("the start");
        run
    }

    fn net(&self, name: &str) -> NetHandle {
        let path = format!("{}.{name}", self.label);
        self.event
            .net(&path)
            .unwrap_or_else(|| panic!("no net {path}"))
    }

    /// Changes one input between edges and lets both settle.
    fn set(&mut self, name: &str, value: u64) {
        let h = self.net(name);
        let v = Logic::from_u64(value, self.event.get(h).width());
        self.event.set(h, v.clone());
        self.event.run_for(1);
        self.fast.set(h, v);
        self.log.push(format!("{name} = {value}"));
        self.compare(&format!("after {name} = {value}"));
    }

    /// One rising edge of the clock, with `with` changed in the same time
    /// slot if given, then the falling edge.
    fn edge(&mut self, with: Option<(&str, u64)>) {
        if let Some((name, value)) = with {
            let h = self.net(name);
            let v = Logic::from_u64(value, self.event.get(h).width());
            self.event.set(h, v.clone());
            self.fast.set(h, v);
        }
        self.event.set(self.clk, Logic::ones(1));
        self.event.run_for(1);
        self.event.set(self.clk, Logic::zero(1));
        self.event.run_for(1);
        self.fast.step();
        let what = match with {
            Some((name, value)) => format!("edge with {name} = {value}"),
            None => "edge".to_owned(),
        };
        self.log.push(what.clone());
        self.compare(&format!("after the {what}"));
    }

    fn compare(&mut self, when: &str) {
        let tail = self.log.len().saturating_sub(12);
        for (name, h) in &self.nets {
            let want = self.event.get(*h);
            if want.width() == 0 {
                continue;
            }
            let got = self.fast.get(*h);
            assert!(
                same(&want, &got),
                "{}: {name} diverged {when}\n  event    = {want}\n  compiled = {got}\n  \
                 last steps: {}",
                self.label,
                self.log[tail..].join("; ")
            );
        }
        for (name, em, fm) in &self.mems {
            for e in 0..self.event.mem_len(*em) {
                let index = u64::try_from(e).expect("fits");
                let want = self.event.get_mem(*em, index).expect("in range");
                let got = self.fast.get_mem(*fm, index).expect("in range");
                assert!(
                    same(&want, &got),
                    "{}: {name}[{e}] diverged {when}\n  event    = {want}\n  compiled = {got}\n  \
                     last steps: {}",
                    self.label,
                    self.log[tail..].join("; ")
                );
            }
        }
    }

    fn value(&mut self, name: &str) -> u64 {
        let h = self.net(name);
        self.fast.get(h).to_u64().expect("two-state")
    }
}

fn async_reset_design() -> Design {
    parse_rtl(&testdata("testdata/sim/compiled/async_reset.rtl"))
        .expect("testdata/sim/compiled/async_reset.rtl parses")
}

/// Each asynchronous-reset shape of `async_reset.rtl`, through the cases
/// that decide it: the reset asserted between edges (it acts at once, and
/// what it feeds sees it before the next edge), released between edges
/// (nothing moves until the edge), asserted and released together with
/// the clock edge, and a reset that the design's own registers raise at
/// an edge. Both engines are compared after every step, and the values
/// the cases are about are asserted too, so that a test in which both
/// engines did nothing would not pass.
///
/// What it would catch: a reset that waits for the edge, or acts on a
/// release; a reset out of logic or out of a register seen a settle late;
/// a reset that keeps forcing while it stays active (the level model the
/// engine had before, which a set behind a reset and a sampled reset
/// value tell apart); two resets triggered together where one sees the
/// other's force; a memory a reset clears left alone. What it would not:
/// a reset pulse that starts and ends between two settles of the
/// compiled engine, which it never sees (documented in `docs/simulation.md`).
#[test]
fn asynchronous_resets_agree_between_edges_and_at_them() {
    let design = async_reset_design();

    // A reset out of a gate: the outside reset, then the design's own
    // `run`, which clears at an edge and resets `q` right after it.
    let mut s = Lockstep::new(&design, "gated");
    s.set("rst_n", 0);
    assert_eq!(s.value("q"), 9, "the reset acts between edges");
    assert_eq!(s.value("seen"), 10, "and the logic it feeds sees it");
    s.set("d", 1);
    s.edge(None);
    s.set("rst_n", 1);
    assert_eq!(s.value("q"), 9, "a release moves nothing before the edge");
    s.edge(None);
    s.edge(None);
    assert_eq!(s.value("q"), 11);
    s.set("stop", 1);
    assert_eq!(s.value("q"), 11, "`stop` acts at the edge, not before");
    s.edge(None);
    assert_eq!(s.value("run"), 0);
    assert_eq!(
        s.value("q"),
        9,
        "the edge that clears `run` resets `q` after it"
    );
    s.edge(Some(("stop", 0)));
    s.set("go", 1);
    s.edge(None);
    assert_eq!(
        s.value("q"),
        9,
        "the edge that sets `run` still sees the reset"
    );
    s.edge(None);
    assert_eq!(s.value("q"), 10);
    s.edge(Some(("rst_n", 0)));
    assert_eq!(s.value("q"), 9, "a reset with the edge wins over it");
    s.edge(Some(("rst_n", 1)));
    assert_eq!(s.value("q"), 10, "a release with the edge lets it count");

    // A synchroniser: the outside reset clears both registers between
    // edges; the release takes two edges to reach `q`.
    let mut s = Lockstep::new(&design, "chain");
    s.set("d", 3);
    s.set("rst_n", 0);
    assert_eq!((s.value("sync_n"), s.value("q")), (0, 0));
    s.set("rst_n", 1);
    s.edge(None);
    s.edge(None);
    assert_eq!(s.value("sync_n"), 1);
    assert_eq!(
        s.value("q"),
        0,
        "the edge that releases `q` still sees it reset"
    );
    s.edge(None);
    assert_eq!(s.value("q"), 3);
    s.set("rst_n", 0);
    assert_eq!(
        (s.value("sync_n"), s.value("q")),
        (0, 0),
        "both in one settle"
    );

    // A register that clears itself, and resets two others on the way:
    // `hit` takes `tag` as it was before the pulse counted it.
    let mut s = Lockstep::new(&design, "pulse");
    s.set("fire", 1);
    s.edge(None);
    assert_eq!(s.value("p"), 0, "the pulse cleared itself");
    assert_eq!(s.value("tag"), 1, "counted once");
    s.edge(None);
    assert_eq!(
        (s.value("tag"), s.value("hit")),
        (2, 1),
        "`hit` read `tag` before"
    );
    s.set("fire", 0);
    s.edge(None);
    assert_eq!((s.value("hit"), s.value("hits")), (0, 1));

    // A set behind a reset: releasing the reset with the set still active
    // leaves the register reset until the next edge.
    let mut s = Lockstep::new(&design, "setreset");
    s.set("set", 1);
    assert_eq!(s.value("q"), 1);
    s.set("rst", 1);
    assert_eq!(s.value("q"), 0);
    s.set("rst", 0);
    assert_eq!(s.value("q"), 0, "the fall of `rst` runs nothing");
    s.edge(None);
    assert_eq!(s.value("q"), 1, "the edge takes the set");
    s.set("set", 0);
    s.set("d", 0);
    s.edge(Some(("set", 1)));
    assert_eq!(s.value("q"), 1);

    // The cell form, its reset an expression.
    let mut s = Lockstep::new(&design, "cellform");
    s.set("d", 2);
    s.edge(None);
    s.set("a", 1);
    s.set("b", 1);
    assert_eq!(s.value("q"), 5);
    s.set("a", 0);
    s.edge(None);
    assert_eq!(s.value("q"), 7);

    // A memory a reset clears.
    let mut s = Lockstep::new(&design, "memreset");
    s.set("rst_n", 1);
    s.set("we", 1);
    for a in 0..4 {
        s.set("addr", a);
        s.set("wdata", 10 + a);
        s.edge(None);
    }
    s.set("we", 0);
    s.set("addr", 2);
    assert_eq!(s.value("rdata"), 12);
    s.set("rst_n", 0);
    assert_eq!(
        s.value("rdata"),
        0,
        "the reset clears the memory between edges"
    );

    // A reset value read from an input: sampled when the reset becomes
    // active, then held.
    let mut s = Lockstep::new(&design, "sampled");
    s.set("init", 4);
    s.set("rst", 1);
    assert_eq!(s.value("q"), 4);
    s.set("init", 6);
    assert_eq!(s.value("q"), 4, "not followed while the reset stays active");
    s.edge(None);
    assert_eq!(s.value("q"), 6, "the edge takes it again");
}

/// The same shapes driven at random, one input or one edge at a time,
/// with a quarter of the edges changing an input in their own time slot:
/// four thousand steps a module, compared after every one.
///
/// What it would catch, beyond the directed test above: an order of
/// changes nobody thought to write down. What it would not: anything the
/// modules do not contain.
#[test]
fn asynchronous_resets_agree_under_random_stimulus() {
    let design = async_reset_design();
    let tops: Vec<String> = design
        .modules
        .iter()
        .map(|(_, m)| m.name.to_string())
        .collect();
    for (i, top) in tops.iter().enumerate() {
        let mut s = Lockstep::new(&design, top);
        assert!(
            s.fast.stats().reset_ops > 0,
            "{top} has no asynchronous reset"
        );
        let m = &design.modules[design.module_by_name(top).expect("the top exists")];
        let inputs: Vec<(String, u32)> = m
            .ports
            .iter()
            .filter(|p| p.dir == PortDir::In)
            .filter_map(|p| {
                let net = m.nets.get(p.net)?;
                let name = net.name.to_string();
                (name != "clk").then(|| (name, net.ty.width().unwrap_or(1)))
            })
            .collect();
        let mut rng = Rng::new(0xA5_0000 + u64::try_from(i).expect("fits"));
        let digest_before = s.fast.digest(true);
        for _ in 0..4_000 {
            let pick = usize::try_from(rng.next_u64() % inputs.len() as u64).expect("fits");
            let (name, width) = &inputs[pick];
            let value = rng.bits(*width).to_u64().expect("narrow");
            match rng.next_u64() % 8 {
                0..=3 => s.set(name, value),
                4 | 5 => s.edge(None),
                _ => s.edge(Some((name, value))),
            }
        }
        // Not a run in which nothing happened.
        assert_ne!(digest_before, s.fast.digest(true), "{top}: nothing moved");
    }
}

/// A reset raised in the time slot of another clock's edge reads its value
/// as that edge reads the state: before the edge's commit.
///
/// In the event simulator the reset process runs in the slot's first
/// delta, beside the process the edge of `b` wakes, so `q <= init` takes
/// `init` before `b`'s commit changes it, and lands with that commit. The
/// compiled engine used to look at a reset raised with an edge only after
/// the commit, and took the new `init`: 9 where the event simulator says
/// 5. It finds the reset in the settle before the edge now, and computes
/// its value there.
///
/// What it would catch: a reset value read after the commit of an edge in
/// its own slot. It needs two clocks to see: with one, the reset's own
/// process runs at the edge and takes its reset branch from the state
/// before, either way.
#[test]
fn a_reset_with_another_clocks_edge_reads_the_state_before_it() {
    let text = "\
module crossreset
  net %a u1 wire
  net %b u1 wire
  net %rst u1 wire
  net %d u4 wire
  net %init u4 reg
  net %q u4 reg
  port a in %a
  port b in %b
  port rst in %rst
  port d in %d
  port q out %q
  process pb seq posedge %b
    %init <= %d
  end
  process pa seq posedge %a async posedge %rst
    if %rst
      %q <= %init
    else
      %q <= add(%q, 4'd1)
    end
  end
end
";
    let mut map = SourceMap::new();
    let file = map.add("crossreset.rtl", text).expect("adds");
    let design = Design::parse_text(text, file).expect("parses");
    let mut event = event_from_zero(&design, "crossreset");
    let options = CompileOptions {
        zero_init: true,
        ..CompileOptions::default()
    };
    let mut fast = CompiledSim::new(&design, options).expect("eligible");
    let nets = fast.nets();
    let mut slot = |changes: &[(&str, u64)]| {
        for (name, value) in changes {
            let h = fast.net(&format!("crossreset.{name}")).expect("a net");
            let v = Logic::from_u64(*value, event.get(h).width());
            event.set(h, v.clone());
            fast.set(h, v);
        }
        event.run_for(1);
        fast.advance();
        for (name, h) in &nets {
            let want = event.get(*h);
            let got = fast.get(*h);
            assert!(
                same(&want, &got),
                "{name} after {changes:?}: event {want}, compiled {got}"
            );
        }
        let q = fast.net("crossreset.q").expect("q");
        fast.get(q).to_u64().expect("two-state")
    };
    slot(&[("d", 5)]);
    slot(&[("b", 1)]);
    slot(&[("b", 0), ("d", 9)]);
    assert_eq!(slot(&[("b", 1), ("rst", 1)]), 5);
}

/// Compares `text` with a golden file, rewriting it under `UPDATE_EXPECT`.
fn golden(rel: &str, text: &str) {
    let path = testdata(rel);
    if std::env::var("UPDATE_EXPECT").is_ok() {
        fs::write(&path, text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        return;
    }
    let want = fs::read_to_string(&path).unwrap_or_default();
    assert_eq!(
        want,
        text,
        "{} is out of date; rerun with UPDATE_EXPECT=1",
        path.display()
    );
}

// ---------------------------------------------------------------------------
// Measurement
// ---------------------------------------------------------------------------

/// The input ports a benchmark drives, with their widths.
fn drivable(subject: &Subject, csim: &CompiledSim<'_>) -> Vec<(NetHandle, u32)> {
    let clock = csim.clock();
    let Some(id) = subject.design.module_by_name(&subject.top) else {
        return Vec::new();
    };
    let m = &subject.design.modules[id];
    let top = &subject.top;
    m.ports
        .iter()
        .filter(|p| p.dir == PortDir::In)
        .filter_map(|p| {
            let net = m.nets.get(p.net)?;
            let handle = csim.net(&format!("{top}.{}", net.name))?;
            Some((handle, net.ty.width().unwrap_or(1)))
        })
        .filter(|(h, _)| Some(*h) != clock)
        .collect()
}

/// How many times each timed loop is repeated; the fastest is reported,
/// because a slow repetition measures the machine and not the engine.
const REPEATS: u32 = 5;

/// Cycles per second for both engines on one design.
fn measure(subject: &Subject, cycles: u64) -> Option<(f64, f64, ProgramStats)> {
    let options = CompileOptions {
        top: Some(subject.top.clone()),
        zero_init: true,
        ..CompileOptions::default()
    };
    let plan = check(&subject.design, options).ok()?;
    if plan.clocks().len() > 1 {
        return measure_clocks(subject, cycles);
    }
    let stats = plan.stats();
    let clock_rising = plan.clock_rising();
    let mut csim = plan.compile();
    let clock = csim.clock();
    let inputs = drivable(subject, &csim);

    // One fixed pool of vectors, so both engines see the same stimulus and
    // neither pays for generating it inside the timed loop.
    let mut rng = Rng::new(7);
    let vectors: Vec<Vec<Logic>> = (0..256)
        .map(|_| inputs.iter().map(|(_, w)| rng.bits(*w)).collect())
        .collect();
    let (idle, active) = match clock_rising {
        Some(false) => (Logic::ones(1), Logic::zero(1)),
        _ => (Logic::zero(1), Logic::ones(1)),
    };

    let mut compiled = f64::INFINITY;
    for _ in 0..REPEATS {
        let start = Instant::now();
        for c in 0..cycles {
            let v = &vectors[usize::try_from(c).unwrap_or(0) % vectors.len()];
            for ((h, _), value) in inputs.iter().zip(v) {
                csim.set(*h, value.clone());
            }
            if let Some(clk) = clock {
                csim.set(clk, active.clone());
            }
            csim.step();
        }
        compiled = compiled.min(start.elapsed().as_secs_f64());
    }

    let mut sim = Simulator::new(
        &subject.design,
        SimOptions {
            top: Some(subject.top.clone()),
            ..SimOptions::default()
        },
    )
    .ok()?;
    sim.run_until(0);
    let handles: Vec<NetHandle> = inputs
        .iter()
        .filter_map(|(h, _)| sim.net(csim.net_name(*h)))
        .collect();
    let sim_clock = clock.and_then(|c| sim.net(csim.net_name(c)));
    let mut event = f64::INFINITY;
    for _ in 0..REPEATS {
        let start = Instant::now();
        for c in 0..cycles {
            let v = &vectors[usize::try_from(c).unwrap_or(0) % vectors.len()];
            for (h, value) in handles.iter().zip(v) {
                sim.set(*h, value.clone());
            }
            if let Some(clk) = sim_clock {
                sim.set(clk, idle.clone());
                sim.run_for(1);
                sim.set(clk, active.clone());
            }
            sim.run_for(1);
        }
        event = event.min(start.elapsed().as_secs_f64());
    }
    Some((event, compiled, stats))
}

/// Time slots per second for both engines on a design with several
/// clocks: each slot flips the first clock, and clock `i` also in one slot
/// out of `i + 1`, so the others run slower and their edges keep landing
/// with the first's; the inputs change every fourth slot, in a slot of
/// their own. One slot is one `advance` and one `run_for(1)`.
fn measure_clocks(subject: &Subject, slots: u64) -> Option<(f64, f64, ProgramStats)> {
    let options = CompileOptions {
        top: Some(subject.top.clone()),
        zero_init: true,
        ..CompileOptions::default()
    };
    let plan = check(&subject.design, options).ok()?;
    let stats = plan.stats();
    let mut clocks: Vec<NetHandle> = plan.clocks().into_iter().map(|(h, _)| h).collect();
    clocks.dedup();
    let mut csim = plan.compile();
    clocks.retain(|h| csim.is_settable(*h));
    let inputs: Vec<(NetHandle, u32)> = drivable(subject, &csim)
        .into_iter()
        .filter(|(h, _)| !clocks.contains(h))
        .collect();
    let mut rng = Rng::new(7);
    let vectors: Vec<Vec<Logic>> = (0..256)
        .map(|_| inputs.iter().map(|(_, w)| rng.bits(*w)).collect())
        .collect();
    let flips = |slot: u64, i: usize| -> bool {
        let i = u64::try_from(i).unwrap_or(0);
        i == 0 || slot.is_multiple_of(i + 1)
    };

    let mut level = vec![false; clocks.len()];
    let mut compiled = f64::INFINITY;
    for _ in 0..REPEATS {
        let start = Instant::now();
        for c in 0..slots {
            if c % 4 == 3 {
                let v = &vectors[usize::try_from(c / 4).unwrap_or(0) % vectors.len()];
                for ((h, _), value) in inputs.iter().zip(v) {
                    csim.set(*h, value.clone());
                }
            } else {
                for (i, clk) in clocks.iter().enumerate() {
                    if flips(c, i) {
                        level[i] = !level[i];
                        csim.set(*clk, Logic::from_bool(level[i]));
                    }
                }
            }
            csim.advance();
        }
        compiled = compiled.min(start.elapsed().as_secs_f64());
    }

    let mut sim = Simulator::new(
        &subject.design,
        SimOptions {
            top: Some(subject.top.clone()),
            ..SimOptions::default()
        },
    )
    .ok()?;
    sim.run_until(0);
    let handles: Vec<NetHandle> = inputs
        .iter()
        .filter_map(|(h, _)| sim.net(csim.net_name(*h)))
        .collect();
    let sim_clocks: Vec<NetHandle> = clocks
        .iter()
        .filter_map(|h| sim.net(csim.net_name(*h)))
        .collect();
    let mut level = vec![false; sim_clocks.len()];
    let mut event = f64::INFINITY;
    for _ in 0..REPEATS {
        let start = Instant::now();
        for c in 0..slots {
            if c % 4 == 3 {
                let v = &vectors[usize::try_from(c / 4).unwrap_or(0) % vectors.len()];
                for (h, value) in handles.iter().zip(v) {
                    sim.set(*h, value.clone());
                }
            } else {
                for (i, clk) in sim_clocks.iter().enumerate() {
                    if flips(c, i) {
                        level[i] = !level[i];
                        sim.set(*clk, Logic::from_bool(level[i]));
                    }
                }
            }
            sim.run_for(1);
        }
        event = event.min(start.elapsed().as_secs_f64());
    }
    Some((event, compiled, stats))
}

/// Cycles per second for both engines, on the designs named in
/// `docs/simulation.md`; for a design with several clocks, time slots
/// per second ([`measure_clocks`]).
///
/// Ignored because it is slow and because a timing number in CI is a
/// flake. Run it with
/// `cargo test --release --features sim,verilog --test sim_compiled --
/// --ignored --nocapture` and paste the table into the document.
#[test]
#[ignore = "a benchmark, not a check"]
fn cycles_per_second() {
    let mut subjects: Vec<(Subject, u64)> = Vec::new();
    for (file, top, cycles) in [
        ("testdata/synth/counter_en.rtl", "counter_en", 1_000_000u64),
        ("testdata/synth/fsm.rtl", "fsm", 1_000_000),
        ("testdata/synth/adder_tree.rtl", "adder_tree", 500_000),
        ("testdata/synth/ram_regread.rtl", "ram_regread", 500_000),
        ("testdata/synth/mux_tree.rtl", "mux_tree", 500_000),
        (
            "testdata/synth/counter_en.cells.rtl",
            "counter_en",
            1_000_000,
        ),
    ] {
        let Some(design) = parse_rtl(&testdata(file)) else {
            continue;
        };
        subjects.push((
            Subject {
                label: file.rsplit('/').next().unwrap_or(file).to_owned(),
                design,
                top: top.to_owned(),
            },
            cycles,
        ));
    }
    #[cfg(feature = "verilog")]
    for (top, cycles) in [
        ("uart_tx", 500_000u64),
        ("uart", 200_000),
        ("fifo_sync", 200_000),
        ("spi_master", 200_000),
        ("i2c_master", 200_000),
        ("axil_gpio", 200_000),
        ("fifo_async", 400_000),
    ] {
        let Some(design) = library(top) else { continue };
        subjects.push((
            Subject {
                // `ip:<module>`, as the agreement test above labels
                // them: these are module names and not directories, and
                // writing one as `ip/uart` made it look like a path that
                // the category folders then made wrong.
                label: format!("ip:{top}"),
                design,
                top: top.to_owned(),
            },
            cycles,
        ));
    }

    println!(
        "\n| Design | Program | Event sim | Compiled | Speed-up |\n\
         |--------|---------|-----------|----------|----------|"
    );
    for (subject, cycles) in &subjects {
        let Some((event, compiled, stats)) = measure(subject, *cycles) else {
            println!("| `{}` | not eligible | | | |", subject.label);
            continue;
        };
        #[allow(clippy::cast_precision_loss)]
        let n = *cycles as f64;
        println!(
            "| `{}` | {} comb + {} edge ops, {} regs / {} bits | {:.2} M/s | {:.2} M/s | {:.1}x |",
            subject.label,
            stats.comb_ops,
            stats.seq_ops,
            stats.registers,
            stats.state_bits,
            n / event / 1e6,
            n / compiled / 1e6,
            event / compiled
        );
    }
}
