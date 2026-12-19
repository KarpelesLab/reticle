//! `ip/cpu/rv64imac` against `tools/rv64imac_model.py`, retirement by
//! retirement.
//!
//! The two were written separately from the same manuals, each without
//! reading the other, so this is the first check of the core's S mode,
//! delegation, interrupts and Sv39 by something its author did not write.
//! `ip/cpu/rv64imac/README.md` ("How it was checked", layer 3) records
//! every disagreement it found and which side the manual says was wrong.
//!
//! | Test | What it proves |
//! |------|----------------|
//! | `the_corpus_retires_as_the_model_says` | every Svade program in `testdata/ip/rv64imac_model/` retires on the core exactly the records the model wrote, in order: pc, instruction bits, next pc, trap and handler flags, privilege mode, source registers and their values, destination and its value, virtual and physical address, byte lanes and data of every access, and `mstatus` / `mepc` / `mcause` / `mtval` / `sepc` / `scause` / `stval` / `satp` after each — with no wait states, with random ones on both ports, with each branch predictor, with the iterative multiplier and with one-entry TLBs |
//! | `interrupts_at_random_cycles_change_nothing_but_the_handler` | the `async_*` programs with the bench raising one of the four interrupt lines at random cycles: outside the handler, the core retires exactly what the model retires with no interrupt at all |
//! | `planted_faults_are_caught` | the comparison is not vacuous: each of a list of one-line faults planted in the RTL makes some corpus program fail, after the unmodified core passes the same procedure |
//! | `a_long_random_run_agrees_with_the_model` (`#[ignore]`) | freshly generated Svade programs, every kind and configuration, against the model run on them there and then |
//!
//! That the committed programs and traces are what the model and the
//! generator write today is `tests/rv64imac_model.rs`'s
//! `the_committed_corpus_is_what_the_model_writes`, which this relies on.
//!
//! What this would catch: the pipeline disagreeing with a machine that has
//! none (forwarding, stalls, flushes, the fetch queue, a trap that is not
//! precise); the TLBs or the walker disagreeing with a model that has
//! neither, under every page-table change the generator makes; and any
//! reading of the privileged manual that the two authors did not share.
//! What it would not: a reading they did share, which is why every
//! disagreement was settled from the manual rather than by moving one side
//! to the other; anything the generator does not emit
//! (`tools/rv64imac_gen.py` says what it does); `cycle`, which the model
//! does not count; and the model's unrestricted `hw` A/D policy (A updated
//! on fetches), which the core does not implement — its `full_vm_hw`
//! program is skipped here and says so. The `svadu` A/D policy, which the
//! core does implement (`SVADU=1`), is compared through `full_vm_svadu`.
//!
//! Every run also checks the bus contract a cycle at a time, as the
//! other two `rv64imac` tests do.
//!
//! Python is needed only to generate; the comparison reads the committed
//! files.

#![cfg(all(feature = "verilog", feature = "sim"))]

#[path = "rv64imac_bench/mod.rs"]
mod bench;
#[path = "jobs/mod.rs"]
mod jobs;

use std::collections::BTreeMap;
use std::fs;
use std::process::Command;

use bench::{Bench, Build, Program, TraceText};

/// No corpus program comes near this many cycles.
const LIMIT: u64 = 600_000;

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

/// Designs by build, elaborated once each.
struct Designs {
    built: BTreeMap<String, reticle::ir::Design>,
}

impl Designs {
    /// Every build in `builds`, elaborated.
    fn new(sources: &[(String, String)], builds: &[Build]) -> Designs {
        let mut wanted: Vec<Build> = Vec::new();
        for build in builds {
            if !wanted
                .iter()
                .any(|b| format!("{b:?}") == format!("{build:?}"))
            {
                wanted.push(build.clone());
            }
        }
        let designs = jobs::map(&wanted, |build| build.design(sources));
        Designs {
            built: wanted
                .iter()
                .map(|b| format!("{b:?}"))
                .zip(designs)
                .collect(),
        }
    }

    fn get(&self, build: &Build) -> &reticle::ir::Design {
        &self.built[&format!("{build:?}")]
    }
}

/// Runs a program on a core and returns its trace as text lines; a run
/// that does not halt returns what it retired, which then differs.
fn core_trace(
    design: &reticle::ir::Design,
    program: &Program,
    stalls: u64,
    seed: u64,
) -> Vec<String> {
    let mut bench = program.bench(design, stalls, seed);
    bench.check_contract = true;
    let records = bench.run(LIMIT).unwrap_or_else(|partial| partial);
    let mut text = TraceText::default();
    records.iter().map(|r| text.line(r)).collect()
}

/// The builds a deterministic program is compared on, and the wait
/// states for each: as built by default without and with wait states,
/// then under what the model cannot see.
fn variants(default: Build) -> Vec<(Build, u64)> {
    vec![
        (default.clone(), 0),
        (default.clone(), 3),
        (
            Build {
                branch_pred: 0,
                mul_fast: false,
                tlb_bits: 0,
                ..default.clone()
            },
            2,
        ),
        (
            Build {
                branch_pred: 1,
                ..default.clone()
            },
            2,
        ),
        // The write-through I- and D-caches, which the model cannot see: a
        // cached build must retire exactly the same records. Run under random
        // wait states, where the cache changes how many cycles each access
        // takes but nothing about the values. The model's platform puts its
        // devices at `0x1000_0000`, which is the core's default device
        // window, so MMIO bypasses the D-cache without any extra parameter.
        (
            Build {
                icache: true,
                dcache: true,
                ..default
            },
            3,
        ),
    ]
}

/// Whether the core can run a program: Svade (SVADU=0) or Svadu
/// (SVADU=1). The `hw` A/D policy (unconditional hardware update, a
/// failing SC setting no A/D) is skipped: the core's Svadu is gated by
/// `menvcfg.ADUE`, and its walker sets A/D for an SC before it fails.
fn runnable(name: &str, program: &Program) -> bool {
    if program.ad == "svade" || program.ad == "svadu" {
        return true;
    }
    println!(
        "{name}: skipped, written for unrestricted hardware A/D update (ad={}), which the core \
         does not do (it is Svade, or Svadu gated by menvcfg.ADUE)",
        program.ad
    );
    false
}

/// The build for a program: Svadu when its A/D policy asks for it, the PMP
/// regions and triggers its header named, and Sstc and Zkr when its header
/// asked.
fn build_for(p: &Program) -> Build {
    Build {
        svadu: p.ad == "svadu",
        pmp: p.pmp,
        sstc: p.sstc,
        triggers: p.triggers,
        zkr: p.zkr,
        ..Build::new(&p.config)
    }
}

#[test]
fn the_corpus_retires_as_the_model_says() {
    let Some(sources) = bench::sources() else {
        return;
    };
    let all = corpus();
    let runs: Vec<(usize, Build, u64)> = all
        .iter()
        .enumerate()
        .filter(|(_, (name, p, _))| p.kind != "async" && runnable(name, p))
        .flat_map(|(i, (_, p, _))| {
            // An access fault is invisible through the optional caches (they
            // have no bus-error path), so the `af` programs — which raise
            // them — are not compared on the cache build.
            let af = p.kind == "af";
            variants(build_for(p))
                .into_iter()
                .filter(move |(b, _)| !(af && b.icache))
                .map(move |(b, s)| (i, b, s))
        })
        .collect();
    let builds: Vec<Build> = runs.iter().map(|(_, b, _)| b.clone()).collect();
    let designs = Designs::new(&sources, &builds);
    let results = jobs::map(&runs, |(i, build, stalls)| {
        let (_, program, trace) = &all[*i];
        let got = core_trace(designs.get(build), program, *stalls, 0x5EED);
        let expected: Vec<&str> = trace.lines().collect();
        bench::first_difference(&expected, &got)
    });
    let mut failures = Vec::new();
    let mut programs = std::collections::BTreeSet::new();
    let mut records = 0;
    for ((i, build, stalls), diff) in runs.iter().zip(results) {
        let (name, _, trace) = &all[*i];
        if programs.insert(*i) {
            records += trace.lines().count();
        }
        if let Some(diff) = diff {
            failures.push(format!(
                "{name}, {build:?}, up to {stalls} wait states: {diff}"
            ));
        }
    }
    println!(
        "{} programs, {records} records, each compared under {} builds and wait states",
        programs.len(),
        variants(Build::new("")).len()
    );
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    assert!(programs.len() >= 10, "only {} programs ran", programs.len());
}

/// Records outside the trap handlers, as text without the CSR groups and
/// the handler flag. The handlers are everything from the vector tables
/// at 0x40 to `start`, which is where the reset jump goes.
fn outside_handler<'a>(lines: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut filter = OutsideHandler::default();
    lines.filter_map(|line| filter.keep(line)).collect()
}

/// [`outside_handler`], a line at a time.
#[derive(Default)]
struct OutsideHandler {
    /// Where the reset jump went: the end of the handlers.
    start: Option<u64>,
}

impl OutsideHandler {
    /// The line as it is compared, or `None` for one inside a handler.
    fn keep(&mut self, line: &str) -> Option<String> {
        let mut fields = line.split(' ');
        let pc = u64::from_str_radix(fields.next().expect("a pc"), 16).expect("hex");
        let _insn = fields.next();
        let npc = u64::from_str_radix(fields.next().expect("a next pc"), 16).expect("hex");
        let start = *self.start.get_or_insert(npc);
        if (0x40..start).contains(&pc) {
            return None;
        }
        // An interrupted run differs in the handler flag, the CSRs, and
        // in nothing else.
        let kept: Vec<String> = line
            .split(' ')
            .enumerate()
            .filter(|(i, f)| {
                *i < 4 || !(f.starts_with('c') || f.starts_with('s') || f.starts_with('v'))
            })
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

#[test]
fn interrupts_at_random_cycles_change_nothing_but_the_handler() {
    let Some(sources) = bench::sources() else {
        return;
    };
    let all: Vec<(String, Program, String)> = corpus()
        .into_iter()
        .filter(|(_, p, _)| p.kind == "async")
        .collect();
    assert!(
        all.len() >= 2,
        "the corpus has fewer than two async programs"
    );
    let runs: Vec<(usize, u64, u64, u64)> = (0..all.len())
        .flat_map(|i| {
            [(1, 0, 9), (2, 2, 14), (3, 3, 40), (4, 1, 12)]
                .map(|(seed, s, odds)| (i, seed, s, odds))
        })
        .collect();
    let builds: Vec<Build> = all.iter().map(|(_, p, _)| Build::new(&p.config)).collect();
    let designs = Designs::new(&sources, &builds);
    let results = jobs::map(&runs, |(i, seed, stalls, odds)| {
        let (name, program, trace) = &all[*i];
        let expected = outside_handler(trace.lines());
        let expected: Vec<&str> = expected.iter().map(String::as_str).collect();
        let mut bench = program.bench(designs.get(&Build::new(&program.config)), *stalls, *seed);
        bench.random_irq = Some(*odds);
        bench.check_contract = true;
        let records = bench.run(LIMIT).unwrap_or_else(|partial| partial);
        let mut text = TraceText::default();
        let lines: Vec<String> = records.iter().map(|r| text.line(r)).collect();
        let got = outside_handler(lines.iter().map(String::as_str));
        if let Some(diff) = bench::first_difference(&expected, &got) {
            let tail = lines[lines.len().saturating_sub(12)..].join("\n        ");
            return Err(format!(
                "{name}, seed {seed}, up to {stalls} wait states, {} records in {} cycles: \
                 {diff}  the core's last records:\n        {tail}",
                lines.len(),
                bench.cycles
            ));
        }
        // An interrupt is one record marked as the first of a handler
        // whose `mcause` has its top bit set.
        let taken = records
            .iter()
            .filter(|r| r.intr && r.csrs[2] >> 63 == 1)
            .count() as u64;
        if taken <= 20 {
            return Err(format!(
                "{name}, seed {seed}: only {taken} interrupts were taken"
            ));
        }
        if taken + 1 < bench.raised {
            return Err(format!(
                "{name}, seed {seed}: {} raised and {taken} taken",
                bench.raised
            ));
        }
        Ok(format!(
            "{name} seed {seed}: {taken} interrupts over {} instructions",
            bench.retired
        ))
    });
    let mut failures = Vec::new();
    for result in results {
        match result {
            Ok(line) => println!("{line}"),
            Err(why) => failures.push(why),
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Runs a program and stops at the first record that is not the model's.
///
/// For a core that may be broken: a fault usually shows within a few
/// hundred instructions, and a broken core may never reach its halt.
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
        let last = record.wmask != 0 && record.paddr == bench.halt_addr();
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

/// A fault to plant: a name, the file, the text to find in it, and what
/// to put there instead.
struct Fault {
    name: &'static str,
    file: &'static str,
    find: &'static str,
    replace: &'static str,
}

const CORE: &str = "rv64imac.v";

const FAULTS: &[Fault] = &[
    Fault {
        name: "forwarding prefers W over M",
        file: CORE,
        find: "                     : x_fw1_m ? m_result\n                     : x_fw1_w ? w_result",
        replace: "                     : x_fw1_w ? w_result\n                     : x_fw1_m ? m_result",
    },
    // X's operand choices are registers loaded with the edge that loads X,
    // M and W (2026-12-12): each is planted wrong where it could be.
    Fault {
        name: "forwarding from M misses the instruction D moves into X",
        file: CORE,
        find: "x_fm1_r <= m_free ? (x_rd_ok & (x_rd == x_rs1_n))",
        replace: "x_fm1_r <= m_free ? (x_rd_ok & (x_rd == x_rs1))",
    },
    Fault {
        name: "an instruction waiting in X loses M's forward while M waits",
        file: CORE,
        find: ": (m_rd_ok & (m_rd == x_rs1_n));",
        replace: ": 1'b0;",
    },
    Fault {
        name: "M's forward is taken when M has emptied",
        file: CORE,
        find: "wire x_fw1_m = x_fm1_r & m_valid;",
        replace: "wire x_fw1_m = x_fm1_r;",
    },
    Fault {
        name: "forwarding from W misses the instruction D moves into X",
        file: CORE,
        find: "x_fw1_r <= w_ld & (m_rd == x_rs1_n);",
        replace: "x_fw1_r <= w_ld & (m_rd == x_rs1);",
    },
    Fault {
        name: "x0 as an operand is decided on the instruction before",
        file: CORE,
        find: "x_z1_r  <= x_rs1_n == 5'd0;",
        replace: "x_z1_r  <= x_rs1 == 5'd0;",
    },
    Fault {
        name: "no load-use stall",
        file: CORE,
        find: "wire x_ready = ~((x_fw1_m | x_fw2_m) & m_late);",
        replace: "wire x_ready = 1'b1;",
    },
    Fault {
        name: "SC succeeds without a reservation",
        file: CORE,
        find: "wire sc_ok   = resv_v & (resv_addr == m_pa[63:3]);",
        replace: "wire sc_ok   = 1'b1;",
    },
    Fault {
        name: "a fetch outstanding at a redirect is kept",
        file: CORE,
        find: "if (redirect) bus_stale <= 1'b1;",
        replace: "if (redirect) bus_stale <= 1'b0;",
    },
    Fault {
        name: "medeleg is ignored",
        file: CORE,
        find: "(m_irq ? irq_s : exc_deleg);",
        replace: "(m_irq ? irq_s : 1'b0);",
    },
    Fault {
        name: "M's interrupts after S's within the priority order",
        file: CORE,
        find: "wire        irq_s    = (irq_to_m == 12'd0);",
        replace: "wire        irq_s    = (irq_to_s != 12'd0);",
    },
    Fault {
        name: "MTI before MSI",
        file: CORE,
        find: "                         : irq_set[3]  ? 4'd3\n                         : irq_set[7]  ? 4'd7",
        replace: "                         : irq_set[7]  ? 4'd7\n                         : irq_set[3]  ? 4'd3",
    },
    Fault {
        name: "the supervisor external line is not SEIP",
        file: CORE,
        find: "wire        seip     = mip_se | irq_s_external;",
        replace: "wire        seip     = mip_se;",
    },
    Fault {
        name: "a trap to S writes the next pc to sepc",
        file: CORE,
        find: "sepc_r       <= m_pc;",
        replace: "sepc_r       <= m_npc;",
    },
    Fault {
        name: "a trap to S leaves SPP alone",
        file: CORE,
        find: "mstatus_spp  <= priv[0];",
        replace: "mstatus_spp  <= mstatus_spp;",
    },
    Fault {
        name: "MRET to S or U leaves MPRV set",
        file: CORE,
        find: "if (mstatus_mpp != PRV_M) mstatus_mprv <= 1'b0;",
        replace: "mstatus_mprv <= mstatus_mprv;",
    },
    Fault {
        name: "MPRV is ignored",
        file: CORE,
        find: "wire [1:0]  eff_prv   = mstatus_mprv ? mstatus_mpp : priv;",
        replace: "wire [1:0]  eff_prv   = priv;",
    },
    Fault {
        name: "SUM is ignored",
        file: CORE,
        find: "(sum & (acc != ACC_X))",
        replace: "(acc != ACC_X)",
    },
    Fault {
        name: "MXR is ignored",
        file: CORE,
        find: "(p[0] | (mxr & p[2]))",
        replace: "p[0]",
    },
    Fault {
        name: "a store to a page with D clear is allowed (Svade)",
        file: CORE,
        find: "(p[1] & p[5])",
        replace: "p[1]",
    },
    Fault {
        name: "SFENCE.VMA and satp writes flush nothing",
        file: CORE,
        find: "assign tlb_flush     = m_done & (m_sfence | m_satp_remap) & ~dbg_defer;",
        replace: "assign tlb_flush     = 1'b0;",
    },
    Fault {
        name: "a write to an interrupt-enable CSR does not refetch",
        file: CORE,
        find: "wire m_serial  = m_sfence | m_satp_w | (m_csr & csr_wr & m_csr_irq);",
        replace: "wire m_serial  = m_sfence | m_satp_w;",
    },
    Fault {
        name: "a TLB fill leaves the entries it overlaps",
        file: "rv64imac_tlb.v",
        find: "end else if (overlap) begin",
        replace: "end else if (1'b0) begin",
    },
    Fault {
        name: "a straddling fetch fault names the first half",
        file: CORE,
        find: "x_rest = {x_pc + {62'd0, x_ipf_hi}, 1'b0};",
        replace: "x_rest = {x_pc, 1'b0};",
    },
    // A fetch walk's fault is pushed a clock after the walk ends in it
    // (2026-12-12, `wk_fq`, `wk_afq`). Not planted, because nothing here
    // catches them: the fault kept across a redirect in the clock the walk
    // ends (no program makes a redirect land on exactly that clock), and
    // the fetch going on in the clock the fault is pushed (it walks the
    // same page again, which faults again behind the fault already queued:
    // D traps on the first, and nothing the second does retires). Its
    // access-fault bit is planted with accessfault.S's faults
    // (`ip_rv64imac_sv39.rs`), which make one.
    Fault {
        name: "a fetch walk's page fault is never pushed",
        file: CORE,
        find: "wk_fq   <= (wk_ifault_nr | wk_iafault_nr) & ~redirect;",
        replace: "wk_fq   <= wk_iafault_nr & ~redirect;",
    },
    Fault {
        name: "a stale fetch walk's fault is kept",
        file: CORE,
        find: "assign wk_ifault_nr  = wk_fault  & wk_src & ~(wk_busy & wk_stale);",
        replace: "assign wk_ifault_nr  = wk_fault  & wk_src;",
    },
    Fault {
        name: "a division waiting in X is interrupted",
        file: CORE,
        find: "& ~m_busy & ~m_md & ~dbg_mode;",
        replace: "& ~m_busy & ~dbg_mode;",
    },
    Fault {
        name: "the instruction behind a mispredicted transfer is kept",
        file: CORE,
        find: "assign m_flush    = m_trap | m_redir_nt | dbg_redirect;",
        replace: "assign m_flush    = (m_trap | m_redir_nt | dbg_redirect) & ~m_do_br;",
    },
    // Added 2026-12-10 with the `irq` programs (`Gen.i_prio`, `i_divov`).
    Fault {
        name: "SSI before SEI",
        file: CORE,
        find: "                         : irq_set[9]  ? 4'd9\n                         : irq_set[1]  ? 4'd1",
        replace: "                         : irq_set[1]  ? 4'd1\n                         : irq_set[9]  ? 4'd9",
    },
    Fault {
        name: "MSI before MEI",
        file: CORE,
        find: "irq_set[11] ? 4'd11\n                         : irq_set[3]  ? 4'd3",
        replace: "irq_set[3] ? 4'd3\n                         : irq_set[11]  ? 4'd11",
    },
    Fault {
        name: "SEIP follows the machine external line",
        file: CORE,
        find: "wire        seip     = mip_se | irq_s_external;",
        replace: "wire        seip     = mip_se | irq_external;",
    },
    Fault {
        name: "the machine external line is ignored",
        file: CORE,
        find: "{52'd0, irq_external, 1'b0, seip,",
        replace: "{52'd0, 1'b0, 1'b0, seip,",
    },
    Fault {
        name: "CSRRS / CSRRC on mip start from the line, not SEIP's own bit",
        file: CORE,
        find: "wire [63:0] csr_old = (m_csra == 12'h344) ? mip_sw : csr_rdata;",
        replace: "wire [63:0] csr_old = csr_rdata;",
    },
    // The shift amount is chosen apart from `x_b` (2026-12-12), and since
    // later that day once for each shifter, with the register file's read
    // last: the fault is planted in each copy. (An immediate's rs2 is x0,
    // which D decodes as never the file's, so the fault is in the choice
    // made when the amount is not the file's: rs2's zero there, as `x_r2`
    // gave it before.)
    Fault {
        name: "an immediate left shift takes its amount from rs2",
        file: CORE,
        find: "wire [5:0]  x_shl_o  = x_ir[5] ? x_o2[5:0] : x_imm[5:0];",
        replace: "wire [5:0]  x_shl_o  = x_o2[5:0];",
    },
    Fault {
        name: "an immediate right shift takes its amount from rs2",
        file: CORE,
        find: "wire [5:0]  x_shr_o  = x_ir[5] ? x_o2[5:0] : x_imm[5:0];",
        replace: "wire [5:0]  x_shr_o  = x_o2[5:0];",
    },
    Fault {
        name: "a register shift takes its amount from rs2's forward when it is the file's",
        file: CORE,
        find: "wire        x_shl_rf = x_ir[5] & x_rf2;",
        replace: "wire        x_shl_rf = 1'b0;",
    },
    // The register file's read is chosen last (`x_rf1`, 2026-12-12).
    Fault {
        name: "an operand is read from the register file over the bypass",
        file: CORE,
        find: "wire        x_rf1 = ~x_z1_r & ~x_fw1_m & ~x_fw1_w & ~byp1_v;",
        replace: "wire        x_rf1 = ~x_z1_r & ~x_fw1_m & ~x_fw1_w;",
    },
    // D's bypass compares the register fields ungated by legality
    // (2026-12-19), which rests on x0 being chosen before the bypass.
    Fault {
        name: "D's bypass for rs1 never loads",
        file: CORE,
        find: "wire byp_d1 = rf_we & (w_rd == d_ir[19:15]);",
        replace: "wire byp_d1 = 1'b0;",
    },
    Fault {
        name: "D's bypass for rs2 never loads",
        file: CORE,
        find: "wire byp_d2 = rf_we & (w_rd == d_ir[24:20]);",
        replace: "wire byp_d2 = 1'b0;",
    },
    Fault {
        name: "an x0 operand is taken from the bypass",
        file: CORE,
        find: "wire [63:0] x_o1 = x_z1_r  ? 64'd0",
        replace: "wire [63:0] x_o1 = 1'b0    ? 64'd0",
    },
    Fault {
        name: "WFI never sleeps",
        file: CORE,
        find: ": m_wfi ? wfi_wake",
        replace: ": m_wfi ? 1'b1",
    },
    // (Until 2026-12-12 `wfi_wake` was this comparison itself, and the
    // fault was planted there; now it is registered from it.)
    Fault {
        name: "WFI wakes only for an interrupt it could take",
        file: CORE,
        find: "wire wfi_wake_d = ((mip_i & mie_w[11:0]) != 12'd0);",
        replace: "wire wfi_wake_d = irq_any;",
    },
    Fault {
        name: "WFI's registered wake is kept once set",
        file: CORE,
        find: "else        wfi_wake <= wfi_wake_d;",
        replace: "else        wfi_wake <= wfi_wake | wfi_wake_d;",
    },
    // JALR's target is `x_addr` since 2026-12-14 (it was `x_sum`).
    Fault {
        name: "JALR's target ignores rs1",
        file: CORE,
        find: "x_jalr              ? x_addr[63:1]",
        replace: "x_jalr              ? x_pc_imm",
    },
    // On the decision, which is X's since 2026-12-14 (`x_bad`); M's
    // `m_ill` makes only the cause.
    Fault {
        name: "WFI is legal in U",
        file: CORE,
        find: "(x_wfi & ((priv == PRV_U) | ((priv == PRV_S) & mstatus_tw)))",
        replace: "(x_wfi & (priv == PRV_S) & mstatus_tw)",
    },
    Fault {
        name: "ECALL is not an exception",
        file: CORE,
        find: "| x_ecall | (x_ebreak & ~x_ebk_dbg & ~dbg_mode);",
        replace: "| (x_ebreak & ~x_ebk_dbg & ~dbg_mode);",
    },
    Fault {
        name: "EBREAK is not an exception",
        file: CORE,
        find: "| x_ecall | (x_ebreak & ~x_ebk_dbg & ~dbg_mode);",
        replace: "| x_ecall;",
    },
    Fault {
        name: "time reads the cycle count",
        file: CORE,
        find: "12'hC01: csr_rdata = mtime;",
        replace: "12'hC01: csr_rdata = mcycle_r;",
    },
    Fault {
        name: "DIV of the most negative number by -1 gives 0",
        file: "rv64imac_muldiv.v",
        find: "wire [63:0]  quotient  = neg_q ? (64'd0 - lo) : lo;",
        replace: "wire [63:0]  quotient  = neg_q ? (64'd0 - lo) : (~op[0] & ~word & lo[63]) ? 64'd0 : lo;",
    },
    Fault {
        name: "DIVW of the most negative word by -1 gives 0",
        file: "rv64imac_muldiv.v",
        find: "wire [63:0]  quotient  = neg_q ? (64'd0 - lo) : lo;",
        replace: "wire [63:0]  quotient  = neg_q ? (64'd0 - lo) : (~op[0] & word & lo[31]) ? 64'd0 : lo;",
    },
    // Whether D moves is made twice, the fetch's copy apart (`d_go_f`,
    // 2026-12-12).
    Fault {
        name: "the fetch's copy of whether D moves misses X moving on",
        file: CORE,
        find: "assign d_go_f = d_has & x_free;",
        replace: "assign d_go_f = d_has & ~x_valid;",
    },
    // The fast multiplier's stages are loaded on the state alone
    // (2026-12-12): each loaded a state late.
    Fault {
        name: "the partial products are registered a state late",
        file: "rv64imac_muldiv.v",
        find: "if (state == S_RUN) r_pp    <= pp;",
        replace: "if (state == S_ROW) r_pp    <= pp;",
    },
    Fault {
        name: "the row sums are registered a state late",
        file: "rv64imac_muldiv.v",
        find: "if (state == S_ROW) r_row   <= row;",
        replace: "if (state == S_SUM) r_row   <= row;",
    },
    Fault {
        name: "the product is registered a state early",
        file: "rv64imac_muldiv.v",
        find: "if (state == S_SUM) product <= fp;",
        replace: "if (state == S_ROW) product <= fp;",
    },
    // Access faults (caught by the `af` programs' bus errors).
    Fault {
        name: "a data access fault is never raised",
        file: CORE,
        find: "if (m_acc_err | wk_dafault) m_af <= 1'b1;",
        replace: "if (1'b0) m_af <= 1'b1;",
    },
    Fault {
        name: "an instruction access fault uses the page-fault cause",
        file: CORE,
        find: "x_ipf     ? (x_iaf ? 4'd1 : 4'd12)",
        replace: "x_ipf     ? 4'd12",
    },
    // PMP (caught by the `pmp` programs, built with PMP_REGIONS=16).
    Fault {
        name: "PMP never denies an access",
        file: CORE,
        find: "pmp_ok = allow;",
        replace: "pmp_ok = 1'b1;",
    },
    Fault {
        name: "a locked PMP region is bypassed in M",
        file: CORE,
        find: "((prv == PRV_M) & ~cfg[7])",
        replace: "(prv == PRV_M)",
    },
    // Sstc (caught by the `sstc` programs, built with EXT_SSTC=1).
    Fault {
        name: "STIP is not hardware-driven under Sstc",
        file: CORE,
        find: "wire        stip     = sstc_on ? (mtime >= stimecmp_r) : mip_st;",
        replace: "wire        stip     = mip_st;",
    },
    Fault {
        name: "the Sstc time vs stimecmp comparison is inverted",
        file: CORE,
        find: "sstc_on ? (mtime >= stimecmp_r)",
        replace: "sstc_on ? (mtime < stimecmp_r)",
    },
    // Svadu (caught by the ad=svadu program, built with SVADU=1).
    Fault {
        name: "Svadu never updates A/D (always faults)",
        file: CORE,
        find: "wire        wk_update    = adue & leaf_perm_ok & wk_ad_miss;",
        replace: "wire        wk_update    = 1'b0 & adue & leaf_perm_ok & wk_ad_miss;",
    },
    Fault {
        // The core's own behaviour until 2026-12-11, when Spike showed
        // that with ADUE set a fetch sets A rather than fault.
        name: "Svadu leaves a fetch's A to software (a fetch is Svade)",
        file: CORE,
        find: "adue & leaf_perm_ok & wk_ad_miss",
        replace: "adue & ~wk_src_i & leaf_perm_ok & wk_ad_miss",
    },
    Fault {
        name: "Svadu does not set D on a store",
        file: CORE,
        find: "pte | 64'h40 | (wk_store ? 64'h80 : 64'd0)",
        replace: "pte | 64'h40",
    },
    // Zkr (caught by the `zkr` programs, built with EXT_ZKR=1).
    Fault {
        name: "a seed access that traps or is interrupted consumes (EXT_ZKR=1)",
        file: CORE,
        find: "assign seed_rd = csr_we & m_csr_seed;",
        replace: "assign seed_rd = m_valid & m_csr & m_csr_seed;",
    },
    Fault {
        name: "a seed access an interrupt is taken on consumes (EXT_ZKR=1)",
        file: CORE,
        find: "assign seed_rd = csr_we & m_csr_seed;",
        replace: "assign seed_rd = (csr_we | m_irq) & m_csr & m_csr_seed;",
    },
    Fault {
        name: "a seed access consumes from X, flushed or not (EXT_ZKR=1)",
        file: CORE,
        find: "assign seed_rd = csr_we & m_csr_seed;",
        replace: "assign seed_rd = x_go & x_csr & x_csr_seed;",
    },
    Fault {
        name: "a seed access does not refetch (EXT_ZKR=1)",
        file: CORE,
        find: "                           | x_csr_seed\n",
        replace: "\n",
    },
    Fault {
        name: "the read-only form of seed is legal (EXT_ZKR=1)",
        file: CORE,
        find: "                           | (x_csr_seed & ~x_csr_wr);",
        replace: "                           ;",
    },
    Fault {
        name: "mseccfg.SSEED is ignored (EXT_ZKR=1)",
        file: CORE,
        find: "& (((priv == PRV_S) & ~mseccfg_sseed) | ((priv == PRV_U) & ~mseccfg_useed));",
        replace: "& ((priv == PRV_U) & ~mseccfg_useed);",
    },
    Fault {
        name: "mseccfg.USEED is ignored (EXT_ZKR=1)",
        file: CORE,
        find: "& (((priv == PRV_S) & ~mseccfg_sseed) | ((priv == PRV_U) & ~mseccfg_useed));",
        replace: "& ((priv == PRV_S) & ~mseccfg_sseed);",
    },
    Fault {
        name: "mseccfg's USEED and SSEED are swapped (EXT_ZKR=1)",
        file: CORE,
        find: "csr_rdata = {54'd0, mseccfg_sseed, mseccfg_useed, 8'd0};",
        replace: "csr_rdata = {54'd0, mseccfg_useed, mseccfg_sseed, 8'd0};",
    },
    Fault {
        // Planted on what M's decision reads (until 2026-12-14 `trig_bp`
        // itself, which now only makes the cause).
        name: "a trigger never fires a breakpoint (TRIGGERS=2)",
        file: CORE,
        find: "assign trig_bp_q  = bp_q;",
        replace: "assign trig_bp_q  = 1'b0;",
    },
];

/// Whether any program in the corpus tells a core built from `sources`
/// from the model: the first program that does, and how.
fn corpus_catches(
    sources: &[(String, String)],
    all: &[(String, Program, String)],
) -> Option<String> {
    // The programs that run the same way every time first, then the ones
    // the bench interrupts at random.
    let ordered: Vec<&(String, Program, String)> = all
        .iter()
        .filter(|(_, p, _)| p.kind != "async" && (p.ad == "svade" || p.ad == "svadu"))
        .chain(all.iter().filter(|(_, p, _)| p.kind == "async"))
        .collect();
    let builds: Vec<Build> = ordered.iter().map(|(_, p, _)| build_for(p)).collect();
    let designs = Designs::new(sources, &builds);
    for (name, program, trace) in ordered {
        let design = designs.get(&build_for(program));
        let interrupted = program.kind == "async";
        let expected: Vec<String> = if interrupted {
            outside_handler(trace.lines())
        } else {
            trace.lines().map(str::to_owned).collect()
        };
        // A broken core may trip the bench's own checks of the bus; that
        // is a catch too, and it must not take the test down with it.
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut bench = program.bench(design, 2, 7);
            bench.check_contract = true;
            if interrupted {
                bench.random_irq = Some(9);
            }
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
    let all = corpus();
    // The control first: the same procedure on the sources as they are
    // must find nothing, or every catch below would mean nothing.
    let mut cases: Vec<Option<&Fault>> = vec![None];
    cases.extend(FAULTS.iter().map(Some));
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let outcomes = jobs::map(&cases, |fault| {
        let Some(fault) = fault else {
            return corpus_catches(&sources, &all)
                .map(|by| Err(format!("the unmodified core is reported faulty by {by}")))
                .unwrap_or(Ok(String::new()));
        };
        let mut planted = sources.clone();
        let source = planted
            .iter_mut()
            .find(|(name, _)| name.ends_with(&format!("/{}", fault.file)))
            .expect("the file");
        let count = source.1.matches(fault.find).count();
        if count != 1 {
            return Err(format!(
                "{}: the text to replace occurs {count} times",
                fault.name
            ));
        }
        source.1 = source.1.replace(fault.find, fault.replace);
        match corpus_catches(&planted, &all) {
            Some(by) => Ok(format!("{}: caught by {by}", fault.name)),
            None => Err(format!("{}: no program noticed", fault.name)),
        }
    });
    std::panic::set_hook(hook);
    let mut missed = Vec::new();
    for outcome in outcomes {
        match outcome {
            Ok(line) if line.is_empty() => {}
            Ok(line) => println!("{line}"),
            Err(why) => missed.push(why),
        }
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
    let count: u64 = std::env::var("RV64IMAC_LONG")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(300);
    let configs = ["mac", "mac", "mac", "", "mc", "za", "m", "ac", "zc"];
    let kinds = [
        "mix", "priv", "flow", "mem", "vm", "wide", "arith", "tlb", "irq",
    ];
    // Each program's build is one of three per configuration: the
    // default, then what the model cannot see.
    let build_of = |config: &str, seed: u64| match seed % 3 {
        0 => Build::new(config),
        1 => Build {
            branch_pred: 0,
            mul_fast: false,
            tlb_bits: 0,
            ..Build::new(config)
        },
        _ => Build {
            branch_pred: 1,
            ..Build::new(config)
        },
    };
    let seeds: Vec<u64> = (1000..1000 + count).collect();
    let nth = |n: u64, len: usize| usize::try_from(n).expect("a small seed") % len;
    let config_of = |seed: u64| configs[nth(seed, configs.len())];
    let kind_of = |seed: u64| kinds[nth(seed / 9, kinds.len())];
    let builds: Vec<Build> = seeds.iter().map(|&s| build_of(config_of(s), s)).collect();
    let designs = Designs::new(&sources, &builds);
    let scratch = bench::scratch("long");
    let results = jobs::map(&seeds, |&seed| {
        let (config, kind) = (config_of(seed), kind_of(seed));
        let hex = scratch.join(format!("p{seed}.hex"));
        let model = bench::root().join("tools/rv64imac_model.py");
        let made = Command::new(py)
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .arg(&model)
            .args(["gen", "--seed", &seed.to_string(), "--kind", kind])
            .args(["--config", config, "--ad", "svade", "--size", "200", "-o"])
            .arg(&hex)
            .output()
            .expect("run the generator");
        if !made.status.success() {
            return Err(format!(
                "seed {seed}, kind {kind}: the generator failed: {}",
                String::from_utf8_lossy(&made.stderr)
            ));
        }
        let traced = Command::new(py)
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .arg(&model)
            .arg("trace")
            .arg(&hex)
            .output()
            .expect("run the model");
        if !traced.status.success() {
            return Err(format!(
                "seed {seed}, kind {kind}: the model failed: {}",
                String::from_utf8_lossy(&traced.stderr)
            ));
        }
        let program = bench::parse_program(&bench::read_file(&hex));
        let trace = String::from_utf8(traced.stdout).expect("text");
        let build = build_of(config, seed);
        let got = core_trace(designs.get(&build), &program, seed % 4, seed);
        let expected: Vec<&str> = trace.lines().collect();
        match bench::first_difference(&expected, &got) {
            Some(diff) => Err(format!("seed {seed}, kind {kind}, {build:?}: {diff}")),
            None => Ok(expected.len()),
        }
    });
    let _ = fs::remove_dir_all(&scratch);
    let mut failures = Vec::new();
    let mut records = 0;
    for result in results {
        match result {
            Ok(n) => records += n,
            Err(why) => failures.push(why),
        }
    }
    println!(
        "{} programs, {records} records, {} disagree",
        seeds.len(),
        failures.len()
    );
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The compiled-C clocks the caches buy, cached versus uncached, against a
/// clocked and wait-stated memory (`#[ignore]`d: it prints a table and
/// asserts nothing about the numbers, only that each run prints the host's
/// answer and halts with 0, so a wrong cache cannot inflate a win).
///
/// The four C programs of `tests/rv32imac_bench/c/` are compiled at -O2 for
/// RV64IMAC with the model's start-up file and linker script (as
/// `tests/ip_rv64imac_c.rs` does), and run on the core on the model's
/// platform under a sweep of random memory wait states, with and without the
/// I- and D-caches. Clocks, never seconds, are counted: the comparison is
/// two builds of one program in one process.
#[test]
#[ignore = "prints the cache's clocks-per-program payoff; asserts no numbers"]
fn cache_clocks_per_program() {
    let Some(sources) = bench::sources() else {
        return;
    };
    let Some(tools) = bench::tools() else {
        return;
    };
    let programs = ["crc", "sort", "divide", "kernels"];
    let scratch = bench::scratch("cache-clocks");
    let root = bench::root();
    let cdir = root.join("tests/rv64imac_model/c");
    // Compile one program for RV64IMAC: the C object, the start-up file and
    // the two linked, exactly as `ip_rv64imac_c.rs` builds them.
    let compile = |name: &str| -> Vec<u8> {
        let base = |cc: &mut Command| {
            cc.args(&tools.base)
                .arg("-march=rv64imac_zicsr_zifencei")
                .args([
                    "-mabi=lp64",
                    "-O2",
                    "-static",
                    "-mcmodel=medany",
                    "-ffreestanding",
                    "-nostdlib",
                    "-nostartfiles",
                    "-w",
                ]);
        };
        let obj = scratch.join(format!("{name}.o"));
        let crt = scratch.join(format!("crt0.{name}.o"));
        let elf = scratch.join(format!("{name}.elf"));
        let mut cc = Command::new(&tools.cc);
        base(&mut cc);
        cc.arg("-c")
            .arg("-include")
            .arg(cdir.join("bench.h"))
            .arg("-o")
            .arg(&obj)
            .arg(root.join(format!("tests/rv32imac_bench/c/{name}.c")));
        bench::run(&mut cc).unwrap_or_else(|e| panic!("{name}: {e}"));
        let mut cc = Command::new(&tools.cc);
        base(&mut cc);
        cc.arg("-c").arg("-o").arg(&crt).arg(cdir.join("crt0.S"));
        bench::run(&mut cc).unwrap_or_else(|e| panic!("crt0.S: {e}"));
        let mut cc = Command::new(&tools.cc);
        base(&mut cc);
        cc.arg("-T")
            .arg(cdir.join("link.ld"))
            .arg("-o")
            .arg(&elf)
            .arg(&crt)
            .arg(&obj);
        bench::run(&mut cc).unwrap_or_else(|e| panic!("{name}: {e}"));
        bench::Image::of(&tools, &elf)
            .unwrap_or_else(|e| panic!("{name}: {e}"))
            .bytes
    };
    let images: Vec<(String, Vec<u8>)> = programs
        .iter()
        .map(|n| ((*n).to_owned(), compile(n)))
        .collect();

    let uncached = Build::new("mac").design(&sources);
    let cached = Build {
        icache: true,
        dcache: true,
        ..Build::new("mac")
    }
    .design(&sources);

    // One program on one design under a fixed wait-state cap, as clocks.
    let clocks = |design: &reticle::ir::Design, image: &[u8], stalls: u64| -> (u64, u64) {
        let mut bench = Bench::model(design, 1 << 17, stalls, 3);
        bench.load_bytes(image);
        let _ = bench.run(20_000_000);
        assert_eq!(bench.halted, Some(0), "a program did not halt with 0");
        (bench.retired, bench.cycles)
    };

    println!("compiled-C clocks, uncached vs I+D cached, per wait-state cap (model platform)");
    println!("program   stalls   insns    uncached      cached   speedup");
    for stalls in [0u64, 1, 2, 4] {
        for (name, image) in &images {
            let (ri, cu) = clocks(&uncached, image, stalls);
            let (rc, cc) = clocks(&cached, image, stalls);
            assert_eq!(ri, rc, "{name}: the two builds retired differently");
            #[allow(clippy::cast_precision_loss)]
            let speedup = cu as f64 / cc as f64;
            println!("{name:<9} {stalls:>5}   {ri:>6} {cu:>11} {cc:>11}   {speedup:.3}x");
        }
    }
    let _ = fs::remove_dir_all(&scratch);
}
