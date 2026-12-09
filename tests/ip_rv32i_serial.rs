//! `ip/cpu/rv32i_serial` against its instruction-set model, retirement by
//! retirement.
//!
//! The first of three layers, as for `rv32imac` (`tests/ip_rv32imac.rs`);
//! `tests/ip_rv32i_serial_sw.rs` has the other two (the official
//! architecture tests and compiled C). The model is
//! `tools/rv32imac_model.py` with configuration `""` — RV32I, machine
//! mode only — and the programs are `tools/rv32imac_gen.py`'s RV32I ones
//! (`GenRV32I`), which keep to what both that hart and this core have:
//! no counters, no vectored `mtvec`, no FENCE.I (the generator says why
//! for each). WFI is in, seen through the core's own nets since it has
//! no `sleep` port (`tests/rv32i_serial_bench/mod.rs`).
//!
//! | Test | What it proves |
//! |------|----------------|
//! | `the_corpus_retires_as_the_model_says` | every program in `testdata/ip/rv32i_serial/` retires on the core, built with each `CHUNK` it accepts and `CSR = 1`, exactly the instructions the model says, in order, each with the same pc, instruction bits, next pc, trap and handler flags, mode, source registers and their values, destination and its value, memory address, lanes and data, and `mstatus` / `mepc` / `mcause` / `mtval` afterwards — with no wait states and with random ones on both ports |
//! | `without_csrs_the_plain_programs_still_run` | the core built with `CSR = 0` retires the `i_nocsr_*` programs (no CSR, no trap, no handler) as the model does, the CSR column left out, for each `CHUNK` |
//! | `interrupts_at_random_cycles_change_nothing_but_the_handler` | the `i_async_*` programs with the bench raising an interrupt line at random cycles: outside the handler, the core retires exactly what the model retires with no interrupt at all, and it takes every interrupt raised |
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
//! architecture tests and compiled C are the checks for that. Nor does it
//! see what the programs do not do: the CSRs only `rv32imac` has are
//! never touched, so a serial core that wrongly had them would pass, and
//! WARL fields are written only with values both harts must keep.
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
            if program.kind == "i_async" {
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
        .filter(|(_, p, _)| p.kind != "i_async")
        .map(|(_, _, t)| t.lines().count())
        .sum();
    println!(
        "{records} records compared, at {} widths, twice each",
        chunks.len()
    );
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

/// The interrupt odds for a core: one chance in `per_instruction` times
/// its clocks per instruction, per clock. A serial core spends tens of
/// clocks on an instruction, and odds fixed per clock would interrupt it
/// again before the handler's MRET had let one instruction through.
fn odds(
    design: &reticle::ir::Design,
    program: &Program,
    stalls: u64,
    seed: u64,
    per_instruction: f64,
) -> u64 {
    // Measured under the same wait states as the run it is for.
    let mut bench = bench::new_bench(design, RAM_WORDS, stalls, seed);
    program.load_into(&mut bench);
    bench.run_quiet(LIMIT);
    let cpi = bench.cycles as f64 / bench.records as f64;
    (per_instruction * cpi).round().max(2.0) as u64
}

#[test]
fn interrupts_at_random_cycles_change_nothing_but_the_handler() {
    let Some(sources) = bench::sources() else {
        return;
    };
    let all = bench::corpus();
    let interrupted: Vec<_> = all.iter().filter(|(_, p, _)| p.kind == "i_async").collect();
    assert!(interrupted.len() >= 2, "the corpus has no i_async programs");
    let chunks = bench::chunks(&sources);
    let mut jobs = Vec::new();
    for c in 0..chunks.len() {
        for p in 0..interrupted.len() {
            for run in [(1, 0, 7.0), (2, 2, 10.0), (3, 3, 12.0), (4, 1, 9.0)] {
                jobs.push((c, p, run));
            }
        }
    }
    let results = jobs::map(&jobs, |&(c, p, (seed, stalls, per))| {
        let (chunk, design) = &chunks[c];
        let (name, program, trace) = interrupted[p];
        let expected = OutsideHandler::all(trace.lines());
        let expected: Vec<&str> = expected.iter().map(String::as_str).collect();
        let odds = odds(design, program, stalls, seed, per);
        let mut bench = bench::new_bench(design, RAM_WORDS, stalls, seed);
        bench.random_irq = Some(odds);
        bench.check_contract = true;
        bench.check_dbg = true;
        program.load_into(&mut bench);
        let records = bench.run(LIMIT);
        let mut text = TraceText::default();
        let lines: Vec<String> = records.iter().map(|r| text.line(r)).collect();
        let got = OutsideHandler::all(lines.iter().map(String::as_str));
        let at = format!("{name}, CHUNK = {chunk}, seed {seed}, up to {stalls} wait states");
        if let Some(diff) = bench::first_difference(&expected, &got) {
            return Err(format!("{at}: {diff}"));
        }
        // An interrupt is one record marked as the first of a handler
        // whose `mcause` has its top bit set.
        let taken = records
            .iter()
            .filter(|r| r.intr && r.csrs[2] >> 31 == 1)
            .count() as u64;
        if taken <= 20 {
            return Err(format!("{at}: only {taken} interrupts were taken"));
        }
        if taken + 1 < bench.raised {
            return Err(format!("{at}: {} raised and {taken} taken", bench.raised));
        }
        Ok(format!(
            "{at}: {taken} interrupts over {} instructions, odds 1 in {odds} a clock",
            bench.retired
        ))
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
        .filter(|(_, p, _)| p.kind != "i_async")
        .chain(all.iter().filter(|(_, p, _)| p.kind == "i_async"));
    for (name, program, trace) in ordered {
        let interrupted = program.kind == "i_async";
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
    let kinds = ["i_mix", "i_priv", "i_flow", "i_mem", "i_nocsr"];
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
