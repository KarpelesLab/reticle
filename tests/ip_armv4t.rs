//! `ip/cpu/armv4t`, the ARMv4T-compatible core, in simulation.
//!
//! The core is held to three references that do not share an author:
//!
//! * **its own model**, `tools/armv4t_model.py`, written from the
//!   architecture manual. `tools/armv4t_gen.py` writes instruction
//!   streams with what the model says each instruction does, and the
//!   core's retirement trace has to say the same, instruction for
//!   instruction: the address, the word, the state, the exception, the
//!   CPSR and SPSR, every register written and every data access. A
//!   small corpus is committed (`testdata/ip/armv4t/`); a long run that
//!   makes fresh streams is `#[ignore]`d and needs `python3`.
//! * **the SingleStepTests ARM7TDMI vectors**, which nobody here wrote.
//!   They are black-box data — a state, an opcode, the state afterwards —
//!   fetched and never committed. Only the architectural result is
//!   compared; the vectors' cycle numbers are not read, because the core
//!   makes no cycle claim.
//! * **a C compiler**. `testdata/ip/armv4t/sw/` is a program built with
//!   `arm-none-eabi-gcc -march=armv4t`, once as ARM code and once as
//!   Thumb, and its answers are checked against the same arithmetic done
//!   here in Rust.
//!
//! | Test | What it proves |
//! |------|----------------|
//! | `the_corpus_is_what_the_generator_writes` | the committed streams are byte for byte what the model and the generator produce today, so a model fix cannot leave a stale stream behind |
//! | `the_core_retires_what_the_model_retires` | every record of every committed stream, with no wait states |
//! | `wait_states_and_the_trace_parameter_change_nothing` | the same streams against memories that stall at random, and the architectural state of a core built without the trace port |
//! | `the_harness_catches_*` | three deliberate faults put into the RTL text — the carry out of `LSR #32`, the base register loaded by a block transfer, the return address of a Thumb-state interrupt — each make the corpus fail |
//! | `the_core_agrees_with_the_single_step_vectors` | a sample of every class of the vectors; `..._all_of_them` (`#[ignore]`d) is the whole set |
//! | `compiled_c_runs_in_both_states` | the C program, as ARM and as Thumb code |
//! | `a_long_random_run_matches_the_model` | (`#[ignore]`d) fresh streams, a few hundred thousand instructions |
//!
//! What each would and would not catch is in
//! `ip/cpu/armv4t/README.md`; the short form is that the model and the
//! core share a reader, so a misreading of the manual passes the first
//! layer and has to be caught by the other two, and that the vectors
//! come from an emulator rather than from silicon.

#![cfg(all(feature = "verilog", feature = "sim"))]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use reticle::diag::Diagnostics;
use reticle::ir::Design;
use reticle::logic::Logic;
use reticle::sim::{MemHandle, NetHandle, SimOptions, Simulator};
use reticle::source::SourceMap;
use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};

// ---------------------------------------------------------------------------
// Elaboration
// ---------------------------------------------------------------------------

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

const RTL: &str = "ip/cpu/armv4t/rtl/armv4t.v";

/// The core's source text.
fn rtl_text() -> String {
    let path = root().join(RTL);
    fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        .replace("\r\n", "\n")
}

/// Elaborates `text` as the core, with the trace port or without it.
fn elaborate_text(text: &str, trace: bool) -> Design {
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let id = map.add(RTL.to_string(), text).expect("the source fits");
    let file = parse_source(
        &mut map,
        id,
        Dialect::Verilog2005,
        &mut NoIncludes,
        &mut diags,
    );
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    let options = ElabOptions::new(Dialect::Verilog2005)
        .with_top("armv4t")
        .with_param("TRACE", if trace { "1" } else { "0" });
    let design = elaborate(&[&file], &options, &mut diags);
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    design.expect("a design")
}

/// The core with its trace port.
fn traced() -> &'static Design {
    static DESIGN: OnceLock<Design> = OnceLock::new();
    DESIGN.get_or_init(|| elaborate_text(&rtl_text(), true))
}

// ---------------------------------------------------------------------------
// The core, a clock at a time
// ---------------------------------------------------------------------------

/// What is on the other side of the core's two ports.
trait Bus {
    /// An instruction fetch at a word-aligned address: the word, and
    /// whether the fetch is aborted.
    fn fetch(&mut self, addr: u32) -> (u32, bool);
    /// A data read: the word, and whether the access is aborted.
    fn read(&mut self, addr: u32) -> (u32, bool);
    /// A data write through the byte lanes of `be`: whether it is
    /// aborted, in which case it must not have been performed.
    fn write(&mut self, addr: u32, be: u8, data: u32) -> bool;
}

/// One data access, as the trace port reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Access {
    Read(u32),
    Write(u32, u8, u32),
}

/// One retired instruction or exception entry.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct Event {
    pc: u32,
    insn: u32,
    thumb: bool,
    /// 0 none, then und, swi, pabt, dabt, irq, fiq.
    exc: u8,
    cpsr: u32,
    spsr: u32,
    /// Physical register to the last value written to it.
    regs: BTreeMap<u8, u32>,
    mem: Vec<Access>,
}

const EXC_NAMES: [&str; 7] = ["-", "und", "swi", "pabt", "dabt", "irq", "fiq"];

impl Event {
    /// The event in the notation of a trace file.
    fn line(&self) -> String {
        let mut out = format!(
            "{:08x} {:08x} {} {} {:08x} {:08x}",
            self.pc,
            self.insn,
            u8::from(self.thumb),
            EXC_NAMES[usize::from(self.exc)],
            self.cpsr,
            self.spsr
        );
        for (r, v) in &self.regs {
            out.push_str(&format!(" r{r}={v:08x}"));
        }
        for m in &self.mem {
            match m {
                Access::Read(a) => out.push_str(&format!(" mr:{a:08x}")),
                Access::Write(a, be, d) => out.push_str(&format!(" mw:{a:08x}:{be:x}:{d:08x}")),
            }
        }
        out
    }
}

/// xorshift64*, for wait states that are the same on every run.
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
}

fn narrow(value: u64) -> u32 {
    u32::try_from(value & 0xFFFF_FFFF).expect("thirty-two bits")
}

const HALF: u64 = 5;

struct Core<'d> {
    sim: Simulator<'d>,
    clk: NetHandle,
    rst_n: NetHandle,
    imem_addr: NetHandle,
    imem_req: NetHandle,
    imem_ready: NetHandle,
    imem_rdata: NetHandle,
    imem_abort: NetHandle,
    dmem_addr: NetHandle,
    dmem_req: NetHandle,
    dmem_we: NetHandle,
    dmem_be: NetHandle,
    dmem_wdata: NetHandle,
    dmem_ready: NetHandle,
    dmem_rdata: NetHandle,
    dmem_abort: NetHandle,
    irq: NetHandle,
    fiq: NetHandle,
    trace: Option<Trace>,
    regs: MemHandle,
    /// Wait states: zero for none, otherwise a memory answers a request
    /// in any one cycle with probability one in `stall + 1`.
    stall: u64,
    rng: Rng,
    /// What the instruction in progress has done so far.
    open: Event,
    /// Clocks since reset.
    clocks: u64,
}

/// The trace port's nets.
struct Trace {
    valid: NetHandle,
    pc: NetHandle,
    insn: NetHandle,
    thumb: NetHandle,
    exc: NetHandle,
    cpsr: NetHandle,
    spsr: NetHandle,
    reg_we: NetHandle,
    reg_addr: NetHandle,
    reg_data: NetHandle,
    mem_valid: NetHandle,
    mem_we: NetHandle,
    mem_addr: NetHandle,
    mem_be: NetHandle,
    mem_data: NetHandle,
}

impl<'d> Core<'d> {
    /// A core out of reset, its register file cleared.
    fn new(design: &'d Design, stall: u64) -> Core<'d> {
        Core::build(design, stall, true)
    }

    /// A core that may have been built without its trace port.
    fn build(design: &'d Design, stall: u64, traced: bool) -> Core<'d> {
        let sim = Simulator::new(design, SimOptions::default())
            .unwrap_or_else(|d| panic!("cannot simulate: {} problem(s)", d.len()));
        let top = sim.top_name().to_string();
        let net = |name: &str| {
            sim.net(&format!("{top}.{name}"))
                .unwrap_or_else(|| panic!("no net {top}.{name}"))
        };
        let trace = traced.then(|| Trace {
            valid: net("trace_valid"),
            pc: net("trace_pc"),
            insn: net("trace_insn"),
            thumb: net("trace_thumb"),
            exc: net("trace_exc"),
            cpsr: net("trace_cpsr"),
            spsr: net("trace_spsr"),
            reg_we: net("trace_reg_we"),
            reg_addr: net("trace_reg_addr"),
            reg_data: net("trace_reg_data"),
            mem_valid: net("trace_mem_valid"),
            mem_we: net("trace_mem_we"),
            mem_addr: net("trace_mem_addr"),
            mem_be: net("trace_mem_be"),
            mem_data: net("trace_mem_data"),
        });
        let regs = sim
            .memory(&format!("{top}.regs"))
            .unwrap_or_else(|| panic!("no memory {top}.regs"));
        let mut core = Core {
            clk: net("clk"),
            rst_n: net("rst_n"),
            imem_addr: net("imem_addr"),
            imem_req: net("imem_req"),
            imem_ready: net("imem_ready"),
            imem_rdata: net("imem_rdata"),
            imem_abort: net("imem_abort"),
            dmem_addr: net("dmem_addr"),
            dmem_req: net("dmem_req"),
            dmem_we: net("dmem_we"),
            dmem_be: net("dmem_be"),
            dmem_wdata: net("dmem_wdata"),
            dmem_ready: net("dmem_ready"),
            dmem_rdata: net("dmem_rdata"),
            dmem_abort: net("dmem_abort"),
            irq: net("irq"),
            fiq: net("fiq"),
            trace,
            regs,
            sim,
            stall,
            rng: Rng(0x9E37_79B9_7F4A_7C15 ^ stall),
            open: Event::default(),
            clocks: 0,
        };
        core.reset();
        core
    }

    fn net(&self, name: &str) -> NetHandle {
        let path = format!("{}.{name}", self.sim.top_name());
        self.sim
            .net(&path)
            .unwrap_or_else(|| panic!("no net {path}"))
    }

    fn set(&mut self, h: NetHandle, width: u32, value: u64) {
        self.sim.set(h, Logic::from_u64(value, width));
    }

    fn get(&self, h: NetHandle) -> u64 {
        let value = self.sim.get(h);
        value
            .to_u64()
            .unwrap_or_else(|| panic!("{} holds x: {value}", self.sim.net_name(h)))
    }

    fn reset(&mut self) {
        for (net, width) in [
            (self.clk, 1),
            (self.rst_n, 1),
            (self.imem_ready, 1),
            (self.imem_abort, 1),
            (self.dmem_ready, 1),
            (self.dmem_abort, 1),
            (self.irq, 1),
            (self.fiq, 1),
            (self.imem_rdata, 32),
            (self.dmem_rdata, 32),
        ] {
            self.set(net, width, 0);
        }
        self.sim.run_for(HALF);
        self.set(self.rst_n, 1, 1);
        self.sim.run_for(HALF);
        // The register file is not reset, as the architecture does not
        // ask it to be; the testbench clears it, as a boot loader would.
        for index in 0..32 {
            self.sim.set_mem(self.regs, index, Logic::from_u64(0, 32));
        }
        self.open = Event::default();
        self.clocks = 0;
    }

    /// A physical register's value.
    fn reg(&self, index: u8) -> u32 {
        self.sim
            .get_mem(self.regs, u64::from(index))
            .and_then(|v| v.to_u64())
            .map_or_else(|| panic!("register {index} holds x"), narrow)
    }

    fn set_reg(&mut self, index: u8, value: u32) {
        self.sim.set_mem(
            self.regs,
            u64::from(index),
            Logic::from_u64(u64::from(value), 32),
        );
    }

    fn set_lines(&mut self, irq: bool, fiq: bool) {
        self.set(self.irq, 1, u64::from(irq));
        self.set(self.fiq, 1, u64::from(fiq));
    }

    /// Whether a memory answers this cycle.
    fn answers(&mut self) -> bool {
        self.stall == 0 || self.rng.next().is_multiple_of(self.stall + 1)
    }

    /// Answers both ports and takes one clock edge. With the trace port,
    /// the event that edge retired, if it retired one.
    fn step(&mut self, bus: &mut dyn Bus) -> Option<Event> {
        // Let the inputs the caller changed reach the request lines.
        self.sim.run_for(1);
        let mut i_ready = false;
        if self.get(self.imem_req) != 0 && self.answers() {
            let (word, abort) = bus.fetch(narrow(self.get(self.imem_addr)));
            self.set(self.imem_rdata, 32, u64::from(word));
            self.set(self.imem_abort, 1, u64::from(abort));
            i_ready = true;
        }
        self.set(self.imem_ready, 1, u64::from(i_ready));
        let mut d_ready = false;
        if self.get(self.dmem_req) != 0 && self.answers() {
            let addr = narrow(self.get(self.dmem_addr));
            let abort = if self.get(self.dmem_we) != 0 {
                let be = u8::try_from(self.get(self.dmem_be)).expect("four bits");
                bus.write(addr, be, narrow(self.get(self.dmem_wdata)))
            } else {
                let (word, abort) = bus.read(addr);
                self.set(self.dmem_rdata, 32, u64::from(word));
                abort
            };
            self.set(self.dmem_abort, 1, u64::from(abort));
            d_ready = true;
        }
        self.set(self.dmem_ready, 1, u64::from(d_ready));

        self.sim.run_for(HALF - 1);
        self.set(self.clk, 1, 1);
        self.sim.run_for(HALF);
        self.set(self.clk, 1, 0);
        self.clocks += 1;

        let t = self.trace.as_ref()?;
        if self.get(t.reg_we) != 0 {
            let index = u8::try_from(self.get(t.reg_addr)).expect("five bits");
            let value = narrow(self.get(t.reg_data));
            self.open.regs.insert(index, value);
        }
        if self.get(t.mem_valid) != 0 {
            let addr = narrow(self.get(t.mem_addr));
            let access = if self.get(t.mem_we) != 0 {
                let be = u8::try_from(self.get(t.mem_be)).expect("four bits");
                // Only the lanes written are data.
                let mut mask = 0u32;
                for lane in 0..4 {
                    if be >> lane & 1 == 1 {
                        mask |= 0xFF << (8 * lane);
                    }
                }
                Access::Write(addr, be, narrow(self.get(t.mem_data)) & mask)
            } else {
                Access::Read(addr)
            };
            self.open.mem.push(access);
        }
        if self.get(t.valid) == 0 {
            return None;
        }
        let mut event = std::mem::take(&mut self.open);
        event.pc = narrow(self.get(t.pc));
        event.insn = narrow(self.get(t.insn));
        event.thumb = self.get(t.thumb) != 0;
        event.exc = u8::try_from(self.get(t.exc)).expect("three bits");
        event.cpsr = narrow(self.get(t.cpsr));
        event.spsr = narrow(self.get(t.spsr));
        Some(event)
    }

    /// Runs to the next retired event.
    fn next(&mut self, bus: &mut dyn Bus) -> Event {
        for _ in 0..(400 * (self.stall + 1)) {
            if let Some(event) = self.step(bus) {
                return event;
            }
        }
        panic!("nothing retired: the core is stuck");
    }
}

// ---------------------------------------------------------------------------
// The machine the generator's streams run on
// ---------------------------------------------------------------------------

/// 64 KiB at every address, with the vectors and their handlers read
/// only, and the aborts a stream asks for.
struct StreamBus {
    mem: Vec<u32>,
    fetches: u64,
    datas: u64,
    abort_fetch: BTreeSet<u64>,
    abort_data: BTreeSet<u64>,
}

const STREAM_WORDS: usize = 0x4000;
const STREAM_ROM: u32 = 0x40;

impl StreamBus {
    fn index(addr: u32) -> usize {
        (addr as usize >> 2) & (STREAM_WORDS - 1)
    }
}

impl Bus for StreamBus {
    fn fetch(&mut self, addr: u32) -> (u32, bool) {
        self.fetches += 1;
        (
            self.mem[StreamBus::index(addr)],
            self.abort_fetch.contains(&self.fetches),
        )
    }

    fn read(&mut self, addr: u32) -> (u32, bool) {
        self.datas += 1;
        (
            self.mem[StreamBus::index(addr)],
            self.abort_data.contains(&self.datas),
        )
    }

    fn write(&mut self, addr: u32, be: u8, data: u32) -> bool {
        self.datas += 1;
        if self.abort_data.contains(&self.datas) {
            return true;
        }
        if addr & 0xFFFF >= STREAM_ROM {
            let word = &mut self.mem[StreamBus::index(addr)];
            for lane in 0..4 {
                if be >> lane & 1 == 1 {
                    let mask = 0xFFu32 << (8 * lane);
                    *word = (*word & !mask) | (data & mask);
                }
            }
        }
        false
    }
}

/// One line of a stream that is not memory.
enum Item {
    Irq(bool),
    Fiq(bool),
    Record(String),
}

struct Stream {
    name: String,
    bus: StreamBus,
    items: Vec<Item>,
}

fn hex(text: &str) -> u32 {
    u32::from_str_radix(text, 16).unwrap_or_else(|e| panic!("`{text}`: {e}"))
}

/// Reads a stream: its memory, its records, and — worked out from the
/// records — which fetch and which data access each abort falls on.
///
/// The core fetches every instruction exactly once, in order, and makes
/// its data accesses in order, so "the fetch of the next record" is a
/// count of fetches and "its Nth data access" a count of accesses, and
/// neither depends on which cycle anything happens in.
fn parse_stream(name: &str, text: &str) -> Stream {
    let mut bus = StreamBus {
        mem: vec![0; STREAM_WORDS],
        fetches: 0,
        datas: 0,
        abort_fetch: BTreeSet::new(),
        abort_data: BTreeSet::new(),
    };
    let mut items = Vec::new();
    let mut fetches = 0u64;
    let mut datas = 0u64;
    let mut abort_fetch = false;
    for line in text.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        match fields.as_slice() {
            [] => {}
            [first, ..] if first.starts_with('#') => {}
            ["m", addr, word] => bus.mem[StreamBus::index(hex(addr))] = hex(word),
            ["i", level] => items.push(Item::Irq(*level == "1")),
            ["f", level] => items.push(Item::Fiq(*level == "1")),
            ["a", nth] => {
                let nth: u64 = nth.parse().expect("a count");
                bus.abort_data.insert(datas + nth);
                datas += 1;
            }
            ["p"] => abort_fetch = true,
            record => {
                assert!(record.len() >= 6, "{name}: not a record: {line}");
                // Interrupt entries fetch nothing.
                if record[3] != "irq" && record[3] != "fiq" {
                    fetches += 1;
                    if abort_fetch {
                        bus.abort_fetch.insert(fetches);
                        abort_fetch = false;
                    }
                }
                datas += record[6..].iter().filter(|f| f.starts_with('m')).count() as u64;
                items.push(Item::Record(line.to_string()));
            }
        }
    }
    Stream {
        name: name.to_string(),
        bus,
        items,
    }
}

/// Runs a stream on a core and compares every record. `Err` is the first
/// difference, said the way a person would want to read it.
fn run_stream(design: &Design, mut stream: Stream, stall: u64) -> Result<(u64, u64), String> {
    let mut core = Core::new(design, stall);
    let (mut irq, mut fiq) = (false, false);
    let mut records = 0u64;
    let mut before = String::from("(the first record)");
    for item in &stream.items {
        match item {
            Item::Irq(level) => irq = *level,
            Item::Fiq(level) => fiq = *level,
            Item::Record(want) => {
                // The lines change in the cycle the previous record is
                // seen to retire, which is now.
                core.set_lines(irq, fiq);
                let got = core.next(&mut stream.bus).line();
                if got != *want {
                    return Err(format!(
                        "{}, record {} (stall {stall}):\n  after  {before}\n  model  {want}\n  core   {got}",
                        stream.name,
                        records + 1
                    ));
                }
                records += 1;
                before.clone_from(want);
            }
        }
    }
    Ok((records, core.clocks))
}

const CORPUS: [&str; 5] = ["directed", "arm", "thumb", "mixed", "faults"];

fn corpus_text(name: &str) -> String {
    let path = root().join(format!("testdata/ip/armv4t/{name}.trace"));
    fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        .replace("\r\n", "\n")
}

/// `python3`, or `None` with the reason printed.
fn python() -> Option<&'static str> {
    if !root().join("tools/armv4t_model.py").exists() {
        println!("skipped: tools/armv4t_model.py is not in this copy of the crate");
        return None;
    }
    match Command::new("python3").arg("--version").output() {
        Ok(o) if o.status.success() => Some("python3"),
        _ => {
            println!("skipped: python3 is not installed");
            None
        }
    }
}

/// A directory of this test's own under the build's temporary directory.
fn scratch(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("armv4t_{name}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display()));
    dir
}

#[test]
fn the_corpus_is_what_the_generator_writes() {
    let Some(py) = python() else { return };
    let dir = scratch("corpus");
    let out = Command::new(py)
        .arg(root().join("tools/armv4t_gen.py"))
        .arg("corpus")
        .arg(&dir)
        .output()
        .expect("python3 runs");
    assert!(
        out.status.success(),
        "the generator failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    for name in CORPUS {
        let fresh = fs::read_to_string(dir.join(format!("{name}.trace"))).expect("written");
        assert!(
            fresh == corpus_text(name),
            "testdata/ip/armv4t/{name}.trace is not what `tools/armv4t_gen.py corpus` writes; \
             regenerate it with `python3 tools/armv4t_gen.py corpus testdata/ip/armv4t`"
        );
    }
    let model = Command::new(py)
        .arg(root().join("tools/armv4t_model.py"))
        .arg("selftest")
        .output()
        .expect("python3 runs");
    assert!(
        model.status.success(),
        "the model's own selftest failed:\n{}",
        String::from_utf8_lossy(&model.stderr)
    );
}

#[test]
fn the_core_retires_what_the_model_retires() {
    let mut records = 0;
    let mut clocks = 0;
    for name in CORPUS {
        let stream = parse_stream(name, &corpus_text(name));
        match run_stream(traced(), stream, 0) {
            Ok((r, c)) => {
                assert!(r >= 500, "{name} has only {r} records");
                records += r;
                clocks += c;
            }
            Err(what) => panic!("{what}"),
        }
    }
    println!(
        "{records} records in {clocks} clocks, memories always ready: {} per clock",
        ratio(records, clocks)
    );
}

#[test]
fn wait_states_and_the_trace_parameter_change_nothing() {
    // The same streams, against memories that make the core wait: one
    // answer in two cycles on average, then one in four.
    for stall in [1, 3] {
        for name in ["directed", "faults"] {
            let stream = parse_stream(name, &corpus_text(name));
            if let Err(what) = run_stream(traced(), stream, stall) {
                panic!("{what}");
            }
        }
    }

    // And a core built without the trace port ends a stream holding
    // what the traced one holds. It has no retirement pulse to count,
    // so it is run for longer than the stream needs and compared once
    // the traced core has also run on past the stream's last record:
    // both end stuck re-taking the same exception or running the same
    // loop, or the comparison would not be meaningful — so this stream
    // is one that ends by spinning.
    let plain = elaborate_text(&rtl_text(), false);
    let mut finals = Vec::new();
    for (design, has_trace) in [(traced(), true), (&plain, false)] {
        let mut bus = spin_program();
        let mut core = Core::build(design, 0, has_trace);
        for _ in 0..400 {
            core.step(&mut bus);
        }
        let regs: Vec<u32> = (0..32u8)
            .filter(|r| *r != 15 && *r != 23)
            .map(|r| core.reg(r))
            .collect();
        finals.push((regs, bus.mem[0x2000..0x2010].to_vec()));
    }
    assert_eq!(
        finals[0], finals[1],
        "the trace port changes what the core computes"
    );
    assert_eq!(finals[0].0[2], 55, "and the program ran: 1 + 2 + .. + 10");
}

/// A small program that sums the integers to ten through memory and then
/// branches to itself, for the comparison that has no trace to follow.
fn spin_program() -> StreamBus {
    let program: [u32; 12] = [
        0xE3A0_0902, // mov   r0, #0x8000
        0xE3A0_100A, // mov   r1, #10
        0xE3A0_2000, // mov   r2, #0
        0xE580_2000, // str   r2, [r0]
        0xE590_3000, // ldr   r3, [r0]        loop:
        0xE083_3001, // add   r3, r3, r1
        0xE580_3000, // str   r3, [r0]
        0xE251_1001, // subs  r1, r1, #1
        0x1AFF_FFFA, // bne   loop
        0xE590_2000, // ldr   r2, [r0]
        0xE8A0_0006, // stmia r0!, {r1, r2}
        0xEAFF_FFFE, // b     .
    ];
    let mut mem = vec![0; STREAM_WORDS];
    mem[..program.len()].copy_from_slice(&program);
    StreamBus {
        mem,
        fetches: 0,
        datas: 0,
        abort_fetch: BTreeSet::new(),
        abort_data: BTreeSet::new(),
    }
}

// ---------------------------------------------------------------------------
// Deliberate faults
// ---------------------------------------------------------------------------

/// Replaces one piece of the RTL's text and says whether the corpus
/// still passes. The piece must be there exactly once: a fault that
/// silently stops applying is a test that silently stops testing.
fn corpus_with_fault(from: &str, to: &str) -> Result<(), String> {
    let text = rtl_text();
    assert_eq!(
        text.matches(from).count(),
        1,
        "the text to break, `{from}`, is not in the RTL exactly once"
    );
    let broken = elaborate_text(&text.replace(from, to), true);
    for name in CORPUS {
        let stream = parse_stream(name, &corpus_text(name));
        run_stream(&broken, stream, 0)?;
    }
    Ok(())
}

#[test]
fn the_harness_catches_a_wrong_carry_out_of_lsr_32() {
    // `MOVS r, r, LSR #32` sets C to bit 31 of the register; here it
    // is cleared instead, as LSR by 33 or more does.
    let what = corpus_with_fault(
        "sh_c   = sh_ge32 ? (sh_eq32 & sh_src[31]) : sh_ror[31];",
        "sh_c   = sh_ge32 ? (sh_eq32 & 1'b0) : sh_ror[31];",
    )
    .expect_err("the corpus passed with the carry out of LSR #32 wrong");
    println!("caught:\n{what}");
    assert!(what.contains("directed"), "by the directed stream: {what}");
}

#[test]
fn the_harness_catches_a_base_register_loaded_by_its_own_ldm() {
    // A block load whose list holds the base register leaves the loaded
    // value in it; here the base's written-back value wins instead.
    let what = corpus_with_fault(
        "wr_idx  = phys(cpsr_m, rn);\n                wr_data = blk_held ? mdr : wbv;\n            end",
        "wr_idx  = phys(cpsr_m, rn);\n                wr_data = wbv;\n            end",
    )
    .expect_err("the corpus passed with LDM's base written back over the load");
    println!("caught:\n{what}");
    // And the store's half of the rule: a base that is the first
    // register of the list is stored as it was, not as it will be.
    let what = corpus_with_fault(
        "wire b_store_new = (b_idx == rn) & ~blk_first & b_wb & ~b_user;",
        "wire b_store_new = (b_idx == rn) & b_wb & ~b_user;",
    )
    .expect_err("the corpus passed with STM storing the base's new value first");
    println!("caught:\n{what}");
    // A fault that is *not* one, kept because it was the first one
    // tried: dropping the "not when the base is loaded" term from the
    // writeback enable changes nothing, because the held loaded value
    // already takes the write. A harness that had "caught" it would
    // have been wrong.
    corpus_with_fault(
        "wire b_wb     = ir[21] & (rn != 4'd15) & ~(b_load & b_inlist);",
        "wire b_wb     = ir[21] & (rn != 4'd15);",
    )
    .expect("a redundant term: removing it is not a fault");
}

#[test]
fn the_harness_catches_a_wrong_return_address_from_a_thumb_interrupt() {
    // An interrupt's link register is the next instruction plus four in
    // both states. Here Thumb state gets plus two, which is what "the
    // next instruction's address plus one instruction" would give.
    let what = corpus_with_fault(
        "                       : pc + 31'd2;",
        "                       : pc + (cpsr_t ? 31'd1 : 31'd2);",
    )
    .expect_err("the corpus passed with a Thumb interrupt's return address wrong");
    println!("caught:\n{what}");
    assert!(
        what.contains(" 1 irq ") || what.contains(" 1 fiq ") || what.contains(" 1 pabt "),
        "on a Thumb-state entry: {what}"
    );
}

#[test]
#[ignore = "a long run: fresh streams from the generator, which needs python3"]
fn a_long_random_run_matches_the_model() {
    let Some(py) = python() else { return };
    let dir = scratch("long");
    let mut records = 0;
    let mut clocks = 0;
    for seed in 1000..1040u32 {
        for kind in ["arm", "thumb", "mixed", "faults"] {
            let path = dir.join(format!("{kind}_{seed}.trace"));
            let out = Command::new(py)
                .arg(root().join("tools/armv4t_gen.py"))
                .args(["stream", &seed.to_string(), "2500", kind])
                .arg(&path)
                .output()
                .expect("python3 runs");
            assert!(
                out.status.success(),
                "the generator failed:\n{}",
                String::from_utf8_lossy(&out.stderr)
            );
            let text = fs::read_to_string(&path).expect("written");
            let stream = parse_stream(&format!("{kind} seed {seed}"), &text);
            let stall = u64::from(seed % 3);
            match run_stream(traced(), stream, stall) {
                Ok((r, c)) => {
                    records += r;
                    if stall == 0 {
                        clocks += c;
                    }
                }
                Err(what) => panic!("{what}"),
            }
        }
    }
    println!("{records} records matched; {clocks} clocks in the runs without wait states");
}

// ---------------------------------------------------------------------------
// The SingleStepTests vectors
// ---------------------------------------------------------------------------

/// The commit of https://github.com/SingleStepTests/ARM7TDMI the numbers
/// in the README were measured on.
const VECTORS_COMMIT: &str = "e3097d88d428752736b949d94c094d5da50f0db6";

/// The directory holding the `.json.bin` files, or `None` having said
/// what is missing.
///
/// `RETICLE_SST_ARM7TDMI` names it; without that, it is looked for where
/// `reticle fetch` keeps what it downloads,
/// `~/.cache/reticle/singlestep-arm7tdmi/<commit>/v1`. Nothing downloads
/// it: the README says how.
fn vectors() -> Option<PathBuf> {
    let var = |v| std::env::var(v).ok().filter(|s: &String| !s.is_empty());
    let probe = "arm_b_bl.json.bin";
    if let Some(dir) = var("RETICLE_SST_ARM7TDMI") {
        let dir = PathBuf::from(dir);
        if dir.join(probe).is_file() {
            return Some(dir);
        }
        println!(
            "skipped: RETICLE_SST_ARM7TDMI is `{}` but `{probe}` is not there",
            dir.display()
        );
        return None;
    }
    let cache = var("XDG_CACHE_HOME")
        .or_else(|| var("LOCALAPPDATA").filter(|_| cfg!(windows)))
        .map(|d| format!("{d}/reticle"))
        .or_else(|| var("HOME").map(|h| format!("{h}/.cache/reticle")));
    let dir = cache.map(|c| PathBuf::from(format!("{c}/singlestep-arm7tdmi/{VECTORS_COMMIT}/v1")));
    match dir {
        Some(dir) if dir.join(probe).is_file() => Some(dir),
        _ => {
            println!(
                "skipped: needs the SingleStepTests ARM7TDMI vectors; set RETICLE_SST_ARM7TDMI \
                 to the directory holding the .json.bin files (ip/cpu/armv4t/README.md says \
                 where they come from)"
            );
            None
        }
    }
}

/// The 37 words of a vector's state that are compared: r0..r14 and the
/// next instruction's address, r8_fiq..r14_fiq, r13 and r14 of svc, abt,
/// irq and und, the CPSR, and the SPSRs of fiq, svc, abt, irq and und.
type State = [u32; 37];

/// Where each of those lives in the core's register file; `None` for the
/// ones that are not in it.
fn state_slot(k: usize) -> Option<u8> {
    let slot = match k {
        0..=14 => k,
        16..=22 => k,
        23 | 24 => k - 23 + 26,
        25 | 26 => k - 25 + 28,
        27 | 28 => k - 27 + 24,
        29 | 30 => k - 29 + 30,
        _ => return None,
    };
    Some(u8::try_from(slot).expect("a register index"))
}

const STATE_NAMES: [&str; 37] = [
    "r0", "r1", "r2", "r3", "r4", "r5", "r6", "r7", "r8", "r9", "r10", "r11", "r12", "r13", "r14",
    "next", "r8_fiq", "r9_fiq", "r10_fiq", "r11_fiq", "r12_fiq", "r13_fiq", "r14_fiq", "r13_svc",
    "r14_svc", "r13_abt", "r14_abt", "r13_irq", "r14_irq", "r13_und", "r14_und", "cpsr",
    "spsr_fiq", "spsr_svc", "spsr_abt", "spsr_irq", "spsr_und",
];

/// A status register as the core holds one: the flags, I, F, T and the
/// mode, with the mode's bit 4 reading as one.
fn psr(value: u32) -> u32 {
    (value & 0xF000_00FF) | 0x10
}

struct Vector {
    initial: State,
    last: State,
    /// (kind, size, address, data): kind 1 is a read and 2 a write.
    transactions: Vec<(u32, u32, u32, u32)>,
    opcode: u32,
    base: u32,
}

fn le32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().expect("four bytes"))
}

/// The first `limit` tests of one `.json.bin` file.
///
/// The format is the one the vectors' own `transcode_json.py` reads: a
/// magic number and a count, then per test a length, two states of forty
/// words each behind an eight-byte header, the transactions as six words
/// each, and the opcode with its address.
fn read_vectors(path: &Path, limit: usize) -> Vec<Vector> {
    let bytes = fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    assert_eq!(
        le32(&bytes, 0),
        0xD33D_BAE0,
        "{}: not a vector file",
        path.display()
    );
    let count = le32(&bytes, 4) as usize;
    let mut out = Vec::new();
    let mut p = 8;
    for _ in 0..count.min(limit) {
        let full = le32(&bytes, p) as usize;
        let mut q = p + 4;
        let mut states = [[0u32; 40]; 2];
        for state in &mut states {
            let size = le32(&bytes, q) as usize;
            for (k, word) in state.iter_mut().enumerate() {
                *word = le32(&bytes, q + 8 + 4 * k);
            }
            q += size;
        }
        let size = le32(&bytes, q) as usize;
        let n = le32(&bytes, q + 8) as usize;
        let transactions = (0..n)
            .map(|j| {
                let at = q + 12 + 24 * j;
                (
                    le32(&bytes, at),
                    le32(&bytes, at + 4),
                    le32(&bytes, at + 8),
                    le32(&bytes, at + 12),
                )
            })
            .collect();
        q += size;
        let opcode = le32(&bytes, q + 8);
        let base = le32(&bytes, q + 12);
        let mut initial = [0u32; 37];
        let mut last = [0u32; 37];
        initial.copy_from_slice(&states[0][..37]);
        last.copy_from_slice(&states[1][..37]);
        // The vectors hold r15 as the instruction's address plus two
        // instructions; what is compared is the address of the next
        // instruction, aligned for the state it will run in.
        let thumb = last[31] & 0x20 != 0;
        last[15] = last[15].wrapping_sub(if thumb { 4 } else { 8 }) & if thumb { !1 } else { !3 };
        for word in &mut last[31..] {
            *word = psr(*word);
        }
        out.push(Vector {
            initial,
            last,
            transactions,
            opcode,
            base,
        });
        p += full;
    }
    out
}

/// The memory one vector implies: its opcode at its address, and its
/// read transactions in the order they were made.
struct VectorBus<'v> {
    vector: &'v Vector,
    thumb: bool,
    reads: std::collections::VecDeque<(u32, u32, u32)>,
    writes: Vec<(u32, u8, u32)>,
    /// What went wrong on the bus, if anything did.
    problem: Option<String>,
}

impl Bus for VectorBus<'_> {
    fn fetch(&mut self, addr: u32) -> (u32, bool) {
        let base = self.vector.base;
        if addr == base & !3 {
            if self.thumb {
                return ((self.vector.opcode & 0xFFFF) << (8 * (base & 2)), false);
            }
            return (self.vector.opcode, false);
        }
        (addr, false)
    }

    fn read(&mut self, addr: u32) -> (u32, bool) {
        let Some((size, at, data)) = self.reads.pop_front() else {
            self.problem
                .get_or_insert_with(|| "a read the vector does not have".to_string());
            return (0, false);
        };
        if at & !3 != addr {
            self.problem
                .get_or_insert_with(|| format!("read of {addr:08x}, the vector reads {at:08x}"));
        }
        let word = match size {
            4 => data,
            2 => (data & 0xFFFF) << (8 * (at & 2)),
            _ => (data & 0xFF) << (8 * (at & 3)),
        };
        (word, false)
    }

    fn write(&mut self, addr: u32, be: u8, data: u32) -> bool {
        self.writes.push((addr, be, data));
        false
    }
}

/// The writes a vector records, as the core's bus would carry them:
/// (address, byte lanes, the data in those lanes).
fn vector_writes(vector: &Vector) -> Vec<(u32, u8, u32)> {
    vector
        .transactions
        .iter()
        .filter(|t| t.0 == 2)
        .map(|&(_, size, at, data)| match size {
            4 => (at & !3, 0xF, data),
            2 => (at & !3, 3 << (at & 2), (data & 0xFFFF) << (8 * (at & 2))),
            _ => (at & !3, 1 << (at & 3), (data & 0xFF) << (8 * (at & 3))),
        })
        .collect()
}

/// A write with the lanes it does not drive cleared.
fn lanes(write: (u32, u8, u32)) -> (u32, u8, u32) {
    let mut mask = 0u32;
    for lane in 0..4 {
        if write.1 >> lane & 1 == 1 {
            mask |= 0xFF << (8 * lane);
        }
    }
    (write.0, write.1, write.2 & mask)
}

/// The core's nets a vector's state is written to and read from.
struct Probe {
    pc: NetHandle,
    state: NetHandle,
    flags: [NetHandle; 7],
    mode: NetHandle,
    spsr: [NetHandle; 5],
}

impl Probe {
    fn new(core: &Core<'_>) -> Probe {
        Probe {
            pc: core.net("pc"),
            state: core.net("state"),
            flags: [
                core.net("cpsr_n"),
                core.net("cpsr_z"),
                core.net("cpsr_c"),
                core.net("cpsr_v"),
                core.net("cpsr_i"),
                core.net("cpsr_f"),
                core.net("cpsr_t"),
            ],
            mode: core.net("cpsr_m"),
            // In the vectors' order: fiq, svc, abt, irq, und.
            spsr: [
                core.net("spsr_fiq"),
                core.net("spsr_svc"),
                core.net("spsr_abt"),
                core.net("spsr_irq"),
                core.net("spsr_und"),
            ],
        }
    }

    /// The eleven bits a status register is stored in.
    fn pack(value: u32) -> u64 {
        u64::from(((value >> 28) << 7) | ((value >> 5 & 7) << 4) | (value & 15))
    }

    fn unpack(bits: u64) -> u32 {
        let bits = narrow(bits);
        ((bits >> 7) << 28) | ((bits >> 4 & 7) << 5) | 0x10 | (bits & 15)
    }

    fn load(&self, core: &mut Core<'_>, state: &State, base: u32) {
        for (k, value) in state.iter().enumerate() {
            if let Some(slot) = state_slot(k) {
                core.set_reg(slot, *value);
            }
        }
        let cpsr = state[31];
        for (bit, net) in [31, 30, 29, 28, 7, 6, 5].into_iter().zip(self.flags) {
            core.set(net, 1, u64::from(cpsr >> bit & 1));
        }
        core.set(self.mode, 4, u64::from(cpsr & 15));
        for (k, net) in self.spsr.into_iter().enumerate() {
            core.set(net, 11, Probe::pack(state[32 + k]));
        }
        let thumb = cpsr & 0x20 != 0;
        let pc = base & if thumb { !1 } else { !3 };
        core.set(self.pc, 31, u64::from(pc >> 1));
        // S_FETCH: about to ask for the instruction at `pc`.
        core.set(self.state, 4, 0);
    }

    fn read(&self, core: &Core<'_>) -> State {
        let mut state = [0u32; 37];
        for (k, value) in state.iter_mut().enumerate() {
            if let Some(slot) = state_slot(k) {
                *value = core.reg(slot);
            }
        }
        state[15] = narrow(core.get(self.pc)) << 1;
        let mut cpsr = 0x10 | narrow(core.get(self.mode));
        for (bit, net) in [31, 30, 29, 28, 7, 6, 5].into_iter().zip(self.flags) {
            cpsr |= narrow(core.get(net)) << bit;
        }
        state[31] = cpsr;
        for (k, net) in self.spsr.into_iter().enumerate() {
            state[32 + k] = Probe::unpack(core.get(net));
        }
        state
    }
}

/// What the model says of the vectors it does not agree with: the bin,
/// its own final state and its own writes, by test index.
type Expected = BTreeMap<usize, (String, State, Vec<(u32, u8, u32)>)>;

fn read_expected(path: &Path) -> Expected {
    let text = fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut out = BTreeMap::new();
    for line in text.lines() {
        let (head, writes) = line.split_once('|').expect("a line of the model's results");
        let fields: Vec<&str> = head.split_whitespace().collect();
        let index: usize = fields[0].parse().expect("an index");
        let mut state = [0u32; 37];
        for (k, word) in state.iter_mut().enumerate() {
            *word = hex(fields[2 + k]);
        }
        let thumb = state[31] & 0x20 != 0;
        state[15] &= if thumb { !1 } else { !3 };
        let writes = writes
            .split_whitespace()
            .map(|w| {
                let parts: Vec<&str> = w.split(':').collect();
                lanes((
                    hex(parts[0]),
                    u8::try_from(hex(parts[1])).expect("four bits"),
                    hex(parts[2]),
                ))
            })
            .collect();
        out.insert(index, (fields[1].to_string(), state, writes));
    }
    out
}

const BINS: [&str; 4] = ["agree", "flag", "choice", "manual"];

/// One class of vectors: through the model, which sorts each into a bin,
/// and through the RTL. The counts per bin, and what the RTL got wrong.
fn run_class(py: &str, path: &Path, expect: &Path, limit: usize) -> ([usize; 4], Vec<String>) {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .expect("a file name")
        .trim_end_matches(".json.bin")
        .to_string();
    let mut model = Command::new(py);
    model
        .arg(root().join("tools/armv4t_sst.py"))
        .arg(path.parent().expect("a directory"))
        .args(["--class", &name])
        .arg("--expect")
        .arg(expect);
    if limit != usize::MAX {
        model.args(["--limit", &limit.to_string()]);
    }
    let out = model.output().expect("python3 runs");
    assert!(
        out.status.success(),
        "the model disagrees with the vectors on something the manual defines:\n{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let expected = read_expected(&expect.join(format!("{name}.expect")));
    let tests = read_vectors(path, limit);

    let mut core = Core::new(traced(), 0);
    let probe = Probe::new(&core);
    let mut counts = [0usize; 4];
    let mut failures = Vec::new();
    for (index, vector) in tests.iter().enumerate() {
        let thumb = vector.initial[31] & 0x20 != 0;
        probe.load(&mut core, &vector.initial, vector.base);
        let mut bus = VectorBus {
            vector,
            thumb,
            reads: vector
                .transactions
                .iter()
                .filter(|t| t.0 == 1)
                .map(|t| (t.1, t.2, t.3))
                .collect(),
            writes: Vec::new(),
            problem: None,
        };
        core.next(&mut bus);
        let mut got = probe.read(&core);
        let final_thumb = got[31] & 0x20 != 0;
        got[15] &= if final_thumb { !1 } else { !3 };
        let wrote: Vec<_> = bus.writes.iter().map(|w| lanes(*w)).collect();
        // The core is held to the model on every vector. Where the
        // model agrees with the vector, that is the vector itself.
        let (bin, want, want_writes, strict) = match expected.get(&index) {
            None => (0, vector.last, vector_writes(vector), true),
            Some((kind, state, writes)) => {
                let bin = BINS.iter().position(|b| b == kind).expect("a known bin");
                (bin, *state, writes.clone(), false)
            }
        };
        counts[bin] += 1;
        let mut wrong = Vec::new();
        for k in 0..37 {
            if got[k] != want[k] {
                wrong.push(format!(
                    "{} {:08x}, expected {:08x}",
                    STATE_NAMES[k], got[k], want[k]
                ));
            }
        }
        if wrote != want_writes {
            wrong.push(format!("writes {wrote:x?}, expected {want_writes:x?}"));
        }
        if strict {
            if let Some(problem) = &bus.problem {
                wrong.push(problem.clone());
            }
            if !bus.reads.is_empty() {
                wrong.push(format!("{} reads of the vector not made", bus.reads.len()));
            }
        }
        if !wrong.is_empty() && failures.len() < 8 {
            failures.push(format!(
                "{name} #{index} ({}) opcode {:08x} cpsr {:08x}: {}",
                BINS[bin],
                vector.opcode,
                vector.initial[31],
                wrong.join("; ")
            ));
        }
    }
    (counts, failures)
}

/// A class's place in the list, its counts per bin, and what was wrong.
type ClassResult = (usize, [usize; 4], Vec<String>);

/// Runs the first `limit` vectors of every class and prints the table.
///
/// The classes are independent, so they are shared out over the cores:
/// each worker takes the next class nobody has, and the table is printed
/// in the classes' own order whatever order they finished in.
fn run_vectors(limit: usize) {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let Some(dir) = vectors() else { return };
    let Some(py) = python() else { return };
    let expect = scratch(if limit == usize::MAX {
        "sst_all"
    } else {
        "sst"
    });
    let mut files: Vec<PathBuf> = fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
        .map(|e| e.expect("a directory entry").path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with(".json.bin"))
        })
        .collect();
    files.sort();
    assert!(files.len() >= 45, "only {} classes of vectors", files.len());
    // `RETICLE_SST_CLASS=ldm_stm` runs only the classes with that in
    // their name, which is what one wants after changing one thing.
    if let Ok(only) = std::env::var("RETICLE_SST_CLASS") {
        files.retain(|p| p.to_string_lossy().contains(&only));
        println!("only the {} class(es) matching `{only}`", files.len());
    }

    let next = AtomicUsize::new(0);
    let done: Mutex<Vec<ClassResult>> = Mutex::new(Vec::new());
    let workers = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
    std::thread::scope(|scope| {
        for _ in 0..workers.min(files.len()) {
            scope.spawn(|| {
                loop {
                    let at = next.fetch_add(1, Ordering::Relaxed);
                    let Some(path) = files.get(at) else { break };
                    let (counts, failures) = run_class(py, path, &expect, limit);
                    done.lock()
                        .expect("no worker panicked holding it")
                        .push((at, counts, failures));
                }
            });
        }
    });
    let mut done = done.into_inner().expect("no worker panicked holding it");
    done.sort_by_key(|d| d.0);
    assert_eq!(done.len(), files.len(), "a class was not run");

    let mut totals = [0usize; 4];
    let mut failures = Vec::new();
    println!(
        "{:<30} {:>7} {:>7} {:>7} {:>7} {:>7}",
        "class", "tests", BINS[0], BINS[1], BINS[2], BINS[3]
    );
    for (at, counts, wrong) in done {
        let name = files[at]
            .file_name()
            .and_then(|n| n.to_str())
            .expect("a file name")
            .trim_end_matches(".json.bin");
        println!(
            "{:<30} {:>7} {:>7} {:>7} {:>7} {:>7}",
            name,
            counts.iter().sum::<usize>(),
            counts[0],
            counts[1],
            counts[2],
            counts[3]
        );
        for (total, count) in totals.iter_mut().zip(counts) {
            *total += count;
        }
        failures.extend(wrong);
    }
    println!(
        "{:<30} {:>7} {:>7} {:>7} {:>7} {:>7}",
        "total",
        totals.iter().sum::<usize>(),
        totals[0],
        totals[1],
        totals[2],
        totals[3]
    );
    assert!(
        failures.is_empty(),
        "the core is not the model on these vectors:\n  {}",
        failures.join("\n  ")
    );
}

#[test]
fn the_core_agrees_with_the_single_step_vectors() {
    run_vectors(150);
}

#[test]
#[ignore = "every vector of the set: 2.25 million instructions"]
fn the_core_agrees_with_the_single_step_vectors_all_of_them() {
    run_vectors(usize::MAX);
}

// ---------------------------------------------------------------------------
// Compiled C
// ---------------------------------------------------------------------------

/// The machine `testdata/ip/armv4t/sw/crt0.S` describes: 64 KiB of RAM
/// at zero and five write-only registers.
struct Board {
    mem: Vec<u32>,
    out: Vec<u32>,
    done: Option<u32>,
    trap: Option<u32>,
    irq: bool,
}

impl Board {
    fn ram(addr: u32) -> Option<usize> {
        (addr < 0x1_0000).then_some(addr as usize >> 2)
    }
}

impl Bus for Board {
    fn fetch(&mut self, addr: u32) -> (u32, bool) {
        // Code outside the RAM is a prefetch abort, which the program
        // reports as a trap.
        Board::ram(addr).map_or((0, true), |i| (self.mem[i], false))
    }

    fn read(&mut self, addr: u32) -> (u32, bool) {
        Board::ram(addr).map_or((0, true), |i| (self.mem[i], false))
    }

    fn write(&mut self, addr: u32, be: u8, data: u32) -> bool {
        if let Some(i) = Board::ram(addr) {
            for lane in 0..4 {
                if be >> lane & 1 == 1 {
                    let mask = 0xFFu32 << (8 * lane);
                    self.mem[i] = (self.mem[i] & !mask) | (data & mask);
                }
            }
            return false;
        }
        match addr {
            0x1000_0000 => self.out.push(data),
            0x1000_0004 => self.done = Some(data),
            0x1000_0008 => self.irq = true,
            0x1000_000C => self.irq = false,
            0x1000_0010 => self.trap = Some(data),
            _ => return true,
        }
        false
    }
}

/// Reinterprets a word as signed, which is what the program's casts do.
fn signed(value: u32) -> i32 {
    i32::from_le_bytes(value.to_le_bytes())
}

/// And back.
fn unsigned(value: i32) -> u32 {
    u32::from_le_bytes(value.to_le_bytes())
}

/// What `main.c` writes to OUT and returns, worked out here: the same
/// arithmetic, in Rust, sharing nothing with the program but its text.
fn c_program_expected(thumb: bool) -> (Vec<u32>, u32) {
    let mut seed = 0x00C0_FFEEu32;
    let mut next = move || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        seed
    };
    let mut out = Vec::new();
    let mut verdict = 0u32;

    let mut crc = 0xFFFF_FFFFu32;
    for _ in 0..64 {
        crc ^= next() >> 24;
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & 0u32.wrapping_sub(crc & 1));
        }
    }
    out.push(!crc);
    verdict ^= !crc;

    // Sixteen-bit values, sign extended: (short)(next() >> 16).
    let mut shorts: Vec<i32> = (0..24).map(|_| signed(next()) >> 16).collect();
    shorts.sort_unstable();
    let mut weighted = 0u32;
    for (i, v) in shorts.iter().enumerate() {
        let weight = u32::try_from(i + 1).expect("small");
        weighted = weighted.wrapping_add(weight.wrapping_mul(unsigned(*v)));
    }
    out.extend([weighted, unsigned(shorts[0]), unsigned(shorts[23])]);
    verdict ^= weighted;

    let mut total = 0i32;
    for _ in 0..16 {
        total += signed(next()) >> 24;
    }
    out.push(unsigned(total));
    verdict ^= unsigned(total);

    let mut acc = 0u64;
    for i in 0..4 {
        let (a, b) = (next(), next());
        let product = u64::from(a) * u64::from(b);
        let signed_product = i64::from(signed(a)) * i64::from(signed(b));
        let signed_high = narrow(u64::from_le_bytes(signed_product.to_le_bytes()) >> 32);
        acc = acc.wrapping_add(product);
        out.extend([narrow(product), narrow(product >> 32), 0, 0]);
        out.push(signed_high);
        verdict ^= narrow(product >> 32).wrapping_add(signed_high);
        let d = (next() >> (i * 5)) | 1;
        let (q, r) = (product / u64::from(d), narrow(product % u64::from(d)));
        out.extend([narrow(q), narrow(q >> 32), r, 0]);
        verdict ^= narrow(q).wrapping_add(r);
    }
    out.extend([narrow(acc), narrow(acc >> 32)]);

    let mut folded = 0x1234_5678u32;
    for _ in 0..12 {
        let value = (next() >> 8) & 0xFFFF;
        folded = folded.rotate_left(5) ^ value.wrapping_add(0x9E37_79B9);
    }
    out.push(folded);
    verdict ^= folded;

    // SWI 1 adds its arguments and a constant; SWI 2 reports the low
    // byte of the caller's CPSR as the handler's SPSR holds it: User
    // mode, interrupts enabled, and the T bit in the Thumb build.
    out.push(3 + 4 + 0x5100);
    out.push(if thumb { 0x30 } else { 0x10 });
    // Two interrupts were asked for and two were taken.
    out.push(2);
    (out, verdict)
}

/// The compiler, or `None` having said that it is missing.
fn arm_gcc() -> Option<String> {
    let cc = std::env::var("RETICLE_ARM_CC").unwrap_or_else(|_| "arm-none-eabi-gcc".to_string());
    match Command::new(&cc).arg("--version").output() {
        Ok(o) if o.status.success() => Some(cc),
        _ => {
            println!(
                "skipped: needs `{cc}` (a GCC for arm-none-eabi; RETICLE_ARM_CC names another)"
            );
            None
        }
    }
}

/// Builds the program with `main.c` in one state and `other.c` in the
/// other, and returns the image as words.
fn build_c_program(cc: &str, thumb: bool) -> Vec<u32> {
    let src = root().join("testdata/ip/armv4t/sw");
    let dir = scratch(if thumb { "c_thumb" } else { "c_arm" });
    let (main, other) = if thumb {
        ("-mthumb", "-marm")
    } else {
        ("-marm", "-mthumb")
    };
    let common = [
        "-march=armv4t",
        "-mthumb-interwork",
        "-O2",
        "-ffreestanding",
        "-fno-builtin",
        "-Wall",
        "-Wextra",
        "-Werror",
    ];
    let run = |command: &mut Command| {
        let out = command.output().expect("the compiler runs");
        assert!(
            out.status.success(),
            "{command:?} failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    let mut objects = Vec::new();
    for (file, state) in [
        ("crt0.S", "-marm"),
        ("main.c", main),
        ("other.c", other),
        ("arm.c", "-marm"),
    ] {
        let object = dir.join(format!("{file}.o"));
        run(Command::new(cc)
            .args(common)
            .arg(state)
            .arg("-c")
            .arg(src.join(file))
            .arg("-o")
            .arg(&object));
        objects.push(object);
    }
    // No C library and no libgcc: the program is these four files.
    let elf = dir.join("prog.elf");
    run(Command::new(cc)
        .args(common)
        .args(["-nostdlib", "-nostartfiles", "-Wl,--build-id=none"])
        .arg(format!("-Wl,-T,{}", src.join("link.ld").display()))
        .arg("-o")
        .arg(&elf)
        .args(&objects));
    // The image is the ELF file's one loadable segment, which a linker
    // script this small puts at address zero; `objcopy` takes it out.
    let bin = dir.join("prog.bin");
    let objcopy = match cc.strip_suffix("gcc") {
        Some(prefix) => format!("{prefix}objcopy"),
        None => "arm-none-eabi-objcopy".to_string(),
    };
    run(Command::new(objcopy)
        .args(["-O", "binary"])
        .arg(&elf)
        .arg(&bin));
    let bytes = fs::read(&bin).expect("the image");
    assert!(bytes.len() < 0x8000, "the image is {} bytes", bytes.len());
    let mut mem = vec![0u32; 0x4000];
    for (i, chunk) in bytes.chunks(4).enumerate() {
        let mut word = [0u8; 4];
        word[..chunk.len()].copy_from_slice(chunk);
        mem[i] = u32::from_le_bytes(word);
    }
    mem
}

#[test]
fn compiled_c_runs_in_both_states() {
    let Some(cc) = arm_gcc() else { return };
    for thumb in [false, true] {
        let build = if thumb { "-mthumb" } else { "-marm" };
        let mut board = Board {
            mem: build_c_program(&cc, thumb),
            out: Vec::new(),
            done: None,
            trap: None,
            irq: false,
        };
        let mut core = Core::new(traced(), 0);
        let mut events = [0u64; 2];
        let mut exceptions = [0u64; 7];
        while board.done.is_none() {
            assert!(
                board.trap.is_none(),
                "{build}: an exception nobody expected, CPSR {:08x}, after {:x?}",
                board.trap.unwrap_or(0),
                board.out
            );
            assert!(
                core.clocks < 2_000_000,
                "{build}: the program never finished"
            );
            core.set_lines(board.irq, false);
            if let Some(event) = core.step(&mut board) {
                events[usize::from(event.thumb)] += 1;
                exceptions[usize::from(event.exc)] += 1;
            }
        }
        let (out, verdict) = c_program_expected(thumb);
        assert_eq!(
            board.out, out,
            "{build}: the results, in the order main.c writes them"
        );
        assert_eq!(board.done, Some(verdict), "{build}: what main returned");
        assert_eq!(
            &exceptions[1..],
            &[0, 3, 0, 0, 2, 0],
            "{build}: three SWIs, two interrupts and nothing else"
        );
        // Both builds run code in both states: `other.c` is compiled in
        // the state `main.c` is not.
        assert!(
            events[0] > 200 && events[1] > 200,
            "{build}: {} ARM and {} Thumb instructions",
            events[0],
            events[1]
        );
        let total = events[0] + events[1];
        println!(
            "{build}: {total} events ({} ARM, {} Thumb) in {} clocks, {} per clock",
            events[0],
            events[1],
            core.clocks,
            ratio(total, core.clocks)
        );
    }
}

/// `a / b` to three places, without a float in sight.
fn ratio(a: u64, b: u64) -> String {
    let thousandths = a * 1000 / b.max(1);
    format!("{}.{:03}", thousandths / 1000, thousandths % 1000)
}

// ---------------------------------------------------------------------------
// The streams against the manual's own return instructions
// ---------------------------------------------------------------------------

/// The fields of a record that the next test reads.
struct Brief {
    pc: u32,
    thumb: bool,
    exc: usize,
}

fn brief(line: &str) -> Brief {
    let fields: Vec<&str> = line.split_whitespace().collect();
    Brief {
        pc: hex(fields[0]),
        thumb: fields[2] == "1",
        exc: EXC_NAMES
            .iter()
            .position(|n| *n == fields[3])
            .expect("an exception name"),
    }
}

/// This one reads the corpus and no core. The model and the core were
/// written by one reader of the manual, so a link register they both get
/// wrong would pass every comparison between them. What the manual says
/// independently of any arithmetic is *which instruction returns from
/// which exception*: `SUBS PC, LR, #4` after an interrupt or a prefetch
/// abort and `SUBS PC, LR, #8` after a data abort, to run the instruction
/// again, and `MOVS PC, LR` after an undefined instruction, to run the
/// one after it. The streams' handlers are exactly those instructions,
/// so where execution resumes says whether the link registers are right,
/// in both states, without reference to how they were computed.
///
/// What it would not catch: a wrong link register for SWI, whose handler
/// here is longer than one instruction (the C program's is the check for
/// that one), and anything about an exception no stream takes.
#[test]
fn every_exception_in_the_corpus_returns_where_the_manual_says() {
    // [exception][thumb]
    let mut seen = [[0usize; 2]; 7];
    for name in CORPUS {
        let text = corpus_text(name);
        let records: Vec<Brief> = text
            .lines()
            .filter(|l| l.len() > 20 && !l.starts_with('#') && !l.starts_with("m "))
            .map(brief)
            .collect();
        for (i, entry) in records.iter().enumerate() {
            if entry.exc == 0 || entry.exc == 2 || i + 2 >= records.len() {
                continue;
            }
            // The handler is one instruction at the vector — unless
            // something else was taken first, which is its own entry in
            // this walk and leaves this one for the return after it.
            let handler = &records[i + 1];
            let vector = [0, 0x04, 0x08, 0x0C, 0x10, 0x18, 0x1C][entry.exc];
            if handler.exc != 0 || handler.pc != vector {
                continue;
            }
            let resumed = &records[i + 2];
            let want = if entry.exc == 1 {
                // Past the undefined instruction.
                entry.pc + if entry.thumb { 2 } else { 4 }
            } else {
                // The same instruction again: an abort's own, or the
                // one an interrupt was taken in front of.
                entry.pc
            };
            assert_eq!(
                (resumed.pc, resumed.thumb),
                (want, entry.thumb),
                "{name}: after the {} at {:08x} ({}) and its handler, execution resumed at \
                 {:08x}",
                EXC_NAMES[entry.exc],
                entry.pc,
                if entry.thumb { "Thumb" } else { "ARM" },
                resumed.pc
            );
            seen[entry.exc][usize::from(entry.thumb)] += 1;
        }
    }
    for exc in [1, 3, 4, 5, 6] {
        for thumb in [0, 1] {
            assert!(
                seen[exc][thumb] >= 3,
                "the corpus returns from only {} {} exception(s) in {} state",
                seen[exc][thumb],
                EXC_NAMES[exc],
                if thumb == 1 { "Thumb" } else { "ARM" }
            );
        }
    }
}
