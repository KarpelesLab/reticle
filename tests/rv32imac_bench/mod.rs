//! The bench `ip/cpu/rv32imac` is simulated on: the core, a memory on
//! each port, the four device registers of `tools/rv32imac_model.py`'s
//! `Platform`, and the retirement trace read off the RVFI port.
//!
//! Shared by `tests/ip_rv32imac.rs` (the model, planted faults) and
//! `tests/ip_rv32imac_sw.rs` (the architecture tests, compiled C), so
//! that both are looking at the same core through the same eyes.
//!
//! The platform, which the model implements too:
//!
//! | Address | What |
//! |---|---|
//! | `0x0000_0000` | RAM, as many words as the bench is given |
//! | `0xF000_0000` | write: halt; the run is over |
//! | `0xF000_0004` | write: a byte of console output |
//! | `0xF000_0008` | read / write: the three interrupt lines, bit 0 software, bit 1 timer, bit 2 external |
//! | `0xF000_000C` | write: lines to raise once the hart is asleep in WFI |
//!
//! Anything else reads as zero and ignores writes. On a core without a
//! `sleep` port (`rv32i_serial`, whose bench is built on this one) the
//! hart is never seen asleep, so nothing armed ever rises, unless the
//! test names the core's own nets that mean it (`Bench::sleep_when`).
//!
//! Each port answers after a number of wait states drawn per request
//! from a seeded generator, between zero and `stalls`. The core's
//! contract is that this changes how long a program takes and nothing
//! about what it does, so every trace comparison is also a check of
//! that.

#![allow(dead_code)]
#![allow(unreachable_pub)]

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use reticle::diag::Diagnostics;
use reticle::ir::Design;
use reticle::logic::Logic;
use reticle::sim::NetHandle;
use reticle::sim::compiled::{CompileOptions, CompiledSim};
use reticle::source::SourceMap;
use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};

pub const DEV_HALT: u32 = 0xF000_0000;
pub const DEV_PUTC: u32 = 0xF000_0004;
pub const DEV_IRQ: u32 = 0xF000_0008;
pub const DEV_ARM: u32 = 0xF000_000C;

pub fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// The package's sources, in the order its manifest lists them.
pub const SOURCES: [&str; 3] = [
    "ip/cpu/rv32imac/rtl/rv32imac_expand.v",
    "ip/cpu/rv32imac/rtl/rv32imac_muldiv.v",
    "ip/cpu/rv32imac/rtl/rv32imac.v",
];

/// The sources as text, or `None` (with the reason printed) when this
/// copy of the crate does not carry `ip/`.
pub fn sources() -> Option<Vec<(String, String)>> {
    let mut out = Vec::new();
    for rel in SOURCES {
        let path = root().join(rel);
        match fs::read_to_string(&path) {
            Ok(text) => out.push((rel.to_owned(), text)),
            Err(_) => {
                println!("skipping: {rel} is not in this copy of the crate");
                return None;
            }
        }
    }
    Some(out)
}

/// Elaborates sources with `top` as the top and the given parameters.
pub fn elaborate_sources(
    sources: &[(String, String)],
    top: &str,
    params: &[(&str, String)],
) -> Design {
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let mut parsed = Vec::new();
    for (name, text) in sources {
        let id = map.add(name.clone(), text).expect("the source fits");
        parsed.push(parse_source(
            &mut map,
            id,
            Dialect::Verilog2005,
            &mut NoIncludes,
            &mut diags,
        ));
    }
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    let mut options = ElabOptions::new(Dialect::Verilog2005).with_top(top);
    for (name, value) in params {
        options = options.with_param(*name, value.as_str());
    }
    let refs: Vec<_> = parsed.iter().collect();
    let design = elaborate(&refs, &options, &mut diags);
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    design.unwrap_or_else(|| panic!("{top} produced no design"))
}

/// Which optional parts a core is built with: the letters the model
/// calls a configuration, plus what the model cannot see.
#[derive(Clone, Debug)]
pub struct Build {
    /// `m`, `z`, `a`, `c`, `u`, as `tools/rv32imac_model.py` reads them.
    pub letters: String,
    pub branch_pred: u32,
    pub mul_fast: bool,
}

impl Build {
    pub fn new(letters: &str) -> Build {
        Build {
            letters: letters.to_owned(),
            branch_pred: 2,
            mul_fast: true,
        }
    }

    pub fn full() -> Build {
        Build::new("macu")
    }

    fn has(&self, letter: char) -> bool {
        self.letters.contains(letter)
    }

    pub fn params(&self) -> Vec<(&'static str, String)> {
        let flag = |on: bool| if on { "1" } else { "0" }.to_owned();
        vec![
            ("EXT_M", flag(self.has('m') || self.has('z'))),
            ("DIVIDER", flag(self.has('m'))),
            ("MUL_FAST", flag(self.mul_fast)),
            ("EXT_A", flag(self.has('a'))),
            ("EXT_C", flag(self.has('c'))),
            ("EXT_U", flag(self.has('u'))),
            ("BRANCH_PRED", self.branch_pred.to_string()),
            ("RVFI", "1".to_owned()),
        ]
    }

    pub fn design(&self, sources: &[(String, String)]) -> Design {
        elaborate_sources(sources, "rv32imac", &self.params())
    }
}

/// One retirement, as the RVFI port presented it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Record {
    pub pc: u32,
    pub insn: u32,
    pub npc: u32,
    pub trap: bool,
    pub intr: bool,
    pub user: bool,
    pub rs1: u32,
    pub rs1v: u32,
    pub rs2: u32,
    pub rs2v: u32,
    pub rd: u32,
    pub rdv: u32,
    pub maddr: u32,
    pub rmask: u32,
    pub rdata: u32,
    pub wmask: u32,
    pub wdata: u32,
    pub csrs: [u32; 4],
}

fn lanes(mask: u32) -> u32 {
    (0..4)
        .filter(|lane| mask >> lane & 1 == 1)
        .fold(0, |acc, lane| acc | 0xFF << (8 * lane))
}

/// Writes records in the text form `TraceWriter` in the model writes,
/// which its docstring defines.
pub struct TraceText {
    csrs: [u32; 4],
    /// Leave the CSR column out altogether.
    pub no_csrs: bool,
}

impl Default for TraceText {
    fn default() -> TraceText {
        TraceText {
            csrs: [0x1800, 0, 0, 0],
            no_csrs: false,
        }
    }
}

impl TraceText {
    pub fn line(&mut self, r: &Record) -> String {
        let mut flags = String::new();
        if r.trap {
            flags.push('T');
        }
        if r.intr {
            flags.push('I');
        }
        if r.user {
            flags.push('U');
        }
        if flags.is_empty() {
            flags.push('-');
        }
        let mut out = format!("{:x} {:x} {:x} {flags}", r.pc, r.insn, r.npc);
        if r.rs1 != 0 {
            write!(out, " a{}={:x}", r.rs1, r.rs1v).expect("a string");
        }
        if r.rs2 != 0 {
            write!(out, " b{}={:x}", r.rs2, r.rs2v).expect("a string");
        }
        if r.rd != 0 {
            write!(out, " d{}={:x}", r.rd, r.rdv).expect("a string");
        }
        if r.rmask != 0 {
            let data = r.rdata & lanes(r.rmask);
            write!(out, " r{:x}/{:x}={data:x}", r.maddr, r.rmask).expect("a string");
        }
        if r.wmask != 0 {
            let data = r.wdata & lanes(r.wmask);
            write!(out, " w{:x}/{:x}={data:x}", r.maddr, r.wmask).expect("a string");
        }
        if !self.no_csrs && r.csrs != self.csrs {
            let c = r.csrs;
            write!(out, " c{:x},{:x},{:x},{:x}", c[0], c[1], c[2], c[3]).expect("a string");
            self.csrs = c;
        }
        out
    }
}

/// xorshift64*, so a failure names a seed.
pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    pub fn below(&mut self, n: u64) -> u64 {
        self.next() % n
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
    irq_timer: NetHandle,
    irq_software: NetHandle,
    irq_external: NetHandle,
    /// What says the hart is asleep: `sleep`, on a core that has it, or
    /// nets that must each have a value. None: never asleep.
    sleep: Vec<(NetHandle, u32)>,
    rst_n: NetHandle,
    rvfi: [NetHandle; 21],
}

const RVFI: [&str; 21] = [
    "rvfi_valid",
    "rvfi_insn",
    "rvfi_trap",
    "rvfi_intr",
    "rvfi_mode",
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
];

/// Something a test looks at every clock beside the bench's own checks:
/// called with the cycle's inputs applied, just before its clock edge,
/// and again just after the edge. It may read any net of the core, and
/// may write a register after the edge (which takes effect from the next
/// cycle). `tests/rv32i_serial_bench/` has the one there is.
pub trait Watch<'d> {
    /// Before edge number `cycle` (counted from one, as `Bench::cycles`).
    fn before_edge(&mut self, sim: &mut CompiledSim<'d>, cycle: u64);
    /// After it.
    fn after_edge(&mut self, sim: &mut CompiledSim<'d>, cycle: u64);
}

/// A running simulation of the core on the platform.
pub struct Bench<'d> {
    sim: CompiledSim<'d>,
    nets: Nets,
    mtval: NetHandle,
    /// `dbg_pc`, `dbg_retire` and `dbg_trap`.
    dbg: [NetHandle; 3],
    order: NetHandle,
    pub ram: Vec<u32>,
    pub lines: u32,
    pub arm: u32,
    pub console: Vec<u8>,
    pub halted: Option<u32>,
    stalls: u64,
    rng: Rng,
    i_wait: Option<u64>,
    d_wait: Option<u64>,
    /// Clock edges since reset was released.
    pub cycles: u64,
    /// Instructions retired, traps not counted.
    pub retired: u64,
    /// Records presented, traps counted.
    pub records: u64,
    /// When set, a line is raised at random: one chance in this many
    /// per cycle, while none is raised.
    pub random_irq: Option<u64>,
    /// Interrupts the bench raised by `random_irq`.
    pub raised: u64,
    /// When set, every request waits exactly this many cycles, which is
    /// what a memory with a clocked read does.
    pub fixed_wait: Option<u64>,
    /// Check each cycle that no request depends on its own answer.
    pub check_contract: bool,
    /// Check the `dbg_*` ports against the trace: a clock of `dbg_retire`
    /// for each record that did not trap, `dbg_pc` its pc, and a clock of
    /// `dbg_trap` for each trap taken, `dbg_pc` that trap's `mepc` (read
    /// off the first record of the handler, which is marked). Pulses and
    /// records are paired in order, so a port may lead or lag the trace
    /// by a clock or two, but a pulse missing, doubled or with the wrong
    /// pc is caught: neither side may get more than two ahead.
    pub check_dbg: bool,
    dbg_seen: DbgPairs,
    driven_lines: u32,
    /// What each port asked for, while that request is still waiting.
    i_held: Option<u32>,
    d_held: Option<[u32; 4]>,
    /// Called around every clock edge, when set.
    pub watch: Option<Box<dyn Watch<'d> + 'd>>,
}

fn narrow(value: u64) -> u32 {
    u32::try_from(value & 0xFFFF_FFFF).expect("thirty-two bits")
}

impl<'d> Bench<'d> {
    /// A core out of reset with `ram_words` words of zeroed RAM.
    pub fn new(design: &'d Design, ram_words: usize, stalls: u64, seed: u64) -> Bench<'d> {
        let sim = CompiledSim::new(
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
        let net = |name: &str| {
            let path = format!("{}.{name}", sim.top_name());
            sim.net(&path).unwrap_or_else(|| panic!("no net {path}"))
        };
        let nets = Nets {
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
            irq_timer: net("irq_timer"),
            irq_software: net("irq_software"),
            irq_external: net("irq_external"),
            sleep: sim
                .net(&format!("{}.sleep", sim.top_name()))
                .map(|n| (n, 1))
                .into_iter()
                .collect(),
            rst_n: net("rst_n"),
            rvfi: RVFI.map(net),
        };
        let mtval = net("rvfi_csr_mtval_wdata");
        let dbg = ["dbg_pc", "dbg_retire", "dbg_trap"].map(net);
        let order = net("rvfi_order");
        let mut bench = Bench {
            sim,
            nets,
            mtval,
            dbg,
            order,
            ram: vec![0; ram_words],
            lines: 0,
            arm: 0,
            console: Vec::new(),
            halted: None,
            stalls,
            rng: Rng(seed | 1),
            i_wait: None,
            d_wait: None,
            cycles: 0,
            retired: 0,
            records: 0,
            random_irq: None,
            raised: 0,
            fixed_wait: None,
            check_contract: false,
            check_dbg: false,
            dbg_seen: DbgPairs::default(),
            driven_lines: 0,
            i_held: None,
            d_held: None,
            watch: None,
        };
        bench.reset();
        bench
    }

    fn set(&mut self, net: NetHandle, width: u32, value: u64) {
        self.sim.set(net, Logic::from_u64(value, width));
    }

    fn get(&mut self, net: NetHandle) -> u32 {
        narrow(self.sim.get(net).to_u64().expect("two-state"))
    }

    fn reset(&mut self) {
        let n = &self.nets;
        for net in [
            n.imem_ready,
            n.dmem_ready,
            n.irq_timer,
            n.irq_software,
            n.irq_external,
            n.rst_n,
        ] {
            self.sim.set(net, Logic::from_u64(0, 1));
        }
        self.sim.step();
        self.sim.step();
        let rst_n = self.nets.rst_n;
        self.set(rst_n, 1, 1);
    }

    /// Sees the hart as asleep when each of the core's nets named here,
    /// by their path below the top level, has its value: for a core with
    /// no `sleep` port. If one is not there nothing changes, and the
    /// error names it.
    pub fn sleep_when(&mut self, terms: &[(&str, u32)]) -> Result<(), String> {
        let mut found = Vec::new();
        for &(name, value) in terms {
            let path = format!("{}.{name}", self.sim.top_name());
            let net = self
                .sim
                .net(&path)
                .ok_or_else(|| format!("no net {path} to tell that the hart sleeps"))?;
            found.push((net, value));
        }
        self.nets.sleep = found;
        Ok(())
    }

    /// The simulation, for a test that reads the core's own nets between
    /// clocks.
    pub fn sim(&mut self) -> &mut CompiledSim<'d> {
        &mut self.sim
    }

    /// Loads words at a word index.
    pub fn load(&mut self, index: usize, words: &[u32]) {
        self.ram[index..index + words.len()].copy_from_slice(words);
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
        } else if be & 1 == 1 {
            match addr {
                DEV_HALT => self.halted = Some(value),
                DEV_PUTC => self.console.push((value & 0xFF) as u8),
                DEV_IRQ => self.lines = value & 7,
                DEV_ARM => self.arm = value & 7,
                _ => {}
            }
        } else if addr == DEV_HALT {
            self.halted = Some(value);
        }
    }

    /// One port's `ready`: a request is answered after a number of wait
    /// states drawn when it first appears.
    fn handshake(
        asked: bool,
        wait: &mut Option<u64>,
        stalls: u64,
        fixed: Option<u64>,
        rng: &mut Rng,
    ) -> bool {
        if !asked {
            // The core never withdraws a request, so there is nothing
            // pending to forget.
            assert!(wait.is_none(), "a request was withdrawn unanswered");
            return false;
        }
        let left = wait.unwrap_or_else(|| match fixed {
            Some(n) => n,
            None if stalls == 0 => 0,
            None => rng.below(stalls + 1),
        });
        if left == 0 {
            *wait = None;
            true
        } else {
            *wait = Some(left - 1);
            false
        }
    }

    /// Answers both ports, takes one clock edge, and returns the record
    /// the edge retired, if it retired one.
    ///
    /// The order is the handshake's: the interrupt lines are set, the
    /// core's requests are read, and only then are they answered. A
    /// request is not allowed to depend on its own answer, and with
    /// `check_contract` set every request is read again after the answer
    /// and required not to have moved.
    pub fn step(&mut self) -> Option<Record> {
        if let Some(odds) = self.random_irq
            && self.lines == 0
            && self.rng.below(odds) == 0
        {
            self.lines = 1 << self.rng.below(3);
            self.raised += 1;
        }
        if self.lines != self.driven_lines {
            let lines = u64::from(self.lines);
            let (soft, timer, ext) = (
                self.nets.irq_software,
                self.nets.irq_timer,
                self.nets.irq_external,
            );
            self.set(soft, 1, lines & 1);
            self.set(timer, 1, lines >> 1 & 1);
            self.set(ext, 1, lines >> 2 & 1);
            self.driven_lines = self.lines;
        }

        let requests = self.requests();
        let [i_req, i_addr, d_req, d_addr, d_we, d_be, d_wdata, asleep] = requests;
        let (i_asked, d_asked) = (i_req != 0, d_req != 0);
        if i_asked {
            assert_eq!(i_addr & 3, 0, "imem_addr is word aligned");
        }

        // Instruction port. What is on the bus without `ready` is
        // nobody's business, and a core that looked would be caught by
        // its being different.
        let i_ok = Bench::handshake(
            i_asked,
            &mut self.i_wait,
            self.stalls,
            self.fixed_wait,
            &mut self.rng,
        );
        if let Some(held) = self.i_held {
            assert_eq!(held, i_addr, "imem_addr moved while its request waited");
        }
        self.i_held = (i_asked && !i_ok).then_some(i_addr);
        let i_data = if i_ok { self.read(i_addr) } else { 0xDEAD_BEEF };
        let (i_rdata, i_ready) = (self.nets.imem_rdata, self.nets.imem_ready);
        self.set(i_rdata, 32, u64::from(i_data));
        self.set(i_ready, 1, u64::from(i_ok));

        // Data port.
        let d_ok = Bench::handshake(
            d_asked,
            &mut self.d_wait,
            self.stalls,
            self.fixed_wait,
            &mut self.rng,
        );
        let d_shape = [d_addr, d_we, d_be, d_wdata];
        if let Some(held) = self.d_held {
            assert_eq!(
                held, d_shape,
                "[dmem_addr, dmem_we, dmem_be, dmem_wdata] moved while the request waited"
            );
        }
        self.d_held = (d_asked && !d_ok).then_some(d_shape);
        let d_data = if d_ok { self.read(d_addr) } else { 0xDEAD_BEEF };
        let (d_rdata, d_ready) = (self.nets.dmem_rdata, self.nets.dmem_ready);
        self.set(d_rdata, 32, u64::from(d_data));
        self.set(d_ready, 1, u64::from(d_ok));

        if self.check_contract {
            assert_eq!(
                self.requests(),
                requests,
                "a request moved when it was answered: [imem_req, imem_addr, dmem_req, \
                 dmem_addr, dmem_we, dmem_be, dmem_wdata, sleep]"
            );
        }

        if d_ok {
            assert_eq!(d_addr & 3, 0, "dmem_addr is word aligned");
            if d_we != 0 {
                self.write(d_addr, d_wdata, d_be);
            }
        }

        // The hart is asleep: this is when an armed line rises.
        if self.arm != 0 && asleep != 0 {
            self.lines |= self.arm;
            self.arm = 0;
        }

        if let Some(watch) = self.watch.as_mut() {
            watch.before_edge(&mut self.sim, self.cycles + 1);
        }
        self.sim.step();
        self.cycles += 1;
        if let Some(watch) = self.watch.as_mut() {
            watch.after_edge(&mut self.sim, self.cycles);
        }

        let v = self.nets.rvfi;
        if self.check_dbg {
            let [pc, retire, trapped] = self.dbg.map(|n| self.get(n));
            if retire != 0 {
                self.dbg_seen.port_retire.push_back(pc);
            }
            if trapped != 0 {
                self.dbg_seen.port_trap.push_back(pc);
            }
            if self.get(v[0]) != 0 {
                if self.get(v[2]) == 0 {
                    let pc = self.get(v[11]);
                    self.dbg_seen.trace_retire.push_back(pc);
                }
                if self.get(v[3]) != 0 {
                    let mepc = self.get(v[19]);
                    self.dbg_seen.trace_trap.push_back(mepc);
                }
            }
            self.dbg_seen.pair(self.cycles);
        }
        if self.get(v[0]) == 0 {
            return None;
        }
        let order = self.sim.get(self.order).to_u64().expect("two-state");
        assert_eq!(order, self.records, "rvfi_order counts the records");
        let mut r = Record {
            insn: self.get(v[1]),
            trap: self.get(v[2]) != 0,
            intr: self.get(v[3]) != 0,
            user: self.get(v[4]) == 0,
            rs1: self.get(v[5]),
            rs2: self.get(v[6]),
            rs1v: self.get(v[7]),
            rs2v: self.get(v[8]),
            rd: self.get(v[9]),
            rdv: self.get(v[10]),
            pc: self.get(v[11]),
            npc: self.get(v[12]),
            maddr: self.get(v[13]),
            rmask: self.get(v[14]),
            wmask: self.get(v[15]),
            rdata: self.get(v[16]),
            wdata: self.get(v[17]),
            csrs: [self.get(v[18]), self.get(v[19]), self.get(v[20]), 0],
        };
        r.csrs[3] = self.get(self.mtval);
        self.records += 1;
        if !r.trap {
            self.retired += 1;
        }
        Some(r)
    }

    /// What the core is asking for in this cycle, and whether it sleeps.
    fn requests(&mut self) -> [u32; 8] {
        [
            self.get(self.nets.imem_req),
            self.get(self.nets.imem_addr),
            self.get(self.nets.dmem_req),
            self.get(self.nets.dmem_addr),
            self.get(self.nets.dmem_we),
            self.get(self.nets.dmem_be),
            self.get(self.nets.dmem_wdata),
            u32::from(
                !self.nets.sleep.is_empty()
                    && (0..self.nets.sleep.len()).all(|i| {
                        let (net, value) = self.nets.sleep[i];
                        self.get(net) == value
                    }),
            ),
        ]
    }

    /// Runs until the program has written the halt register and the
    /// store that did it has retired, collecting every record. Panics
    /// after `limit` cycles.
    pub fn run(&mut self, limit: u64) -> Vec<Record> {
        let mut out = Vec::new();
        for _ in 0..limit {
            if let Some(r) = self.step() {
                let last = r.wmask != 0 && r.maddr == DEV_HALT;
                out.push(r);
                if last {
                    return out;
                }
            }
        }
        panic!(
            "no halt within {limit} cycles; {} records, the last at pc {:#x}",
            out.len(),
            out.last().map_or(0, |r| r.pc)
        );
    }

    /// Runs to the halt without keeping the records.
    pub fn run_quiet(&mut self, limit: u64) {
        for _ in 0..limit {
            if let Some(r) = self.step()
                && r.wmask != 0
                && r.maddr == DEV_HALT
            {
                return;
            }
        }
        panic!(
            "no halt within {limit} cycles, after {} instructions",
            self.retired
        );
    }
}

/// What `Bench::check_dbg` has seen on each side and not yet paired.
#[derive(Default)]
struct DbgPairs {
    port_retire: VecDeque<u32>,
    trace_retire: VecDeque<u32>,
    port_trap: VecDeque<u32>,
    trace_trap: VecDeque<u32>,
}

impl DbgPairs {
    fn pair(&mut self, cycle: u64) {
        for (port, trace, what) in [
            (&mut self.port_retire, &mut self.trace_retire, "dbg_retire"),
            (&mut self.port_trap, &mut self.trace_trap, "dbg_trap"),
        ] {
            while let (Some(&p), Some(&t)) = (port.front(), trace.front()) {
                assert_eq!(
                    p, t,
                    "clock {cycle}: dbg_pc with {what} is {p:#x} where the trace says {t:#x}"
                );
                port.pop_front();
                trace.pop_front();
            }
            assert!(
                port.len() <= 2 && trace.len() <= 2,
                "clock {cycle}: {what} and the trace drift apart: {} pulses and {} records unpaired",
                port.len(),
                trace.len()
            );
        }
    }
}

/// A program file as `tools/rv32imac_model.py` writes it: `//` header
/// lines with `key=value` items, then a hexadecimal word a line, with
/// `@index` moving to another word index.
pub struct Program {
    pub words: Vec<(usize, u32)>,
    pub config: String,
    pub kind: String,
}

pub fn parse_program(text: &str) -> Program {
    let mut program = Program {
        words: Vec::new(),
        config: "macu".to_owned(),
        kind: String::new(),
    };
    let mut index = 0;
    for line in text.lines() {
        if let Some(comment) = line.strip_prefix("//") {
            for item in comment.split_whitespace() {
                match item.split_once('=') {
                    Some(("config", v)) => v.replace('-', "").clone_into(&mut program.config),
                    Some(("kind", v)) => v.clone_into(&mut program.kind),
                    _ => {}
                }
            }
            continue;
        }
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(at) = line.strip_prefix('@') {
            index = usize::from_str_radix(at, 16).expect("a word index");
            continue;
        }
        let word = u32::from_str_radix(line, 16).expect("a hexadecimal word");
        program.words.push((index, word));
        index += 1;
    }
    program
}

impl Program {
    pub fn load_into(&self, bench: &mut Bench<'_>) {
        for (index, word) in &self.words {
            bench.ram[*index] = *word;
        }
    }
}

/// The Python interpreter, or `None` with the reason printed.
pub fn python() -> Option<&'static str> {
    if !root().join("tools/rv32imac_model.py").exists() {
        println!("skipping: tools/rv32imac_model.py is not in this copy of the crate");
        return None;
    }
    match std::process::Command::new("python3")
        .arg("--version")
        .output()
    {
        Ok(o) if o.status.success() => Some("python3"),
        _ => {
            println!("skipping: python3 is not installed");
            None
        }
    }
}

/// A scratch directory of this process's own.
pub fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("reticle-rv32imac-{name}-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("a scratch directory");
    dir
}

pub fn corpus_dir() -> PathBuf {
    root().join("testdata/ip/rv32imac")
}

/// The first place two traces part, as text a person can act on.
pub fn first_difference(expected: &[&str], got: &[String]) -> Option<String> {
    let n = expected.len().max(got.len());
    for i in 0..n {
        let e = expected
            .get(i)
            .copied()
            .unwrap_or("<the model's trace ends>");
        let g = got.get(i).map_or("<the core's trace ends>", String::as_str);
        if e != g {
            let mut out = format!("record {i}:\n  model {e}\n  core  {g}\n  before it:\n");
            for line in &got[i.saturating_sub(6)..i.min(got.len())] {
                writeln!(out, "        {line}").expect("a string");
            }
            return Some(out);
        }
    }
    None
}

pub fn read_file(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}
