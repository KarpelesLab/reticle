//! `ip/cpu/w65c816` against single-step vectors, bus cycle by bus cycle.
//!
//! The core is written from WDC's W65C816S datasheet and public
//! documentation of the part; no emulator and no other core was read.
//! What says it is right is data: for one instruction, the registers and
//! memory before, the registers and memory after, and **every bus cycle
//! between** — address, data, read or write, and the VDA, VPA, VPB, E, M,
//! X and MLB pins. [`run_case`] loads the registers into the RTL in the
//! repository's compiled simulator, answers the bus from the case's
//! memory, and compares all of it.
//!
//! | Test | What it does |
//! |------|--------------|
//! | `the_committed_vectors_match_cycle_for_cycle` | 66 cases written by hand for this repository (`testdata/w65c816/vectors.json`), one or more per addressing mode and per instruction with a shape of its own |
//! | `the_committed_vectors_catch_each_deliberate_fault` | thirteen faults put into the RTL text one at a time; each must fail the committed case named beside it |
//! | `a_program_runs_from_reset_to_stp` | a program on the **event** simulator, which is four-state: reset, both modes, a block move, an NMI, an IRQ out of WAI, BRK, STP — the things no single-step vector contains |
//! | `stalling_the_bus_changes_no_cycle` | the same program with `rdy` and `ce` held low in three patterns: more clocks, the identical bus trace |
//! | `every_singlestep_vector_matches_cycle_for_cycle` (`#[ignore]`) | the whole of <https://github.com/SingleStepTests/65816>: 5 080 400 cases |
//! | `the_singlestep_vectors_catch_each_deliberate_fault` (`#[ignore]`) | the same thirteen faults against that suite, printing how many of its cases reach each |
//!
//! # The vectors, and where they come from
//!
//! SingleStepTests/65816 is MIT-licensed (Thomas Harte et al.) and is
//! **not committed**: it is 2.6 GB. [`vectors`] finds a checkout through
//! `RETICLE_65816_VECTORS`, or in the per-user cache at
//! `~/.cache/reticle/singlestep-65816/<commit>/`, and both ignored tests
//! print why they skipped when it is in neither. The suite has 10 000
//! cases for each opcode in each mode, except `MVN` and `MVP`, which have
//! 100.
//!
//! The committed set is in the suite's layout so that one parser and one
//! runner serve both. It was written by hand from the rules in the RTL's
//! header and then run; it is a regression set for a gate that cannot
//! carry 2.6 GB, **not** independent evidence. The independent evidence is
//! the ignored run, and `ip/cpu/w65c816/README.md` records its result.
//!
//! # What these would and would not catch
//!
//! A wrong address, byte, pin or register in any cycle of any case is
//! caught, and so is an instruction that takes one cycle more or fewer:
//! the core must be back at an opcode fetch exactly when the case's
//! cycles run out. A core that used the byte of an internal cycle would
//! compute with `OPEN_BUS` and be caught wherever that reaches a register.
//!
//! Not caught by any vector: **interrupts and reset** (no case has one),
//! WAI's wake-up, `rdy` and `ce`, and anything that needs two
//! instructions — the one-instruction delay of CLI, an NMI arriving
//! mid-instruction. The program test covers the first four against the
//! datasheet's description, which makes them *checked against a reading*
//! and not against a part. The vectors also start emulation-mode cases
//! with a stack pointer whose high byte is not `$01`, a state the part
//! cannot be in; they behave exactly as if it were `$01`, so that is
//! what [`Core::load`] loads.
//!
//! The committed set alone would not catch a fault in an instruction it
//! has no case for: it has no ORA, AND, EOR or CMP, no eight-bit SBC and
//! no sixteen-bit decimal ADC. The full suite has all of them.
//!
//! No test here asserts a time. The exhaustive run takes minutes and says
//! so in its `#[ignore]` reason.

#![cfg(all(feature = "verilog", feature = "sim"))]

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use reticle::diag::Diagnostics;
use reticle::ir::Design;
use reticle::json::Json;
use reticle::logic::Logic;
use reticle::sim::compiled::{CompileOptions, CompiledSim};
use reticle::sim::{NetHandle, SimOptions, Simulator};
use reticle::source::SourceMap;
use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};

// ---------------------------------------------------------------------------
// The design
// ---------------------------------------------------------------------------

/// The core's one source file, relative to the crate.
const RTL: &str = "ip/cpu/w65c816/rtl/w65c816.v";

/// The core's source, or `None` — having said so — in a copy of the crate
/// that does not ship `ip/`.
fn rtl_text() -> Option<String> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(RTL);
    match fs::read_to_string(&path) {
        Ok(text) => Some(text),
        Err(_) => {
            println!("skipping: {RTL} is not in this copy of the crate");
            None
        }
    }
}

/// Elaborates a Verilog source whose top is `w65c816`.
fn design_from(text: &str) -> Design {
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let id = map.add(RTL.to_owned(), text).expect("the source fits");
    let file = parse_source(
        &mut map,
        id,
        Dialect::Verilog2005,
        &mut NoIncludes,
        &mut diags,
    );
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    let options = ElabOptions::new(Dialect::Verilog2005).with_top("w65c816");
    let design = elaborate(&[&file], &options, &mut diags);
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    design.expect("a design")
}

// ---------------------------------------------------------------------------
// A vector
// ---------------------------------------------------------------------------

/// The registers a vector names, before or after its instruction.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Regs {
    pc: u16,
    s: u16,
    p: u8,
    a: u16,
    x: u16,
    y: u16,
    dbr: u8,
    d: u16,
    pbr: u8,
    e: bool,
}

/// One bus cycle as a vector records it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Cycle {
    /// `None` where the vector has `null`: the processor is stopped.
    addr: Option<u32>,
    /// `None` where no memory was selected, so nothing was captured.
    data: Option<u8>,
    /// The eight characters `dpvremxl`, each present or `-`.
    pins: String,
}

/// One single-step case: an instruction, the state before it, the state
/// after it and every bus cycle between.
#[derive(Clone, Debug)]
struct Case {
    name: String,
    initial: Regs,
    initial_ram: Vec<(u32, u8)>,
    expect: Regs,
    expect_ram: Vec<(u32, u8)>,
    cycles: Vec<Cycle>,
}

fn field(obj: &Json, key: &str) -> Result<u32, String> {
    obj.get(key)
        .and_then(Json::as_u32)
        .ok_or_else(|| format!("no integer `{key}`"))
}

fn narrow16(value: u32, what: &str) -> Result<u16, String> {
    u16::try_from(value).map_err(|_| format!("`{what}` does not fit sixteen bits"))
}

fn narrow8(value: u32, what: &str) -> Result<u8, String> {
    u8::try_from(value).map_err(|_| format!("`{what}` does not fit eight bits"))
}

fn regs_of(obj: &Json) -> Result<Regs, String> {
    Ok(Regs {
        pc: narrow16(field(obj, "pc")?, "pc")?,
        s: narrow16(field(obj, "s")?, "s")?,
        p: narrow8(field(obj, "p")?, "p")?,
        a: narrow16(field(obj, "a")?, "a")?,
        x: narrow16(field(obj, "x")?, "x")?,
        y: narrow16(field(obj, "y")?, "y")?,
        dbr: narrow8(field(obj, "dbr")?, "dbr")?,
        d: narrow16(field(obj, "d")?, "d")?,
        pbr: narrow8(field(obj, "pbr")?, "pbr")?,
        e: field(obj, "e")? != 0,
    })
}

fn ram_of(obj: &Json) -> Result<Vec<(u32, u8)>, String> {
    let list = obj
        .get("ram")
        .and_then(Json::as_array)
        .ok_or("no `ram` array")?;
    let mut out = Vec::with_capacity(list.len());
    for entry in list {
        let pair = entry.as_array().ok_or("a `ram` entry is not a pair")?;
        let (Some(addr), Some(value)) = (
            pair.first().and_then(Json::as_u32),
            pair.get(1).and_then(Json::as_u32),
        ) else {
            return Err("a `ram` entry is not two integers".to_owned());
        };
        if addr > 0x00FF_FFFF {
            return Err(format!("a `ram` address {addr:#x} is past 24 bits"));
        }
        out.push((addr, narrow8(value, "a ram byte")?));
    }
    Ok(out)
}

fn case_of(obj: &Json) -> Result<Case, String> {
    let name = obj
        .get("name")
        .and_then(Json::as_str)
        .ok_or("no `name`")?
        .to_owned();
    let initial = obj.get("initial").ok_or("no `initial`")?;
    let expect = obj.get("final").ok_or("no `final`")?;
    let list = obj
        .get("cycles")
        .and_then(Json::as_array)
        .ok_or("no `cycles` array")?;
    let mut cycles = Vec::with_capacity(list.len());
    for entry in list {
        let triple = entry.as_array().ok_or("a cycle is not an array")?;
        let [addr, data, pins] = triple else {
            return Err("a cycle is not three values".to_owned());
        };
        let addr = if addr.is_null() {
            None
        } else {
            Some(addr.as_u32().ok_or("a cycle's address is not an integer")?)
        };
        let data = if data.is_null() {
            None
        } else {
            let value = data.as_u32().ok_or("a cycle's data is not an integer")?;
            Some(narrow8(value, "a cycle's data")?)
        };
        let pins = pins.as_str().ok_or("a cycle's pins are not a string")?;
        if pins.len() != 8 {
            return Err(format!("a cycle's pins are `{pins}`, not eight characters"));
        }
        cycles.push(Cycle {
            addr,
            data,
            pins: pins.to_owned(),
        });
    }
    Ok(Case {
        name,
        initial: regs_of(initial)?,
        initial_ram: ram_of(initial)?,
        expect: regs_of(expect)?,
        expect_ram: ram_of(expect)?,
        cycles,
    })
}

/// Every case of one vector file: a JSON array of cases.
fn parse_cases(text: &str) -> Result<Vec<Case>, String> {
    let json = Json::parse(text).map_err(|e| format!("not JSON: {e:?}"))?;
    let list = json.as_array().ok_or("the file is not a JSON array")?;
    list.iter()
        .enumerate()
        .map(|(i, obj)| case_of(obj).map_err(|e| format!("case {i}: {e}")))
        .collect()
}

// ---------------------------------------------------------------------------
// The core, driven a bus cycle at a time
// ---------------------------------------------------------------------------

/// The state number of `S_FETCH`, `S_WAIT` and `S_STOP` in the RTL.
const S_FETCH: u64 = 0;
const S_WAIT: u64 = 20;
const S_STOP: u64 = 21;

/// The compiled engine around the core, with every net a vector needs.
struct Core<'d> {
    sim: CompiledSim<'d>,
    rst_n: NetHandle,
    ce: NetHandle,
    rdy: NetHandle,
    addr: NetHandle,
    dout: NetHandle,
    din: NetHandle,
    we: NetHandle,
    vda: NetHandle,
    vpa: NetHandle,
    vp: NetHandle,
    ml: NetHandle,
    emu: NetHandle,
    mf: NetHandle,
    xf: NetHandle,
    irq: NetHandle,
    nmi: NetHandle,
    waiting: NetHandle,
    stopped: NetHandle,
    st: NetHandle,
    a_r: NetHandle,
    x_r: NetHandle,
    y_r: NetHandle,
    s_r: NetHandle,
    d_r: NetHandle,
    pc: NetHandle,
    pbr: NetHandle,
    dbr: NetHandle,
    /// C, Z, I, D, X, M, V, N: bit order of the status byte.
    flags: [NetHandle; 8],
    p_e: NetHandle,
    nmi_pend: NetHandle,
}

fn bit(value: bool) -> Logic {
    Logic::from_bool(value)
}

fn word(width: u32, value: u64) -> Logic {
    Logic::from_u64(value, width)
}

impl<'d> Core<'d> {
    fn new(design: &'d Design) -> Core<'d> {
        let options = CompileOptions {
            zero_init: true,
            ..CompileOptions::default()
        };
        let sim = CompiledSim::new(design, options).unwrap_or_else(|problems| {
            let mut text = String::new();
            for p in &problems {
                let _ = writeln!(text, "{p:?}");
            }
            panic!("the core is not eligible for compiled simulation:\n{text}")
        });
        let top = sim.top_name().to_owned();
        let name = |what: &str| {
            sim.net(&format!("{top}.{what}"))
                .unwrap_or_else(|| panic!("no net `{what}` in the core"))
        };
        let mut core = Core {
            rst_n: name("rst_n"),
            ce: name("ce"),
            rdy: name("rdy"),
            addr: name("addr"),
            dout: name("dout"),
            din: name("din"),
            we: name("we"),
            vda: name("vda"),
            vpa: name("vpa"),
            vp: name("vp"),
            ml: name("ml"),
            emu: name("emu"),
            mf: name("mf"),
            xf: name("xf"),
            irq: name("irq"),
            nmi: name("nmi"),
            waiting: name("waiting"),
            stopped: name("stopped"),
            st: name("st"),
            a_r: name("a_r"),
            x_r: name("x_r"),
            y_r: name("y_r"),
            s_r: name("s_r"),
            d_r: name("d_r"),
            pc: name("pc"),
            pbr: name("pbr"),
            dbr: name("dbr"),
            flags: [
                name("p_c"),
                name("p_z"),
                name("p_i"),
                name("p_d"),
                name("p_x"),
                name("p_m"),
                name("p_v"),
                name("p_n"),
            ],
            p_e: name("p_e"),
            nmi_pend: name("nmi_pend"),
            sim,
        };
        for net in [core.irq, core.nmi] {
            core.sim.set(net, bit(false));
        }
        for net in [core.ce, core.rdy] {
            core.sim.set(net, bit(true));
        }
        core.sim.set(core.din, word(8, 0));
        core.sim.set(core.rst_n, bit(false));
        core.sim.step();
        core.sim.set(core.rst_n, bit(true));
        core
    }

    fn get(&mut self, net: NetHandle) -> u64 {
        self.sim.get(net).to_u64().expect("two-state")
    }

    /// Puts the core at an opcode fetch with the given registers.
    ///
    /// In emulation mode the vectors give S a high byte the part cannot
    /// hold there — it is `$01` for as long as E is set — and then behave
    /// exactly as if it had been `$01`. So that is what is loaded.
    fn load(&mut self, regs: &Regs) {
        let s = if regs.e {
            0x0100 | (regs.s & 0xFF)
        } else {
            regs.s
        };
        self.sim.set(self.st, word(6, S_FETCH));
        self.sim.set(self.a_r, word(16, u64::from(regs.a)));
        self.sim.set(self.x_r, word(16, u64::from(regs.x)));
        self.sim.set(self.y_r, word(16, u64::from(regs.y)));
        self.sim.set(self.s_r, word(16, u64::from(s)));
        self.sim.set(self.d_r, word(16, u64::from(regs.d)));
        self.sim.set(self.pc, word(16, u64::from(regs.pc)));
        self.sim.set(self.pbr, word(8, u64::from(regs.pbr)));
        self.sim.set(self.dbr, word(8, u64::from(regs.dbr)));
        for (i, net) in self.flags.into_iter().enumerate() {
            self.sim.set(net, bit((regs.p >> i) & 1 == 1));
        }
        self.sim.set(self.p_e, bit(regs.e));
        self.sim.set(self.nmi_pend, bit(false));
    }

    fn regs(&mut self) -> Regs {
        let mut p = 0u8;
        for (i, net) in self.flags.into_iter().enumerate() {
            if self.get(net) != 0 {
                p |= 1 << i;
            }
        }
        let low16 = |v: u64| u16::try_from(v & 0xFFFF).expect("sixteen bits");
        let low8 = |v: u64| u8::try_from(v & 0xFF).expect("eight bits");
        Regs {
            pc: low16(self.get(self.pc)),
            s: low16(self.get(self.s_r)),
            p,
            a: low16(self.get(self.a_r)),
            x: low16(self.get(self.x_r)),
            y: low16(self.get(self.y_r)),
            dbr: low8(self.get(self.dbr)),
            d: low16(self.get(self.d_r)),
            pbr: low8(self.get(self.pbr)),
            e: self.get(self.p_e) != 0,
        }
    }

    /// The eight pin characters of the cycle now on the bus, in the
    /// vectors' order.
    fn pins(&mut self) -> String {
        let mut out = String::with_capacity(8);
        let we = self.get(self.we) != 0;
        for (net, ch) in [
            (self.vda, 'd'),
            (self.vpa, 'p'),
            (self.vp, 'v'),
            (self.we, if we { 'w' } else { 'r' }),
            (self.emu, 'e'),
            (self.mf, 'm'),
            (self.xf, 'x'),
            (self.ml, 'l'),
        ] {
            let on = self.get(net) != 0;
            out.push(if ch == 'r' || ch == 'w' || on {
                ch
            } else {
                '-'
            });
        }
        out
    }
}

/// What a memory that nothing selected puts on the bus. A core that
/// used the byte of an internal cycle would compute with this.
const OPEN_BUS: u8 = 0x5A;

/// Runs one case and says how it differs, if it does.
fn run_case(core: &mut Core<'_>, case: &Case) -> Result<(), String> {
    let mut ram: BTreeMap<u32, u8> = case.initial_ram.iter().copied().collect();
    core.load(&case.initial);

    for (n, want) in case.cycles.iter().enumerate() {
        let Some(want_addr) = want.addr else {
            // The vectors mark a stopped processor with a null cycle.
            let waiting = core.get(core.waiting) != 0;
            let stopped = core.get(core.stopped) != 0;
            if !(waiting || stopped) {
                return Err(format!(
                    "cycle {n}: the vector has the processor stopped and the core is not"
                ));
            }
            core.sim.step();
            continue;
        };
        let addr = u32::try_from(core.get(core.addr)).expect("24 bits");
        let pins = core.pins();
        let we = core.get(core.we) != 0;
        let selected = core.get(core.vda) != 0 || core.get(core.vpa) != 0 || core.get(core.vp) != 0;
        if pins != want.pins {
            return Err(format!(
                "cycle {n}: pins `{pins}`, the vector has `{}`",
                want.pins
            ));
        }
        if addr != want_addr {
            return Err(format!(
                "cycle {n}: address {addr:06x}, the vector has {want_addr:06x}"
            ));
        }
        if we {
            let byte = u8::try_from(core.get(core.dout)).expect("eight bits");
            // A write in a cycle with no valid address is the 6502's
            // dummy write; the vectors' memory ignores it and so does
            // this one, but the byte is still compared when recorded.
            if let Some(want_byte) = want.data
                && byte != want_byte
            {
                return Err(format!(
                    "cycle {n}: wrote {byte:02x} to {addr:06x}, the vector has {want_byte:02x}"
                ));
            }
            if selected {
                ram.insert(addr, byte);
            }
        } else if selected {
            let Some(byte) = ram.get(&addr).copied() else {
                return Err(format!(
                    "cycle {n}: read {addr:06x}, which the vector does not initialise"
                ));
            };
            if want.data != Some(byte) {
                return Err(format!(
                    "cycle {n}: read {byte:02x} at {addr:06x}, the vector has {:?}",
                    want.data
                ));
            }
            core.sim.set(core.din, word(8, u64::from(byte)));
        } else {
            if want.data.is_some() {
                return Err(format!(
                    "cycle {n}: internal here, and the vector read {:?}",
                    want.data
                ));
            }
            core.sim.set(core.din, word(8, u64::from(OPEN_BUS)));
        }
        core.sim.step();
    }

    // The instruction is over exactly when the vector's cycles are.
    let st = core.get(core.st);
    let halted = case.cycles.last().is_some_and(|c| c.addr.is_none());
    if halted {
        if st != S_WAIT && st != S_STOP {
            return Err(format!("ends in state {st}, not waiting or stopped"));
        }
    } else if st != S_FETCH {
        return Err(format!(
            "after {} cycles the core is in state {st}, not at a fetch",
            case.cycles.len()
        ));
    }

    let got = core.regs();
    let mut want = case.expect.clone();
    if halted {
        // Nothing to compare: registers are as they were.
        want.pc = got.pc;
    }
    if got != want {
        return Err(format!("registers {got:x?}, the vector has {want:x?}"));
    }
    for (addr, byte) in &case.expect_ram {
        let held = ram.get(addr).copied();
        if held != Some(*byte) {
            return Err(format!(
                "memory {addr:06x} holds {held:x?}, the vector has {byte:02x}"
            ));
        }
    }
    if ram.len() != case.expect_ram.len() {
        return Err(format!(
            "{} bytes of memory touched, the vector has {}",
            ram.len(),
            case.expect_ram.len()
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// The SingleStepTests vectors
// ---------------------------------------------------------------------------

/// The commit of <https://github.com/SingleStepTests/65816> the results in
/// `ip/cpu/w65c816/README.md` were measured against.
const VECTORS_COMMIT: &str = "307c63f5673c8c6b861c52f71ddb89212a227480";

/// The directory holding `v1/00.e.json` and the rest, or `None` having
/// said what is missing.
///
/// `RETICLE_65816_VECTORS` names a checkout; without it the per-user
/// cache is searched at the place the other fetched data lives,
/// `~/.cache/reticle/singlestep-65816/<commit>/`.
fn vectors() -> Option<PathBuf> {
    let probe = "v1/00.e.json";
    if let Ok(root) = std::env::var("RETICLE_65816_VECTORS") {
        let dir = PathBuf::from(&root);
        if dir.join(probe).is_file() {
            return Some(dir);
        }
        eprintln!("skipped: RETICLE_65816_VECTORS is `{root}` but `{root}/{probe}` is not there");
        return None;
    }
    let var = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
    let cache = var("XDG_CACHE_HOME")
        .or_else(|| var("LOCALAPPDATA").filter(|_| cfg!(windows)))
        .map(|d| format!("{d}/reticle"))
        .or_else(|| var("HOME").map(|h| format!("{h}/.cache/reticle")));
    let found = cache
        .map(|root| {
            PathBuf::from(root)
                .join("singlestep-65816")
                .join(VECTORS_COMMIT)
        })
        .filter(|dir| dir.join(probe).is_file());
    if found.is_none() {
        eprintln!(
            "skipped: needs the SingleStepTests 65816 vectors (MIT); clone \
             https://github.com/SingleStepTests/65816 at {VECTORS_COMMIT} into \
             ~/.cache/reticle/singlestep-65816/{VECTORS_COMMIT}/ or set \
             RETICLE_65816_VECTORS to a checkout"
        );
    }
    found
}

/// One vector file's outcome.
struct FileResult {
    name: String,
    cases: usize,
    passed: usize,
    /// The first few differences, each with its case's name.
    failures: Vec<String>,
}

fn run_file(core: &mut Core<'_>, path: &Path, name: &str) -> FileResult {
    let text = fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let cases = parse_cases(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut result = FileResult {
        name: name.to_owned(),
        cases: cases.len(),
        passed: 0,
        failures: Vec::new(),
    };
    for case in &cases {
        match run_case(core, case) {
            Ok(()) => result.passed += 1,
            Err(why) => {
                if result.failures.len() < 3 {
                    result.failures.push(format!("{}: {why}", case.name));
                }
            }
        }
    }
    result
}

/// Every case of every opcode in both modes: 5 080 400 instructions.
///
/// `W65C816_ONLY=a1.e,b1` restricts the run to the named files (an
/// opcode alone means both modes).
#[test]
#[ignore = "the whole SingleStepTests 65816 set: 2.6 GB of vectors, minutes of simulation"]
fn every_singlestep_vector_matches_cycle_for_cycle() {
    let Some(text) = rtl_text() else { return };
    let Some(root) = vectors() else { return };
    let only: Option<Vec<String>> = std::env::var("W65C816_ONLY")
        .ok()
        .map(|v| v.split(',').map(|s| s.trim().to_lowercase()).collect());

    let mut names = Vec::new();
    for opcode in 0..=255u32 {
        for mode in ["e", "n"] {
            let name = format!("{opcode:02x}.{mode}");
            let wanted = only
                .as_ref()
                .is_none_or(|list| list.iter().any(|o| *o == name || *o == name[..2]));
            if wanted {
                names.push(name);
            }
        }
    }

    let workers = std::thread::available_parallelism().map_or(4, |n| n.get().min(8));
    let next = std::sync::atomic::AtomicUsize::new(0);
    let results = std::sync::Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                let design = design_from(&text);
                let mut core = Core::new(&design);
                loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(name) = names.get(i) else { break };
                    let path = root.join("v1").join(format!("{name}.json"));
                    let result = run_file(&mut core, &path, name);
                    results.lock().expect("no worker panicked").push(result);
                }
            });
        }
    });

    let mut results = results.into_inner().expect("no worker panicked");
    results.sort_by(|a, b| a.name.cmp(&b.name));
    let mut clean = 0;
    let mut cases = 0;
    let mut passed = 0;
    for r in &results {
        cases += r.cases;
        passed += r.passed;
        if r.passed == r.cases {
            clean += 1;
        } else {
            println!("{}: {} of {} pass", r.name, r.passed, r.cases);
            for f in &r.failures {
                println!("    {f}");
            }
        }
    }
    println!(
        "{clean} of {} files pass completely; {passed} of {cases} cases",
        results.len()
    );
    assert_eq!(passed, cases, "some vectors do not match");
}

// ---------------------------------------------------------------------------
// The committed vectors
// ---------------------------------------------------------------------------

/// The hand-written cases, in the suite's own layout.
const COMMITTED: &str = include_str!("../testdata/w65c816/vectors.json");

/// The names of the committed cases a core fails, with the first reason.
fn committed_failures(text: &str) -> Vec<String> {
    let cases = parse_cases(COMMITTED).expect("testdata/w65c816/vectors.json parses");
    let design = design_from(text);
    let mut core = Core::new(&design);
    cases
        .iter()
        .filter_map(|case| {
            run_case(&mut core, case)
                .err()
                .map(|why| format!("{}: {why}", case.name))
        })
        .collect()
}

#[test]
fn the_committed_vectors_match_cycle_for_cycle() {
    let Some(text) = rtl_text() else { return };
    let cases = parse_cases(COMMITTED).expect("testdata/w65c816/vectors.json parses");
    assert_eq!(cases.len(), 66, "the set this test was written against");
    let failures = committed_failures(&text);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// One deliberate fault: a line of the RTL, what replaces it, and a
/// committed case that has to notice.
struct Fault {
    what: &'static str,
    from: &'static str,
    to: &'static str,
    /// The start of the name of a committed case that must fail.
    caught_by: &'static str,
    /// The vector files of the full suite where it would show.
    files: &'static [&'static str],
    /// Whether any case in those files reaches it. Two rules of the core
    /// are reached by **none** of the suite's five million cases, which is
    /// the most useful thing the fault run found: see the README.
    suite_reaches: bool,
}

const FAULTS: &[Fault] = &[
    Fault {
        what: "the pointer of (d),y no longer wraps in its page in emulation mode",
        from: "| (am == AM_INDY);\n    wire wrap8",
        to: ";\n    wire wrap8",
        caught_by: "lda ($FF),y, emulation, DL = 0",
        files: &[
            "11.e", "31.e", "51.e", "71.e", "91.e", "b1.e", "d1.e", "f1.e",
        ],
        suite_reaches: false,
    },
    Fault {
        what: "the pointer of (d) no longer wraps in its page in emulation mode",
        from: "wire old_ptr = ((am == AM_IND) & (op != OP_PEI)) | (am == AM_INDX)",
        to: "wire old_ptr = (am == AM_INDX)",
        caught_by: "lda ($FF), emulation, DL = 0",
        files: &[
            "12.e", "32.e", "52.e", "72.e", "92.e", "b2.e", "d2.e", "f2.e",
        ],
        suite_reaches: false,
    },
    Fault {
        what: "the pointer of (d,x) no longer wraps in its page in emulation mode",
        from: "wire old_ptr = ((am == AM_IND) & (op != OP_PEI)) | (am == AM_INDX)",
        to: "wire old_ptr = ((am == AM_IND) & (op != OP_PEI))",
        caught_by: "lda ($F0,x), emulation, DL = 0",
        files: &[
            "01.e", "21.e", "41.e", "61.e", "81.e", "a1.e", "c1.e", "e1.e",
        ],
        suite_reaches: true,
    },
    Fault {
        what: "d,x no longer wraps in the direct page in emulation mode",
        from: "wire [15:0] d_addr = (p_e & ~dl_nz) ? {d_r[15:8], d_wrap} : d_sum;",
        to: "wire [15:0] d_addr = d_sum;",
        caught_by: "lda $F0,x, emulation, DL = 0",
        files: &["b5.e", "96.e", "a1.e"],
        suite_reaches: true,
    },
    Fault {
        what: "the pointer of [d] wraps in its page in emulation mode, like (d)",
        from: "wire wrap8  = ptr_st & p_e & ~dl_nz & old_ptr;",
        to: "wire wrap8  = ptr_st & p_e & ~dl_nz;",
        caught_by: "lda [$FF], emulation, DL = 0",
        files: &["a7.e", "b7.e", "d4.e"],
        suite_reaches: true,
    },
    Fault {
        what: "a read-modify-write's modify cycle is internal in emulation mode too",
        from: "S_RMIO: we = p_e;",
        to: "S_RMIO: we = 1'b0;",
        caught_by: "inc $C373,x, emulation",
        files: &["fe.e", "06.e"],
        suite_reaches: true,
    },
    Fault {
        what: "an indexed write spends its extra cycle only when a page is crossed",
        from: "wire        need_fix = (kind != K_READ) | ~p_x | fix_sum[8];",
        to: "wire        need_fix = ~p_x | fix_sum[8];",
        caught_by: "sta $1000,x, eight-bit index, no page crossed",
        files: &["9d.e", "91.e", "fe.n"],
        suite_reaches: true,
    },
    Fault {
        what: "a decimal digit past nine is not corrected when adding",
        from: "u = (t > 6'd9) ? (t + 6'd6) : t;",
        to: "u = t;",
        caught_by: "adc #$46 to $58 with carry, decimal",
        files: &["69.e", "69.n"],
        suite_reaches: true,
    },
    Fault {
        what: "an implied instruction's second cycle claims a valid data address",
        from: "S_IMPL, S_SIO1, S_INT2: addr = {pbr, pc};",
        to: "S_IMPL, S_SIO1, S_INT2: begin addr = {pbr, pc}; vda = 1'b1; end",
        caught_by: "xce with C set, native",
        files: &["ea.n", "48.e"],
        suite_reaches: true,
    },
    Fault {
        what: "a sixteen-bit operand's bytes are taken in the wrong order",
        from: "wire [15:0] mval = w16 ? {din, md[7:0]} : {8'h00, din};",
        to: "wire [15:0] mval = w16 ? {md[7:0], din} : {8'h00, din};",
        caught_by: "lda #$9234, native",
        files: &["a9.n", "ad.n"],
        suite_reaches: true,
    },
    Fault {
        what: "every stack access wraps in page one in emulation mode, the new instructions' too",
        from: "wire stk_page = p_e & (int_st | ~stk_new);",
        to: "wire stk_page = p_e;",
        caught_by: "jsl, emulation, S = $0100",
        files: &["22.e", "ab.e", "6b.e"],
        suite_reaches: true,
    },
    Fault {
        what: "RTI's M and X reach the pins the cycle after the status byte is pulled",
        from: "S_RTIP: begin\n                        s_r <= s_inc;\n                        md[15:8] <= din;",
        to: "S_RTIP: begin\n                        s_r <= s_inc;\n                        md[15:8] <= din;\n                        if (~p_e) begin p_m <= din[5]; p_x <= din[4]; end",
        caught_by: "rti, native",
        files: &["40.n"],
        suite_reaches: true,
    },
    Fault {
        what: "a branch taken across a page costs its extra cycle in native mode too",
        from: "if (p_e & br_cross) nxt = S_BR2;",
        to: "if (br_cross) nxt = S_BR2;",
        caught_by: "bne taken across a page, native",
        files: &["d0.n"],
        suite_reaches: true,
    },
];

/// The RTL with one fault put in, having checked it went in exactly once.
fn with_fault(text: &str, fault: &Fault) -> String {
    assert_eq!(
        text.matches(fault.from).count(),
        1,
        "the line this fault replaces is no longer in the RTL: `{}`",
        fault.from
    );
    text.replace(fault.from, fault.to)
}

#[test]
fn the_committed_vectors_catch_each_deliberate_fault() {
    let Some(text) = rtl_text() else { return };
    for fault in FAULTS {
        let failures = committed_failures(&with_fault(&text, fault));
        assert!(
            failures.iter().any(|f| f.starts_with(fault.caught_by)),
            "with this fault — {} — the case `{}` still passes; what failed: {failures:?}",
            fault.what,
            fault.caught_by
        );
    }
}

/// The same faults against the full suite, to learn how many of its
/// cases reach each one. The counts are printed; what is asserted is
/// only whether there are any, against what [`Fault::suite_reaches`]
/// records — so a later release of the suite that starts reaching the
/// two unreached rules fails here and gets them written down as
/// measured.
#[test]
#[ignore = "needs the SingleStepTests 65816 vectors"]
fn the_singlestep_vectors_catch_each_deliberate_fault() {
    let Some(text) = rtl_text() else { return };
    let Some(root) = vectors() else { return };
    let mut surprises = Vec::new();
    for fault in FAULTS {
        let design = design_from(&with_fault(&text, fault));
        let mut core = Core::new(&design);
        let mut line = String::new();
        let mut total = 0;
        for name in fault.files {
            let path = root.join("v1").join(format!("{name}.json"));
            let result = run_file(&mut core, &path, name);
            let failed = result.cases - result.passed;
            let _ = write!(line, " {name}: {failed} of {}", result.cases);
            total += failed;
        }
        println!("{}\n   fail{line}", fault.what);
        if (total > 0) != fault.suite_reaches {
            surprises.push(format!("{total} cases notice: {}", fault.what));
        }
    }
    assert!(
        surprises.is_empty(),
        "the suite's reach is not what `FAULTS` records: {surprises:#?}"
    );
}

// ---------------------------------------------------------------------------
// A program, on the event simulator
// ---------------------------------------------------------------------------

/// A few bytes of 65C816 machine code with labels: enough to write a
/// program whose branches and addresses are not counted by hand.
#[derive(Default)]
struct Asm {
    org: u32,
    bytes: Vec<u8>,
    labels: BTreeMap<&'static str, u32>,
    /// Offset, label, and whether the fix-up is a branch displacement.
    fixups: Vec<(usize, &'static str, bool)>,
}

impl Asm {
    fn at(org: u32) -> Asm {
        Asm {
            org,
            ..Asm::default()
        }
    }

    fn label(&mut self, name: &'static str) {
        let here = self.org + u32::try_from(self.bytes.len()).expect("small");
        self.labels.insert(name, here);
    }

    /// Opcode and operand bytes, as written.
    fn op(&mut self, bytes: &[u8]) {
        self.bytes.extend_from_slice(bytes);
    }

    /// A branch to a label.
    fn branch(&mut self, opcode: u8, to: &'static str) {
        self.bytes.push(opcode);
        self.fixups.push((self.bytes.len(), to, true));
        self.bytes.push(0);
    }

    /// The image, by address, with every label resolved.
    fn finish(mut self, into: &mut BTreeMap<u32, u8>) -> BTreeMap<&'static str, u32> {
        for (at, name, relative) in &self.fixups {
            let target = i64::from(self.labels[name]);
            assert!(relative, "only branches are fixed up");
            let next = i64::from(self.org) + i64::try_from(*at).expect("small") + 1;
            let delta = i8::try_from(target - next).expect("a branch in range");
            self.bytes[*at] = delta.to_le_bytes()[0];
        }
        for (i, byte) in self.bytes.iter().enumerate() {
            into.insert(self.org + u32::try_from(i).expect("small"), *byte);
        }
        self.labels
    }
}

/// What the block move in bank one copies.
const MESSAGE: &[u8] = b"Hello, 65816!";

/// The program: bank zero's code and handlers, bank one's subroutine and
/// the message, and all the vectors.
fn program() -> (BTreeMap<u32, u8>, BTreeMap<&'static str, u32>) {
    let mut mem = BTreeMap::new();
    let len = u8::try_from(MESSAGE.len() - 1).expect("short");

    let mut a = Asm::at(0x00_8000);
    a.op(&[0x18]); //             clc
    a.op(&[0xFB]); //             xce            ; native mode
    a.op(&[0xC2, 0x30]); //       rep #$30       ; sixteen-bit A, X and Y
    a.op(&[0xA2, 0xFF, 0x1F]); // ldx #$1FFF
    a.op(&[0x9A]); //             txs
    a.op(&[0xA9, 0x00, 0x00]); // lda #$0000
    a.op(&[0x5B]); //             tcd
    a.op(&[0xA2, 0x64, 0x00]); // ldx #100       ; 100 + 99 + ... + 1
    a.label("sum");
    a.op(&[0x86, 0x10]); //       stx $10
    a.op(&[0x18]); //             clc
    a.op(&[0x65, 0x10]); //       adc $10
    a.op(&[0xCA]); //             dex
    a.branch(0xD0, "sum"); //     bne sum
    a.op(&[0x8D, 0x00, 0x20]); // sta $2000      ; 5050 = $13BA
    a.op(&[0xF8]); //             sed
    a.op(&[0x18]); //             clc
    a.op(&[0xA9, 0x99, 0x19]); // lda #$1999
    a.op(&[0x69, 0x01, 0x00]); // adc #$0001     ; decimal: $2000
    a.op(&[0xD8]); //             cld
    a.op(&[0x8D, 0x02, 0x20]); // sta $2002
    a.op(&[0x22, 0x00, 0x90, 0x01]); // jsl $019000
    a.op(&[0x58]); //             cli
    a.label("wait");
    a.op(&[0xCB]); //             wai            ; until the IRQ
    a.label("woke");
    a.op(&[0xE2, 0x20]); //       sep #$20       ; eight-bit A
    a.op(&[0xAD, 0x10, 0x20]); // lda $2010      ; what the IRQ handler counted
    a.op(&[0x8D, 0x04, 0x20]); // sta $2004
    a.op(&[0x38]); //             sec
    a.op(&[0xFB]); //             xce            ; emulation mode again
    a.op(&[0x00, 0xEA]); //       brk, and its padding byte
    a.op(&[0xDB]); //             stp
    let labels = a.finish(&mut mem);

    let mut irq = Asm::at(0x00_8100); // native IRQ
    irq.op(&[0x08]); //           php
    irq.op(&[0xE2, 0x20]); //     sep #$20
    irq.op(&[0xEE, 0x10, 0x20]); // inc $2010
    irq.op(&[0x8D, 0x20, 0x20]); // sta $2020    ; the board drops the line
    irq.op(&[0x28]); //           plp
    irq.op(&[0x40]); //           rti
    irq.finish(&mut mem);

    let mut nmi = Asm::at(0x00_8200); // native NMI
    nmi.op(&[0x08]); //           php
    nmi.op(&[0xE2, 0x20]); //     sep #$20
    nmi.op(&[0xEE, 0x11, 0x20]); // inc $2011
    nmi.op(&[0x28]); //           plp
    nmi.op(&[0x40]); //           rti
    nmi.finish(&mut mem);

    let mut brk = Asm::at(0x00_8300); // emulation IRQ / BRK
    brk.op(&[0xA3, 0x01]); //     lda $01,s      ; the status byte BRK pushed
    brk.op(&[0x8D, 0x05, 0x20]); // sta $2005
    brk.op(&[0x40]); //           rti
    brk.finish(&mut mem);

    let mut sub = Asm::at(0x01_9000);
    sub.op(&[0x8B]); //           phb
    sub.op(&[0xA9, len, 0x00]); // lda #len-1
    sub.op(&[0xA2, 0x00, 0xA0]); // ldx #$A000   ; from 01:A000
    sub.op(&[0xA0, 0x00, 0x01]); // ldy #$0100   ; to   7E:0100
    sub.op(&[0x54, 0x7E, 0x01]); // mvn $01,$7E
    sub.op(&[0xAB]); //           plb
    sub.op(&[0x6B]); //           rtl
    sub.finish(&mut mem);

    for (i, byte) in MESSAGE.iter().enumerate() {
        mem.insert(0x01_A000 + u32::try_from(i).expect("short"), *byte);
    }
    for (vector, target) in [
        (0xFFEA_u32, 0x8200_u16), // native NMI
        (0xFFEE, 0x8100),         // native IRQ
        (0xFFFC, 0x8000),         // RES
        (0xFFFE, 0x8300),         // emulation IRQ / BRK
    ] {
        let [lo, hi] = target.to_le_bytes();
        mem.insert(vector, lo);
        mem.insert(vector + 1, hi);
    }
    // The two counters the handlers increment.
    mem.insert(0x00_2010, 0);
    mem.insert(0x00_2011, 0);
    (mem, labels)
}

/// One bus cycle as the board saw it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Access {
    addr: u32,
    write: bool,
    byte: u8,
    vda: bool,
    vpa: bool,
    vp: bool,
}

/// What a run of the program left behind.
struct Run {
    trace: Vec<Access>,
    mem: BTreeMap<u32, u8>,
    /// Clocks taken, which is more than `trace.len()` when the board
    /// stalls.
    clocks: u64,
    emu_at_end: bool,
    /// The index into `trace` of the first cycle of the NMI's sequence
    /// and of the IRQ's.
    nmi_at: usize,
    irq_at: usize,
}

/// Runs the program to its STP on the event simulator.
///
/// `stall` is a pattern of clocks, repeated: bit 0 holds `rdy` low for
/// that clock and bit 1 holds `ce` low. An NMI edge is given at bus
/// cycle `nmi_cycle`, and the IRQ line is raised once the core is
/// waiting and dropped when the handler writes `$2020`.
fn run_program(design: &Design, stall: &[u8], nmi_cycle: usize) -> Run {
    let (mut mem, _) = program();
    let mut sim = Simulator::new(design, SimOptions::default())
        .unwrap_or_else(|d| panic!("the core cannot be simulated: {} problem(s)", d.len()));
    let top = sim.top_name().to_owned();
    let net = |sim: &Simulator<'_>, what: &str| {
        sim.net(&format!("{top}.{what}"))
            .unwrap_or_else(|| panic!("no net `{what}`"))
    };
    let clk = net(&sim, "clk");
    let rst_n = net(&sim, "rst_n");
    let (ce, rdy) = (net(&sim, "ce"), net(&sim, "rdy"));
    let (addr, dout, din, we) = (
        net(&sim, "addr"),
        net(&sim, "dout"),
        net(&sim, "din"),
        net(&sim, "we"),
    );
    let (vda, vpa, vp) = (net(&sim, "vda"), net(&sim, "vpa"), net(&sim, "vp"));
    let (irq, nmi) = (net(&sim, "irq"), net(&sim, "nmi"));
    let (waiting, stopped, emu) = (net(&sim, "waiting"), net(&sim, "stopped"), net(&sim, "emu"));

    let half = 500;
    let tick = |sim: &mut Simulator<'_>| {
        sim.run_for(half);
        sim.set(clk, bit(true));
        sim.run_for(half);
        sim.set(clk, bit(false));
    };
    // A net that must hold a defined value: the event simulator is
    // four-state, and an `x` on the bus is a finding.
    let value = |sim: &Simulator<'_>, n: NetHandle, what: &str| {
        sim.get(n)
            .to_u64()
            .unwrap_or_else(|| panic!("`{what}` holds x or z"))
    };

    for line in [irq, nmi] {
        sim.set(line, bit(false));
    }
    sim.set(ce, bit(true));
    sim.set(rdy, bit(true));
    sim.set(din, word(8, 0));
    sim.set(clk, bit(false));
    sim.set(rst_n, bit(false));
    sim.run_for(half);
    tick(&mut sim);
    tick(&mut sim);
    sim.set(rst_n, bit(true));

    let mut run = Run {
        trace: Vec::new(),
        mem: BTreeMap::new(),
        clocks: 0,
        emu_at_end: false,
        nmi_at: 0,
        irq_at: 0,
    };
    let mut irq_high = false;
    let mut irq_given = false;
    while value(&sim, stopped, "stopped") == 0 {
        assert!(run.clocks < 200_000, "the program does not reach its STP");
        let pattern = stall[usize::try_from(run.clocks).expect("small") % stall.len()];
        let held = pattern != 0;
        sim.set(rdy, bit(pattern & 1 == 0));
        sim.set(ce, bit(pattern & 2 == 0));

        let is_waiting = value(&sim, waiting, "waiting") != 0;
        if is_waiting && !irq_given {
            irq_high = true;
            irq_given = true;
        }
        sim.set(irq, bit(irq_high));
        // One clock wide, and in the clock that ends the bus cycle, so
        // that a stalled run sees the edge where a free one does.
        sim.set(nmi, bit(!held && run.trace.len() == nmi_cycle));

        let a = u32::try_from(value(&sim, addr, "addr")).expect("24 bits");
        let write = value(&sim, we, "we") != 0;
        let access = Access {
            addr: a,
            write,
            byte: 0,
            vda: value(&sim, vda, "vda") != 0,
            vpa: value(&sim, vpa, "vpa") != 0,
            vp: value(&sim, vp, "vp") != 0,
        };
        let selected = access.vda || access.vpa;
        let byte = if write {
            u8::try_from(value(&sim, dout, "dout")).expect("eight bits")
        } else if selected && run.trace.len() < 5 {
            // The reset sequence reads where it would have pushed.
            mem.get(&a).copied().unwrap_or(OPEN_BUS)
        } else if selected {
            *mem.get(&a)
                .unwrap_or_else(|| panic!("the program read {a:06x}, which nothing wrote"))
        } else {
            OPEN_BUS
        };
        sim.set(din, word(8, u64::from(byte)));
        tick(&mut sim);
        run.clocks += 1;
        if held || is_waiting {
            continue;
        }
        if write && selected {
            mem.insert(a, byte);
            if a == 0x00_2020 {
                irq_high = false;
            }
        }
        if access.vp && run.trace.last().is_some_and(|p: &Access| !p.vp) {
            // The vector's low byte: the sequence began seven cycles
            // back in native mode — two internal, four pushes.
            match a {
                0x00_FFEA => run.nmi_at = run.trace.len() - 6,
                0x00_FFEE => run.irq_at = run.trace.len() - 6,
                _ => {}
            }
        }
        run.trace.push(Access { byte, ..access });
    }
    run.emu_at_end = value(&sim, emu, "emu") != 0;
    run.mem = mem;
    run
}

#[test]
fn a_program_runs_from_reset_to_stp() {
    let Some(text) = rtl_text() else { return };
    let design = design_from(&text);
    let run = run_program(&design, &[0], 400);
    let (_, labels) = program();
    let byte = |a: u32| run.mem.get(&a).copied();

    // The reset sequence: seven cycles, no write, the vector pulled
    // with VP, and the first fetch at what it held.
    let reset = &run.trace[..8];
    assert!(reset[..7].iter().all(|c| !c.write), "RES writes nothing");
    for (cycle, low) in [(2, 0x00), (3, 0xFF), (4, 0xFE)] {
        assert_eq!(reset[cycle].addr, 0x00_0100 | low, "RES walks the stack");
    }
    assert_eq!((reset[5].addr, reset[5].vp), (0x00_FFFC, true));
    assert_eq!((reset[6].addr, reset[6].vp), (0x00_FFFD, true));
    assert_eq!(
        (reset[7].addr, reset[7].vda, reset[7].vpa),
        (0x00_8000, true, true)
    );

    // The answers.
    assert_eq!(
        (byte(0x2000), byte(0x2001)),
        (Some(0xBA), Some(0x13)),
        "the sum to 100"
    );
    assert_eq!(
        (byte(0x2002), byte(0x2003)),
        (Some(0x00), Some(0x20)),
        "1999 + 1, decimal"
    );
    for (i, ch) in MESSAGE.iter().enumerate() {
        let at = 0x7E_0100 + u32::try_from(i).expect("short");
        assert_eq!(byte(at), Some(*ch), "the block move, byte {i}");
    }
    assert_eq!(byte(0x2011), Some(1), "one NMI for one edge");
    assert_eq!(byte(0x2004), Some(1), "one IRQ, taken out of WAI");
    assert_eq!(
        byte(0x2005),
        Some(0x30),
        "BRK in emulation mode pushes bit 4 set"
    );
    assert!(run.emu_at_end, "and it stops in emulation mode");

    // The native interrupt sequence, as the datasheet draws it: a
    // discarded fetch, an internal cycle, PBR, PCH, PCL, P, the vector.
    for (at, vector) in [(run.nmi_at, 0x00_FFEA), (run.irq_at, 0x00_FFEE)] {
        let seq = &run.trace[at..at + 9];
        assert!(seq[0].vda && seq[0].vpa && !seq[0].write, "{seq:x?}");
        assert!(!seq[1].vda && !seq[1].vpa, "{seq:x?}");
        assert_eq!(seq[0].addr, seq[1].addr, "both at the interrupted PC");
        assert!(seq[2..6].iter().all(|c| c.write && c.vda), "{seq:x?}");
        assert_eq!(seq[2].byte, 0x00, "PBR");
        let pushed = u32::from(seq[3].byte) << 8 | u32::from(seq[4].byte);
        assert_eq!(pushed, seq[0].addr, "the interrupted PC is what is pushed");
        assert_eq!((seq[6].addr, seq[6].vp), (vector, true));
        assert_eq!((seq[7].addr, seq[7].vp), (vector + 1, true));
        assert!(seq[8].vda && seq[8].vpa, "then the handler's first fetch");
    }
    // WAI's own address is not what the IRQ pushes: the instruction
    // after it is.
    assert_eq!(run.trace[run.irq_at].addr, labels["woke"]);
}

#[test]
fn stalling_the_bus_changes_no_cycle() {
    let Some(text) = rtl_text() else { return };
    let design = design_from(&text);
    let free = run_program(&design, &[0], 400);
    // `rdy` low two clocks in three, then `ce` low, then both.
    for pattern in [&[1u8, 1, 0][..], &[2, 0][..], &[3, 1, 2, 0, 0][..]] {
        let slow = run_program(&design, pattern, 400);
        assert!(
            slow.clocks > free.clocks,
            "the pattern {pattern:?} stalled nothing"
        );
        assert_eq!(slow.trace.len(), free.trace.len(), "with {pattern:?}");
        assert!(
            slow.trace == free.trace,
            "the bus cycles differ with {pattern:?}"
        );
        assert!(slow.mem == free.mem, "memory differs with {pattern:?}");
    }
}
