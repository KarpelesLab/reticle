//! `ip/cpu/rv32imac` against its instruction-set model, retirement by
//! retirement.
//!
//! This is the first of the three layers `ip/cpu/rv32imac/README.md`
//! describes; `tests/ip_rv32imac_sw.rs` has the other two (the official
//! architecture tests and compiled C).
//!
//! | Test | What it proves |
//! |------|----------------|
//! | `the_corpus_retires_as_the_model_says` | every program in `testdata/ip/rv32imac/` retires on the core exactly the instructions `tools/rv32imac_model.py` says, in order, each with the same pc, instruction bits, next pc, trap and handler flags, privilege mode, source registers and their values, destination and its value, memory address, lanes and data, and `mstatus` / `mepc` / `mcause` / `mtval` afterwards — with no wait states, with random ones on both ports, with each branch predictor and with the iterative multiplier |
//! | `interrupts_at_random_cycles_change_nothing_but_the_handler` | the `async_*` programs with the bench raising an interrupt line at random cycles: outside the handler, the core retires exactly what the model retires with no interrupt at all |
//! | `the_committed_corpus_is_what_the_model_writes` | the programs and traces in `testdata/` are byte for byte what the generator and the model write today |
//! | `planted_faults_are_caught` | the comparison is not vacuous: each of a list of one-line faults planted in the RTL makes at least one corpus program fail |
//! | `a_long_random_run_agrees_with_the_model` (`#[ignore]`) | freshly generated programs, a few hundred of them, every configuration |
//!
//! What this layer would and would not catch. It catches the pipeline
//! disagreeing with a machine that has none: forwarding, stalls, flushes,
//! the fetch queue, a trap that is not precise. It catches a decoder
//! slip in either party, since they were written separately and
//! differently (the model matches (mask, match) pairs and executes a
//! compressed instruction from its own fields; the core expands it). It
//! does **not** catch a misreading of the manual that the author made
//! twice, because one person wrote both; the architecture tests, whose
//! expected results come from the RISC-V Sail model, and a C compiler's
//! output are the checks for that. And it only sees what the generator
//! emits: `tools/rv32imac_gen.py` says what that is.
//!
//! Every run here also checks the bus contract a cycle at a time: no
//! request (`imem_req`, `imem_addr`, `dmem_req`, `dmem_addr`, `dmem_we`,
//! `dmem_be`, `dmem_wdata`) may change when its answer (`*_ready`,
//! `*_rdata`) is put on the bus in the same cycle, no request may be
//! withdrawn unanswered or change while it waits, and both addresses are
//! word aligned.
//!
//! Python is needed only to regenerate; the comparison itself reads the
//! committed files, so it runs wherever the crate's tests do.

#![cfg(all(feature = "verilog", feature = "sim"))]
#![allow(
    clippy::cast_possible_truncation,
    reason = "bus fields: every narrowing cast here is the width the bus has"
)]

#[path = "rv32imac_bench/mod.rs"]
mod bench;

use std::collections::BTreeMap;
use std::fs;
use std::process::Command;

use bench::{Bench, Build, Program, TraceText};

/// Words of RAM the corpus programs run in: 64 KiB, the model's default.
const RAM_WORDS: usize = 1 << 14;
/// No corpus program comes near this many cycles.
const LIMIT: u64 = 400_000;

/// The corpus: name, program, model trace.
fn corpus() -> Vec<(String, Program, String)> {
    let dir = bench::corpus_dir();
    let mut names: Vec<String> = fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
        .map(|e| e.expect("a directory entry").path())
        .filter(|p| p.extension().is_some_and(|x| x == "hex"))
        .map(|p| {
            p.file_stem()
                .expect("a name")
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
        .into_iter()
        .map(|name| {
            let program = bench::parse_program(&bench::read_file(&dir.join(format!("{name}.hex"))));
            let trace = bench::read_file(&dir.join(format!("{name}.trace")));
            (name, program, trace)
        })
        .collect()
}

/// Runs a program and returns the core's trace as text lines.
fn core_trace(
    design: &reticle::ir::Design,
    program: &Program,
    stalls: u64,
    seed: u64,
) -> Vec<String> {
    let mut bench = Bench::new(design, RAM_WORDS, stalls, seed);
    bench.check_contract = true;
    program.load_into(&mut bench);
    let records = bench.run(LIMIT);
    let mut text = TraceText::default();
    records.iter().map(|r| text.line(r)).collect()
}

/// Designs by build, elaborated once each.
struct Designs {
    sources: Vec<(String, String)>,
    built: BTreeMap<String, reticle::ir::Design>,
}

impl Designs {
    fn new(sources: Vec<(String, String)>) -> Designs {
        Designs {
            sources,
            built: BTreeMap::new(),
        }
    }

    fn get(&mut self, build: &Build) -> &reticle::ir::Design {
        let key = format!("{build:?}");
        let sources = &self.sources;
        self.built
            .entry(key)
            .or_insert_with(|| build.design(sources))
    }
}

/// The first difference between a program's model trace and the core's,
/// under one build and one stall setting.
fn mismatch(
    designs: &mut Designs,
    build: &Build,
    program: &Program,
    trace: &str,
    stalls: u64,
) -> Option<String> {
    let got = core_trace(designs.get(build), program, stalls, 0x5EED);
    let expected: Vec<&str> = trace.lines().collect();
    bench::first_difference(&expected, &got)
}

#[test]
fn the_corpus_retires_as_the_model_says() {
    let Some(sources) = bench::sources() else {
        return;
    };
    let mut designs = Designs::new(sources);
    let all = corpus();
    assert!(all.len() >= 9, "only {} programs in the corpus", all.len());
    let mut records = 0;
    for (name, program, trace) in &all {
        if program.kind == "async" {
            continue;
        }
        records += trace.lines().count();
        // Every program as built by default, without and with wait states.
        let default = Build::new(&program.config);
        for stalls in [0, 3] {
            if let Some(diff) = mismatch(&mut designs, &default, program, trace, stalls) {
                panic!("{name}, {default:?}, up to {stalls} wait states: {diff}");
            }
        }
        // And under what the model cannot see, which must not show.
        for (pred, fast) in [(0, true), (1, false)] {
            let build = Build {
                branch_pred: pred,
                mul_fast: fast,
                ..Build::new(&program.config)
            };
            if let Some(diff) = mismatch(&mut designs, &build, program, trace, 2) {
                panic!("{name}, {build:?}, up to 2 wait states: {diff}");
            }
        }
    }
    println!("{records} records compared, four runs of each");
}

/// Records outside the trap handler, as text without the CSR column.
/// The handler is everything from the vector table to `start`, which is
/// where the reset jump goes.
fn outside_handler<'a>(lines: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut filter = OutsideHandler::default();
    lines.filter_map(|line| filter.keep(line)).collect()
}

/// [`outside_handler`], a line at a time.
#[derive(Default)]
struct OutsideHandler {
    /// Where the reset jump went: the end of the handler.
    start: Option<u32>,
}

impl OutsideHandler {
    /// The line as it is compared, or `None` for one inside the handler.
    fn keep(&mut self, line: &str) -> Option<String> {
        let mut fields = line.split(' ');
        let pc = u32::from_str_radix(fields.next().expect("a pc"), 16).expect("hex");
        let _insn = fields.next();
        let npc = u32::from_str_radix(fields.next().expect("a next pc"), 16).expect("hex");
        let start = *self.start.get_or_insert(npc);
        if (0x40..start).contains(&pc) {
            return None;
        }
        // Drop the flags' handler mark and the CSR column: an interrupted
        // run differs in both and in nothing else.
        let kept: Vec<String> = line
            .split(' ')
            .enumerate()
            .filter(|(i, f)| *i < 4 || !f.starts_with('c'))
            .map(|(i, f)| {
                if i == 3 {
                    let flags = f.replace('I', "");
                    if flags.is_empty() {
                        "-".to_owned()
                    } else {
                        flags
                    }
                } else {
                    f.to_owned()
                }
            })
            .collect();
        Some(kept.join(" "))
    }
}

/// Runs a program and stops at the first record that is not the model's.
///
/// For a core that may be broken: a fault usually shows within a few
/// hundred instructions, and a core that has gone wrong may never reach
/// its halt, so waiting for the whole trace would spend the cycle limit
/// on every fault.
fn first_wrong_record(
    bench: &mut Bench<'_>,
    expected: &[String],
    outside_handler_only: bool,
) -> Option<String> {
    let mut text = TraceText::default();
    let mut filter = OutsideHandler::default();
    let mut at = 0;
    for _ in 0..LIMIT {
        let Some(record) = bench.step() else { continue };
        let last = record.wmask != 0 && record.maddr == bench::DEV_HALT;
        let line = text.line(&record);
        let line = if outside_handler_only {
            filter.keep(&line)
        } else {
            Some(line)
        };
        if let Some(line) = line {
            match expected.get(at) {
                Some(want) if *want == line => at += 1,
                Some(_) => return Some(format!("record {at} differs")),
                None => return Some(format!("record {at} is past the end of the model's trace")),
            }
        }
        if last {
            return (at != expected.len())
                .then(|| format!("halts after {at} of {} records", expected.len()));
        }
    }
    Some(format!("does not finish ({at} records in)"))
}

#[test]
fn interrupts_at_random_cycles_change_nothing_but_the_handler() {
    let Some(sources) = bench::sources() else {
        return;
    };
    let mut designs = Designs::new(sources);
    let mut ran = 0;
    for (name, program, trace) in &corpus() {
        if program.kind != "async" {
            continue;
        }
        ran += 1;
        let expected = outside_handler(trace.lines());
        let expected: Vec<&str> = expected.iter().map(String::as_str).collect();
        for (seed, stalls, odds) in [(1, 0, 9), (2, 2, 14), (3, 3, 40), (4, 1, 12)] {
            let build = Build::new(&program.config);
            let mut bench = Bench::new(designs.get(&build), RAM_WORDS, stalls, seed);
            bench.random_irq = Some(odds);
            bench.check_contract = true;
            program.load_into(&mut bench);
            let records = bench.run(LIMIT);
            let mut text = TraceText::default();
            let lines: Vec<String> = records.iter().map(|r| text.line(r)).collect();
            let got = outside_handler(lines.iter().map(String::as_str));
            if let Some(diff) = bench::first_difference(&expected, &got) {
                panic!("{name}, seed {seed}, up to {stalls} wait states: {diff}");
            }
            // An interrupt is one record marked as the first of a handler
            // whose `mcause` has its top bit set.
            let taken = records
                .iter()
                .filter(|r| r.intr && r.csrs[2] >> 31 == 1)
                .count() as u64;
            assert!(taken > 20, "{name}: only {taken} interrupts were taken");
            assert!(
                taken + 1 >= bench.raised,
                "{name}: {} raised and {taken} taken",
                bench.raised
            );
            println!(
                "{name} seed {seed}: {taken} interrupts over {} instructions",
                bench.retired
            );
        }
    }
    assert!(ran >= 2, "the corpus has no async programs");
}

#[test]
fn the_committed_corpus_is_what_the_model_writes() {
    let Some(py) = bench::python() else { return };
    let scratch = bench::scratch("corpus");
    let out = Command::new(py)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .arg(bench::root().join("tools/rv32imac_model.py"))
        .arg("corpus")
        .arg(&scratch)
        .output()
        .expect("run the model");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let mut stale = Vec::new();
    let mut seen = 0;
    for entry in fs::read_dir(&scratch).expect("the scratch directory") {
        let made = entry.expect("an entry").path();
        let name = made.file_name().expect("a name");
        let committed = bench::corpus_dir().join(name);
        seen += 1;
        if fs::read(&made).ok() != fs::read(&committed).ok() {
            stale.push(name.to_string_lossy().into_owned());
        }
    }
    let committed = fs::read_dir(bench::corpus_dir())
        .expect("the corpus")
        .count();
    let _ = fs::remove_dir_all(&scratch);
    assert!(
        stale.is_empty(),
        "stale in testdata/ip/rv32imac (run `python3 tools/rv32imac_model.py corpus \
         testdata/ip/rv32imac`): {stale:?}"
    );
    assert_eq!(
        seen, committed,
        "a file in the corpus the model does not write"
    );
}

/// A fault to plant: a name, the text to find in a source, and what to
/// put there instead.
struct Fault {
    name: &'static str,
    file: &'static str,
    find: &'static str,
    replace: &'static str,
}

const FAULTS: &[Fault] = &[
    Fault {
        name: "forwarding prefers W over M",
        file: "rv32imac.v",
        find: "                     : x_fw1_m ? m_result\n                     : x_fw1_w ? w_result",
        replace: "                     : x_fw1_w ? w_result\n                     : x_fw1_m ? m_result",
    },
    Fault {
        name: "no load-use stall",
        file: "rv32imac.v",
        find: "wire x_ready = ~((x_fw1_m | x_fw2_m) & m_late);",
        replace: "wire x_ready = 1'b1;",
    },
    Fault {
        name: "a write landing with the register read is lost",
        file: "rv32imac.v",
        find: "wire byp_d2 = rf_we & (w_rd == d_rs2);",
        replace: "wire byp_d2 = 1'b0;",
    },
    Fault {
        name: "mepc of an interrupted instruction is the one after it",
        file: "rv32imac.v",
        find: "                mepc_r        <= m_pc;",
        replace: "                mepc_r        <= m_irq ? m_npc : m_pc;",
    },
    Fault {
        name: "a compressed instruction is four bytes to the link register",
        file: "rv32imac.v",
        find: "wire [30:0] x_pc_next = x_pc + (x_c ? 31'd1 : 31'd2);",
        replace: "wire [30:0] x_pc_next = x_pc + 31'd2;",
    },
    Fault {
        name: "C.JAL offset bits 9:8 swapped",
        file: "rv32imac_expand.v",
        find: "{{10{c[12]}}, c[8], c[10:9], c[6]",
        replace: "{{10{c[12]}}, c[8], c[9], c[10], c[6]",
    },
    Fault {
        name: "a fetch outstanding at a redirect is kept",
        file: "rv32imac.v",
        find: "if (redirect) bus_stale <= 1'b1;",
        replace: "if (redirect) bus_stale <= 1'b0;",
    },
    Fault {
        name: "a mispredicted branch is not corrected",
        file: "rv32imac.v",
        find: "((x_branch & (x_taken != x_pred))",
        replace: "((x_branch & x_taken & ~x_pred)",
    },
    Fault {
        name: "SC.W succeeds without a reservation",
        file: "rv32imac.v",
        find: "wire sc_ok   = resv_v & (resv_addr == m_result[31:2]);",
        replace: "wire sc_ok   = 1'b1;",
    },
    Fault {
        name: "division by zero negates the quotient",
        file: "rv32imac_muldiv.v",
        find: "neg_q <= (a_neg ^ b_neg) & (b != 32'd0);",
        replace: "neg_q <= (a_neg ^ b_neg);",
    },
    Fault {
        name: "MRET leaves MPP alone",
        file: "rv32imac.v",
        find: "                mstatus_mpp_r <= ~has_u;",
        replace: "                mstatus_mpp_r <= mstatus_mpp_r;",
    },
    Fault {
        name: "a store under an interrupt still writes",
        file: "rv32imac.v",
        find: "wire m_req   = m_valid & ~m_trap & m_asks;",
        replace: "wire m_req   = m_valid & ~m_exc_any & m_asks;",
    },
    Fault {
        name: "user mode may read machine CSRs",
        file: "rv32imac.v",
        find: "                     | (~priv_m & ~csr_user_ok);",
        replace: "                     ;",
    },
];

/// Whether any program in the corpus tells a core built from `sources`
/// from the model.
fn corpus_catches(
    sources: Vec<(String, String)>,
    all: &[(String, Program, String)],
) -> Option<String> {
    let mut designs = Designs::new(sources);
    // The programs that run the same way every time first, then the two
    // the bench interrupts at random.
    let ordered = all
        .iter()
        .filter(|(_, p, _)| p.kind != "async")
        .chain(all.iter().filter(|(_, p, _)| p.kind == "async"));
    for (name, program, trace) in ordered {
        let build = Build::new(&program.config);
        let design = designs.get(&build);
        let interrupted = program.kind == "async";
        let expected: Vec<String> = if interrupted {
            outside_handler(trace.lines())
        } else {
            trace.lines().map(str::to_owned).collect()
        };
        // A broken core may trip the bench's own checks of the bus; that
        // is a catch too, and it must not take the test down with it.
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut bench = Bench::new(design, RAM_WORDS, 2, 7);
            bench.check_contract = true;
            if interrupted {
                bench.random_irq = Some(9);
            }
            program.load_into(&mut bench);
            first_wrong_record(&mut bench, &expected, interrupted)
        }));
        match outcome {
            Ok(None) => {}
            Ok(Some(how)) => return Some(format!("{name}: {how}")),
            Err(payload) => {
                // The bench's own complaint, which is an assertion's
                // message: its first line says which check it was.
                let why = payload
                    .downcast_ref::<String>()
                    .map(String::as_str)
                    .or_else(|| payload.downcast_ref::<&str>().copied())
                    .unwrap_or("a panic");
                let why = why.lines().next().unwrap_or(why);
                return Some(format!("{name}: the bench stops it: {why}"));
            }
        }
    }
    None
}

#[test]
fn planted_faults_are_caught() {
    let Some(sources) = bench::sources() else {
        return;
    };
    let all = corpus();
    // Quiet the panics of the runs that are meant to fail.
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let mut missed = Vec::new();
    let mut report = Vec::new();
    // The control: the same procedure on the sources as they are must
    // find nothing, or every "catch" below would mean nothing.
    if let Some(by) = corpus_catches(sources.clone(), &all) {
        missed.push(format!("the unmodified core is reported faulty by {by}"));
    }
    for fault in FAULTS {
        let mut planted = sources.clone();
        let source = planted
            .iter_mut()
            .find(|(name, _)| name.ends_with(&format!("/{}", fault.file)))
            .expect("the file");
        let count = source.1.matches(fault.find).count();
        if count != 1 {
            missed.push(format!(
                "{}: the text to replace occurs {count} times",
                fault.name
            ));
            continue;
        }
        source.1 = source.1.replace(fault.find, fault.replace);
        match corpus_catches(planted, &all) {
            Some(by) => report.push(format!("{}: caught by {by}", fault.name)),
            None => missed.push(format!("{}: no program noticed", fault.name)),
        }
    }
    std::panic::set_hook(hook);
    for line in &report {
        println!("{line}");
    }
    assert!(
        missed.is_empty(),
        "faults the corpus does not catch:\n{}",
        missed.join("\n")
    );
}

#[test]
#[ignore = "a few hundred generated programs; minutes"]
fn a_long_random_run_agrees_with_the_model() {
    let Some(sources) = bench::sources() else {
        return;
    };
    let Some(py) = bench::python() else { return };
    let mut designs = Designs::new(sources);
    let scratch = bench::scratch("long");
    let count: u64 = std::env::var("RV32IMAC_LONG")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(300);
    let configs = ["macu", "macu", "macu", "", "mc", "zau", "c", "mu", "ac"];
    let kinds = ["mix", "priv", "flow", "mem"];
    let (mut ran, mut skipped, mut records) = (0, 0, 0);
    for seed in 1000..1000 + count {
        let config = configs[(seed % configs.len() as u64) as usize];
        let kind = kinds[((seed / 9) % kinds.len() as u64) as usize];
        let hex = scratch.join("p.hex");
        let made = Command::new(py)
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .arg(bench::root().join("tools/rv32imac_model.py"))
            .args(["gen", "--seed", &seed.to_string(), "--kind", kind])
            .args(["--config", config, "--size", "250", "-o"])
            .arg(&hex)
            .output()
            .expect("run the generator");
        assert!(
            made.status.success(),
            "{}",
            String::from_utf8_lossy(&made.stderr)
        );
        let traced = Command::new(py)
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .arg(bench::root().join("tools/rv32imac_model.py"))
            .arg("trace")
            .arg(&hex)
            .output()
            .expect("run the model");
        let program = bench::parse_program(&bench::read_file(&hex));
        let build = Build {
            branch_pred: (seed % 3) as u32,
            mul_fast: seed % 2 == 0,
            ..Build::new(&program.config)
        };
        if !traced.status.success() {
            // The generator made a program the model cannot run to its
            // halt (a random word that turned out to be a jump into
            // nowhere, say). That is no verdict on the core, but it must
            // not hide one either: the core may not halt where the model
            // runs away, and the program is counted.
            let design = designs.get(&build);
            let hook = std::panic::take_hook();
            std::panic::set_hook(Box::new(|_| {}));
            let halted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut bench = Bench::new(design, RAM_WORDS, 0, seed);
                program.load_into(&mut bench);
                bench.run_quiet(100_000);
            }))
            .is_ok();
            std::panic::set_hook(hook);
            assert!(
                !halted,
                "seed {seed}, kind {kind}, {build:?}: the core halts and the model does not"
            );
            skipped += 1;
            continue;
        }
        let trace = String::from_utf8(traced.stdout).expect("text");
        let got = core_trace(designs.get(&build), &program, seed % 4, seed);
        let expected: Vec<&str> = trace.lines().collect();
        if let Some(diff) = bench::first_difference(&expected, &got) {
            panic!("seed {seed}, kind {kind}, {build:?}: {diff}");
        }
        ran += 1;
        records += expected.len();
        if (ran + skipped) % 25 == 0 {
            println!("... {ran} programs agree, {skipped} unusable");
        }
    }
    let _ = fs::remove_dir_all(&scratch);
    println!("{ran} programs, {records} records, {skipped} the model could not run");
    assert!(
        skipped * 10 <= count,
        "{skipped} of {count} programs were unusable"
    );
}
