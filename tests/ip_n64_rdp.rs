//! `ip/video/n64_rdp`, the Nintendo 64's rasteriser, in simulation: as
//! far as it is built, which is flat, shaded and textured primitives in
//! 1-cycle and 2-cycle mode with image read, the blender, the Z-buffer
//! and dither, TMEM with its three loads, and copy mode.
//!
//! The RTL is held to the executor's RDP (`tests/n64/rdp.rs`), which is
//! the specification. What stands behind *that* is said in
//! `docs/n64.md` section 10: a console's framebuffers for the edge
//! walker, coverage, the combiner and the pixel as written
//! (`tests/n64_rdp_snapper.rs`), n64-systemtest for the registers, and
//! for fill mode only a reading. The chain here is the executor to
//! `testdata/ip/n64_rdp_corpus.txt` by writing it, and that file to the
//! RTL.
//!
//! | Test | What it proves |
//! |------|----------------|
//! | `the_committed_corpus_is_what_the_executor_writes` | the corpus is byte for byte what the executor generates now |
//! | `the_rdp_runs_the_corpus_as_the_executor_does` | every case: each register read, the interrupt, and every word of the window round the image with its ninth bits; nothing written outside it; and that lines are written in bursts |
//! | `the_rdp_runs_lists_the_executor_generates_now` | more cases from another seed |
//! | `a_broken_rdp_does_not_pass` | deliberate faults in the RTL are each caught by the committed corpus |
//! | `the_flag_is_cleared_by_mi_and_the_rsp_reaches_the_registers` | `dp_clear` lowers the interrupt; both register ports asking at once are both answered |
//! | `sync_full_waits_for_the_last_depth_write` | the pipe stays busy and IRQ stays low until memory accepts the last colour and depth beats, with either texture path |
//! | `xbus_lists_run_from_dmem_and_wrap` | stalled DMEM fetches, unwrapped CURRENT, the executor's framebuffer, SYNC_FULL and status 0x81 |
//! | `xbus_can_be_cleared_between_lists` | a two-clock DMEM read, then a return to RDRAM at the next END |
//! | `xbus_stalled_fetch_survives_restore_and_list_replacement` | a pending read is held until answered, even if its result must be discarded |
//! | `the_mapped_netlist_runs_the_corpus` | with the `fpga` feature, the corpus on the netlist the flow maps the RTL to, when `RETICLE_RDP_NETLIST` names one; skipped, and says so, otherwise |
//! | `clocks_a_pixel` (ignored) | nothing: it prints what a pixel costs in clocks |
//!
//! What none of this catches: anything the executor has wrong — of
//! shade, a console's pictures hold an edge on the left leaning in and
//! no anti-aliasing, and the rest is the model's reading and the RTL's
//! alike, and of TMEM, the loads, copy mode, a texture and the blender
//! nearly nothing is a console's; anything outside what is built, which
//! the corpus does not contain — level of detail, TEX1 on a line's last
//! pixel, copy mode to an 8-bit image, noise, alpha dither,
//! SHADE on a primitive that carries none; and the real `n64_rdram` and
//! `n64_rsp`, whose ports are modelled here.

#![cfg(all(feature = "verilog", feature = "sim"))]
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::cast_lossless
)]

mod n64;

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::OnceLock;

use n64::rdp_corpus::{self, Case};
use reticle::diag::Diagnostics;
use reticle::ir::Design;
use reticle::logic::Logic;
use reticle::sim::compiled::{CompileOptions, CompiledSim};
use reticle::sim::{NetHandle, SimOptions, Simulator};
use reticle::source::SourceMap;
use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// The committed corpus: this many generated cases of each kind, from
/// this seed, of about this many commands.
const CORPUS: (u32, u64, u64) = (4, 1, 40);

const CORPUS_FILE: &str = "testdata/ip/n64_rdp_corpus.txt";

#[test]
fn the_committed_corpus_is_what_the_executor_writes() {
    let fresh = rdp_corpus::render(&rdp_corpus::cases(CORPUS.0, CORPUS.1, CORPUS.2));
    let path = root().join(CORPUS_FILE);
    if std::env::var_os("UPDATE_EXPECT").is_some() {
        fs::write(&path, &fresh).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        return;
    }
    let have = fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        .replace("\r\n", "\n");
    assert!(
        have == fresh,
        "{CORPUS_FILE} is not what the executor writes now; \
         UPDATE_EXPECT=1 cargo test --test ip_n64_rdp the_committed_corpus rewrites it"
    );
    assert_eq!(
        rdp_corpus::parse(&have),
        rdp_corpus::cases(CORPUS.0, CORPUS.1, CORPUS.2)
    );
}

fn committed_cases() -> &'static [Case] {
    static CASES: OnceLock<Vec<Case>> = OnceLock::new();
    CASES.get_or_init(|| {
        let text = fs::read_to_string(root().join(CORPUS_FILE)).expect("the corpus");
        rdp_corpus::parse(&text)
    })
}

// ---------------------------------------------------------------------------
// The RTL
// ---------------------------------------------------------------------------

fn sources() -> Vec<(String, String)> {
    let dir = root().join("ip/video/n64_rdp");
    let manifest = fs::read_to_string(dir.join("reticle.ip")).expect("the manifest");
    manifest
        .lines()
        .filter_map(|l| l.strip_prefix("source "))
        .map(|rel| {
            let path = dir.join(rel.trim());
            let text = fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
                .replace("\r\n", "\n");
            (format!("ip/video/n64_rdp/{}", rel.trim()), text)
        })
        .collect()
}

fn design_from(sources: &[(String, String)]) -> Design {
    // Every test elaborates the RTL with the save-state ports built
    // (`SS_ENABLE` 1). In simulation it costs nothing — the compiled sim
    // does not model RAM inference — and the functional tests simply leave
    // `ss_we` and the memory save-port write enables low, so the core
    // behaves exactly as with the ports absent.
    // `a_saved_state_restores_and_the_rdp_retraces_itself` is the one test
    // that drives them.
    design_with_top(sources, "n64_rdp", &[("SS_ENABLE", "1")])
}

fn design_with_top(sources: &[(String, String)], top: &str, params: &[(&str, &str)]) -> Design {
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let mut files = Vec::new();
    for (path, text) in sources {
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
    let refs: Vec<_> = files.iter().collect();
    let mut options = ElabOptions::new(Dialect::Verilog2005).with_top(top);
    for (name, value) in params {
        options = options.with_param(*name, *value);
    }
    let design = elaborate(&refs, &options, &mut diags);
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    design.expect("a design")
}

fn rdp_design() -> &'static Design {
    static DESIGN: OnceLock<Design> = OnceLock::new();
    DESIGN.get_or_init(|| design_from(&sources()))
}

#[derive(Clone, Copy)]
enum RamState {
    Idle,
    Granted,
    Write {
        addr: u32,
        left: u32,
        nine: bool,
    },
    Read {
        addr: u32,
        left: u32,
        wait: u32,
        nine: bool,
    },
}

/// The RDP in simulation with RDRAM behind its port as `n64_rdram`
/// builds it (`docs/n64.md` 3.3): `cmd_ready` rises for one cycle after
/// the port has been seen asking; a write's beats are taken as they are
/// offered; a read's come a few cycles on, with no ready. A word is
/// eighteen bits here: the ninth bits are kept.
/// The RTL runs compiled, a step a clock. The netlist the flow maps it
/// to does not qualify for that — its carry chains read as loops — and
/// runs on the event simulator, the clock raised and lowered by hand.
enum Engine<'d> {
    Compiled(Box<CompiledSim<'d>>),
    Event(Box<Simulator<'d>>),
}

impl Engine<'_> {
    fn top_name(&self) -> &str {
        match self {
            Engine::Compiled(s) => s.top_name(),
            Engine::Event(s) => s.top_name(),
        }
    }
    fn net(&self, path: &str) -> Option<NetHandle> {
        match self {
            Engine::Compiled(s) => s.net(path),
            Engine::Event(s) => s.net(path),
        }
    }
    fn set(&mut self, net: NetHandle, value: Logic) {
        match self {
            Engine::Compiled(s) => s.set(net, value),
            Engine::Event(s) => s.set(net, value),
        }
    }
    fn get(&mut self, net: NetHandle) -> Logic {
        match self {
            Engine::Compiled(s) => s.get(net),
            Engine::Event(s) => s.get(net),
        }
    }
    fn step(&mut self) {
        match self {
            Engine::Compiled(s) => {
                s.step();
            }
            Engine::Event(s) => {
                let clk = s.net(&format!("{}.clk", s.top_name())).expect("a clock");
                // A clock of 16 ns, in the primitive models' picoseconds.
                s.run_for(8000);
                s.set(clk, Logic::from_u64(1, 1));
                s.run_for(8000);
                s.set(clk, Logic::from_u64(0, 1));
            }
        }
    }
}

struct Rdp<'d> {
    sim: Engine<'d>,
    /// Eighteen-bit words by their address.
    mem: HashMap<u32, u32>,
    state: RamState,
    clocks: u64,
    /// How many write bursts there were of each length.
    bursts: [u32; 17],
}

impl<'d> Rdp<'d> {
    fn new(design: &'d Design) -> Rdp<'d> {
        Rdp::with_engine(design, false)
    }

    fn with_engine(design: &'d Design, event: bool) -> Rdp<'d> {
        if event {
            let mut sim =
                Simulator::new(design, SimOptions::default()).unwrap_or_else(|problems| {
                    let why: Vec<&str> = problems
                        .iter()
                        .map(|d| d.message.as_str())
                        .take(8)
                        .collect();
                    panic!("the netlist does not simulate:\n  {}", why.join("\n  "))
                });
            let clk = sim
                .net(&format!("{}.clk", sim.top_name()))
                .expect("a clock");
            sim.set(clk, Logic::from_u64(0, 1));
            // The models hold every register for the 100 ns after
            // configuration that the part's global reset lasts.
            sim.run_for(200_000);
            return Rdp::reset(Engine::Event(Box::new(sim)));
        }
        let options = CompileOptions {
            zero_init: true,
            ..CompileOptions::default()
        };
        let sim = CompiledSim::new(design, options).unwrap_or_else(|problems| {
            let why: Vec<String> = problems.iter().map(ToString::to_string).collect();
            panic!(
                "the RDP does not qualify for compiled simulation:\n  {}",
                why.join("\n  ")
            )
        });
        Rdp::reset(Engine::Compiled(Box::new(sim)))
    }

    fn reset(sim: Engine<'d>) -> Rdp<'d> {
        let mut rdp = Rdp {
            sim,
            mem: HashMap::new(),
            state: RamState::Idle,
            clocks: 0,
            bursts: [0; 17],
        };
        for (name, width) in [
            ("reg_req", 1),
            ("reg_we", 1),
            ("reg_addr", 18),
            ("reg_wdata", 32),
            ("dp_clear", 1),
            ("dp_req", 1),
            ("dp_we", 1),
            ("dp_addr", 3),
            ("dp_wdata", 32),
            ("xbus_ready", 1),
            ("xbus_data", 64),
            ("cmd_ready", 1),
            ("wr_ready", 1),
            ("rd_valid", 1),
            ("rd_data", 18),
            ("rd_last", 1),
            ("rst_n", 1),
        ] {
            rdp.set(name, 0, width);
        }
        rdp.sim.step();
        rdp.sim.step();
        rdp.set("rst_n", 1, 1);
        rdp
    }

    fn net(&self, name: &str) -> NetHandle {
        let path = format!("{}.{name}", self.sim.top_name());
        self.sim
            .net(&path)
            .unwrap_or_else(|| panic!("no net `{path}` in the simulation"))
    }

    fn set(&mut self, name: &str, value: u64, width: u32) {
        let net = self.net(name);
        self.sim.set(net, Logic::from_u64(value, width));
    }

    fn get(&mut self, name: &str) -> u64 {
        let net = self.net(name);
        let value = self.sim.get(net);
        value
            .to_u64()
            .unwrap_or_else(|| panic!("{name} holds x: {value}"))
    }

    /// RDRAM's side of one cycle, then the clock edge.
    fn clock(&mut self) {
        let mut drive = (false, false, None::<(u32, bool)>);
        let next = match self.state {
            RamState::Idle => {
                if self.get("cmd_valid") == 1 {
                    RamState::Granted
                } else {
                    RamState::Idle
                }
            }
            RamState::Granted => {
                assert_eq!(self.get("cmd_valid"), 1, "the command was withdrawn");
                drive.0 = true;
                let addr = self.get("cmd_addr") as u32;
                let left = self.get("cmd_len") as u32 + 1;
                assert!(
                    (addr & 0x1FF) + left <= 0x200,
                    "a burst from {addr:x} of {left} words crosses a row"
                );
                if self.get("cmd_we") == 1 {
                    let nine = self.get("cmd_nine") != 0;
                    self.bursts[left as usize] += 1;
                    RamState::Write { addr, left, nine }
                } else {
                    RamState::Read {
                        addr,
                        left,
                        wait: 2,
                        nine: self.get("cmd_nine") != 0,
                    }
                }
            }
            RamState::Write { addr, left, nine } => {
                drive.1 = true;
                if self.get("wr_valid") == 1 {
                    let data = self.get("wr_data") as u32;
                    let be = self.get("wr_be");
                    let mut word = self.mem.get(&addr).copied().unwrap_or(0);
                    let hidden = word & 0x3_0000;
                    // A byte and its ninth bit go together unless the
                    // command explicitly leaves the hidden bits alone.
                    if be & 2 != 0 {
                        word = (word & 0x1_00FF) | (data & 0x2_FF00);
                    }
                    if be & 1 != 0 {
                        word = (word & 0x2_FF00) | (data & 0x1_00FF);
                    }
                    if !nine {
                        word = (word & 0xffff) | hidden;
                    }
                    if be != 0 {
                        self.mem.insert(addr, word);
                    }
                    if left == 1 {
                        RamState::Idle
                    } else {
                        RamState::Write {
                            addr: addr + 1,
                            left: left - 1,
                            nine,
                        }
                    }
                } else {
                    RamState::Write { addr, left, nine }
                }
            }
            RamState::Read {
                addr,
                left,
                wait,
                nine,
            } => {
                if wait > 0 {
                    RamState::Read {
                        addr,
                        left,
                        wait: wait - 1,
                        nine,
                    }
                } else {
                    let word = self.mem.get(&addr).copied().unwrap_or(0);
                    drive.2 = Some((if nine { word } else { word & 0xffff }, left == 1));
                    if left == 1 {
                        RamState::Idle
                    } else {
                        RamState::Read {
                            addr: addr + 1,
                            left: left - 1,
                            wait: 0,
                            nine,
                        }
                    }
                }
            }
        };
        self.state = next;
        self.beats(drive.0, drive.1, drive.2);
    }

    fn beats(&mut self, grant: bool, take: bool, read: Option<(u32, bool)>) {
        self.set("cmd_ready", u64::from(grant), 1);
        self.set("wr_ready", u64::from(take), 1);
        self.set("rd_valid", u64::from(read.is_some()), 1);
        let (word, last) = read.unwrap_or((0, false));
        self.set("rd_data", u64::from(word), 18);
        self.set("rd_last", u64::from(last), 1);
        self.sim.step();
        self.clocks += 1;
    }

    /// One access through a register port — the processor's, or the
    /// RSP's — the request held until it is answered.
    fn port(&mut self, rsp: bool, reg: u32, write: Option<u32>) -> u32 {
        let (req, we, addr, wdata, ready, rdata) = if rsp {
            (
                "dp_req", "dp_we", "dp_addr", "dp_wdata", "dp_ready", "dp_rdata",
            )
        } else {
            (
                "reg_req",
                "reg_we",
                "reg_addr",
                "reg_wdata",
                "reg_ready",
                "reg_rdata",
            )
        };
        self.set(req, 1, 1);
        self.set(we, u64::from(write.is_some()), 1);
        // The processor's port repeats every eight registers.
        let index = if rsp {
            u64::from(reg)
        } else {
            u64::from(reg) | 0x1_2340
        };
        self.set(addr, index, if rsp { 3 } else { 18 });
        self.set(wdata, u64::from(write.unwrap_or(0)), 32);
        for _ in 0..100 {
            if self.get(ready) == 1 {
                let data = self.get(rdata) as u32;
                self.clock();
                self.set(req, 0, 1);
                return data;
            }
            self.clock();
        }
        panic!("the register port did not answer register {reg} in 100 clocks");
    }

    /// Clocks until the RDP has nothing to do. `false` if it never stops.
    fn settle(&mut self, limit: u64) -> bool {
        let from = self.clocks;
        self.clock();
        while self.get("busy") == 1 {
            if self.clocks - from > limit {
                return false;
            }
            self.clock();
        }
        true
    }
}

/// Runs a case on the RTL as `rdp_corpus::run_on_executor` runs it on the
/// executor, and says in words how what it did differs.
fn differences(design: &Design, case: &Case) -> (Vec<String>, [u32; 17]) {
    let (wrong, bursts, _) = differences_on(Rdp::new(design), case, 2_000_000);
    (wrong, bursts)
}

/// The same on a simulation already made, each access given `limit`
/// clocks to come to rest; and how many clocks the case took.
fn differences_on(mut r: Rdp, case: &Case, limit: u64) -> (Vec<String>, [u32; 17], u64) {
    for (i, w) in case.list.iter().enumerate() {
        for half in 0..4u32 {
            let word = (w >> (48 - 16 * half)) as u32 & 0xFFFF;
            r.mem
                .insert(rdp_corpus::LIST / 2 + 4 * i as u32 + half, word);
        }
    }
    let list_words = rdp_corpus::LIST / 2..rdp_corpus::LIST / 2 + 4 * case.list.len() as u32;
    // What a case has to load textures from, which must be left as it is.
    let mut texture = HashMap::new();
    if let Some(seed) = case.texture {
        for (i, pair) in rdp_corpus::texture_bytes(seed).chunks(2).enumerate() {
            let word = u32::from(pair[0]) << 8 | u32::from(pair[1]);
            texture.insert(rdp_corpus::TEXTURE / 2 + i as u32, word);
        }
        r.mem.extend(&texture);
    }
    let mut wrong = Vec::new();
    for (n, a) in case.accesses.iter().enumerate() {
        // The two ports turn about.
        let got = r.port(n % 3 == 2, a.reg, a.write.then_some(a.value));
        if !a.write && got != a.value {
            wrong.push(format!(
                "access {n}: register {} reads {got:x}, the executor's {:x}",
                a.reg, a.value
            ));
        }
        if !r.settle(limit) {
            wrong.push(format!("access {n}: the RDP never came to rest"));
            break;
        }
    }
    if (r.get("irq") == 1) != case.irq {
        wrong.push(format!("the interrupt is {}", r.get("irq")));
    }
    let (from, to) = rdp_corpus::WINDOW;
    let mut bad = 0;
    for w in from..to {
        let got = r.mem.get(&w).copied().unwrap_or(0);
        let want = case.out.get(&w).copied().unwrap_or(0);
        if got != want {
            bad += 1;
            if bad <= 4 {
                wrong.push(format!(
                    "word {w:x} is {got:05x}, the executor's {want:05x}"
                ));
            }
        }
    }
    if bad > 4 {
        wrong.push(format!("and {} more words", bad - 4));
    }
    for (&w, &word) in &r.mem {
        if !(from..to).contains(&w) && !list_words.contains(&w) && texture.get(&w) != Some(&word) {
            wrong.push(format!("word {w:x} was written, outside the window"));
        }
    }
    (wrong, r.bursts, r.clocks)
}

fn run_all(design: &Design, cases: &[Case]) -> [u32; 17] {
    let mut bursts = [0; 17];
    for case in cases {
        let (wrong, b) = differences(design, case);
        assert!(wrong.is_empty(), "{}:\n  {}", case.name, wrong.join("\n  "));
        for (total, n) in bursts.iter_mut().zip(b) {
            *total += n;
        }
    }
    bursts
}

fn parallel_rdp() -> &'static Design {
    static DESIGN: OnceLock<Design> = OnceLock::new();
    DESIGN.get_or_init(|| design_with_top(&sources(), "n64_rdp", &[("PARALLEL_TAPS", "1")]))
}

/// The four read ports use the same images, including paletted,
/// mirrored and two-cycle cases. Swapping the fractions must be visible.
#[test]
fn parallel_taps_draw_the_same_images() {
    run_all(parallel_rdp(), committed_cases());
    let mut broken = sources();
    let mut changed = false;
    for (_, rtl) in &mut broken {
        if rtl.contains("px <= x * wt_s;") {
            *rtl = rtl
                .replace("px <= x * wt_s;", "px <= x * wt_g;")
                .replace("py <= y * wt_g;", "py <= y * wt_s;");
            changed = true;
        }
    }
    assert!(changed);
    let bad = design_with_top(&broken, "n64_rdp", &[("PARALLEL_TAPS", "1")]);
    assert!(
        committed_cases()
            .iter()
            .any(|case| !differences(&bad, case).0.is_empty())
    );
}

#[test]
fn the_rdp_runs_the_corpus_as_the_executor_does() {
    let cases = committed_cases();
    assert_eq!(cases.len(), 19 + 18 * CORPUS.0 as usize);
    let written: usize = cases.iter().map(|c| c.out.len()).sum();
    assert!(written > 5000, "the corpus draws: {written} words");
    let bursts = run_all(rdp_design(), cases);
    let words: u32 = (1..17).map(|n| n as u32 * bursts[n]).sum();
    let count: u32 = bursts.iter().sum();
    println!(
        "{count} write bursts of {words} words: {:.1} words a burst, {} of sixteen",
        f64::from(words) / f64::from(count),
        bursts[16]
    );
    // A line is one burst unless it is longer than sixteen words or
    // crosses a row: far fewer bursts than words.
    assert!(bursts[16] > 100 && words > 4 * count);
}

#[test]
fn the_rdp_runs_lists_the_executor_generates_now() {
    let cases = rdp_corpus::cases(2, 77, 40);
    run_all(rdp_design(), &cases[8..]);
}

/// A harness that cannot fail proves nothing, so the RTL is broken on
/// purpose, one rule at a time, and the committed corpus has to notice
/// each.
#[test]
fn a_broken_rdp_does_not_pass() {
    let faults = [
        (
            "a texture rectangle is one word",
            "else if (op == 6'h24 || op == 6'h25)\n                need = 5'd2;",
            "else if (op == 6'h24 && op == 6'h25)\n                need = 5'd2;",
        ),
        (
            "a triangle's depth words are not counted",
            "need = 5'd4 + {op[2], 3'd0} + {op[1], 3'd0} + {op[0], 1'b0};",
            "need = 5'd4 + {op[2], 3'd0} + {op[1], 3'd0};",
        ),
        (
            "a second START replaces the first",
            "if (!start_pend) begin",
            "if (1'b1) begin",
        ),
        (
            "an empty transfer does not raise PIPE_BUSY",
            "if (!freeze && !flush)\n                            pipe_busy <= 1'b1;",
            "if (!freeze && !flush && r_cur != r_end)\n                            pipe_busy <= 1'b1;",
        ),
        (
            "FREEZE does not stop the fetch",
            "wire want = !freeze && (flush",
            "wire want = (flush",
        ),
        (
            "SYNC_FULL does not interrupt",
            "pipe_busy <= 1'b0;\n                                irq       <= 1'b1;",
            "pipe_busy <= 1'b0;",
        ),
        (
            "the right edge is included",
            "sp_v[0] && sp_l0 <= p_a0 && p_a0 < sp_r0};",
            "sp_v[0] && sp_l0 <= p_a0 && p_a0 <= sp_r0};",
        ),
        (
            "without anti-aliasing any coverage draws",
            "wire        put  = om_aa ? cvg != 4'd0 : h1[0];",
            "wire        put  = cvg != 4'd0;",
        ),
        (
            "the sticky bit is dropped",
            "wire [14:0] l8     = {x_l[27:14], |x_l[13:1]};",
            "wire [14:0] l8     = {x_l[27:14], 1'b0};",
        ),
        (
            "the minor edge never becomes XL",
            "wire        at_ym    = k == e_ym;",
            "wire        at_ym    = 1'b0;",
        ),
        (
            "the walk starts at YH, not the top of its line",
            "k        <= {e_yh[13:2], 2'b00};",
            "k        <= e_yh;",
        ),
        (
            "the slope keeps its low bit",
            "dq_major <= {e_dxh[29:3], 1'b0};",
            "dq_major <= e_dxh[29:2];",
        ),
        (
            "crossed edges still draw",
            "wire        v_now  = !lt14(k, y_first) && lt14(k, y_end) && !crossed;",
            "wire        v_now  = !lt14(k, y_first) && lt14(k, y_end);",
        ),
        (
            "a line wholly left of the scissor is kept",
            "wire        line_ok  = (k[1:0] == 2'd3) && (v_now || v_prev != 3'd0) && !und_n && !ovr_n && field_ok;",
            "wire        line_ok  = (k[1:0] == 2'd3) && (v_now || v_prev != 3'd0) && !ovr_n && field_ok;",
        ),
        (
            "the scissor's field bit is ignored",
            "wire        field_ok = !sc_field || (k[2] == sc_odd);",
            "wire        field_ok = 1'b1;",
        ),
        (
            "a fill rectangle's last line is left out",
            "e_yl  <= {2'd0, c[43:34], om_cyc[1] ? 2'b11 : c[33:32]};",
            "e_yl  <= {2'd0, c[43:32]};",
        ),
        (
            "the fill colour's bytes are taken by the word, not the row",
            "wire [1:0]  d0    = {wa[0], 1'b0} - rb;",
            "wire [1:0]  d0    = {wa[0], 1'b0};",
        ),
        (
            "a line's first byte is written when it is not the line's",
            "wire [1:0]  f_be  = {!(j == 12'd0 && s_odd), !(nleft == 12'd1 && e_even)};",
            "wire [1:0]  f_be  = {1'b1, !(nleft == 12'd1 && e_even)};",
        ),
        (
            "the combiner does not round",
            "$signed({dd, 8'd128});",
            "$signed({dd, 8'd0});",
        ),
        (
            "the combiner saturates where it should wrap to zero",
            "clamp9 = !nine[8] ? nine[7:0] : !nine[7] ? 8'hFF : 8'h00;",
            "clamp9 = !nine[8] ? nine[7:0] : 8'hFF;",
        ),
        (
            "K4 is not sign extended",
            "wire [9:0] k4_s = {k4[8], k4};",
            "wire [9:0] k4_s = {1'b0, k4};",
        ),
        (
            "alpha compare is ignored",
            "wire        draws    = !(om_ac && !om_ad && !two && al5 < blend[7:0]);",
            "wire        draws    = 1'b1;",
        ),
        (
            "coverage is written whole, not less one",
            "!blend_en ? cv5[2:0] - 3'd1 :",
            "!blend_en ? cv5[2:0] :",
        ),
        (
            "a 16-bit pixel's ninth bits are left clear",
            ": {b_cw[1:0], d_rgb[23:19], d_rgb[15:11], d_rgb[7:3], b_cw[2]};",
            ": {2'b00, d_rgb[23:19], d_rgb[15:11], d_rgb[7:3], b_cw[2]};",
        ),
        (
            "a burst runs on past the end of a row",
            "wire [9:0]  to_row = 10'd512 - {1'b0, wa[8:0]};",
            "wire [9:0]  to_row = 10'd512;",
        ),
        (
            "in copy mode S moves a whole DsDx a pixel",
            "wire signed [26:0] step_s = (copy_mode && !r_flip) ? ps1 >>> 2 : ps1;",
            "wire signed [26:0] step_s = ps1;",
        ),
        (
            "a flipped rectangle's S follows X",
            "wire signed [10:0] al_s  = {1'b0, r_flip ? c_dy : c_dx};",
            "wire signed [10:0] al_s  = {1'b0, c_dx};",
        ),
        (
            "a rectangle's S at its corner is not counted",
            "$signed({st_s0, 5'd0}) + step_s;",
            "$signed(21'd0) + step_s;",
        ),
        (
            "a copy rectangle's last line is left out",
            "e_yl  <= {2'd0, c[43:34], om_cyc[1] ? 2'b11 : c[33:32]};",
            "e_yl  <= {2'd0, c[43:34], fill_mode ? 2'b11 : c[33:32]};",
        ),
        (
            "FILL_RECTANGLE in copy mode takes a tile from its own bits",
            "op == 6'h36 ? 3'd0 : op[5:3]",
            "op[5:3]",
        ),
        (
            "a tile's low S is not taken off",
            ".low    (t_sl),",
            ".low    (12'd0),",
        ),
        (
            "a tile's mirror is ignored",
            "(mirror && bit_m[0]) ? ~whole : whole;",
            "whole;",
        ),
        (
            "a tile's mask is ignored",
            "mask == 4'd0 ? whole : (turned & keep);",
            "whole;",
        ),
        (
            "a tile's shift above ten is a shift right",
            "shift <= 4'd10 ? wide >>> shift : wide << left[2:0];",
            "wide >>> shift;",
        ),
        (
            "SET_TILE_SIZE writes nothing",
            "(op == 6'h30 || op == 6'h32 || op == 6'h33 || op == 6'h34))",
            "(op == 6'h30 || op == 6'h33 || op == 6'h34))",
        ),
        (
            "LOAD_TILE does not leave its extent as the tile's",
            "(op == 6'h30 || op == 6'h32 || op == 6'h33 || op == 6'h34))",
            "(op == 6'h30 || op == 6'h32 || op == 6'h33))",
        ),
        (
            "a texel's row does not count the tile's line",
            "wire [8:0]  tx_row = d_tmem + row_d;",
            "wire [8:0]  tx_row = d_tmem;",
        ),
        (
            "an odd row is read without its halves exchanged",
            "+ tx_off) ^ {9'd0, todd_d, 2'b00};",
            "+ tx_off);",
        ),
        (
            "an 8-bit texel is addressed as a 4-bit one",
            "d_size == 2'd1 ? {2'd0, ss_d}",
            "d_size == 2'd1 ? {3'd0, ss_d[9:1]}",
        ),
        (
            "a 4-bit texel's two halves of a byte are exchanged",
            "nib_e ? tx_byte[3:0] : tx_byte[7:4];",
            "nib_e ? tx_byte[7:4] : tx_byte[3:0];",
        ),
        (
            "a CI4 texel's index does not have the tile's palette above it",
            "{t_pal, tx_nib}",
            "{4'd0, tx_nib}",
        ),
        (
            "the palette is not looked up",
            "wire [15:0] c_value = om_tlut ? pal_w : raw_f[15:0];",
            "wire [15:0] c_value = raw_f[15:0];",
        ),
        (
            "alpha compare is ignored in copy mode",
            "wire        c_put   = !(om_ac && !c_value[0]);",
            "wire        c_put   = 1'b1;",
        ),
        (
            "a copied pixel's ninth bits are left clear",
            "{b_rgb[0], b_rgb[0], b_rgb[15:0]}",
            "{2'b00, b_rgb[15:0]}",
        ),
        (
            "the texture image is a pixel narrower",
            "tex_width <= {1'b0, c[41:32]} + 11'd1;",
            "tex_width <= {1'b0, c[41:32]};",
        ),
        (
            "a load from an odd address begins a byte early",
            "skip   <= ld_from[0];",
            "skip   <= 1'b0;",
        ),
        (
            "LOAD_BLOCK's counter moves nothing",
            "ld_kind == L_BLOCK ? ld_cnt[19:11] :",
            "ld_kind == L_BLOCK ? 9'd0 :",
        ),
        (
            "LOAD_BLOCK loads more than 2048 texels",
            "c[23:12] >= c[55:44] && lc_n <= 12'd2048)",
            "c[23:12] >= c[55:44])",
        ),
        (
            "LOAD_TILE's rows all go to the first row's place",
            "ld_kind == L_TILE ? ld_row[8:0] : 9'd0;",
            "9'd0;",
        ),
        (
            "LOAD_TILE reads every row from the first row's place",
            "wire [11:0] ld_y    = ld_tl + {2'd0, ld_row};",
            "wire [11:0] ld_y    = ld_tl;",
        ),
        (
            "an odd line is loaded without its halves exchanged",
            "{wto, bi[2] ^ wodd, bi[1:0]};",
            "{wto, bi[2:0]};",
        ),
        (
            "a 32-bit tile is loaded like any other",
            "ld_32    <= op != 6'h30 && ta_now[43:42] == 2'd3;",
            "ld_32    <= 1'b0;",
        ),
        (
            "LOAD_TLUT reads the image in its own size, not in sixteen bits",
            "wire [24:0] ld_off  = ld_kind == L_TLUT ? {1'b0, ld_pix, 1'b0}",
            "wire [24:0] ld_off  = ld_kind == L_TLUT && tex_size == 2'd2 ? {1'b0, ld_pix, 1'b0}",
        ),
        (
            "a palette entry is written once, not four times",
            "if (tc == 2'd3) begin",
            "if (tc == 2'd0) begin",
        ),
        (
            "a load's burst runs on past the end of a row",
            "wire [4:0]  l_len   = l_row < {5'd0, l_most} ? l_row[4:0] : l_most;",
            "wire [4:0]  l_len   = l_most;",
        ),
        (
            "a piece is written before its last pixels are through the pipeline",
            "if (gcnt == 5'd0 && idle_pipe) begin",
            "if (gcnt == 5'd0) begin",
        ),
        (
            "a triangle's shade words are taken in the order of their number",
            ".ld_i  ({~have[2], have[1:0]}),",
            ".ld_i  (have[2:0]),",
        ),
        (
            "shade is taken on the line's last subline whichever way the edge leans",
            "if (k[1:0] == (lean_out ? 2'd0 : 2'd3))",
            "if (k[1:0] == 2'd3)",
        ),
        (
            "shade taken on the last subline is not brought back up the edge",
            "m_d  <= lean_out ? 25'd0 : a_t3;",
            "m_d  <= 25'd0;",
        ),
        (
            "shade taken on the first subline is brought back all the same",
            "m_d  <= lean_out ? 25'd0 : a_t3;",
            "m_d  <= a_t3;",
        ),
        (
            "shade's lines are counted from the image's top, not from YH",
            "sp_ln     <= k[13:2] - e_yh[13:2];",
            "sp_ln     <= k[13:2];",
        ),
        (
            "the edge's fraction of a pixel is not taken off shade",
            "{m_d, 7'd0} - m_f;",
            "{m_d, 7'd0};",
        ),
        (
            // The rule before 2026-12-09 (docs/n64.md section 10).
            "the edge's fraction multiplies DX without its low eight bits only",
            "wire signed [23:0] f_dx8  = {a_dx[31:9], 1'b0};",
            "wire signed [23:0] f_dx8  = a_dx[31:8];",
        ),
        (
            "shade at the edge keeps its low nine bits",
            "{a_edge[31:9], 9'd0}",
            "a_edge",
        ),
        (
            "shade at the edge's pixel keeps its low ten bits",
            "{a_base[31:10], 5'd0}",
            "a_base[31:5]",
        ),
        (
            "shade starts at the line's first pixel as if the edge were there",
            "{3'b000, lx} - {12'd0, fgl} - {mx[27], mx[27:16]};",
            "13'd0;",
        ),
        (
            "shade does not step along the line",
            "                .step  (v1_step),",
            "                .step  (1'b0),",
        ),
        (
            "shade is not corrected across to the first covered sample",
            "assign off_x   = {first[0], first[1]};",
            "assign off_x   = 2'd0;",
        ),
        (
            "shade is not corrected down to the first covered sample",
            "assign off_y   = first[2:1];",
            "assign off_y   = 2'd0;",
        ),
        (
            "shade's correction keeps the sum's two low bits",
            "v[19:9] + corr[12:2];",
            "v[19:9] + corr[10:0];",
        ),
        // The value and the correction without their low fourteen bits
        // are angrylion-rdp-plus's (docs/n64.md section 10); the first
        // of these is the rule before, all of each.
        (
            "shade's correction keeps all the bits of the value, DX and DY",
            "    wire [12:0] corr = (off_x[0] ? dx[26:14] : 13'd0) + (off_x[1] ? {dx[25:14], 1'b0} : 13'd0)
                     + (off_y[0] ? dy[26:14] : 13'd0) + (off_y[1] ? {dy[25:14], 1'b0} : 13'd0);
    wire [10:0] at   = v[19:9] + corr[12:2];
    wire [8:0]  nine = at[10:2];",
            "    wire [26:0] corr = (off_x[0] ? dx[26:0] : 27'd0) + (off_x[1] ? {dx[25:0], 1'b0} : 27'd0)
                     + (off_y[0] ? dy : 27'd0) + (off_y[1] ? {dy[25:0], 1'b0} : 27'd0);
    wire [24:0] at   = {v, 5'd0} + corr[26:2];
    wire [8:0]  nine = at[24:16];",
        ),
        (
            "shade's correction is rounded up",
            "v[19:9] + corr[12:2];",
            "v[19:9] + corr[12:2] + {10'd0, |corr[1:0]};",
        ),
        (
            "shade's value is rounded at its bit 13",
            "v[19:9] + corr[12:2];",
            "v[19:9] + {10'd0, v[8]} + corr[12:2];",
        ),
        (
            "shade's correction drops DY's bit 14 too",
            "(off_y[0] ? dy[26:14] : 13'd0)",
            "(off_y[0] ? {dy[26:15], 1'b0} : 13'd0)",
        ),
        (
            "shade is not clamped",
            "assign shade = !nine[8] ? nine[7:0] : !nine[7] ? 8'hFF : 8'h00;",
            "assign shade = nine[7:0];",
        ),
        (
            "shade below zero is full, not nothing",
            "assign shade = !nine[8] ? nine[7:0] : !nine[7] ? 8'hFF : 8'h00;",
            "assign shade = !nine[8] ? nine[7:0] : 8'hFF;",
        ),
        (
            "shade's alpha is not an input of the colour's C",
            "5'd11: in_c = {2'd0, shade_a};",
            "5'd11: in_c = 10'd0;",
        ),
        (
            "alpha compare is decided by a line's first pixel",
            "put_f <= put5 && draws && z_pass;",
            "put_f <= put5 && (i5 == 4'd0 ? draws : pbuf[0][27]) && z_pass;",
        ),
        (
            "TEX0 is not an input of the colour's A",
            "4'd1: in_a = {2'd0, tex};",
            "4'd1: in_a = 10'd0;",
        ),
        (
            "TEX0's alpha is not an input of the colour's C",
            "5'd8:  in_c = {2'd0, tex_a};",
            "5'd8:  in_c = 10'd0;",
        ),
        (
            "TEX0's alpha is not an input of the alpha's D",
            "3'd1: in_d = {2'd0, tex_a};",
            "3'd1: in_d = 10'd0;",
        ),
        (
            "a triangle's tile is taken from where a rectangle has it",
            "op[5:3] == 3'b001 ? c[50:48] : c[26:24];",
            "c[26:24];",
        ),
        (
            "a triangle's texture words are taken where shade's would be",
            "(w0[58] ? have >= 5'd12 && have < 5'd20 : have >= 5'd4 && have < 5'd12);",
            "(have >= 5'd4 && have < 5'd12);",
        ),
        (
            "a triangle's texture words are taken in the order of their number",
            ".ld_i  ({!have[2], have[1:0]}),",
            ".ld_i  (have[2:0]),",
        ),
        (
            "DE's upper fifteen bits are not multiplied",
            "m_s + {3'd0, m_el} + {m_eh, 17'd0};",
            "m_s + {3'd0, m_el};",
        ),
        (
            "DX's upper ten bits are not multiplied along the line",
            "+ m_xl + {m_xh, 17'd0};",
            "+ m_xl;",
        ),
        (
            "S, T and W do not step along the line",
            ".step  (t_step),",
            ".step  (1'b0),",
        ),
        (
            "S, T and W step a texel of the filter and not a pixel",
            "assign      t_step   = t_v && fs_last && g_step;",
            "assign      t_step   = t_v && g_step;",
        ),
        (
            "a rectangle's S does not wrap at sixteen bits",
            ": p_rect ? {{7{r6_s[21]}}, r6_s[21:6]} : {{7{as1[15]}}, as1};",
            ": p_rect ? r6_s[28:6] : {{7{as1[15]}}, as1};",
        ),
        (
            "outside copy mode S moves a quarter of DsDx a pixel too",
            "rb_s + $signed({ps1, 1'b0});",
            "rb_s + $signed({ps1 >>> 2, 1'b0});",
        ),
        (
            "a rectangle's S starts whole at its corner pixel",
            "rb_s <= $signed({st_s0, 6'd0}) - ((fq_s + 19'sd1) >>> 1);",
            "rb_s <= $signed({st_s0, 6'd0});",
        ),
        (
            "a clamped coordinate's top is the corners' difference taken whole",
            "wire [10:0]        whole   = {1'b0, high[11:2]} - {1'b0, low[11:2]};",
            "wire [10:0]        whole   = {1'b0, max[11:2]};",
        ),
        (
            "a palette's four copies are read as one",
            "wire [9:0]  pl_ad = loading ? tw_word : {pal_ix, cor_e};",
            "wire [9:0]  pl_ad = loading ? tw_word : {pal_ix, 2'd0};",
        ),
        (
            "perspective is ignored",
            "wire        persp = om_persp && !copy_mode;",
            "wire        persp = 1'b0;",
        ),
        (
            "a rectangle is divided by the last triangle's W",
            "wire [15:0] w16   = p_rect ? 16'd0 : aw1;",
            "wire [15:0] w16   = aw1;",
        ),
        (
            "a W below nothing divides",
            "q1_sat <= w16[15] || w16[14:0] == 15'd0;",
            "q1_sat <= w16[14:0] == 15'd0;",
        ),
        (
            "a coordinate saturates upward whatever its sign",
            "wire [15:0] qd_s = q3_sat ? {q3_sn, {15{!q3_sn}}}",
            "wire [15:0] qd_s = q3_sat ? 16'h7FFF",
        ),
        (
            "the reciprocal is not interpolated",
            "wire [15:0] r_rcp  = q1_point - {6'd0, r_up[17:8]};",
            "wire [15:0] r_rcp  = q1_point;",
        ),
        (
            "the reciprocal is rounded up",
            "wire [17:0] r_up   = {1'b0, r_prod} + 18'd255;",
            "wire [17:0] r_up   = {1'b0, r_prod};",
        ),
        (
            "a quotient beyond sixteen bits wraps",
            ": qo_t ? {qw_t[46], {15{!qw_t[46]}}} : qw_t[29:14];",
            ": qw_t[29:14];",
        ),
        ("W is not normalised", "q1_sh  <= w_lz;", "q1_sh  <= 4'd0;"),
        (
            "an entry of the reciprocal's table is a bit out",
            "6'd32: rcp_rom = {9'd225, 16'd21845};",
            "6'd32: rcp_rom = {9'd225, 16'd21846};",
        ),
        (
            "a tile never clamps S",
            ".clamp  (!copy_mode && (t_clamp_s || x_mask_s == 4'd0)),",
            ".clamp  (1'b0),",
        ),
        (
            "a tile without a mask does not clamp unless asked",
            ".clamp  (!copy_mode && (t_clamp_t || x_mask_t == 4'd0)),",
            ".clamp  (!copy_mode && t_clamp_t),",
        ),
        (
            "copy mode clamps",
            ".clamp  (!copy_mode && (t_clamp_s || x_mask_s == 4'd0)),",
            ".clamp  (t_clamp_s || x_mask_s == 4'd0),",
        ),
        (
            "a clamped coordinate keeps its fraction",
            "assign frac  = clamp && (under || over) ? 5'd0 : rel[4:0];",
            "assign frac  = rel[4:0];",
        ),
        (
            "the clamp lets the far corner's own texel past",
            "rel[21:3] >= {7'd0, max[11:0]});",
            "rel[21:3] > {7'd0, max[11:0]});",
        ),
        (
            "a tile whose far corner is before its near one clamps to it all the same",
            "wire [9:0]         top     = whole[10] ? 10'd0 : whole[9:0];",
            "wire [9:0]         top     = whole[9:0];",
        ),
        (
            "S is clamped to T's far corner",
            ".high   (t_sh),",
            ".high   (t_th),",
        ),
        (
            "the filter is ignored",
            "wire        filt     = (om_filt || om_tlut) && !copy_mode;",
            "wire        filt     = om_tlut && !copy_mode;",
        ),
        (
            "the filter starts from the near corner always",
            "wire [1:0]  corner = !filt ? 2'd0 : f_near ? slot : ~slot;",
            "wire [1:0]  corner = !filt ? 2'd0 : slot;",
        ),
        (
            "the far corner's neighbours are weighted as the near one's",
            "wire [5:0]  wt_s   = f_near ? {1'b0, sf_b} : 6'd32 - {1'b0, sf_b};",
            "wire [5:0]  wt_s   = {1'b0, sf_b};",
        ),
        (
            "the filter's two fractions are exchanged",
            "wt_c   <= slot[0] ? wt_s : wt_t;",
            "wt_c   <= slot[0] ? wt_t : wt_s;",
        ),
        (
            "the filter does not round",
            "{1'b0, base, 5'd16}",
            "{1'b0, base, 5'd0}",
        ),
        (
            "mid_texel is ignored",
            "mid_c  <= om_mid && sf_b == 5'd16 && tf_b == 5'd16;",
            "mid_c  <= 1'b0;",
        ),
        // The mode also starts the fourth fetch. Changing just mid_c
        // leaves the normal three-tap path with no mean to select.
        (
            "the middle is averaged without mid_texel",
            "om_mid  <= c[44];",
            "om_mid  <= 1'b1;",
        ),
        (
            "the mean of four does not round",
            "wire [9:0]  mean  = sum_n + 10'd2;",
            "wire [9:0]  mean  = sum_n;",
        ),
        (
            "five bits are widened with nothing",
            ": {w[15:11], w[15:13], w[10:6], w[10:8], w[5:1], w[5:3], {8{w[0]}}};",
            ": {w[15:11], 3'd0, w[10:6], 3'd0, w[5:1], 3'd0, {8{w[0]}}};",
        ),
        (
            "an IA16 texel is read as RGBA16",
            "5'b011_10: tex_w = tex_ia;",
            "5'b011_10: tex_w = tex_rgba;",
        ),
        (
            "an IA8 texel is read as intensity",
            "5'b011_01: tex_w = {{6{raw_f[7:4]}}, {2{raw_f[3:0]}}};",
            "5'b011_01: tex_w = {4{raw_f[7:0]}};",
        ),
        (
            "an IA4 texel is read as intensity",
            "5'b011_00: tex_w = {{3{raw_f[3:1], raw_f[3:1], raw_f[3:2]}}, {8{raw_f[0]}}};",
            "5'b011_00: tex_w = {8{raw_f[3:0]}};",
        ),
        (
            "an I4 texel is not widened",
            "tex_w = {8{raw_f[3:0]}};",
            "tex_w = {4{4'd0, raw_f[3:0]}};",
        ),
        (
            "an RGBA32 texel is read as its low sixteen bits",
            "5'b000_11: tex_w = raw_f;",
            "5'b000_11: tex_w = tex_rgba;",
        ),
        (
            "an IA16 palette is read as RGBA16",
            "wire [31:0] tex_pal  = sixteen(pal_w, om_ia);",
            "wire [31:0] tex_pal  = sixteen(pal_w, 1'b0);",
        ),
        (
            "outside copy mode the palette is not looked up",
            "if (om_tlut)\n            tex_w = tex_pal;",
            "if (1'b0)\n            tex_w = tex_pal;",
        ),
        (
            "a wide texel's palette index is its low byte",
            ": e_size == 2'd2 ? raw_w[15:8] : raw_w[31:24];",
            ": e_size == 2'd2 ? raw_w[7:0] : raw_w[7:0];",
        ),
        (
            "a 32-bit texel's row is at half its address",
            "assign tr_word = tx_a[10:1];",
            "assign tr_word = d_size == 2'd3 ? (({tx_row, 2'd0} + {ss_d, 1'b0}) ^ {8'd0, todd_d, 2'b00}) >> 1 : tx_a[10:1];",
        ),
        (
            "a 32-bit texel's halves are exchanged",
            "e_size == 2'd3 ? {q_le, q_lo, q_he, q_ho}",
            "e_size == 2'd3 ? {q_he, q_ho, q_le, q_lo}",
        ),
        (
            "a pixel meets the texel of the one before",
            "c_t0 <= la ? t0_prev : t0_cur;",
            "c_t0 <= t0_prev;",
        ),
        (
            "W is not brought to the line",
            "if (an == (z_attr ? 4'd8 : p_tex ? 4'd7 : 4'd4))",
            "if (an == (z_attr ? 4'd8 : p_tex ? 4'd6 : 4'd4))",
        ),
        (
            "the filter's differences keep the 256 they are multiplied with",
            "+ prod - {wt, 8'd0};",
            "+ prod;",
        ),
        (
            "two channels of the filter take each other's product",
            "{prod1[13:0], prod1[27:14], prod0[13:0], prod0[27:14]};",
            "{prod1[27:14], prod1[13:0], prod0[13:0], prod0[27:14]};",
        ),
        (
            "the first cycle of two uses the second's selects",
            "wire        set0  = two && !v2b;",
            "wire        set0  = 1'b0;",
        ),
        (
            "COMBINED is nothing in the second cycle",
            ".comb     (v2b ? {nines[35 - 9 * g], nines[35 - 9 * g -: 9]} : 10'd0),",
            ".comb     (10'd0),",
        ),
        (
            "COMBINED takes the multiplier's sign at the subtractor",
            "wire [9:0] comb_ab = {&comb[8:7], comb[8:0]};",
            "wire [9:0] comb_ab = comb;",
        ),
        (
            "COMBINED is not sign extended",
            ".comb     (v2b ? {nines[35 - 9 * g], nines[35 - 9 * g -: 9]} : 10'd0),",
            ".comb     (v2b ? {1'b0, nines[35 - 9 * g -: 9]} : 10'd0),",
        ),
        (
            "COMBINED's alpha is not an input of the colour's C",
            "5'd7:  in_c = comb_al;",
            "5'd7:  in_c = 10'd0;",
        ),
        (
            "COMBINED's alpha in a first cycle is the pixel before's",
            ".comb_al  (v2b ? {nines[8], nines[8:0]} : 10'd0),",
            ".comb_al  ({nines[8], nines[8:0]}),",
        ),
        (
            "in the second cycle TEX0 is still the first texture",
            "wire [31:0] tx0   = v2b ? c_t1 : c_t0;",
            "wire [31:0] tx0   = c_t0;",
        ),
        (
            "in the first cycle TEX1 is the next pixel's texture",
            "wire [31:0] tx1   = set0 ? c_t1 : c_tn;",
            "wire [31:0] tx1   = c_tn;",
        ),
        (
            "TEX1 is the pixel's own texture, not the next pixel's",
            "c_tn <= la ? t0_cur : t0_prev;",
            "c_tn <= la ? t0_prev : t0_cur;",
        ),
        (
            "TEX1 is the pixel to the left's whichever side the major edge is",
            "wire        la       = need_n && e_lm;",
            "wire        la       = 1'b0;",
        ),
        (
            "the texture does not start a pixel back when the major edge is on the right",
            "wire signed [12:0] f_nx   = f_nx0 - {12'd0, lb && an[2] && an[1:0] != 2'd3};",
            "wire signed [12:0] f_nx   = f_nx0;",
        ),
        (
            "the second texture is the first's tile",
            "wire [2:0]  tix    = state == S_INIT ? p_tile + 3'd1",
            "wire [2:0]  tix    = state == S_INIT ? p_tile",
        ),
        (
            "the second texture is clamped to the first tile's extent",
            "wire [47:0] x_tb = ax_tg[1] ? tb2 : tb;",
            "wire [47:0] x_tb = tb;",
        ),
        (
            "the second texture is decoded in the first tile's format",
            "wire [2:0]  t_fmt  = tg_f[1] ? ta2[46:44] : ta[46:44];",
            "wire [2:0]  t_fmt  = ta[46:44];",
        ),
        (
            "the second texture's rows are the first tile's line apart",
            "wire [8:0]  c_line = tg_c[1] ? ta2[41:33] : ta[41:33];",
            "wire [8:0]  c_line = ta[41:33];",
        ),
        (
            "the second texture is not fetched when only the second cycle reads it",
            "wire        need_1   = !copy_mode && two && (s0_t1 || s1_t0);",
            "wire        need_1   = !copy_mode && two && s0_t1;",
        ),
        (
            "TEX1's alpha is not an input of the colour's C",
            "5'd9:  in_c = {2'd0, tex1_a};",
            "5'd9:  in_c = 10'd0;",
        ),
        (
            "in 2-cycle mode a pixel with one texture follows the last a clock on",
            "if (consume && head[32] && two)",
            "if (1'b0)",
        ),
        (
            "in 2-cycle mode an untextured pixel follows the last a clock on",
            "if (offer && two)",
            "if (1'b0)",
        ),
        (
            "the write overtakes the blender",
            "wire buffered = !overlap || zph || {1'b0, b_i} < gk;",
            "wire buffered = 1'b1;",
        ),
        (
            "cvg_x_alpha is ignored",
            "wire [3:0]  cv_n  = om_cvgxa ? fx_p[8:5] : cv4;",
            "wire [3:0]  cv_n  = cv4;",
        ),
        (
            "an alpha of 255 counts as 255 in the fixup",
            "wire [8:0]  fx_a  = comb_a == 8'hFF ? 9'd256 : {1'b0, comb_a};",
            "wire [8:0]  fx_a  = {1'b0, comb_a};",
        ),
        (
            "the fixup does not round",
            "wire [12:0] fx_r  = fx_m + 13'd4;",
            "wire [12:0] fx_r  = fx_m;",
        ),
        (
            "alpha_cvg_select is ignored",
            "wire [7:0]  al_n  = !om_acs ? comb_a",
            "wire [7:0]  al_n  = 1'b1 ? comb_a",
        ),
        (
            "coverage as alpha is not held to 255",
            ": cv4[3] ? 8'hFF : {cv4[2:0], 5'd0};",
            ": {cv4[2:0], 5'd0};",
        ),
        (
            "coverage times alpha as alpha is not held to 255",
            ": om_cvgxa ? (fx_p[8] ? 8'hFF : fx_p[7:0])",
            ": om_cvgxa ? fx_p[7:0]",
        ),
        (
            "a pixel anti-aliased to no coverage is drawn",
            "put5 <= s4[4] && !(om_cvgxa && om_aa && cv_n == 4'd0);",
            "put5 <= s4[4];",
        ),
        (
            "memory's colour is not read",
            "wire [23:0] m_rgb = !om_imrd ? 24'd0",
            "wire [23:0] m_rgb = 1'b1 ? 24'd0",
        ),
        (
            "memory's coverage is full whatever was read",
            "wire [2:0]  m_cvg = !om_imrd ? 3'd7 :",
            "wire [2:0]  m_cvg = 1'b1 ? 3'd7 :",
        ),
        (
            "a 16-bit pixel's coverage is read without its ninth bits",
            "{m_w0[0], m_w0[17:16]};",
            "{m_w0[0], 2'b00};",
        ),
        (
            "memory's five bits are widened as a texel's are",
            "{m_w0[15:11], 3'd0, m_w0[10:6], 3'd0, m_w0[5:1], 3'd0};",
            "{m_w0[15:11], m_w0[15:13], m_w0[10:6], m_w0[10:8], m_w0[5:1], m_w0[5:3]};",
        ),
        (
            "a 32-bit pixel's blue and coverage are read from its first word",
            "wire [17:0] m_w1  = mb[i5[2:0]];",
            "wire [17:0] m_w1  = ma[{1'b0, i5[2:0]}];",
        ),
        (
            "a piece is written where its read ended",
            "                                wa    <= wsave;\n",
            "",
        ),
        (
            "force_blend is ignored",
            "wire        blend_en = om_force || (om_aa && !overflow && z_far);",
            "wire        blend_en = om_aa && !overflow && z_far;",
        ),
        (
            "an edge blends without anti-aliasing",
            "wire        blend_en = om_force || (om_aa && !overflow && z_far);",
            "wire        blend_en = om_force || (!overflow && z_far);",
        ),
        (
            "a pixel whose coverage overflows blends",
            "wire        blend_en = om_force || (om_aa && !overflow && z_far);",
            "wire        blend_en = om_force || (om_aa && z_far);",
        ),
        (
            "coverage overflows at nine",
            "wire        overflow = cv_sum >= 5'd8;",
            "wire        overflow = cv_sum > 5'd8;",
        ),
        (
            "the second pass takes P by the first's select",
            "wire [1:0]  bs_p  = vb1 ? om_bl[13:12] : om_bl[15:14];",
            "wire [1:0]  bs_p  = om_bl[15:14];",
        ),
        (
            "the second pass takes A by the first's select",
            "wire [1:0]  bs_a  = vb1 ? om_bl[9:8] : om_bl[11:10];",
            "wire [1:0]  bs_a  = om_bl[11:10];",
        ),
        (
            "the second pass takes M by the first's select",
            "wire [1:0]  bs_m  = vb1 ? om_bl[5:4] : om_bl[7:6];",
            "wire [1:0]  bs_m  = om_bl[7:6];",
        ),
        (
            "the second pass takes B by the first's select",
            "wire [1:0]  bs_b  = vb1 ? om_bl[1:0] : om_bl[3:2];",
            "wire [1:0]  bs_b  = om_bl[3:2];",
        ),
        (
            "the second pass's input is the combiner's, not the first pass's",
            "wire [23:0] b_in  = vb1 ? {num_r[12:5], num_g[12:5], num_b[12:5]} : rgb5;",
            "wire [23:0] b_in  = rgb5;",
        ),
        (
            "a forced blend divides",
            "wire        b_dv  = fin && !om_force;",
            "wire        b_dv  = fin;",
        ),
        (
            // This was `b_dv` without `fin`; since M counts one more
            // dividing or not (docs/n64.md section 10) that changes only
            // whether the quotient is taken, which the first pass's
            // output never was, so the fault is now made there.
            "the first pass of two divides",
            "wire [23:0] b_in  = vb1 ? {num_r[12:5], num_g[12:5], num_b[12:5]} : rgb5;",
            "wire [23:0] b_in  = vb1 ? (om_force ? {num_r[12:5], num_g[12:5], num_b[12:5]} : {quot(q_r), quot(q_g), quot(q_b)}) : rgb5;",
        ),
        (
            "a blend that is not forced does not divide",
            "wire        b_dv  = fin && !om_force;",
            "wire        b_dv  = 1'b0;",
        ),
        (
            "B counts no more than its five bits",
            "wire [5:0]  f_b   = {1'b0, b_u} + 6'd1;",
            "wire [5:0]  f_b   = {1'b0, b_u};",
        ),
        (
            // Until 2026-12-09 the rule was the other way round, held by
            // "dividing, M counts one more and not four"; angrylion-rdp-plus
            // counts one (docs/n64.md section 10).
            "dividing, M counts four more and not one",
            "wire [5:0]  f_b   = {1'b0, b_u} + 6'd1;",
            "wire [5:0]  f_b   = {1'b0, b_u} + (b_dv ? 6'd4 : 6'd1);",
        ),
        (
            "against memory's coverage A keeps its low two bits",
            "wire [4:0]  a_u   = b_adj ? {a_sh[4:2], 2'b00} : b_a;",
            "wire [4:0]  a_u   = b_adj ? a_sh : b_a;",
        ),
        (
            "against memory's coverage B's low two bits are not set",
            "wire [4:0]  b_u   = b_adj ? b_sh | 5'd3 : b_b;",
            "wire [4:0]  b_u   = b_adj ? b_sh : b_b;",
        ),
        (
            // The old rule, which "A loses its low bits against memory's
            // coverage when dividing too" broke the other way.
            "dividing, A and B against memory's coverage are as they are",
            "wire        b_adj = bs_b == 2'd1;",
            "wire        b_adj = !b_dv && bs_b == 2'd1;",
        ),
        (
            "A is not moved right by how far the pixel's dz is above memory's",
            "wire [4:0]  a_sh  = b_a >> sa5;",
            "wire [4:0]  a_sh  = b_a;",
        ),
        (
            "B is not moved right by how far memory's dz is above the pixel's",
            "wire [4:0]  b_sh  = b_b >> sb5;",
            "wire [4:0]  b_sh  = b_b;",
        ),
        (
            "memory's dz without a depth compare is nothing",
            "wire [3:0]  dz_bm  = om_zcmp ? dz_old : 4'd15;",
            "wire [3:0]  dz_bm  = om_zcmp ? dz_old : 4'd0;",
        ),
        (
            "the divisor takes A and B before they are moved and masked",
            "wire [3:0]  b_k   = {1'b0, a_u[4:2]} + {1'b0, b_u[4:2]} + 4'd1;",
            "wire [3:0]  b_k   = {1'b0, b_a[4:2]} + {1'b0, b_b[4:2]} + 4'd1;",
        ),
        (
            "memory's coverage as B is not in quarters",
            "bs_b == 2'd1 ? {b_mcv, 2'b00}",
            "bs_b == 2'd1 ? {2'b00, b_mcv}",
        ),
        (
            "B as one less A is A",
            "wire [4:0]  b_b   = bs_b == 2'd0 ? ~b_a :",
            "wire [4:0]  b_b   = bs_b == 2'd0 ? b_a :",
        ),
        (
            "the fog colour's alpha as A is the blend colour's",
            "bs_a == 2'd1 ? fog_a",
            "bs_a == 2'd1 ? blend[7:0]",
        ),
        (
            "SHADE's alpha as A is the combiner's",
            "bs_a == 2'd2 ? sha5",
            "bs_a == 2'd2 ? al5",
        ),
        (
            "A is alpha's low five bits",
            "wire [4:0]  b_a   = b_a8[7:3];",
            "wire [4:0]  b_a   = b_a8[4:0];",
        ),
        (
            "the divisor lacks its four",
            "{1'b0, a_u[4:2]} + {1'b0, b_u[4:2]} + 4'd1;",
            "{1'b0, a_u[4:2]} + {1'b0, b_u[4:2]};",
        ),
        (
            "one of the blender's reciprocals is one less",
            "4'd3:  rcp15 = 18'd43691;",
            "4'd3:  rcp15 = 18'd43690;",
        ),
        (
            // Was "the blender's quotient is not held to 255", until the
            // second reading showed it wrapping (docs/n64.md section 10).
            "the blender's quotient is held to 255",
            "quot = q[24:17];",
            "quot = q[30:25] != 6'd0 ? 8'hFF : q[24:17];",
        ),
        (
            "a pixel of full alpha blends all the same",
            "wire        b_full   = bs_a == 2'd0 && bs_b == 2'd0 && al5 == 8'hFF;",
            "wire        b_full   = 1'b0;",
        ),
        (
            "full alpha passes through whatever A and B are",
            "wire        b_full   = bs_a == 2'd0 && bs_b == 2'd0 && al5 == 8'hFF;",
            "wire        b_full   = al5 == 8'hFF;",
        ),
        (
            "color_on_cvg is ignored",
            "wire        keep_mem = om_coc && !overflow;",
            "wire        keep_mem = 1'b0;",
        ),
        (
            "color_on_cvg writes M where coverage overflows too",
            "wire        keep_mem = om_coc && !overflow;",
            "wire        keep_mem = om_coc;",
        ),
        (
            "color_on_cvg writes P",
            "alt_f <= keep_mem ? b_m : b_p;",
            "alt_f <= b_p;",
        ),
        (
            "a blended pixel's clamped coverage wraps",
            "overflow ? 3'd7 : cv_sum[2:0];",
            "cv_sum[2:0];",
        ),
        (
            "wrapped coverage is clamped",
            ": om_cvg == 2'd1 ? cv_sum[2:0]",
            ": om_cvg == 2'd1 ? cvg_clamp",
        ),
        (
            "memory's coverage is not saved",
            ": om_cvg == 2'd2 ? 3'd7 : m_cvg;",
            ": 3'd7;",
        ),
        (
            "two channels of the blender take each other's product",
            "pp_r <= x_p[27:14];",
            "pp_r <= x_p[13:0];",
        ),
        // Stage E: depth and dither.
        (
            "depth's words are looked for after shade's alone",
            "wire [4:0]  z_at  = 5'd4 + {1'b0, w0[58], 3'd0} + {1'b0, w0[57], 3'd0};",
            "wire [4:0]  z_at  = 5'd4 + {1'b0, w0[58], 3'd0};",
        ),
        (
            "depth's two words are exchanged",
            ".ld_hi (have != z_at),",
            ".ld_hi (have == z_at),",
        ),
        (
            "SET_Z_IMAGE's address is taken as words",
            "6'h3E: zimg <= c[23:1];",
            "6'h3E: zimg <= c[22:0];",
        ),
        (
            "SET_PRIM_DEPTH's depth is a bit out",
            "pz_z  <= c[30:16];",
            "pz_z  <= c[31:17];",
        ),
        (
            "primitive dz is a bit out",
            "pz_dz <= top16(c[15:0]);",
            "pz_dz <= top16({c[14:0], 1'b0});",
        ),
        (
            "z_update_en is z_compare_en",
            "om_zupd <= c[5];",
            "om_zupd <= c[4];",
        ),
        (
            "z_source_sel is ignored",
            "wire [17:0] z_px   = om_zsrc ? {pz_z, 3'd0} : z4;",
            "wire [17:0] z_px   = z4;",
        ),
        (
            "primitive depth is not u15.3",
            "om_zsrc ? {pz_z, 3'd0} : z4;",
            "om_zsrc ? {pz_z[13:0], 4'd0} : z4;",
        ),
        (
            "primitive dz is the triangle's",
            "wire [3:0]  dz_px  = om_zsrc ? pz_dz : z_dzp;",
            "wire [3:0]  dz_px  = z_dzp;",
        ),
        (
            "depth is not brought to the line",
            "if (an == (z_attr ? 4'd8 : p_tex ? 4'd7 : 4'd4))",
            "if (an == (p_tex ? 4'd7 : 4'd4))",
        ),
        (
            "depth starts a pixel back with TEX1 on the right",
            "f_nx0 - {12'd0, lb && an[2] && an[1:0] != 2'd3};",
            "f_nx0 - {12'd0, lb && an[2]};",
        ),
        (
            "depth is not stepped along the line",
            "v <= dx + v;",
            "v <= v;",
        ),
        (
            // As the RTL had it until 2026-12-09 (docs/n64.md section 10).
            "depth at a line's first pixel drops DX's low five bits",
            "v <= {v_d, 5'd0} + {{13{v_lo[18]}}, v_lo};",
            "v <= {v_d, 5'd0};",
        ),
        (
            // The rule before 2026-12-09, shade's (docs/n64.md section 10).
            "depth is stepped by DX without its low five bits",
            "v <= dx + v;",
            "v <= {dx[31:5], 5'd0} + v;",
        ),
        (
            "depth is not corrected to the first covered sample",
            "wire [21:0] sum = v2 + d2;",
            "wire [21:0] sum = v2;",
        ),
        (
            "depth's correction across and down are exchanged",
            "+ (off_x[1] ? {sx[22:0], 1'b0} : 24'd0)",
            "+ (off_y[1] ? {sx[22:0], 1'b0} : 24'd0)",
        ),
        (
            "depth's correction loses DX's sign",
            "wire [23:0] sx  = {{2{dx[31]}}, dx[31:10]};",
            "wire [23:0] sx  = {2'b00, dx[31:10]};",
        ),
        (
            "depth's correction keeps a bit too many",
            "d2   <= cor[23:2];",
            "d2   <= {cor[22:2], 1'b0};",
        ),
        // The value and the correction without their low ten bits, and
        // the range held by the value's top two bits, are
        // angrylion-rdp-plus's (docs/n64.md section 10). The one before
        // these was "a depth below nothing is not held to nothing", the
        // value's top bit alone deciding.
        (
            "depth's correction is rounded up",
            "d2   <= cor[23:2];",
            "d2   <= cor[23:2] + {21'd0, |cor[1:0]};",
        ),
        (
            "depth's value is rounded at its tenth bit",
            "v2   <= v[31:10];",
            "v2   <= v[31:10] + {21'd0, v[9]};",
        ),
        (
            "depth's correction drops DzDy's eleventh bit too",
            "wire [23:0] sy  = {{2{dy[31]}}, dy[31:10]};",
            "wire [23:0] sy  = {{2{dy[31]}}, dy[31:11], 1'b0};",
        ),
        (
            "a depth out of range is nothing, as it was",
            "sum[20] ? 18'd0 : 18'h3FFFF;",
            "18'd0;",
        ),
        (
            "a depth below nothing is the farthest",
            "sum[20] ? 18'd0 : 18'h3FFFF;",
            "18'h3FFFF;",
        ),
        (
            "dz is DzDx's alone",
            "dsum <= {1'b0, ax} + {1'b0, ay};",
            "dsum <= {1'b0, ax};",
        ),
        // The four below were, until dz took angrylion-rdp-plus's rule,
        // "a negative DzDx's size is a unit short" (its ones' complement,
        // which is now the rule), "dz is rounded down", "dz is not held to
        // 0x8000" and "dz of nothing is not held to one".
        (
            "a negative DzDx's size is its negation's",
            "wire [14:0] ax  = dx[31] ? ~dx[30:16] : dx[30:16];",
            "wire [14:0] ax  = dx[31] ? 15'd0 - dx[30:16] : dx[30:16];",
        ),
        (
            "dz is the power of two at or above the sum",
            ": bitlen15(dsum[14:0]);",
            ": bitlen15(dsum[14:0] - 15'd1);",
        ),
        (
            "dz past 0x7FFF is not held to 15",
            "dz   <= dsum[15] ? 4'd15",
            "dz   <= dsum[15] ? 4'd0",
        ),
        (
            "a sum of nothing has dz two",
            "bitlen15(dsum[14:0]);",
            "bitlen15(dsum[14:0] | 15'd1);",
        ),
        (
            "a 2-cycle pixel's depth is the next one's",
            "z4   <= two ? z3b : z_now;",
            "z4   <= z_now;",
        ),
        (
            "exponent 0 is decoded a place out",
            "3'd0: z_dec = {1'b0, w[10:0], 6'd0};",
            "3'd0: z_dec = {w[10:0], 7'd0};",
        ),
        (
            "exponent 3 is decoded without its ones",
            "3'd3: z_dec = {4'b1110, w[10:0], 3'd0};",
            "3'd3: z_dec = {4'b0110, w[10:0], 3'd0};",
        ),
        (
            "exponent 7 is decoded as 6",
            "default: z_dec = {7'b1111111, w[10:0]};",
            "default: z_dec = {7'b1111110, w[10:0]};",
        ),
        (
            "exponent 2 is encoded a place out",
            "!z[15] ? {3'd2, z[14:4]}",
            "!z[15] ? {3'd2, z[13:3]}",
        ),
        (
            "the farthest depths are encoded with exponent 6",
            ": !z[11] ? {3'd6, z[10:0]} : {3'd7, z[10:0]};",
            ": {3'd6, z[10:0]};",
        ),
        (
            "memory's dz takes its ninth bits exchanged",
            "wire [3:0]  dz_old = {zm_w[1:0], zm_w[17:16]};",
            "wire [3:0]  dz_old = {zm_w[1:0], zm_w[16], zm_w[17]};",
        ),
        (
            "dz is written with its halves exchanged",
            "zw5  <= {dz_px[1:0], z_enc(z_px), dz_px[3:2]};",
            "zw5  <= {dz_px[3:2], z_enc(z_px), dz_px[1:0]};",
        ),
        (
            "the slack is the pixel's dz alone",
            "wire [4:0]  dz_max = {1'b0, dz_px} > dz_wd ? {1'b0, dz_px} : dz_wd;",
            "wire [4:0]  dz_max = {1'b0, dz_px};",
        ),
        (
            "the slack is not eight times the power",
            "wire [19:0] slack  = 20'd8 << dz_max;",
            "wire [19:0] slack  = 20'd1 << dz_max;",
        ),
        (
            "memory's dz is as stored where the depth is coarse",
            "wire [4:0]  dz_wd  = zm_e < 3'd3 ?",
            "wire [4:0]  dz_wd  = 1'b0 ?",
        ),
        (
            "coarse, memory's dz is not counted twice",
            "wire [4:0]  dz_w1  = {1'b0, dz_old} + 5'd1;",
            "wire [4:0]  dz_w1  = {1'b0, dz_old};",
        ),
        (
            "coarse, memory's dz has no floor",
            "wire [4:0]  dz_fl  = 5'd4 - {2'd0, zm_e};",
            "wire [4:0]  dz_fl  = 5'd0;",
        ),
        (
            "the fourth exponent is coarse too",
            "wire [4:0]  dz_wd  = zm_e < 3'd3 ?",
            "wire [4:0]  dz_wd  = zm_e < 3'd4 ?",
        ),
        (
            "farther is strict",
            "zf5  <= z_lo >= {3'd0, z_old};",
            "zf5  <= z_lo > {3'd0, z_old};",
        ),
        (
            "nearer is strict",
            "zn5  <= {3'd0, z_px} <= old_hi;",
            "zn5  <= {3'd0, z_px} < old_hi;",
        ),
        (
            "in front includes the same depth",
            "zi5  <= z_px < z_old;",
            "zi5  <= z_px <= z_old;",
        ),
        (
            "the farthest depth does not always lose",
            "zx5  <= z_old == 18'h3FFFF;",
            "zx5  <= 1'b0;",
        ),
        (
            "the compare is not made",
            "wire        z_pass   = !om_zcmp ||",
            "wire        z_pass   = 1'b1 ||",
        ),
        (
            "a decal passes over the farthest depth",
            "om_zmode == 2'd3 ? zf5 && zn5 && !zx5",
            "om_zmode == 2'd3 ? zf5 && zn5",
        ),
        (
            "a transparent surface does not pass over the farthest",
            ": om_zmode == 2'd2 ? zi5 || zx5",
            ": om_zmode == 2'd2 ? zi5",
        ),
        (
            "an interpenetrating surface is a transparent one",
            ": om_zmode == 2'd2 ? zi5 || zx5",
            ": om_zmode[0] || om_zmode == 2'd2 ? zi5 || zx5",
        ),
        (
            "an opaque surface over coverage that overflows passes when nearer",
            ": zx5 || (overflow ? zi5 : zn5));",
            ": zx5 || zn5);",
        ),
        (
            "an opaque surface over coverage that does not overflow must be in front",
            ": zx5 || (overflow ? zi5 : zn5));",
            ": zx5 || zi5);",
        ),
        (
            "an opaque surface does not pass over the farthest",
            ": zx5 || (overflow ? zi5 : zn5));",
            ": (overflow ? zi5 : zn5));",
        ),
        (
            "an edge in front by more than the slack blends",
            "wire        z_far    = !om_zcmp || zf5;",
            "wire        z_far    = 1'b1;",
        ),
        (
            "a pixel that fails the compare is drawn",
            "put_f <= put5 && draws && z_pass;",
            "put_f <= put5 && draws;",
        ),
        (
            "depth is not read",
            "wire        z_rd     = om_zcmp && !om_cyc[1];",
            "wire        z_rd     = 1'b0;",
        ),
        (
            "depth is not written",
            "wire        z_wr     = om_zupd && !om_cyc[1];",
            "wire        z_wr     = 1'b0;",
        ),
        (
            "a line's depth is at the line's start, not its first pixel",
            "zw     <= zimg + {2'd0, yw} + {13'd0, lx};",
            "zw     <= zimg + {2'd0, yw};",
        ),
        (
            "a piece's depth is read from the colour",
            "                        wa    <= zw;\n",
            "                        wa    <= wa;\n",
        ),
        (
            "a piece's depth is written at the next piece's",
            "wa    <= zs;",
            "wa    <= zw;",
        ),
        (
            "after depth the next piece starts where this one did",
            "wa <= wsave + {17'd0, pwords};",
            "wa <= wsave;",
        ),
        (
            "with depth read the colour is not",
            "state <= (zph && om_imrd) ? S_RREQ : S_PIX;",
            "state <= S_PIX;",
        ),
        (
            "colour read is memory's depth too",
            "((state == S_RDAT && rd_valid && zph) & ~ss_load)",
            "((state == S_RDAT && rd_valid) & ~ss_load)",
        ),
        (
            "depth's words go out as a 32-bit colour's",
            "wire [3:0]  b_i   = (img_size == 2'd3 && !zph) ? {1'b0, j[3:1]} : j[3:0];",
            "wire [3:0]  b_i   = (img_size == 2'd3) ? {1'b0, j[3:1]} : j[3:0];",
        ),
        (
            "dither is not made",
            "wire [23:0] d_rgb = om_dith[1] ? b_rgb",
            "wire [23:0] d_rgb = 1'b1 ? b_rgb",
        ),
        (
            "the Bayer matrix is the magic square",
            "wire [2:0]  d_t   = d_th(om_dith[0], {d_y, d_x});",
            "wire [2:0]  d_t   = d_th(1'b0, {d_y, d_x});",
        ),
        (
            "dither's X and Y are exchanged",
            "wire [2:0]  d_t   = d_th(om_dith[0], {d_y, d_x});",
            "wire [2:0]  d_t   = d_th(om_dith[0], {d_x, d_y});",
        ),
        (
            "dither's X counts from the piece",
            "wire [1:0]  d_x   = lx[1:0] + b_i[1:0];",
            "wire [1:0]  d_x   = b_i[1:0];",
        ),
        (
            "dither's Y ignores the field",
            "wire [1:0]  d_y   = sc_field ? sp_y[2:1] : sp_y[1:0];",
            "wire [1:0]  d_y   = sp_y[1:0];",
        ),
        (
            "dither goes up at the entry too",
            "dith = c[2:0] <= t ? c",
            "dith = c[2:0] < t ? c",
        ),
        (
            "dither past 255 wraps",
            ": c[7:3] == 5'd31 ? 8'hFF : {c[7:3] + 5'd1, 3'd0};",
            ": {c[7:3] + 5'd1, 3'd0};",
        ),
        (
            "an entry of the magic square is a bit out",
            "5'h09: d_th = 3'd5;",
            "5'h09: d_th = 3'd4;",
        ),
        (
            "2-cycle mode's first pass takes its own pixel's memory",
            "wire        b_pv  = !fin;",
            "wire        b_pv  = 1'b0;",
        ),
        (
            "the first pass's memory coverage is its own pixel's",
            "bs_b == 2'd1 ? {b_mcv, 2'b00}",
            "bs_b == 2'd1 ? {m_cvg, 2'b00}",
        ),
        (
            "with the major edge on the right the pixel before is to the left",
            "wire [3:0]  q_i    = e_lm ? c_i - 4'd1 : c_i + 4'd1;",
            "wire [3:0]  q_i    = c_i - 4'd1;",
        ),
        (
            "a piece's first pixel on the left takes no memory from the piece before",
            "pm5   <= c_i == 4'd0 ? carry : mem_q;",
            "pm5   <= mem_q;",
        ),
        (
            "a line's first pixel on the right takes memory from past its end",
            "pm5 <= !px_ln ? mem_q : carry;",
            "pm5 <= mem_q;",
        ),
        (
            "a piece on the right reads no pixel past its end",
            "wire [4:0]  c_rn  = c_n + {4'd0, c_ext && pleft > {6'd0, c_n}};",
            "wire [4:0]  c_rn  = c_n;",
        ),
        (
            "after a line on the right, the last pixel read is its rightmost",
            "carry <= px_l0 ? mem_c : lxm;",
            "carry <= mem_c;",
        ),
        (
            "a line on the right starts from what its own first pixel read",
            "pm5 <= !px_ln ? mem_q : carry;",
            "pm5 <= !px_ln ? mem_q : lxm;",
        ),
        (
            "2-cycle alpha compare is not made",
            "wire        b_put = b_q[27] && (!acn || acok[b_i]);",
            "wire        b_put = b_q[27];",
        ),
        (
            "2-cycle alpha compare is the pixel's own",
            "wire        draws    = !(om_ac && !om_ad && !two && al5 < blend[7:0]);",
            "wire        draws    = !(om_ac && !om_ad && al5 < blend[7:0]);",
        ),
        (
            "the next pixel's alpha is not fixed up",
            "wire [7:0]  a1_n  = !om_acs ? a1_c",
            "wire [7:0]  a1_n  = 1'b1 ? a1_c",
        ),
        (
            "the next pixel's alpha is fixed up with full coverage",
            "wire [3:0]  a1_v  = s2b[8:5];",
            "wire [3:0]  a1_v  = 4'd8;",
        ),
        (
            "on the left the verdict is the pixel's own",
            "wire [3:0]  ac_i  = bg_p ? s2b[3:0] - 4'd1 : s2b[3:0];",
            "wire [3:0]  ac_i  = s2b[3:0];",
        ),
        (
            "on the right the verdict is the pixel's own",
            "(bg_p ? a1_ok : a1_prev)",
            "(a1_ok)",
        ),
        (
            "on the left a piece has no ghost after it",
            "gcnt  <= c_n + {4'd0, acn && (e_lm || piece0)};",
            "gcnt  <= c_n + {4'd0, acn && !e_lm && piece0};",
        ),
        (
            "on the right a line has no ghost before it",
            "wire       fgl = acn && !e_lm;",
            "wire       fgl = 1'b0;",
        ),
        (
            "the ghost before a line takes the line's first attributes",
            "{3'b000, lx} - {12'd0, fgl} - {mx[27], mx[27:16]};",
            "{3'b000, lx} - {mx[27], mx[27:16]};",
        ),
        (
            "a ghost after a piece moves shade and depth on",
            "assign v1_step = v1 && !(gh1 && bg_p);",
            "assign v1_step = v1;",
        ),
        (
            "a ghost after a piece moves the texture on",
            ": (bg_p && gcnt == 5'd1) ? 1'b0",
            ": 1'b0 ? 1'b0",
        ),
        (
            "with TEX1 the next pixel's, the last before a ghost moves the texture on",
            "gcnt != (bg_p ? 5'd2 : 5'd1);",
            "gcnt != 5'd1;",
        ),
        (
            "a ghost moves X on",
            "if (g_v && !(g_gh && bg_p))\n                xq <= xq + 10'd1;",
            "if (g_v)\n                xq <= xq + 10'd1;",
        ),
        (
            "a ghost is written",
            "((c_we || (vn && !gh_f)) & ~ss_load)",
            "((c_we || vn) & ~ss_load)",
        ),
        (
            "a ghost's depth is written",
            "((vn && !gh_f) & ~ss_load)",
            "((vn) & ~ss_load)",
        ),
        (
            "a ghost's memory is carried",
            "if (s4[17]) begin\n            end else if (e_lm) begin",
            "if (1'b0) begin\n            end else if (e_lm) begin",
        ),
        (
            "a pixel with no sample inside is taken at its last",
            "h1[6] ? 3'd6 : h1[7] ? 3'd7 : 3'd0;",
            "h1[6] ? 3'd6 : 3'd7;",
        ),
        (
            "an entry of the Bayer matrix is a bit out",
            "5'h1B: d_th = 3'd6;",
            "5'h1B: d_th = 3'd7;",
        ),
        (
            "a 32-bit pixel's ninth bit is green's before dither",
            "{1'b0, d_rgb[8], d_rgb[23:8]}",
            "{1'b0, b_rgb[8], d_rgb[23:8]}",
        ),
    ];
    let original = sources();
    let mut missed = Vec::new();
    let mut tried = 0;
    // RETICLE_RDP_FAULTS names the faults to try, by a part of what they
    // are called, with commas between: all of them is a quarter of an hour.
    let only = std::env::var("RETICLE_RDP_FAULTS").ok();
    for (what, from, to) in faults {
        if only
            .as_ref()
            .is_some_and(|o| !o.split(',').any(|part| what.contains(part)))
        {
            continue;
        }
        let mut broken = original.clone();
        let mut found = 0;
        for (_, text) in &mut broken {
            found += text.matches(from).count();
            *text = text.replace(from, to);
        }
        assert_eq!(found, 1, "the fault `{what}` no longer fits the RTL");
        tried += 1;
        let design = design_from(&broken);
        let caught = committed_cases().iter().any(|case| {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                !differences(&design, case).0.is_empty()
            }))
            .unwrap_or(true)
        });
        if !caught {
            missed.push(what);
        }
    }
    println!("{} faults tried", tried);
    assert!(missed.is_empty(), "the corpus did not notice: {missed:#?}");
}

/// The RDP's ports again, round the netlist the flow maps it to: the
/// mapped top's own nets carry the names of its pads.
#[cfg(feature = "fpga")]
const MAPPED_WRAPPER: &str = "
module n64_rdp_mapped (
    input  wire        clk, rst_n, reg_req, reg_we,
    input  wire [19:2] reg_addr,
    input  wire [31:0] reg_wdata,
    output wire        reg_ready,
    output wire [31:0] reg_rdata,
    output wire        irq,
    input  wire        dp_clear, dp_req, dp_we,
    input  wire [2:0]  dp_addr,
    input  wire [31:0] dp_wdata,
    output wire        dp_ready,
    output wire [31:0] dp_rdata,
    output wire        xbus_req,
    output wire [11:3] xbus_addr,
    input  wire        xbus_ready,
    input  wire [63:0] xbus_data,
    output wire        cmd_valid,
    output wire        cmd_nine,
    input  wire        cmd_ready,
    output wire        cmd_we,
    output wire [21:0] cmd_addr,
    output wire [3:0]  cmd_len,
    output wire        wr_valid,
    input  wire        wr_ready,
    output wire [17:0] wr_data,
    output wire [1:0]  wr_be,
    input  wire        rd_valid,
    input  wire [17:0] rd_data,
    input  wire        rd_last,
    output wire        busy
);
    n64_rdp u (
        .clk(clk), .rst_n(rst_n), .reg_req(reg_req), .reg_we(reg_we), .reg_addr(reg_addr),
        .reg_wdata(reg_wdata), .reg_ready(reg_ready), .reg_rdata(reg_rdata), .irq(irq),
        .dp_clear(dp_clear), .dp_req(dp_req), .dp_we(dp_we), .dp_addr(dp_addr),
        .dp_wdata(dp_wdata), .dp_ready(dp_ready), .dp_rdata(dp_rdata),
        .xbus_req(xbus_req), .xbus_addr(xbus_addr), .xbus_ready(xbus_ready), .xbus_data(xbus_data),
        .cmd_valid(cmd_valid), .cmd_nine(cmd_nine), .cmd_ready(cmd_ready), .cmd_we(cmd_we), .cmd_addr(cmd_addr),
        .cmd_len(cmd_len), .wr_valid(wr_valid), .wr_ready(wr_ready), .wr_data(wr_data),
        .wr_be(wr_be), .rd_valid(rd_valid), .rd_data(rd_data), .rd_last(rd_last), .busy(busy)
    );
endmodule
";

/// The XBUS lists and corpus again, on what the flow *maps* the RDP to: lookup tables,
/// carry cells, flip-flops and DSP48E1s with the registers the mapper
/// moved into them, each simulated by the flow's own model of the
/// primitive. This is the check that the mapping kept the design — a
/// register absorbed into a block with the wrong enable computes
/// something else, and no simulation of the RTL can see it.
///
/// It needs the netlist, which the command line writes:
/// `reticle fpga ip/video/n64_rdp/rtl/n64_rdp.v --top n64_rdp --device
/// xc7a100t-fgg484 --output-dir DIR`, then `RETICLE_RDP_NETLIST=DIR/n64_rdp.v`.
/// Without it the test says so and passes. The netlist has to be the
/// RTL's as it is now: a stale one fails.
///
/// What it does not catch: a primitive whose model here is wrong in the
/// same way as its use, and anything placement, routing or the bitstream
/// do afterwards.
#[cfg(feature = "fpga")]
#[test]
fn the_mapped_netlist_runs_the_corpus() {
    let Some(path) = std::env::var_os("RETICLE_RDP_NETLIST") else {
        println!("skipped: RETICLE_RDP_NETLIST does not name a mapped netlist of the RDP");
        return;
    };
    let netlist = fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{}: {e}", PathBuf::from(&path).display()));
    // Every primitive the netlist instantiates: a line of two spaces, a
    // name in capitals, and its parameters or its instance name.
    let mut names: Vec<String> = netlist
        .lines()
        .filter_map(|l| l.strip_prefix("  "))
        .filter_map(|l| l.split([' ', '#']).next())
        .filter(|n| {
            n.len() > 2
                && n.starts_with(|c: char| c.is_ascii_uppercase())
                && n.chars()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        })
        .map(str::to_owned)
        .collect();
    names.sort();
    names.dedup();
    assert!(names.iter().any(|n| n == "DSP48E1"), "{names:?}");
    println!("primitives: {names:?}");
    // And the pieces the models are themselves made of.
    let models = fs::read_to_string(root().join("src/fpga/devices/xc7_sim.v")).expect("the models");
    for line in models.lines() {
        if let Some(rest) = line.strip_prefix("module xc7_sim_") {
            let name: String = rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            names.push(format!("xc7_sim_{name}"));
        }
    }
    let library =
        reticle::fpga::simulation_source("xc7", &names).expect("models of the primitives");
    let design = design_with_top(
        &[
            ("n64_rdp_mapped.v".to_owned(), netlist),
            ("xc7_sim.v".to_owned(), library),
            ("wrapper.v".to_owned(), MAPPED_WRAPPER.to_owned()),
        ],
        "n64_rdp_mapped",
        &[],
    );
    // The event simulator makes some twenty clocks a second of this
    // netlist, so RETICLE_RDP_CASES may name the cases to run, by a part
    // of their names, with commas between; and a case gets no longer to
    // come to rest than the RTL took for all of it.
    let only = std::env::var("RETICLE_RDP_CASES").ok();
    let selected = |name: &str| {
        only.as_ref()
            .is_none_or(|o| o.split(',').any(|part| name.contains(part)))
    };
    let mut ran = 0;
    if selected("xbus") {
        check_xbus_lists(&design, true);
        println!("xbus: all three DMEM placements agree with the executor");
        ran += 3;
    }
    for case in committed_cases() {
        if !selected(&case.name) {
            continue;
        }
        let (_, _, clocks) = differences_on(Rdp::new(rdp_design()), case, 2_000_000);
        let (wrong, _, mapped) = differences_on(Rdp::with_engine(&design, true), case, clocks);
        assert!(wrong.is_empty(), "{}:\n  {}", case.name, wrong.join("\n  "));
        assert_eq!(
            mapped, clocks,
            "{}: the netlist took other clocks than the RTL",
            case.name
        );
        println!(
            "{}: as the executor's, in the RTL's {clocks} clocks",
            case.name
        );
        ran += 1;
    }
    assert!(ran > 0, "RETICLE_RDP_CASES selected no cases: {only:?}");
    println!("{ran} cases, the executor's on the mapped netlist");
}

/// How many clocks a pixel costs, counted and printed, never asserted:
/// half a 320 by 240 image as one triangle to a 16-bit image — flat,
/// shaded, and textured: point sampled, filtered, and filtered with
/// perspective — with RDRAM answering as the test's model of it does:
/// granted the clock after it is asked, a word a clock.
#[test]
#[ignore = "prints a figure; run with --ignored --nocapture"]
fn clocks_a_pixel() {
    measure_pixel_cost(rdp_design());
}

#[test]
#[ignore = "prints the same cases with parallel texture reads"]
fn clocks_a_pixel_parallel() {
    measure_pixel_cost(parallel_rdp());
}

fn measure_pixel_cost(design: &Design) {
    let op = |n: u64| n << 56;
    // (what, the triangle's attribute bits, mode bits, what the combiner's D is)
    for (what, attrs, modes, d) in [
        ("flat", 0u64, 0u64, 3 << 6 | 3u64),
        ("shaded", 4, 0, 4 << 6 | 4),
        ("textured, point sampled", 2, 1 << 43, 1 << 6 | 1),
        ("textured, filtered", 2, 1 << 43 | 1 << 45, 1 << 6 | 1),
        (
            "textured, filtered, perspective",
            2,
            1 << 43 | 1 << 45 | 1 << 51,
            1 << 6 | 1,
        ),
        (
            "shaded and textured, filtered, perspective",
            6,
            1 << 43 | 1 << 45 | 1 << 51,
            1 << 6 | 1,
        ),
        // Image read and a forced blend with memory by the combiner's alpha.
        (
            "flat, blended with memory",
            0,
            1 << 14 | 1 << 6 | 1 << 22,
            3 << 6 | 3,
        ),
        (
            "textured, filtered, perspective, blended with memory",
            2,
            1 << 43 | 1 << 45 | 1 << 51 | 1 << 14 | 1 << 6 | 1 << 22,
            1 << 6 | 1,
        ),
        // 2-cycle: the two textures mixed by the primitive's alpha, then
        // times SHADE; fog by SHADE's alpha in the first pass and a
        // forced blend with memory in the second.
        (
            "2-cycle, flat",
            0,
            1 << 52 | 1 << 14 | 1 << 6 | 1 << 20,
            3 << 15 | 3 << 9 | 5,
        ),
        (
            "2-cycle, two textures point sampled, shaded, blended",
            6,
            1 << 52 | 1 << 43 | 1 << 42 | 1 << 51 | 1 << 14 | 1 << 6 | 1 << 20,
            1 << 52 | 2 << 28 | 10 << 47 | 2 << 15 | 1 << 9 | 4 << 32 | 4,
        ),
        (
            "2-cycle, two textures filtered, perspective, shaded, blended",
            6,
            1 << 52 | 1 << 43 | 1 << 42 | 1 << 45 | 1 << 51 | 1 << 14 | 1 << 6 | 1 << 20,
            1 << 52 | 2 << 28 | 10 << 47 | 2 << 15 | 1 << 9 | 4 << 32 | 4,
        ),
        // Depth from the triangle, compared and written over a Z-buffer
        // that holds the farthest depth, so that every pixel passes.
        ("flat, depth", 1, 1 << 4 | 1 << 5, 3 << 6 | 3),
        (
            "flat, blended with memory, depth",
            1,
            1 << 14 | 1 << 6 | 1 << 22 | 1 << 4 | 1 << 5,
            3 << 6 | 3,
        ),
        (
            "textured, filtered, perspective, blended with memory, depth",
            3,
            1 << 43 | 1 << 45 | 1 << 51 | 1 << 14 | 1 << 6 | 1 << 22 | 1 << 4 | 1 << 5,
            1 << 6 | 1,
        ),
        (
            "2-cycle, two textures filtered, perspective, shaded, blended, depth",
            7,
            1 << 52
                | 1 << 43
                | 1 << 42
                | 1 << 45
                | 1 << 51
                | 1 << 14
                | 1 << 6
                | 1 << 20
                | 1 << 4
                | 1 << 5,
            1 << 52 | 2 << 28 | 10 << 47 | 2 << 15 | 1 << 9 | 4 << 32 | 4,
        ),
    ] {
        let mut list = vec![
            op(0x3F) | 2 << 51 | 319 << 32 | 0x10_0000,
            op(0x3E) | 0x8_0000,
            op(0x2D) | (320 << 2) << 12 | (240 << 2),
            op(0x2F) | 3 << 38 | 3 << 36 | modes,
            op(0x3A) | 0x8040_20FF,
            op(0x35) | 2 << 51 | 8 << 41 | 5 << 14 | 5 << 4,
            op(0x32) | (31 << 2) << 12 | (31 << 2),
            op(0x35) | 2 << 51 | 8 << 41 | 1 << 24 | 5 << 14 | 5 << 4,
            op(0x32) | 1 << 24 | (31 << 2) << 12 | (31 << 2),
            // PRIMITIVE, SHADE or TEX0 as D.
            op(0x3C) | d,
            // Left major: upright at 0, the other edge 4/3 of a pixel a line.
            op(0x08 | attrs) | 1 << 55 | 960 << 32 | 960 << 16,
            0,
            0,
            0x1_5555,
        ];
        if attrs & 4 != 0 {
            list.extend([
                0x0010_0020_0030_00FF,
                0,
                0,
                0x8000_4000_2000_0000,
                0,
                0,
                0,
                0,
            ]);
        }
        if attrs & 2 != 0 {
            // S and T half a texel a pixel and a line; W a half.
            list.extend([
                0x0000_0000_4000_0000,
                0x0010_0000_0000_0000,
                0,
                0,
                0,
                0x0000_0010_0000_0000,
                0,
                0,
            ]);
        }
        if attrs & 1 != 0 {
            // A depth of a quarter of the range, deeper by a unit a pixel.
            list.extend([0x2000_0000_0000_2000, 0x0000_2000_0000_0000]);
        }
        list.push(op(0x29));
        let mut r = Rdp::new(design);
        for w in 0..320 * 240 {
            r.mem.insert(0x4_0000 + w, 0xFFFC);
        }
        for (i, w) in list.iter().enumerate() {
            for half in 0..4u32 {
                let word = (w >> (48 - 16 * half)) as u32 & 0xFFFF;
                r.mem.insert(0x1000 + 4 * i as u32 + half, word);
            }
        }
        r.port(false, 0, Some(0x2000));
        r.port(false, 1, Some(0x2000 + 8 * list.len() as u32));
        assert!(r.settle(10_000_000));
        let pixels = r.mem.keys().filter(|&&w| w >= 0x8_0000).count() as u32;
        println!(
            "{what}: {pixels} pixels in {} clocks, {:.2} clocks a pixel; at 62.5 MHz {:.1} million pixels a second",
            r.clocks,
            r.clocks as f64 / f64::from(pixels),
            62.5 * f64::from(pixels) / r.clocks as f64
        );
    }
}

/// A fourteen-word triangle followed by SYNC_FULL. Put END inside it
/// first, and make both a row boundary and the last coefficient cut
/// bursts short. Pause at the first beat after a decoded word.
#[test]
fn triangle_reads_stop_at_end_and_before_the_next_command() {
    let mut r = Rdp::new(rdp_design());
    r.mem.insert(0x3e8 / 2, 0x0d00);
    r.mem.insert(0x458 / 2, 0x2900);
    r.port(false, 0, Some(0x3e8));
    let mut grants = Vec::new();
    let mut paused = false;
    for end in [0x410, 0x460] {
        r.port(false, 1, Some(end));
        for _ in 0..400 {
            if matches!(r.state, RamState::Granted) {
                grants.push((2 * r.get("cmd_addr"), r.get("cmd_len") + 1));
                assert_eq!(r.get("cmd_we"), 0);
                assert_eq!(r.get("cmd_nine"), 0);
            }
            if let RamState::Read {
                addr,
                left: 12,
                wait: 0,
                nine,
            } = r.state
                && !paused
            {
                r.state = RamState::Read {
                    addr,
                    left: 12,
                    wait: 3,
                    nine,
                };
                paused = true;
            }
            r.clock();
            if r.get("busy") == 0 {
                break;
            }
        }
        assert_eq!(r.get("busy"), 0);
        assert_eq!(r.port(false, 2, None), end);
        assert_eq!(r.get("irq"), u64::from(end == 0x460));
    }
    assert!(paused);
    assert_eq!(
        grants,
        [
            (0x3e8, 4),
            (0x3f0, 8),
            (0x400, 8),
            (0x410, 8),
            (0x420, 16),
            (0x440, 12),
            (0x458, 4)
        ]
    );
}

/// The producer can wrap its command buffer while the previous tail is
/// unread. The interrupt is in that tail. Only the second list writes
/// fill colour, and the second END extends it while still queued.
#[test]
fn an_rdram_list_can_queue_behind_an_unfinished_transfer() {
    for rsp in [false, true] {
        let mut r = Rdp::new(rdp_design());
        r.mem.insert(0x2a8 / 2, 0x2900);
        r.mem.insert(0x108 / 2, 0x3700);
        r.mem.insert(0x10c / 2, 0x1234);
        r.mem.insert(0x10e / 2, 0x5678);
        r.port(rsp, 0, Some(0x200));
        r.port(rsp, 1, Some(0x2b0));
        r.port(rsp, 0, Some(0x100));
        r.port(rsp, 1, Some(0x108));
        r.port(rsp, 0, Some(0x800));
        r.port(rsp, 1, Some(0x110));
        assert_eq!(r.port(rsp, 0, None), 0x100);
        assert_eq!(r.port(rsp, 1, None), 0x110);
        assert_eq!(r.port(rsp, 3, None) & 0x600, 0x600);
        if rsp {
            // A pause after both writes must preserve both transfers.
            r.port(false, 3, Some(8));
            assert!(r.settle(100));
            assert_eq!(r.port(false, 3, None) & 0x602, 0x602);
            let here = r.port(false, 2, None);
            assert!((0x200..0x2b0).contains(&here));
            r.port(false, 3, Some(4));
        }
        assert!(r.settle(500));
        assert_eq!(r.port(rsp, 2, None), 0x110);
        assert_eq!(r.port(rsp, 3, None) & 0x600, 0);
        assert_eq!(r.get("irq"), 1);
        assert_eq!(r.get("fill"), 0x1234_5678);
    }
}

/// Replacing a partially read instruction must drain the original
/// response, even if START/END land during its request or decode.
#[test]
fn replacing_a_list_during_a_triangle_fetch_discards_old_beats() {
    for delay in 0..21 {
        let mut r = Rdp::new(rdp_design());
        r.mem.insert(0x1f8 / 2, 0x0f00);
        r.mem.insert(0x1800 / 2, 0x2900);
        r.port(false, 0, Some(0x1f8));
        r.port(false, 1, Some(0x2a8));
        r.port(false, 0, Some(0x1800));
        for _ in 0..50 {
            if r.get("cmd_valid") == 1 && r.get("cmd_len") == 15 {
                break;
            }
            r.clock();
        }
        assert_eq!(r.get("cmd_valid"), 1);
        assert_eq!(r.get("cmd_len"), 15);
        for _ in 0..delay {
            r.clock();
        }
        r.port(false, 3, Some(8)); // FREEZE permits explicit replacement.
        r.port(false, 1, Some(0x1808));
        r.port(false, 3, Some(4));
        assert!(r.settle(100));
        assert_eq!(r.port(false, 2, None), 0x1808, "delay {delay}");
        assert_eq!(r.get("irq"), 1, "delay {delay}");
    }
}

/// Prime the interpolators with opaque red. With no new shade words,
/// a rectangle sees zero in the combiner and zero shade alpha in the
/// blender. The latter leaves the green destination intact.
#[test]
fn a_rectangle_does_not_inherit_shade_from_a_triangle() {
    let mut r = Rdp::new(rdp_design());
    let op = |n: u64| n << 56;
    let pass = |d: u64| {
        op(0x3c) | 15 << 37 | 31 << 32 | 15 << 24 | 7 << 21 | 7 << 18 | d << 6 | 7 << 3 | d
    };
    let list = [
        op(0x3f) | 2 << 51 | 3 << 32 | 0x4000,
        op(0x2d) | 16 << 12 | 12,
        op(0x2f) | 3 << 38,
        pass(4), // SHADE
        op(0x0c) | 1 << 55 | 4 << 32 | 4 << 16,
        4 << 48,
        0,
        4 << 48,
        0x00ff_0000_0000_00ff,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        op(0x36) | 16 << 44 | 8 << 32 | 4,
        pass(3), // PRIMITIVE
        op(0x3a) | 0xff00_00ff,
        // Force a blend of the primitive and memory by SHADE alpha.
        op(0x2f) | 3 << 38 | 2 << 26 | 1 << 22 | 1 << 14 | 1 << 6,
        op(0x36) | 16 << 44 | 12 << 32 | 8,
        op(0x29),
    ];
    for (i, word) in list.iter().enumerate() {
        for k in 0..4 {
            r.mem
                .insert(4 * i as u32 + k, (word >> (48 - 16 * k)) as u32 & 0xffff);
        }
    }
    for i in 0..12 {
        r.mem.insert(0x2000 + i, 0x3_07c1);
    }
    r.port(false, 0, Some(0));
    r.port(false, 1, Some(8 * list.len() as u32));
    assert!(r.settle(1000));
    assert_eq!(r.get("irq"), 1);
    for x in 0..4 {
        assert_eq!(r.mem[&(0x2000 + x)] & 0xfffe, 0xf800);
        assert_eq!(r.mem[&(0x2004 + x)] & 0xfffe, 0);
        assert_eq!(r.mem[&(0x2008 + x)] & 0xfffe, 0x07c0);
    }
}

/// Four rows at a nonzero base. Eight 32-bit texels consume two
/// 64-bit words in each half. The odd rows swap pairs of texels.
/// Cross a memory row and pause the input in the middle of a word.
#[test]
fn rgba32_uses_the_full_tile_pitch_in_both_halves() {
    for block in [false, true] {
        for offset in [0, 1] {
            let mut r = Rdp::new(rdp_design());
            let op = |n: u64| n << 56;
            let list = [
                op(0x3d) | 3 << 51 | 7 << 32 | (0x43fc + offset),
                op(0x35) | 3 << 51 | if block { 0 } else { 2 << 41 } | 5 << 32,
                if block {
                    op(0x33) | 31 << 12 | 512
                } else {
                    op(0x34) | 28 << 12 | 12
                },
                op(0x29),
            ];
            for (i, word) in list.into_iter().enumerate() {
                for k in 0..4 {
                    r.mem.insert(
                        0x1000 + 4 * i as u32 + k,
                        (word >> (48 - 16 * k)) as u32 & 0xffff,
                    );
                }
            }
            for i in 0..65u32 {
                r.mem.insert(0x21fe + i, ((2 * i) << 8) | (2 * i + 1));
            }
            r.port(false, 0, Some(0x2000));
            r.port(false, 1, Some(0x2020));
            let mut paused = false;
            for _ in 0..800 {
                if let RamState::Read {
                    addr: 0x2201,
                    left,
                    wait: 0,
                    nine,
                } = r.state
                    && !paused
                {
                    r.state = RamState::Read {
                        addr: 0x2201,
                        left,
                        wait: 4,
                        nine,
                    };
                    paused = true;
                }
                r.clock();
                if r.get("irq") != 0 {
                    break;
                }
            }
            assert_eq!(r.get("irq"), 1);
            assert!(paused);
            // The four commands, row split and input pause fit in
            // 148 clocks when aligned. Replaying all 128 bytes from
            // the FIFO takes over 280 clocks.
            if offset == 0 {
                assert!(r.clocks < 180, "aligned load took {} clocks", r.clocks);
            }
            for y in 0..4 {
                for x in 0..8 {
                    let index = 5 * 4 + y * 8 + (x ^ ((y & 1) * 2));
                    r.set("ss_tmem_addr", index, 10);
                    r.clock();
                    let b = (y * 8 + x) * 4 + offset;
                    let pixel = b << 24 | (b + 1) << 16 | (b + 2) << 8 | (b + 3);
                    let got = r.get("ss_tmem_rd");
                    assert_eq!(
                        got >> 16,
                        pixel,
                        "block {block}, offset {offset}, row {y} x {x}"
                    );
                    assert_eq!(got & 0xffff, pixel & 0xffff, "palette copy");
                }
            }
        }
    }
}

/// Grant up to three reads before the first beat comes back. A short
/// burst at either end and back-to-back returns test both counters.
/// Repeat from a save with a grant pending and one word returned.
#[test]
fn texture_loads_accept_ordered_bursts_without_a_gap() {
    let mut r = Rdp::new(rdp_design());
    let op = |n: u64| n << 56;
    let list = [
        op(0x3d) | 3 << 51 | 7 << 32 | 0x43fc,
        op(0x35) | 3 << 51 | 5 << 32,
        op(0x33) | 31 << 12 | 512,
        op(0x29),
    ];
    for (i, word) in list.into_iter().enumerate() {
        for k in 0..4 {
            r.mem.insert(
                0x1000 + 4 * i as u32 + k,
                (word >> (48 - 16 * k)) as u32 & 0xffff,
            );
        }
    }
    r.port(false, 0, Some(0x2000));
    r.port(false, 1, Some(0x2020));
    for _ in 0..100 {
        if r.get("cmd_valid") != 0 && r.get("cmd_addr") == 0x21fe {
            break;
        }
        r.clock();
    }
    assert!(matches!(r.state, RamState::Idle));
    let command = |r: &mut Rdp, addr, len| {
        assert_eq!(r.get("cmd_valid"), 1);
        assert_eq!(r.get("cmd_we"), 0);
        assert_eq!(r.get("cmd_nine"), 0);
        assert_eq!(r.get("cmd_addr"), addr);
        assert_eq!(r.get("cmd_len") + 1, len);
    };
    for (addr, len) in [(0x21fe, 2), (0x2200, 16), (0x2210, 16)] {
        command(&mut r, addr, len);
        r.beats(false, false, None);
        command(&mut r, addr, len);
        r.beats(true, false, None);
    }
    let data = |i: u32| {
        Some((
            ((i * 2) << 8) | (i * 2 + 1),
            matches!(i, 1 | 17 | 33 | 49 | 63),
        ))
    };
    r.beats(false, false, data(0));
    let ss = SaveState::of(&r);
    let saved = ss.save(&mut r);
    for replay in [false, true] {
        if replay {
            ss.restore(&mut r, &saved);
        }
        for i in 1..64 {
            match i {
                1..=4 => command(&mut r, 0x2220, 16),
                5..=23 => command(&mut r, 0x2230, 14),
                _ => assert_eq!(r.get("cmd_valid"), 0),
            }
            r.beats(i == 4 || i == 23, false, data(i));
        }
        assert!(r.settle(120));
        for y in 0..4 {
            for x in 0..8 {
                let index = 5 * 4 + y * 8 + (x ^ ((y & 1) * 2));
                r.set("ss_tmem_addr", index, 10);
                r.clock();
                let b = (y * 8 + x) * 4;
                let pixel = b << 24 | (b + 1) << 16 | (b + 2) << 8 | (b + 3);
                let got = r.get("ss_tmem_rd");
                assert_eq!(got >> 16, pixel, "row {y} x {x}, replay {replay}");
                assert_eq!(got & 0xffff, pixel & 0xffff, "palette copy");
            }
        }
    }
}

fn row_pixel(i: u32) -> u32 {
    ((i & 3) << 16) | ((i * 0x18d2) & 0xfffe) | ((i >> 2) & 1)
}

fn flat_row(base: u32, width: u32) -> Rdp<'static> {
    let edge = u64::from(width) * 4;
    let mut r = Rdp::new(rdp_design());
    let op = |n: u64| n << 56;
    let list = [
        op(0x3f) | 2 << 51 | (u64::from(width) - 1) << 32 | u64::from(base) << 1,
        op(0x2d) | edge << 12 | 4,
        op(0x3c) | 15 << 37 | 31 << 32 | 15 << 24 | 7 << 21 | 7 << 18 | 3 << 6 | 3,
        op(0x3a) | 0x80,
        op(0x2f) | 3 << 38 | 1 << 22 | 1 << 14 | 3 << 8 | 1 << 6,
        op(0x36) | edge << 44 | 4 << 32,
        op(0x29),
    ];
    for (i, word) in list.into_iter().enumerate() {
        for k in 0..4 {
            r.mem.insert(
                0x1000 + 4 * i as u32 + k,
                (word >> (48 - 16 * k)) as u32 & 0xffff,
            );
        }
    }
    for i in 0..=width {
        r.mem.insert(base + i, row_pixel(i));
    }
    r.port(false, 0, Some(0x2000));
    r.port(false, 1, Some(0x2000 + 8 * list.len() as u32));
    r
}

/// Blend half black over a row of distinct colours with coverage SAVE.
/// The first piece crosses a memory row. Pause on each input beat to
/// catch a pipeline that runs on through a gap. Only the final piece
/// needs the hidden bits, for the carry into a later primitive.
#[test]
fn a_flat_blend_preserves_coverage_and_launches_on_colour_beats() {
    for pause in 0..=41 {
        let base = 0x31f8;
        let mut r = flat_row(base, 40);
        let mut paused = false;
        let mut reads = 0;
        let mut writes = 0;
        for _ in 0..500 {
            if matches!(r.state, RamState::Granted) && r.get("cmd_addr") >= u64::from(base) {
                let addr = r.get("cmd_addr") as u32;
                if r.get("cmd_we") == 1 {
                    assert_eq!(r.get("cmd_nine"), 0);
                    writes += 1;
                } else {
                    assert_eq!(r.get("cmd_nine"), u64::from(addr >= base + 32));
                    reads += 1;
                }
            }
            if let RamState::Read {
                addr,
                left,
                wait: 0,
                nine,
            } = r.state
                && addr == base + pause
                && !paused
            {
                r.state = RamState::Read {
                    addr,
                    left,
                    wait: 6,
                    nine,
                };
                paused = true;
            }
            r.clock();
            if r.get("irq") != 0 {
                break;
            }
        }
        assert_eq!(r.get("irq"), 1);
        assert_eq!((reads, writes), (4, 4));
        // The last read is outside the covered span. Its write
        // must stay masked off.
        assert_eq!(paused, pause < 41);
        assert_eq!(r.mem[&(base + 40)], row_pixel(40));
        // At most 218 clocks plus one six-clock stall. Waiting
        // for the whole piece before launch costs 41 more clocks.
        assert!(r.clocks <= 224, "{} clocks", r.clocks);
        for i in 0..40 {
            let old = row_pixel(i);
            let expected = (old & 0x3_0001) | ((old & 0xf7bc) >> 1);
            assert_eq!(r.mem[&(base + i)], expected, "pixel {i} pause {pause}");
        }
    }
}

/// Return each new piece before, during or after the preceding write.
/// The ordinary responder serialises bursts and cannot catch overwriting
/// an output held under backpressure, or using a colour before it arrives.
#[test]
fn a_flat_blend_can_read_and_write_at_independent_rates() {
    let base = 0x3200;
    for (grant, start, input, output) in [
        (1, 0, 1, 1),
        (24, 0, 1, 1),
        (1, 25, 1, 1),
        (3, 4, 2, 3),
        (2, 1, 4, 1),
        (2, 2, 1, 4),
    ] {
        let mut r = flat_row(base, 64);
        // Let the ordinary responder fetch the list and first piece.
        for _ in 0..200 {
            if matches!(r.state, RamState::Granted) && r.get("cmd_addr") >= u64::from(base) {
                break;
            }
            r.clock();
        }
        assert_eq!(r.get("cmd_addr"), u64::from(base));
        r.clock();
        // Each subsequent full piece is requested before its predecessor's write.
        for piece in 1..4 {
            for _ in 0..100 {
                if matches!(r.state, RamState::Granted) {
                    break;
                }
                r.clock();
            }
            let next = base + piece * 16;
            assert!(matches!(r.state, RamState::Granted));
            assert_eq!(r.get("cmd_we"), 0);
            assert_eq!(r.get("cmd_addr"), u64::from(next));
            assert_eq!(r.get("cmd_len"), 15);
            assert_eq!(r.get("cmd_nine"), 0);
            r.clock();
            r.state = RamState::Idle;
            let mut sent = 0;
            let mut taken = 0;
            for t in 0..128 {
                if t <= grant {
                    assert_eq!(r.get("cmd_valid"), 1);
                    assert_eq!(r.get("cmd_we"), 1);
                    assert_eq!(r.get("cmd_addr"), u64::from(next - 16));
                    assert_eq!(r.get("cmd_len"), 15);
                    assert_eq!(r.get("cmd_nine"), 0);
                }
                let data = if sent < 16 && t >= start && (t - start) % input == 0 {
                    let colour = r.mem[&(next + sent)] & 0xffff;
                    sent += 1;
                    Some((colour, sent == 16))
                } else {
                    None
                };
                let take = t > grant && taken < 16 && (t - grant - 1) % output == 0;
                if t > grant && taken < 16 {
                    assert_eq!(r.get("wr_valid"), 1);
                    assert_eq!(r.get("wr_be"), 3);
                    let addr = next - 16 + taken;
                    let old = r.mem[&addr];
                    let word = r.get("wr_data") as u32 & 0xffff;
                    assert_eq!(
                        word,
                        (old & 1) | ((old & 0xf7bc) >> 1),
                        "output {addr:x} at {t}"
                    );
                    if take {
                        r.mem.insert(addr, (old & 0x3_0000) | word);
                        taken += 1;
                    }
                }
                r.beats(t == grant, take, data);
                if sent == 16 && taken == 16 {
                    break;
                }
            }
            assert_eq!((sent, taken), (16, 16));
        }
        assert!(r.settle(200));
        assert_eq!(r.get("irq"), 1);
        for i in 0..64 {
            let old = row_pixel(i);
            assert_eq!(r.mem[&(base + i)], (old & 0x3_0001) | ((old & 0xf7bc) >> 1));
        }
        assert_eq!(r.mem[&(base + 64)], row_pixel(64));
    }
}

/// One full piece, with two filtered textures, TEX1 lookahead, the
/// alpha-compare ghost and a depth and colour read. Stop on the first
/// request for depth, before the port has granted it.
fn textured_piece(mid: bool) -> Rdp<'static> {
    filtered_row(rdp_design(), mid, true, false)
}

fn filtered_row(design: &Design, mid: bool, ghost: bool, rgba32: bool) -> Rdp<'_> {
    let op = |n: u64| n << 56;
    let width = if rgba32 { 8_u64 } else { 16 };
    let list = [
        op(0x3f) | (2 + u64::from(rgba32)) << 51 | (width - 1) << 32 | 0x6000,
        op(0x3e) | 0x8000,
        op(0x2d) | (width << 2) << 12 | 4,
        op(0x3d) | 2 << 51 | 31 << 32 | 0x4000,
        op(0x35) | 2 << 51 | 7 << 24,
        op(0x33) | 7 << 24 | 31 << 12,
        op(0x35) | 2 << 51 | 4 << 41 | 4 << 4,
        op(0x35) | 2 << 51 | 4 << 41 | 4 << 32 | 1 << 24 | 4 << 4,
        op(0x2e) | 0x1000 << 16 | 8,
        op(0x3a) | 0x1234_5660,
        op(0x3b) | 0x80c0_40ff,
        op(0x2f)
            | 1 << 52
            | 1 << 45
            | u64::from(mid) << 44
            | 1 << 43
            | 1 << 42
            | 3 << 38
            | 3 << 36
            | 2 << 8
            | 0x74
            | u64::from(ghost),
        op(0x3c) | 1 << 52 | 10 << 47 | 2 << 28 | 2 << 15 | 2 << 9 | 2 << 37 | 5 << 32 | 1 << 6 | 2,
        op(0x24) | (width << 2) << 44 | 4 << 32,
        0x0010_0010_0400_0000,
        op(0x29),
    ];
    let mut r = Rdp::new(design);
    for (i, w) in list.into_iter().enumerate() {
        for k in 0..4 {
            r.mem.insert(
                0x1000 + 4 * i as u32 + k,
                (w >> (48 - 16 * k)) as u32 & 0xffff,
            );
        }
    }
    for i in 0..32 {
        r.mem.insert(0x2000 + i, ((i * 0x197a) & 0xffff) | 1);
        r.mem.insert(0x3000 + i, row_pixel(i));
        r.mem.insert(0x4000 + i, 0xfffc);
    }
    r.port(false, 0, Some(0x2000));
    r.port(false, 1, Some(0x2000 + 8 * list.len() as u32));
    for _ in 0..500 {
        if r.get("cmd_valid") != 0 && r.get("cmd_addr") == 0x4000 {
            assert_eq!(r.get("cmd_len"), width - 1);
            return r;
        }
        r.clock();
    }
    panic!("missing depth read");
}

/// A texture pipeline can go idle well before memory accepts the
/// last result. Hold that beat on each buffer across many clocks.
#[test]
fn sync_full_waits_for_the_last_depth_write() {
    const PIPE_BUSY: u64 = 1 << 5;
    for design in [rdp_design(), parallel_rdp()] {
        let mut r = filtered_row(design, true, false, false);
        for last in [0x300f, 0x400f] {
            for _ in 0..500 {
                assert_eq!(r.get("irq"), 0);
                if matches!(r.state, RamState::Write { addr, left: 1, .. } if addr == last)
                    && r.get("wr_valid") != 0
                {
                    break;
                }
                r.clock();
            }
            assert!(matches!(r.state, RamState::Write { addr, left: 1, .. } if addr == last));
            for _ in 0..64 {
                r.beats(false, false, None);
                assert_eq!(r.get("wr_valid"), 1);
                assert_eq!(r.get("status") & PIPE_BUSY, PIPE_BUSY);
                assert_eq!(r.get("irq"), 0);
            }
            r.clock();
            assert!(matches!(r.state, RamState::Idle));
        }
        assert!(r.settle(100));
        assert_eq!(r.get("irq"), 1);
        assert_eq!(r.get("status") & PIPE_BUSY, 0);
    }
}

/// Let memory catch up with a slow filter, then stall it until every
/// result has arrived. The early burst must write exactly the same
/// pixels, including both halves of each RGBA32 value.
#[test]
fn colour_writes_follow_the_blender_without_overtaking_it() {
    for rgba32 in [false, true] {
        let mut r = filtered_row(rdp_design(), true, false, rgba32);
        for _ in 0..400 {
            if r.get("cmd_valid") == 1 && r.get("cmd_we") == 1 {
                break;
            }
            r.clock();
        }
        assert_eq!(r.get("cmd_addr"), 0x3000);
        assert_eq!(r.get("cmd_len"), 15);
        assert_eq!(r.get("idle_pipe"), 0);
        let ss = SaveState::of(&r);
        let start = ss.save(&mut r);
        assert!(r.settle(500));
        let expected = r.mem.clone();
        ss.restore(&mut r, &start);
        for _ in 0..100 {
            assert_eq!(r.get("cmd_valid"), 1);
            assert_eq!(r.get("cmd_addr"), 0x3000);
            r.beats(false, false, None);
        }
        assert_eq!(r.get("idle_pipe"), 1);
        for _ in 0..200 {
            if matches!(r.state, RamState::Write { .. }) {
                assert_eq!(r.get("wr_valid"), 1);
                let word = (r.get("wr_data"), r.get("wr_be"));
                r.beats(false, false, None);
                assert_eq!(word, (r.get("wr_data"), r.get("wr_be")));
            }
            r.clock();
            if r.get("irq") != 0 {
                break;
            }
        }
        assert_eq!(r.get("irq"), 1);
        assert_eq!(r.mem, expected);
    }
}

/// Even with no response at all, the texture unit can finish the entire
/// piece. Compare the replay, including both buffer images, against the
/// unstalled path. A forgotten queue word or tag changes the next pixel.
#[test]
fn textures_run_a_piece_ahead_of_stalled_depth() {
    for mid in [false, true] {
        let mut r = textured_piece(mid);
        let ss = SaveState::of(&r);
        let start = ss.save(&mut r);
        assert!(r.settle(500));
        assert!(r.mem[&0x3000] != row_pixel(0) && r.mem[&0x4000] != 0xfffc);
        let expected = r.mem.clone();
        ss.restore(&mut r, &start);
        let mut taps = 0;
        for _ in 0..170 {
            taps += r.get("t_v");
            r.beats(false, false, None);
        }
        assert_eq!(taps, 35 * if mid { 4 } else { 3 });
        assert_eq!(r.get("tex_in"), 35);
        assert_eq!(r.get("tex_out"), 0);
        let full = ss.save(&mut r);
        assert!(r.settle(500));
        assert_eq!(r.mem, expected);
        ss.restore(&mut r, &full);
        assert!(r.settle(500));
        assert_eq!(r.mem, expected);
    }
}

/// Allow a colour grant during the depth return, on its last beat,
/// or after it. The ordinary responder cannot grant until a read ends.
/// Stop the colours at each word to exercise a partly drained queue.
#[test]
fn the_colour_read_can_follow_depth_without_a_gap() {
    let mut serial = textured_piece(false);
    assert!(serial.settle(500));
    for grant in [1, 7, 15, 16, 22] {
        let mut r = textured_piece(false);
        r.clock();
        r.clock();
        assert!(matches!(r.state, RamState::Read { addr: 0x4000, .. }));
        r.state = RamState::Idle;
        for t in 0..=grant.max(15) {
            assert_eq!(r.get("cmd_valid"), u64::from(t <= grant));
            if t <= grant {
                assert_eq!(r.get("cmd_we"), 0);
                assert_eq!(r.get("cmd_addr"), 0x3000);
                assert_eq!(r.get("cmd_len"), 15);
                assert_eq!(r.get("cmd_nine"), 1);
            }
            let depth = (t < 16).then(|| (r.mem[&(0x4000 + t)], t == 15));
            r.beats(t == grant, false, depth);
        }
        for i in 0..16 {
            assert_eq!(r.get("cmd_valid"), 0);
            r.beats(false, false, Some((r.mem[&(0x3000 + i)], i == 15)));
            if grant == 7 && i < 15 {
                for _ in 0..6 {
                    r.beats(false, false, None);
                }
            }
        }
        assert!(r.settle(500));
        assert_eq!(r.mem, serial.mem, "colour grant {grant}");
        assert_eq!(r.bursts, serial.bursts);
    }
}

/// A depth rejection masks both colour and depth. One visible pixel
/// anywhere in the piece still requires both bursts.
#[test]
fn an_occluded_piece_sends_no_write_commands() {
    for visible in 0..=16 {
        let mut r = textured_piece(false);
        for i in 0..32 {
            if i != visible || visible == 16 {
                r.mem.insert(0x4000 + i, 0);
            }
        }
        let before = r.mem.clone();
        assert!(r.settle(500));
        if visible == 16 {
            assert_eq!(r.bursts, [0; 17]);
            assert_eq!(r.mem, before);
        } else {
            assert_eq!(r.bursts[16], 2, "pixel {visible}");
            assert_ne!(r.mem[&(0x4000 + visible)], 0xfffc);
            for i in 0..16 {
                if i != visible {
                    assert_eq!(r.mem[&(0x4000 + i)], 0);
                    assert_eq!(r.mem[&(0x3000 + i)], before[&(0x3000 + i)]);
                }
            }
        }
    }
}

/// Run a texture load and an image-reading, depth-tested rectangle.
/// Check each command on the port, including reads of zero-filled memory
/// where an unnecessary second burst is invisible in the picture.
#[test]
fn only_depth_and_16_bit_image_reads_ask_for_the_ninth_bits() {
    for size in [2u64, 3] {
        let mut r = Rdp::new(rdp_design());
        let op = |n: u64| n << 56;
        let list = [
            op(0x3d) | 2 << 51 | 7 << 32 | 0x4000, // texture
            op(0x35) | 2 << 51 | 2 << 41,
            op(0x34) | 28 << 12,                      // load eight texels
            op(0x3f) | size << 51 | 7 << 32 | 0x6000, // colour
            op(0x3e) | 0x8000,                        // depth
            op(0x2d) | 32 << 12 | 4,
            op(0x2f) | 1 << 6 | 1 << 4 | 1 << 2,
            op(0x36) | 32 << 44 | 4 << 32,
            op(0x29),
        ];
        for (i, word) in list.into_iter().enumerate() {
            for k in 0..4 {
                r.mem.insert(
                    0x1000 + 4 * i as u32 + k,
                    (word >> (48 - 16 * k)) as u32 & 0xffff,
                );
            }
        }
        r.port(false, 0, Some(0x2000));
        r.port(false, 1, Some(0x2000 + 8 * list.len() as u32));
        let mut read = [false; 4];
        for _ in 0..2000 {
            if matches!(r.state, RamState::Granted) && r.get("cmd_we") == 0 {
                let region = (r.get("cmd_addr") >> 12) as usize;
                assert!((1..=4).contains(&region));
                read[region - 1] = true;
                assert_eq!(
                    r.get("cmd_nine"),
                    u64::from(region == 4 || (region == 3 && size == 2)),
                    "region {region}, image size {size}"
                );
            }
            r.clock();
            if r.get("irq") != 0 {
                break;
            }
        }
        assert_eq!(r.get("irq"), 1);
        assert_eq!(read, [true; 4]);
    }
}

#[test]
fn the_flag_is_cleared_by_mi_and_the_rsp_reaches_the_registers() {
    let mut r = Rdp::new(rdp_design());
    // A list of one SYNC_FULL.
    for half in 0..4u32 {
        r.mem
            .insert(0x1000 + half, if half == 0 { 0x2900 } else { 0 });
    }
    r.port(true, 0, Some(0x2000));
    r.port(false, 1, Some(0x2008));
    assert!(r.settle(1000));
    assert_eq!(r.get("irq"), 1);
    assert_eq!(r.port(true, 2, None), 0x2008, "the RSP reads CURRENT");
    r.set("dp_clear", 1, 1);
    r.clock();
    r.set("dp_clear", 0, 1);
    r.clock();
    assert_eq!(r.get("irq"), 0);

    // Both ports asking in the same cycle: the processor's is answered
    // first and the RSP's after, each with its own register.
    r.set("reg_req", 1, 1);
    r.set("reg_we", 0, 1);
    r.set("reg_addr", 1, 18);
    r.set("dp_req", 1, 1);
    r.set("dp_we", 0, 1);
    r.set("dp_addr", 0, 3);
    let mut seen = Vec::new();
    for _ in 0..6 {
        if r.get("reg_ready") == 1 {
            seen.push(("processor", r.get("reg_rdata")));
            r.clock();
            r.set("reg_req", 0, 1);
            continue;
        }
        if r.get("dp_ready") == 1 {
            seen.push(("rsp", r.get("dp_rdata")));
            r.clock();
            r.set("dp_req", 0, 1);
            continue;
        }
        r.clock();
    }
    assert_eq!(seen, [("processor", 0x2008), ("rsp", 0x2000)]);
}

// The RSP answers two clocks after it gets a turn at DMEM. Make it wait
// for that turn too, with a different delay on successive addresses.
fn xbus_request(r: &mut Rdp, current: u32) -> u32 {
    let addr = (current & 0xfff) >> 3;
    let limit = r.clocks + 1000;
    while r.get("xbus_req") == 0 {
        assert!(r.clocks < limit, "no XBUS request for {current:#x}");
        // A fill can write the framebuffer while the list runs. It has
        // no cause to read RDRAM, even at a wrap or between requests.
        assert!(r.get("cmd_valid") == 0 || r.get("cmd_we") == 1);
        r.clock();
    }
    for _ in 0..2 + addr % 7 {
        assert_eq!(r.get("busy"), 1);
        assert_eq!(r.get("xbus_req"), 1, "request withdrawn before ready");
        assert_eq!(r.get("xbus_addr"), u64::from(addr));
        assert_eq!(r.get("cmd_valid"), 0);
        r.clock();
    }
    assert_eq!(r.port(false, 2, None), current, "CURRENT before ready");
    assert_eq!(r.port(true, 3, None), 0xa9, "STATUS before SYNC_FULL");
    assert_eq!(r.get("irq"), 0);
    assert_eq!(r.get("xbus_req"), 1);
    assert_eq!(r.get("xbus_addr"), u64::from(addr));
    r.get("xbus_addr") as u32 * 8
}

fn xbus_answer(r: &mut Rdp, word: u64) {
    r.set("xbus_data", word, 64);
    r.set("xbus_ready", 1, 1);
    assert_eq!(r.get("xbus_req"), 1, "request held through ready");
    r.clock();
    r.set("xbus_ready", 0, 1);
    r.set("xbus_data", 0, 64);
    assert_eq!(r.get("xbus_req"), 0);
}

/// The three list placements in the executor's
/// `a_list_runs_from_dmem_and_off_its_end`. On the board all three
/// timed out at 0xa9 because the RDP fetched from RDRAM instead.
#[test]
fn xbus_lists_run_from_dmem_and_wrap() {
    check_xbus_lists(rdp_design(), false);
}

fn check_xbus_lists(design: &Design, mapped: bool) {
    use n64::machine::Machine;
    use n64::rsp::Host;

    const FB: u32 = 0x1000;
    let list: [u64; 7] = [
        0x3f10_0007_0000_0000 | u64::from(FB), // 8 pixels wide, RGBA16
        0x2d00_0000_0001_c01c,                 // scissor to (7,7)
        0x2f30_0000_0000_0000,                 // fill mode
        0x3700_0000_07c1_07c1,                 // fill colour
        0x3601_c01c_0000_0000,                 // fill rectangle to (7,7)
        0x2700_0000_0000_0000,                 // SYNC_PIPE
        0x2900_0000_0000_0000,                 // SYNC_FULL
    ];
    let len = 8 * list.len() as u32;
    for start in [0, 0x1000 - len, 0xff0] {
        let mut r = Rdp::with_engine(design, mapped);
        let mut bus = Machine::with_rdram(&[], 0x2000).bus;
        for (i, byte) in list.iter().flat_map(|w| w.to_be_bytes()).enumerate() {
            bus.set_dmem(start + i as u32, byte);
        }
        for (reg, value) in [(3, 2), (0, start), (1, start + len)] {
            bus.set_cop0(8 + reg, value);
            r.port(true, reg, Some(value));
        }
        for current in (start..start + len).step_by(8) {
            let at = xbus_request(&mut r, current);
            let word = u64::from(bus.spmem_word(at)) << 32 | u64::from(bus.spmem_word(at + 4));
            xbus_answer(&mut r, word);
        }
        assert!(r.settle(100), "from {start:#x}: list did not finish");
        assert_eq!(r.get("irq"), 1, "SYNC_FULL from {start:#x}");
        assert_eq!(r.port(false, 3, None), 0x81, "STATUS from {start:#x}");
        assert_eq!(r.port(false, 2, None), start + len, "unwrapped CURRENT");
        for reg in 0..4 {
            assert_eq!(r.port(true, reg, None), bus.rdp.read(reg), "register {reg}");
        }
        // Exactly seven rows survive the scissor. The framebuffer still
        // goes to RDRAM, including both ninth bits of each word.
        assert_eq!(r.mem.len(), 56);
        for addr in (FB..FB + 112).step_by(2) {
            let word = u32::from(bus.rdram_byte(addr)) << 8 | u32::from(bus.rdram_byte(addr + 1));
            let ninth = u32::from(bus.rdp.ninth(addr)) << 1 | u32::from(bus.rdp.ninth(addr + 1));
            assert_eq!(r.mem[&(addr / 2)], ninth << 16 | word, "at {addr:#x}");
        }
    }
}

#[test]
fn xbus_can_be_cleared_between_lists() {
    let mut r = Rdp::new(rdp_design());
    r.port(false, 3, Some(2));
    r.port(false, 0, Some(0xff8));
    r.port(false, 1, Some(0x1000));
    // An uncontended RSP read answers two cycles after the grant.
    for _ in 0..2 {
        assert_eq!(r.get("xbus_req"), 1);
        assert_eq!(r.get("xbus_addr"), 0x1ff);
        r.clock();
    }
    xbus_answer(&mut r, 0x2900_0000_0000_0000);
    assert!(r.settle(100));
    assert_eq!(r.get("irq"), 1);
    r.set("dp_clear", 1, 1);
    r.clock();
    r.set("dp_clear", 0, 1);
    assert_eq!(r.get("irq"), 0);

    // A second SYNC_FULL at CURRENT in RDRAM. Stop answering XBUS.
    r.mem.insert(0x1000 / 2, 0x2900);
    r.port(false, 3, Some(1));
    r.port(false, 1, Some(0x1008));
    assert!(r.settle(100));
    assert_eq!(r.get("irq"), 1);
    assert_eq!(r.port(false, 2, None), 0x1008);
    assert_eq!(r.port(false, 3, None), 0x80);
}

#[test]
fn xbus_stalled_fetch_survives_restore_and_list_replacement() {
    const SYNC_FULL: u64 = 0x2900_0000_0000_0000;
    let mut r = Rdp::new(rdp_design());
    let ss = SaveState::of(&r);
    r.port(false, 3, Some(2));
    r.port(false, 0, Some(0xff8));
    r.port(false, 1, Some(0x1000));
    xbus_request(&mut r, 0xff8);
    let pending = ss.save(&mut r);
    xbus_answer(&mut r, SYNC_FULL);
    assert!(r.settle(100));
    assert_eq!(r.get("irq"), 1);

    ss.restore(&mut r, &pending);
    assert_eq!(r.get("xbus_req"), 1);
    xbus_request(&mut r, 0xff8);
    // The replacement has a different address and must ignore the old
    // SYNC_FULL. CURRENT already belongs to the new list.
    r.port(true, 0, Some(0x123450));
    r.port(true, 1, Some(0x123460));
    assert_eq!(r.port(false, 2, None), 0x123450);
    assert_eq!(r.get("xbus_addr"), 0x1ff);
    xbus_answer(&mut r, SYNC_FULL);
    xbus_request(&mut r, 0x123450);
    r.port(false, 3, Some(8)); // freeze after this word
    xbus_answer(&mut r, 0);
    assert!(r.settle(100));
    assert_eq!(r.port(false, 2, None), 0x123458);
    assert_eq!(r.get("xbus_req"), 0);
    r.port(false, 3, Some(4 | 32)); // thaw and flush the remaining word
    assert!(r.settle(100));
    assert_eq!(r.port(false, 2, None), 0x123460);
    assert_eq!(r.get("xbus_req"), 0);
    assert_eq!(r.get("irq"), 0);
}

// ---------------------------------------------------------------------------
// Save-state round-trip
// ---------------------------------------------------------------------------

/// One addressed memory save port: its four nets and its shape.
struct MemPort {
    addr: NetHandle,
    we: NetHandle,
    wd: NetHandle,
    rd: NetHandle,
    addr_bits: u32,
    depth: u64,
    data_bits: u32,
}

/// The save ports of `n64_rdp`, gathered for the round-trip test: the
/// scalar vector `ss_o`/`ss_i`/`ss_we`, and the four addressed memory
/// ports — TMEM's six banks, the tile descriptors, the per-piece buffers
/// and the texture results.
struct SaveState {
    o: NetHandle,
    i: NetHandle,
    we: NetHandle,
    mems: Vec<(&'static str, MemPort)>,
}

/// What a save captured: the scalar vector, each memory word for word, and
/// the modelled RDRAM (its FSM phase and its contents), so that a restore
/// reproduces the whole environment the free-run saw.
struct Snapshot {
    scalar: Logic,
    mems: Vec<Vec<Logic>>,
    ram_state: RamState,
    ram_mem: HashMap<u32, u32>,
}

impl SaveState {
    fn of(r: &Rdp) -> SaveState {
        let n = |s: &str| r.net(s);
        let mem = |p: &str, addr_bits, depth, data_bits| {
            (
                "",
                MemPort {
                    addr: n(&format!("ss_{p}_addr")),
                    we: n(&format!("ss_{p}_we")),
                    wd: n(&format!("ss_{p}_wd")),
                    rd: n(&format!("ss_{p}_rd")),
                    addr_bits,
                    depth,
                    data_bits,
                },
            )
        };
        SaveState {
            o: n("ss_o"),
            i: n("ss_i"),
            we: n("ss_we"),
            mems: vec![
                ("tmem", mem("tmem", 10, 1024, 48).1),
                ("tile", mem("tile", 3, 8, 95).1),
                ("buf", mem("buf", 4, 16, 117).1),
                ("tex", mem("tex", 6, 64, 34).1),
            ],
        }
    }

    /// A save: `ss_o` and every memory word, all read combinationally with
    /// no clock, so the capture is one instant of the stage's state. The
    /// modelled RDRAM is cloned alongside it.
    fn save(&self, r: &mut Rdp) -> Snapshot {
        let scalar = r.sim.get(self.o);
        let mems = self
            .mems
            .iter()
            .map(|(_, p)| {
                (0..p.depth)
                    .map(|idx| {
                        r.sim.set(p.addr, Logic::from_u64(idx, p.addr_bits));
                        r.sim.get(p.rd)
                    })
                    .collect::<Vec<Logic>>()
            })
            .collect();
        Snapshot {
            scalar,
            mems,
            ram_state: r.state,
            ram_mem: r.mem.clone(),
        }
    }

    /// Streams one memory back, its write port held high across the pass.
    /// `ss_we` must already be high so the stage stands frozen; its own
    /// writes of the memory are off while it is.
    fn stream(&self, r: &mut Rdp, p: &MemPort, words: &[Logic]) {
        r.sim.set(p.we, Logic::from_u64(1, 1));
        for (idx, word) in words.iter().enumerate() {
            r.sim.set(p.addr, Logic::from_u64(idx as u64, p.addr_bits));
            r.sim.set(p.wd, word.clone());
            r.sim.step();
        }
        r.sim.set(p.we, Logic::from_u64(0, 1));
    }

    /// A restore: hold `ss_we` so the stage freezes at `snapshot.scalar`,
    /// stream each memory back under it, then let go. Each memory is first
    /// scribbled with a pattern the snapshot never holds, so that a restore
    /// path left out shows as a divergence rather than a memory that
    /// happened to be right already. The modelled RDRAM is set back too.
    fn restore(&self, r: &mut Rdp, snapshot: &Snapshot) {
        let junk = |width: u32| -> Logic {
            let mut out: Option<Logic> = None;
            let mut left = width;
            while left > 0 {
                let w = left.min(32);
                let chunk = Logic::from_u64(0xA5A5_5A5A & ((1u64 << w) - 1), w);
                out = Some(match out {
                    None => chunk,
                    Some(acc) => acc.concat(&chunk),
                });
                left -= w;
            }
            out.expect("a nonzero width")
        };

        r.sim.set(self.we, Logic::from_u64(1, 1));
        r.sim.set(self.i, snapshot.scalar.clone());

        for (_, p) in &self.mems {
            let scribble = vec![junk(p.data_bits); p.depth as usize];
            self.stream(r, p, &scribble);
        }
        for ((_, p), words) in self.mems.iter().zip(&snapshot.mems) {
            self.stream(r, p, words);
        }

        r.sim.set(self.we, Logic::from_u64(0, 1));
        r.state = snapshot.ram_state;
        r.mem = snapshot.ram_mem.clone();
    }
}

/// A rich mid-raster state saved, the RDP free-run and its `ss_o` traced
/// every clock, the save restored and the same clocks replayed: the two
/// traces must be identical. The scalar vector — every functional
/// flip-flop of the stage and of its shade, texture, depth, combiner and
/// filter submodules — rides `ss_o` and is loaded in the held `ss_we`; the
/// four groups of RAMs (TMEM, the tile descriptors, the per-piece
/// buffers and the texture queue) are streamed through their addressed ports, never
/// a parallel restore, so the default build keeps inferring them as RAM.
///
/// Why it is sharp. The scalar vector is compared whole after the restore,
/// then every clock of the replay against the ground trace: a flip-flop the
/// free-run moved that is dropped from the restore keeps its post-run value
/// and shows at once, even where the continuation never reads it. The four
/// memories are read back and compared directly; since `restore` first
/// scribbles each with a pattern the snapshot never held, a dropped memory
/// stream shows whether or not the program would touch that word. The
/// non-vacuity checks guarantee the save point is live state — mid-raster,
/// with the texture/pixel pipelines full and TMEM loaded — not a reset the
/// restore need not have reproduced.
///
/// Verified sharp by breaking one restore path at a time and seeing it
/// fail, each reverted: dropping `carry` from the main restore list (the
/// scalar compare and the replay both fail); skipping the TMEM stream (the
/// memory read-back fails); not restoring the submodule shade/filter state
/// (the replay fails a few clocks in).
///
/// What it does not catch: a flip-flop the free-run leaves static across
/// the trace reads the same whether or not it is restored (the known limit
/// of a trace-equality save-state test); and, being pure simulation,
/// nothing about RAM inference on a part — that rests on `SS_ENABLE` gating
/// every save path, read from the `--report` by eye.
#[test]
fn a_saved_state_restores_and_the_rdp_retraces_itself() {
    let design = rdp_design();

    // A committed case that loads a texture and draws the most: it fills
    // TMEM and keeps the texture and pixel pipelines churning, so the save
    // lands on live state.
    let case = committed_cases()
        .iter()
        .filter(|c| c.texture.is_some() && !c.out.is_empty())
        .max_by_key(|c| c.out.len())
        .expect("a textured drawing case");

    let mut r = Rdp::new(design);
    let ss = SaveState::of(&r);

    // The list and the texture into the modelled RDRAM, as `differences_on`
    // lays them out.
    for (i, w) in case.list.iter().enumerate() {
        for half in 0..4u32 {
            let word = (w >> (48 - 16 * half)) as u32 & 0xFFFF;
            r.mem
                .insert(rdp_corpus::LIST / 2 + 4 * i as u32 + half, word);
        }
    }
    if let Some(seed) = case.texture {
        for (i, pair) in rdp_corpus::texture_bytes(seed).chunks(2).enumerate() {
            let word = u32::from(pair[0]) << 8 | u32::from(pair[1]);
            r.mem.insert(rdp_corpus::TEXTURE / 2 + i as u32, word);
        }
    }

    // Kick the whole list off at once and run it, with no register polling,
    // until it reaches a rich mid-raster point: the pixel pipeline is live
    // (the PIX segment of `ss_o`, bits 2457..=3066, non-zero) AND TMEM holds
    // loaded texels (a sample of its save-read port is non-zero, so a load
    // has run and a textured primitive is being drawn). Checking TMEM only
    // when the pipeline is live keeps the sampling cheap.
    const PIX_LO: u32 = 2457;
    const PIX_HI: u32 = 3066;
    let (tmem_addr, tmem_rd) = {
        let p = &ss.mems[0].1;
        (p.addr, p.rd)
    };
    r.port(false, 0, Some(rdp_corpus::LIST));
    r.port(
        false,
        1,
        Some(rdp_corpus::LIST + 8 * case.list.len() as u32),
    );
    let mut setup = 0u64;
    let mut prev_pix = r.sim.get(ss.o).slice(PIX_HI, PIX_LO);
    loop {
        r.clock();
        setup += 1;
        assert!(
            setup < 2_000_000 && r.get("busy") == 1,
            "a textured primitive never rasterised with TMEM loaded before the list drained"
        );
        let pix = r.sim.get(ss.o).slice(PIX_HI, PIX_LO);
        // The pixel pipeline is live and still moving this clock — not a
        // drained, static tail — and a texture has been loaded.
        let moving = !pix.is_zero() && pix != prev_pix;
        prev_pix = pix;
        if moving {
            let tmem_loaded = (0..1024u64).step_by(37).any(|a| {
                r.sim.set(tmem_addr, Logic::from_u64(a, 10));
                !r.sim.get(tmem_rd).is_zero()
            });
            if tmem_loaded {
                break;
            }
        }
    }
    assert_eq!(r.get("busy"), 1, "the draw ended before the save");

    let snapshot = ss.save(&mut r);

    // Not vacuous: the save moved the stage well off reset, and TMEM holds
    // loaded texels (the tmem memory, the first of `mems`, is non-zero).
    let reset_scalar = Rdp::new(design).sim.get(ss.o);
    assert_ne!(
        snapshot.scalar, reset_scalar,
        "the setup left the stage at reset; the round-trip would be vacuous"
    );
    assert!(
        snapshot.mems[0].iter().any(|w| !w.is_zero()),
        "TMEM is empty at the save point; the texture never loaded"
    );

    // Free-run from the save, tracing `ss_o` every clock.
    const TRACE: u64 = 40;
    let mut ground = Vec::new();
    for _ in 0..TRACE {
        r.clock();
        ground.push(r.sim.get(ss.o));
    }
    assert_eq!(
        r.get("busy"),
        1,
        "the draw ended during the traced run; shorten TRACE"
    );

    // The trace must have moved the pipelines, or the restore of them would
    // be proven by nothing.
    let post = r.sim.get(ss.o);
    assert_ne!(
        post.slice(PIX_HI, PIX_LO),
        snapshot.scalar.slice(PIX_HI, PIX_LO),
        "the pixel pipeline did not move during the trace; the save point is dead for it"
    );

    // Restore and replay the same clocks.
    ss.restore(&mut r, &snapshot);
    assert_eq!(
        r.sim.get(ss.o),
        snapshot.scalar,
        "restore did not reproduce the saved scalar state"
    );
    let after = ss.save(&mut r);
    assert!(
        after.mems == snapshot.mems,
        "restore did not reproduce the three memories"
    );

    let mut replay = Vec::new();
    for _ in 0..TRACE {
        r.clock();
        replay.push(r.sim.get(ss.o));
    }

    assert_eq!(ground, replay, "the restored RDP did not retrace its state");
    println!(
        "saved {} scalar bits plus TMEM, tiles and buffers, traced {TRACE} clocks, restored and \
         retraced them exactly",
        snapshot.scalar.width()
    );
}
