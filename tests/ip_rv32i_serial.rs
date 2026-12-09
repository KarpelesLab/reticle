//! `ip/cpu/rv32i_serial` against its instruction-set model, retirement by
//! retirement.
//!
//! The first of three layers, as for `rv32imac` (`tests/ip_rv32imac.rs`);
//! `tests/ip_rv32i_serial_sw.rs` has the other two (the official
//! architecture tests and compiled C). The model is
//! `tools/rv32imac_model.py` with configuration `""` — RV32I, machine
//! mode only — and the programs are `tools/rv32imac_gen.py`'s RV32I ones
//! (`GenRV32I`), which keep to what both that hart and this core have:
//! no counters, no vectored `mtvec` (the generator says why for each).
//! WFI is in, seen through the core's own nets since it has no `sleep`
//! port (`tests/rv32i_serial_bench/mod.rs`), and so is FENCE.I, a no-op
//! in both.
//!
//! | Test | What it proves |
//! |------|----------------|
//! | `the_corpus_retires_as_the_model_says` | every program in `testdata/ip/rv32i_serial/` retires on the core, built with each `CHUNK` it accepts and `CSR = 1`, exactly the instructions the model says, in order, each with the same pc, instruction bits, next pc, trap and handler flags, mode, source registers and their values, destination and its value, memory address, lanes and data, and `mstatus` / `mepc` / `mcause` / `mtval` afterwards — with no wait states and with random ones on both ports |
//! | `without_csrs_the_plain_programs_still_run` | the core built with `CSR = 0` retires the `i_nocsr_*` programs (no CSR, no trap, no handler) as the model does, the CSR column left out, for each `CHUNK` |
//! | `the_corpus_covers_the_list` | the programs that test compares exercise every item of a list (`tests/rv32i_serial_bench/coverage.rs`): every instruction, every trap cause by each of its sources and the three interrupts, every CSR form on every CSR the core has with rd and the source x0 and not, a read and a write of thirty CSRs neither hart has, shifts by 0 and 31, x0 as each class's destination, a source that is the destination, the comparison operands where signed and unsigned order disagree, every load and store width at every byte offset, misaligned ones included; and those records keep three rules of the manual and the README checked without the model (misaligned accesses trap and only they, CSR legality, `mepc`) |
//! | `every_csr_address_traps_as_the_readme_says` | all 4096 CSR numbers, read and written, at each `CHUNK`, trap exactly when the README's list and the manual's read-only convention say, with the right `mcause`, `mtval` and `mepc`; the counters, which the model has and the core does not, included |
//! | `interrupts_at_random_cycles_change_nothing_but_the_handler` | the `i_async*` programs, some of which trap as well, with the bench raising an interrupt line at random clocks — held until taken, dropped again after a few clocks, or raised only while a load or store waits for `dmem_ready`: outside the handler, the core retires exactly what the model retires with no interrupt at all; it takes every line held up, and at every instruction boundary it takes an interrupt exactly when an enabled line is up then (`Boundaries`) |
//! | `an_interrupt_at_every_clock_around_each_trap` | `i_sweep`'s eighteen exceptions, each with a line raised at every clock from the boundary before it to its record, held and dropped: the same two checks, so an interrupt arriving in the clock an exception is found is taken after it, and one up at the boundary before is taken first |
//! | `the_register_ram_is_never_read_where_it_is_written` | no clock reads a register RAM address as it is written, at any `CHUNK`, but the cases `RAM_ALLOWED` lists, and what each such read returned is replaced with garbage without changing the trace |
//! | `the_committed_corpus_is_what_the_generator_writes` | the programs and traces in `testdata/` are byte for byte what the generator and the model write today |
//! | `planted_faults_are_caught` | the comparison is not vacuous: each of a list of one-line faults planted in the RTL makes at least one corpus program fail |
//! | `a_long_random_run_agrees_with_the_model` (`#[ignore]`) | freshly generated programs, a few hundred of them, every kind |
//!
//! What this layer would and would not catch. A serial core has no
//! pipeline to get wrong, so what this looks for is different from
//! `rv32imac`'s: a chunk carried wrongly between clocks (a carry, a
//! borrow, a comparison or a shift that crosses a chunk boundary), state
//! of one instruction leaking into the next, a register written that
//! should not be (x0, a trapped instruction's destination, a load that
//! misaligned), the wrong pc after a trap or MRET, a trap or interrupt
//! taken at the wrong boundary, and every one of those differently at each
//! `CHUNK`. The decoder is held to every opcode the generator emits,
//! illegal ones included. It does **not** catch a misreading of the
//! manual the model's author made, since the model is the reference; the
//! architecture tests and compiled C are the checks for that (and the
//! three rules `the_corpus_covers_the_list` checks are a small second
//! statement of the manual). Nor does it see what the programs do not
//! do: WARL fields are written only with values both harts must keep, and
//! the CSRs only `rv32imac` has are left to
//! `every_csr_address_traps_as_the_readme_says`, which holds them to the
//! README rather than to the model.
//!
//! Every run here also checks the bus contract a cycle at a time, with
//! `rv32imac`'s bench: no request may change when its answer is put on
//! the bus in the same cycle, no request may be withdrawn unanswered or
//! change while it waits, and both addresses are word aligned. The
//! corpus runs check the `dbg_*` ports against the trace too: a
//! `dbg_retire` pulse for each record that did not trap with `dbg_pc` its
//! pc, and a `dbg_trap` pulse for each trap with `dbg_pc` its `mepc`, in
//! order (the core presents the pulse and the record a clock apart).
//!
//! The tests skip, saying so, until `ip/cpu/rv32i_serial/` exists.
//! `RETICLE_RV32I_SERIAL_STANDIN=1` runs them on a stand-in (`rv32imac`
//! as RV32I behind the same ports) instead, which is how the bench itself
//! was proved; the planted faults are the serial core's and skip there.

#![cfg(all(feature = "verilog", feature = "sim"))]
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "bus fields are the width the bus has; the interrupt odds are a rough scale"
)]

#[path = "rv32i_serial_bench/mod.rs"]
mod bench;
#[path = "rv32i_serial_bench/coverage.rs"]
mod coverage;
#[path = "jobs/mod.rs"]
mod jobs;

use std::fs;
use std::process::Command;

use bench::{Bench, OutsideHandler, Program, Serial, TraceText};

/// Words of RAM the corpus programs run in: 64 KiB, the model's default.
const RAM_WORDS: usize = 1 << 14;
/// Clocks no corpus program comes near, at any `CHUNK`, with wait states.
const LIMIT: u64 = 8_000_000;

/// Runs a program and returns the core's trace as text lines.
fn core_trace(
    design: &reticle::ir::Design,
    program: &Program,
    stalls: u64,
    seed: u64,
    no_csrs: bool,
) -> Vec<String> {
    let mut bench = bench::new_bench(design, RAM_WORDS, stalls, seed);
    bench.check_contract = true;
    bench.check_dbg = true;
    program.load_into(&mut bench);
    let records = bench.run(LIMIT);
    let mut text = TraceText::default();
    text.no_csrs = no_csrs;
    records.iter().map(|r| text.line(r)).collect()
}

/// A model trace with the CSR column taken out.
fn without_csrs(trace: &str) -> Vec<String> {
    trace
        .lines()
        .map(|line| {
            line.split(' ')
                .enumerate()
                .filter(|(i, f)| *i < 4 || !f.starts_with('c'))
                .map(|(_, f)| f)
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect()
}

#[test]
fn the_corpus_retires_as_the_model_says() {
    let Some(sources) = bench::sources() else {
        return;
    };
    let all = bench::corpus();
    assert!(all.len() >= 9, "only {} programs in the corpus", all.len());
    let chunks = bench::chunks(&sources);
    // Every program at every width, without and with wait states: one job
    // each, since each is a simulation of its own.
    let mut jobs = Vec::new();
    for (c, _) in chunks.iter().enumerate() {
        for (p, (_, program, _)) in all.iter().enumerate() {
            if interrupted(program) {
                continue;
            }
            for stalls in [0, 3] {
                jobs.push((c, p, stalls));
            }
        }
    }
    let results = jobs::map(&jobs, |&(c, p, stalls)| {
        let (chunk, design) = &chunks[c];
        let (name, program, trace) = &all[p];
        let got = core_trace(design, program, stalls, 0x5EED, false);
        let expected: Vec<&str> = trace.lines().collect();
        bench::first_difference(&expected, &got)
            .map(|diff| format!("{name}, CHUNK = {chunk}, up to {stalls} wait states: {diff}"))
    });
    let failed: Vec<String> = results.into_iter().flatten().collect();
    assert!(failed.is_empty(), "{}", failed.join("\n"));
    let records: usize = all
        .iter()
        .filter(|(_, p, _)| !interrupted(p))
        .map(|(_, _, t)| t.lines().count())
        .sum();
    println!(
        "{records} records compared, at {} widths, twice each",
        chunks.len()
    );
}

/// Whether a program is one the bench interrupts at random, compared with
/// the model outside the handler only.
fn interrupted(program: &Program) -> bool {
    program.kind.starts_with("i_async")
}

#[test]
fn the_corpus_covers_the_list() {
    // The programs `the_corpus_retires_as_the_model_says` compares record
    // for record, at every CHUNK it builds: what their traces exercise is
    // what the core was held to at each of those widths, since its trace
    // has to be the same text.
    let all = bench::corpus();
    let mut cover = coverage::Coverage::default();
    let mut counted = Vec::new();
    for (name, program, trace) in &all {
        if interrupted(program) {
            continue;
        }
        cover.add(name, &coverage::parse(trace));
        counted.push(name.as_str());
    }
    let required = coverage::required();
    let missing = cover.missing();
    for (item, n) in &cover.hits {
        let mark = if required.contains(item) { "*" } else { " " };
        println!("{mark} {n:>6}  {item}");
    }
    println!(
        "{} of {} required items hit (marked *), by {counted:?}; each program is run at every \
         CHUNK the core builds, so this is the coverage at each of them",
        required.len() - missing.len(),
        required.len()
    );
    assert!(
        cover.broken.is_empty(),
        "records that break a rule of the manual or the README:\n{}",
        cover.broken.join("\n")
    );
    assert!(
        missing.is_empty(),
        "{} required items no program exercises:\n{}",
        missing.len(),
        missing.join("\n")
    );
}

#[test]
fn every_csr_address_traps_as_the_readme_says() {
    // All 4096 CSR numbers, each read (CSRRS rd, csr, x0, which writes
    // nothing) and written (CSRRC x0, csr, x2 with x2 = 0: a write, since
    // rs1 is not x0, that changes nothing), at every width. Each must
    // trap, with mcause 2, mtval the instruction and mepc its pc, exactly
    // when the README's CSR list says: the CSR is not on it, or it is
    // written and its address says read only. Held to that list and the
    // manual's address convention, not to the model, so this covers what
    // the corpus cannot: the counters and `mcountinhibit` and the `mhpm*`
    // registers, which the model's hart has and this core does not, and
    // every number either side of each one it has. The read values of the
    // registers that are constants are checked too. **What this would not
    // catch**: a wrong value of a register that is not a constant, or a
    // write that changes a register, since none here does.
    let Some(sources) = bench::sources() else {
        return;
    };
    if bench::standin() {
        println!("skipping: the stand-in has rv32imac's CSRs, not rv32i_serial's");
        return;
    }
    let csr =
        |f3: u32, rd: u32, addr: u32, rs1: u32| addr << 20 | rs1 << 15 | f3 << 12 | rd << 7 | 0x73;
    let mut words = vec![0x0500_006F]; // jal x0, 0x50: past the handler
    words.resize(0x40 / 4, 0x0000_0013);
    // The handler: step over the instruction that trapped.
    words.extend([
        csr(2, 31, 0x341, 0), // csrrs x31, mepc, x0
        0x004F_8F93,          // addi x31, x31, 4
        csr(1, 0, 0x341, 31), // csrrw x0, mepc, x31
        0x3020_0073,          // mret
    ]);
    words.extend([0x0400_0F93, csr(1, 0, 0x305, 31)]); // mtvec = 0x40
    let first = words.len() as u32 * 4;
    for addr in 0..4096 {
        words.push(csr(2, 1, addr, 0));
        words.push(csr(3, 0, addr, 2));
    }
    words.extend([0xF000_0FB7, 0x000F_A023]); // lui x31, 0xF0000; sw x0, 0(x31)
    let program = Program {
        words: words.iter().copied().enumerate().collect(),
        config: String::new(),
        kind: "csr sweep".to_owned(),
    };
    let constants: [(u32, u32); 8] = [
        (0x301, 0x4000_0100),
        (0x305, 0x40),
        (0x310, 0),
        (0xF11, 0),
        (0xF12, 0),
        (0xF13, 0),
        (0xF14, 0),
        (0xF15, 0),
    ];
    let chunks = bench::chunks(&sources);
    let results = jobs::map(&chunks, |(chunk, design)| {
        let mut bench = bench::new_bench(design, RAM_WORDS, 1, 3);
        bench.check_contract = true;
        bench.check_dbg = true;
        program.load_into(&mut bench);
        let records = bench.run(LIMIT);
        let mut wrong = Vec::new();
        let (mut accesses, mut traps) = (0, 0);
        for r in records
            .iter()
            .filter(|r| r.pc >= first && r.insn & 0x7F == 0x73)
        {
            accesses += 1;
            let addr = r.insn >> 20;
            let writes = (r.insn >> 12) & 7 == 3;
            let illegal = coverage::csr_illegal(addr, writes);
            traps += u32::from(r.trap);
            let how = if writes { "written" } else { "read" };
            if r.trap != illegal {
                wrong.push(format!(
                    "CHUNK = {chunk}: CSR {addr:#05x} {how}: trapped {}, the README says {illegal}",
                    r.trap
                ));
            } else if r.trap && (r.csrs[2] != 2 || r.csrs[3] != r.insn || r.csrs[1] != r.pc) {
                wrong.push(format!(
                    "CHUNK = {chunk}: CSR {addr:#05x} {how}: mepc {:#x} mcause {:#x} mtval {:#x}",
                    r.csrs[1], r.csrs[2], r.csrs[3]
                ));
            } else if let Some(&(_, value)) = constants.iter().find(|c| c.0 == addr)
                && !writes
                && r.rdv != value
            {
                wrong.push(format!(
                    "CHUNK = {chunk}: CSR {addr:#05x} reads {:#x}, not {value:#x}",
                    r.rdv
                ));
            }
        }
        if accesses != 8192 {
            wrong.push(format!(
                "CHUNK = {chunk}: {accesses} accesses retired or trapped"
            ));
        }
        (traps, wrong)
    });
    let mut failed = Vec::new();
    for ((chunk, _), (traps, wrong)) in chunks.iter().zip(results) {
        println!("CHUNK = {chunk}: 8192 accesses, {traps} of them illegal instructions");
        failed.extend(wrong.into_iter().take(20));
    }
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}

#[test]
fn without_csrs_the_plain_programs_still_run() {
    let Some(sources) = bench::sources() else {
        return;
    };
    let all = bench::corpus();
    let plain: Vec<_> = all.iter().filter(|(_, p, _)| p.kind == "i_nocsr").collect();
    assert!(plain.len() >= 2, "the corpus has no i_nocsr programs");
    let widths: Vec<u32> = bench::chunks(&sources).iter().map(|(c, _)| *c).collect();
    let mut records = 0;
    for chunk in widths {
        let build = Serial { chunk, csr: false };
        let design = build.design(&sources);
        for (name, program, trace) in &plain {
            let expected = without_csrs(trace);
            let expected: Vec<&str> = expected.iter().map(String::as_str).collect();
            for stalls in [0, 2] {
                let got = core_trace(&design, program, stalls, 0xC5, true);
                if let Some(diff) = bench::first_difference(&expected, &got) {
                    panic!("{name}, {build:?}, up to {stalls} wait states: {diff}");
                }
            }
            records += expected.len();
        }
    }
    println!("{records} records compared with CSR = 0, twice each");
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

/// A program's clocks per record on a core, under some wait states.
fn clocks_per_record(design: &reticle::ir::Design, program: &Program, stalls: u64) -> f64 {
    let mut bench = bench::new_bench(design, RAM_WORDS, stalls, 1);
    program.load_into(&mut bench);
    bench.run_quiet(LIMIT);
    bench.cycles as f64 / bench.records as f64
}

/// The interrupt odds for a core: one chance in `per_instruction` times
/// its clocks per instruction, per clock. A serial core spends tens of
/// clocks on an instruction, and odds fixed per clock would interrupt it
/// again before the handler's MRET had let one instruction through.
fn odds(
    design: &reticle::ir::Design,
    program: &Program,
    stalls: u64,
    _seed: u64,
    per_instruction: f64,
) -> u64 {
    // Measured under the same wait states as the run it is for.
    let cpi = clocks_per_record(design, program, stalls);
    (per_instruction * cpi).round().max(2.0) as u64
}

/// How a run drives the three interrupt lines. Every mode raises one line
/// at a time, and only while none is up; the handler lowers it.
#[derive(Clone, Copy, Debug)]
enum Lines<'a> {
    /// One chance in `odds` a clock; the line stays up until the handler
    /// lowers it.
    Held { odds: u64 },
    /// As `Held`, but the line drops by itself after between one and
    /// `max` clocks if the handler has not lowered it by then: some are
    /// gone before the next instruction boundary, and must not be taken.
    Pulse { odds: u64, max: u64 },
    /// One chance in `odds` a clock, and only in a clock in which a load
    /// or a store is waiting for `dmem_ready` (the bench's wait states are
    /// fixed, so it knows which clock will be answered).
    WhileMemWaits { odds: u64, wait: u64 },
    /// A line raised a fixed number of clocks after each of a list of
    /// records: for each anchor `(pc, from, to)`, `from + k` clocks after
    /// the record with that pc, if that is not past `to`. Held, or
    /// dropped after `hold` clocks.
    Anchored {
        anchors: &'a [(u32, u64, u64)],
        k: u64,
        hold: Option<u64>,
    },
}

/// What a run under [`Lines`] came to.
struct Interrupted {
    records: Vec<bench::Record>,
    raised: u64,
    taken: u64,
    /// Lines raised while a load or store waited.
    during_wait: u64,
    /// Lines that dropped by themselves.
    dropped: u64,
}

/// The highest-priority interrupt among lines (bit 0 software, 1 timer,
/// 2 external), as its `mcause`: external, then software, then timer.
fn cause_of(lines: u32) -> u32 {
    let code = if lines & 4 != 0 {
        11
    } else if lines & 1 != 0 {
        3
    } else {
        7
    };
    0x8000_0000 | code
}

/// The rule for when an interrupt is taken, checked a record at a time
/// against the lines the bench drove.
///
/// The core samples the lines in the clock in which an instruction ends
/// (its README: an interrupt "is taken at the end of an instruction when
/// `mstatus.MIE` and its `mie` bit are set, before the next is fetched"),
/// and the instruction's record comes on the edge that ends that clock —
/// so the lines that count are those the bench drove in the step that
/// returned the record. The model takes an interrupt at the first
/// boundary at which one is pending and enabled; this is the same rule
/// with the time put back. After every record that did not trap: if MIE
/// is set afterwards and an enabled line was up, the next record must be
/// the first of the handler, with that line's `mcause` (the highest
/// priority of those up); if not, the next record must not be a
/// handler's first. A trap's record is not a boundary an interrupt can be
/// taken at, since the trap clears MIE.
///
/// **What this catches**: an interrupt taken when no line was up at the
/// boundary (a line latched after it dropped, say), one not taken when it
/// should have been, one taken in the middle of an instruction, the wrong
/// priority. **What it does not**: anything the record stream does not
/// show; and if the core's record ever came at another clock relative to
/// the end of the instruction, this would need its latency changed.
#[derive(Default)]
struct Boundaries {
    previous: Option<(bench::Record, u32)>,
}

impl Boundaries {
    fn next(&mut self, record: &bench::Record, lines: u32, enabled: u32) -> Result<(), String> {
        if let Some((before, up)) = self.previous.take()
            && !before.trap
        {
            let mie = before.csrs[0] >> 3 & 1 == 1;
            let pending = up & enabled;
            let entry = record.intr;
            if mie && pending != 0 {
                let want = cause_of(pending);
                if !entry || record.csrs[2] != want {
                    return Err(format!(
                        "lines {up:03b} were up when the instruction at {:#x} ended, with MIE \
                         set, but the next record is pc {:#x} with mcause {:#x}, not the \
                         handler with {want:#x}",
                        before.pc, record.pc, record.csrs[2]
                    ));
                }
            } else if entry {
                return Err(format!(
                    "an interrupt (mcause {:#x}) was taken after the instruction at {:#x}, \
                     when lines {up:03b} were up and MIE was {}",
                    record.csrs[2],
                    before.pc,
                    u32::from(mie)
                ));
            }
        }
        self.previous = Some((record.clone(), lines));
        Ok(())
    }
}

/// Runs a loaded bench to its halt with the lines driven as `mode` says,
/// checking every boundary against [`Boundaries`]. `enabled` is the lines
/// `mie` enables throughout (all three in the programs run this way).
fn run_with_lines(
    bench: &mut Bench<'_>,
    mode: Lines<'_>,
    seed: u64,
    enabled: u32,
) -> Result<Interrupted, String> {
    let top = bench.sim().top_name().to_owned();
    let dmem_req = bench
        .sim()
        .net(&format!("{top}.dmem_req"))
        .expect("the core has a dmem_req");
    if let Lines::WhileMemWaits { wait, .. } = mode {
        bench.fixed_wait = Some(wait);
    }
    let mut rng = bench::Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let mut out = Interrupted {
        records: Vec::new(),
        raised: 0,
        taken: 0,
        during_wait: 0,
        dropped: 0,
    };
    let mut boundaries = Boundaries::default();
    let mut left: Option<u64> = None;
    let mut waited = 0;
    // The clock an anchored line is due at, and which line.
    let mut due: Option<(u64, u32)> = None;
    for clock in 1..=LIMIT {
        // `dmem_req` comes out of a flip-flop, so it is this clock's
        // before the bench answers it.
        let asked = bench.sim().get(dmem_req).to_u64() == Some(1);
        waited = if asked { waited + 1 } else { 0 };
        if bench.lines == 0 {
            left = None;
        }
        if let Some(n) = left {
            if n == 0 {
                bench.lines = 0;
                out.dropped += 1;
                left = None;
            } else {
                left = Some(n - 1);
            }
        }
        if bench.lines == 0 {
            let raise = match mode {
                Lines::Held { odds } | Lines::Pulse { odds, .. } => rng.below(odds) == 0,
                Lines::WhileMemWaits { odds, wait } => {
                    asked && waited <= wait && rng.below(odds) == 0
                }
                Lines::Anchored { .. } => due.is_some_and(|(at, _)| at == clock),
            };
            if raise {
                bench.lines = match (mode, due) {
                    (Lines::Anchored { .. }, Some((_, line))) => line,
                    _ => 1 << rng.below(3),
                };
                out.raised += 1;
                if matches!(mode, Lines::WhileMemWaits { .. }) {
                    out.during_wait += 1;
                }
                left = match mode {
                    Lines::Pulse { max, .. } => Some(rng.below(max)),
                    Lines::Anchored { hold, .. } => hold.map(|h| h.saturating_sub(1)),
                    _ => None,
                };
            }
        }
        let driven = bench.lines;
        if let Some(record) = bench.step() {
            boundaries
                .next(&record, driven, enabled)
                .map_err(|why| format!("clock {clock}: {why}"))?;
            if record.intr && record.csrs[2] >> 31 == 1 {
                out.taken += 1;
            }
            if let Lines::Anchored { anchors, k, .. } = mode
                && let Some(i) = anchors.iter().position(|a| a.0 == record.pc)
                && anchors[i].1 + k <= anchors[i].2
            {
                due = Some((clock + anchors[i].1 + k, 1 << ((i as u64 + k) % 3)));
            }
            let last = record.wmask != 0 && record.maddr == bench::DEV_HALT;
            out.records.push(record);
            if last {
                return Ok(out);
            }
        }
    }
    Err(format!("no halt within {LIMIT} clocks"))
}

/// A run's records outside the handler, as they are compared.
fn outside_handler(records: &[bench::Record]) -> Vec<String> {
    let mut text = TraceText::default();
    let lines: Vec<String> = records.iter().map(|r| text.line(r)).collect();
    OutsideHandler::all(lines.iter().map(String::as_str))
}

#[test]
fn interrupts_at_random_cycles_change_nothing_but_the_handler() {
    let Some(sources) = bench::sources() else {
        return;
    };
    let all = bench::corpus();
    let interrupted: Vec<_> = all.iter().filter(|(_, p, _)| interrupted(p)).collect();
    assert!(interrupted.len() >= 2, "the corpus has no i_async programs");
    let chunks = bench::chunks(&sources);
    // Clocks per record of each program at each width, under each number
    // of wait states a run below uses: the odds are scaled by them.
    let stalls_used = [0, 2, 3];
    let mut measure = Vec::new();
    for c in 0..chunks.len() {
        for p in 0..interrupted.len() {
            for s in stalls_used {
                measure.push((c, p, s));
            }
        }
    }
    let cpi: Vec<f64> = jobs::map(&measure, |&(c, p, s)| {
        clocks_per_record(&chunks[c].1, &interrupted[p].1, s)
    });
    let cpi_of = |c: usize, p: usize, s: u64| {
        let at = measure
            .iter()
            .position(|&m| m == (c, p, s))
            .expect("measured");
        cpi[at]
    };
    // (seed, wait states, the mode's name, its odds per instruction).
    let runs: [(u64, u64, &str, f64); 5] = [
        (1, 0, "held", 7.0),
        (2, 2, "held", 10.0),
        (3, 3, "held", 12.0),
        (4, 2, "pulse", 6.0),
        (5, 3, "while a load or store waits", 1.0),
    ];
    let mut jobs = Vec::new();
    for c in 0..chunks.len() {
        for p in 0..interrupted.len() {
            for run in runs {
                jobs.push((c, p, run));
            }
        }
    }
    let results = jobs::map(&jobs, |&(c, p, (seed, stalls, how, per))| {
        let (chunk, design) = &chunks[c];
        let (name, program, trace) = interrupted[p];
        let expected = OutsideHandler::all(trace.lines());
        let expected: Vec<&str> = expected.iter().map(String::as_str).collect();
        let cpi = cpi_of(c, p, stalls);
        let odds = (per * cpi).round().max(2.0) as u64;
        let mode = match how {
            "held" => Lines::Held { odds },
            "pulse" => Lines::Pulse {
                odds,
                max: (2.0 * cpi).round() as u64,
            },
            _ => Lines::WhileMemWaits {
                odds: 12,
                wait: stalls,
            },
        };
        let mut bench = bench::new_bench(design, RAM_WORDS, stalls, seed);
        bench.check_contract = true;
        bench.check_dbg = true;
        program.load_into(&mut bench);
        let at = format!("{name}, CHUNK = {chunk}, {how}, seed {seed}, {stalls} wait states");
        let out =
            run_with_lines(&mut bench, mode, seed, 7).map_err(|why| format!("{at}: {why}"))?;
        let got = outside_handler(&out.records);
        if let Some(diff) = bench::first_difference(&expected, &got) {
            return Err(format!("{at}: {diff}"));
        }
        let floor = match mode {
            Lines::Held { .. } => out.taken >= 50 && out.taken + 1 >= out.raised,
            Lines::Pulse { .. } => out.taken >= 15 && out.raised - out.taken >= 15,
            _ => out.during_wait >= 25 && out.taken + 1 >= out.raised,
        };
        let line = format!(
            "{at}: {} raised, {} taken, {} dropped by themselves, {} while a load or store \
             waited; {} instructions",
            out.raised, out.taken, out.dropped, out.during_wait, bench.retired
        );
        if floor {
            Ok(line)
        } else {
            Err(format!("too few: {line}"))
        }
    });
    let mut failed = Vec::new();
    for result in results {
        match result {
            Ok(line) => println!("{line}"),
            Err(why) => failed.push(why),
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}

#[test]
fn an_interrupt_at_every_clock_around_each_trap() {
    // `i_sweep` has every exception the core takes, once each, two records
    // apart. For each trap, run k raises a line k clocks into a window that
    // runs from the clock in which the instruction before the trapping one
    // ends (the boundary at which a line already up is taken first) to the
    // trap's record — through the fetch, the pass that finds the fault and
    // the two that take it — timed from the record two before the trap,
    // so that one run covers every trap. Each k runs twice: the line held
    // until the handler lowers it, and dropped again after a few clocks.
    // Whichever clock it is, the records outside the handler must be the
    // model's and every boundary must obey `Boundaries`: in particular a
    // line that rises in the clock the exception is found waits for the
    // handler's MRET, since the trap clears MIE, and the exception is
    // taken first, as the privileged manual's priority has it
    // ("synchronous exceptions are of lower priority than all
    // interrupts" is about one boundary: there, the interrupt is taken
    // and the trapping instruction has not run).
    let Some(sources) = bench::sources() else {
        return;
    };
    let all = bench::corpus();
    let Some((_, program, trace)) = all.iter().find(|(n, _, _)| n == "i_sweep") else {
        panic!("the corpus has no i_sweep");
    };
    let expected = OutsideHandler::all(trace.lines());
    let expected: Vec<&str> = expected.iter().map(String::as_str).collect();
    let chunks = bench::chunks(&sources);
    // One wait state on every request, so that loads and stores wait too.
    let wait = 1;
    // From a run with no interrupt: for each trap, the pc of the record two
    // before it, and the window as clocks after that record.
    let anchors: Vec<Vec<(u32, u64, u64)>> = jobs::map(&chunks, |(_, design)| {
        let mut bench = bench::new_bench(design, RAM_WORDS, 0, 1);
        bench.fixed_wait = Some(wait);
        program.load_into(&mut bench);
        let mut seen: Vec<(u32, u64)> = Vec::new();
        let mut out = Vec::new();
        for _ in 0..LIMIT {
            let Some(record) = bench.step() else { continue };
            if record.trap
                && let [.., (pc, two_before), (_, one_before)] = seen[..]
            {
                out.push((pc, one_before - two_before, bench.cycles - two_before));
            }
            if record.wmask != 0 && record.maddr == bench::DEV_HALT {
                break;
            }
            seen.push((record.pc, bench.cycles));
        }
        out
    });
    let mut jobs = Vec::new();
    for (c, list) in anchors.iter().enumerate() {
        let widest = list
            .iter()
            .map(|&(_, from, to)| to - from)
            .max()
            .unwrap_or(0);
        for k in 0..=widest {
            for held in [true, false] {
                jobs.push((c, k, held));
            }
        }
    }
    let results = jobs::map(&jobs, |&(c, k, held)| {
        let (chunk, design) = &chunks[c];
        let n = u64::from(32 / chunk);
        let hold = (!held).then_some(1 + k % (n + 3));
        let mut bench = bench::new_bench(design, RAM_WORDS, 0, 1);
        bench.fixed_wait = Some(wait);
        bench.check_contract = true;
        bench.check_dbg = true;
        program.load_into(&mut bench);
        let at = format!(
            "i_sweep, CHUNK = {chunk}, a line up {k} clocks into each window, hold {hold:?}"
        );
        let mode = Lines::Anchored {
            anchors: &anchors[c],
            k,
            hold,
        };
        let out = run_with_lines(&mut bench, mode, 1, 7).map_err(|why| format!("{at}: {why}"))?;
        if let Some(diff) = bench::first_difference(&expected, &outside_handler(&out.records)) {
            return Err(format!("{at}: {diff}"));
        }
        if held && out.taken != out.raised {
            return Err(format!(
                "{at}: {} raised and {} taken",
                out.raised, out.taken
            ));
        }
        Ok((out.raised, out.taken))
    });
    let mut failed = Vec::new();
    let (mut raised, mut taken) = (0, 0);
    for result in results {
        match result {
            Ok((r, t)) => {
                raised += r;
                taken += t;
            }
            Err(why) => failed.push(why),
        }
    }
    let per_width: Vec<String> = chunks
        .iter()
        .zip(&anchors)
        .map(|((chunk, _), list)| {
            let clocks: u64 = list.iter().map(|&(_, from, to)| to - from + 1).sum();
            format!("CHUNK {chunk}: {} traps, {clocks} clocks", list.len())
        })
        .collect();
    println!(
        "{} runs, half held and half dropped; {}; {raised} lines raised, {taken} interrupts taken",
        jobs.len(),
        per_width.join("; ")
    );
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}

#[test]
fn the_register_ram_is_never_read_where_it_is_written() {
    // Every program at every width, with random wait states, the async
    // ones interrupted at random as well; the checker poisons what each
    // colliding read returned, and the trace is still compared.
    let Some(sources) = bench::sources() else {
        return;
    };
    if bench::standin() {
        println!("skipping: the stand-in has no register RAM of rv32i_serial's");
        return;
    }
    let all = bench::corpus();
    let chunks = bench::chunks(&sources);
    let mut jobs = Vec::new();
    for c in 0..chunks.len() {
        for p in 0..all.len() {
            jobs.push((c, p));
        }
    }
    let results = jobs::map(&jobs, |&(c, p)| {
        let (chunk, design) = &chunks[c];
        let (name, program, trace) = &all[p];
        let at = format!("{name}, CHUNK = {chunk}");
        let mut bench = bench::new_bench(design, RAM_WORDS, 2, 0xC011 + p as u64);
        let found = match bench::RamCollisions::install(&mut bench, true) {
            Ok(found) => found,
            Err(why) => return Err(format!("{at}: {why}")),
        };
        bench.check_contract = true;
        let expected: Vec<String> = if interrupted(program) {
            bench.random_irq = Some(odds(design, program, 2, 7, 4.0));
            OutsideHandler::all(trace.lines())
        } else {
            trace.lines().map(str::to_owned).collect()
        };
        program.load_into(&mut bench);
        let records = bench.run(LIMIT);
        let mut text = TraceText::default();
        let lines: Vec<String> = records.iter().map(|r| text.line(r)).collect();
        let got = if interrupted(program) {
            OutsideHandler::all(lines.iter().map(String::as_str))
        } else {
            lines
        };
        let expected: Vec<&str> = expected.iter().map(String::as_str).collect();
        if let Some(diff) = bench::first_difference(&expected, &got) {
            return Err(format!("{at}, with colliding reads poisoned: {diff}"));
        }
        let found = found.borrow().clone();
        Ok((*chunk, name.clone(), found))
    });
    let mut failed = Vec::new();
    let mut allowed = std::collections::BTreeMap::new();
    for result in results {
        match result {
            Err(why) => failed.push(why),
            Ok((chunk, name, found)) => {
                for hit in found {
                    match hit.allowed {
                        Some(why) => *allowed.entry((why, chunk)).or_insert(0) += 1,
                        None => failed.push(format!(
                            "{name}, CHUNK = {chunk}: clock {}, pc {:#x}: {} reads RAM address \
                             {:#x} as it is written",
                            hit.cycle, hit.pc, hit.port, hit.addr
                        )),
                    }
                }
            }
        }
    }
    for ((why, chunk), n) in &allowed {
        println!("allowed, CHUNK = {chunk}: {n} of {why}");
    }
    println!("{} failures", failed.len());
    failed.truncate(4000);
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}

/// The generator, run as the commands the corpus is made with.
fn generator(py: &str) -> Command {
    let mut command = Command::new(py);
    command
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .arg(bench::root().join("tools/rv32imac_gen.py"));
    command
}

#[test]
fn the_committed_corpus_is_what_the_generator_writes() {
    let Some(py) = bench::python() else { return };
    let scratch = bench::scratch("serial-corpus");
    let out = generator(py)
        .arg("rv32i-corpus")
        .arg(&scratch)
        .output()
        .expect("run the generator");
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
    // The stand-in lives in a directory of its own beside the programs.
    let committed = fs::read_dir(bench::corpus_dir())
        .expect("the corpus")
        .filter(|e| e.as_ref().is_ok_and(|e| e.path().is_file()))
        .count();
    let _ = fs::remove_dir_all(&scratch);
    assert!(
        stale.is_empty(),
        "stale in testdata/ip/rv32i_serial (run `python3 tools/rv32imac_gen.py rv32i-corpus \
         testdata/ip/rv32i_serial`): {stale:?}"
    );
    assert_eq!(
        seen, committed,
        "a file in the corpus the generator does not write"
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

/// One-line mutations of `ip/cpu/rv32i_serial/rtl/rv32i_serial.v`, each
/// a mistake the corpus has to notice at the default `CHUNK`; each must
/// match its file exactly once. They aim at what an RV32I core has to
/// get right whatever its RTL looks like (a carry between chunks, a
/// comparison's signedness, a decode hole, a byte lane, a WARL bit, a
/// trap's cause and value, an interrupt's priority and gating), so that
/// a rewrite for size only needs the texts brought up to date.
const FAULTS: &[Fault] = &[
    Fault {
        name: "SUB adds",
        file: "rv32i_serial.v",
        find: "wire sub_op = is_op & ir[30] & (f3 == 3'b000);",
        replace: "wire sub_op = 1'b0;",
    },
    Fault {
        name: "the ALU's carry is dropped between chunks",
        file: "rv32i_serial.v",
        find: "cy_a <= cout_a;",
        replace: "cy_a <= 1'b0;",
    },
    Fault {
        name: "BLTU and BGEU compare signed",
        file: "rv32i_serial.v",
        find: "wire signed_cmp = is_br ? ~f3[1] : ~f3[0];",
        replace: "wire signed_cmp = is_br ? 1'b1 : ~f3[0];",
    },
    Fault {
        name: "equality looks at the last chunk only",
        file: "rv32i_serial.v",
        find: "eq_q <= (first | eq_q) & eq_now;",
        replace: "eq_q <= eq_now;",
    },
    Fault {
        name: "SRL and SRLI fill with the sign",
        file: "rv32i_serial.v",
        find: "sh_right & sh_arith & prev[C-1]",
        replace: "sh_right & prev[C-1]",
    },
    Fault {
        name: "branch funct3 010 and 011 are legal",
        file: "rv32i_serial.v",
        find: "| (d_is_br & (d_f3[2:1] != 2'b01))",
        replace: "| d_is_br",
    },
    Fault {
        name: "CSRRS and CSRRC with x0 write",
        file: "rv32i_serial.v",
        find: "wire d_csr_wr     = (d_f3[1:0] == 2'b01) | (d_rs1 != 5'd0);",
        replace: "wire d_csr_wr     = 1'b1;",
    },
    Fault {
        name: "JALR keeps bit 0 of its target",
        file: "rv32i_serial.v",
        find: "wire [C-1:0] clr0    = is_jalr & first & ~illegal;",
        replace: "wire [C-1:0] clr0    = 1'b0;",
    },
    Fault {
        name: "SH writes the other half",
        file: "rv32i_serial.v",
        find: "2'b01:   st_be = lo2[1] ? 4'b1100 : 4'b0011;",
        replace: "2'b01:   st_be = lo2[1] ? 4'b0011 : 4'b1100;",
    },
    Fault {
        name: "LB takes byte 2's sign from byte 3",
        file: "rv32i_serial.v",
        find: "(lo2[0] ? dmem_rdata[31] : dmem_rdata[23])",
        replace: "(lo2[0] ? dmem_rdata[31] : dmem_rdata[31])",
    },
    Fault {
        name: "LBU and LHU sign-extend",
        file: "rv32i_serial.v",
        find: "{C{sign_q & ~f3[2] & is_ld}}",
        replace: "{C{sign_q & is_ld}}",
    },
    Fault {
        name: "a write to x0 lands",
        file: "rv32i_serial.v",
        find: "ra_z  <= (a_row == {RB{1'b0}});",
        replace: "ra_z  <= 1'b0;",
    },
    Fault {
        name: "MRET leaves mstatus.MIE alone",
        file: "rv32i_serial.v",
        find: "mie_b  <= mpie_b;",
        replace: "mie_b  <= mie_b;",
    },
    Fault {
        name: "the timer outranks the software interrupt",
        file: "rv32i_serial.v",
        find: "irq_s ? 4'd3 : 4'd7;",
        replace: "irq_m ? 4'd7 : 4'd3;",
    },
    Fault {
        name: "EBREAK's mtval is not its pc",
        file: "rv32i_serial.v",
        find: "(is_ebreak | is_jal | is_br)",
        replace: "(is_jal | is_br)",
    },
    Fault {
        name: "a misaligned branch traps when not taken",
        file: "rv32i_serial.v",
        find: "(is_br & taken_f & ir[8])",
        replace: "(is_br & ir[8])",
    },
    Fault {
        name: "an interrupt ignores mstatus.MIE",
        file: "rv32i_serial.v",
        find: "wire irq_now  = HAS_CSR & mie_b & irq_pend;",
        replace: "wire irq_now  = HAS_CSR & irq_pend;",
    },
    Fault {
        name: "mepc keeps the low bits a CSR write gives it",
        file: "rv32i_serial.v",
        find: "((slot_a == SL_MTVEC) | (slot_a == SL_MEPC))",
        replace: "(slot_a == SL_MTVEC)",
    },
    Fault {
        name: "a write of mcause drops bit 31",
        file: "rv32i_serial.v",
        find: "mc_int  <= addr_q[31];",
        replace: "mc_int  <= 1'b0;",
    },
    // Two the corpus missed until it was held to the coverage list: it
    // had no word access at byte offset 2, and no access to the CSR
    // number after `mconfigptr`.
    Fault {
        name: "LW and SW at byte offset 2 do not trap",
        file: "rv32i_serial.v",
        find: "((f3[1:0] == 2'b10) & (lo2 != 2'b00))",
        replace: "((f3[1:0] == 2'b10) & lo2[0])",
    },
    Fault {
        name: "CSR 0xF16, after mconfigptr, exists",
        file: "rv32i_serial.v",
        find: "& (d_csra[2:0] != 3'd6) ",
        replace: "",
    },
];

/// Faults for the stand-in, `rv32imac`'s own that an RV32I machine-mode
/// build can show (from `tests/ip_rv32imac.rs`): run instead of
/// [`FAULTS`] under `RETICLE_RV32I_SERIAL_STANDIN=1`, they show that this
/// corpus, which is not `rv32imac`'s, still sees a pipeline go wrong.
const STANDIN_FAULTS: &[Fault] = &[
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
        name: "a store under an interrupt still writes",
        file: "rv32imac.v",
        find: "wire m_req   = m_valid & ~m_trap & m_asks;",
        replace: "wire m_req   = m_valid & ~m_exc_any & m_asks;",
    },
];

/// Whether any program in the corpus tells a core built from `sources`
/// from the model, at the default width.
fn corpus_catches(
    sources: &[(String, String)],
    all: &[(String, Program, String)],
) -> Option<String> {
    let design = match Serial::new(bench::DEFAULT_CHUNK).try_design(sources) {
        Ok(design) => design,
        Err(why) => {
            let first = why.lines().next().unwrap_or("").to_owned();
            return Some(format!("it no longer elaborates: {first}"));
        }
    };
    // The programs that run the same way every time first, then the ones
    // the bench interrupts at random.
    let ordered = all
        .iter()
        .filter(|(_, p, _)| !interrupted(p))
        .chain(all.iter().filter(|(_, p, _)| interrupted(p)));
    for (name, program, trace) in ordered {
        let interrupted = interrupted(program);
        let expected: Vec<String> = if interrupted {
            OutsideHandler::all(trace.lines())
        } else {
            trace.lines().map(str::to_owned).collect()
        };
        // A broken core may trip the bench's own checks of the bus; that
        // is a catch too, and it must not take the test down with it.
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut bench = bench::new_bench(&design, RAM_WORDS, 2, 7);
            bench.check_contract = true;
            if interrupted {
                bench.random_irq = Some(200);
            }
            program.load_into(&mut bench);
            first_wrong_record(&mut bench, &expected, interrupted)
        }));
        match outcome {
            Ok(None) => {}
            Ok(Some(how)) => return Some(format!("{name}: {how}")),
            Err(payload) => {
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
    let faults = if bench::standin() {
        println!("on the stand-in: planting rv32imac's faults, not rv32i_serial's");
        STANDIN_FAULTS
    } else {
        FAULTS
    };
    let all = bench::corpus();
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let mut missed = Vec::new();
    // The control: the same procedure on the sources as they are must
    // find nothing, or every "catch" below would mean nothing.
    if let Some(by) = corpus_catches(&sources, &all) {
        missed.push(format!("the unmodified core is reported faulty by {by}"));
    }
    let planted: Vec<Result<Vec<(String, String)>, String>> = faults
        .iter()
        .map(|fault| {
            let mut planted = sources.clone();
            let Some(source) = planted
                .iter_mut()
                .find(|(name, _)| name.ends_with(&format!("/{}", fault.file)))
            else {
                return Err(format!("{}: no file {}", fault.name, fault.file));
            };
            let count = source.1.matches(fault.find).count();
            if count != 1 {
                return Err(format!(
                    "{}: the text to replace occurs {count} times",
                    fault.name
                ));
            }
            source.1 = source.1.replace(fault.find, fault.replace);
            Ok(planted)
        })
        .collect();
    let verdicts = jobs::map(&planted, |planted| match planted {
        Ok(sources) => Ok(corpus_catches(sources, &all)),
        Err(why) => Err(why.clone()),
    });
    std::panic::set_hook(hook);
    for (fault, verdict) in faults.iter().zip(verdicts) {
        match verdict {
            Ok(Some(by)) => println!("{}: caught by {by}", fault.name),
            Ok(None) => missed.push(format!("{}: no program noticed", fault.name)),
            Err(why) => missed.push(why),
        }
    }
    if faults.is_empty() {
        println!("no faults planted yet: only the control ran");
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
    let chunks = bench::chunks(&sources);
    let scratch = bench::scratch("serial-long");
    let count: u64 = std::env::var("RV32I_SERIAL_LONG")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(300);
    let kinds = [
        "i_mix", "i_priv", "i_flow", "i_mem", "i_nocsr", "i_corner", "i_csr",
    ];
    let (mut ran, mut skipped, mut records) = (0, 0, 0);
    for seed in 5000..5000 + count {
        let kind = kinds[(seed % kinds.len() as u64) as usize];
        let (chunk, design) = &chunks[((seed / 5) % chunks.len() as u64) as usize];
        let hex = scratch.join("p.hex");
        let made = generator(py)
            .args(["rv32i-gen", "--seed", &seed.to_string(), "--kind", kind])
            .args(["--size", "250", "-o"])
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
        if !traced.status.success() {
            // A program the model cannot run to its halt is no verdict on
            // the core, but the core must not halt where the model does not.
            let hook = std::panic::take_hook();
            std::panic::set_hook(Box::new(|_| {}));
            let halted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut bench = bench::new_bench(design, RAM_WORDS, 0, seed);
                program.load_into(&mut bench);
                bench.run_quiet(2_000_000);
            }))
            .is_ok();
            std::panic::set_hook(hook);
            assert!(
                !halted,
                "seed {seed}, kind {kind}, CHUNK = {chunk}: the core halts and the model does not"
            );
            skipped += 1;
            continue;
        }
        let trace = String::from_utf8(traced.stdout).expect("text");
        let got = core_trace(design, &program, seed % 4, seed, false);
        let expected: Vec<&str> = trace.lines().collect();
        if let Some(diff) = bench::first_difference(&expected, &got) {
            panic!("seed {seed}, kind {kind}, CHUNK = {chunk}: {diff}");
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
