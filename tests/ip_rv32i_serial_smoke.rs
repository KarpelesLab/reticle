//! Directed smoke tests of `ip/cpu/rv32i_serial`, the chunk-serial RV32I
//! core: hand-assembled programs run on it in the compiled simulator,
//! their results read back out of memory and compared with values this
//! file computes for itself.
//!
//! These are the package author's tests, kept small on purpose. The
//! retirement-by-retirement comparison with an instruction-set model is
//! another layer, in other files; this one is what was run while the core
//! was written, at every chunk width, so that each width is known to run
//! real programs at all.
//!
//! | Test | What it proves |
//! |------|----------------|
//! | `alu_results_at_every_width` | every register-register and register-immediate operation over a table of operand pairs, each result also computed with the destination equal to the first and to the second source, at CHUNK 1, 2, 4 and 8, with and without wait states |
//! | `shifts_by_every_amount` | SLL, SRL, SRA and their immediate forms by every amount 0..31, into another register and into the source itself |
//! | `loads_and_stores_every_width_and_offset` | SB, SH, SW at every legal offset and LB, LBU, LH, LHU, LW back, with sign and zero extension |
//! | `branches_jumps_and_links` | the six branches taken and not, JAL and JALR links and targets, JALR clearing bit 0, AUIPC, LUI |
//! | `a_recursive_function_on_the_stack` | Fibonacci of 12 by the definition, every frame on a stack |
//! | `traps_csrs_and_interrupts` | ECALL, EBREAK, an illegal word, misaligned loads, stores, JAL, JALR and a taken branch, each with the `mcause`, `mepc` and `mtval` the privileged manual and `tools/rv32imac_model.py` give; the CSRs read and written; an unknown CSR and a write to a read-only one; the three interrupts with their causes and priority; WFI woken by a line; a `dbg_trap` pulse for each trap, with `dbg_pc` its `mepc`, in the first clock of the handler's fetch for an exception and an interrupt alike |
//! | `without_csrs_every_exception_goes_to_the_trap_vector` | with CSR = 0, an illegal word, every SYSTEM instruction, a misaligned load, store, jump or taken branch each go to `TRAP_VECTOR` having changed nothing, with a `dbg_trap` pulse naming it; what must not trap does not |
//! | `misaligned_branches_trap_only_when_taken` | each of the six branches to a misaligned target, taken and not, forwards and backwards, with and without CSRs: a trap exactly when taken, with `mcause` 0, `mepc` the branch and `mtval` the target (or to `TRAP_VECTOR`), coming back after the branch, in the clocks the README gives |
//! | `every_trap_takes_the_clocks_the_readme_gives` | every kind of exception, with and without CSRs, at every width, takes the clocks the README gives from its fetch to the handler's: N + 3 without CSRs for one found at decode and 2N + 3 for one found later, 2N + 4 and 3N + 4 with CSRs |
//! | `without_csrs_every_trap_record_says_the_same_thing` | with CSR = 0 and RVFI = 1, every kind of trap's record has the one form the README gives: trapped, the instruction and its sources, `TRAP_VECTOR` next, nothing written, the four CSRs zero (as on every record), and the handler's first record marked |
//! | `garbage_in_the_register_store_changes_nothing` | with the register store filled with ones or random values before reset, x0, the CSR immediates, the specified reset values, the low bits of `mtvec` and `mepc`, a trap and RVFI's x0 are all still right |
//! | `the_register_store_never_reads_where_it_writes` | the cases that once read the store where it was being written in the same clock no longer do |
//! | `cycles_per_instruction_class` | the clocks each class of instruction takes, counted between retirements, equal the formula the README gives, at every width |
//! | `the_bus_contract_holds` | every run above checks it: a request is never withdrawn, never changes while it waits, and both addresses are word aligned; and the register store is never read, on either port, at the address written in the same clock |
//!
//! What these would not catch: anything the programs do not do. They are
//! directed, and the operand tables are small; the model comparison is
//! where the breadth is.

#![cfg(all(feature = "verilog", feature = "sim"))]
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    reason = "bus fields and instruction immediates: each cast is the width the field has"
)]

#[path = "rv32i_asm/mod.rs"]
mod asm;

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use reticle::diag::Diagnostics;
use reticle::ir::Design;
use reticle::logic::Logic;
use reticle::sim::NetHandle;
use reticle::sim::compiled::{CompileOptions, CompiledSim};
use reticle::source::SourceMap;
use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};

const SOURCE: &str = "ip/cpu/rv32i_serial/rtl/rv32i_serial.v";

const DEV_HALT: u32 = 0xF000_0000;
const DEV_IRQ: u32 = 0xF000_0008;
const DEV_ARM: u32 = 0xF000_000C;

/// Where the programs put their results.
const RESULTS: u32 = 0x8000;
/// Scratch memory the load and store tests use.
const SCRATCH: u32 = 0xA000;
/// The trap handler's log.
const LOG: u32 = 0xC000;
/// A stack, growing down from here.
const STACK: u32 = 0xFF00;
/// Words of RAM: 64 KiB.
const RAM_WORDS: usize = 16384;

const WIDTHS: [u32; 4] = [1, 2, 4, 8];

// ---------------------------------------------------------------------------
// The core and a bench around it
// ---------------------------------------------------------------------------

fn source() -> Option<String> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(SOURCE);
    match fs::read_to_string(&path) {
        Ok(text) => Some(text),
        Err(_) => {
            println!("skipping: {SOURCE} is not in this copy of the crate");
            None
        }
    }
}

fn design(text: &str, chunk: u32, csr: u32, rvfi: u32) -> Design {
    design_with(text, chunk, csr, rvfi, &[])
}

/// [`design`], with more parameters overridden.
fn design_with(text: &str, chunk: u32, csr: u32, rvfi: u32, more: &[(&str, &str)]) -> Design {
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let id = map.add(SOURCE.to_owned(), text).expect("the source fits");
    let parsed = parse_source(
        &mut map,
        id,
        Dialect::Verilog2005,
        &mut NoIncludes,
        &mut diags,
    );
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    let mut options = ElabOptions::new(Dialect::Verilog2005)
        .with_top("rv32i_serial")
        .with_param("CHUNK", chunk.to_string().as_str())
        .with_param("CSR", csr.to_string().as_str())
        .with_param("RVFI", rvfi.to_string().as_str());
    for (name, value) in more {
        options = options.with_param(*name, *value);
    }
    let design = elaborate(&[&parsed], &options, &mut diags);
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    design.expect("a design")
}

/// xorshift64*, so a failure names a seed.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
}

struct Nets {
    imem_addr: NetHandle,
    imem_req: NetHandle,
    imem_ready: NetHandle,
    imem_rdata: NetHandle,
    dmem_addr: NetHandle,
    dmem_req: NetHandle,
    dmem_we: NetHandle,
    dmem_be: NetHandle,
    dmem_wdata: NetHandle,
    dmem_ready: NetHandle,
    dmem_rdata: NetHandle,
    irq: [NetHandle; 3],
    rst_n: NetHandle,
    dbg_retire: NetHandle,
    dbg_trap: NetHandle,
    dbg_pc: NetHandle,
    /// The register store's ports, `[rf_we, rf_wa, rf_ra, rf_rb]`, which
    /// the README lists for a bench: every step checks that no address is
    /// read on either port in the clock it is written.
    rf: [NetHandle; 4],
    /// `[rvfi_valid, rvfi_rs1_addr, rvfi_rs1_rdata, rvfi_rs2_addr,
    /// rvfi_rs2_rdata]`, watched only when asked for (`RVFI = 1`).
    rvfi: Option<[NetHandle; 5]>,
    /// `rvfi_valid` and every field of [`RECORD`], watched only when
    /// asked for ([`Bench::record_rvfi`]).
    record: Option<(NetHandle, Vec<NetHandle>)>,
}

/// The `rvfi_*` fields a record is read from, in the order
/// [`Bench::records`] holds them; [`field`] finds one by name. Only the
/// low 32 bits of `rvfi_order` are kept.
const RECORD: [&str; 24] = [
    "rvfi_order",
    "rvfi_insn",
    "rvfi_trap",
    "rvfi_halt",
    "rvfi_intr",
    "rvfi_mode",
    "rvfi_ixl",
    "rvfi_rs1_addr",
    "rvfi_rs2_addr",
    "rvfi_rs1_rdata",
    "rvfi_rs2_rdata",
    "rvfi_rd_addr",
    "rvfi_rd_wdata",
    "rvfi_pc_rdata",
    "rvfi_pc_wdata",
    "rvfi_mem_addr",
    "rvfi_mem_rmask",
    "rvfi_mem_wmask",
    "rvfi_mem_rdata",
    "rvfi_mem_wdata",
    "rvfi_csr_mstatus_wdata",
    "rvfi_csr_mepc_wdata",
    "rvfi_csr_mcause_wdata",
    "rvfi_csr_mtval_wdata",
];

/// One field of a record [`Bench::record_rvfi`] took, by its name in
/// [`RECORD`] without the `rvfi_` prefix.
fn field(record: &[u32], name: &str) -> u32 {
    let at = RECORD
        .iter()
        .position(|f| f.strip_prefix("rvfi_") == Some(name))
        .unwrap_or_else(|| panic!("no field {name}"));
    record[at]
}

/// What the register store holds before reset.
#[derive(Clone, Copy, Debug)]
enum Fill {
    /// What the simulator gives an uninitialised memory: zero.
    Zero,
    /// Every bit set.
    Ones,
    /// A pseudo-random value in each element, from this seed.
    Random(u64),
}

struct Bench<'d> {
    sim: CompiledSim<'d>,
    n: Nets,
    ram: Vec<u32>,
    halted: Option<u32>,
    /// The interrupt lines, bit 0 software, bit 1 timer, bit 2 external.
    lines: u32,
    /// Lines to raise `ARM_DELAY` cycles after the program asks.
    arm: u32,
    arm_at: u64,
    /// At most this many wait states per request, drawn at random.
    stalls: u64,
    rng: Rng,
    i_wait: Option<u64>,
    d_wait: Option<u64>,
    i_held: Option<u32>,
    d_held: Option<[u32; 4]>,
    cycles: u64,
    retired: u64,
    traps: u64,
    /// `dbg_pc` at every `dbg_trap` pulse.
    trap_pcs: Vec<u32>,
    /// `imem_req` and `imem_addr` in the clock of every `dbg_trap` pulse.
    trap_fetches: Vec<(u32, u32)>,
    /// The clock of the last `dbg_retire` pulse.
    retire_at: u64,
    /// Clocks from the last `dbg_retire` pulse to each `dbg_trap` pulse:
    /// for an exception, from the first clock of the faulting
    /// instruction's fetch to the first of the handler's.
    trap_spans: Vec<u64>,
    /// Records `RVFI = 1` gave that named x0 as a source.
    rvfi_x0_reads: u64,
    /// Every RVFI record, as [`RECORD`] lists its fields, once
    /// [`Bench::record_rvfi`] has been asked for.
    records: Vec<Vec<u32>>,
}

/// Long enough after an arm for the program to have reached its WFI.
const ARM_DELAY: u64 = 400;

fn narrow(value: u64) -> u32 {
    (value & 0xFFFF_FFFF) as u32
}

fn lanes(be: u32) -> u32 {
    (0..4)
        .filter(|lane| be >> lane & 1 == 1)
        .fold(0, |acc, lane| acc | 0xFF << (8 * lane))
}

impl<'d> Bench<'d> {
    fn new(design: &'d Design, program: &[u32], stalls: u64, seed: u64) -> Bench<'d> {
        Bench::filled(design, program, stalls, seed, Fill::Zero)
    }

    /// A bench whose core's register store holds `fill` when it comes out
    /// of reset, rather than the zeros the simulator would give it.
    fn filled(
        design: &'d Design,
        program: &[u32],
        stalls: u64,
        seed: u64,
        fill: Fill,
    ) -> Bench<'d> {
        let mut sim = CompiledSim::new(
            design,
            CompileOptions {
                zero_init: true,
                ..CompileOptions::default()
            },
        )
        .unwrap_or_else(|problems| {
            let why: Vec<String> = problems
                .iter()
                .map(|p| format!("{}: {}", p.object, p.reason))
                .collect();
            panic!("not eligible for compiled mode:\n  {}", why.join("\n  "))
        });
        let top = sim.top_name().to_owned();
        if !matches!(fill, Fill::Zero) {
            let path = format!("{top}.rf");
            let mem = sim
                .memory(&path)
                .unwrap_or_else(|| panic!("no memory {path} to fill"));
            let width = sim.get_mem(mem, 0).expect("an element 0").width();
            let mut rng = Rng(match fill {
                Fill::Random(seed) => seed | 1,
                _ => 1,
            });
            for index in 0..sim.mem_len(mem) as u64 {
                let value = match fill {
                    Fill::Ones => u64::MAX,
                    _ => rng.next(),
                } & ((1_u64 << width) - 1);
                assert!(
                    sim.set_mem(mem, index, Logic::from_u64(value, width)),
                    "element {index} of {path}"
                );
            }
        }
        let net = |name: &str| {
            let path = format!("{top}.{name}");
            sim.net(&path).unwrap_or_else(|| panic!("no net {path}"))
        };
        let n = Nets {
            imem_addr: net("imem_addr"),
            imem_req: net("imem_req"),
            imem_ready: net("imem_ready"),
            imem_rdata: net("imem_rdata"),
            dmem_addr: net("dmem_addr"),
            dmem_req: net("dmem_req"),
            dmem_we: net("dmem_we"),
            dmem_be: net("dmem_be"),
            dmem_wdata: net("dmem_wdata"),
            dmem_ready: net("dmem_ready"),
            dmem_rdata: net("dmem_rdata"),
            irq: [net("irq_software"), net("irq_timer"), net("irq_external")],
            rst_n: net("rst_n"),
            dbg_retire: net("dbg_retire"),
            dbg_trap: net("dbg_trap"),
            dbg_pc: net("dbg_pc"),
            rf: [net("rf_we"), net("rf_wa"), net("rf_ra"), net("rf_rb")],
            rvfi: None,
            record: None,
        };
        let mut ram = vec![0; RAM_WORDS];
        ram[..program.len()].copy_from_slice(program);
        let mut bench = Bench {
            sim,
            n,
            ram,
            halted: None,
            lines: 0,
            arm: 0,
            arm_at: 0,
            stalls,
            rng: Rng(seed | 1),
            i_wait: None,
            d_wait: None,
            i_held: None,
            d_held: None,
            cycles: 0,
            retired: 0,
            traps: 0,
            trap_pcs: Vec::new(),
            trap_fetches: Vec::new(),
            retire_at: 0,
            trap_spans: Vec::new(),
            rvfi_x0_reads: 0,
            records: Vec::new(),
        };
        for net in [
            bench.n.imem_ready,
            bench.n.dmem_ready,
            bench.n.irq[0],
            bench.n.irq[1],
            bench.n.irq[2],
            bench.n.rst_n,
        ] {
            bench.sim.set(net, Logic::from_u64(0, 1));
        }
        bench.sim.step();
        bench.sim.step();
        let rst_n = bench.n.rst_n;
        bench.sim.set(rst_n, Logic::from_u64(1, 1));
        bench
    }

    fn get(&mut self, net: NetHandle) -> u32 {
        narrow(self.sim.get(net).to_u64().expect("two-state"))
    }

    fn set(&mut self, net: NetHandle, width: u32, value: u32) {
        self.sim.set(net, Logic::from_u64(u64::from(value), width));
    }

    fn read(&self, addr: u32) -> u32 {
        let index = (addr >> 2) as usize;
        if index < self.ram.len() {
            self.ram[index]
        } else if addr == DEV_IRQ {
            self.lines
        } else {
            0
        }
    }

    fn write(&mut self, addr: u32, value: u32, be: u32) {
        let index = (addr >> 2) as usize;
        if index < self.ram.len() {
            let mask = lanes(be);
            self.ram[index] = (self.ram[index] & !mask) | (value & mask);
        } else {
            match addr {
                DEV_HALT => self.halted = Some(value),
                DEV_IRQ => self.lines = value & 7,
                DEV_ARM => {
                    self.arm = value & 7;
                    self.arm_at = self.cycles + ARM_DELAY;
                }
                _ => {}
            }
        }
    }

    fn handshake(asked: bool, wait: &mut Option<u64>, stalls: u64, rng: &mut Rng) -> bool {
        if !asked {
            assert!(wait.is_none(), "a request was withdrawn unanswered");
            return false;
        }
        let left = wait.unwrap_or_else(|| {
            if stalls == 0 {
                0
            } else {
                rng.next() % (stalls + 1)
            }
        });
        if left == 0 {
            *wait = None;
            true
        } else {
            *wait = Some(left - 1);
            false
        }
    }

    /// One clock edge, with both ports answered and the bus contract
    /// checked.
    fn step(&mut self) {
        if self.arm != 0 && self.cycles >= self.arm_at {
            self.lines |= self.arm;
            self.arm = 0;
        }
        for (bit, net) in self.n.irq.into_iter().enumerate() {
            let level = self.lines >> bit & 1;
            self.set(net, 1, level);
        }
        let i_req = self.get(self.n.imem_req) != 0;
        let i_addr = self.get(self.n.imem_addr);
        let d_req = self.get(self.n.dmem_req) != 0;
        let d_shape = [
            self.get(self.n.dmem_addr),
            self.get(self.n.dmem_we),
            self.get(self.n.dmem_be),
            self.get(self.n.dmem_wdata),
        ];
        if i_req {
            assert_eq!(i_addr & 3, 0, "imem_addr is word aligned");
        }
        if d_req {
            assert_eq!(d_shape[0] & 3, 0, "dmem_addr is word aligned");
        }
        let i_ok = Bench::handshake(i_req, &mut self.i_wait, self.stalls, &mut self.rng);
        if let Some(held) = self.i_held {
            assert_eq!(held, i_addr, "imem_addr moved while its request waited");
        }
        self.i_held = (i_req && !i_ok).then_some(i_addr);
        let d_ok = Bench::handshake(d_req, &mut self.d_wait, self.stalls, &mut self.rng);
        if let Some(held) = self.d_held {
            assert_eq!(held, d_shape, "the data request moved while it waited");
        }
        self.d_held = (d_req && !d_ok).then_some(d_shape);

        let i_data = if i_ok { self.read(i_addr) } else { 0xDEAD_BEEF };
        let d_data = if d_ok {
            self.read(d_shape[0])
        } else {
            0xDEAD_BEEF
        };
        let n = &self.n;
        let (ir, ird, dr, drd) = (n.imem_ready, n.imem_rdata, n.dmem_ready, n.dmem_rdata);
        self.set(ird, 32, i_data);
        self.set(ir, 1, u32::from(i_ok));
        self.set(drd, 32, d_data);
        self.set(dr, 1, u32::from(d_ok));
        // An answer must not move the request it answers.
        assert_eq!(
            self.get(self.n.imem_req) != 0,
            i_req,
            "imem_req moved with its answer"
        );
        assert_eq!(
            self.get(self.n.dmem_req) != 0,
            d_req,
            "dmem_req moved with its answer"
        );
        if d_ok && d_shape[1] != 0 {
            self.write(d_shape[0], d_shape[3], d_shape[2]);
        }
        let [we, wa, ra, rb] = self.n.rf;
        if self.get(we) != 0 {
            let (wa, ra, rb) = (self.get(wa), self.get(ra), self.get(rb));
            assert!(
                wa != ra && wa != rb,
                "clock {}: the register store is written at {wa:#x} while it is read \
                 there (port a {ra:#x}, port b {rb:#x})",
                self.cycles
            );
        }
        self.sim.step();
        self.cycles += 1;
        if self.get(self.n.dbg_retire) != 0 {
            self.retired += 1;
            self.retire_at = self.cycles;
        }
        if self.get(self.n.dbg_trap) != 0 {
            self.traps += 1;
            let pc = self.get(self.n.dbg_pc);
            self.trap_pcs.push(pc);
            let fetch = (self.get(self.n.imem_req), self.get(self.n.imem_addr));
            self.trap_fetches.push(fetch);
            self.trap_spans.push(self.cycles - self.retire_at);
        }
        if let Some([valid, rs1, rs1v, rs2, rs2v]) = self.n.rvfi
            && self.get(valid) != 0
        {
            for (addr, data) in [(rs1, rs1v), (rs2, rs2v)] {
                if self.get(addr) == 0 {
                    self.rvfi_x0_reads += 1;
                    let value = self.get(data);
                    assert_eq!(
                        value, 0,
                        "clock {}: RVFI reports x0 as {value:#x}",
                        self.cycles
                    );
                }
            }
        }
        if let Some(valid) = self.n.record.as_ref().map(|(valid, _)| *valid)
            && self.get(valid) != 0
        {
            let fields = self.n.record.as_ref().map(|(_, f)| f.clone());
            let record = fields.into_iter().flatten().map(|f| self.get(f)).collect();
            self.records.push(record);
        }
    }

    /// Keeps every RVFI record whole, for a core built with `RVFI = 1`.
    fn record_rvfi(&mut self) {
        let top = self.sim.top_name().to_owned();
        let net = |name: &str| {
            let path = format!("{top}.{name}");
            self.sim
                .net(&path)
                .unwrap_or_else(|| panic!("no net {path}"))
        };
        let valid = net("rvfi_valid");
        let fields = RECORD.iter().map(|name| net(name)).collect();
        self.n.record = Some((valid, fields));
    }

    /// Watches the `rvfi_*` source fields too, for a core built with
    /// `RVFI = 1`: x0 must be reported as zero there.
    fn watch_rvfi(&mut self) {
        let top = self.sim.top_name().to_owned();
        let net = |name: &str| {
            let path = format!("{top}.{name}");
            self.sim
                .net(&path)
                .unwrap_or_else(|| panic!("no net {path}"))
        };
        self.n.rvfi = Some([
            net("rvfi_valid"),
            net("rvfi_rs1_addr"),
            net("rvfi_rs1_rdata"),
            net("rvfi_rs2_addr"),
            net("rvfi_rs2_rdata"),
        ]);
    }

    /// Runs until the program writes the halt register.
    fn run(&mut self, limit: u64) {
        while self.halted.is_none() {
            assert!(
                self.cycles < limit,
                "no halt within {limit} cycles, {} instructions retired",
                self.retired
            );
            self.step();
        }
        // Let the halting store retire.
        for _ in 0..80 {
            self.step();
        }
    }

    fn word(&self, addr: u32) -> u32 {
        self.ram[(addr >> 2) as usize]
    }
}

// ---------------------------------------------------------------------------
// Programs
// ---------------------------------------------------------------------------

/// An instruction encoder, given the offset to its target.
type Encoder = fn(i32) -> u32;
/// An encoder of a register-register or shift-immediate instruction.
type RegOp = fn(u32, u32, u32) -> u32;
/// An encoder of a register-immediate instruction.
type ImmOp = fn(u32, u32, i32) -> u32;

/// A program under construction, with labels for the branches and jumps.
#[derive(Default)]
struct Prog {
    words: Vec<u32>,
    labels: BTreeMap<&'static str, usize>,
    fixups: Vec<(usize, &'static str, Encoder)>,
}

impl Prog {
    fn at(&self) -> u32 {
        (self.words.len() * 4) as u32
    }
    fn emit(&mut self, word: u32) -> &mut Self {
        self.words.push(word);
        self
    }
    fn label(&mut self, name: &'static str) -> &mut Self {
        assert!(
            self.labels.insert(name, self.words.len()).is_none(),
            "{name} twice"
        );
        self
    }
    /// An instruction whose offset is to a label, from the encoder `f`.
    fn to(&mut self, name: &'static str, f: Encoder) -> &mut Self {
        self.fixups.push((self.words.len(), name, f));
        self.words.push(0);
        self
    }
    /// `rd = value`, in two instructions or one.
    fn li(&mut self, rd: u32, value: u32) -> &mut Self {
        let low = ((value & 0xFFF) as i32) << 20 >> 20;
        let high = value.wrapping_sub(low as u32);
        if high != 0 {
            self.emit(asm::lui(rd, high));
            if low != 0 {
                self.emit(asm::addi(rd, rd, low));
            }
        } else {
            self.emit(asm::addi(rd, 0, low));
        }
        self
    }
    /// Writes the halt register, then spins, so that nothing after the
    /// program is ever executed.
    fn halt(&mut self) -> &mut Self {
        self.li(31, DEV_HALT)
            .emit(asm::sw(0, 31, 0))
            .emit(asm::jal(0, 0))
    }
    fn finish(&self) -> Vec<u32> {
        let mut words = self.words.clone();
        for (at, name, f) in &self.fixups {
            let target = self.labels[name];
            words[*at] = f(((target as i64 - *at as i64) * 4) as i32);
        }
        words
    }
}

/// Runs a program at every width, with and without wait states, and
/// hands each finished bench to `check`.
fn each_width(program: &[u32], csr: u32, limit: u64, check: impl Fn(u32, &Bench<'_>)) {
    let Some(text) = source() else { return };
    for chunk in WIDTHS {
        let design = design(&text, chunk, csr, 0);
        for stalls in [0, 3] {
            let mut bench = Bench::new(&design, program, stalls, 0x5EED + u64::from(chunk));
            bench.run(limit * 32 / u64::from(chunk) * (1 + stalls));
            check(chunk, &bench);
        }
    }
}

fn alu(op: &str, a: u32, b: u32) -> u32 {
    match op {
        "add" => a.wrapping_add(b),
        "sub" => a.wrapping_sub(b),
        "sll" => a << (b & 31),
        "slt" => u32::from((a as i32) < (b as i32)),
        "sltu" => u32::from(a < b),
        "xor" => a ^ b,
        "srl" => a >> (b & 31),
        "sra" => ((a as i32) >> (b & 31)) as u32,
        "or" => a | b,
        "and" => a & b,
        _ => unreachable!("{op}"),
    }
}

const REG_OPS: [(&str, RegOp); 10] = [
    ("add", asm::add),
    ("sub", asm::sub),
    ("sll", asm::sll),
    ("slt", asm::slt),
    ("sltu", asm::sltu),
    ("xor", asm::xor),
    ("srl", asm::srl),
    ("sra", asm::sra),
    ("or", asm::or),
    ("and", asm::and),
];

const IMM_OPS: [(&str, ImmOp); 6] = [
    ("add", asm::addi),
    ("slt", asm::slti),
    ("sltu", asm::sltiu),
    ("xor", asm::xori),
    ("or", asm::ori),
    ("and", asm::andi),
];

const PAIRS: [(u32, u32); 8] = [
    (0, 0),
    (1, 0xFFFF_FFFF),
    (0x7FFF_FFFF, 1),
    (0x8000_0000, 0x7FFF_FFFF),
    (0x1234_5678, 0x0F0F_F0F0),
    (0xFFFF_FFF0, 0xFFFF_FFF0),
    (0xDEAD_BEEF, 0x0000_0021),
    (5, 0x8000_0000),
];

const IMMS: [i32; 6] = [0, 1, -1, 0x7FF, -0x800, 0x123];

#[test]
fn alu_results_at_every_width() {
    let mut p = Prog::default();
    let mut expect = Vec::new();
    p.li(10, RESULTS);
    let mut off = 0;
    let mut store = |p: &mut Prog, reg: u32, value: u32, off: &mut i32| {
        p.emit(asm::sw(reg, 10, *off));
        expect.push(value);
        *off += 4;
        if *off == 2044 {
            p.emit(asm::addi(10, 10, 2044));
            *off = 0;
        }
    };
    for (a, b) in PAIRS {
        p.li(5, a).li(6, b);
        for (name, f) in REG_OPS {
            let want = alu(name, a, b);
            p.emit(f(7, 5, 6));
            store(&mut p, 7, want, &mut off);
            // The destination is the first source, then the second.
            p.li(8, a).emit(f(8, 8, 6));
            store(&mut p, 8, want, &mut off);
            p.li(9, b).emit(f(9, 5, 9));
            store(&mut p, 9, want, &mut off);
        }
        for imm in IMMS {
            for (name, f) in IMM_OPS {
                p.emit(f(7, 5, imm));
                store(&mut p, 7, alu(name, a, imm as u32), &mut off);
            }
        }
    }
    // A write to x0 is dropped, and x0 reads as zero.
    p.emit(asm::addi(0, 5, 99)).emit(asm::add(7, 0, 0));
    store(&mut p, 7, 0, &mut off);
    p.halt();
    let program = p.finish();
    each_width(&program, 1, 40_000, |chunk, bench| {
        for (i, want) in expect.iter().enumerate() {
            let got = bench.word(RESULTS + 4 * i as u32);
            assert_eq!(got, *want, "CHUNK={chunk}: result {i}");
        }
    });
}

/// The value a CSR immediate instruction's encoder in `asm` lacks.
fn csrrci(rd: u32, csr: u32, imm: u32) -> u32 {
    (csr << 20) | (imm << 15) | (0b111 << 12) | (rd << 7) | 0x73
}

const MSTATUS: u32 = 0x300;
const MISA: u32 = 0x301;
const MIE: u32 = 0x304;
const MTVEC: u32 = 0x305;
const MSTATUSH: u32 = 0x310;
const MSCRATCH: u32 = 0x340;
const MEPC: u32 = 0x341;
const MCAUSE: u32 = 0x342;
const MTVAL: u32 = 0x343;
const MIP: u32 = 0x344;
const MVENDORID: u32 = 0xF11;
const MHARTID: u32 = 0xF14;

/// A program that stores a sequence of results, with the values it should
/// have stored beside it.
struct Checked {
    p: Prog,
    expect: Vec<u32>,
    off: i32,
}

impl Checked {
    fn new() -> Checked {
        let mut p = Prog::default();
        p.li(10, RESULTS);
        Checked {
            p,
            expect: Vec::new(),
            off: 0,
        }
    }
    /// Stores `reg`, which should hold `value`.
    fn check(&mut self, reg: u32, value: u32) {
        self.p.emit(asm::sw(reg, 10, self.off));
        self.expect.push(value);
        self.off += 4;
        if self.off == 2044 {
            self.p.emit(asm::addi(10, 10, 2044));
            self.off = 0;
        }
    }
    fn verify(&self, chunk: u32, bench: &Bench<'_>) {
        for (i, want) in self.expect.iter().enumerate() {
            let got = bench.word(RESULTS + 4 * i as u32);
            assert_eq!(
                got, *want,
                "CHUNK={chunk}: result {i}: {got:#x} for {want:#x}"
            );
        }
    }
}

#[test]
fn shifts_by_every_amount() {
    let mut c = Checked::new();
    for v in [0x8000_0001_u32, 0x1234_5678, 0xF0F0_0F0F] {
        c.p.li(5, v);
        for sh in 0..32 {
            // The register forms use only rs2[4:0].
            c.p.li(6, sh | 0xA5A5_A5A0 & !31);
            let regs: [(&str, RegOp); 3] =
                [("sll", asm::sll), ("srl", asm::srl), ("sra", asm::sra)];
            for (name, f) in regs {
                c.p.emit(f(7, 5, 6));
                c.check(7, alu(name, v, sh));
                // Into the first source, and into the second.
                c.p.li(8, v).emit(f(8, 8, 6));
                c.check(8, alu(name, v, sh));
                c.p.emit(asm::addi(9, 6, 0)).emit(f(9, 5, 9));
                c.check(9, alu(name, v, sh));
            }
            let imms: [(&str, RegOp); 3] =
                [("sll", asm::slli), ("srl", asm::srli), ("sra", asm::srai)];
            for (name, f) in imms {
                c.p.emit(f(7, 5, sh));
                c.check(7, alu(name, v, sh));
                c.p.li(8, v).emit(f(8, 8, sh));
                c.check(8, alu(name, v, sh));
            }
        }
    }
    c.p.halt();
    let program = c.p.finish();
    each_width(&program, 1, 60_000, |chunk, bench| c.verify(chunk, bench));
}

#[test]
fn loads_and_stores_every_width_and_offset() {
    let mut c = Checked::new();
    // What memory should hold, a byte at a time.
    let mut golden = [0_u8; 64];
    let values = [0x8182_8384_u32, 0x7F01_FE80, 0xDEAD_BEEF, 0x0000_8001];
    c.p.li(11, SCRATCH);
    for (round, value) in values.iter().enumerate() {
        c.p.li(5, *value);
        let base = 16 * round as i32;
        // A word, then bytes and half-words over it at every offset.
        c.p.emit(asm::sw(5, 11, base));
        golden[base as usize..base as usize + 4].copy_from_slice(&value.to_le_bytes());
        c.p.emit(asm::sw(5, 11, base + 4));
        golden[base as usize + 4..base as usize + 8].copy_from_slice(&value.to_le_bytes());
        for off in 0..4 {
            c.p.li(6, value.rotate_left(8 * off as u32) ^ 0x5A);
            let a = base + 4 + off;
            c.p.emit(asm::sb(6, 11, a));
            golden[a as usize] = (value.rotate_left(8 * off as u32) ^ 0x5A) as u8;
        }
        for off in [0, 2] {
            c.p.li(6, !value);
            let a = base + 8 + off;
            c.p.emit(asm::sh(6, 11, a));
            golden[a as usize..a as usize + 2].copy_from_slice(&(!value as u16).to_le_bytes());
        }
        // Everything back, every way.
        for w in 0..3 {
            let wbase = base + 4 * w;
            let word =
                |a: i32| u32::from_le_bytes(golden[a as usize..a as usize + 4].try_into().unwrap());
            c.p.emit(asm::lw(7, 11, wbase));
            c.check(7, word(wbase));
            for off in 0..4 {
                let byte = golden[(wbase + off) as usize];
                c.p.emit(asm::lb(7, 11, wbase + off));
                c.check(7, byte as i8 as i32 as u32);
                c.p.emit(asm::lbu(7, 11, wbase + off));
                c.check(7, u32::from(byte));
            }
            for off in [0, 2] {
                let a = (wbase + off) as usize;
                let half = u16::from_le_bytes([golden[a], golden[a + 1]]);
                c.p.emit(asm::lh(7, 11, wbase + off));
                c.check(7, half as i16 as i32 as u32);
                c.p.emit(asm::lhu(7, 11, wbase + off));
                c.check(7, u32::from(half));
            }
        }
    }
    // A negative offset, and a load into its own base register.
    c.p.li(12, SCRATCH + 8).emit(asm::lw(12, 12, -8));
    c.check(12, u32::from_le_bytes(golden[0..4].try_into().unwrap()));
    c.p.halt();
    let program = c.p.finish();
    each_width(&program, 1, 40_000, |chunk, bench| c.verify(chunk, bench));
}

#[test]
fn branches_jumps_and_links() {
    let mut c = Checked::new();
    type Branch = fn(u32, u32, i32) -> u32;
    let branches: [(&str, Branch); 6] = [
        ("beq", asm::beq),
        ("bne", asm::bne),
        ("blt", asm::blt),
        ("bge", asm::bge),
        ("bltu", asm::bltu),
        ("bgeu", asm::bgeu),
    ];
    for (a, b) in PAIRS.iter().chain([(3, 3), (0xFFFF_FFFF, 0)].iter()) {
        c.p.li(5, *a).li(6, *b);
        for (name, f) in branches {
            let taken = match name {
                "beq" => a == b,
                "bne" => a != b,
                "blt" => (*a as i32) < (*b as i32),
                "bge" => (*a as i32) >= (*b as i32),
                "bltu" => a < b,
                _ => a >= b,
            };
            // x7 is 0 if the branch skipped the instruction after it.
            c.p.emit(asm::addi(7, 0, 0))
                .emit(f(5, 6, 8))
                .emit(asm::addi(7, 0, 1));
            c.check(7, u32::from(!taken));
        }
    }
    // A loop: 1 + 2 + ... + 10, counted down with a backward branch.
    c.p.emit(asm::addi(5, 0, 10)).emit(asm::addi(7, 0, 0));
    c.p.label("loop")
        .emit(asm::add(7, 7, 5))
        .emit(asm::addi(5, 5, -1));
    c.p.to("loop", |off| asm::bne(5, 0, off));
    c.check(7, 55);
    // JAL links the next address and goes where it says.
    let at = c.p.at();
    c.p.to("over", |off| asm::jal(1, off));
    c.p.emit(asm::addi(7, 0, 99));
    c.p.label("over");
    c.check(1, at + 4);
    // LUI and AUIPC.
    c.p.emit(asm::lui(7, 0xABCD_E000));
    c.check(7, 0xABCD_E000);
    let at = c.p.at();
    c.p.emit(asm::auipc(7, 0x8765_4000));
    c.check(7, at.wrapping_add(0x8765_4000));
    // JALR to an address made with AUIPC, with bit 0 of the sum set and
    // cleared, linking into its own base register.
    let at = c.p.at();
    c.p.emit(asm::auipc(5, 0));
    c.p.emit(asm::jalr(5, 5, 13)); // at + 4 + ... : the target is at + 12
    c.p.emit(asm::addi(7, 0, 98));
    c.p.emit(asm::addi(7, 0, 97));
    c.check(5, at + 8);
    // A negative JALR offset, backwards to a stub that comes back.
    c.p.to("past_stub", |off| asm::jal(0, off));
    c.p.label("stub")
        .emit(asm::addi(8, 0, 77))
        .emit(asm::jalr(0, 1, 0));
    c.p.label("past_stub");
    let at = c.p.at();
    c.p.emit(asm::auipc(9, 0));
    c.p.emit(asm::jalr(1, 9, -8)); // back to stub
    c.check(8, 77);
    c.check(1, at + 8);
    c.p.halt();
    let program = c.p.finish();
    each_width(&program, 1, 20_000, |chunk, bench| c.verify(chunk, bench));
}

#[test]
fn a_recursive_function_on_the_stack() {
    let (sp, ra, a0, t0, t1) = (2, 1, 10, 5, 6);
    let mut p = Prog::default();
    p.li(sp, STACK).emit(asm::addi(a0, 0, 12));
    p.to("fib", |off| asm::jal(1, off));
    p.li(t0, RESULTS)
        .emit(asm::sw(a0, t0, 0))
        .emit(asm::sw(sp, t0, 4));
    p.halt();
    p.label("fib").emit(asm::slti(t1, a0, 2));
    p.to("recurse", |off| asm::beq(6, 0, off));
    p.emit(asm::jalr(0, ra, 0));
    p.label("recurse")
        .emit(asm::addi(sp, sp, -12))
        .emit(asm::sw(ra, sp, 8))
        .emit(asm::sw(a0, sp, 4))
        .emit(asm::addi(a0, a0, -1));
    p.to("fib", |off| asm::jal(1, off));
    p.emit(asm::sw(a0, sp, 0))
        .emit(asm::lw(a0, sp, 4))
        .emit(asm::addi(a0, a0, -2));
    p.to("fib", |off| asm::jal(1, off));
    p.emit(asm::lw(t0, sp, 0))
        .emit(asm::add(a0, a0, t0))
        .emit(asm::lw(ra, sp, 8))
        .emit(asm::addi(sp, sp, 12))
        .emit(asm::jalr(0, ra, 0));
    let program = p.finish();
    each_width(&program, 1, 60_000, |chunk, bench| {
        assert_eq!(bench.word(RESULTS), 144, "CHUNK={chunk}: fib(12)");
        assert_eq!(
            bench.word(RESULTS + 4),
            STACK,
            "CHUNK={chunk}: the stack pointer"
        );
    });
}

/// Where the trap handler sits.
const HANDLER: u32 = 0x6000;

/// The handler: it logs `mcause`, `mepc`, `mtval` and `mstatus`, four
/// words an entry, from `x28` up; steps past an exception; and for an
/// interrupt lowers every line and returns to where it was taken.
fn handler() -> Vec<u32> {
    let (log, t, dev) = (28, 29, 27);
    let mut h = Prog::default();
    for (i, csr) in [MCAUSE, MEPC, MTVAL, MSTATUS].into_iter().enumerate() {
        h.emit(asm::csrrs(t, csr, 0))
            .emit(asm::sw(t, log, 4 * i as i32));
    }
    h.emit(asm::addi(log, log, 16))
        .emit(asm::csrrs(t, MCAUSE, 0));
    h.to("irq", |off| asm::blt(29, 0, off));
    h.emit(asm::csrrs(t, MEPC, 0))
        .emit(asm::addi(t, t, 4))
        .emit(asm::csrrw(0, MEPC, t))
        .emit(asm::mret());
    h.label("irq")
        .li(dev, DEV_IRQ)
        .emit(asm::sw(0, dev, 0))
        .emit(asm::mret());
    h.finish()
}

/// A program with the handler placed at `HANDLER`.
fn with_handler(main: &[u32]) -> Vec<u32> {
    let at = (HANDLER / 4) as usize;
    assert!(main.len() <= at, "the program runs into the handler");
    let mut image = main.to_vec();
    image.resize(at, 0);
    image.extend(handler());
    image
}

#[test]
fn traps_csrs_and_interrupts() {
    let mut c = Checked::new();
    // (mcause, mepc, mtval, mstatus) for every trap, in order.
    let mut log: Vec<[u32; 4]> = Vec::new();
    let (dev, arm) = (27, 26);
    c.p.li(28, LOG).li(dev, DEV_IRQ).li(arm, DEV_ARM);
    // mtvec drops bits 1:0 of what is written.
    c.p.li(5, HANDLER | 3)
        .emit(asm::csrrw(0, MTVEC, 5))
        .emit(asm::csrrs(6, MTVEC, 0));
    c.check(6, HANDLER);

    let exc = |log: &mut Vec<[u32; 4]>, cause: u32, pc: u32, tval: u32| {
        log.push([cause, pc, tval, 0x1800]);
    };
    exc(&mut log, 11, c.p.at(), 0);
    c.p.emit(asm::ecall());
    exc(&mut log, 3, c.p.at(), c.p.at());
    c.p.emit(asm::ebreak());
    exc(&mut log, 2, c.p.at(), asm::illegal());
    c.p.emit(asm::illegal());
    // A JALR with funct3 = 1 is illegal, and mtval is all of its bits:
    // bit 0 is not cleared as a JALR's target's would be.
    let insn = asm::jalr(0, 0, 0) | 1 << 12;
    exc(&mut log, 2, c.p.at(), insn);
    c.p.emit(insn);
    // Misaligned loads and stores, and the ones that are not.
    c.p.li(5, SCRATCH + 1);
    exc(&mut log, 4, c.p.at(), SCRATCH + 1);
    c.p.emit(asm::lw(6, 5, 0));
    exc(&mut log, 4, c.p.at(), SCRATCH + 1);
    c.p.emit(asm::lh(6, 5, 0));
    exc(&mut log, 4, c.p.at(), SCRATCH + 3);
    c.p.emit(asm::lhu(6, 5, 2));
    c.p.emit(asm::lbu(6, 5, 0));
    exc(&mut log, 6, c.p.at(), SCRATCH + 2);
    c.p.emit(asm::sw(6, 5, 1));
    exc(&mut log, 6, c.p.at(), SCRATCH + 1);
    c.p.emit(asm::sh(6, 5, 0));
    c.p.emit(asm::sh(6, 5, 1));
    // Jumps to an address that is not a multiple of four trap on the
    // jump, which neither links nor goes.
    c.p.emit(asm::addi(1, 0, 0x55));
    let base = c.p.at();
    c.p.emit(asm::auipc(5, 0));
    exc(&mut log, 0, c.p.at(), base + 10);
    c.p.emit(asm::jalr(1, 5, 10));
    exc(&mut log, 0, c.p.at(), base + 10);
    c.p.emit(asm::jalr(1, 5, 11));
    exc(&mut log, 0, c.p.at(), c.p.at() + 6);
    c.p.emit(asm::jal(1, 6));
    exc(&mut log, 0, c.p.at(), c.p.at() + 6);
    c.p.emit(asm::beq(0, 0, 6));
    c.p.emit(asm::bne(0, 0, 6));
    c.check(1, 0x55);

    // The CSRs, read and written every way.
    c.p.li(5, 0x1234_5678).emit(asm::csrrw(6, MSCRATCH, 5));
    c.check(6, 0);
    c.p.emit(asm::csrrs(7, MSCRATCH, 0));
    c.check(7, 0x1234_5678);
    c.p.emit(asm::addi(5, 0, 0xF0))
        .emit(asm::csrrc(7, MSCRATCH, 5));
    c.check(7, 0x1234_5678);
    c.p.emit(asm::csrrsi(7, MSCRATCH, 0x1F));
    c.check(7, 0x1234_5608);
    c.p.emit(csrrci(7, MSCRATCH, 3));
    c.check(7, 0x1234_561F);
    c.p.emit(asm::csrrwi(7, MSCRATCH, 0x15));
    c.check(7, 0x1234_561C);
    c.p.emit(asm::csrrs(7, MSCRATCH, 0));
    c.check(7, 0x15);
    for (csr, value) in [
        (MISA, 0x4000_0100),
        (MHARTID, 0),
        (MVENDORID, 0),
        (MSTATUSH, 0),
        // MRET has set MPIE.
        (MSTATUS, 0x1880),
    ] {
        c.p.emit(asm::csrrs(7, csr, 0));
        c.check(7, value);
    }
    // Writable bits only.
    c.p.li(5, 0xFFFF_FFFF);
    for (csr, value) in [(MIE, 0x888), (MCAUSE, 0x8000_000F), (MEPC, 0xFFFF_FFFC)] {
        c.p.emit(asm::csrrw(0, csr, 5)).emit(asm::csrrs(7, csr, 0));
        c.check(7, value);
    }
    c.p.emit(asm::csrrw(0, MIE, 0));
    c.p.li(5, 0xCAFE_F00D)
        .emit(asm::csrrw(0, MTVAL, 5))
        .emit(asm::csrrs(7, MTVAL, 0));
    c.check(7, 0xCAFE_F00D);
    // misa takes a write and keeps its value.
    c.p.emit(asm::csrrw(0, MISA, 5))
        .emit(asm::csrrs(7, MISA, 0));
    c.check(7, 0x4000_0100);
    // mip is the three lines.
    c.p.emit(asm::addi(5, 0, 7))
        .emit(asm::sw(5, dev, 0))
        .emit(asm::csrrs(7, MIP, 0));
    c.check(7, 0x888);
    c.p.emit(asm::sw(0, dev, 0)).emit(asm::csrrs(7, MIP, 0));
    c.check(7, 0);
    // An unknown CSR, and writes to a read-only one.
    for insn in [
        asm::csrrs(7, 0x7C0, 0),
        asm::csrrw(0, MHARTID, 5),
        asm::csrrs(7, MHARTID, 5),
    ] {
        exc(&mut log, 2, c.p.at(), insn);
        c.p.emit(insn);
    }
    c.p.emit(asm::csrrs(7, MHARTID, 0));
    c.check(7, 0);

    // Interrupts, enabled: each is taken after the store that raises it.
    c.p.li(5, 0x888)
        .emit(asm::csrrw(0, MIE, 5))
        .emit(asm::csrrsi(0, MSTATUS, 8));
    c.p.emit(asm::csrrs(7, MSTATUS, 0));
    c.check(7, 0x1888);
    for (lines, cause) in [(2, 0x8000_0007), (7, 0x8000_000B), (3, 0x8000_0003)] {
        c.p.emit(asm::addi(5, 0, lines)).emit(asm::sw(5, dev, 0));
        log.push([cause, c.p.at(), 0, 0x1880]);
    }
    // WFI waits for a line whether or not interrupts are enabled.
    c.p.emit(csrrci(0, MSTATUS, 8));
    c.p.emit(asm::addi(5, 0, 2))
        .emit(asm::sw(5, arm, 0))
        .emit(asm::wfi());
    c.p.emit(asm::addi(7, 0, 0x77)).emit(asm::sw(0, dev, 0));
    c.check(7, 0x77);
    c.p.emit(asm::csrrsi(0, MSTATUS, 8));
    c.p.emit(asm::addi(5, 0, 2))
        .emit(asm::sw(5, arm, 0))
        .emit(asm::wfi());
    log.push([0x8000_0007, c.p.at(), 0, 0x1880]);
    // MRET restored MIE from MPIE and set MPIE.
    c.p.emit(asm::csrrs(7, MSTATUS, 0));
    c.check(7, 0x1888);
    c.p.emit(csrrci(0, MSTATUS, 8));
    c.p.halt();

    let program = with_handler(&c.p.finish());
    each_width(&program, 1, 40_000, |chunk, bench| {
        c.verify(chunk, bench);
        for (i, entry) in log.iter().enumerate() {
            let at = LOG + 16 * i as u32;
            let got = [0, 4, 8, 12].map(|o| bench.word(at + o));
            assert_eq!(
                got, *entry,
                "CHUNK={chunk}: trap {i}: [mcause, mepc, mtval, mstatus] = {got:x?}, not {entry:x?}"
            );
        }
        let after = LOG + 16 * log.len() as u32;
        assert_eq!(bench.word(after), 0, "CHUNK={chunk}: a trap too many");
        assert_eq!(
            bench.traps,
            log.len() as u64,
            "CHUNK={chunk}: dbg_trap pulses"
        );
        // dbg_pc names the instruction that trapped, or for an interrupt
        // the one it was taken before: mepc, either way.
        let mepcs: Vec<u32> = log.iter().map(|entry| entry[1]).collect();
        assert_eq!(
            bench.trap_pcs, mepcs,
            "CHUNK={chunk}: dbg_pc at each dbg_trap"
        );
        // One rule for exceptions and interrupts alike: the pulse is in
        // the first clock of the handler's first fetch.
        for (i, fetch) in bench.trap_fetches.iter().enumerate() {
            assert_eq!(
                *fetch,
                (1, HANDLER),
                "CHUNK={chunk}: trap {i}: [imem_req, imem_addr] with dbg_trap"
            );
        }
    });
}

/// Where a `CSR = 0` core is told to go on an exception.
const TRAP_VECTOR: u32 = 0x6000;

/// With `CSR = 0`, every instruction the `CSR = 1` core would trap on —
/// an illegal word, every SYSTEM instruction (ECALL, EBREAK, MRET, WFI and
/// the CSR instructions, none of which this build has), a misaligned load
/// or store, a jump or taken branch to an address that is not a multiple
/// of four — goes to `TRAP_VECTOR` having changed nothing else: no
/// register, no memory, no bus access, no link. `dbg_trap` pulses for
/// each, in the first clock of the fetch from `TRAP_VECTOR`, with `dbg_pc`
/// the instruction's address. The instructions that must not trap (an
/// untaken misaligned branch, a JALR whose sum has only bit 0 set, aligned
/// narrow accesses) do not.
///
/// Would catch: any of those cases doing something else (it used to be a
/// no-op for SYSTEM, and unspecified for the rest: a misaligned JALR left
/// the pc's bit 1 set while `imem_addr` dropped it); a trap that writes a
/// register or memory; a `dbg_trap` that is missing, extra, or names the
/// wrong instruction. Would not catch: encodings this program does not
/// try; the illegal-instruction decode is shared with `CSR = 1`, where
/// `traps_csrs_and_interrupts` and the model comparison cover it.
#[test]
fn without_csrs_every_exception_goes_to_the_trap_vector() {
    let Some(text) = source() else { return };
    // The handler counts in x29 and goes back to x30.
    let mut h = Prog::default();
    h.emit(asm::addi(29, 29, 1)).emit(asm::jalr(0, 30, 0));
    let handler = h.finish();

    let mut c = Checked::new();
    let mut faults = Vec::new();
    c.p.li(5, SCRATCH).li(6, 0x5A5A_A5A5).li(7, 0x77).li(29, 0);
    c.p.li(8, 0x1122_3344).emit(asm::sw(8, 5, 0));
    // Each fault comes after x30 is set to the address that follows it.
    let mut fault = |c: &mut Checked, insn: u32| {
        c.p.emit(asm::auipc(30, 0)).emit(asm::addi(30, 30, 12));
        faults.push(c.p.at());
        c.p.emit(insn);
    };
    for insn in [
        asm::illegal(),
        asm::ecall(),
        asm::ebreak(),
        asm::mret(),
        asm::wfi(),
        asm::csrrw(7, MSCRATCH, 6),
        asm::csrrs(7, MISA, 0),
        asm::csrrwi(7, MSCRATCH, 3),
        csrrci(7, MSTATUS, 8),
        asm::lw(7, 5, 1),
        asm::lw(7, 5, 2),
        asm::lh(7, 5, 3),
        asm::lhu(7, 5, 1),
        asm::sw(6, 5, 2),
        asm::sh(6, 5, 1),
        asm::sh(6, 5, 3),
        asm::jal(7, 6),
        asm::beq(0, 0, 6),
        asm::bge(0, 0, -2),
    ] {
        fault(&mut c, insn);
    }
    // A JALR to a target with bit 1 set, linking into x7: x9 holds an
    // aligned address, and the sum is two past it.
    c.p.emit(asm::auipc(9, 0));
    fault(&mut c, asm::jalr(7, 9, 2 + 8));
    c.check(29, 19 + 1);
    // Nothing above wrote x7 or the word at SCRATCH.
    c.check(7, 0x77);
    c.p.emit(asm::lw(8, 5, 0));
    c.check(8, 0x1122_3344);
    // These do not trap: an untaken misaligned branch, a JALR whose sum
    // has bit 0 set (it is cleared), aligned narrow accesses.
    c.p.emit(asm::bne(0, 0, 6));
    let at = c.p.at();
    c.p.emit(asm::auipc(9, 0))
        .emit(asm::jalr(7, 9, 13))
        .emit(asm::addi(7, 0, 1));
    c.check(7, at + 8);
    c.p.emit(asm::lh(8, 5, 2)).emit(asm::sh(6, 5, 2));
    c.check(8, 0x1122);
    c.p.emit(asm::lbu(8, 5, 3));
    c.check(8, 0xA5);
    c.check(29, 20);
    c.p.halt();
    let main = c.p.finish();
    let at = (TRAP_VECTOR / 4) as usize;
    let mut program = main.clone();
    program.resize(at, 0);
    program.extend(handler);

    let vector = format!("32'h{TRAP_VECTOR:08x}");
    for chunk in WIDTHS {
        let design = design_with(&text, chunk, 0, 0, &[("TRAP_VECTOR", vector.as_str())]);
        for stalls in [0, 3] {
            let mut bench = Bench::new(&design, &program, stalls, 0xC0 + u64::from(chunk));
            bench.run(400_000 * (1 + stalls));
            c.verify(chunk, &bench);
            assert_eq!(
                bench.trap_pcs, faults,
                "CHUNK={chunk}: dbg_pc at each dbg_trap"
            );
            for (i, fetch) in bench.trap_fetches.iter().enumerate() {
                assert_eq!(
                    *fetch,
                    (1, TRAP_VECTOR),
                    "CHUNK={chunk}: trap {i}: [imem_req, imem_addr] with dbg_trap"
                );
            }
        }
    }
}

/// **A taken branch to an address that is not a multiple of four traps,
/// and an untaken one does not**, for all six branches over operands that
/// make each of them go both ways, forwards and backwards, at every width,
/// with and without CSRs, with and without wait states.
///
/// With `CSR = 1` each trap is checked for `mcause` 0, `mepc` the branch
/// and `mtval` its target; with `CSR = 0` for going to `TRAP_VECTOR`. For
/// both: the number of traps, `dbg_pc` at each `dbg_trap` (the branch),
/// the handler's fetch in that clock, that the program goes on at the
/// instruction after the branch either way (never at the target), and —
/// without wait states — the clocks from the branch's fetch to the
/// handler's: 3N + 4 with CSRs and 2N + 3 without, what they were when the
/// trap was decided at `EXEC`'s last step rather than at `EXEC2`'s prime.
///
/// Would catch: a misaligned branch that traps when not taken, or not
/// when taken, for any condition or sign of offset; a trap with the wrong
/// cause, `mepc` or `mtval`; one that goes to the target, or comes back
/// anywhere but after the branch; a trap a clock longer or shorter. Each
/// of the first three was planted in the RTL and this test failed on it
/// (2026-12-10). Would not catch: a branch whose condition is wrong in a
/// way `branches_jumps_and_links` does not see either; offsets whose bit
/// 1 is clear (those are aligned, and that test takes them).
#[test]
fn misaligned_branches_trap_only_when_taken() {
    let Some(text) = source() else { return };
    type Branch = fn(u32, u32, i32) -> u32;
    let branches: [(&str, Branch); 6] = [
        ("beq", asm::beq),
        ("bne", asm::bne),
        ("blt", asm::blt),
        ("bge", asm::bge),
        ("bltu", asm::bltu),
        ("bgeu", asm::bgeu),
    ];
    let pairs: [(u32, u32); 6] = [
        (5, 5),
        (5, 7),
        (7, 5),
        (0xFFFF_FFFF, 1),
        (1, 0xFFFF_FFFF),
        (0x8000_0000, 0x7FFF_FFFF),
    ];
    let offsets = [6, -2, 10, -6, 2];
    for csr in [0, 1] {
        // The handler counts traps in x29, logs (mcause, mepc, mtval) from
        // x28 up when there are CSRs, and goes back to x30.
        let (log_reg, t) = (28, 31);
        let mut h = Prog::default();
        if csr == 1 {
            for (i, c) in [MCAUSE, MEPC, MTVAL].into_iter().enumerate() {
                h.emit(asm::csrrs(t, c, 0))
                    .emit(asm::sw(t, log_reg, 4 * i as i32));
            }
            h.emit(asm::addi(log_reg, log_reg, 12));
        }
        h.emit(asm::addi(29, 29, 1)).emit(asm::jalr(0, 30, 0));
        let handler = h.finish();

        let mut c = Checked::new();
        c.p.li(log_reg, LOG).li(29, 0).li(7, 0);
        if csr == 1 {
            c.p.li(5, HANDLER).emit(asm::csrrw(0, MTVEC, 5));
        }
        let mut traps: Vec<(u32, u32)> = Vec::new();
        let mut cases = 0;
        let mut k = 0;
        for (a, b) in pairs {
            c.p.li(5, a).li(6, b);
            for (name, f) in branches {
                let taken = match name {
                    "beq" => a == b,
                    "bne" => a != b,
                    "blt" => (a as i32) < (b as i32),
                    "bge" => (a as i32) >= (b as i32),
                    "bltu" => a < b,
                    _ => a >= b,
                };
                let off = offsets[k % offsets.len()];
                k += 1;
                // x30 is the address after the branch, where the handler
                // returns to; x7 counts the arrivals there.
                c.p.emit(asm::auipc(30, 0)).emit(asm::addi(30, 30, 12));
                let at = c.p.at();
                if taken {
                    traps.push((at, at.wrapping_add(off as u32)));
                }
                c.p.emit(f(5, 6, off)).emit(asm::addi(7, 7, 1));
                cases += 1;
            }
        }
        c.check(29, traps.len() as u32);
        c.check(7, cases);
        c.p.halt();
        let mut program = c.p.finish();
        let at = (HANDLER / 4) as usize;
        assert!(program.len() <= at, "the program runs into the handler");
        program.resize(at, 0);
        program.extend(handler);
        let vector = format!("32'h{HANDLER:08x}");

        for chunk in WIDTHS {
            let design = design_with(&text, chunk, csr, 0, &[("TRAP_VECTOR", vector.as_str())]);
            let n = u64::from(32 / chunk);
            for stalls in [0, 3] {
                let seed = 0xB4 + u64::from(chunk) + 16 * u64::from(csr);
                let mut bench = Bench::new(&design, &program, stalls, seed);
                bench.run(200_000 * (1 + stalls));
                let at = format!("CSR={csr} CHUNK={chunk} stalls={stalls}");
                for (i, want) in c.expect.iter().enumerate() {
                    let got = bench.word(RESULTS + 4 * i as u32);
                    assert_eq!(got, *want, "{at}: result {i}: {got:#x} for {want:#x}");
                }
                let pcs: Vec<u32> = traps.iter().map(|(pc, _)| *pc).collect();
                assert_eq!(bench.trap_pcs, pcs, "{at}: dbg_pc at each dbg_trap");
                for (i, fetch) in bench.trap_fetches.iter().enumerate() {
                    assert_eq!(
                        *fetch,
                        (1, HANDLER),
                        "{at}: trap {i}: [imem_req, imem_addr] with dbg_trap"
                    );
                }
                if csr == 1 {
                    for (i, (pc, target)) in traps.iter().enumerate() {
                        let entry = LOG + 12 * i as u32;
                        let got = [0, 4, 8].map(|o| bench.word(entry + o));
                        assert_eq!(
                            got,
                            [0, *pc, *target],
                            "{at}: trap {i}: [mcause, mepc, mtval]"
                        );
                    }
                }
                if stalls == 0 {
                    let want = if csr == 1 { 3 * n + 4 } else { 2 * n + 3 };
                    for (i, span) in bench.trap_spans.iter().enumerate() {
                        assert_eq!(
                            *span, want,
                            "{at}: trap {i}: clocks from the branch's fetch to the handler's"
                        );
                    }
                }
            }
        }
    }
}

/// When an exception is found, which decides what it costs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Found {
    /// When the instruction is decoded: an illegal word (with `CSR = 0`
    /// every SYSTEM word), ECALL, EBREAK, a misaligned JAL.
    Decoded,
    /// At the end of `EXEC`: a misaligned load, store or JALR.
    EndOfExec,
    /// At `EXEC2`'s prime: a taken branch to a misaligned target.
    Exec2Prime,
}

impl Found {
    /// Clocks from the first of the instruction's fetch to the first of
    /// the handler's, with memories that answer at once: the README's
    /// figures ("Clocks an instruction"), for `n` = 32 / `CHUNK`.
    fn clocks(self, csr: u32, n: u64) -> u64 {
        match (self, csr) {
            (Found::Decoded, 0) => n + 3,
            (Found::Decoded, _) => 2 * n + 4,
            (_, 0) => 2 * n + 3,
            _ => 3 * n + 4,
        }
    }
}

/// One instruction of [`every_trap`] that traps.
struct Trap {
    /// Its address.
    at: u32,
    insn: u32,
    found: Found,
    /// The sources its record names, `(register, value)`, or `(0, 0)` for
    /// none: an instruction whose encoding is legal names the registers
    /// it reads, trap or not; an illegal word names none.
    rs1: (u32, u32),
    rs2: (u32, u32),
}

/// The base register [`every_trap`]'s loads and stores use (x5).
const TRAP_BASE: u32 = SCRATCH;
/// What [`every_trap`] keeps in x6, the data its stores would write.
const TRAP_DATA: u32 = 0x5A5A_A5A5;

/// A program that takes every kind of exception the core has, each from
/// the instruction after a plain ADDI and each coming back after itself,
/// with a handler at `TRAP_VECTOR` that counts them in x29 and goes back
/// to x30. With `CSR = 1` it sets `mtvec` first, and leaves out the SYSTEM
/// words that build has (MRET, WFI, the CSR instructions), which do not
/// trap there.
fn every_trap(csr: u32) -> (Vec<u32>, Vec<Trap>) {
    let mut p = Prog::default();
    if csr == 1 {
        p.li(5, TRAP_VECTOR).emit(asm::csrrw(0, MTVEC, 5));
    }
    p.li(5, TRAP_BASE).li(6, TRAP_DATA).li(29, 0);
    let mut traps = Vec::new();
    let mut trap = |p: &mut Prog, insn: u32, found: Found, rs1: (u32, u32), rs2: (u32, u32)| {
        p.emit(asm::auipc(30, 0)).emit(asm::addi(30, 30, 12));
        traps.push(Trap {
            at: p.at(),
            insn,
            found,
            rs1,
            rs2,
        });
        p.emit(insn);
    };
    let none = (0, 0);
    let (x5, x6) = ((5, TRAP_BASE), (6, TRAP_DATA));
    let mut decoded = vec![asm::illegal(), asm::ecall(), asm::ebreak()];
    if csr == 0 {
        decoded.extend([
            asm::mret(),
            asm::wfi(),
            asm::csrrw(7, MSCRATCH, 6),
            asm::csrrs(7, MISA, 0),
            asm::csrrwi(7, MSCRATCH, 3),
            csrrci(7, MSTATUS, 8),
        ]);
    }
    decoded.push(asm::jal(7, 6));
    for insn in decoded {
        trap(&mut p, insn, Found::Decoded, none, none);
    }
    for insn in [asm::lw(7, 5, 1), asm::lh(7, 5, 3), asm::lhu(7, 5, 1)] {
        trap(&mut p, insn, Found::EndOfExec, x5, none);
    }
    for insn in [asm::sw(6, 5, 2), asm::sh(6, 5, 1)] {
        trap(&mut p, insn, Found::EndOfExec, x5, x6);
    }
    // x9 is its own address; the sum has bit 1 set.
    let x9 = p.at();
    p.emit(asm::auipc(9, 0));
    trap(&mut p, asm::jalr(7, 9, 10), Found::EndOfExec, (9, x9), none);
    trap(&mut p, asm::beq(5, 5, 6), Found::Exec2Prime, x5, x5);
    trap(&mut p, asm::bge(6, 6, -2), Found::Exec2Prime, x6, x6);
    p.halt();
    let mut program = p.finish();
    let at = (TRAP_VECTOR / 4) as usize;
    assert!(program.len() <= at, "the program runs into the handler");
    program.resize(at, 0);
    program.extend([asm::addi(29, 29, 1), asm::jalr(0, 30, 0)]);
    (program, traps)
}

/// **Every kind of exception takes the clocks the README gives**, with
/// and without CSRs, at every width: from the first clock of the faulting
/// instruction's fetch to the first of the handler's, with memories that
/// answer at once, N + 3 without CSRs for one found at decode (an illegal
/// word, each SYSTEM word, ECALL, EBREAK, a misaligned JAL) and 2N + 3
/// for one found later (a misaligned LW, LH, LHU, SW, SH or JALR, or a
/// taken misaligned branch); 2N + 4 and 3N + 4 with CSRs. With up to
/// three wait states the same program must still trap at each faulting
/// instruction and nowhere else.
///
/// Would catch: a trap a clock longer or shorter than the README says,
/// for any kind at any width (`TRAP1` run without CSRs, an `EXEC` that
/// does not stop at its prime for a decoded trap, a late trap that runs
/// a pass more), and a trap missing or extra. Planted, `TRAP1` entered
/// with `CSR = 0` (every figure N + 1 too long) failed it (2026-12-10).
/// Would not catch: the clocks of an interrupt, which
/// `traps_csrs_and_interrupts` covers only for where its pulse falls;
/// clocks under wait states, which are not asserted (each wait state is
/// a clock more, by the handshake).
#[test]
fn every_trap_takes_the_clocks_the_readme_gives() {
    let Some(text) = source() else { return };
    let vector = format!("32'h{TRAP_VECTOR:08x}");
    for csr in [0, 1] {
        let (program, traps) = every_trap(csr);
        let pcs: Vec<u32> = traps.iter().map(|t| t.at).collect();
        for chunk in WIDTHS {
            let design = design_with(&text, chunk, csr, 0, &[("TRAP_VECTOR", vector.as_str())]);
            let n = u64::from(32 / chunk);
            for stalls in [0, 3] {
                let seed = 0x7C + u64::from(chunk) + 16 * u64::from(csr);
                let mut bench = Bench::new(&design, &program, stalls, seed);
                bench.run(100_000 * (1 + stalls));
                let at = format!("CSR={csr} CHUNK={chunk} stalls={stalls}");
                assert_eq!(bench.trap_pcs, pcs, "{at}: dbg_pc at each dbg_trap");
                if stalls != 0 {
                    continue;
                }
                for (i, t) in traps.iter().enumerate() {
                    let want = t.found.clocks(csr, n);
                    assert_eq!(
                        bench.trap_spans[i], want,
                        "{at}: trap {i}, {:#010x} ({:?}): clocks from its fetch to the \
                         handler's",
                        t.insn, t.found
                    );
                }
            }
        }
    }
}

/// **Without CSRs, the RVFI record of every trap follows one rule** (the
/// README's "Without CSRs"): the trapping instruction's record has
/// `rvfi_trap` set, `rvfi_intr` clear, `pc_rdata` the instruction and
/// `insn` its bits, `pc_wdata` `TRAP_VECTOR`, no destination (`rd_addr`
/// and `rd_wdata` zero: a jump does not link, a load writes nothing), no
/// memory access (both masks, the address and both data zero), the
/// sources a legal encoding reads with their values and none for an
/// illegal word, M mode; the next record is the handler's first
/// instruction, `rvfi_intr` set, `pc_rdata` `TRAP_VECTOR`, its order one
/// more. Every record, a trap's or not, reports the four CSRs as zero,
/// since there are none; and the trap records' `pc_rdata` are exactly
/// the `dbg_pc` of the `dbg_trap` pulses. At every width, with and
/// without wait states.
///
/// Would catch: a trap record that is missing, extra, or names the wrong
/// instruction or next pc; a trapped instruction reported as writing a
/// register or memory; a CSR field reporting state the build does not
/// have: before 2026-12-10 `rvfi_csr_mstatus_wdata` read 0x1800 (the
/// constant MPP) beside an `mepc` of zero, and this test failed on that
/// core. Would not catch: anything about `CSR = 1` records, which
/// `tests/ip_rv32i_serial.rs` compares with the model field for field.
#[test]
fn without_csrs_every_trap_record_says_the_same_thing() {
    let Some(text) = source() else { return };
    let vector = format!("32'h{TRAP_VECTOR:08x}");
    let (program, traps) = every_trap(0);
    let pcs: Vec<u32> = traps.iter().map(|t| t.at).collect();
    for chunk in WIDTHS {
        let design = design_with(&text, chunk, 0, 1, &[("TRAP_VECTOR", vector.as_str())]);
        for stalls in [0, 3] {
            let mut bench = Bench::new(&design, &program, stalls, 0xF1 + u64::from(chunk));
            bench.record_rvfi();
            bench.run(100_000 * (1 + stalls));
            let at = format!("CHUNK={chunk} stalls={stalls}");
            assert_eq!(bench.trap_pcs, pcs, "{at}: dbg_pc at each dbg_trap");
            let records = &bench.records;
            for (i, r) in records.iter().enumerate() {
                assert_eq!(field(r, "order"), i as u32, "{at}: record {i}'s order");
                for csr in ["mstatus", "mepc", "mcause", "mtval"] {
                    let got = field(r, &format!("csr_{csr}_wdata"));
                    assert_eq!(got, 0, "{at}: record {i} reports {csr} as {got:#x}");
                }
                assert_eq!(
                    [field(r, "halt"), field(r, "mode"), field(r, "ixl")],
                    [0, 3, 1],
                    "{at}: record {i}: halt, mode, ixl"
                );
            }
            let trapped: Vec<usize> = (0..records.len())
                .filter(|&i| field(&records[i], "trap") != 0)
                .collect();
            let got: Vec<u32> = trapped
                .iter()
                .map(|&i| field(&records[i], "pc_rdata"))
                .collect();
            assert_eq!(got, pcs, "{at}: the trap records' pc_rdata");
            for (t, &i) in traps.iter().zip(&trapped) {
                let r = &records[i];
                let what = format!("{at}: the record of {:#010x} at {:#x}", t.insn, t.at);
                let want = [
                    ("insn", t.insn),
                    ("intr", 0),
                    ("pc_wdata", TRAP_VECTOR),
                    ("rd_addr", 0),
                    ("rd_wdata", 0),
                    ("mem_addr", 0),
                    ("mem_rmask", 0),
                    ("mem_wmask", 0),
                    ("mem_rdata", 0),
                    ("mem_wdata", 0),
                    ("rs1_addr", t.rs1.0),
                    ("rs1_rdata", t.rs1.1),
                    ("rs2_addr", t.rs2.0),
                    ("rs2_rdata", t.rs2.1),
                ];
                for (name, want) in want {
                    let got = field(r, name);
                    assert_eq!(got, want, "{what}: {name} is {got:#x}, not {want:#x}");
                }
                let next = records
                    .get(i + 1)
                    .unwrap_or_else(|| panic!("{what}: no record after it"));
                assert_eq!(
                    [field(next, "intr"), field(next, "pc_rdata")],
                    [1, TRAP_VECTOR],
                    "{what}: the next record's intr and pc_rdata"
                );
            }
        }
    }
}

/// The values a program run on a store full of garbage must still give.
///
/// Every architectural value that does not depend on x1..x31 holding
/// anything in particular: x0 through both read ports and as a shift
/// amount, written and read back; the CSR immediates; the reset values of
/// `mstatus`, `mie` and `mcause`; bits 1:0 of `mtvec` and `mepc`, which
/// read zero before anything has written them; a trap and an MRET.
fn garbage_program(csr: bool) -> (Vec<u32>, Checked, Vec<[u32; 4]>) {
    let mut c = Checked::new();
    let mut log = Vec::new();
    // x0, read on port a, on port b, and as a shift amount.
    c.p.li(5, 0x8765_4321);
    c.p.emit(asm::add(7, 0, 0));
    c.check(7, 0);
    c.p.emit(asm::addi(7, 0, 5));
    c.check(7, 5);
    c.p.emit(asm::sub(7, 0, 5));
    c.check(7, 0x789A_BCDF);
    c.p.emit(asm::or(7, 5, 0));
    c.check(7, 0x8765_4321);
    c.p.emit(asm::sll(7, 5, 0)).emit(asm::sra(8, 0, 5));
    c.check(7, 0x8765_4321);
    c.check(8, 0);
    c.p.emit(asm::sltu(7, 0, 5)).emit(asm::slt(8, 5, 0));
    c.check(7, 1);
    c.check(8, 1);
    // A write to x0 is dropped.
    c.p.emit(asm::addi(0, 5, 1))
        .emit(asm::slt(0, 5, 0))
        .emit(asm::add(7, 0, 0))
        .emit(asm::add(8, 5, 0));
    c.check(7, 0);
    c.check(8, 0x8765_4321);
    // x0 as a store's data and a branch's operands.
    c.p.li(6, SCRATCH)
        .emit(asm::sw(5, 6, 0))
        .emit(asm::sw(0, 6, 0));
    c.p.emit(asm::lw(7, 6, 0));
    c.check(7, 0);
    c.p.emit(asm::addi(7, 0, 1))
        .emit(asm::bne(0, 0, 8))
        .emit(asm::addi(7, 7, 1));
    c.check(7, 2);
    if csr {
        // The reset values, before anything is written.
        for (csr, value) in [(MSTATUS, 0x1800), (MIE, 0), (MCAUSE, 0)] {
            c.p.emit(asm::csrrs(7, csr, 0));
            c.check(7, value);
        }
        for csr in [MTVEC, MEPC] {
            c.p.emit(asm::csrrs(7, csr, 0)).emit(asm::andi(7, 7, 3));
            c.check(7, 0);
        }
        // The CSR immediates come from the instruction.
        c.p.emit(asm::csrrwi(0, MSCRATCH, 0x15))
            .emit(asm::csrrs(7, MSCRATCH, 0));
        c.check(7, 0x15);
        c.p.emit(asm::csrrsi(7, MSCRATCH, 0x0A))
            .emit(asm::csrrs(8, MSCRATCH, 0));
        c.check(7, 0x15);
        c.check(8, 0x1F);
        c.p.emit(csrrci(7, MSCRATCH, 0x13))
            .emit(asm::csrrs(8, MSCRATCH, 0));
        c.check(7, 0x1F);
        c.check(8, 0x0C);
        c.p.emit(asm::csrrwi(7, MSCRATCH, 0))
            .emit(asm::csrrs(8, MSCRATCH, 0));
        c.check(7, 0x0C);
        c.check(8, 0);
        // x0 as a CSR source.
        c.p.emit(asm::csrrw(0, MSCRATCH, 5))
            .emit(asm::csrrw(7, MSCRATCH, 0))
            .emit(asm::csrrs(8, MSCRATCH, 0));
        c.check(7, 0x8765_4321);
        c.check(8, 0);
        // A trap, into the handler and back out with MRET.
        c.p.li(28, LOG).li(5, HANDLER).emit(asm::csrrw(0, MTVEC, 5));
        log.push([11, c.p.at(), 0, 0x1800]);
        c.p.emit(asm::ecall());
        c.p.emit(asm::csrrs(7, MSTATUS, 0));
        c.check(7, 0x1880);
    }
    c.p.halt();
    let program = if csr {
        with_handler(&c.p.finish())
    } else {
        c.p.finish()
    };
    (program, c, log)
}

/// Nothing architectural depends on what the register store holds before
/// reset: it is filled with every bit set, and with random values from
/// three seeds, before the core comes out of reset, and the programs of
/// [`garbage_program`] still give exactly their values, with and without
/// CSRs, at every width; with `RVFI = 1`, too, where x0 must be reported
/// as zero in every record that names it as a source.
///
/// Would catch: x0 read out of the store rather than made zero in logic
/// (it used to rely on the store coming up zero); CSR immediates read out
/// of literal rows of the store (they used to be); `mtvec` or `mepc`
/// giving back low bits nothing wrote; a reset value of `mstatus`, `mie`
/// or `mcause` held in the store. Would not catch: anything that depends
/// on a register this program writes before it reads it, which garbage
/// cannot reach; nor the store's real power-up behaviour on a part, which
/// is not simulated.
#[test]
fn garbage_in_the_register_store_changes_nothing() {
    let Some(text) = source() else { return };
    for csr in [true, false] {
        let (program, c, log) = garbage_program(csr);
        for chunk in WIDTHS {
            for rvfi in [0, 1] {
                let design = design(&text, chunk, u32::from(csr), rvfi);
                for fill in [
                    Fill::Ones,
                    Fill::Random(1),
                    Fill::Random(0xC0FFEE),
                    Fill::Random((u64::from(chunk) << 40) | 7),
                ] {
                    let mut bench = Bench::filled(&design, &program, 1, 0x77, fill);
                    if rvfi == 1 {
                        bench.watch_rvfi();
                    }
                    bench.run(100_000);
                    let what = format!("CSR={} RVFI={rvfi} {fill:?}", u32::from(csr));
                    for (i, want) in c.expect.iter().enumerate() {
                        let got = bench.word(RESULTS + 4 * i as u32);
                        assert_eq!(
                            got, *want,
                            "CHUNK={chunk} {what}: result {i}: {got:#x} for {want:#x}"
                        );
                    }
                    for (i, entry) in log.iter().enumerate() {
                        let at = LOG + 16 * i as u32;
                        let got = [0, 4, 8, 12].map(|o| bench.word(at + o));
                        assert_eq!(got, *entry, "CHUNK={chunk} {what}: trap {i}");
                    }
                    assert_eq!(bench.traps, log.len() as u64, "CHUNK={chunk} {what}: traps");
                    if rvfi == 1 {
                        assert!(
                            bench.rvfi_x0_reads > 10,
                            "CHUNK={chunk} {what}: RVFI named x0 only {} times",
                            bench.rvfi_x0_reads
                        );
                    }
                }
            }
        }
    }
}

/// The register store is never read, on either port, at the address it
/// is written in the same clock — whether or not the read's data is used.
/// Every run in this file checks that a clock at a time on the nets
/// `rf_we`, `rf_wa`, `rf_ra` and `rf_rb`; this program aims at the cases
/// that once did it: an SLT into one of its own sources, whose bit 0 is
/// written in the clock after its pass (in the next fetch, or in the
/// first clock of an interrupt's trap); a byte load from offset 3 into
/// its own base register (at `CHUNK = 8`, the load's write index ran
/// level with the unused read index); and shifts by amounts whose whole
/// chunks run off the end into the source register itself.
///
/// Would catch: a read and a write of one address in one clock, on any
/// path these programs take. Would not catch: a path no program here
/// takes. The data a colliding read returns was never used, so before
/// the fix this was a hazard for a block RAM that returns undefined data
/// or corrupts on such a collision, not a wrong result in simulation.
#[test]
fn the_register_store_never_reads_where_it_writes() {
    let mut c = Checked::new();
    let mut log: Vec<u32> = Vec::new();
    c.p.li(28, LOG).li(5, HANDLER).emit(asm::csrrw(0, MTVEC, 5));
    c.p.li(5, 0x8000_0001).li(6, 3);
    c.p.emit(asm::slt(5, 5, 6)).emit(asm::sltu(6, 5, 6));
    c.check(5, 1);
    c.check(6, 1);
    c.p.li(7, 9).emit(asm::slti(7, 7, 10));
    c.check(7, 1);
    c.p.li(8, SCRATCH).li(9, 0x8899_AABB).emit(asm::sw(9, 8, 0));
    c.p.emit(asm::lb(8, 8, 3));
    c.check(8, 0xFFFF_FF88);
    c.p.li(8, SCRATCH).emit(asm::lbu(8, 8, 3));
    c.check(8, 0x88);
    for sh in [14, 16, 20, 24, 27, 28, 30, 31] {
        c.p.li(5, 0xF234_5678).emit(asm::srai(5, 5, sh));
        c.check(5, (0xF234_5678_u32 as i32 >> sh) as u32);
        c.p.li(5, 0xF234_5678).emit(asm::slli(5, 5, sh));
        c.check(5, 0xF234_5678_u32 << sh);
        c.p.li(5, 0xF234_5678).li(6, sh).emit(asm::srl(5, 5, 6));
        c.check(5, 0xF234_5678_u32 >> sh);
    }
    // An interrupt taken after an SLT into its own source: the timer is
    // armed, and comes while the core runs a long row of them.
    c.p.li(5, 0x080)
        .emit(asm::csrrw(0, MIE, 5))
        .emit(asm::csrrsi(0, MSTATUS, 8));
    c.p.li(26, DEV_ARM)
        .li(5, 2)
        .li(8, 0)
        .emit(asm::sw(5, 26, 0));
    let row = c.p.at();
    for _ in 0..120 {
        c.p.emit(asm::slt(8, 8, 8));
    }
    let end = c.p.at();
    c.p.emit(csrrci(0, MSTATUS, 8));
    c.check(8, 0);
    log.push(0x8000_0007);
    c.p.halt();
    let program = with_handler(&c.p.finish());
    each_width(&program, 1, 20_000, |chunk, bench| {
        c.verify(chunk, bench);
        assert_eq!(bench.traps, 1, "CHUNK={chunk}: one interrupt");
        assert_eq!(bench.word(LOG), log[0], "CHUNK={chunk}: its cause");
        let mepc = bench.word(LOG + 4);
        assert!(
            (row + 4..=end).contains(&mepc),
            "CHUNK={chunk}: the interrupt came at {mepc:#x}, not after an SLT in \
             {row:#x}..{end:#x}"
        );
    });
}

/// Clocks per copy of `body`, from the difference between a program with
/// `many` copies and one with `few`, with no wait states.
fn clocks_per(design: &Design, setup: &[u32], body: &[u32], few: usize, many: usize) -> u64 {
    let run = |copies: usize| {
        let mut p = Prog::default();
        for word in setup {
            p.emit(*word);
        }
        for _ in 0..copies {
            for word in body {
                p.emit(*word);
            }
        }
        p.halt();
        let mut bench = Bench::new(design, &p.finish(), 0, 1);
        bench.run(1_000_000);
        bench.cycles
    };
    let (a, b) = (run(few), run(many));
    let span = (many - few) as u64;
    assert_eq!((b - a) % span, 0, "an uneven number of clocks");
    (b - a) / span
}

#[test]
fn cycles_per_instruction_class() {
    let Some(text) = source() else { return };
    let setup = [asm::lui(5, SCRATCH), asm::addi(6, 0, 1), asm::addi(7, 0, 3)];
    for chunk in WIDTHS {
        for csr in [0, 1] {
            let design = design(&text, chunk, csr, 0);
            let n = u64::from(32 / chunk);
            let jalr = 2 * n + 3;
            let mut classes: Vec<(&str, Vec<u32>, u64)> = vec![
                ("addi", vec![asm::addi(6, 6, 1)], n + 2),
                ("add", vec![asm::add(6, 6, 7)], n + 2),
                ("lui", vec![asm::lui(8, 0x1000)], n + 2),
                ("auipc", vec![asm::auipc(8, 0x1000)], n + 2),
                ("slli", vec![asm::slli(6, 6, 5)], n + 3),
                ("sll", vec![asm::sll(6, 6, 7)], 2 * n + 4),
                ("bne, not taken", vec![asm::bne(0, 0, 8)], 2 * n + 3),
                ("beq, taken", vec![asm::beq(0, 0, 4)], 2 * n + 3),
                ("jal", vec![asm::jal(0, 4)], n + 2),
                (
                    "auipc; jalr",
                    vec![asm::auipc(9, 0), asm::jalr(0, 9, 8)],
                    n + 2 + jalr,
                ),
                ("lw", vec![asm::lw(8, 5, 0)], 2 * n + 4),
                ("lb", vec![asm::lb(8, 5, 1)], 2 * n + 4),
                ("sw", vec![asm::sw(6, 5, 0)], 2 * n + 4),
            ];
            if csr == 1 {
                classes.push(("csrrs", vec![asm::csrrs(8, MSCRATCH, 0)], 2 * n + 3));
            }
            for (name, body, want) in classes {
                let per = clocks_per(&design, &setup, &body, 4, 12);
                println!("CHUNK={chunk} CSR={csr}: {name}: {per} clocks");
                assert_eq!(per, want, "CHUNK={chunk} CSR={csr}: {name}");
            }
        }
    }
}
