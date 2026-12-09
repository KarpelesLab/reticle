//! `ip/audio/sdsp` against `tools/sdsp_model.py`, sample for sample.
//!
//! **There is no independent oracle for this block.** Nobody publishes
//! single-step data for the S-DSP, and what these tests compare the RTL
//! with is a model written for this repository from the same public
//! documentation, by the same hand. What a pass means is that the RTL and
//! the model are one reading written twice — in Verilog as a state machine
//! over a shared multiplier, in Python as arithmetic on integers — and
//! that neither has a slip the other lacks. A misreading of the
//! documentation is in both and passes. `docs/snes.md` §3.5 lists where
//! the three documents it was read from disagree, and which was built.
//!
//! | Test | Scenarios of `testdata/sdsp/scenarios.txt` |
//! |------|--------------------------------------------|
//! | `brr_and_one_voice_match_the_model` | the four filters, every shift including 13 to 15, the clamp and the wrap to fifteen bits, a loop into the middle of a sample, an end without a loop |
//! | `envelopes_match_the_model` | ADSR through attack, decay, sustain and release; direct gain and the four custom modes, and a change of mode in flight; a decay entered below its sustain level — at the fast rates |
//! | `interpolation_matches_the_model` | pitches that put the fraction everywhere, the fastest, zero, changes in flight; the table's overflow on a run of the most negative sample |
//! | `mixing_and_keying_match_the_model` | eight voices into the clamp with volumes of both signs, master volume, mute; key on and off against the every-other-sample poll, a key on in flight, soft reset, ENDX |
//! | `noise_and_pitch_modulation_match_the_model` | noise at six rates through an envelope; a voice modulating the next two; a position pushed past its limit; a noise voice that is not modulated |
//! | `the_echo_matches_the_model` | a 512-entry buffer with feedback through two filters, moved, lengthened and frozen; a one-entry buffer with a filter that overflows, then the longest buffer wrapping past `$FFFF` |
//! | `holding_the_block_changes_no_sample` | a scenario again with `stall` held in a pattern and the registers read while it runs: the same samples |
//! | `the_long_scenarios_match_the_model` (`#[ignore]`) | the envelopes, the noise and the pitch modulation again over 20 000 samples, at the slow rates: twenty-four of the thirty-one, the slowest included |
//! | `each_deliberate_fault_is_caught` | faults put into the RTL text one at a time; each must fail the scenario group named beside it |
//!
//! Each scenario is a memory image, register writes at chosen samples, and
//! the model's stereo output for every sample; afterwards every voice's
//! ENVX and OUTX and the ENDX register are read back and compared too.
//!
//! # What these would and would not catch
//!
//! A wrong sample anywhere in the gate's 7 000, from any cause, is caught,
//! and so is a register that reads back wrong at the end of a scenario.
//! Not caught: anything the scenarios do not do — they were chosen by the
//! person who wrote both sides — and **anything the model has wrong**.
//! **The gate does not reach the slow rates**: an envelope or noise rate
//! below about 24 steps less often than its scenarios are long, so a
//! fault in one of those is caught only by the ignored test. What the
//! echo leaves *in the memory* is not compared, only what it makes heard.
//!
//! No test here asserts a time. The ignored test prints the most clocks
//! any sample took and asserts nothing about it.

#![cfg(all(feature = "verilog", feature = "sim"))]

mod jobs;
use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;

use reticle::diag::Diagnostics;
use reticle::ir::Design;
use reticle::logic::Logic;
use reticle::sim::NetHandle;
use reticle::sim::compiled::{CompileOptions, CompiledSim};
use reticle::source::SourceMap;
use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};

// ---------------------------------------------------------------------------
// The design
// ---------------------------------------------------------------------------

const SOURCES: &[&str] = &["ip/audio/sdsp/rtl/sdsp_gauss.v", "ip/audio/sdsp/rtl/sdsp.v"];
const RTL: &str = "ip/audio/sdsp/rtl/sdsp.v";

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// A file of the repository, or `None` — having said so — in a copy of
/// the crate that does not ship `ip/`.
fn read(rel: &str) -> Option<String> {
    match fs::read_to_string(root().join(rel)) {
        Ok(text) => Some(text),
        Err(_) => {
            println!("skipping: {rel} is not in this copy of the crate");
            None
        }
    }
}

/// Elaborates the block, each source passed through `edit` first. With
/// `save_state` the `SS_ENABLE` parameter is set to 1, building the
/// save-state read/write paths of the three memories; at the default they
/// are compile-time dead so the memories infer as RAM, which is what every
/// functional test wants and what the save-state round-trip must turn on.
fn design_with(save_state: bool, edit: impl Fn(&str, &str) -> String) -> Option<Design> {
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let mut files = Vec::new();
    for rel in SOURCES {
        let text = edit(rel, &read(rel)?);
        let id = map.add((*rel).to_owned(), &text).expect("the source fits");
        files.push(parse_source(
            &mut map,
            id,
            Dialect::Verilog2005,
            &mut NoIncludes,
            &mut diags,
        ));
    }
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    let mut options = ElabOptions::new(Dialect::Verilog2005).with_top("sdsp");
    if save_state {
        options = options.with_param("SS_ENABLE", "1");
    }
    let refs: Vec<_> = files.iter().collect();
    let design = elaborate(&refs, &options, &mut diags);
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    Some(design.expect("a design"))
}

fn design() -> Option<Design> {
    design_with(false, |_, text| text.to_owned())
}

/// The block with its save-state ports built, for the round-trip test.
fn design_savestate() -> Option<Design> {
    design_with(true, |_, text| text.to_owned())
}

// ---------------------------------------------------------------------------
// The scenarios
// ---------------------------------------------------------------------------

/// The model's scenarios and its output for each.
const CORPUS: &str = include_str!("../testdata/sdsp/scenarios.txt");

#[derive(Default)]
struct Scenario {
    name: String,
    memory: Vec<(u16, u8)>,
    /// Sample, register, value: in file order.
    writes: Vec<(usize, u8, u8)>,
    /// Left and right, per sample.
    samples: Vec<(u16, u16)>,
    /// Register and what it reads afterwards.
    readback: Vec<(u8, u8)>,
}

fn hex8(text: &str) -> u8 {
    u8::from_str_radix(text, 16).unwrap_or_else(|_| panic!("`{text}` is not a hex byte"))
}

fn hex16(text: &str) -> u16 {
    u16::from_str_radix(text, 16).unwrap_or_else(|_| panic!("`{text}` is not a hex word"))
}

fn scenarios() -> Vec<Scenario> {
    let mut out = Vec::new();
    let mut current: Option<Scenario> = None;
    let mut left = 0usize;
    for line in CORPUS.lines() {
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        if let Some(name) = line.strip_prefix("scenario ") {
            current = Some(Scenario {
                name: name.to_owned(),
                ..Scenario::default()
            });
            continue;
        }
        let sc = current.as_mut().expect("a line outside a scenario");
        let fields: Vec<&str> = line.split_whitespace().collect();
        if left > 0 {
            sc.samples.push((hex16(fields[0]), hex16(fields[1])));
            left -= 1;
            continue;
        }
        match fields[0] {
            "m" => {
                let base = hex16(fields[1]);
                for (i, byte) in fields[2..].iter().enumerate() {
                    let addr = base.wrapping_add(u16::try_from(i).expect("short"));
                    sc.memory.push((addr, hex8(byte)));
                }
            }
            "w" => sc.writes.push((
                fields[1].parse().expect("a sample number"),
                hex8(fields[2]),
                hex8(fields[3]),
            )),
            "run" => left = fields[1].parse().expect("a count"),
            "r" => sc.readback.push((hex8(fields[1]), hex8(fields[2]))),
            "end" => out.push(current.take().expect("a scenario to end")),
            other => panic!("a line starting `{other}`"),
        }
    }
    assert!(current.is_none(), "the last scenario has no `end`");
    out
}

// ---------------------------------------------------------------------------
// The block, with a memory behind it
// ---------------------------------------------------------------------------

fn bit(value: bool) -> Logic {
    Logic::from_bool(value)
}

fn word(width: u32, value: u64) -> Logic {
    Logic::from_u64(value, width)
}

struct Dsp<'d> {
    sim: CompiledSim<'d>,
    ram: Vec<u8>,
    tick: NetHandle,
    stall: NetHandle,
    mem_addr: NetHandle,
    mem_rd: NetHandle,
    mem_wr: NetHandle,
    mem_wdata: NetHandle,
    mem_rdata: NetHandle,
    reg_addr: NetHandle,
    reg_wdata: NetHandle,
    reg_wr: NetHandle,
    reg_rd: NetHandle,
    reg_rdata: NetHandle,
    audio_valid: NetHandle,
    audio_l: NetHandle,
    audio_r: NetHandle,
    overrun: NetHandle,
    ss_o: NetHandle,
    ss_i: NetHandle,
    ss_we: NetHandle,
    ss_reg_addr: NetHandle,
    ss_reg_we: NetHandle,
    ss_reg_din: NetHandle,
    ss_reg_dout: NetHandle,
    ss_vst_addr: NetHandle,
    ss_vst_we: NetHandle,
    ss_vst_din: NetHandle,
    ss_vst_dout: NetHandle,
    ss_fir_addr: NetHandle,
    ss_fir_we: NetHandle,
    ss_fir_din: NetHandle,
    ss_fir_dout: NetHandle,
    /// `stall` is high in the clocks whose number, modulo the length,
    /// selects a one here.
    stall_pattern: Vec<bool>,
    clocks: u64,
    /// The most clocks one sample took.
    worst: u64,
}

impl<'d> Dsp<'d> {
    fn new(design: &'d Design, memory: &[(u16, u8)]) -> Dsp<'d> {
        let options = CompileOptions {
            zero_init: true,
            ..CompileOptions::default()
        };
        let sim = CompiledSim::new(design, options).unwrap_or_else(|problems| {
            let mut text = String::new();
            for p in &problems {
                let _ = writeln!(text, "{p:?}");
            }
            panic!("the block is not eligible for compiled simulation:\n{text}")
        });
        let top = sim.top_name().to_owned();
        let name = |what: &str| {
            sim.net(&format!("{top}.{what}"))
                .unwrap_or_else(|| panic!("no net `{what}`"))
        };
        let rst_n = name("rst_n");
        let mut ram = vec![0u8; 0x1_0000];
        for (addr, byte) in memory {
            ram[usize::from(*addr)] = *byte;
        }
        let mut dsp = Dsp {
            ram,
            tick: name("tick"),
            stall: name("stall"),
            mem_addr: name("mem_addr"),
            mem_rd: name("mem_rd"),
            mem_wr: name("mem_wr"),
            mem_wdata: name("mem_wdata"),
            mem_rdata: name("mem_rdata"),
            reg_addr: name("reg_addr"),
            reg_wdata: name("reg_wdata"),
            reg_wr: name("reg_wr"),
            reg_rd: name("reg_rd"),
            reg_rdata: name("reg_rdata"),
            audio_valid: name("audio_valid"),
            audio_l: name("audio_l"),
            audio_r: name("audio_r"),
            overrun: name("overrun"),
            ss_o: name("ss_o"),
            ss_i: name("ss_i"),
            ss_we: name("ss_we"),
            ss_reg_addr: name("ss_reg_addr"),
            ss_reg_we: name("ss_reg_we"),
            ss_reg_din: name("ss_reg_din"),
            ss_reg_dout: name("ss_reg_dout"),
            ss_vst_addr: name("ss_vst_addr"),
            ss_vst_we: name("ss_vst_we"),
            ss_vst_din: name("ss_vst_din"),
            ss_vst_dout: name("ss_vst_dout"),
            ss_fir_addr: name("ss_fir_addr"),
            ss_fir_we: name("ss_fir_we"),
            ss_fir_din: name("ss_fir_din"),
            ss_fir_dout: name("ss_fir_dout"),
            stall_pattern: vec![false],
            clocks: 0,
            worst: 0,
            sim,
        };
        for net in [
            dsp.tick,
            dsp.stall,
            dsp.reg_wr,
            dsp.reg_rd,
            dsp.ss_we,
            dsp.ss_reg_we,
            dsp.ss_vst_we,
            dsp.ss_fir_we,
        ] {
            dsp.sim.set(net, bit(false));
        }
        dsp.sim.set(dsp.ss_reg_addr, word(7, 0));
        dsp.sim.set(dsp.ss_reg_din, word(8, 0));
        dsp.sim.set(dsp.ss_vst_addr, word(3, 0));
        dsp.sim.set(dsp.ss_vst_din, word(143, 0));
        dsp.sim.set(dsp.ss_fir_addr, word(3, 0));
        dsp.sim.set(dsp.ss_fir_din, word(30, 0));
        dsp.sim.set(dsp.mem_rdata, word(8, 0));
        dsp.sim.set(dsp.reg_addr, word(7, 0));
        dsp.sim.set(dsp.reg_wdata, word(8, 0));
        dsp.sim.set(rst_n, bit(false));
        dsp.sim.step();
        dsp.sim.set(rst_n, bit(true));
        dsp
    }

    fn get(&mut self, net: NetHandle) -> u64 {
        self.sim.get(net).to_u64().expect("two-state")
    }

    /// One clock, with the memory answering a read the clock after.
    fn clock(&mut self) {
        let index = usize::try_from(self.clocks).expect("small") % self.stall_pattern.len();
        // A register access is a clock of its own: the block holds itself.
        let accessing = self.get(self.reg_wr) != 0 || self.get(self.reg_rd) != 0;
        self.sim
            .set(self.stall, bit(self.stall_pattern[index] && !accessing));
        let reading = self.get(self.mem_rd) != 0;
        if self.get(self.mem_wr) != 0 {
            assert!(!reading, "the block reads and writes the memory at once");
            let at = usize::try_from(self.get(self.mem_addr)).expect("sixteen bits");
            self.ram[at] = u8::try_from(self.get(self.mem_wdata)).expect("eight bits");
        }
        let addr = usize::try_from(self.get(self.mem_addr)).expect("sixteen bits");
        self.sim.step();
        self.clocks += 1;
        if reading {
            self.sim
                .set(self.mem_rdata, word(8, u64::from(self.ram[addr])));
        } else {
            // What a shared memory would hold after somebody else's read.
            self.sim.set(self.mem_rdata, word(8, 0xA5));
        }
    }

    fn write(&mut self, reg: u8, value: u8) {
        self.sim.set(self.reg_addr, word(7, u64::from(reg)));
        self.sim.set(self.reg_wdata, word(8, u64::from(value)));
        self.sim.set(self.reg_wr, bit(true));
        self.clock();
        self.sim.set(self.reg_wr, bit(false));
    }

    fn read(&mut self, reg: u8) -> u8 {
        self.sim.set(self.reg_addr, word(7, u64::from(reg)));
        self.sim.set(self.reg_rd, bit(true));
        self.clock();
        self.sim.set(self.reg_rd, bit(false));
        self.clock();
        self.clock();
        u8::try_from(self.get(self.reg_rdata)).expect("eight bits")
    }

    /// One sample: `tick`, and clocks until it is out. `meanwhile` is
    /// called once, part of the way through.
    fn sample(&mut self, meanwhile: impl FnOnce(&mut Dsp<'d>)) -> (u16, u16) {
        let start = self.clocks;
        self.sim.set(self.tick, bit(true));
        self.clock();
        self.sim.set(self.tick, bit(false));
        let mut meanwhile = Some(meanwhile);
        while self.get(self.audio_valid) == 0 {
            assert!(
                self.clocks - start < 20_000,
                "a sample was asked for and never came"
            );
            if self.clocks - start == 97
                && let Some(f) = meanwhile.take()
            {
                f(self);
            }
            self.clock();
        }
        self.worst = self.worst.max(self.clocks - start);
        let left = u16::try_from(self.get(self.audio_l)).expect("sixteen bits");
        let right = u16::try_from(self.get(self.audio_r)).expect("sixteen bits");
        (left, right)
    }

    /// The scalar state of the block, as the `ss_o` port. (The three
    /// memories have their own addressed save ports — see the snapshots
    /// below — so they are not on this vector.)
    fn state(&mut self) -> Logic {
        self.sim.get(self.ss_o)
    }

    /// The 128 registers, read a byte at a time through the save port.
    /// `ss_reg_dout` is combinational, so no clock is spent.
    fn regs_snapshot(&mut self) -> Vec<u8> {
        (0..128)
            .map(|i| {
                self.sim.set(self.ss_reg_addr, word(7, i));
                u8::try_from(self.get(self.ss_reg_dout)).expect("eight bits")
            })
            .collect()
    }

    /// The eight `vst` entries, read through their addressed save port.
    /// `ss_vst_dout` is combinational, so no clock is spent.
    fn vst_snapshot(&mut self) -> Vec<Logic> {
        (0..8)
            .map(|i| {
                self.sim.set(self.ss_vst_addr, word(3, i));
                self.sim.get(self.ss_vst_dout)
            })
            .collect()
    }

    /// The eight `fir` entries, read through their addressed save port.
    fn fir_snapshot(&mut self) -> Vec<Logic> {
        (0..8)
            .map(|i| {
                self.sim.set(self.ss_fir_addr, word(3, i));
                self.sim.get(self.ss_fir_dout)
            })
            .collect()
    }

    /// Loads a previously captured state, the block idle. The three
    /// memories are streamed back through their addressed ports a word at a
    /// time with the block held, then the scalar vector is loaded in one
    /// `ss_we` clock, and the parent's RAM — snapshotted by the caller — is
    /// put back. The block is held throughout so its own accesses stand
    /// aside.
    fn restore(&mut self, snapshot: &Logic, regs: &[u8], vst: &[Logic], fir: &[Logic], ram: &[u8]) {
        self.sim.set(self.stall, bit(true));
        for (i, &byte) in regs.iter().enumerate() {
            self.sim
                .set(self.ss_reg_addr, word(7, u64::try_from(i).expect("short")));
            self.sim.set(self.ss_reg_din, word(8, u64::from(byte)));
            self.sim.set(self.ss_reg_we, bit(true));
            self.sim.step();
        }
        self.sim.set(self.ss_reg_we, bit(false));
        for (i, entry) in vst.iter().enumerate() {
            self.sim
                .set(self.ss_vst_addr, word(3, u64::try_from(i).expect("short")));
            self.sim.set(self.ss_vst_din, entry.clone());
            self.sim.set(self.ss_vst_we, bit(true));
            self.sim.step();
        }
        self.sim.set(self.ss_vst_we, bit(false));
        for (i, entry) in fir.iter().enumerate() {
            self.sim
                .set(self.ss_fir_addr, word(3, u64::try_from(i).expect("short")));
            self.sim.set(self.ss_fir_din, entry.clone());
            self.sim.set(self.ss_fir_we, bit(true));
            self.sim.step();
        }
        self.sim.set(self.ss_fir_we, bit(false));
        self.sim.set(self.ss_i, snapshot.clone());
        self.sim.set(self.ss_we, bit(true));
        self.sim.step();
        self.sim.set(self.ss_we, bit(false));
        self.sim.set(self.stall, bit(false));
        self.ram.copy_from_slice(ram);
    }

    /// One sample, pushing `ss_o` after every clock onto `trace`.
    fn sample_tracing(&mut self, trace: &mut Vec<Logic>) {
        let start = self.clocks;
        self.sim.set(self.tick, bit(true));
        self.clock();
        trace.push(self.state());
        self.sim.set(self.tick, bit(false));
        while self.get(self.audio_valid) == 0 {
            assert!(
                self.clocks - start < 20_000,
                "a sample was asked for and never came"
            );
            self.clock();
            trace.push(self.state());
        }
    }
}

/// Runs one scenario and says how the block differs from the model, if
/// it does. `disturb` holds the block and reads registers as it goes.
fn run_scenario(design: &Design, sc: &Scenario, disturb: bool) -> Result<u64, String> {
    let mut dsp = Dsp::new(design, &sc.memory);
    if disturb {
        dsp.stall_pattern = vec![false, true, true, false, false, true, false];
    }
    let mut next_write = 0;
    for (n, want) in sc.samples.iter().enumerate() {
        while next_write < sc.writes.len() && sc.writes[next_write].0 == n {
            let (_, reg, value) = sc.writes[next_write];
            dsp.write(reg, value);
            next_write += 1;
        }
        let got = dsp.sample(|dsp| {
            if disturb {
                // A register nothing here writes: the read must cost the
                // sample nothing.
                let _ = dsp.read(0x7A);
            }
        });
        if got != *want {
            return Err(format!(
                "sample {n}: {:04x} {:04x}, the model has {:04x} {:04x}",
                got.0, got.1, want.0, want.1
            ));
        }
    }
    assert_eq!(next_write, sc.writes.len(), "a write past the last sample");
    for (reg, want) in &sc.readback {
        let got = dsp.read(*reg);
        if got != *want {
            return Err(format!(
                "register {reg:02x} reads {got:02x} afterwards, the model has {want:02x}"
            ));
        }
    }
    if dsp.get(dsp.overrun) != 0 {
        return Err("`overrun` is set".to_owned());
    }
    Ok(dsp.worst)
}

/// What the names of the scenarios too long for the gate start with.
const LONG: &str = "long ";

/// The gate's scenarios whose names start with one of `prefixes`.
fn group<'a>(all: &'a [Scenario], prefixes: &[&str]) -> Vec<&'a Scenario> {
    let chosen: Vec<&Scenario> = all
        .iter()
        .filter(|sc| prefixes.iter().any(|p| sc.name.starts_with(p)))
        .filter(|sc| !sc.name.starts_with(LONG))
        .collect();
    assert!(!chosen.is_empty(), "no scenario starts with {prefixes:?}");
    chosen
}

const BRR: &[&str] = &["brr "];
const ENVELOPES: &[&str] = &["adsr", "gain:"];
const INTERPOLATION: &[&str] = &["pitch:", "gauss "];
const MIXING: &[&str] = &["eight voices", "key on and off"];
const NOISE: &[&str] = &["noise ", "pitch modulation"];
const ECHO: &[&str] = &["echo:"];
const GROUPS: &[&[&str]] = &[BRR, ENVELOPES, INTERPOLATION, MIXING, NOISE, ECHO];

/// The first difference in a group, or `None`.
fn first_difference(design: &Design, prefixes: &[&str]) -> Option<String> {
    let all = scenarios();
    group(&all, prefixes).into_iter().find_map(|sc| {
        run_scenario(design, sc, false)
            .err()
            .map(|why| format!("{}: {why}", sc.name))
    })
}

/// Holds the block to every scenario of a group, and prints the most
/// clocks any of their samples took — a figure a board needs, of which
/// nothing is asserted.
fn check(prefixes: &[&str]) {
    let Some(design) = design() else { return };
    let all = scenarios();
    let mut worst = 0;
    for sc in group(&all, prefixes) {
        let took = run_scenario(&design, sc, false).unwrap_or_else(|e| panic!("{}: {e}", sc.name));
        worst = worst.max(took);
    }
    println!("{prefixes:?}: the longest sample took {worst} clocks");
}

#[test]
fn the_corpus_is_the_one_this_file_was_written_against() {
    let all = scenarios();
    let samples = |long: bool| -> usize {
        all.iter()
            .filter(|s| s.name.starts_with(LONG) == long)
            .map(|s| s.samples.len())
            .sum()
    };
    assert_eq!(all.len(), 21);
    assert_eq!(samples(false), 7_260, "the gate's scenarios");
    assert_eq!(samples(true), 20_000, "the long ones");
    let grouped: usize = GROUPS.iter().map(|p| group(&all, p).len()).sum();
    let long = all.iter().filter(|s| s.name.starts_with(LONG)).count();
    assert_eq!(
        grouped + long,
        all.len(),
        "every scenario is in exactly one group or is a long one"
    );
}

/// The scenarios the gate does not carry the time for: the same subjects
/// over thousands of samples, which is what the slow rates need — the
/// slowest envelope step comes every 2 048 samples. Prints the most
/// clocks any sample took, which is what a board needs to know; nothing
/// is asserted of that number.
#[test]
#[ignore = "20 000 samples: minutes of simulation"]
fn the_long_scenarios_match_the_model() {
    let Some(design) = design() else { return };
    let mut worst = 0;
    for sc in scenarios().iter().filter(|s| s.name.starts_with(LONG)) {
        let took = run_scenario(&design, sc, false).unwrap_or_else(|e| panic!("{}: {e}", sc.name));
        worst = worst.max(took);
    }
    println!("the longest sample took {worst} clocks");
}

#[test]
fn brr_and_one_voice_match_the_model() {
    check(BRR);
}

#[test]
fn envelopes_match_the_model() {
    check(ENVELOPES);
}

#[test]
fn interpolation_matches_the_model() {
    check(INTERPOLATION);
}

#[test]
fn mixing_and_keying_match_the_model() {
    check(MIXING);
}

#[test]
fn noise_and_pitch_modulation_match_the_model() {
    check(NOISE);
}

#[test]
fn the_echo_matches_the_model() {
    check(ECHO);
}

#[test]
fn holding_the_block_changes_no_sample() {
    let Some(design) = design() else { return };
    let all = scenarios();
    for prefix in ["eight voices", "echo: a one-entry"] {
        let sc = group(&all, &[prefix])[0];
        let free = run_scenario(&design, sc, false).unwrap_or_else(|e| panic!("{}: {e}", sc.name));
        let held = run_scenario(&design, sc, true).unwrap_or_else(|e| panic!("{}: {e}", sc.name));
        assert!(held > free, "{}: holding the block cost no clock", sc.name);
    }
}

// ---------------------------------------------------------------------------
// Deliberate faults
// ---------------------------------------------------------------------------

struct Fault {
    what: &'static str,
    from: &'static str,
    to: &'static str,
    caught_by: &'static [&'static str],
}

const FAULTS: &[Fault] = &[
    Fault {
        what: "filter 2 takes the sample before last at full weight",
        from: "f_p2 = (older >>> 4) - older;",
        to: "f_p2 = -older;",
        caught_by: BRR,
    },
    Fault {
        what: "a decoded sample saturates at fifteen bits instead of wrapping",
        from: "wire [14:0] f_new = (f_sum > 21'sd32767) ? 15'h7FFF",
        to: "wire [14:0] f_new = (f_sum > 21'sd16383) ? 15'h3FFF",
        caught_by: BRR,
    },
    Fault {
        what: "shifts 13 to 15 are treated as 12",
        from: "wire signed [20:0] brr_s = (brr_shift > 4'd12)",
        to: "wire signed [20:0] brr_s = (1'b0)",
        caught_by: BRR,
    },
    Fault {
        what: "an end without a loop does not silence the voice",
        from: "if (~m_data[1]) begin\n                                w_est <= E_RELEASE;\n                                w_env <= 11'h000;",
        to: "if (~m_data[1]) begin\n                                w_est <= E_RELEASE;",
        caught_by: BRR,
    },
    Fault {
        what: "after an end block comes the next block, not the loop address",
        from: "if (w_hdr[0]) begin\n                                dstart <= 1'b0;",
        to: "if (1'b0) begin\n                                dstart <= 1'b0;",
        caught_by: BRR,
    },
    Fault {
        what: "attack turns to decay only when the envelope itself is at the top",
        from: "else if (w_est == E_ATTACK && e_over)",
        to: "else if (w_est == E_ATTACK && e_next == 11'h7FF)",
        caught_by: ENVELOPES,
    },
    Fault {
        what: "decay turns to sustain at or below the level, not on the level's three bits",
        from: "if (w_est == E_DECAY && e_next[10:8] == e_level)",
        to: "if (w_est == E_DECAY && e_next[10:8] <= e_level)",
        caught_by: ENVELOPES,
    },
    Fault {
        what: "the exponential step is one less",
        from: "wire [3:0]  exp_dec = (w_env == 11'd0) ? 4'd0 : ({1'b0, env_m1[10:8]} + 4'd1);",
        to: "wire [3:0]  exp_dec = (w_env == 11'd0) ? 4'd0 : ({1'b0, env_m1[10:8]});",
        caught_by: ENVELOPES,
    },
    Fault {
        what: "bent increase bends by the envelope, not by the value computed the sample before",
        from: "default: e_new = env_s + ((w_hid < 12'h600) ? 13'sd32 : 13'sd8);",
        to: "default: e_new = env_s + ((w_env < 11'h600) ? 13'sd32 : 13'sd8);",
        caught_by: ENVELOPES,
    },
    Fault {
        what: "the rates that are five times a power of two step a sample late",
        from: ": (q_kind == 2'd2) ? (cnt3 == 2'd1) : (cnt5 == 3'd4);",
        to: ": (q_kind == 2'd2) ? (cnt3 == 2'd1) : (cnt5 == 3'd3);",
        caught_by: ENVELOPES,
    },
    Fault {
        what: "the third addition of the interpolation saturates instead of wrapping",
        from: "else acc <= g_sum[15:0];",
        to: "else acc <= g_sat;",
        caught_by: INTERPOLATION,
    },
    Fault {
        what: "the interpolation's first two table entries are swapped",
        from: "2'd0: g_addr = {1'b0, ~gi};   // 255 - i",
        to: "2'd0: g_addr = {1'b1, ~gi};   // 255 - i",
        caught_by: INTERPOLATION,
    },
    Fault {
        what: "the mix wraps instead of saturating",
        from: "main_r <= mix_sat;",
        to: "main_r <= mix_sum[15:0];",
        caught_by: MIXING,
    },
    Fault {
        what: "key on is looked at on every sample",
        from: "if (~poll) begin\n                            kon_now  <= kon_pend;",
        to: "if (1'b1) begin\n                            kon_now  <= kon_pend;",
        caught_by: MIXING,
    },
    Fault {
        what: "the silence after a key on is four samples",
        from: "w_kd    <= 3'd5;",
        to: "w_kd    <= 3'd4;",
        caught_by: MIXING,
    },
    Fault {
        what: "a key off at the same poll beats the key on",
        from: "w_est   <= E_ATTACK;",
        to: "w_est   <= koff_now[v] ? E_RELEASE : E_ATTACK;",
        caught_by: MIXING,
    },
    Fault {
        what: "a key off holds between polls",
        from: "kon_now  <= 8'h00;\n                            koff_now <= 8'h00;",
        to: "kon_now  <= 8'h00;",
        caught_by: MIXING,
    },
    Fault {
        what: "the sample a key on is seen in is silent",
        from: "st      <= S_MS;\n                        end else if (~playing) begin",
        to: "st      <= S_SAVE;\n                        end else if (~playing) begin",
        caught_by: MIXING,
    },
    Fault {
        what: "the noise generator taps bits 0 and 2",
        from: "lfsr <= {lfsr[0] ^ lfsr[1], lfsr[14:1]};",
        to: "lfsr <= {lfsr[0] ^ lfsr[2], lfsr[14:1]};",
        caught_by: NOISE,
    },
    Fault {
        what: "a position past seven samples is not limited",
        from: "wire [14:0] pos_lim = (pos_raw > 16'h7FFF) ? 15'h7FFF : pos_raw[14:0];",
        to: "wire [14:0] pos_lim = pos_raw[14:0];",
        caught_by: NOISE,
    },
    Fault {
        what: "pitch modulation takes the voice before's output unshifted",
        from: "wire signed [14:0] pm_sh = prev_out >>> 4;",
        to: "wire signed [14:0] pm_sh = prev_out >>> 3;",
        caught_by: NOISE,
    },
    Fault {
        what: "a noise voice's position is modulated too",
        from: "st    <= (pmon[v] && !non[v] && v != 3'd0) ? S_PM : S_PF;",
        to: "st    <= (pmon[v] && v != 3'd0) ? S_PM : S_PF;",
        caught_by: NOISE,
    },
    Fault {
        what: "the echo filter's output keeps its low bit",
        from: "else firo_l <= {f_sat[15:1], 1'b0};",
        to: "else firo_l <= f_sat;",
        caught_by: ECHO,
    },
    Fault {
        what: "the echo filter saturates at every tap",
        from: "acc <= f_acc[15:0];",
        to: "acc <= f_sat;",
        caught_by: ECHO,
    },
    Fault {
        what: "the echo filter's history is read newest first",
        from: "wire [2:0]  fir_ra = fptr + 3'd1 + fk;",
        to: "wire [2:0]  fir_ra = fptr - fk;",
        caught_by: ECHO,
    },
    Fault {
        what: "a new ESA is used in the sample it is written",
        from: "wire [15:0] e_addr = {esa_l, 8'h00} + {1'b0, e_idx, 2'b00};",
        to: "wire [15:0] e_addr = {esa, 8'h00} + {1'b0, e_idx, 2'b00};",
        caught_by: ECHO,
    },
    Fault {
        what: "a new EDL is taken at once and not at the ring's start",
        from: "wire [12:0] e_len  = (e_idx == 13'd0) ? {edl, 9'd0} : e_max;",
        to: "wire [12:0] e_len  = {edl, 9'd0};",
        caught_by: ECHO,
    },
    Fault {
        what: "the echo buffer is written with FLG bit 5 set",
        from: "mem_wdata = wback[15:8];\n                mem_wr    = go & ~flg[5];",
        to: "mem_wdata = wback[15:8];\n                mem_wr    = go;",
        caught_by: ECHO,
    },
    Fault {
        what: "every voice goes into the echo, EON or not",
        from: "if (eon[v]) echo_l <= emx_sat;",
        to: "echo_l <= emx_sat;",
        caught_by: ECHO,
    },
    Fault {
        what: "the feedback is taken from the echo volume's product",
        from: "mul_b <= {{5{efb[7]}}, efb};",
        to: "mul_b <= mul_b;",
        caught_by: ECHO,
    },
    Fault {
        what: "the master volume's product saturates instead of wrapping",
        from: "mainv <= vol_w;",
        to: "mainv <= (prod > 30'sd4194175) ? 16'sh7FFF : vol_w;",
        caught_by: MIXING,
    },
];

/// Each fault, put in alone, makes some scenario of its group differ.
/// The faults are independent, so they are run a few at a time.
#[test]
fn each_deliberate_fault_is_caught() {
    if read(RTL).is_none() {
        return;
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let missed = std::sync::Mutex::new(Vec::new());
    let workers = jobs::limit();
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(fault) = FAULTS.get(i) else { break };
                    let design = design_with(false, |path, text| {
                        if path != RTL {
                            return text.to_owned();
                        }
                        assert_eq!(
                            text.matches(fault.from).count(),
                            1,
                            "the line this fault replaces is no longer in the RTL: `{}`",
                            fault.from
                        );
                        text.replace(fault.from, fault.to)
                    })
                    .expect("the sources are here");
                    if first_difference(&design, fault.caught_by).is_none() {
                        missed.lock().expect("no worker panicked").push(fault.what);
                    }
                }
            });
        }
    });
    let missed = missed.into_inner().expect("no worker panicked");
    assert!(
        missed.is_empty(),
        "with each of these faults every scenario of its group still matches: {missed:#?}"
    );
}

// ---------------------------------------------------------------------------
// Save-state round-trip
// ---------------------------------------------------------------------------

/// Drive the block into a rich mid-flight state, save it at a sample
/// boundary, free-run and trace the state each clock, restore the save,
/// free-run the same samples, and assert the two traces are identical.
///
/// The design is elaborated with `SS_ENABLE = 1` so the save-state ports
/// of the three memories are built; at the default they are compile-time
/// dead and the memories infer as RAM, which the functional tests above
/// rely on.
///
/// The continuation runs free — no register writes — so the rate counter,
/// the noise LFSR, every voice's envelope and BRR decode, and the echo
/// filter all keep evolving; one wrong bit in the saved or restored state
/// diverges within a sample. Because `ss_o` (the scalars) is compared in
/// full every clock, a bit dropped from the scalar restore shows up even
/// where the continuation never reads it: that bit stays at its
/// pre-restore value in the replay while the save had another, so the two
/// traces differ at once. The three memories are not on that vector — each
/// has its own addressed save port — so they are saved and restored
/// through them: the register file byte by byte (`ss_reg_*`), the voice
/// state and echo history entry by entry (`ss_vst_*`, `ss_fir_*`), and the
/// sound RAM behind `mem_*` the way the parent would. A memory's saved
/// contents feed back into the scalars as the continuation reads them (a
/// voice loads `vst` into `w_*`, the echo reads `fir`), so a wrong restore
/// of any of them diverges the replay too, and each memory's readback is
/// also compared directly after the restore.
///
/// What it would NOT catch: a flip-flop left out of the save altogether
/// (it is in neither trace) — the inventory was built from the reset list
/// and the three memory always blocks to be exhaustive for exactly that
/// reason — and anything the continuation does not exercise that also is
/// not saved. Two one-clock pipeline registers, the Gaussian ROM output
/// and the register-file read latch `regs_q`, are deliberately not saved;
/// both are dead between samples, which is why the save is taken only
/// while idle.
///
/// Verified sharp: temporarily dropping `lfsr` from the scalar restore,
/// one `vst`/`fir` entry from its stream, the register-file stream, and
/// the RAM restore each made this test fail; all reverted.
#[test]
fn a_saved_state_restores_and_the_block_retraces_itself() {
    let Some(design) = design_savestate() else {
        return;
    };
    let all = scenarios();
    // An echo scenario: it fills the voice state, the echo history ring
    // and the echo buffer in RAM, so the save must carry all three.
    let sc = all
        .iter()
        .find(|s| s.name.contains("one-entry"))
        .expect("the one-entry echo scenario");

    // Run enough of it, applying the scheduled writes, to leave reset far
    // behind: a voice playing, the echo running, the counters partway.
    let setup = 160.min(sc.samples.len());
    let mut dsp = Dsp::new(&design, &sc.memory);
    let mut next_write = 0;
    for n in 0..setup {
        while next_write < sc.writes.len() && sc.writes[next_write].0 == n {
            let (_, reg, value) = sc.writes[next_write];
            dsp.write(reg, value);
            next_write += 1;
        }
        dsp.sample(|_| {});
    }

    // The block is idle between samples here: save the scalar vector, the
    // three memories (register file, voice state, echo history) through
    // their addressed ports, and the RAM.
    let snapshot = dsp.state();
    let regs_snapshot = dsp.regs_snapshot();
    let vst_snapshot = dsp.vst_snapshot();
    let fir_snapshot = dsp.fir_snapshot();
    let ram_snapshot = dsp.ram.clone();

    // Not vacuous: the setup must have moved the block off reset.
    let reset_state = Dsp::new(&design, &sc.memory).state();
    assert_ne!(
        snapshot, reset_state,
        "setup left the block at reset; the round-trip would be vacuous"
    );

    // Free-run from the save, tracing every clock's state.
    const TRACE_SAMPLES: usize = 48;
    let mut ground = Vec::new();
    for _ in 0..TRACE_SAMPLES {
        dsp.sample_tracing(&mut ground);
    }

    // Restore and replay the same samples.
    dsp.restore(
        &snapshot,
        &regs_snapshot,
        &vst_snapshot,
        &fir_snapshot,
        &ram_snapshot,
    );
    assert_eq!(
        dsp.state(),
        snapshot,
        "restore did not reproduce the saved state"
    );
    assert_eq!(
        dsp.regs_snapshot(),
        regs_snapshot,
        "restore did not reproduce the register file"
    );
    assert_eq!(
        dsp.vst_snapshot(),
        vst_snapshot,
        "restore did not reproduce the voice state"
    );
    assert_eq!(
        dsp.fir_snapshot(),
        fir_snapshot,
        "restore did not reproduce the echo history"
    );
    let mut replay = Vec::new();
    for _ in 0..TRACE_SAMPLES {
        dsp.sample_tracing(&mut replay);
    }

    assert_eq!(
        ground.len(),
        replay.len(),
        "the two runs took different clocks"
    );
    assert_eq!(
        ground, replay,
        "the restored block did not retrace its state"
    );
}
