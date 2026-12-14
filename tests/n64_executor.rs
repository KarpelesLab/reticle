//! The N64 executor (`tests/n64/`): step 1 of `docs/n64.md` section 6.
//!
//! A test ROM that runs a hundred million instructions is hours on the
//! Python model and most of a day in RTL simulation, so the model is
//! transcribed to Rust, where it is seconds, and a console's memory map is
//! put around it. Two things have to be true of that for it to be worth
//! anything, and they are tested separately:
//!
//! * **the executor is the model.** `tools/vr4300_model.py` is the
//!   specification and the RTL is held to it; a transcription that drifted
//!   would be a third opinion nobody asked for. The committed corpus, and
//!   a larger one the model writes on the spot with every step in it, run
//!   on the executor and must give the model's events, registers and
//!   memory.
//! * **the console around it boots a real ROM.** n64-systemtest (MIT, not
//!   committed: `tools/n64_systemtest_fetch.sh` fetches and builds it) is
//!   booted through its own libdragon boot code and runs to its last line
//!   of text, and its verdict is asserted: which of its tests fail, and
//!   that every one of those needs something this executor says it does
//!   not have.
//!
//! | Test | What it proves |
//! |------|----------------|
//! | `the_executor_runs_the_corpus_as_the_model_does` | every case of `testdata/ip/vr4300_corpus.txt`: the event hash, the registers, HI, LO, the program counter, every word written |
//! | `the_executor_runs_what_the_model_generates_now` | 90 programs the model writes on the spot with `--trace` — its directed ones again and 72 random ones the committed corpus does not have — compared step by step (needs `python3`) |
//! | `the_executor_runs_the_cp1_corpus_as_the_model_does` | every case of `testdata/ip/vr4300_cp1_corpus.txt`, on a processor with CP1: the same, and the CP1 registers and FCSR |
//! | `the_committed_cp1_corpus_is_what_the_model_writes` | that corpus is byte for byte what the model generates now |
//! | `the_executor_runs_the_cp1_vectors_the_model_generates_now` | 4 608 more random CP1 operations from another seed, step by step, and that they reach every cause bit and flag |
//! | `the_executor_runs_the_cache_corpus_as_the_model_does` | every case of `testdata/ip/vr4300_cache_corpus.txt`, on a processor with its caches, memory compared as the caches left it |
//! | `the_committed_cache_corpus_is_what_the_model_writes` | that corpus is byte for byte what the model generates now |
//! | `the_executor_runs_the_cache_vectors_the_model_generates_now` | 52 more random programs out of the caches, step by step |
//! | `the_bus_carries_low_address_bits_and_which_half_of_a_doubleword` | a halfword load from the cartridge at an address ending in 2, and a doubleword store to SP memory, on a program built here |
//! | `the_executor_runs_the_cp1_programs_out_of_the_caches` | CP1 and the caches together, on programs generated for both |
//! | `a_changed_program_does_not_match` | the comparison can fail: one bit of one instruction changed in each of five cases is noticed in all five |
//! | `a_program_built_here_boots_prints_and_copies_by_dma` | with no ROM file at all: a cartridge image assembled in the test boots by the stub's path, prints through the IS-Viewer, copies by PI DMA, checks what it copied and prints its own verdict — and prints the other verdict when the data is wrong |
//! | `the_rsp_runs_a_program_built_here` | with no ROM file: a vector add, a scalar loop and BREAK on the RSP, started and single-stepped through the SP registers |
//! | `the_frame_hash_is_of_the_frame_the_vi_describes` | `Machine::frame_hash` reads the geometry out of the VI registers and hashes exactly those bytes |
//! | `n64_systemtest_runs_to_its_last_line` | the ROM's verdict (skips, saying why, when the ROM is not in the cache) |
//! | `instructions_per_second` (`#[ignore]`) | prints how fast the executor is; never asserted |
//!
//! What none of this catches is said at each test. The one that matters
//! most is about CP1: the model's and the executor's were written by one
//! reader, so the vectors catch a slip between them and not a shared
//! misreading. What stands behind both is n64-systemtest's CP1 tests,
//! which pass on the executor.

mod n64;

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use n64::cpu::{Bus, Cpu, Event};
use n64::machine::Machine;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

// ---------------------------------------------------------------------------
// The corpus
// ---------------------------------------------------------------------------

/// One case of the corpus; `tests/ip_vr4300.rs` reads the same file for
/// the RTL and says what each line is.
#[derive(Default, Clone)]
struct Case {
    name: String,
    image: BTreeMap<u32, u32>,
    pins: BTreeMap<u64, (u8, bool)>,
    steps: u64,
    events: Vec<Event>,
    hash: u64,
    gpr: [u64; 32],
    hi: u64,
    lo: u64,
    pc: u64,
    out: BTreeMap<u32, u32>,
    /// The case runs on a processor with CP1, and ends with these in it.
    fpu: bool,
    fgr: [u64; 32],
    fcsr: u32,
    /// The case runs on a processor with its caches.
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
                let irq = u8::try_from(hex(words[2])).expect("five pins");
                case.pins.insert(dec(words[1]), (irq, words[3] == "1"));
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
            "fcsr" => case.fcsr = word32(hex(words[1])),
            "end" => cases.push(cur.take().expect("a case to end")),
            other => panic!("the corpus has a `{other}` line"),
        }
    }
    assert!(cur.is_none(), "the corpus ends inside a case");
    cases
}

fn committed_corpus() -> Vec<Case> {
    let path = root().join("testdata/ip/vr4300_corpus.txt");
    let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    parse_corpus(&text)
}

/// The model's memory: words by physical address, zero where nothing is.
struct Ram(HashMap<u32, u32>);

impl Bus for Ram {
    fn read(&mut self, pa: u32) -> u32 {
        self.0.get(&(pa & !3)).copied().unwrap_or(0)
    }

    fn write(&mut self, pa: u32, data: u32, be: u8) {
        let mut mask = 0u32;
        for lane in 0..4 {
            if be >> lane & 1 != 0 {
                mask |= 0xFF << (8 * lane);
            }
        }
        let word = self.0.entry(pa).or_insert(0);
        *word = (*word & !mask) | (data & mask);
    }
}

/// FNV-1a over the eight bytes of each value, low byte first, as the model
/// folds its events.
fn fnv(mut h: u64, values: &[u64]) -> u64 {
    for v in values {
        for byte in v.to_le_bytes() {
            h = (h ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01B3);
        }
    }
    h
}

/// Runs one case on the executor as the model ran it — with an FPU only
/// if the case says so, pins as the case gives them — and says how it
/// differs, if it does.
fn run_case(case: &Case) -> Result<(), String> {
    let mut cpu = Cpu::new();
    cpu.fpu = case.fpu;
    cpu.cache = case.cache;
    let mut ram = Ram(case.image.iter().map(|(&a, &w)| (a, w)).collect());
    let mut hash = 0xCBF2_9CE4_8422_2325;
    for step in 0..case.steps {
        if let Some(&(irq, nmi)) = case.pins.get(&step) {
            cpu.irq = irq;
            cpu.nmi |= nmi;
        }
        let event = cpu.step(&mut ram);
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
                "{}: step {step} is {event:x?} on the executor and {want:x?} in the model",
                case.name
            ));
        }
    }
    let mut wrong = Vec::new();
    if hash != case.hash {
        wrong.push(format!(
            "the events hash to {hash:016x}, the model's to {:016x}",
            case.hash
        ));
    }
    for index in 1..32 {
        if cpu.gpr[index] != case.gpr[index] {
            wrong.push(format!(
                "r{index} is {:x}, not {:x}",
                cpu.gpr[index], case.gpr[index]
            ));
        }
    }
    for (name, got, want) in [
        ("HI", cpu.hi, case.hi),
        ("LO", cpu.lo, case.lo),
        ("the program counter", cpu.pc, case.pc),
    ] {
        if got != want {
            wrong.push(format!("{name} is {got:x}, not {want:x}"));
        }
    }
    if case.fpu {
        for index in 0..32 {
            if cpu.cp1.reg[index] != case.fgr[index] {
                wrong.push(format!(
                    "f{index} is {:x}, not {:x}",
                    cpu.cp1.reg[index], case.fgr[index]
                ));
            }
        }
        if cpu.cp1.fcsr != case.fcsr {
            wrong.push(format!("FCSR is {:x}, not {:x}", cpu.cp1.fcsr, case.fcsr));
        }
    }
    for (&addr, &want) in &case.out {
        let got = ram.0.get(&addr).copied().unwrap_or(0);
        if got != want {
            wrong.push(format!("memory at {addr:x} is {got:x}, not {want:x}"));
        }
    }
    let mut extra: Vec<u32> = ram
        .0
        .iter()
        .filter(|&(addr, &got)| {
            case.image.get(addr).copied().unwrap_or(0) != got && !case.out.contains_key(addr)
        })
        .map(|(&addr, _)| addr)
        .collect();
    extra.sort_unstable();
    for addr in extra {
        wrong.push(format!(
            "memory at {addr:x} was written and the model's was not"
        ));
    }
    if wrong.is_empty() {
        Ok(())
    } else {
        Err(format!("{}: {}", case.name, wrong.join("; ")))
    }
}

fn run_all(cases: &[Case]) -> u64 {
    let failures: Vec<String> = cases.iter().filter_map(|c| run_case(c).err()).collect();
    assert!(
        failures.is_empty(),
        "{} of {} cases differ from the model:\n  {}",
        failures.len(),
        cases.len(),
        failures.join("\n  ")
    );
    cases.iter().map(|c| c.steps).sum()
}

/// The transcription is the model, over everything the committed corpus
/// does: 47 programs, the directed ones reaching the TLB, the three modes,
/// every exception and the interrupt pins.
///
/// What it does not catch: anything both got wrong, which is what
/// `the_model_returns_what_consoles_returned` in `tests/ip_vr4300.rs` is
/// for; anything no program does; and CP1, which the corpus runs with no
/// FPU, as the model has none.
#[test]
fn the_executor_runs_the_corpus_as_the_model_does() {
    let cases = committed_corpus();
    assert!(cases.len() >= 40, "only {} cases", cases.len());
    let steps = run_all(&cases);
    println!(
        "{} cases, {steps} steps: the executor and the model agree on every one",
        cases.len()
    );
}

/// The Python interpreter, or `None` with the reason printed.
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

/// The committed corpus is kept small and carries only a hash of each
/// run. Here the model writes its directed programs again, 60 more random
/// ones and 12 that work the TLB, with every step in the file, and the
/// executor has to match step for step — so a difference is named at the
/// instruction it happens on.
///
/// The seed is not the committed corpus's, so the random ones are other
/// programs.
/// It would not catch a difference that needs a directed program to reach
/// (user mode, the 64-bit segments): those are in the committed corpus
/// only.
#[test]
fn the_executor_runs_what_the_model_generates_now() {
    let Some(py) = python() else { return };
    let text = generate(
        py,
        &["--random", "60", "--tlb", "12", "--seed", "64", "--trace"],
        "n64_executor_vectors.txt",
    );
    let cases = parse_corpus(&text);
    let traced: usize = cases.iter().map(|c| c.events.len()).sum();
    assert!(traced > 10_000, "only {traced} steps were traced");
    let steps = run_all(&cases);
    println!("{} cases, {steps} steps compared one by one", cases.len());
}

// ---------------------------------------------------------------------------
// CP1
// ---------------------------------------------------------------------------

fn generate(py: &str, args: &[&str], name: &str) -> String {
    let fresh = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let out = Command::new(py)
        .arg(root().join("tools/vr4300_model.py"))
        .arg("gen")
        .args(args)
        .args(["--out", fresh.to_str().expect("a path")])
        .output()
        .expect("python3 runs");
    assert!(
        out.status.success(),
        "the model does not generate:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    fs::read_to_string(&fresh).expect("what the model wrote")
}

fn committed_cp1_corpus() -> String {
    let path = root().join("testdata/ip/vr4300_cp1_corpus.txt");
    fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        .replace("\r\n", "\n")
}

/// The executor's CP1 is the model's, over the committed CP1 corpus: five
/// directed programs — the moves, loads and stores in both register
/// modes, the branches, FCSR and exceptions fired by writing it, CP1
/// switched off — and eight of 96 random operations each, two of them
/// with `Status.FR` clear. Every operation's FCSR and result are moved
/// to general registers, so they are in the event hash; the CP1
/// registers and FCSR are compared at the end as well.
///
/// What it does not catch: anything the two share. They were written by
/// one reader, the Rust first, and what stands behind both is
/// n64-systemtest's CP1 tests, which the executor passes
/// (`n64_systemtest_runs_to_its_last_line`) and the Python model is too
/// slow to be run on. So a mistake in *transcribing* is caught here, and
/// a mistake in *reading* only where that ROM tests it.
#[test]
fn the_executor_runs_the_cp1_corpus_as_the_model_does() {
    let cases = parse_corpus(&committed_cp1_corpus());
    assert!(cases.len() >= 14, "only {} cases", cases.len());
    assert!(cases.iter().all(|c| c.fpu), "a CP1 case without an FPU");
    let steps = run_all(&cases);
    println!(
        "{} CP1 cases, {steps} steps: the executor and the model agree on every one",
        cases.len()
    );
}

/// A CP1 corpus the model no longer writes would hold the executor, and
/// later the RTL, to stale vectors.
#[test]
fn the_committed_cp1_corpus_is_what_the_model_writes() {
    let Some(py) = python() else { return };
    let written = generate(py, &["--cp1"], "n64_cp1_corpus.txt");
    assert!(
        committed_cp1_corpus() == written,
        "testdata/ip/vr4300_cp1_corpus.txt is not what `tools/vr4300_model.py gen --cp1` \
         writes; run it and commit the result"
    );
}

/// The committed CP1 corpus is 768 random operations. Here the model
/// writes 48 more programs of them from another seed — 4 608 operations
/// — with every step listed, and the executor has to match step for
/// step.
///
/// So that this cannot pass by the vectors being tame, it also looks at
/// what they reached: the FCSR values read back after the operations
/// must between them show every one of the six cause bits and the five
/// flags, and some operations must have trapped.
#[test]
fn the_executor_runs_the_cp1_vectors_the_model_generates_now() {
    let Some(py) = python() else { return };
    let text = generate(
        py,
        &["--cp1", "--random", "48", "--seed", "9", "--trace"],
        "n64_cp1_vectors.txt",
    );
    let cases = parse_corpus(&text);
    let random: Vec<&Case> = cases.iter().filter(|c| c.name.contains("_0")).collect();
    assert_eq!(random.len(), 48);
    // CFC1 always reads into r4 in these programs.
    let mut seen = 0u64;
    let mut traps = 0;
    for case in &random {
        for event in &case.events {
            traps += u32::from(event.trap);
            if !event.trap && event.reg == 4 {
                seen |= event.value;
            }
        }
    }
    assert_eq!(seen & 0x3F07C, 0x3F07C, "causes and flags seen: {seen:x}");
    assert!(traps > 200, "only {traps} operations trapped");
    let steps = run_all(&cases);
    println!(
        "{} CP1 cases, {steps} steps compared one by one, {traps} traps among them",
        cases.len()
    );
}

// ---------------------------------------------------------------------------
// The caches
// ---------------------------------------------------------------------------

fn committed_cache_corpus() -> String {
    let path = root().join("testdata/ip/vr4300_cache_corpus.txt");
    fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        .replace("\r\n", "\n")
}

/// The executor's caches are the model's, over the committed cache
/// corpus: seven directed programs and fourteen random ones, all running
/// out of the caches. Memory at the end is compared as it is — without
/// what the data cache still holds — so a store that reached memory when
/// it should not have, or did not when it should, is a difference.
///
/// Three of the directed cases are the only thing that holds a rule,
/// because n64-systemtest does not notice it broken: that
/// Create_Dirty_Exclusive makes its line dirty, that Hit_Write_Back makes
/// it clean, and that Config.K0 switches kseg0's cache off. Each was
/// broken in the model and changes its case.
///
/// What it does not catch: what the model and the executor share, where
/// the ROM does not test it — those three rules above all, which are the
/// manual's word as one reader took it.
#[test]
fn the_executor_runs_the_cache_corpus_as_the_model_does() {
    let cases = parse_corpus(&committed_cache_corpus());
    assert!(cases.len() >= 20, "only {} cases", cases.len());
    assert!(cases.iter().all(|c| c.cache), "a cache case without caches");
    let steps = run_all(&cases);
    println!(
        "{} cache cases, {steps} steps: the executor and the model agree on every one",
        cases.len()
    );
}

/// A cache corpus the model no longer writes would hold the executor and
/// the RTL to stale vectors.
#[test]
fn the_committed_cache_corpus_is_what_the_model_writes() {
    let Some(py) = python() else { return };
    let written = generate(py, &["--cache"], "n64_cache_corpus.txt");
    assert!(
        committed_cache_corpus() == written,
        "testdata/ip/vr4300_cache_corpus.txt is not what `tools/vr4300_model.py gen --cache` \
         writes; run it and commit the result"
    );
}

/// Forty more random programs and twelve that work the TLB, from another
/// seed, out of the caches, with every step listed.
#[test]
fn the_executor_runs_the_cache_vectors_the_model_generates_now() {
    let Some(py) = python() else { return };
    let args = [
        "--cache", "--random", "40", "--tlb", "12", "--seed", "3", "--trace",
    ];
    let cases = parse_corpus(&generate(py, &args, "n64_cache_vectors.txt"));
    let steps = run_all(&cases);
    println!(
        "{} cache cases, {steps} steps compared one by one",
        cases.len()
    );
}

/// CP1 and the caches together, as the RTL is run with both: the CP1
/// programs generated for a processor that has its caches too.
#[test]
fn the_executor_runs_the_cp1_programs_out_of_the_caches() {
    let Some(py) = python() else { return };
    let args = ["--cp1", "--cached", "--seed", "5", "--trace"];
    let cases = parse_corpus(&generate(py, &args, "n64_cp1_cached.txt"));
    assert!(cases.iter().all(|c| c.fpu && c.cache));
    let steps = run_all(&cases);
    println!("{} CP1 cases out of the caches, {steps} steps", cases.len());
}

/// A comparison that cannot fail proves nothing. One bit of one
/// instruction is changed in each of five cases — the low bit of the
/// immediate of the first ORI or ADDIU in the case's body — and each run
/// has to stop agreeing with what the model recorded for the unchanged
/// program.
///
/// This shows the harness sees a program's behaviour change. It does not
/// show that it would see any particular fault in the executor; the
/// corpus's own directed cases are what stand for that.
#[test]
fn a_changed_program_does_not_match() {
    let cases = committed_corpus();
    let mut tried = 0;
    for name in [
        "sext32_noncanonical",
        "unaligned",
        "delay_slots",
        "tlb_translate",
        "count_compare",
    ] {
        let case = cases
            .iter()
            .find(|c| c.name == name)
            .unwrap_or_else(|| panic!("no case `{name}`"));
        let mut changed = case.clone();
        let at = changed
            .image
            .iter()
            .find(|&(&addr, &w)| (0x1000..0x4000).contains(&addr) && matches!(w >> 26, 9 | 13))
            .map(|(&addr, _)| addr)
            .unwrap_or_else(|| panic!("`{name}` has no ORI or ADDIU in its body"));
        *changed.image.get_mut(&at).expect("it was just found") ^= 1;
        let result = run_case(&changed);
        assert!(
            result.is_err(),
            "`{name}` with the instruction at {at:x} changed still matches"
        );
        tried += 1;
    }
    assert_eq!(tried, 5);
}

// ---------------------------------------------------------------------------
// A cartridge built here
// ---------------------------------------------------------------------------

/// An I-type instruction.
fn op_i(op: u32, rs: u32, rt: u32, imm: u32) -> u32 {
    op << 26 | rs << 21 | rt << 16 | (imm & 0xFFFF)
}

const T0: u32 = 8;
const T1: u32 = 9;
const T2: u32 = 10;
const T3: u32 = 11;
const A0: u32 = 4;
const A1: u32 = 5;
const V0: u32 = 2;

fn lui(rt: u32, imm: u32) -> u32 {
    op_i(15, 0, rt, imm)
}
fn ori(rt: u32, rs: u32, imm: u32) -> u32 {
    op_i(13, rs, rt, imm)
}
fn addiu(rt: u32, rs: u32, imm: u32) -> u32 {
    op_i(9, rs, rt, imm)
}
fn sw(rt: u32, base: u32, off: u32) -> u32 {
    op_i(43, base, rt, off)
}
fn lw(rt: u32, base: u32, off: u32) -> u32 {
    op_i(35, base, rt, off)
}
fn addu(rd: u32, rs: u32, rt: u32) -> u32 {
    rs << 21 | rt << 16 | rd << 11 | 33
}

/// A program as it is assembled: words, and branches to fix up.
#[derive(Default)]
struct Program {
    words: Vec<u32>,
    labels: HashMap<&'static str, usize>,
    fixups: Vec<(usize, &'static str)>,
}

impl Program {
    fn put(&mut self, words: &[u32]) {
        self.words.extend_from_slice(words);
    }

    fn label(&mut self, name: &'static str) {
        self.labels.insert(name, self.words.len());
    }

    /// A branch (`op` 4 BEQ, 5 BNE) to a label, and a NOP in its slot.
    fn branch(&mut self, op: u32, rs: u32, rt: u32, to: &'static str) {
        self.fixups.push((self.words.len(), to));
        self.put(&[op_i(op, rs, rt, 0), 0]);
    }

    /// Loads a 32-bit constant.
    fn li(&mut self, rt: u32, value: u32) {
        self.put(&[lui(rt, value >> 16), ori(rt, rt, value & 0xFFFF)]);
    }

    /// Prints up to eight bytes through the IS-Viewer, whose base is in
    /// `T0`: the text into the buffer at +0x20, its length to +0x14.
    fn print(&mut self, text: &[u8]) {
        assert!(text.len() <= 8);
        let mut bytes = [0u8; 8];
        bytes[..text.len()].copy_from_slice(text);
        for (half, off) in [0x20, 0x24].into_iter().enumerate() {
            let w = u32::from_be_bytes(bytes[4 * half..4 * half + 4].try_into().expect("four"));
            self.li(T1, w);
            self.put(&[sw(T1, T0, off)]);
        }
        let len = u32::try_from(text.len()).expect("eight at most");
        self.put(&[addiu(T1, 0, len), sw(T1, T0, 0x14)]);
    }

    fn finish(mut self) -> Vec<u32> {
        for (at, to) in std::mem::take(&mut self.fixups) {
            // The offset is from the delay slot, in words, as 16 bits of
            // two's complement.
            let to = u32::try_from(self.labels[to]).expect("a short program");
            let from = u32::try_from(at + 1).expect("a short program");
            self.words[at] |= to.wrapping_sub(from) & 0xFFFF;
        }
        self.words
    }
}

/// Where the test's data block is in the cartridge, and how long.
const BLOCK_AT: u32 = 0x2000;
const BLOCK_WORDS: u32 = 16;

/// A cartridge image laid out the historical way — the entry point at
/// offset 8 of the header, the program from offset `0x1000` — whose
/// program prints `boot`, copies the data block to RDRAM at `0010_0000` by
/// PI DMA, adds its sixteen words up, checks the sum against `expect`,
/// that PI raised its interrupt in MI, and that the boot left the memory
/// size at `8000_0318`, and prints `PASS` or `FAIL`.
fn cartridge(block: &[u32], expect: u32) -> Vec<u8> {
    let mut p = Program::default();
    p.put(&[lui(T0, 0xB3FF)]);
    p.print(b"boot\n");
    // The DMA: RDRAM address, cartridge address, length minus one.
    p.put(&[lui(T2, 0xA460), lui(T1, 0x0010), sw(T1, T2, 0)]);
    p.li(T1, 0x1000_0000 + BLOCK_AT);
    p.put(&[
        sw(T1, T2, 4),
        addiu(T1, 0, 4 * BLOCK_WORDS - 1),
        sw(T1, T2, 0xC),
    ]);
    // The sum, through kseg0, with the pointer's increment in the branch's
    // delay slot.
    p.put(&[lui(A0, 0x8010), addiu(A1, 0, BLOCK_WORDS), addiu(V0, 0, 0)]);
    p.label("loop");
    p.put(&[lw(T1, A0, 0), addu(V0, V0, T1), addiu(A1, A1, 0xFFFF)]);
    p.fixups.push((p.words.len(), "loop"));
    p.put(&[op_i(5, A1, 0, 0), addiu(A0, A0, 4)]);
    p.li(T3, expect);
    p.branch(5, V0, T3, "fail");
    // MI_INTERRUPT has PI's bit.
    p.put(&[lui(T2, 0xA430), lw(T1, T2, 8), op_i(12, T1, T1, 0x10)]);
    p.branch(4, T1, 0, "fail");
    // The memory size the boot left.
    p.put(&[lui(T2, 0x8000), lw(T1, T2, 0x318), lui(T3, 0x0080)]);
    p.branch(5, T1, T3, "fail");
    p.print(b"PASS\n");
    p.branch(4, 0, 0, "end");
    p.label("fail");
    p.print(b"FAIL\n");
    p.label("end");
    p.branch(4, 0, 0, "end");
    let code = p.finish();

    let mut rom = vec![0u8; (BLOCK_AT + 4 * BLOCK_WORDS) as usize];
    rom[0..4].copy_from_slice(&0x8037_1240u32.to_be_bytes());
    rom[8..12].copy_from_slice(&0x8000_1000u32.to_be_bytes());
    rom[0x20..0x2E].copy_from_slice(b"reticle test  ");
    for (i, w) in code.iter().enumerate() {
        rom[0x1000 + 4 * i..0x1004 + 4 * i].copy_from_slice(&w.to_be_bytes());
    }
    assert!(0x1000 + 4 * code.len() <= BLOCK_AT as usize);
    for (i, w) in block.iter().enumerate() {
        let at = BLOCK_AT as usize + 4 * i;
        rom[at..at + 4].copy_from_slice(&w.to_be_bytes());
    }
    rom
}

#[test]
fn direct_boot_uses_the_cic_seed_for_the_entry_and_sp_memory() {
    for (seed, adjust) in [(0x3F, 0), (0x78, 0x10_0000), (0x85, 0x20_0000)] {
        let mut rom = cartridge(&[0; BLOCK_WORDS as usize], 0);
        rom[8..12].copy_from_slice(&(0x8000_1000u32 + adjust).to_be_bytes());
        let mut m = Machine::new(&rom);
        m.boot_direct_with_seed(seed);
        assert_eq!(m.cpu.gpr[22], u64::from(seed));
        assert_eq!(m.cpu.pc, 0xFFFF_FFFF_8000_1000);
        assert_eq!(
            m.bus.spmem_word(0x1000),
            if seed == 0x78 { 0x17D7 } else { 0 }
        );
        if seed == 0x78 {
            assert_eq!(m.bus.spmem_word(0), 0xFFFF_FFFF);
        }
        assert!(m.run_until_text("PASS\n", 10_000), "seed {seed:#x}");
    }
}

/// The whole path with nothing fetched: a cartridge image built above is
/// booted by the stub's path (`Machine::boot_direct`: the program copied to
/// the header's entry point, the low-memory words written), prints through
/// the IS-Viewer, copies by PI DMA and judges itself.
///
/// Catches: the boot path not loading or not entering the program; the
/// IS-Viewer, PI's registers and DMA, MI's interrupt register, kseg0 and
/// kseg1 not reaching the same RDRAM; a branch's delay slot. The second
/// run changes one word of the data and must print `FAIL`, so the verdict
/// is the program's and not the test's.
///
/// Does not catch: anything about the other boot path, which needs a ROM
/// with boot code in it; a DMA that is misaligned or longer than a block;
/// an interrupt being *taken*, since the program only reads MI.
#[test]
fn a_program_built_here_boots_prints_and_copies_by_dma() {
    let block: Vec<u32> = (0..BLOCK_WORDS)
        .map(|i| 0x0101_0101u32.wrapping_mul(i + 1) ^ 0x8000_0000)
        .collect();
    let sum = block.iter().fold(0u32, |a, &w| a.wrapping_add(w));

    let mut m = Machine::new(&cartridge(&block, sum));
    m.boot_direct();
    assert_eq!(m.bus.rdram_word(0x308), 0xB000_0000);
    assert!(
        m.run_until_text("PASS\n", 10_000),
        "the program did not print PASS in 10 000 steps; it printed {:?}",
        m.text()
    );
    assert_eq!(m.text(), "boot\nPASS\n");
    assert_eq!(m.bus.unmapped, None, "nothing outside the map was touched");
    for (i, &w) in block.iter().enumerate() {
        let at = 0x0010_0000 + 4 * u32::try_from(i).expect("sixteen");
        assert_eq!(m.bus.rdram_word(at), w, "the DMA's word {i}");
    }
    assert_eq!(
        m.bus.rdram_word(0x0010_0040),
        0,
        "the DMA stopped at its length"
    );
    // The loop is 16 times five instructions; the whole program is small.
    assert!(m.steps() < 400, "{} steps", m.steps());

    // The same program with one data word changed says FAIL.
    let mut wrong = block.clone();
    wrong[7] ^= 0x10;
    let mut m = Machine::new(&cartridge(&wrong, sum));
    m.boot_direct();
    assert!(m.run_until_text("FAIL\n", 10_000), "printed {:?}", m.text());
    assert_eq!(m.text(), "boot\nFAIL\n");
}

/// The two things the bus says of an access that a memory has no use for
/// and two devices have, with nothing fetched: the low bits of a small
/// load's address, by which the cartridge bus answers a halfword load at
/// an address ending in 2 with the halfword two bytes on, and which half
/// of a doubleword store a transfer is, by which SP memory takes only the
/// first. Both are n64-systemtest's (`cart: Read16`, `cart: Read8`,
/// `spmem: SD`), which the pinned ROM holds when it is there; this is
/// the same two rules on a program built here, so that they are held
/// when it is not.
///
/// Catches: the processor not passing either to the bus, or the two
/// devices not looking. Does not catch the rules being wrong — the
/// values here are worked from the ROM's, not measured again — or what
/// any other device does with half a doubleword, which nothing measures.
#[test]
fn the_bus_carries_low_address_bits_and_which_half_of_a_doubleword() {
    let lhu = |rt, base, off| op_i(37, base, rt, off);
    let lbu = |rt, base, off| op_i(36, base, rt, off);
    let sd = |rt, base, off| op_i(63, base, rt, off);
    let mut p = Program::default();
    p.li(T0, 0xB000_0000 + BLOCK_AT);
    p.put(&[
        lhu(T1, T0, 0),
        lhu(T2, T0, 2),
        lhu(T3, T0, 4),
        lbu(A0, T0, 3),
        lw(A1, T0, 0),
    ]);
    // SP memory, then RDRAM, each with a word already where the second
    // half would go.
    p.li(V0, 0xABCD_EF98);
    p.put(&[lui(16, 0xA400), lui(17, 0xA010)]);
    p.li(18, 0x1122_3344);
    p.put(&[sw(18, 16, 4), sw(18, 17, 4), sd(V0, 16, 0), sd(V0, 17, 0)]);
    p.label("end");
    p.branch(4, 0, 0, "end");
    let code = p.finish();

    let mut rom = vec![0u8; BLOCK_AT as usize + 12];
    rom[8..12].copy_from_slice(&0x8000_1000u32.to_be_bytes());
    for (i, w) in code.iter().enumerate() {
        rom[0x1000 + 4 * i..0x1004 + 4 * i].copy_from_slice(&w.to_be_bytes());
    }
    let at = BLOCK_AT as usize;
    rom[at..at + 12].copy_from_slice(&[
        0x01, 0x23, 0x45, 0x67, 0x89, 0xAB, 0xCD, 0xEF, 0x21, 0x43, 0x65, 0x87,
    ]);

    let mut m = Machine::new(&rom);
    m.boot_direct();
    for _ in 0..code.len() + 4 {
        m.step();
    }
    let reg = |r: u32| m.cpu.gpr[r as usize];
    assert_eq!(reg(T1), 0x0123, "a halfword at 0");
    assert_eq!(reg(T2), 0x89AB, "a halfword at 2 is the one at 4");
    assert_eq!(reg(T3), 0x89AB, "a halfword at 4");
    assert_eq!(reg(A0), 0xAB, "a byte at 3 is the one at 5");
    assert_eq!(reg(A1), 0x0123_4567, "a word is the word");
    assert_eq!(
        m.bus.spmem_word(0),
        0xFFFF_FFFF,
        "SP memory took the first half"
    );
    assert_eq!(m.bus.spmem_word(4), 0x1122_3344, "and not the second");
    assert_eq!(m.bus.rdram_word(0x0010_0000), 0xFFFF_FFFF);
    assert_eq!(
        m.bus.rdram_word(0x0010_0004),
        0xABCD_EF98,
        "RDRAM takes both"
    );
}

/// A 64-bit load of an RCP register — the one access the processor's bus
/// could not express before it carried the size. A doubleword is two word
/// transfers; the second is named only by `bus_size` 3 at an address with
/// bit 2 set, and a 32-bit device register answers it. Here MI is read as
/// one doubleword: the low word is MI_VERSION, the constant `0202_0102`,
/// which rides that second transfer, so reading it right is the whole of
/// the fix. Real consoles freeze on this; this one returns defined data
/// and does not stall, and `examples/n64/README.md` says why that is the
/// behaviour chosen.
///
/// Catches: the second transfer of a doubleword not reaching a device, or
/// the device not answering it (the load would then read the wrong half or
/// the model would mark the address unmapped). Does not catch the high
/// word's value, which is MI_MODE at reset and not independently known
/// here — the RTL/executor lockstep (`n64_lockstep`) holds the whole 64
/// bits, both halves, between the two machines and proves the RTL does not
/// hang; this is the half that is independent of either reading.
#[test]
fn a_doubleword_read_of_an_rcp_register_is_defined_and_does_not_hang() {
    let ld = |rt, base, off| op_i(55, base, rt, off);
    let mut p = Program::default();
    p.li(T0, 0xA430_0000); // MI's registers, uncached
    p.put(&[ld(T1, T0, 0)]); // {MI_MODE, MI_VERSION}
    p.label("end");
    p.branch(4, 0, 0, "end");
    let code = p.finish();

    let mut rom = vec![0u8; 0x1000 + 4 * code.len()];
    rom[8..12].copy_from_slice(&0x8000_1000u32.to_be_bytes());
    for (i, w) in code.iter().enumerate() {
        rom[0x1000 + 4 * i..0x1004 + 4 * i].copy_from_slice(&w.to_be_bytes());
    }

    let mut m = Machine::new(&rom);
    m.boot_direct();
    for _ in 0..code.len() + 4 {
        m.step();
    }
    assert_eq!(
        m.cpu.gpr[T1 as usize] & 0xFFFF_FFFF,
        0x0202_0102,
        "the low word of the doubleword is MI_VERSION, read off the second transfer"
    );
    assert_eq!(
        m.bus.unmapped, None,
        "nothing fell off the map: the read did not hang"
    );
}

/// `Machine::frame_hash` is what an RTL scan-out will be compared with, so
/// it must be of the frame the VI registers describe and of nothing else:
/// 16-bit pixels, 320 wide, the height from `VI_V_START` and
/// `VI_Y_SCALE`. The registers are written through the bus as software
/// writes them.
///
/// It checks the hash against an FNV-1a computed here over the same
/// bytes, that a pixel inside the frame changes it and that the bytes
/// just before and after the frame do not. It does not check that this
/// reading of the VI registers is the console's: no ROM here draws a
/// picture with a known hash yet.
#[test]
fn the_frame_hash_is_of_the_frame_the_vi_describes() {
    let mut m = Machine::new(&[]);
    assert_eq!(m.frame_hash(), None, "the VI is blank at power-on");
    let vi = 0x0440_0000;
    m.bus.write(vi, 0x0000_3202, 0xF); // 16-bit pixels
    m.bus.write(vi + 0x04, 0x0020_0000, 0xF); // origin
    m.bus.write(vi + 0x08, 320, 0xF); // width
    m.bus.write(vi + 0x28, 0x0025_01FF, 0xF); // V_START: lines 0x25 to 0x1FF
    m.bus.write(vi + 0x34, 0x400, 0xF); // Y_SCALE 1.0
    let (width, height, bytes) = m.frame_geometry().expect("the VI is on");
    assert_eq!((width, height, bytes), (320, 237, 2));

    let len = width * height * bytes;
    for i in 0..len / 4 {
        m.bus
            .write(0x0020_0000 + 4 * i, i.wrapping_mul(0x9E37_79B9), 0xF);
    }
    let mut want = 0xCBF2_9CE4_8422_2325u64;
    for i in 0..len {
        want = (want ^ u64::from(m.bus.rdram_byte(0x0020_0000 + i)))
            .wrapping_mul(0x0000_0100_0000_01B3);
    }
    let hash = m.frame_hash().expect("the VI is on");
    assert_eq!(hash, want);

    m.bus.write(0x0020_0000 - 4, 0xFFFF_FFFF, 0xF);
    m.bus.write(0x0020_0000 + len, 0xFFFF_FFFF, 0xF);
    assert_eq!(m.frame_hash(), Some(hash), "bytes outside the frame");
    m.bus.write(0x0020_0000 + len - 4, 0x1234_5678, 0xF);
    assert_ne!(m.frame_hash(), Some(hash), "the frame's last pixels");
}

/// The RSP with nothing fetched: a program written here, as words, into
/// IMEM through the bus — two vector loads, a saturating add, a store, a
/// scalar loop, BREAK — is started the way software starts it and must
/// leave the right sums in DMEM, the status register saying halted and
/// broke, and the interrupt it was asked for in MI. Then the same RSP is
/// single-stepped and must run one instruction for each time it is let
/// go.
///
/// Catches: the RSP not running beside the processor's bus at all; IMEM
/// and DMEM not being the memory the bus sees; BREAK's three effects;
/// single step. It is one program: what holds the RSP's operations is
/// n64-systemtest, and this is here so that a machine without the ROM
/// still runs something on it.
#[test]
fn the_rsp_runs_a_program_built_here() {
    let mut m = Machine::new(&[]);
    let (dmem, imem, sp) = (0x0400_0000, 0x0400_1000, 0x0404_0000);
    let a: [u16; 8] = [1, 0x7FFF, 0x8000, 0xFFFF, 100, 0x4000, 0, 0x8001];
    let b: [u16; 8] = [2, 1, 0xFFFF, 1, 0xFF9C, 0x4000, 0, 0x8001];
    for i in 0..4 {
        let pair = |v: &[u16; 8]| u32::from(v[2 * i]) << 16 | u32::from(v[2 * i + 1]);
        let at = 4 * u32::try_from(i).expect("four");
        m.bus.write(dmem + at, pair(&a), 0xF);
        m.bus.write(dmem + 16 + at, pair(&b), 0xF);
    }
    let program = [
        0xC801_2000, // LQV  v1, 0(r0)
        0xC802_2001, // LQV  v2, 16(r0)
        0x4A02_08D0, // VADD v3, v1, v2
        0xE803_2002, // SQV  v3, 32(r0)
        0x2401_0003, // ADDIU r1, r0, 3
        0x2021_FFFF, // ADDI  r1, r1, -1        <- loop
        0x1C20_FFFE, // BGTZ  r1, loop
        0x2042_0005, // ADDI  r2, r2, 5         (the delay slot)
        0xAC02_0030, // SW    r2, 48(r0)
        0x0000_000D, // BREAK
        0x2403_0001, // ADDIU r3, r0, 1         (for the single steps)
        0x2403_0002,
        0x2403_0003,
    ];
    for (i, word) in program.iter().enumerate() {
        m.bus
            .write(imem + 4 * u32::try_from(i).expect("few"), *word, 0xF);
    }
    assert_eq!(m.bus.read(sp + 0x10), 1, "halted at power-on");
    m.bus.write(0x0408_0000, 0, 0xF);
    // Clear HALT, set interrupt-on-break.
    m.bus.write(sp + 0x10, 0x101, 0xF);
    let mut ran = 0;
    while m.step_rsp().is_some() {
        ran += 1;
        assert!(ran < 100, "the RSP does not stop");
    }
    // Four, one, three turns of a three-instruction loop, two more.
    assert_eq!(ran, 4 + 1 + 9 + 2);
    assert_eq!(
        m.bus.read(sp + 0x10),
        0x43,
        "halted, broke, interrupt on break"
    );
    assert_eq!(m.bus.read(0x0430_0008) & 1, 1, "MI has the SP's interrupt");
    assert_eq!(m.bus.read(0x0408_0000), 0x28, "the address after BREAK");
    // The sums, clamped as signed numbers.
    let want: [u16; 8] = [3, 0x7FFF, 0x8000, 0, 0, 0x7FFF, 0, 0x8000];
    for i in 0..4 {
        let got = m.bus.read(dmem + 32 + 4 * u32::try_from(i).expect("four"));
        let pair = u32::from(want[2 * i]) << 16 | u32::from(want[2 * i + 1]);
        assert_eq!(got, pair, "lanes {} and {}", 2 * i, 2 * i + 1);
    }
    assert_eq!(
        m.bus.read(dmem + 48),
        15,
        "the loop ran its slot three times"
    );

    // Single step: each time HALT is cleared, one instruction.
    m.bus.write(sp + 0x10, 0x44, 0xF); // clear BROKE, set single step
    for n in 1..=3u32 {
        m.bus.write(sp + 0x10, 1, 0xF);
        assert!(m.step_rsp().is_some(), "step {n} ran");
        assert!(m.step_rsp().is_none(), "and stopped after one");
        assert_eq!(m.bus.rsp().gpr[3], n);
        assert_eq!(
            m.bus.read(sp + 0x10),
            0x61,
            "halted, single step, int on break"
        );
    }
}

// ---------------------------------------------------------------------------
// n64-systemtest
// ---------------------------------------------------------------------------

/// The commit `tools/n64_systemtest_fetch.sh` fetches.
const SYSTEMTEST_COMMIT: &str = "196f5421173220eb2f63a7a99c64795dc0ea0698";

/// The ROM and whether it is the pinned one, or `None` with the reason
/// printed. `RETICLE_N64_SYSTEMTEST_ROM` names another build.
fn systemtest_rom() -> Option<(Vec<u8>, bool)> {
    if let Ok(path) = std::env::var("RETICLE_N64_SYSTEMTEST_ROM") {
        let rom = fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
        return Some((rom, false));
    }
    let cache = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(|home| PathBuf::from(home).join(".cache"))
        })?;
    let path = cache
        .join("reticle/n64-systemtest")
        .join(SYSTEMTEST_COMMIT)
        .join("n64-systemtest.z64");
    match fs::read(&path) {
        Ok(rom) => Some((rom, true)),
        Err(_) => {
            println!(
                "skipping: {} is not there; tools/n64_systemtest_fetch.sh fetches and \
                 builds it, or RETICLE_N64_SYSTEMTEST_ROM names one",
                path.display()
            );
            None
        }
    }
}

/// Why a test of the ROM's may fail here: what its name starts with, and
/// what the executor lacks. A failure that fits none of these is a
/// failure of this test.
const EXCUSED: [(&str, &str); 0] = [];

/// What the pinned ROM says on this executor: tests run, tests failed.
/// A change that makes more of them pass must lower the second number
/// here, which is the point of pinning it.
const PINNED_VERDICT: (u32, u32) = (3721, 0);

/// n64-systemtest, booted as a ROM through its own libdragon boot code
/// (`Machine::boot_ipl3`), runs to its last line of text, and the verdict
/// it prints is asserted.
///
/// The ROM decides pass or fail itself, test by test, against values
/// measured on consoles; it prints each failure with the test's name and
/// ends with a count. This asserts that the count line is reached, that
/// **every failing test's name is one the table above excuses** — so
/// every test of the processor's arithmetic, exceptions, TLB, CP0,
/// privilege and CP1, of the two caches, of the RSP's scalar core, vector
/// unit, registers and DMA, of the RDP's registers and its list from RDRAM
/// and from DMEM, of PI DMA, of MI's interrupts and of the PIF's and SP's
/// memory passes — and, for the pinned commit, the two totals.
///
/// **The ROM's RDP tests are six, and they are about the registers.**
/// Four of them failed until the executor had an RDP and were excused by
/// the prefix `RDP `; that excuse is gone. They draw one filled rectangle
/// and look at one pixel of it. The ROM's twelve triangle tests are
/// commented out of its list by its authors ("not stable on hardware
/// yet") and do not run; `tests/n64_rdp.rs` says what use is made of them.
///
/// What it does not catch:
/// * a fault in something the ROM does not test, or tests only inside an
///   excused group. For the RSP that is known to include single-stepping
///   and a link taken inside another branch's delay slot: sixteen of its
///   rules were broken one at a time, and the second of those is the one
///   the ROM did not notice (`docs/n64.md` section 10);
/// * the ROM's own mistakes: it is held to consoles by its authors, not
///   by this;
/// * anything of the ROM's `timing`, `cycle` and `cop0hazard` sets, which
///   its default build leaves out;
/// * a console that hangs where this one answers: an access outside the
///   map is remembered (`bus.unmapped`), but the ROM makes one on purpose
///   — its `Loads from 64 bit address (0x90…) (limits)` reads physical
///   `7FFF_FFF8` — so it cannot be asserted absent.
#[test]
fn n64_systemtest_runs_to_its_last_line() {
    let script =
        fs::read_to_string(root().join("tools/n64_systemtest_fetch.sh")).expect("the fetch script");
    assert!(
        script.contains(SYSTEMTEST_COMMIT),
        "the fetch script and this test name different commits"
    );
    let Some((rom, pinned)) = systemtest_rom() else {
        return;
    };
    let mut m = Machine::new(&rom);
    m.boot_ipl3();
    let start = std::time::Instant::now();
    let finished = m.run_until_text("Slowest tests: ", 2_000_000_000);
    let took = start.elapsed().as_secs_f64();
    let text = m.text();
    // For reading a failure in full: the ROM prints far more than a test's
    // output should carry.
    if let Ok(path) = std::env::var("RETICLE_N64_SYSTEMTEST_TEXT") {
        fs::write(&path, &text).unwrap_or_else(|e| panic!("{path}: {e}"));
    }
    assert!(
        finished,
        "the ROM did not reach its last line in {} steps; it ends:\n{}",
        m.steps(),
        &text[text.len().saturating_sub(2000)..]
    );

    // "Finished in 6.15s. Base: Failed 0 of 3721 tests (99% success rate)"
    let verdict = text
        .lines()
        .find(|l| l.starts_with("Finished in "))
        .expect("the line that counts");
    let numbers: Vec<u32> = verdict
        .split("Base: Failed ")
        .nth(1)
        .expect("the base set's count")
        .split_whitespace()
        .filter_map(|w| w.parse().ok())
        .collect();
    let (failed, run) = (numbers[0], numbers[1]);

    // "Test 'NAME' failed: …" or "Test 'NAME' with 'VALUE' failed…".
    let mut by_reason: BTreeMap<&str, u32> = BTreeMap::new();
    let mut unexcused = Vec::new();
    let mut seen = 0;
    for line in text.lines().filter(|l| l.starts_with("Test '")) {
        seen += 1;
        let name = line["Test '".len()..].split('\'').next().unwrap_or("");
        let reason = EXCUSED
            .iter()
            .find(|(prefix, _)| name.starts_with(prefix))
            .map(|&(_, why)| why);
        match reason {
            Some(why) => *by_reason.entry(why).or_default() += 1,
            None => unexcused.push(line.to_owned()),
        }
    }
    println!("{verdict}");
    for (why, n) in &by_reason {
        println!("  {n:4} failed because {why}");
    }
    println!(
        "{} steps in {took:.2} s: {:.1} million instructions a second (printed, not asserted)",
        m.steps(),
        m.steps() as f64 / took / 1e6
    );
    assert!(
        unexcused.is_empty(),
        "{} tests fail that nothing excuses:\n{}",
        unexcused.len(),
        unexcused.join("\n")
    );
    assert_eq!(
        seen, failed,
        "the ROM counts {failed} failures and printed {seen}"
    );
    assert!(run > 3000 && failed < run, "{verdict}");
    if pinned {
        assert_eq!(
            (run, failed),
            PINNED_VERDICT,
            "the pinned ROM's verdict moved; if more passes, lower the number"
        );
    }
}

/// How fast the executor runs. Printed, never asserted: the number is the
/// machine's and its load's as much as the executor's.
#[test]
#[ignore = "a measurement, not a check"]
fn instructions_per_second() {
    // The cartridge built here, which ends in a branch to itself: two
    // instructions out of RDRAM, over and over.
    let mut m = Machine::new(&cartridge(&[0; 16], 1));
    m.boot_direct();
    let n = 50_000_000;
    let start = std::time::Instant::now();
    m.run(n, |_| false);
    let took = start.elapsed().as_secs_f64();
    println!(
        "{n} steps of a two-instruction loop in {took:.2} s: {:.1} million instructions a second",
        n as f64 / took / 1e6
    );
    if let Some((rom, _)) = systemtest_rom() {
        let mut m = Machine::new(&rom);
        m.boot_ipl3();
        let start = std::time::Instant::now();
        m.run_until_text("Slowest tests: ", 2_000_000_000);
        let took = start.elapsed().as_secs_f64();
        println!(
            "n64-systemtest, {} steps in {took:.2} s: {:.1} million instructions a second",
            m.steps(),
            m.steps() as f64 / took / 1e6
        );
    }
}
