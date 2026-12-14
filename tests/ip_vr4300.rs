//! `ip/cpu/vr4300`, the Nintendo 64's processor, in simulation.
//!
//! The core is held to `tools/vr4300_model.py`, a model of the same
//! machine written as a program, and the model is held to what real
//! consoles returned. The two halves answer different questions and
//! neither is worth much alone:
//!
//! * **the RTL against the model.** `testdata/ip/vr4300_corpus.txt` is
//!   what the model says a set of programs does: for each, every step's
//!   event — an instruction retiring at an address and the register it
//!   wrote, or an exception taken — folded into a hash, then the
//!   registers, HI, LO, the program counter and every word of memory
//!   written, as the run ends. The RTL runs the same memory image and
//!   must give the same hash and the same end. This is what catches a
//!   wrong wire.
//! * **the model against the part.** A model and an RTL written by one
//!   reader share that reader's mistakes, so the model's `selftest`
//!   compares it with values n64-systemtest's source says consoles
//!   return, its `systemtest` reads all of that ROM's arithmetic tests
//!   out of a copy of it and runs them, and its `qemu` runs random
//!   programs on QEMU's R4000 as well — an implementation of MIPS III
//!   nobody here wrote, which says nothing about what is particular to
//!   the VR4300. The first runs here whenever there is a `python3`; the
//!   other two need something that is not committed, and skip without
//!   it.
//!
//! | Test | What it proves |
//! |------|----------------|
//! | `the_core_runs_the_corpus_as_the_model_does` | every case, against a bus that answers at once |
//! | `the_core_runs_the_corpus_on_a_bus_that_makes_it_wait` | the same events when every transfer is held up for a varying number of cycles, so nothing depends on the bus's timing |
//! | `the_cached_core_runs_the_cache_corpus_as_the_model_does` | the core with `CACHE = 1` against `testdata/ip/vr4300_cache_corpus.txt`, memory compared as the caches left it, and every run `bus_len` announces carried through |
//! | `the_cached_core_runs_the_cache_corpus_on_a_bus_that_makes_it_wait` | the same when every word of a fill or a write-back waits |
//! | `the_cached_core_runs_the_cache_vectors_the_model_generates_now` | 52 more random programs out of the caches, step by step |
//! | `the_fpu_and_the_caches_run_the_cp1_programs_together` | the core with both options against CP1 programs generated for a processor with both |
//! | `a_broken_cache_does_not_pass` | fifteen deliberate faults in the caches, each caught by the directed case for its rule |
//! | `the_caches_make_a_loop_faster` | a loop that is in the caches makes no bus transfer at all, counted |
//! | `a_broken_core_does_not_pass` | nine deliberate faults, each in a behaviour a named case exists for, are each caught by that case |
//! | `a_saved_state_restores_and_the_core_retraces_itself` | the save-state round-trips: a rich mid-flight state (registers, a TLB written, a DDIV in flight) saved, run free, restored and replayed, retraces itself bit for bit |
//! | `a_broken_save_state_restore_does_not_pass` | five deliberate faults, one per restore path (the scalars, the register file, the muldiv, the TLB entries, the registered lookup), each caught by the round-trip |
//! | `instructions_take_the_clocks_the_header_says` | the clocks each kind of instruction takes, counted |
//! | `a_small_store_drives_the_register_shifted_into_place` | the whole bus word of a byte or halfword store, which devices that are not memories take |
//! | `the_bus_says_what_an_access_is` | `bus_size` and `bus_lo` for each kind of access, read off the bus |
//! | `count_follows_count_tick_when_it_is_not_counting_steps` | with `COUNT_ON_STEP` clear, Count is the number of ticks and IP7 rises on the tick that reaches Compare |
//! | `the_committed_corpus_is_what_the_model_writes` | the corpus is byte for byte what the model generates now |
//! | `the_model_returns_what_consoles_returned` | the model's `selftest`: 762 values measured on hardware |
//! | `the_model_runs_n64_systemtests_arithmetic` | 371 tests read out of an n64-systemtest checkout (`RETICLE_N64_SYSTEMTEST`) |
//! | `the_model_agrees_with_qemus_r4000` | random programs of what MIPS III fully defines end the same on the model and on QEMU's R4000, run as a black box (`RETICLE_QEMU_MIPS64`) |
//! | `an_extended_corpus_runs_too` | a larger corpus the generator wrote (`RETICLE_VR4300_VECTORS`) |
//! | `simulated_clocks_per_second` (`#[ignore]`) | prints how fast this simulates; never asserted |
//!
//! What none of this catches: a misreading the model and the RTL share
//! in something no console value pins. `ip/cpu/vr4300/README.md` lists
//! those choices one by one. And nothing here has run on a part.

#![cfg(all(feature = "verilog", feature = "sim"))]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use reticle::diag::Diagnostics;
use reticle::ir::Design;
use reticle::logic::Logic;
use reticle::sim::compiled::{CompileOptions, CompiledSim};
use reticle::sim::{MemHandle, NetHandle};
use reticle::source::SourceMap;
use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};

// ---------------------------------------------------------------------------
// Elaboration
// ---------------------------------------------------------------------------

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// The package's sources, in the order its manifest lists them.
fn sources() -> Vec<(String, String)> {
    let dir = root().join("ip/cpu/vr4300");
    let manifest = fs::read_to_string(dir.join("reticle.ip")).expect("the manifest");
    manifest
        .lines()
        .filter_map(|l| l.strip_prefix("source "))
        .map(|rel| {
            let path = dir.join(rel.trim());
            let text = fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
                .replace("\r\n", "\n");
            (format!("ip/cpu/vr4300/{}", rel.trim()), text)
        })
        .collect()
}

/// Elaborates the core from `sources`. With `count_on_step` Count follows
/// instructions, as the model's does; without, it follows `count_tick`.
/// With `fpu` it has CP1.
fn design_from(sources: &[(String, String)], count_on_step: bool, fpu: bool) -> Design {
    design_with(sources, count_on_step, fpu, false)
}

/// The same, and with `cache` the core has its two caches. Prefetch
/// (fetch-during-execute) is on, as it is by default in the RTL.
fn design_with(
    sources: &[(String, String)],
    count_on_step: bool,
    fpu: bool,
    cache: bool,
) -> Design {
    design_full(sources, count_on_step, fpu, cache, true)
}

/// The fullest form: `prefetch` arms fetch-during-execute (`PREFETCH`).
/// With it off the core is the plain multi-cycle machine, which is what
/// the per-instruction clock tables and the bus-access test pin, and the
/// base the throughput test measures the win against.
fn design_full(
    sources: &[(String, String)],
    count_on_step: bool,
    fpu: bool,
    cache: bool,
    prefetch: bool,
) -> Design {
    design_mode(
        sources,
        count_on_step,
        fpu,
        cache,
        if prefetch { "1" } else { "0" },
        "1",
    )
}

/// As `design_full`, but `prefetch` is the `PREFETCH` value spelled out, so
/// the pipelined cached front end (`PREFETCH = 2`) can be built alongside
/// the overlap (`1`) and the plain machine (`0`).
fn design_mode(
    sources: &[(String, String)],
    count_on_step: bool,
    fpu: bool,
    cache: bool,
    prefetch: &str,
    save: &str,
) -> Design {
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
    let options = ElabOptions::new(Dialect::Verilog2005)
        .with_top("vr4300")
        .with_param("COUNT_ON_STEP", if count_on_step { "1" } else { "0" })
        .with_param("FPU", if fpu { "1" } else { "0" })
        .with_param("CACHE", if cache { "1" } else { "0" })
        .with_param("PREFETCH", prefetch)
        .with_param("SS_ENABLE", save);
    let design = elaborate(&refs, &options, &mut diags);
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    design.expect("a design")
}

fn core_design() -> &'static Design {
    static DESIGN: OnceLock<Design> = OnceLock::new();
    DESIGN.get_or_init(|| design_from(&sources(), true, false))
}

/// The core with CP1.
fn fpu_design() -> &'static Design {
    static DESIGN: OnceLock<Design> = OnceLock::new();
    DESIGN.get_or_init(|| design_from(&sources(), true, true))
}

/// The core with its caches.
fn cache_design() -> &'static Design {
    static DESIGN: OnceLock<Design> = OnceLock::new();
    DESIGN.get_or_init(|| design_with(&sources(), true, false, true))
}

/// The plain multi-cycle core, prefetch off: the per-instruction clocks
/// and the bus-access test are about one instruction's own cost and its
/// own transfer, which fetch-during-execute overlaps away.
fn no_prefetch_design() -> &'static Design {
    static DESIGN: OnceLock<Design> = OnceLock::new();
    DESIGN.get_or_init(|| design_full(&sources(), true, false, false, false))
}

/// The core with CP1, prefetch off.
fn fpu_no_prefetch_design() -> &'static Design {
    static DESIGN: OnceLock<Design> = OnceLock::new();
    DESIGN.get_or_init(|| design_full(&sources(), true, true, false, false))
}

/// The cached core with the overlap off (`CACHE = 1`, `PREFETCH = 0`): the
/// plain multi-cycle cached machine the cached win is measured against.
fn cache_no_prefetch_design() -> &'static Design {
    static DESIGN: OnceLock<Design> = OnceLock::new();
    DESIGN.get_or_init(|| design_full(&sources(), true, false, true, false))
}

/// The pipelined cached core (`CACHE = 1`, `PREFETCH = 2`): a fetch/decode
/// register fed two instructions ahead by a predictor. It must compute what
/// the overlap and the plain machine compute — the predictor is a hint the
/// guard checks — so the cache corpus runs on it too.
fn cache_pipe_design() -> &'static Design {
    static DESIGN: OnceLock<Design> = OnceLock::new();
    DESIGN.get_or_init(|| design_mode(&sources(), true, false, true, "2", "1"))
}

/// The board's running core, with no scan path. Compare its registered
/// address guard against the guard that can resume from a saved ID slot.
fn board_pipe_design() -> &'static Design {
    static DESIGN: OnceLock<Design> = OnceLock::new();
    DESIGN.get_or_init(|| design_mode(&sources(), true, true, true, "2", "0"))
}

/// The pipelined cached core with CP1, the console's own configuration.
fn fpu_cache_pipe_design() -> &'static Design {
    static DESIGN: OnceLock<Design> = OnceLock::new();
    DESIGN.get_or_init(|| design_mode(&sources(), true, true, true, "2", "1"))
}

// ---------------------------------------------------------------------------
// The corpus
// ---------------------------------------------------------------------------

/// One step as the model or the core reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Event {
    trap: bool,
    pc: u64,
    reg: u64,
    value: u64,
}

/// One case of the corpus.
#[derive(Default)]
struct Case {
    name: String,
    /// Physical word address to word, before the run.
    image: BTreeMap<u32, u32>,
    /// Step to (interrupt pins, NMI).
    pins: BTreeMap<u64, (u64, bool)>,
    steps: u64,
    /// Every step, when the corpus was written with `--trace`.
    events: Vec<Event>,
    hash: u64,
    gpr: [u64; 32],
    hi: u64,
    lo: u64,
    pc: u64,
    /// Every word the run wrote, as it ends.
    out: BTreeMap<u32, u32>,
    /// The case is for a core with CP1, and ends with these in it.
    fpu: bool,
    fgr: [u64; 32],
    fcsr: u64,
    /// The case is for a core with its caches: `out` is memory as the
    /// run leaves it, without what the data cache still holds.
    cache: bool,
}

fn hex(word: &str) -> u64 {
    u64::from_str_radix(word, 16).unwrap_or_else(|e| panic!("`{word}` is not hex: {e}"))
}

fn dec(word: &str) -> u64 {
    word.parse()
        .unwrap_or_else(|e| panic!("`{word}` is not a number: {e}"))
}

fn word32(value: u64) -> u32 {
    u32::try_from(value).expect("a 32-bit word")
}

fn parse_corpus(text: &str) -> Vec<Case> {
    let mut cases = Vec::new();
    let mut cur: Option<Case> = None;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let words: Vec<&str> = line.split_whitespace().collect();
        if words[0] == "case" {
            cur = Some(Case {
                name: words[1].to_owned(),
                ..Case::default()
            });
            continue;
        }
        let case = cur.as_mut().expect("a line outside a case");
        match words[0] {
            "mem" | "out" => {
                let base = word32(hex(words[1]));
                let map = if words[0] == "mem" {
                    &mut case.image
                } else {
                    &mut case.out
                };
                for (i, w) in words[2..].iter().enumerate() {
                    let at = base + 4 * u32::try_from(i).expect("a short line");
                    map.insert(at, word32(hex(w)));
                }
            }
            "pin" => {
                case.pins
                    .insert(dec(words[1]), (hex(words[2]), words[3] == "1"));
            }
            "steps" => case.steps = dec(words[1]),
            "ev" => case.events.push(Event {
                trap: words[1] == "T",
                pc: hex(words[2]),
                reg: dec(words[3]),
                value: hex(words[4]),
            }),
            "hash" => case.hash = hex(words[1]),
            "gpr" => case.gpr[usize::try_from(dec(words[1])).expect("a register")] = hex(words[2]),
            "hilo" => {
                case.hi = hex(words[1]);
                case.lo = hex(words[2]);
                case.pc = hex(words[3]);
            }
            "fpu" => case.fpu = true,
            "cache" => case.cache = true,
            "fgr" => case.fgr[usize::try_from(dec(words[1])).expect("a register")] = hex(words[2]),
            "fcsr" => case.fcsr = hex(words[1]),
            "end" => cases.push(cur.take().expect("a case to end")),
            other => panic!("the corpus has a `{other}` line"),
        }
    }
    assert!(cur.is_none(), "the corpus ends inside a case");
    cases
}

fn corpus() -> &'static [Case] {
    static CORPUS: OnceLock<Vec<Case>> = OnceLock::new();
    CORPUS.get_or_init(|| {
        let path = root().join("testdata/ip/vr4300_corpus.txt");
        let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        parse_corpus(&text)
    })
}

/// FNV-1a over the eight bytes of each value, low byte first: the hash
/// `vr4300_model.py` folds its events into.
fn fnv(mut h: u64, values: &[u64]) -> u64 {
    for v in values {
        for byte in v.to_le_bytes() {
            h = (h ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01B3);
        }
    }
    h
}

const FNV_START: u64 = 0xCBF2_9CE4_8422_2325;

// ---------------------------------------------------------------------------
// The core with a memory on its bus
// ---------------------------------------------------------------------------

/// How long the bus makes a transfer wait.
#[derive(Clone, Copy)]
enum Bus {
    /// It answers in the cycle it is asked.
    Prompt,
    /// It holds each transfer up for between nothing and this many
    /// cycles, by a generator seeded here.
    Waits(u64, u64),
    /// It holds every transfer up for exactly this many cycles: a memory
    /// that is simply slow.
    Slow(u64),
}

struct Core<'d> {
    sim: CompiledSim<'d>,
    rst_n: NetHandle,
    /// The clock enable, held high in every functional test so one
    /// `clock()` is one processor cycle; dropped low only to restore.
    ce: NetHandle,
    /// The save-state ports: the scalar vector, and the two addressed
    /// ports that stream the register file and the TLB entries.
    ss_o: NetHandle,
    ss_i: NetHandle,
    ss_we: NetHandle,
    gpr_save_addr: NetHandle,
    gpr_save_we: NetHandle,
    gpr_save_din: NetHandle,
    gpr_save_dout: NetHandle,
    tlb_save_addr: NetHandle,
    tlb_save_we: NetHandle,
    tlb_save_din: NetHandle,
    tlb_save_dout: NetHandle,
    /// The TLB's 32-entry store, for staging TLB state to round-trip.
    tlb_ram: MemHandle,
    bus_addr: NetHandle,
    bus_req: NetHandle,
    bus_we: NetHandle,
    bus_be: NetHandle,
    bus_wdata: NetHandle,
    bus_len: NetHandle,
    bus_size: NetHandle,
    bus_lo: NetHandle,
    bus_ready: NetHandle,
    bus_rdata: NetHandle,
    irq: NetHandle,
    nmi: NetHandle,
    dbg_step: NetHandle,
    dbg_trap: NetHandle,
    dbg_pc: NetHandle,
    dbg_reg: NetHandle,
    dbg_data: NetHandle,
    count_tick: NetHandle,
    pc: NetHandle,
    hi: NetHandle,
    lo: NetHandle,
    regs: MemHandle,
    /// The data cache's tags, when the core has caches: what says it has.
    cache: Option<MemHandle>,
    /// CP1's registers and FCSR's fields, when the core has an FPU.
    fgr: Option<MemHandle>,
    fcsr: Vec<(NetHandle, u32)>,
    mem: BTreeMap<u32, u32>,
    bus: Bus,
    /// Cycles the transfer in progress still has to wait.
    wait: Option<u64>,
    rng: u64,
    /// Clocks since reset.
    clocks: u64,
    /// Bus transfers completed.
    transfers: u64,
    /// What `bus_len` promised of the next cycle: the request still up,
    /// at this address, in this direction, with this many words after it.
    run: Option<(u32, bool, u64)>,
    /// Transfers that were a word of such a run.
    in_runs: u64,
    /// The last transfer completed: its address, whether it wrote, and
    /// what `bus_size` and `bus_lo` said of it.
    last: (u32, bool, u64, u64),
    /// The whole word the last write drove, whatever it enabled.
    wrote: u32,
}

impl<'d> Core<'d> {
    fn new(design: &'d Design, image: &BTreeMap<u32, u32>, bus: Bus) -> Core<'d> {
        let options = CompileOptions {
            zero_init: true,
            ..CompileOptions::default()
        };
        let sim = CompiledSim::new(design, options).unwrap_or_else(|problems| {
            let why: Vec<String> = problems.iter().map(ToString::to_string).collect();
            panic!(
                "the core does not qualify for compiled simulation:\n  {}",
                why.join("\n  ")
            )
        });
        let net = |name: &str| {
            let path = format!("{}.{name}", sim.top_name());
            sim.net(&path)
                .unwrap_or_else(|| panic!("no net `{path}` in the simulation"))
        };
        let regs = sim
            .memory(&format!("{}.regs", sim.top_name()))
            .expect("the register file is a memory");
        let count_tick = net("count_tick");
        // The unit is inside a generate block; find it by its own names.
        let fgr = sim
            .memories()
            .into_iter()
            .find(|(name, _)| name.ends_with("u_fpu.fgr"))
            .map(|(_, handle)| handle);
        let cache = sim
            .memories()
            .into_iter()
            .find(|(name, _)| name.ends_with("g_cache.dc_tag"))
            .map(|(_, handle)| handle);
        let tlb_ram = sim
            .memories()
            .into_iter()
            .find(|(name, _)| name.ends_with("u_tlb.ram"))
            .map(|(_, handle)| handle)
            .expect("the TLB entry store is a memory");
        let nets = if fgr.is_some() {
            sim.nets()
        } else {
            Vec::new()
        };
        // FCSR is kept as its fields: (the register, the bit it starts at).
        let fcsr = if fgr.is_some() {
            [
                ("c_fs", 24),
                ("c_c", 23),
                ("c_cause", 12),
                ("c_en", 7),
                ("c_fl", 2),
                ("c_rm", 0),
            ]
            .iter()
            .map(|&(name, at)| {
                let suffix = format!("u_fpu.{name}");
                let net = nets
                    .iter()
                    .find(|(path, _)| path.ends_with(&suffix))
                    .unwrap_or_else(|| panic!("no net `{suffix}` in the simulation"))
                    .1;
                (net, at)
            })
            .collect()
        } else {
            Vec::new()
        };
        let mut core = Core {
            rst_n: net("rst_n"),
            ce: net("ce"),
            ss_o: net("ss_o"),
            ss_i: net("ss_i"),
            ss_we: net("ss_we"),
            gpr_save_addr: net("gpr_save_addr"),
            gpr_save_we: net("gpr_save_we"),
            gpr_save_din: net("gpr_save_din"),
            gpr_save_dout: net("gpr_save_dout"),
            tlb_save_addr: net("tlb_save_addr"),
            tlb_save_we: net("tlb_save_we"),
            tlb_save_din: net("tlb_save_din"),
            tlb_save_dout: net("tlb_save_dout"),
            tlb_ram,
            bus_addr: net("bus_addr"),
            bus_req: net("bus_req"),
            bus_we: net("bus_we"),
            bus_be: net("bus_be"),
            bus_wdata: net("bus_wdata"),
            bus_len: net("bus_len"),
            bus_size: net("bus_size"),
            bus_lo: net("bus_lo"),
            bus_ready: net("bus_ready"),
            bus_rdata: net("bus_rdata"),
            irq: net("irq"),
            nmi: net("nmi"),
            dbg_step: net("dbg_step"),
            dbg_trap: net("dbg_trap"),
            dbg_pc: net("dbg_pc"),
            dbg_reg: net("dbg_reg"),
            dbg_data: net("dbg_data"),
            count_tick,
            pc: net("pc"),
            hi: net("hi"),
            lo: net("lo"),
            regs,
            cache,
            fgr,
            fcsr,
            sim,
            mem: image.clone(),
            bus,
            wait: None,
            rng: match bus {
                Bus::Prompt => 1,
                Bus::Waits(_, seed) => seed | 1,
                Bus::Slow(_) => 1,
            },
            clocks: 0,
            transfers: 0,
            run: None,
            in_runs: 0,
            last: (0, false, 0, 0),
            wrote: 0,
        };
        core.set(core.count_tick, 1, 0);
        core.set(core.bus_ready, 1, 0);
        core.set(core.bus_rdata, 32, 0);
        core.set(core.irq, 5, 0);
        core.set(core.nmi, 1, 0);
        // The clock enable is held high so one `clock()` is one cycle, and
        // every save-state write enable is held low so the restore paths
        // (armed by SS_ENABLE = 1) never fire. The round-trip test drives
        // these itself.
        core.set(core.ce, 1, 1);
        core.set(core.ss_we, 1, 0);
        // `ss_i` is as wide as `ss_o` — 1512 for the base core, 2581 with
        // the pipelined front end (`PREFETCH = 2`, cached). Zero it to its
        // own width so the pipelined design is handled too.
        let ss_w = core.sim.get(core.ss_o).width();
        core.sim.set(core.ss_i, Logic::zero(ss_w));
        core.set(core.gpr_save_addr, 5, 0);
        core.set(core.gpr_save_we, 1, 0);
        core.set(core.gpr_save_din, 64, 0);
        core.set(core.tlb_save_addr, 5, 0);
        core.set(core.tlb_save_we, 1, 0);
        core.sim.set(core.tlb_save_din, Logic::zero(94));
        core.set(core.rst_n, 1, 0);
        core.sim.step();
        core.sim.step();
        core.set(core.rst_n, 1, 1);
        core
    }

    fn set(&mut self, net: NetHandle, width: u32, value: u64) {
        self.sim.set(net, Logic::from_u64(value, width));
    }

    fn get(&mut self, net: NetHandle) -> u64 {
        let value = self.sim.get(net);
        value
            .to_u64()
            .unwrap_or_else(|| panic!("{} holds x: {value}", self.sim.net_name(net)))
    }

    fn reg(&self, index: u64) -> u64 {
        if index == 0 {
            return 0;
        }
        self.sim
            .get_mem(self.regs, index)
            .and_then(|v| v.to_u64())
            .unwrap_or_else(|| panic!("r{index} holds x"))
    }

    /// Whether the transfer the core is asking for completes this cycle.
    fn answer(&mut self) -> bool {
        match self.bus {
            Bus::Prompt => true,
            Bus::Waits(most, _) | Bus::Slow(most) => {
                let left = match self.wait {
                    Some(left) => left,
                    None if matches!(self.bus, Bus::Slow(_)) => most,
                    None => {
                        // xorshift64, so a run repeats.
                        self.rng ^= self.rng << 13;
                        self.rng ^= self.rng >> 7;
                        self.rng ^= self.rng << 17;
                        self.rng % (most + 1)
                    }
                };
                if left == 0 {
                    self.wait = None;
                    true
                } else {
                    self.wait = Some(left - 1);
                    false
                }
            }
        }
    }

    /// Answers the bus and takes one clock edge. Returns the step that
    /// edge completed, if it completed one.
    fn clock(&mut self) -> Option<Event> {
        let asked = self.get(self.bus_req) == 1;
        let mut write = None;
        // A run that `bus_len` announced goes on as it said: a memory
        // that started a burst on its word is owed every word of it.
        if let Some((addr, we, len)) = self.run {
            assert!(asked, "the request dropped inside a run, before {addr:#x}");
            assert_eq!(word32(self.get(self.bus_addr)), addr, "a run's next word");
            assert_eq!(self.get(self.bus_we) == 1, we, "a run turned round");
            assert_eq!(self.get(self.bus_len), len, "a run's count at {addr:#x}");
        }
        if asked {
            let addr = word32(self.get(self.bus_addr));
            assert_eq!(addr & 3, 0, "the bus address {addr:#x} is not word aligned");
            let held = self.mem.get(&addr).copied().unwrap_or(0);
            let ready = self.answer();
            self.set(self.bus_rdata, 32, u64::from(held));
            self.set(self.bus_ready, 1, u64::from(ready));
            if ready {
                self.transfers += 1;
                let len = self.get(self.bus_len);
                if self.run.is_some() || len != 0 {
                    self.in_runs += 1;
                }
                let writing = self.get(self.bus_we) == 1;
                self.last = (
                    addr,
                    writing,
                    self.get(self.bus_size),
                    self.get(self.bus_lo),
                );
                self.run = (len != 0).then_some((addr + 4, writing, len.wrapping_sub(1)));
                if self.get(self.bus_we) == 1 {
                    let be = self.get(self.bus_be);
                    let data = word32(self.get(self.bus_wdata));
                    self.wrote = data;
                    let mut word = held;
                    for lane in 0..4 {
                        if be >> lane & 1 == 1 {
                            let mask = 0xFFu32 << (lane * 8);
                            word = (word & !mask) | (data & mask);
                        }
                    }
                    assert_ne!(be, 0, "a write to {addr:#x} enables no byte");
                    write = Some((addr, word));
                }
            }
        } else {
            self.set(self.bus_ready, 1, 0);
        }
        let event = if self.get(self.dbg_step) == 1 {
            Some(Event {
                trap: self.get(self.dbg_trap) == 1,
                pc: self.get(self.dbg_pc),
                reg: self.get(self.dbg_reg),
                value: self.get(self.dbg_data),
            })
        } else {
            None
        };
        if let Some((addr, word)) = write {
            self.mem.insert(addr, word);
        }
        self.sim.step();
        self.clocks += 1;
        event
    }

    /// Runs until the next step completes.
    fn step(&mut self) -> Event {
        for _ in 0..2000 {
            if let Some(event) = self.clock() {
                return event;
            }
        }
        panic!("no instruction completed in 2000 clocks");
    }
}

/// Runs one case and says how the core's run differs from the model's,
/// or `Ok` with the clocks it took.
fn run_case(design: &Design, case: &Case, bus: Bus) -> Result<u64, String> {
    let mut core = Core::new(design, &case.image, bus);
    assert_eq!(
        core.cache.is_some(),
        case.cache,
        "{}: a case for the caches runs on a core with them, and no other",
        case.name
    );
    let mut hash = FNV_START;
    for step in 0..case.steps {
        if let Some(&(irq, _)) = case.pins.get(&step) {
            core.set(core.irq, 5, irq);
        }
        let nmi = case.pins.get(&step).is_some_and(|p| p.1);
        core.set(core.nmi, 1, u64::from(nmi));
        let event = core.step();
        hash = fnv(
            hash,
            &[
                if event.trap { 0x54 } else { 0x52 },
                event.pc,
                event.reg,
                event.value,
            ],
        );
        if let Some(want) = case.events.get(usize::try_from(step).expect("fits"))
            && event != *want
        {
            return Err(format!(
                "{}: step {step} is {event:x?} in the core and {want:x?} in the model",
                case.name
            ));
        }
    }
    let mut wrong = Vec::new();
    if hash != case.hash {
        wrong.push(format!(
            "the events hash to {hash:016x}, the model's to {:016x} \
             (`tools/vr4300_model.py gen --trace --out FILE` writes every step, and \
             RETICLE_VR4300_VECTORS=FILE runs it)",
            case.hash
        ));
    }
    for index in 1..32 {
        let got = core.reg(index);
        let want = case.gpr[usize::try_from(index).expect("fits")];
        if got != want {
            wrong.push(format!("r{index} is {got:x}, not {want:x}"));
        }
    }
    for (name, net, want) in [
        ("HI", core.hi, case.hi),
        ("LO", core.lo, case.lo),
        ("the program counter", core.pc, case.pc),
    ] {
        let got = core.get(net);
        if got != want {
            wrong.push(format!("{name} is {got:x}, not {want:x}"));
        }
    }
    if case.fpu {
        let fgr = core.fgr.expect("a CP1 case runs on a core with an FPU");
        for index in 0..32u64 {
            let got = core
                .sim
                .get_mem(fgr, index)
                .and_then(|v| v.to_u64())
                .unwrap_or_else(|| panic!("f{index} holds x"));
            let want = case.fgr[usize::try_from(index).expect("fits")];
            if got != want {
                wrong.push(format!("f{index} is {got:x}, not {want:x}"));
            }
        }
        let mut got = 0;
        for (net, at) in core.fcsr.clone() {
            got |= core.get(net) << at;
        }
        if got != case.fcsr {
            wrong.push(format!("FCSR is {got:x}, not {:x}", case.fcsr));
        }
    }
    for (&addr, &want) in &case.out {
        let got = core.mem.get(&addr).copied().unwrap_or(0);
        if got != want {
            wrong.push(format!("memory at {addr:x} is {got:x}, not {want:x}"));
        }
    }
    for (&addr, &got) in &core.mem {
        if case.image.get(&addr).copied().unwrap_or(0) != got && !case.out.contains_key(&addr) {
            wrong.push(format!(
                "memory at {addr:x} was written and the model's was not"
            ));
        }
    }
    if wrong.is_empty() {
        Ok(core.clocks)
    } else {
        Err(format!("{}: {}", case.name, wrong.join("; ")))
    }
}

fn run_all(cases: &[Case], bus: Bus) -> (u64, u64) {
    run_all_on(core_design(), cases, bus)
}

fn run_all_on(design: &Design, cases: &[Case], bus: Bus) -> (u64, u64) {
    let mut failures = Vec::new();
    let mut clocks = 0;
    let mut steps = 0;
    for case in cases {
        match run_case(design, case, bus) {
            Ok(n) => {
                clocks += n;
                steps += case.steps;
            }
            Err(why) => failures.push(why),
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} cases differ from the model:\n  {}",
        failures.len(),
        cases.len(),
        failures.join("\n  ")
    );
    (steps, clocks)
}

// ---------------------------------------------------------------------------
// The RTL against the model
// ---------------------------------------------------------------------------

#[test]
fn the_core_runs_the_corpus_as_the_model_does() {
    let cases = corpus();
    assert!(cases.len() >= 40, "only {} cases", cases.len());
    let (steps, clocks) = run_all(cases, Bus::Prompt);
    // The average is the corpus's and not a benchmark's: a quarter of it
    // is exception handlers and TLB traffic.
    println!(
        "{} cases, {steps} steps, {clocks} clocks ({:.2} a step): the core and the model \
         agree on every one",
        cases.len(),
        clocks as f64 / steps as f64
    );
}

/// The same events, the same registers and the same memory when every
/// transfer waits a varying number of cycles. What it catches is a core
/// that samples something in the cycle it asks rather than the cycle it
/// is answered, or that lets an interrupt in halfway through a fetch.
#[test]
fn the_core_runs_the_corpus_on_a_bus_that_makes_it_wait() {
    let cases = corpus();
    // Every directed case, and enough of the random ones.
    let chosen: Vec<&Case> = cases
        .iter()
        .filter(|c| !c.name.starts_with("random_") || c.name.ends_with('0'))
        .collect();
    let design = core_design();
    let mut failures = Vec::new();
    for (i, case) in chosen.iter().enumerate() {
        let seed = 0x5EED_0000 + u64::try_from(i).expect("fits");
        if let Err(why) = run_case(design, case, Bus::Waits(3, seed)) {
            failures.push(why);
        }
    }
    assert!(
        failures.is_empty(),
        "with a bus that waits:\n  {}",
        failures.join("\n  ")
    );
    println!(
        "{} cases agree with up to 3 wait states a transfer",
        chosen.len()
    );
}

// ---------------------------------------------------------------------------
// The caches
// ---------------------------------------------------------------------------

fn cache_corpus() -> &'static [Case] {
    static CORPUS: OnceLock<Vec<Case>> = OnceLock::new();
    CORPUS.get_or_init(|| {
        let path = root().join("testdata/ip/vr4300_cache_corpus.txt");
        let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        parse_corpus(&text)
    })
}

/// The core built with `CACHE = 1` against the model's cache corpus: every
/// step's event, the registers, and memory **as the run leaves it** —
/// which, with a data cache that writes back, is not what the program
/// stored but what reached the bus. A store let through to memory that
/// the cache should have held, a line written back that was clean, a line
/// not written back that was dirty: each is a word of memory that
/// differs.
///
/// The harness's memory also holds the core to what `bus_len` says: a
/// word announced as followed by others is followed by them, at the next
/// addresses, with the request never dropped.
///
/// What it does not catch: what the model and the RTL share. Behind the
/// model here is the executor, which is the model transcribed and runs
/// n64-systemtest; three of the rules — Config.K0, Create_Dirty_Exclusive
/// making its line dirty, Hit_Write_Back making it clean — no test of that
/// ROM notices, and they are the manual's word (README.md). Nor does it
/// catch anything about *when*: a cache that never hit would pass.
/// `the_caches_make_a_loop_faster` is what holds that.
#[test]
fn the_cached_core_runs_the_cache_corpus_as_the_model_does() {
    let cases = cache_corpus();
    assert!(cases.len() >= 20, "only {} cases", cases.len());
    let (steps, clocks) = run_all_on(cache_design(), cases, Bus::Prompt);
    println!(
        "{} cache cases, {steps} steps, {clocks} clocks ({:.2} a step): the core and the \
         model agree on every one",
        cases.len(),
        clocks as f64 / steps as f64
    );
}

/// The same when every word of every line fill and write-back waits a
/// varying number of cycles.
#[test]
fn the_cached_core_runs_the_cache_corpus_on_a_bus_that_makes_it_wait() {
    let design = cache_design();
    let mut failures = Vec::new();
    for (i, case) in cache_corpus().iter().enumerate() {
        let seed = 0xCAC4_0000 + u64::try_from(i).expect("fits");
        if let Err(why) = run_case(design, case, Bus::Waits(3, seed)) {
            failures.push(why);
        }
    }
    assert!(
        failures.is_empty(),
        "with a bus that waits:\n  {}",
        failures.join("\n  ")
    );
}

/// The pipelined cached core (`PREFETCH = 2`) against the same cache corpus,
/// record for record, on a prompt bus and on one that makes every fill and
/// write-back wait. Speculation — the two-ahead fetch and the predictor —
/// must be architecturally invisible: a correct prediction, a misprediction
/// and its refill, a branch into or out of an exception, all must leave the
/// registers, memory and every step's event exactly what the overlap and
/// the plain machine leave. The guard is what makes that true, and this
/// holds it to the model across the corpus's branches, loads, stores, TLB
/// and cache operations.
///
/// What it would catch: a wrong word slipping past the guard (a mismatched
/// (address, word) pair), a misprediction that commits, a flush that loses
/// or repeats an instruction — any of these moves an event, a register or a
/// word of memory. What it would not: a defect the overlap and the plain
/// machine share (they are one decode), and anything about *when* — the CPI
/// test below holds the speed.
#[test]
fn the_pipelined_cached_core_runs_the_cache_corpus_as_the_model_does() {
    let cases = cache_corpus();
    assert!(cases.len() >= 20, "only {} cases", cases.len());
    let (steps, clocks) = run_all_on(cache_pipe_design(), cases, Bus::Prompt);
    let no_scan = design_mode(&sources(), true, false, true, "2", "0");
    let mut failures = Vec::new();
    for (i, case) in cases.iter().enumerate() {
        let seed = 0x9192_0000u64.wrapping_add(u64::try_from(i).expect("fits"));
        let bus = Bus::Waits(3, seed);
        let scanned = run_case(cache_pipe_design(), case, bus);
        assert_eq!(
            run_case(&no_scan, case, bus),
            scanned,
            "{}: lookup or operand selection changed the trace or cycle count",
            case.name
        );
        if let Err(why) = scanned {
            failures.push(why);
        }
    }
    assert!(
        failures.is_empty(),
        "with a bus that waits:\n  {}",
        failures.join("\n  ")
    );
    println!(
        "{} cache cases, {steps} steps, {clocks} clocks ({:.2} a step): the pipelined core \
         and the model agree on every one, prompt and waiting",
        cases.len(),
        clocks as f64 / steps as f64
    );
}

/// Forty more random programs and twelve that work the TLB, from another
/// seed, with every step listed, so a difference is named at the
/// instruction it happens on.
#[test]
fn the_cached_core_runs_the_cache_vectors_the_model_generates_now() {
    let Some(py) = python() else { return };
    let fresh = Path::new(env!("CARGO_TARGET_TMPDIR")).join("vr4300_cache_vectors.txt");
    let args = [
        "gen", "--cache", "--random", "40", "--tlb", "12", "--seed", "3", "--trace",
    ];
    let (ok, text) = model(
        py,
        &[&args[..], &["--out", fresh.to_str().expect("a path")]].concat(),
    );
    assert!(ok, "the model does not generate:\n{text}");
    let cases = parse_corpus(&fs::read_to_string(&fresh).expect("what the model wrote"));
    let (steps, clocks) = run_all_on(cache_design(), &cases, Bus::Prompt);
    println!(
        "{} cache cases, {steps} steps, {clocks} clocks",
        cases.len()
    );
}

/// The two options together: the CP1 programs, generated again for a
/// processor that has its caches too, on the core built with both. What
/// this is for is the one place the two meet — the word after a
/// floating-point exception's instruction, read for Cause.CE, comes
/// through the instruction cache — and the unit's loads and stores going
/// through the data cache.
///
/// It would not catch that fetch *filling* a line wrongly unless a later
/// instruction ran from the line, which in these programs it does.
#[test]
fn the_fpu_and_the_caches_run_the_cp1_programs_together() {
    let Some(py) = python() else { return };
    let fresh = Path::new(env!("CARGO_TARGET_TMPDIR")).join("vr4300_cp1_cached.txt");
    let args = ["gen", "--cp1", "--cached", "--seed", "5", "--trace"];
    let (ok, text) = model(
        py,
        &[&args[..], &["--out", fresh.to_str().expect("a path")]].concat(),
    );
    assert!(ok, "the model does not generate:\n{text}");
    let cases = parse_corpus(&fs::read_to_string(&fresh).expect("what the model wrote"));
    assert!(cases.len() >= 14 && cases.iter().all(|c| c.fpu && c.cache));
    let traps = cases
        .iter()
        .flat_map(|c| &c.events)
        .filter(|e| e.trap)
        .count();
    assert!(traps > 100, "only {traps} operations trapped");
    let design = design_with(&sources(), true, true, true);
    let (steps, clocks) = run_all_on(&design, &cases, Bus::Prompt);
    println!(
        "{} CP1 cases out of the caches, {steps} steps, {clocks} clocks, {traps} traps",
        cases.len()
    );
}

/// The same CP1-and-caches programs on the console's exact configuration —
/// `FPU = 1`, `CACHE = 1`, `PREFETCH = 2` (`fpu_cache_pipe_design`) — on a
/// prompt bus and a waiting one. The front end speculates through CP1's
/// branches (`BC1T`/`BC1F` and their delay slots), loads and stores and the
/// floating-point exception's peek at the next instruction; all of it must
/// stay invisible, so the pipelined core matches the model record for
/// record just as the overlap does. This is the mode the lockstep runs by
/// default.
#[test]
fn the_pipelined_console_config_runs_the_cp1_and_cache_programs() {
    let Some(py) = python() else { return };
    let fresh = Path::new(env!("CARGO_TARGET_TMPDIR")).join("vr4300_cp1_pipe.txt");
    let args = ["gen", "--cp1", "--cached", "--seed", "5", "--trace"];
    let (ok, text) = model(
        py,
        &[&args[..], &["--out", fresh.to_str().expect("a path")]].concat(),
    );
    assert!(ok, "the model does not generate:\n{text}");
    let cases = parse_corpus(&fs::read_to_string(&fresh).expect("what the model wrote"));
    assert!(cases.len() >= 14 && cases.iter().all(|c| c.fpu && c.cache));
    let design = fpu_cache_pipe_design();
    let (steps, clocks) = run_all_on(design, &cases, Bus::Prompt);
    assert_eq!(
        run_all_on(board_pipe_design(), &cases, Bus::Prompt),
        (steps, clocks),
        "disabling scan changed the CP1 trace length"
    );
    let mut failures = Vec::new();
    for (i, case) in cases.iter().enumerate() {
        let seed = 0x9192_F00Du64.wrapping_add(u64::try_from(i).expect("fits"));
        let bus = Bus::Waits(3, seed);
        let scanned = run_case(design, case, bus);
        assert_eq!(
            run_case(board_pipe_design(), case, bus),
            scanned,
            "{}: predecoded operands changed the trace or cycle count after a stall",
            case.name
        );
        if let Err(why) = scanned {
            failures.push(why);
        }
    }
    assert!(
        failures.is_empty(),
        "with a bus that waits:\n  {}",
        failures.join("\n  ")
    );
    println!(
        "{} CP1 cases on the pipelined console config, {steps} steps, {clocks} clocks: agree",
        cases.len()
    );
}

/// The caches broken on purpose, one rule at a time, and the directed
/// case that exists for the rule has to notice. The first three are the
/// rules n64-systemtest does not notice broken (the executor's mutation
/// run, `docs/n64.md`), so these cases are all that holds them, here and
/// in the executor both.
#[test]
fn a_broken_cache_does_not_pass() {
    // (what is broken, the text to find, what replaces it, the case)
    let faults = [
        (
            "Config.K0 does not switch kseg0's cache off",
            "cached = ~va[29] & k0_on;",
            "cached = ~va[29];",
            "cache_config_k0",
        ),
        (
            "Create_Dirty_Exclusive leaves its line clean",
            "cop_tag  = {2'b11, x_pa[31:12]};",
            "cop_tag  = {2'b10, x_pa[31:12]};",
            "cache_dirty_exclusive",
        ),
        (
            "Hit_Write_Back leaves its line dirty",
            "cop_tagw = cop_hit & cop_dty;\n                    cop_tag",
            "cop_tagw = 1'b0;\n                    cop_tag",
            "cache_write_back_cleans",
        ),
        (
            "a store that hits does not make its line dirty",
            "seq ? c_tag : {2'b11, x_pa[31:12]};",
            "seq ? c_tag : {2'b10, x_pa[31:12]};",
            "cache_data",
        ),
        (
            "a dirty line is replaced without being written back",
            "cs     <= (dt_q[21] & dt_q[20]) ? C_WBR : C_FILL;",
            "cs     <= C_FILL;",
            "cache_data",
        ),
        (
            "Hit_Invalidate writes its line back",
            "3'd4: cop_tagw = cop_hit;",
            "3'd4: begin cop_tagw = cop_hit; cop_wb = cop_hit & cop_dty; end",
            "cache_data",
        ),
        (
            "a line is written back to its index, not to the eight bits of it a frame holds",
            ": {c_old, c_idx[7:0], c_cnt[1:0], 2'b00};",
            ": {c_old[19:1], c_idx, c_cnt[1:0], 2'b00};",
            "cache_tags",
        ),
        (
            "Index_Load_Tag reads a valid data line as state 2",
            "taglo <= {cop_frm, cop_v, cop_v & cop_d};",
            "taglo <= {cop_frm, cop_v, 1'b0};",
            "cache_tags",
        ),
        (
            "Index_Store_Tag's state 3 does not make a data line dirty",
            "cop_tag  = {taglo[1], cop_d & taglo[1] & taglo[0], taglo[21:2]};",
            "cop_tag  = {taglo[1], 1'b0, taglo[21:2]};",
            "cache_tags",
        ),
        (
            "Fill marks the line valid and reads nothing",
            "cop_fill = 1'b1;",
            "cop_fill = 1'b0;",
            "cache_instructions",
        ),
        (
            "an instruction line is as long as a data line",
            "wire [2:0] c_last = c_i ? 3'd7 : 3'd3;",
            "wire [2:0] c_last = 3'd3;",
            "cache_instructions",
        ),
        (
            "a fetch does not wait when its segment and its line were another address's",
            "fs_good   <= ~fs_redirect & ~cf_squash;",
            "fs_good   <= 1'b1;",
            "cache_random_001",
        ),
        (
            "with Status.RE an instruction is taken from the cache where it lies",
            "{fpc[13:3], fpc[2] ^ m_re}",
            "fpc[13:2]",
            "cache_reverse_endian",
        ),
        (
            "with Status.RE a word is taken from the cache where it lies",
            ": m_dword ? {maddr[12:3], 1'b0} : {maddr[12:3], ea[2]};",
            ": m_dword ? {maddr[12:3], 1'b0} : maddr[12:2];",
            "cache_reverse_endian",
        ),
        (
            "a doubleword's second half is the word its first half was",
            "wire dd_ok  = dc_vld & (dc_ra_q == d_need);",
            "wire dd_ok  = dc_vld;",
            "cache_data",
        ),
    ];
    for (what, find, replace, name) in faults {
        let mut sources = sources();
        let mut found = 0;
        for (_, text) in &mut sources {
            found += text.matches(find).count();
            *text = text.replace(find, replace);
        }
        assert_eq!(
            found, 1,
            "the text for `{what}` is in the RTL {found} times"
        );
        let design = design_with(&sources, true, false, true);
        let case = cache_corpus()
            .iter()
            .find(|c| c.name == name)
            .unwrap_or_else(|| panic!("no case `{name}`"));
        let result = run_case(&design, case, Bus::Prompt);
        assert!(result.is_err(), "a core in which {what} passes `{name}`");
        println!("caught: {what}\n  {}", result.err().unwrap_or_default());
    }
}

/// A loop in kseg0 — a load, an add, a store, a count and a branch, over
/// one line of data — on the core without caches and with them, against a
/// memory that answers at once and one that takes eight more cycles a
/// word. Work is counted, never time: with the caches, once the loop's
/// lines are in, **no transfer is made at all**, so the loop costs the
/// same clocks whatever the memory; without, every instruction is a
/// transfer and every load and store another. With the cached fetch
/// overlap on (the default), a hit's fetch is folded into the execute
/// before it, so the loop is faster still than the clocks the header's
/// per-instruction table gives.
///
/// This is the test a cache that never hit would fail; the corpus cannot
/// see that.
#[test]
fn the_caches_make_a_loop_faster() {
    // At the reset vector, in kseg1: jump to the loop in kseg0.
    let mut image = BTreeMap::new();
    let boot: [u32; 4] = [
        0x3C08_8000, // LUI   r8, 0x8000
        0x3508_1000, // ORI   r8, r8, 0x1000
        0x0100_0008, // JR    r8
        0x3509_2000, // ORI   r9, r8, 0x2000    data at 0x80003000
    ];
    let body: [u32; 6] = [
        0x8D2A_0000, // LW    r10, 0(r9)
        0x014B_5021, // ADDU  r10, r10, r11
        0xAD2A_0004, // SW    r10, 4(r9)
        0x256B_0001, // ADDIU r11, r11, 1
        0x1000_FFFB, // BEQ   r0, r0, the loop
        0x0000_0000, // NOP
    ];
    for (i, word) in boot.iter().enumerate() {
        image.insert(0x1FC0_0000 + 4 * u32::try_from(i).expect("fits"), *word);
    }
    for (i, word) in body.iter().enumerate() {
        image.insert(0x1000 + 4 * u32::try_from(i).expect("fits"), *word);
    }
    const ROUNDS: u64 = 50;
    let measure = |design: &Design, bus: Bus| {
        let mut core = Core::new(design, &image, bus);
        // The boot, and one round to bring the lines in.
        for _ in 0..boot.len() + body.len() {
            assert!(!core.step().trap);
        }
        let (clocks, transfers) = (core.clocks, core.transfers);
        for _ in 0..ROUNDS * 6 {
            assert!(!core.step().trap);
        }
        (core.clocks - clocks, core.transfers - transfers)
    };
    let steps = ROUNDS * 6;
    let mut rows = Vec::new();
    for (name, bus) in [
        ("answers at once", Bus::Prompt),
        ("8 cycles a word", Bus::Slow(8)),
    ] {
        let (plain, plain_transfers) = measure(core_design(), bus);
        let (cached, cached_transfers) = measure(cache_design(), bus);
        let (pipelined, pipe_transfers) = measure(cache_pipe_design(), bus);
        // In mode 2, LW and SW cost two clocks each and their successors
        // use the held instruction. Allow one initial predictor refill.
        assert_eq!(pipe_transfers, 0);
        assert!(
            (ROUNDS * 8..=ROUNDS * 8 + 3).contains(&pipelined),
            "the cached loop took {pipelined} clocks with the pipeline"
        );
        // Without: a fetch an instruction, and the load and the store.
        assert_eq!(plain_transfers, ROUNDS * 8);
        // With: nothing, and so the same clocks on either memory.
        assert_eq!(cached_transfers, 0, "the loop runs out of the caches");
        // Ten clocks a round of six (1.67 an instruction), the cached fetch
        // overlap folding each simple fetch into the execute before it.
        // The round is LW, ADDU, SW, ADDIU, BEQ, NOP: the load and the store
        // are two clocks each (the overlapped EXEC and their MEM); the two
        // that follow them — ADDU after LW, ADDIU after SW — pay a FETCH,
        // because an instruction overlaps only after an EXEC-class retire,
        // not after a memory one; BEQ and its delay-slot NOP are one clock
        // each. 2 + 2 + 2 + 2 + 1 + 1 = 10. (With `PREFETCH = 0` it was
        // fourteen, two an instruction and three for the load and store.)
        assert_eq!(
            cached,
            ROUNDS * 10,
            "the cached overlap folds the simple fetches away"
        );
        rows.push((name, plain, cached, pipelined));
    }
    for (name, plain, cached, pipelined) in rows {
        println!(
            "memory that {name}, clocks per instruction without caches {:.2}, cached {:.2}, pipelined {:.2}",
            plain as f64 / steps as f64,
            cached as f64 / steps as f64,
            pipelined as f64 / steps as f64
        );
    }
}

/// The cached fetch overlap proved on the console's own configuration
/// (`CACHE = 1`): clocks and retired instructions counted over a fixed
/// directed loop that runs out of the instruction cache, with the overlap
/// off and on, compared in one process. This is the cached twin of
/// `prefetch_overlaps_the_fetch_of_the_next_instruction`, which measures
/// the bus core.
///
/// The loop is in kseg0 — direct and cached, as the console's code is —
/// reached from the reset vector in kseg1. After a warm-up pass brings the
/// line in, every instruction hits, so no transfer is made and the clocks
/// are the pipeline's alone: two an instruction with the overlap off (a
/// FETCH and an EXEC), one with it on (the FETCH folded into the EXEC
/// before it), for the common straight-line case this loop is.
///
/// It counts clocks only; that the overlapped cached core computes the
/// same results as the model is the cache corpus's and the lockstep's job
/// (they run with the overlap on).
#[test]
fn the_cached_overlap_folds_the_fetch_on_the_console_config() {
    // Boot in kseg1: point r8 at the loop in kseg0 (0x8000_1000) and jump.
    let boot: [u32; 4] = [
        0x3C08_8000, // LUI   r8, 0x8000
        0x3508_1000, // ORI   r8, r8, 0x1000
        0x0100_0008, // JR    r8
        0x0000_0000, // NOP (delay slot)
    ];
    // Eight back-to-back ALU ops, then a branch back and its delay slot:
    // ten instructions, all simple, all cached, all overlapping once warm.
    let mut body: Vec<u32> = (0..8u32).map(|i| 0x2529_0001 + (i << 16)).collect();
    body.push(0x1000_FFF7); // BEQ r0, r0, the loop top (delay slot - 9 words)
    body.push(0x0000_0000); // NOP, the delay slot
    let body_len = u32::try_from(body.len()).expect("fits");

    let mut image = BTreeMap::new();
    for (i, word) in boot.iter().enumerate() {
        image.insert(0x1FC0_0000 + 4 * u32::try_from(i).expect("fits"), *word);
    }
    for (i, word) in body.iter().enumerate() {
        image.insert(0x1000 + 4 * u32::try_from(i).expect("fits"), *word);
    }

    const ROUNDS: u64 = 40;
    let steps = ROUNDS * u64::from(body_len);
    let measure = |design: &Design| {
        let mut core = Core::new(design, &image, Bus::Prompt);
        // Boot, then one round to fill the loop's line.
        let warm = u64::try_from(boot.len()).expect("fits") + u64::from(body_len);
        for _ in 0..warm {
            assert!(!core.step().trap, "the warm-up trapped");
        }
        let (clocks, transfers) = (core.clocks, core.transfers);
        for _ in 0..steps {
            assert!(!core.step().trap, "the loop trapped");
        }
        (core.clocks - clocks, core.transfers - transfers)
    };

    let (off, off_transfers) = measure(cache_no_prefetch_design());
    let (on, on_transfers) = measure(cache_design());
    println!(
        "the console-config loop of {body_len} cached instructions: \
         overlap off {off} clocks ({:.3} an instruction), on {on} ({:.3})",
        off as f64 / steps as f64,
        on as f64 / steps as f64,
    );
    // Warm: no transfer either way, so the clocks are the pipeline's.
    assert_eq!(off_transfers, 0, "the loop runs out of the caches");
    assert_eq!(on_transfers, 0, "the loop runs out of the caches");
    assert_eq!(
        off,
        2 * steps,
        "the overlap off is two clocks an instruction"
    );
    assert_eq!(
        on, steps,
        "the overlap on is one clock an instruction on a warm straight-line loop"
    );
}

/// The pipelined cached front end (`PREFETCH = 2`) on the console
/// configuration, its clocks counted against the overlap's. This is the
/// point of the whole mode: a fetch/decode register that closes the
/// console's 16 ns on every seed (the timing is in the README), and a
/// predictor that keeps a taken branch from costing the bubble a bare
/// register would. The loop is eight ALU ops, a taken `BEQ` and its delay
/// slot — one taken transfer a round — run warm out of the instruction
/// cache. A bare two-ahead register mispredicts that `BEQ` every round
/// (CPI about 1.1); with the branch target buffer the loop is predicted
/// after its first turn, so it folds to about one clock an instruction, as
/// the overlap does but at the register's timing.
///
/// It counts clocks only; that the pipelined core computes the model's
/// results is `the_pipelined_cached_core_runs_the_cache_corpus_as_the_model_does`
/// and the lockstep. No wall-clock is asserted.
#[test]
fn the_predictor_folds_the_taken_branch_on_the_console_config() {
    let boot: [u32; 4] = [
        0x3C08_8000, // LUI   r8, 0x8000
        0x3508_1000, // ORI   r8, r8, 0x1000
        0x0100_0008, // JR    r8
        0x0000_0000, // NOP (delay slot)
    ];
    let mut body: Vec<u32> = (0..8u32).map(|i| 0x2529_0001 + (i << 16)).collect();
    body.push(0x1000_FFF7); // BEQ r0, r0, the loop top
    body.push(0x0000_0000); // NOP, the delay slot
    let body_len = u32::try_from(body.len()).expect("fits");

    let mut image = BTreeMap::new();
    for (i, word) in boot.iter().enumerate() {
        image.insert(0x1FC0_0000 + 4 * u32::try_from(i).expect("fits"), *word);
    }
    for (i, word) in body.iter().enumerate() {
        image.insert(0x1000 + 4 * u32::try_from(i).expect("fits"), *word);
    }

    const ROUNDS: u64 = 60;
    let steps = ROUNDS * u64::from(body_len);
    let measure = |design: &Design| {
        let mut core = Core::new(design, &image, Bus::Prompt);
        // Boot, then two rounds: one to fill the line, one to teach the
        // predictor the branch (it learns a taken branch when it retires).
        let warm = u64::try_from(boot.len()).expect("fits") + 2 * u64::from(body_len);
        for _ in 0..warm {
            assert!(!core.step().trap, "the warm-up trapped");
        }
        let (clocks, transfers) = (core.clocks, core.transfers);
        for _ in 0..steps {
            assert!(!core.step().trap, "the loop trapped");
        }
        (core.clocks - clocks, core.transfers - transfers)
    };

    let (overlap, overlap_t) = measure(cache_design());
    let (pipe, pipe_t) = measure(cache_pipe_design());
    println!(
        "the console-config loop of {body_len} instructions, one taken branch a round: \
         overlap {overlap} clocks ({:.3} an instruction), pipelined {pipe} ({:.3})",
        overlap as f64 / steps as f64,
        pipe as f64 / steps as f64,
    );
    assert_eq!(overlap_t, 0, "the loop runs out of the caches");
    assert_eq!(pipe_t, 0, "the loop runs out of the caches");
    // The overlap is one clock an instruction on this loop (the branch
    // target is `npc`, a register, one ahead). The pipelined core, two
    // ahead, needs the predictor to match it — and does, within a hair: a
    // taken branch predicted costs no bubble, so the warm, predicted loop is
    // one clock an instruction too, not the 1.1 a bare register would be.
    assert_eq!(overlap, steps, "the overlap folds the straight-line loop");
    assert!(
        pipe <= steps + steps / 20,
        "the predicted loop is not within 5% of one clock an instruction: {pipe} for {steps}"
    );
}

/// A poorly predictable branch, to exercise the mispredict-and-refill path
/// and show it is both correct and honestly costed. The loop toggles a
/// register and branches on it, so a forward conditional branch alternates
/// taken and not-taken every turn: the branch target buffer is wrong about
/// half the time and the stream refills. The pipelined core's events are
/// cross-checked against the overlap's, step for step — the overlap is the
/// mode the lockstep and the cache corpus validate against the model, so
/// matching it is matching them — and the clocks are printed for both so
/// the mispredict cost is visible, not hidden.
///
/// What it would catch: a mispredict that commits the wrong instruction, a
/// refill that loses or repeats one, a flush that corrupts the toggling
/// register — any of these moves an event, and the cross-check names the
/// step. What it would not: a cost (the overlap, one ahead, has no
/// mispredict here, so this is not an equal-speed claim — only an
/// equal-result one).
#[test]
fn a_poorly_predictable_branch_stays_correct_through_the_refill() {
    let boot: [u32; 4] = [
        0x3C08_8000, // LUI  r8, 0x8000
        0x3508_1000, // ORI  r8, r8, 0x1000
        0x0100_0008, // JR   r8
        0x0000_0000, // NOP
    ];
    // top: r9++ ; r16 = r9 & 1 ; BEQ r16,r0,+2 (skip the odd-only add when
    // even) ; NOP ; ADDIU r11,r11,1 (odd only) ; ADDIU r12,r12,1 ; BEQ loop.
    let body: [u32; 7] = [
        0x2529_0001, // ADDIU r9, r9, 1
        0x3130_0001, // ANDI  r16, r9, 1
        0x1200_0002, // BEQ   r16, r0, +2   (alternates taken/not-taken)
        0x0000_0000, // NOP (delay slot)
        0x256B_0001, // ADDIU r11, r11, 1   (only when r9 is odd)
        0x258C_0001, // ADDIU r12, r12, 1
        0x1000_FFF9, // BEQ   r0, r0, the loop top
    ];
    // The back branch sits at index 6, its delay slot is the NOP that the
    // boot's own padding supplies at index 7's address; add one.
    let mut image = BTreeMap::new();
    for (i, word) in boot.iter().enumerate() {
        image.insert(0x1FC0_0000 + 4 * u32::try_from(i).expect("fits"), *word);
    }
    for (i, word) in body.iter().enumerate() {
        image.insert(0x1000 + 4 * u32::try_from(i).expect("fits"), *word);
    }
    image.insert(0x1000 + 4 * 7, 0x0000_0000); // NOP, the back branch's slot

    let run = |design: &Design, steps: usize, slot: u32, bus: Bus| -> (Vec<Event>, u64) {
        let mut program = image.clone();
        program.insert(0x100c, slot);
        let mut core = Core::new(design, &program, bus);
        let mut events = Vec::with_capacity(steps);
        let before = core.clocks;
        for _ in 0..steps {
            let e = core.step();
            assert!(!e.trap, "the branchy loop trapped");
            events.push(e);
        }
        (events, core.clocks - before)
    };
    const STEPS: usize = 600;
    let (ov_events, ov_clocks) = run(cache_design(), STEPS, 0, Bus::Prompt);
    let (pf_events, pf_clocks) = run(cache_pipe_design(), STEPS, 0, Bus::Prompt);
    assert_eq!(
        pf_events, ov_events,
        "the pipelined core and the overlap diverge on a mispredicting branch"
    );
    println!(
        "a poorly predictable branch, {STEPS} steps: overlap {ov_clocks} clocks ({:.3} \
         an instruction), pipelined {pf_clocks} ({:.3}) — the refill's cost, correct throughout",
        ov_clocks as f64 / STEPS as f64,
        pf_clocks as f64 / STEPS as f64,
    );
    // The pipelined core pays for its mispredicts (more clocks than the
    // one-ahead overlap) but never more than the plain machine would.
    assert!(pf_clocks >= ov_clocks, "a free mispredict is suspicious");
    assert!(
        pf_clocks <= 2 * STEPS as u64,
        "the refill costs more than the multi-cycle machine: {pf_clocks} for {STEPS}"
    );

    // Hold a predicted target across a data refill and then across
    // cache hits. The delay slot always executes, even when the target
    // in the held register is wrong.
    for slot in [0x8d0d_2000, 0xdd0d_2000, 0xad0b_2000] {
        // LW, LD into r13 and SW from r11, all at 0x2000(r8).
        let expected = run(cache_design(), STEPS, slot, Bus::Slow(4)).0;
        let actual = run(cache_pipe_design(), STEPS, slot, Bus::Slow(4));
        assert_eq!(actual.0, expected, "delay slot {slot:08x}");
        assert_eq!(
            run(board_pipe_design(), STEPS, slot, Bus::Slow(4)),
            actual,
            "board guard changed retirement or clocks for slot {slot:08x}"
        );
    }
}

// ---------------------------------------------------------------------------
// CP1
// ---------------------------------------------------------------------------

fn cp1_corpus() -> &'static [Case] {
    static CORPUS: OnceLock<Vec<Case>> = OnceLock::new();
    CORPUS.get_or_init(|| {
        let path = root().join("testdata/ip/vr4300_cp1_corpus.txt");
        let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        parse_corpus(&text)
    })
}

/// The core built with `FPU = 1` against the model's CP1 corpus: every
/// step's event, then the general registers, the 32 floating-point
/// registers, FCSR and memory. The corpus moves FCSR and the result to
/// general registers after each operation, so each is in the event hash
/// as well as in the final state.
///
/// What it does not catch: what the model and the RTL share — they were
/// written by one reader — and what stands behind the model on CP1 is
/// n64-systemtest's tests, through the executor (README.md). And nothing
/// the corpus's operands do not reach.
#[test]
fn the_fpu_runs_the_cp1_corpus_as_the_model_does() {
    let cases = cp1_corpus();
    assert!(cases.len() >= 14, "only {} cases", cases.len());
    let (steps, clocks) = run_all_on(fpu_design(), cases, Bus::Prompt);
    // The pipelined product and the restorable eight-bit steps must
    // agree with the model and finish in the same number of clocks.
    let staged = design_mode(&sources(), true, true, false, "1", "0");
    assert_eq!(run_all_on(&staged, cases, Bus::Prompt), (steps, clocks));
    println!(
        "{} CP1 cases, {steps} steps, {clocks} clocks: the core and the model agree on \
         every one",
        cases.len()
    );
}

/// The same when the bus makes every transfer wait: the peek at the next
/// instruction that a floating-point exception makes is a fetch like any
/// other, and must not depend on being answered at once.
#[test]
fn the_fpu_runs_the_cp1_corpus_on_a_bus_that_makes_it_wait() {
    let cases = cp1_corpus();
    let design = fpu_design();
    let mut failures = Vec::new();
    for (i, case) in cases.iter().enumerate() {
        let seed = 0xF00D_0000 + u64::try_from(i).expect("fits");
        if let Err(why) = run_case(design, case, Bus::Waits(3, seed)) {
            failures.push(why);
        }
    }
    assert!(
        failures.is_empty(),
        "with a bus that waits:\n  {}",
        failures.join("\n  ")
    );
}

/// The clocks a CP1 instruction takes against a bus that answers at
/// once, counted: the figures in `vr4300_fpu.v`'s header and the README.
#[test]
fn fpu_instructions_take_the_clocks_the_header_says() {
    let op = |fmt: u32, func: u32, fd: u32, fs: u32, ft: u32| {
        17 << 26 | fmt << 21 | ft << 16 | fs << 11 | fd << 6 | func
    };
    let program: [(u32, u64, &str); 20] = [
        (0x3C01_2400, 2, "LUI"),
        (0x4081_6000, 2, "MTC0 Status: CU1 and FR"),
        (0x3C02_3FF0, 3, "LUI, after a write to Status"),
        (0x0002_103C, 2, "DSLL32: 1.0"),
        (0x3C03_4008, 2, "LUI"),
        (0x0003_183C, 2, "DSLL32: 3.0"),
        (0x44A2_1000, 3, "DMTC1"),
        (0x44A3_2000, 3, "DMTC1"),
        (0x4425_1000, 2, "DMFC1"),
        (op(17, 6, 6, 2, 0), 3, "MOV.D"),
        (op(17, 50, 0, 2, 4), 3, "C.EQ.D"),
        (0x4500_0001, 2, "BC1T, not taken"),
        (op(17, 5, 6, 2, 0), 3, "ABS.D, in the delay slot"),
        (op(17, 0, 6, 2, 4), 7, "ADD.D"),
        (op(17, 2, 6, 2, 4), 12, "MUL.D"),
        (op(17, 3, 6, 2, 4), 61, "DIV.D"),
        (op(17, 4, 6, 4, 0), 60, "SQRT.D"),
        (op(17, 36, 6, 4, 0), 5, "CVT.W.D"),
        (op(17, 32, 6, 4, 0), 4, "CVT.S.D"),
        (op(20, 33, 6, 6, 0), 5, "CVT.D.W"),
    ];
    let mut image = BTreeMap::new();
    for (i, (word, _, _)) in program.iter().enumerate() {
        image.insert(0x1FC0_0000 + 4 * u32::try_from(i).expect("fits"), *word);
    }
    // Prefetch off: these are each operation's own cost, which is what the
    // README's table states; with prefetch on the simple ones' fetches
    // overlap, as `prefetch_overlaps_the_fetch_of_the_next_instruction`
    // shows for the integer core.
    let mut core = Core::new(fpu_no_prefetch_design(), &image, Bus::Prompt);
    let mut wrong = Vec::new();
    for (_, clocks, name) in &program {
        let before = core.clocks;
        let event = core.step();
        assert!(!event.trap, "{name} trapped");
        let took = core.clocks - before;
        if took != *clocks {
            wrong.push(format!("{name} took {took} clocks, not {clocks}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("; "));
}

/// The committed CP1 corpus is small. Here the model writes 24 more
/// programs of random operations from another seed — 2 304 operations —
/// with every step listed, and the core has to match step for step, so a
/// difference is named at the instruction it happens on.
#[test]
fn the_fpu_runs_the_cp1_vectors_the_model_generates_now() {
    let Some(py) = python() else { return };
    let fresh = Path::new(env!("CARGO_TARGET_TMPDIR")).join("vr4300_cp1_vectors.txt");
    let args = ["gen", "--cp1", "--random", "24", "--seed", "9", "--trace"];
    let (ok, text) = model(
        py,
        &[&args[..], &["--out", fresh.to_str().expect("a path")]].concat(),
    );
    assert!(ok, "the model does not generate:\n{text}");
    let cases = parse_corpus(&fs::read_to_string(&fresh).expect("what the model wrote"));
    let traps = cases
        .iter()
        .flat_map(|c| &c.events)
        .filter(|e| e.trap)
        .count();
    assert!(traps > 100, "only {traps} operations trapped");
    let (steps, clocks) = run_all_on(fpu_design(), &cases, Bus::Prompt);
    println!(
        "{} CP1 cases, {steps} steps, {clocks} clocks, {traps} traps among them",
        cases.len()
    );
}

/// The FPU broken on purpose, one behaviour at a time — each the IEEE
/// reading, or the obvious one, of something the part does differently
/// or that is easy to get wrong — and the committed CP1 corpus has to
/// notice every one.
#[test]
fn a_broken_fpu_does_not_pass() {
    let faults = [
        (
            "a tie rounds up instead of to even",
            "2'd0:    round_up = half & (sticky | odd);",
            "2'd0:    round_up = half;",
        ),
        (
            "tininess is judged after rounding",
            "wire        rd_tiny = slt13(r_x, e_min);",
            "wire        rd_tiny = slt13(rd_x, e_min);",
        ),
        (
            "a quiet NaN does not make the quiet compares Invalid",
            "if (cmp_un & (fn[3] | a_loud | b_loud)) k_flags <= X_V;",
            "if (cmp_un & fn[3]) k_flags <= X_V;",
        ),
        (
            "Cause.CE after a floating-point exception is always 1",
            "wire [1:0]  pk_ce   = (pk_word[31:28] == 4'b0100) ? pk_word[27:26] : 2'd0;",
            "wire [1:0]  pk_ce   = 2'd1;",
        ),
        (
            "with Status.FR clear an odd fs is still its own register",
            "wire [4:0]  a_idx  = {a_raw[4:1], a_raw[0] & fr};",
            "wire [4:0]  a_idx  = a_raw;",
        ),
        (
            "a difference forgets what was shifted out of the smaller operand",
            ": (add_big - mag - {63'd0, sticky});",
            ": (add_big - mag);",
        ),
        (
            "a denormal operand is computed with instead of refused",
            "wire        a_ref = (a_nan & ~a_f[51]) | (a_ez & ~a_fz);",
            "wire        a_ref = (a_nan & ~a_f[51]);",
        ),
        (
            "MOV clears the cause bits like every other operation",
            "// MOV\n                                k_apply <= 1'b0;",
            "// MOV\n                                k_apply <= 1'b1;",
        ),
    ];
    for (what, find, replace) in faults {
        let mut sources = sources();
        let mut found = 0;
        for (_, text) in &mut sources {
            found += text.matches(find).count();
            *text = text.replace(find, replace);
        }
        assert_eq!(
            found, 1,
            "the text for `{what}` is in the RTL {found} times"
        );
        let design = design_from(&sources, true, true);
        let caught = cp1_corpus()
            .iter()
            .filter(|case| run_case(&design, case, Bus::Prompt).is_err())
            .count();
        assert!(caught > 0, "an FPU in which {what} passes the CP1 corpus");
        println!("caught by {caught} cases: {what}");
    }
}

/// The integer programs on the core with an FPU: the model writes its
/// directed cases and 24 random ones again for a processor that has CP1,
/// with every step listed, and the core built with `FPU = 1` runs them.
/// The integer core must be untouched by the unit being there, and the
/// random programs — whose random words are now and then CP1
/// instructions, with garbage in every field — must do on the RTL what
/// they do on the model.
#[test]
fn the_core_with_an_fpu_runs_the_integer_programs_too() {
    let Some(py) = python() else { return };
    let fresh = Path::new(env!("CARGO_TARGET_TMPDIR")).join("vr4300_fpu_integer.txt");
    let (ok, text) = model(
        py,
        &[
            "gen",
            "--fpu",
            "--trace",
            "--out",
            fresh.to_str().expect("a path"),
        ],
    );
    assert!(ok, "the model does not generate:\n{text}");
    let cases = parse_corpus(&fs::read_to_string(&fresh).expect("what the model wrote"));
    assert!(cases.len() >= 40 && cases.iter().all(|c| c.fpu));
    let (steps, _) = run_all_on(fpu_design(), &cases, Bus::Prompt);
    println!(
        "{} integer cases, {steps} steps, agree on the core with an FPU",
        cases.len()
    );
}

/// A harness that cannot fail proves nothing, so the core is broken on
/// purpose, one behaviour at a time, and the case that exists for that
/// behaviour has to notice. Each fault is one a real implementation
/// could make: four of the five are the reading the manual gives, where
/// the part does something else.
#[test]
fn a_broken_core_does_not_pass() {
    // (what is broken, the text to find, what replaces it, the case)
    let faults = [
        (
            "SRA shifts the 32-bit word, as the manual says, not all 64 bits",
            "(sh_64 | sh_arith) ? {sh_arith & b[63], b}",
            "sh_64 ? {sh_arith & b[63], b} : sh_arith ? {{33{b[31]}}, b[31:0]}",
            "sext32_noncanonical",
        ),
        (
            "LWR sign-extends at every offset",
            "2'd0:    lwr_v = {b[63:8],  w[31:24]};",
            "2'd0:    lwr_v = {{32{b[31]}}, b[31:8], w[31:24]};",
            "unaligned",
        ),
        (
            "a link is pc + 8 even in a delay slot",
            "R_LINK:  ex_val = npc4;",
            "R_LINK:  ex_val = pc + 64'd8;",
            "delay_slots",
        ),
        (
            "a TLB miss with EXL set still uses the refill vector",
            "(ex_refill & ~st_exl) ?",
            "ex_refill ?",
            "tlb_translate",
        ),
        (
            "the timer interrupt is raised one count late",
            "if (count_next == compare) cause_ip7 <= 1'b1;",
            "if (count == compare) cause_ip7 <= 1'b1;",
            "count_compare",
        ),
        (
            "Status.RE reverses supervisor mode too",
            "wire m_re     = m_user & st_re;",
            "wire m_re     = ~m_kernel & st_re;",
            "reverse_endian",
        ),
        (
            "with Status.RE an instruction is still fetched where it lies",
            ": in_fetch ? {x_pa[31:3], x_pa[2] ^ m_re, 2'b00}",
            ": in_fetch ? {x_pa[31:2], 2'b00}",
            "reverse_endian",
        ),
        (
            "with Status.RE a byte is where a halfword would be",
            ": m_half ? 3'd6 : 3'd7;",
            ": 3'd6;",
            "reverse_endian",
        ),
        (
            "a fetch does not wait when its segment was judged for another address",
            "fs_good   <= ~fs_redirect & ~cf_squash;",
            "fs_good   <= 1'b1;",
            "user_supervisor",
        ),
    ];
    for (what, find, replace, name) in faults {
        let mut sources = sources();
        let mut found = 0;
        for (_, text) in &mut sources {
            found += text.matches(find).count();
            *text = text.replace(find, replace);
        }
        assert_eq!(
            found, 1,
            "the text for `{what}` is in the RTL {found} times"
        );
        let design = design_from(&sources, true, false);
        let case = corpus()
            .iter()
            .find(|c| c.name == name)
            .unwrap_or_else(|| panic!("no case `{name}`"));
        let result = run_case(&design, case, Bus::Prompt);
        assert!(result.is_err(), "a core in which {what} passes `{name}`");
        println!("caught: {what}\n  {}", result.err().unwrap_or_default());
    }
}

/// The clocks an instruction takes against a bus that answers at once,
/// counted. These are the figures in the core's header and README — the
/// cost of one instruction on its own, with fetch-during-execute off
/// (`PREFETCH = 0`). With it on, a simple instruction's fetch is overlapped
/// with the one before and so costs nothing of its own; that win, and that
/// these per-instruction costs are unchanged by prefetch when it cannot
/// overlap, is `prefetch_overlaps_the_fetch_of_the_next_instruction`.
#[test]
fn instructions_take_the_clocks_the_header_says() {
    // A program at the reset vector, which is in kseg1 and so needs no
    // TLB: (the instruction, the clocks it must take).
    let program: [(u32, u64, &str); 16] = [
        (0x3C14_A000, 2, "LUI"),
        (0x3694_4000, 2, "ORI"),
        (0x0282_1821, 2, "ADDU"),
        (0x8E83_0000, 3, "LW"),
        (0xAE83_0004, 3, "SW"),
        (0xDE83_0000, 4, "LD"),
        (0xFE83_0008, 4, "SD"),
        (0x6A83_0000, 4, "LDL"),
        (0x1000_0001, 2, "BEQ"),
        (0x0000_0000, 2, "NOP, in the delay slot"),
        (0x0000_0000, 2, "NOP, at the target"),
        (0x0294_0018, 8, "MULT"),
        (0x0294_001C, 11, "DMULT"),
        (0x0294_001A, 35, "DIV"),
        (0x0294_001E, 67, "DDIV"),
        (0x4200_0008, 3, "TLBP"),
    ];
    let mut image = BTreeMap::new();
    for (i, (word, _, _)) in program.iter().enumerate() {
        image.insert(0x1FC0_0000 + 4 * u32::try_from(i).expect("fits"), *word);
    }
    let mut core = Core::new(no_prefetch_design(), &image, Bus::Prompt);
    for (_, clocks, name) in &program {
        let before = core.clocks;
        let event = core.step();
        assert!(!event.trap, "{name} trapped");
        assert_eq!(
            core.clocks - before,
            *clocks,
            "{name} took {} clocks",
            core.clocks - before
        );
    }
}

/// Fetch-during-execute, measured: the same programs run with `PREFETCH`
/// off and on, the clocks each took counted in one process, clocks an
/// instruction printed for both. It proves the win is real and that the
/// architecture did not change (both runs agree with the model through the
/// corpus; this only times them).
///
/// It would not catch a prefetch that overlapped *incorrectly* — that is
/// the corpus's and the lockstep's job, which compare every step's
/// architectural result against the model with prefetch on. This counts
/// clocks only.
#[test]
fn prefetch_overlaps_the_fetch_of_the_next_instruction() {
    fn clocks_for(design: &Design, image: &BTreeMap<u32, u32>, steps: u32) -> u64 {
        let mut core = Core::new(design, image, Bus::Prompt);
        let before = core.clocks;
        for _ in 0..steps {
            assert!(!core.step().trap, "the program trapped");
        }
        core.clocks - before
    }

    // A straight run of register-register ALU ops at the reset vector,
    // which is kseg1: direct, so no TLB, and every fetch is one the execute
    // before it can hide. `ORI r1, r1, i`.
    const N: u32 = 64;
    let mut image = BTreeMap::new();
    for i in 0..N {
        image.insert(0x1FC0_0000 + 4 * i, 0x3421_0000 | i);
    }
    let off = clocks_for(no_prefetch_design(), &image, N);
    let on = clocks_for(core_design(), &image, N);
    let steps = u64::from(N);
    println!(
        "{steps} back-to-back ALU ops, a bus that answers at once: \
         off {off} clocks ({:.3} an instruction), on {on} ({:.3})",
        off as f64 / steps as f64,
        on as f64 / steps as f64,
    );
    // Off: the multi-cycle two clocks an instruction, a FETCH and an EXEC.
    // On: one clock each but the very first, whose fetch has nothing before
    // it to overlap with — a two-stage pipeline's fill.
    assert_eq!(off, 2 * steps, "prefetch off is two clocks an instruction");
    assert_eq!(
        on,
        steps + 1,
        "prefetch on is one clock an instruction after the first"
    );

    // The mixed directed program of `instructions_take_the_clocks`:
    // memory, a branch and its delay slot, multiply and divide. Prefetch
    // overlaps the simple runs inside it and cannot hurt the rest, so it is
    // strictly fewer clocks.
    let mixed: [u32; 16] = [
        0x3C14_A000,
        0x3694_4000,
        0x0282_1821,
        0x8E83_0000,
        0xAE83_0004,
        0xDE83_0000,
        0xFE83_0008,
        0x6A83_0000,
        0x1000_0001,
        0x0000_0000,
        0x0000_0000,
        0x0294_0018,
        0x0294_001C,
        0x0294_001A,
        0x0294_001E,
        0x4200_0008,
    ];
    let mut mimage = BTreeMap::new();
    for (i, word) in mixed.iter().enumerate() {
        mimage.insert(0x1FC0_0000 + 4 * u32::try_from(i).expect("fits"), *word);
    }
    let n = u32::try_from(mixed.len()).expect("fits");
    let moff = clocks_for(no_prefetch_design(), &mimage, n);
    let mon = clocks_for(core_design(), &mimage, n);
    println!("the mixed program of {n} instructions: off {moff} clocks, on {mon}");
    assert!(
        mon < moff,
        "prefetch is strictly faster on the mixed program: {mon} vs {moff}"
    );
}

/// What a byte or a halfword store drives on the lanes it does not
/// enable. A memory never looks, so no corpus can see it — every corpus
/// passed with the byte in all four lanes. The console's SP memory, PIF
/// RAM and cartridge bus take the whole word, and what the part drives
/// there is the register shifted into place, zeros below it
/// (n64-systemtest's `spmem: SB`, `SH`; README.md, "The bus").
///
/// This was found by running that ROM on the RTL in step with the
/// executor (`tests/n64_rtl_lockstep.rs`), at its step 1 075 742, where
/// a halfword stored to the cartridge bus came back as `0FFE0FFE` and
/// not `0FFE0000`.
#[test]
fn a_small_store_drives_the_register_shifted_into_place() {
    // (the instruction, the word on the bus)
    let program: [(u32, Option<u32>, &str); 9] = [
        (0x3C14_A000, None, "LUI"),
        (0x3694_4000, None, "ORI"),
        (0x3C03_1234, None, "LUI"),
        (0x3463_5678, None, "ORI: 12345678"),
        (0xA283_0000, Some(0x7800_0000), "SB at 0"),
        (0xA283_0001, Some(0x5678_0000), "SB at 1"),
        (0xA283_0003, Some(0x1234_5678), "SB at 3"),
        (0xA683_0000, Some(0x5678_0000), "SH at 0"),
        (0xA683_0002, Some(0x1234_5678), "SH at 2"),
    ];
    let mut image = BTreeMap::new();
    for (i, (word, ..)) in program.iter().enumerate() {
        image.insert(0x1FC0_0000 + 4 * u32::try_from(i).expect("fits"), *word);
    }
    let mut core = Core::new(core_design(), &image, Bus::Prompt);
    for &(_, want, name) in &program {
        assert!(!core.step().trap, "{name} trapped");
        if let Some(want) = want {
            assert_eq!(core.wrote, want, "{name}: {:08x}", core.wrote);
        }
    }
}

/// `bus_size` and `bus_lo`, which no memory needs and so no corpus sees:
/// the size of each kind of access and the low address bits of the small
/// ones, read off the bus as a program at the reset vector makes them.
/// The console's RCP looks at both (`docs/n64.md` 3.1).
///
/// It would not catch either being wrong during a line fill or a
/// write-back, where they are stated to be a word at 0 and nothing reads
/// them.
#[test]
fn the_bus_says_what_an_access_is() {
    // (the instruction, then of its last transfer: address, size, low bits)
    let program: [(u32, u32, u64, u64, &str); 9] = [
        (0x3C14_A000, 0x1FC0_0000, 2, 0, "LUI: the fetch"),
        (0x3694_4000, 0x1FC0_0004, 2, 0, "ORI: the fetch"),
        (0x8283_0007, 0x4004, 0, 3, "LB at 7"),
        (0x9683_0006, 0x4004, 1, 2, "LHU at 6"),
        (0x8E83_0004, 0x4004, 2, 0, "LW"),
        (0xA283_0001, 0x4000, 0, 1, "SB at 1"),
        (0xA683_0002, 0x4000, 1, 2, "SH at 2"),
        (0x8A83_0002, 0x4000, 2, 0, "LWL at 2"),
        (0xFE83_0008, 0x400C, 3, 0, "SD: its second half"),
    ];
    let mut image = BTreeMap::new();
    for (i, (word, ..)) in program.iter().enumerate() {
        image.insert(0x1FC0_0000 + 4 * u32::try_from(i).expect("fits"), *word);
    }
    // Prefetch off: with it on, the last transfer after an instruction is
    // the prefetch of the next one, not this instruction's own access. The
    // sizes and low bits an access type drives are the same either way;
    // what moves is which transfer is last, so this reads them off the
    // plain core. (The cached core has prefetch off already.)
    for design in [no_prefetch_design(), cache_design()] {
        let mut core = Core::new(design, &image, Bus::Prompt);
        for &(_, addr, size, lo, name) in &program {
            assert!(!core.step().trap, "{name} trapped");
            let (at, _, got_size, got_lo) = core.last;
            assert_eq!((at, got_size, got_lo), (addr, size, lo), "{name}");
        }
    }
}

/// With `COUNT_ON_STEP` clear — which is how a console builds the core —
/// Count advances on `count_tick` and on nothing else, and the timer
/// interrupt is raised by the tick that brings it to Compare. Every other
/// test here runs with the parameter set, as the model counts; this is
/// the only one that drives the pin.
///
/// It would not catch a tick lost while the core is in a state this short
/// program never enters (a multiply, a TLB search).
#[test]
fn count_follows_count_tick_when_it_is_not_counting_steps() {
    const COMPARE: u64 = 8;
    let mut image = BTreeMap::new();
    // ADDIU r3, r0, 8; MTC0 r3, Compare; then Count and Cause, read in
    // turn into r2, forty times over.
    image.insert(
        0x1FC0_0000,
        0x2403_0000 | u32::try_from(COMPARE).expect("fits"),
    );
    image.insert(0x1FC0_0004, 0x4083_5800);
    for i in 0..40u32 {
        let word = if i % 2 == 0 { 0x4002_4800 } else { 0x4002_6800 };
        image.insert(0x1FC0_0008 + 4 * i, word);
    }
    let design = design_from(&sources(), false, false);
    let mut core = Core::new(&design, &image, Bus::Prompt);
    // A tick on one clock in four, and how many there have been before
    // the cycle now beginning.
    let mut ticks = 0u64;
    let mut reads = 0;
    let mut raised = 0;
    while reads < 40 {
        let tick = core.clocks % 4 == 1;
        core.set(core.count_tick, 1, u64::from(tick));
        if let Some(event) = core.clock() {
            assert!(!event.trap, "nothing here traps");
            if event.reg == 2 {
                if reads % 2 == 0 {
                    assert_eq!(event.value, ticks, "Count after {ticks} ticks");
                } else {
                    let ip7 = event.value >> 15 & 1 == 1;
                    assert_eq!(ip7, ticks >= COMPARE, "IP7 after {ticks} ticks");
                    raised += u32::from(ip7);
                }
                reads += 1;
            }
        }
        ticks += u64::from(tick);
    }
    assert!(
        raised > 0 && raised < 20,
        "IP7 was seen both clear and set: set {raised} times of 20"
    );
}

// ---------------------------------------------------------------------------
// The save-state
// ---------------------------------------------------------------------------

impl Core<'_> {
    /// The scalar save vector `ss_o`: the main sequential block, the
    /// multiply-divide unit and the registered TLB lookup, all of it.
    fn ss(&mut self) -> Logic {
        self.sim.get(self.ss_o)
    }

    /// Streams the 32 general registers out through the GPR save port:
    /// `gpr_save_dout` is `regs[gpr_save_addr]` combinationally.
    fn save_gprs(&mut self) -> Vec<Logic> {
        (0..32)
            .map(|i| {
                self.set(self.gpr_save_addr, 5, i);
                self.sim.get(self.gpr_save_dout)
            })
            .collect()
    }

    /// Streams the 32 TLB entries out through the TLB save port.
    fn save_tlb(&mut self) -> Vec<Logic> {
        (0..32)
            .map(|i| {
                self.set(self.tlb_save_addr, 5, i);
                self.sim.get(self.tlb_save_dout)
            })
            .collect()
    }

    /// Reloads the whole save-state with the core paused (`ce` low
    /// throughout, so no functional edge competes): the scalar vector in
    /// one clock, then the register file and the TLB a word a clock each
    /// through their addressed ports. The load beats the held update.
    fn restore(&mut self, ss: &Logic, gprs: &[Logic], tlb: &[Logic]) {
        self.set(self.ce, 1, 0);
        self.sim.set(self.ss_i, ss.clone());
        self.set(self.ss_we, 1, 1);
        self.sim.step();
        self.set(self.ss_we, 1, 0);
        for (i, w) in gprs.iter().enumerate() {
            self.set(self.gpr_save_addr, 5, u64::try_from(i).expect("fits"));
            self.sim.set(self.gpr_save_din, w.clone());
            self.set(self.gpr_save_we, 1, 1);
            self.sim.step();
        }
        self.set(self.gpr_save_we, 1, 0);
        for (i, w) in tlb.iter().enumerate() {
            self.set(self.tlb_save_addr, 5, u64::try_from(i).expect("fits"));
            self.sim.set(self.tlb_save_din, w.clone());
            self.set(self.tlb_save_we, 1, 1);
            self.sim.step();
        }
        self.set(self.tlb_save_we, 1, 0);
        self.set(self.ce, 1, 1);
    }

    /// Overwrites the register file and the TLB store with garbage, so a
    /// restore that silently does nothing is told apart from one that
    /// works: these arrays are not touched by the free run, so without
    /// this a broken reload of an unchanged array would read back correct.
    fn clobber(&mut self) {
        for i in 0..32u64 {
            let v = 0x0BAD_0BAD_0000_0000 ^ i.wrapping_mul(0x9E37_79B9_7F4A_7C15);
            self.sim.set_mem(self.regs, i, Logic::from_u64(v, 64));
            let hi = Logic::from_u64(0x2AC0_0000 ^ i.wrapping_mul(0x1357), 30);
            let lo = Logic::from_u64(v.rotate_left(17), 64);
            self.sim.set_mem(self.tlb_ram, i, hi.concat(&lo));
        }
    }
}

/// A rich mid-flight state — several registers set, a few TLB entries
/// written, a long DDIV caught part-way through — is saved (the scalar
/// vector, the register file streamed, the TLB streamed, and the external
/// memory); the core then runs free for a while with `ss_o` traced each
/// cycle; it is restored; and it replays the same cycles. The trace must
/// retrace itself bit for bit, the restored state must match what was
/// saved, and the registers, TLB and memory must end where the free run
/// left them.
///
/// Because the DDIV is still running at the save point and the multiply-
/// divide unit reads its operands out of the register file on every cycle,
/// a register reloaded wrongly throws the quotient off within a cycle or
/// two and the trace diverges; the final register, TLB and memory compares
/// pin the arrays the trace does not reach on its own.
fn round_trip(design: &Design) -> Result<(), String> {
    // At the reset vector (kseg1, so no TLB is needed to fetch it): a long
    // DDIV, then instructions that read the registers and HI/LO and a
    // store, looping forever. The store writes an uncached (kseg1) address
    // held in r1, so the free run mutates external memory too.
    let body: [u32; 8] = [
        0x0022_001E, // DDIV  r1, r2       (dword divide; ~65 cycles)
        0x0000_3812, // MFLO  r7
        0x0000_4010, // MFHI  r8
        0x0043_4821, // ADDU  r9, r2, r3
        0x0125_5021, // ADDU  r10, r9, r5
        0xAC2A_0000, // SW    r10, 0(r1)
        0x1000_FFF9, // BEQ   r0, r0, back to the DDIV
        0x0000_0000, // NOP, in the delay slot
    ];
    let mut image = BTreeMap::new();
    for (i, word) in body.iter().enumerate() {
        image.insert(0x1FC0_0000 + 4 * u32::try_from(i).expect("fits"), *word);
    }
    let mut core = Core::new(design, &image, Bus::Prompt);

    // Seed the register file and a few TLB entries. r1 is a kseg1 address
    // (unmapped, word aligned) so the store needs no TLB; r2 is the
    // divisor. The TLB entries are arbitrary distinct 94-bit words: the
    // free run never reads them, they are here to be round-tripped.
    let gpr_seed: [(u64, u64); 5] = [
        (1, 0xFFFF_FFFF_A000_1000),
        (2, 0x0000_0000_0000_0007),
        (3, 0x1111_1111_2222_2222),
        (5, 0x3333_3333_4444_4444),
        (11, 0x0000_0000_DEAD_BEEF),
    ];
    for (i, v) in gpr_seed {
        core.sim.set_mem(core.regs, i, Logic::from_u64(v, 64));
    }
    for &i in &[3u64, 12, 29] {
        let hi = Logic::from_u64(0x1554_0000 ^ i.wrapping_mul(7), 30);
        let lo = Logic::from_u64(0xDEAD_BEEF_0000_0000 | i.wrapping_mul(0x1111), 64);
        core.sim.set_mem(core.tlb_ram, i, hi.concat(&lo));
    }

    // Clock into the DDIV: no instruction may retire while it runs, so a
    // bad encoding that trapped or completed early shows here.
    for _ in 0..25 {
        if core.clock().is_some() {
            return Err("an instruction retired before the DDIV was caught".into());
        }
    }

    // Save: the scalar vector, the two arrays, and external memory.
    let saved_ss = core.ss();
    let saved_gprs = core.save_gprs();
    let saved_tlb = core.save_tlb();
    let saved_mem = core.mem.clone();

    // Non-vacuous: the save point is not the reset state, and the seed is
    // really in the file.
    let reset_ss = Core::new(design, &image, Bus::Prompt).ss();
    if saved_ss == reset_ss {
        return Err("the save was taken at reset; the round-trip is vacuous".into());
    }
    if saved_gprs[1] != Logic::from_u64(gpr_seed[0].1, 64) {
        return Err("the register seed did not reach the file".into());
    }

    // The free run, `ss_o` traced every cycle; a retirement must happen
    // (the DDIV finishes and the body runs), or nothing was in flight.
    const FREE: usize = 180;
    let mut ground = Vec::with_capacity(FREE);
    let mut retired = 0;
    for _ in 0..FREE {
        if core.clock().is_some() {
            retired += 1;
        }
        ground.push(core.ss());
    }
    if retired == 0 {
        return Err("nothing retired in the free run; the DDIV never finished".into());
    }
    let ground_gprs = core.save_gprs();
    let ground_tlb = core.save_tlb();
    let ground_mem = core.mem.clone();

    // Clobber the arrays and memory, then restore everything, and check
    // the restore reproduced exactly what was saved.
    core.clobber();
    core.mem = saved_mem.clone();
    core.restore(&saved_ss, &saved_gprs, &saved_tlb);
    if core.ss() != saved_ss {
        return Err("the scalar vector did not come back after restore".into());
    }
    if core.save_gprs() != saved_gprs {
        return Err("the register file did not come back after restore".into());
    }
    if core.save_tlb() != saved_tlb {
        return Err("the TLB entries did not come back after restore".into());
    }

    // Replay the same cycles; the trace and the end state must match.
    let mut replay = Vec::with_capacity(FREE);
    for _ in 0..FREE {
        core.clock();
        replay.push(core.ss());
    }
    if replay != ground {
        let at = replay
            .iter()
            .zip(&ground)
            .position(|(a, b)| a != b)
            .unwrap_or(0);
        return Err(format!(
            "the replayed trace diverges from the ground at cycle {at}"
        ));
    }
    if core.save_gprs() != ground_gprs {
        return Err("the registers end elsewhere on the replay".into());
    }
    if core.save_tlb() != ground_tlb {
        return Err("the TLB ends elsewhere on the replay".into());
    }
    if core.mem != ground_mem {
        return Err("memory ends elsewhere on the replay".into());
    }
    Ok(())
}

/// The round-trip on the base integer core. It proves every bit named in
/// `ss_o` is captured and reloaded, that the register file and TLB stream
/// out and back through their addressed ports, and that a restored core
/// resumes an operation that was in flight — here a 64-bit divide whose
/// operands the unit re-reads from the file each cycle.
///
/// What it does not cover: the FPU's registers and FCSR and the caches'
/// memories, which this save-state deliberately leaves out (vr4300.v says
/// so); and anything a flip-flop left out of `ss_o` holds that neither
/// feeds a bit of `ss_o` within the traced window nor is one of the
/// streamed arrays. The scalar inventory was built from the core's reset
/// list to be exhaustive for that reason.
#[test]
fn a_saved_state_restores_and_the_core_retraces_itself() {
    round_trip(core_design()).unwrap_or_else(|why| panic!("{why}"));
}

/// The pipelined cached core's front end — the fetch pointer, the IF/ID
/// register, the refill/stream flags and the 16-entry branch-target buffer —
/// now rides `ss_o` (which grows to SS_W = 2581 in this mode), so a warm
/// pipeline restores *clock-exact*, not merely to identical architectural
/// results. This saves from a point where the front end is warm (mid-loop,
/// in a folded-fetch chain, the predictor having learnt the branch) and
/// proves the replayed `ss_o` trace retraces the free run's bit for bit,
/// every clock.
///
/// Comparing the whole `ss_o` vector each clock is what makes it a clock-exact
/// check and what pins the front end specifically: a front-end flip-flop
/// dropped from the vector, or a BTB entry not reloaded, would leave the
/// restored stream cold where the free run's was warm, so the `state`
/// sequence (and the front-end bits themselves) would diverge within a clock
/// or two — the very bubble a cold predictor takes. The loop is pure-register
/// (no load or store) so no dirty data-cache word differs across the restore,
/// and the instruction-cache lines stay resident in place throughout (they
/// are not clobbered and never evict for this small loop), so the one thing
/// the trace isolates is the front end.
///
/// What it would catch: any front-end flip-flop or BTB entry left out of the
/// vector or packed at the wrong offset (the trace diverges), and the
/// architectural end state moving. What it would NOT catch: a cold
/// *instruction cache* changing the trace — there is no I-cache save-state
/// and this test keeps those lines resident in place rather than restoring
/// them, exactly as the base round-trip leaves the FPU and cache memories
/// out; and anything a board would see restoring to silicon with cold caches
/// (not clock-exact there, and out of scope here).
#[test]
fn the_pipelined_core_restores_clock_exact() {
    // A loop in kseg0 (cached, direct), reached from the reset vector, so
    // the front end is in a folded-fetch chain when the state is taken.
    let boot: [u32; 4] = [
        0x3C08_8000, // LUI  r8, 0x8000
        0x3508_1000, // ORI  r8, r8, 0x1000
        0x0100_0008, // JR   r8
        0x0000_0000, // NOP
    ];
    // A pure-register loop: no load or store, because the data cache is not
    // in the save-state (vr4300.v says so, and that predates this mode), so
    // a dirty cached word would differ across a restore for a reason that
    // has nothing to do with the front end. This isolates the front end: a
    // straight-line chain of EXEC-class instructions and a taken branch, all
    // folded, so the restored cold stream really must refill and catch up.
    let body: [u32; 8] = [
        0x2529_0001, // ADDIU r9, r9, 1
        0x254A_0002, // ADDIU r10, r10, 2
        0x012A_6021, // ADDU  r12, r9, r10
        0x0189_6826, // XOR   r13, r12, r9
        0x01AA_7021, // ADDU  r14, r13, r10
        0x01CC_7825, // OR    r15, r14, r12
        0x1000_FFF9, // BEQ   r0, r0, the loop top
        0x0000_0000, // NOP, the delay slot
    ];
    let mut image = BTreeMap::new();
    for (i, word) in boot.iter().enumerate() {
        image.insert(0x1FC0_0000 + 4 * u32::try_from(i).expect("fits"), *word);
    }
    for (i, word) in body.iter().enumerate() {
        image.insert(0x1000 + 4 * u32::try_from(i).expect("fits"), *word);
    }
    let design = cache_pipe_design();
    let mut core = Core::new(design, &image, Bus::Prompt);
    core.sim.set_mem(core.regs, 9, Logic::from_u64(0, 64));
    core.sim.set_mem(core.regs, 10, Logic::from_u64(0, 64));

    // Run into the warm loop: boot, then a couple of rounds so the line is
    // in and the predictor has learnt the branch.
    for _ in 0..(boot.len() + body.len() * 3) {
        assert!(!core.step().trap, "the warm-up trapped");
    }
    let saved_ss = core.ss();
    let saved_gprs = core.save_gprs();
    let saved_tlb = core.save_tlb();
    let saved_mem = core.mem.clone();
    let reset_ss = Core::new(design, &image, Bus::Prompt).ss();
    assert_ne!(saved_ss, reset_ss, "the save was vacuously at reset");

    // The ground run from the save point: the whole `ss_o` vector every
    // clock (the front end rides it now), and the end state.
    const RUN: usize = 120;
    let mut ground = Vec::with_capacity(RUN);
    for _ in 0..RUN {
        core.clock();
        ground.push(core.ss());
    }
    let ground_gprs = core.save_gprs();
    let ground_mem = core.mem.clone();

    // Restore into a clobbered core. The front end now reloads from the
    // vector, so a warm pipeline comes back warm — clock-exact.
    core.clobber();
    core.mem = saved_mem.clone();
    core.restore(&saved_ss, &saved_gprs, &saved_tlb);
    assert_eq!(core.ss(), saved_ss, "the scalar vector did not come back");
    assert_eq!(
        core.save_gprs(),
        saved_gprs,
        "the registers did not come back"
    );
    assert_eq!(core.save_tlb(), saved_tlb, "the TLB did not come back");

    // Replay: the per-clock `ss_o` trace must retrace the free run's bit for
    // bit — a cold or misplaced front-end bit would diverge within a clock
    // or two of the restored `pc`.
    let mut replay = Vec::with_capacity(RUN);
    for _ in 0..RUN {
        core.clock();
        replay.push(core.ss());
    }
    if replay != ground {
        let at = replay
            .iter()
            .zip(&ground)
            .position(|(a, b)| a != b)
            .unwrap_or(0);
        panic!("the restored pipeline diverged from the free run at clock {at}");
    }
    assert_eq!(core.save_gprs(), ground_gprs, "the registers end elsewhere");
    assert_eq!(core.mem, ground_mem, "memory ends elsewhere");

    // Before EXEC read ir directly, a valid forwarded slot kept the
    // instruction in id_word alone. Simulate such a save by corrupting
    // the unused old ir. Its location follows state, tlb_for, pc, npc,
    // bd and bpc in the 1241-bit main block. A restore must rebuild ir
    // from the slot, or it will execute a different instruction.
    const IR: u32 = 1241 - 3 - 2 - 64 - 64 - 1 - 64 - 32;
    assert_eq!(saved_ss.slice(1240, 1238).to_u64(), Some(7));
    assert_eq!(saved_ss.slice(1514, 1514).to_u64(), Some(1));
    let mut older = saved_ss.clone();
    older.set_bit(IR, !saved_ss.bit(IR));
    assert_ne!(older, saved_ss);
    core.restore(&older, &saved_gprs, &saved_tlb);
    assert_eq!(core.ss(), saved_ss, "legacy forwarded slot lost its word");
}

/// A round-trip that cannot fail would prove nothing, so each restore path
/// is broken once and the round-trip has to notice. Every mutation leaves
/// the *capture* intact and corrupts only the reload, so a working capture
/// is held to a broken restore — exactly what the round-trip compares.
#[test]
fn a_broken_save_state_restore_does_not_pass() {
    // (what is broken, the text to find, what replaces it)
    let faults = [
        (
            "the main scalar block is not reloaded",
            "} <= ss_i[SS_MAIN +: SS_MAIN_W];",
            "} <= {SS_MAIN_W{1'b0}};",
        ),
        (
            "the register file is not reloaded",
            "wire        gpr_ld = (SS_ENABLE != 0) & gpr_save_we;",
            "wire        gpr_ld = 1'b0;",
        ),
        (
            "the multiply-divide unit is not reloaded",
            "{mode, count, hi_r, lo_r, divisor, mcand_r} <= ss_i;",
            "{mode, count, hi_r, lo_r, divisor, mcand_r} <= 265'd0;",
        ),
        (
            "the TLB entries are not reloaded",
            "wire save_ld = (SS_ENABLE != 0) & save_we;",
            "wire save_ld = 1'b0;",
        ),
        (
            "the registered TLB lookup is not reloaded",
            "{hit_q, first_q} <= ss_i;",
            "{hit_q, first_q} <= ~ss_i;",
        ),
    ];
    for (what, find, replace) in faults {
        let mut sources = sources();
        let mut found = 0;
        for (_, text) in &mut sources {
            found += text.matches(find).count();
            *text = text.replace(find, replace);
        }
        assert_eq!(
            found, 1,
            "the text for `{what}` is in the RTL {found} times"
        );
        let design = design_from(&sources, true, false);
        let result = round_trip(&design);
        assert!(
            result.is_err(),
            "the round-trip passed with a core in which {what}"
        );
        println!("caught: {what}\n  {}", result.err().unwrap_or_default());
    }
}

// ---------------------------------------------------------------------------
// The model against the part
// ---------------------------------------------------------------------------

/// The Python interpreter, or `None` (with the reason printed) when there
/// is none or the model is not in this copy of the crate.
fn python() -> Option<&'static str> {
    if !root().join("tools/vr4300_model.py").exists() {
        println!("skipping: tools/vr4300_model.py is not in this copy of the crate");
        return None;
    }
    match Command::new("python3").arg("--version").output() {
        Ok(o) if o.status.success() => Some("python3"),
        _ => {
            println!("skipping: python3 is not installed");
            None
        }
    }
}

fn model(py: &str, args: &[&str]) -> (bool, String) {
    let out = Command::new(py)
        .arg(root().join("tools/vr4300_model.py"))
        .args(args)
        .output()
        .expect("python3 runs");
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    (out.status.success(), text)
}

/// A corpus that the model no longer writes would let a model fix leave
/// stale vectors behind, and the RTL be held to the old ones.
#[test]
fn the_committed_corpus_is_what_the_model_writes() {
    let Some(py) = python() else { return };
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let fresh = dir.join("vr4300_corpus.txt");
    let (ok, text) = model(py, &["gen", "--out", fresh.to_str().expect("a path")]);
    assert!(ok, "the model does not generate:\n{text}");
    let committed = fs::read_to_string(root().join("testdata/ip/vr4300_corpus.txt"))
        .expect("the corpus")
        .replace("\r\n", "\n");
    let written = fs::read_to_string(&fresh).expect("what the model wrote");
    assert!(
        committed == written,
        "testdata/ip/vr4300_corpus.txt is not what tools/vr4300_model.py gen writes; \
         run it and commit the result"
    );
}

/// The model's own check against 762 values n64-systemtest's source says
/// real consoles return: divides by zero, the shifts on operands that are
/// not words, LWL to LDR at every offset, the CP0 write masks, Random
/// against Wired, exception vectors, Cause, Context and EntryHi, 34
/// addresses of the 64-bit map, 39 of the segments of the three modes,
/// the 64-bit instructions reserved outside kernel mode, the TLB's page
/// masks and what TLBR reads back, JAL in a delay slot, LL and SC, and
/// CP2's latch.
#[test]
fn the_model_returns_what_consoles_returned() {
    let Some(py) = python() else { return };
    let (ok, text) = model(py, &["selftest"]);
    assert!(ok, "the model disagrees with hardware:\n{text}");
    assert!(
        text.contains("762 checks") && text.contains("0 failed"),
        "{text}"
    );
}

/// n64-systemtest's 371 arithmetic tests, read out of its source — each
/// is a few instructions and the values hardware leaves — and run
/// through the model. The checkout is somebody else's work under its own
/// licence and is not committed: `RETICLE_N64_SYSTEMTEST` names one.
#[test]
fn the_model_runs_n64_systemtests_arithmetic() {
    let Some(py) = python() else { return };
    let Ok(checkout) = std::env::var("RETICLE_N64_SYSTEMTEST") else {
        println!(
            "skipping: RETICLE_N64_SYSTEMTEST does not name a checkout of \
             https://github.com/lemmy-64/n64-systemtest"
        );
        return;
    };
    let (ok, text) = model(py, &["systemtest", &checkout]);
    assert!(ok, "the model disagrees with n64-systemtest:\n{text}");
    println!("{}", text.trim());
}

/// Random programs that keep to what MIPS III defines — 32-bit operations
/// on sign-extended words, no division by zero, nothing of CP0 beyond
/// what the exception handler reads — on the model and on QEMU's R4000,
/// which is run and never read. It holds the model's arithmetic,
/// branches, delay slots, loads and stores, traps and address errors to
/// an implementation nobody here wrote, and says nothing about anything
/// the VR4300 does differently from an R4000. It waits on another
/// program's start-up, so it runs only when `RETICLE_QEMU_MIPS64` names
/// the binary.
#[test]
fn the_model_agrees_with_qemus_r4000() {
    let Some(py) = python() else { return };
    let Ok(qemu) = std::env::var("RETICLE_QEMU_MIPS64") else {
        println!("skipping: RETICLE_QEMU_MIPS64 does not name a qemu-system-mips64");
        return;
    };
    let (ok, text) = model(py, &["qemu", "--cases", "24", "--qemu", &qemu]);
    assert!(ok, "the model and QEMU's R4000 disagree:\n{text}");
    println!("{}", text.trim());
}

/// The generator writes corpora of any size; the committed one is kept
/// small. `RETICLE_VR4300_VECTORS` names a larger one to run as well.
#[test]
fn an_extended_corpus_runs_too() {
    let Ok(path) = std::env::var("RETICLE_VR4300_VECTORS") else {
        println!(
            "skipping: RETICLE_VR4300_VECTORS does not name a corpus \
             (`tools/vr4300_model.py gen --random N --out FILE` writes one)"
        );
        return;
    };
    let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let cases = parse_corpus(&text);
    let (steps, clocks) = run_all(&cases, Bus::Prompt);
    println!("{} cases, {steps} steps, {clocks} clocks", cases.len());
}

/// How fast the core simulates. Printed, never asserted: the number is
/// the machine's as much as the simulator's.
#[test]
#[ignore = "a measurement, not a check"]
fn simulated_clocks_per_second() {
    let cases = corpus();
    let start = std::time::Instant::now();
    let (steps, clocks) = run_all(cases, Bus::Prompt);
    let took = start.elapsed().as_secs_f64();
    println!(
        "{clocks} clocks and {steps} instructions in {took:.2} s: {:.0} clocks/s, \
         {:.0} instructions/s (compiled mode, this harness's bus model and {} \
         elaborations of the simulator included)",
        clocks as f64 / took,
        steps as f64 / took,
        cases.len()
    );

    // The engine alone: the same design clocked with nothing answering
    // its bus. A compiled cycle is the same straight-line program
    // whatever the design is doing, so this is the ceiling a testbench
    // written against `CompiledSim` could reach.
    let mut core = Core::new(core_design(), &BTreeMap::new(), Bus::Prompt);
    let stats = core.sim.stats();
    let n = 200_000;
    let start = std::time::Instant::now();
    core.sim.run_cycles(n);
    let took = start.elapsed().as_secs_f64();
    println!(
        "{n} clocks of the engine alone in {took:.2} s: {:.0} clocks/s ({stats})",
        n as f64 / took
    );
}

/// A faulting arithmetic instruction must suppress its register write,
/// even as a branch delay slot. Saving the intermediate cycle and running
/// that cycle again must preserve the pending fault and the branch PC.
#[test]
fn checked_operations_retire_once_and_keep_the_delay_slot() {
    for (slot, code) in [(0x218b_0001, 12), (0x052c_002a, 13)] {
        let boot = [0x3c08_8000, 0x3508_1000, 0x0100_0008, 0];
        let body = [
            0x2409_0029, // ADDIU r9,r0,41
            0x2129_0001, // ADDI r9,r9,1
            0x052e_002a, // TNEI r9,42
            0x252b_0001, // ADDIU r11,r9,1
            0x3c0c_7fff, // LUI r12,0x7fff
            0x358c_ffff, // ORI r12,r12,0xffff
            0x1000_0001, // BEQ r0,r0,+1
            slot,        // ADDI r11,r12,1 or TEQI r9,42
        ];
        let mut image = BTreeMap::new();
        for (base, words) in [(0x1fc0_0000, &boot[..]), (0x1000, &body[..])] {
            for (index, &word) in words.iter().enumerate() {
                image.insert(base + 4 * u32::try_from(index).unwrap(), word);
            }
        }
        let mut core = Core::new(cache_pipe_design(), &image, Bus::Prompt);
        for _ in boot {
            assert!(!core.step().trap);
        }
        for index in 0..7 {
            let ev = core.step();
            assert!(!ev.trap);
            assert_eq!(ev.pc, 0xffff_ffff_8000_1000 + 4 * index);
            match index {
                1 => assert_eq!((ev.reg, ev.value), (9, 42)),
                3 => assert_eq!((ev.reg, ev.value), (11, 43)),
                _ => {}
            }
        }
        assert!(core.clock().is_none());
        let pending = core.ss();
        let gprs = core.save_gprs();
        let tlb = core.save_tlb();
        for replay in [false, true] {
            if replay {
                core.restore(&pending, &gprs, &tlb);
            }
            let ev = core.clock().expect("fault on the second cycle");
            assert!(ev.trap);
            assert_eq!(ev.pc, 0xffff_ffff_8000_101c);
            assert_eq!(core.save_gprs(), gprs);
            for (name, value) in [
                ("epc", 0xffff_ffff_8000_1018),
                ("cause_bd", 1),
                ("cause_code", code),
            ] {
                let net = core
                    .sim
                    .net(&format!("{}.{name}", core.sim.top_name()))
                    .unwrap();
                assert_eq!(core.get(net), value, "{name}");
            }
        }
    }
}

/// Probe an empty set, then a single match at index 31, then every
/// successively lower index with all higher entries still matching.
#[test]
fn tlb_probe_returns_the_lowest_matching_index() {
    let mut code = vec![
        0x2408_2000, // ADDIU r8,r0,0x2000
        0x4088_5000, // MTC0 r8,EntryHi
        0x4200_0008, // TLBP
        0x4009_0000, // MFC0 r9,Index
    ];
    for index in (0..32).rev() {
        code.extend([
            0x2408_0000 | index, // ADDIU r8,r0,index
            0x4088_0000,         // MTC0 r8,Index
            0x4200_0002,         // TLBWI
            0x4200_0008,         // TLBP
            0x4009_0000,         // MFC0 r9,Index
        ]);
    }
    let image = (0x1fc0_0000..).step_by(4).zip(code).collect();
    let mut core = Core::new(cache_pipe_design(), &image, Bus::Prompt);
    for _ in 0..4 {
        assert!(!core.step().trap);
    }
    assert_ne!(core.reg(9) & (1 << 31), 0);
    for index in (0..32).rev() {
        for _ in 0..5 {
            assert!(!core.step().trap);
        }
        assert_eq!(core.reg(9), index);
    }
}
