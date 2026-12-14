//! `ip/cpu/n64_rsp`, the Nintendo 64's signal processor, in simulation.
//!
//! The RTL is held to the executor's RSP (`tests/n64/rsp.rs`), which is
//! the specification: n64-systemtest's RSP tests pass on it
//! (`tests/n64_executor.rs`), and there is no other model. The chain is
//! consoles to the ROM by its authors, the ROM to the executor by running
//! it, the executor to `testdata/ip/n64_rsp_corpus.txt` by writing it,
//! and that file to the RTL here.
//!
//! | Test | What it proves |
//! |------|----------------|
//! | `the_committed_corpus_is_what_the_executor_writes` | the corpus is byte for byte what the executor generates now, so a fix to the executor cannot leave stale vectors behind |
//! | `the_committed_tables_are_the_executors` | `rtl/n64_rsp_rom.v`, the reciprocal tables, likewise |
//! | `the_rsp_runs_the_corpus_as_the_executor_does` | every case: the events, the scalar and vector registers, the accumulator, the flags, the SP registers and all of DMEM |
//! | `the_rsp_runs_vectors_the_executor_generates_now` | eighteen more programs from another seed |
//! | `a_broken_rsp_does_not_pass` | seventeen deliberate faults in the RTL are each caught by the committed corpus |
//! | `the_rdp_reads_dmem_while_the_rsp_runs` | the XBUS port answers with what DMEM held, and takes nothing from the core, a DMA or the processor |
//! | `a_broken_xbus_does_not_pass` | three faults in that port are each caught |
//! | `instructions_take_the_clocks_the_header_says` | the clocks each kind of instruction takes, counted |
//! | `the_processor_reaches_a_memory_while_a_transfer_runs` | the processor's reads and writes of DMEM and IMEM are answered within seven clocks while an SP DMA runs, with what the memory holds, and the transfer moves what it should beside them |
//! | `a_broken_arbiter_does_not_pass` | three faults in that are each caught |
//!
//! What none of this catches: anything the executor has wrong, which only
//! n64-systemtest stands against, and for the vector unit's arithmetic
//! nothing else does — `ip/cpu/n64_rsp/README.md` says so at length.
//! Nothing has run on a part, or against the real `n64_rdram`.

#![cfg(all(feature = "verilog", feature = "sim"))]

mod n64;

use std::collections::HashMap;
use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::OnceLock;

use n64::cpu::Bus;
use n64::machine::Machine;
use n64::rsp_corpus::{self, Case, Outcome};
use reticle::diag::Diagnostics;
use reticle::ir::Design;
use reticle::logic::Logic;
use reticle::sim::compiled::{CompileOptions, CompiledSim};
use reticle::sim::{MemHandle, NetHandle};
use reticle::source::SourceMap;
use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// The committed corpus: the six sweeps, and this many random cases of
/// each of the four flavours, from this seed, of about this many
/// instructions.
const CORPUS: (u32, u64, u32) = (4, 1, 300);

/// Compares a committed file with what is generated now; with
/// `UPDATE_EXPECT=1` it writes the file instead.
fn committed(rel: &str, fresh: &str, how: &str) {
    let path = root().join(rel);
    if std::env::var_os("UPDATE_EXPECT").is_some() {
        fs::write(&path, fresh).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        return;
    }
    let have = fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        .replace("\r\n", "\n");
    assert!(
        have == fresh,
        "{rel} is not what {how} writes; run this test with UPDATE_EXPECT=1 and commit the result"
    );
}

/// A corpus the executor no longer writes would hold the RTL to stale
/// vectors. It also reads the file back, so the format round-trips.
#[test]
fn the_committed_corpus_is_what_the_executor_writes() {
    let cases = rsp_corpus::cases(CORPUS.0, CORPUS.1, CORPUS.2);
    let text = rsp_corpus::render(&cases);
    assert_eq!(
        rsp_corpus::parse(&text),
        cases,
        "the corpus does not read back"
    );
    committed("testdata/ip/n64_rsp_corpus.txt", &text, "the executor");
    let steps: u64 = cases.iter().map(|c| c.end.steps).sum();
    let restarts: u64 = cases.iter().map(|c| c.end.restarts).sum();
    println!(
        "{} cases, {steps} steps, {restarts} restarts after a halt",
        cases.len()
    );
}

/// The RTL's reciprocal tables are a generated file, and must be the
/// executor's tables.
#[test]
fn the_committed_tables_are_the_executors() {
    committed(
        "ip/cpu/n64_rsp/rtl/n64_rsp_rom.v",
        &rsp_corpus::tables_verilog(),
        "tests/n64/rsp_corpus.rs",
    );
}

// ---------------------------------------------------------------------------
// The RTL
// ---------------------------------------------------------------------------

/// The package's sources, in the order its manifest lists them.
fn sources() -> Vec<(String, String)> {
    let dir = root().join("ip/cpu/n64_rsp");
    let manifest = fs::read_to_string(dir.join("reticle.ip")).expect("the manifest");
    manifest
        .lines()
        .filter_map(|l| l.strip_prefix("source "))
        .map(|rel| {
            let path = dir.join(rel.trim());
            let text = fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
                .replace("\r\n", "\n");
            (format!("ip/cpu/n64_rsp/{}", rel.trim()), text)
        })
        .collect()
}

fn design_from(sources: &[(String, String)]) -> Design {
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
    // Every test elaborates with the save-state ports built (`SS_ENABLE`
    // on). In simulation the parameter costs nothing — it does not change
    // RAM inference, which the compiled sim does not model — and the
    // functional tests simply leave `ss_we` and the save-port write
    // enables low, so the core behaves exactly as with the ports absent.
    // `a_saved_state_restores_and_the_rsp_retraces_itself` is the one test
    // that drives them.
    let options = ElabOptions::new(Dialect::Verilog2005)
        .with_top("n64_rsp")
        .with_param("SS_ENABLE", "1");
    let design = elaborate(&refs, &options, &mut diags);
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    design.expect("a design")
}

fn rsp_design() -> &'static Design {
    static DESIGN: OnceLock<Design> = OnceLock::new();
    DESIGN.get_or_init(|| design_from(&sources()))
}

// Where things are behind the register port, as word indices in the
// megabyte at 0400_0000.
const R_DMEM: u64 = 0;
const R_IMEM: u64 = 0x1000 >> 2;
const R_REGS: u64 = 0x4_0000 >> 2;
const R_STATUS: u64 = 0x4_0010 >> 2;
const R_DMA_FULL: u64 = 0x4_0014 >> 2;
const R_DMA_BUSY: u64 = 0x4_0018 >> 2;
const R_PC: u64 = 0x8_0000 >> 2;

struct Rsp<'d> {
    sim: CompiledSim<'d>,
    reg_req: NetHandle,
    reg_we: NetHandle,
    reg_addr: NetHandle,
    reg_wdata: NetHandle,
    reg_ready: NetHandle,
    reg_rdata: NetHandle,
    dbg_step: NetHandle,
    dbg_pc: NetHandle,
    dbg_reg: NetHandle,
    dbg_data: NetHandle,
    halted: NetHandle,
    ram: Rdram,
    clocks: u64,
    end: Outcome,
    /// The most clocks an access through the register port may wait,
    /// when it is being held to that; and what the processor saw as it
    /// asked during transfers: (answers with DMA_BUSY, with DMA_FULL).
    bound: Option<u64>,
    seen: (u64, u64),
    /// Clocks in which the core was not halted.
    unhalted: u64,
    /// The RDP's side of the XBUS port, when a test plays it.
    xbus: Option<Xbus>,
}

/// An RDP that does nothing but read DMEM through the XBUS port, one
/// eight-byte word after another at addresses of its own choosing, for
/// as long as the run lasts.
struct Xbus {
    /// `xbus_req`, `xbus_addr`, `xbus_ready`, `xbus_data`, and `xb_grant`.
    nets: [NetHandle; 5],
    /// DMEM's sixteen memories.
    lanes: Vec<MemHandle>,
    /// The cycle after an answer, in which nothing is asked.
    rest: bool,
    rng: u64,
    /// The word being asked for, by `xbus_addr`.
    asking: Option<u64>,
    /// What DMEM held there in the cycle the RSP made the read.
    held: Option<u64>,
    /// Reads answered: all, and those answered while the core ran.
    answered: (u64, u64),
    /// How the answers differed from what DMEM held.
    wrong: Vec<String>,
}

/// RDRAM behind the console's RDRAM port, as `n64_rdram` builds it
/// (`docs/n64.md` 3.3): `cmd_ready` is a register that rises for one
/// cycle after the port has been seen asking; a write's beats are taken
/// as they are offered; a read's come a few cycles on, with no ready.
struct Rdram {
    cmd_valid: NetHandle,
    cmd_ready: NetHandle,
    cmd_we: NetHandle,
    cmd_addr: NetHandle,
    cmd_len: NetHandle,
    wr_valid: NetHandle,
    wr_ready: NetHandle,
    wr_data: NetHandle,
    wr_be: NetHandle,
    rd_valid: NetHandle,
    rd_data: NetHandle,
    rd_last: NetHandle,
    /// Sixteen-bit words by their address.
    mem: HashMap<u32, u16>,
    state: RamState,
    pause_write: bool,
}

#[derive(Clone, Copy)]
enum RamState {
    Idle,
    Granted,
    Write { addr: u32, left: u32 },
    Read { addr: u32, left: u32, wait: u32 },
}

impl<'d> Rsp<'d> {
    fn new(design: &'d Design) -> Rsp<'d> {
        let options = CompileOptions {
            zero_init: true,
            ..CompileOptions::default()
        };
        let sim = CompiledSim::new(design, options).unwrap_or_else(|problems| {
            let why: Vec<String> = problems.iter().map(ToString::to_string).collect();
            panic!(
                "the RSP does not qualify for compiled simulation:\n  {}",
                why.join("\n  ")
            )
        });
        let net = |name: &str| {
            let path = format!("{}.{name}", sim.top_name());
            sim.net(&path)
                .unwrap_or_else(|| panic!("no net `{path}` in the simulation"))
        };
        let mut rsp = Rsp {
            reg_req: net("reg_req"),
            reg_we: net("reg_we"),
            reg_addr: net("reg_addr"),
            reg_wdata: net("reg_wdata"),
            reg_ready: net("reg_ready"),
            reg_rdata: net("reg_rdata"),
            dbg_step: net("dbg_step"),
            dbg_pc: net("dbg_pc"),
            dbg_reg: net("dbg_reg"),
            dbg_data: net("dbg_data"),
            halted: net("halted"),
            ram: Rdram {
                cmd_valid: net("cmd_valid"),
                cmd_ready: net("cmd_ready"),
                cmd_we: net("cmd_we"),
                cmd_addr: net("cmd_addr"),
                cmd_len: net("cmd_len"),
                wr_valid: net("wr_valid"),
                wr_ready: net("wr_ready"),
                wr_data: net("wr_data"),
                wr_be: net("wr_be"),
                rd_valid: net("rd_valid"),
                rd_data: net("rd_data"),
                rd_last: net("rd_last"),
                mem: HashMap::new(),
                state: RamState::Idle,
                pause_write: false,
            },
            sim,
            clocks: 0,
            unhalted: 0,
            xbus: None,
            bound: None,
            seen: (0, 0),
            end: Outcome {
                hash: rsp_corpus::FNV_START,
                ..Outcome::default()
            },
        };
        // The RDP's registers are another block's: here they answer at once
        // and read zero. No case of the corpus touches them.
        for (name, width, value) in [
            ("dp_ready", 1, 1),
            ("dp_rdata", 32, 0),
            ("reg_req", 1, 0),
            ("xbus_req", 1, 0),
            ("xbus_addr", 9, 0),
            ("cmd_ready", 1, 0),
            ("wr_ready", 1, 0),
            ("rd_valid", 1, 0),
            ("rd_data", 18, 0),
            ("rd_last", 1, 0),
            ("rst_n", 1, 0),
            // The save-state inputs are held quiescent, so `ss_load` is low
            // and every save port is idle: the functional tests never touch
            // them.
            ("ss_we", 1, 0),
            ("ss_i", 1733, 0),
            ("ss_imem_we", 1, 0),
            ("ss_imem_addr", 10, 0),
            ("ss_imem_wd", 32, 0),
            ("ss_dmem_we", 1, 0),
            ("ss_dmem_addr", 10, 0),
            ("ss_dmem_wd", 32, 0),
            ("ss_regs_we", 1, 0),
            ("ss_regs_addr", 5, 0),
            ("ss_regs_din", 32, 0),
            ("ss_vreg_we", 1, 0),
            ("ss_vreg_addr", 5, 0),
            ("ss_vreg_din", 128, 0),
        ] {
            let net = rsp.net_named(name);
            rsp.sim.set(net, Logic::from_u64(value, width));
        }
        rsp.sim.step();
        rsp.sim.step();
        let rst_n = rsp.net_named("rst_n");
        rsp.sim.set(rst_n, Logic::from_u64(1, 1));
        rsp
    }

    fn get(&mut self, net: NetHandle) -> u64 {
        let value = self.sim.get(net);
        value
            .to_u64()
            .unwrap_or_else(|| panic!("{} holds x: {value}", self.sim.net_name(net)))
    }

    /// RDRAM's side of one cycle: what it drives, from what it sees.
    fn rdram(&mut self) {
        let bit = |v: bool| Logic::from_u64(u64::from(v), 1);
        let ram = &self.ram;
        let (cmd_ready, wr_ready, rd_valid, rd_data, rd_last) = (
            ram.cmd_ready,
            ram.wr_ready,
            ram.rd_valid,
            ram.rd_data,
            ram.rd_last,
        );
        let mut drive = (false, false, None::<(u16, bool)>);
        let next = match self.ram.state {
            RamState::Idle => {
                if self.get(self.ram.cmd_valid) == 1 {
                    RamState::Granted
                } else {
                    RamState::Idle
                }
            }
            RamState::Granted => {
                assert_eq!(
                    self.get(self.ram.cmd_valid),
                    1,
                    "the command was withdrawn before it was taken"
                );
                drive.0 = true;
                let addr = u32::try_from(self.get(self.ram.cmd_addr)).expect("22 bits");
                let left = u32::try_from(self.get(self.ram.cmd_len)).expect("4 bits") + 1;
                assert!(
                    (addr & 0x1FF) + left <= 0x200,
                    "a burst from {addr:x} of {left} words crosses a row"
                );
                if self.get(self.ram.cmd_we) == 1 {
                    RamState::Write { addr, left }
                } else {
                    RamState::Read {
                        addr,
                        left,
                        wait: 2,
                    }
                }
            }
            RamState::Write { addr, left } => {
                drive.1 = !self.ram.pause_write;
                if drive.1 && self.get(self.ram.wr_valid) == 1 {
                    let data = u16::try_from(self.get(self.ram.wr_data) & 0xFFFF).expect("16");
                    let be = self.get(self.ram.wr_be);
                    let old = self.ram.mem.get(&addr).copied().unwrap_or(0);
                    let mut word = old;
                    if be & 2 != 0 {
                        word = (word & 0x00FF) | (data & 0xFF00);
                    }
                    if be & 1 != 0 {
                        word = (word & 0xFF00) | (data & 0x00FF);
                    }
                    self.ram.mem.insert(addr, word);
                    if left == 1 {
                        RamState::Idle
                    } else {
                        RamState::Write {
                            addr: addr + 1,
                            left: left - 1,
                        }
                    }
                } else {
                    RamState::Write { addr, left }
                }
            }
            RamState::Read { addr, left, wait } => {
                if wait > 0 {
                    RamState::Read {
                        addr,
                        left,
                        wait: wait - 1,
                    }
                } else {
                    let word = self.ram.mem.get(&addr).copied().unwrap_or(0);
                    drive.2 = Some((word, left == 1));
                    if left == 1 {
                        RamState::Idle
                    } else {
                        RamState::Read {
                            addr: addr + 1,
                            left: left - 1,
                            wait: 0,
                        }
                    }
                }
            }
        };
        self.ram.state = next;
        self.sim.set(cmd_ready, bit(drive.0));
        self.sim.set(wr_ready, bit(drive.1));
        self.sim.set(rd_valid, bit(drive.2.is_some()));
        let (word, last) = drive.2.unwrap_or((0, false));
        self.sim.set(rd_data, Logic::from_u64(u64::from(word), 18));
        self.sim.set(rd_last, bit(last));
    }

    /// One clock edge. An instruction completing on it is folded into the
    /// run's hash, as the executor folds its own.
    /// The RDP's side of one cycle. What an answer is compared with is
    /// what the sixteen memories held at the address in the cycle the RSP
    /// says it read them (`xb_grant`, an internal net: the port itself
    /// does not say when), which nothing can have written since.
    fn xbus(&mut self) {
        let Some(mut x) = self.xbus.take() else {
            return;
        };
        let [req, addr, ready, data, grant] = x.nets;
        if x.rest {
            // The request is taken away for a cycle after an answer, as
            // the register port's is.
            x.rest = false;
            self.sim.set(req, Logic::from_u64(0, 1));
            self.xbus = Some(x);
            return;
        }
        let at = *x.asking.get_or_insert_with(|| {
            x.rng ^= x.rng << 13;
            x.rng ^= x.rng >> 7;
            x.rng ^= x.rng << 17;
            x.rng % 512
        });
        self.sim.set(req, Logic::from_u64(1, 1));
        self.sim.set(addr, Logic::from_u64(at, 9));
        if self.get(grant) == 1 {
            let mut word = 0;
            for lane in 0..8 {
                let mem = x.lanes[usize::try_from(8 * (at & 1) + lane).expect("sixteen")];
                word = word << 8 | self.word(mem, at >> 1);
            }
            x.held = Some(word);
        }
        if self.get(ready) == 1 {
            let got = self.get(data);
            match x.held.take() {
                Some(want) if want == got => {}
                want => x.wrong.push(format!(
                    "the eight bytes at {:#x} came as {got:016x}; DMEM held {want:x?}",
                    8 * at
                )),
            }
            x.answered.0 += 1;
            x.answered.1 += u64::from(self.get(self.halted) == 0);
            x.asking = None;
            x.rest = true;
        }
        self.xbus = Some(x);
    }

    fn clock(&mut self) {
        self.rdram();
        self.xbus();
        if self.get(self.dbg_step) == 1 {
            let event = [
                self.get(self.dbg_pc),
                self.get(self.dbg_reg),
                self.get(self.dbg_data),
            ];
            self.end.hash = rsp_corpus::fnv(self.end.hash, &event);
            self.end.steps += 1;
        }
        // The clocks the core is not halted for, whoever is counting:
        // how long the register port takes to say so is not in them.
        if self.get(self.halted) == 0 {
            self.unhalted += 1;
        }
        self.sim.step();
        self.clocks += 1;
    }

    /// One access through the register port, as the processor makes it:
    /// the request held until it is answered.
    fn port(&mut self, index: u64, write: Option<u32>) -> u32 {
        self.sim.set(self.reg_req, Logic::from_u64(1, 1));
        self.sim
            .set(self.reg_we, Logic::from_u64(u64::from(write.is_some()), 1));
        self.sim.set(self.reg_addr, Logic::from_u64(index, 18));
        self.sim.set(
            self.reg_wdata,
            Logic::from_u64(u64::from(write.unwrap_or(0)), 32),
        );
        for waited in 0..200 {
            if let Some(most) = self.bound {
                assert!(
                    waited <= most,
                    "the register port kept the processor waiting more than {most} clocks at \
                     word {index:#x}"
                );
            }
            if self.get(self.reg_ready) == 1 {
                let data = u32::try_from(self.get(self.reg_rdata)).expect("32 bits");
                self.clock();
                self.sim.set(self.reg_req, Logic::from_u64(0, 1));
                return data;
            }
            self.clock();
        }
        panic!("the register port did not answer word {index:#x} in 200 clocks");
    }

    fn net_named(&self, suffix: &str) -> NetHandle {
        let path = format!("{}.{suffix}", self.sim.top_name());
        self.sim
            .net(&path)
            .unwrap_or_else(|| panic!("no net `{path}` in the simulation"))
    }

    fn memory_ending(&self, suffix: &str) -> MemHandle {
        self.sim
            .memories()
            .into_iter()
            .find(|(name, _)| name.ends_with(suffix))
            .unwrap_or_else(|| {
                let names: Vec<String> = self.sim.memories().into_iter().map(|m| m.0).collect();
                panic!("no memory ending `{suffix}` among {names:?}")
            })
            .1
    }

    fn word(&self, mem: MemHandle, index: u64) -> u64 {
        self.sim
            .get_mem(mem, index)
            .and_then(|v| v.to_u64())
            .unwrap_or_else(|| panic!("a memory word holds x"))
    }
}

/// Runs a case on the RTL exactly as `rsp_corpus::run_on_executor` runs it
/// on the executor — the memories written through the register port, the
/// program counter set, HALT cleared, and cleared again each time the RSP
/// halts without BREAK — and returns what it did and how many clocks the
/// instructions took.
fn run_on_rtl(design: &Design, case: &Case) -> (Outcome, u64) {
    let (end, clocks, _) = run_with(design, case, false);
    (end, clocks)
}

/// The same, and with `xbus` an RDP reads DMEM through the XBUS port all
/// the while; what it was answered comes back too.
fn run_with(design: &Design, case: &Case, xbus: bool) -> (Outcome, u64, Option<Xbus>) {
    let mut r = Rsp::new(design);
    if xbus {
        let nets = [
            "xbus_req",
            "xbus_addr",
            "xbus_ready",
            "xbus_data",
            "xb_grant",
        ]
        .map(|name| r.net_named(name));
        let lanes = (0..16)
            .map(|lane| r.memory_ending(&format!("g_dm[{lane}].mem")))
            .collect();
        r.xbus = Some(Xbus {
            nets,
            lanes,
            rest: false,
            rng: 0x9E37_79B9_7F4A_7C15,
            asking: None,
            held: None,
            answered: (0, 0),
            wrong: Vec::new(),
        });
    }
    for (&i, &w) in &case.imem {
        r.port(R_IMEM + u64::from(i), Some(w));
    }
    for (&i, &w) in &case.dmem {
        r.port(R_DMEM + u64::from(i), Some(w));
    }
    for (&i, &w) in &case.rdram {
        let half = |v: u32| u16::try_from(v & 0xFFFF).expect("sixteen bits");
        r.ram.mem.insert(2 * i, half(w >> 16));
        r.ram.mem.insert(2 * i + 1, half(w));
    }
    r.port(R_PC, Some(0));
    // The processor's own transfers, as software makes them: it asks
    // whether another may be queued, queues it, and at the end asks until
    // nothing is busy. On a console the processor runs meanwhile, so
    // every one of these accesses has to be answered at once — in four
    // clocks, here — whatever the transfer is doing.
    if !case.cpu.is_empty() {
        r.bound = Some(4);
        for &(reg, value) in &case.cpu {
            {
                while r.port(R_DMA_FULL, None) != 0 {
                    r.seen.1 += 1;
                    let status = r.port(R_STATUS, None);
                    assert_eq!(status & 4, 4, "DMA_FULL without DMA_BUSY in SP_STATUS");
                }
            }
            r.port(R_REGS + u64::from(reg), Some(value));
        }
        while r.port(R_DMA_BUSY, None) != 0 {
            r.seen.0 += 1;
            assert!(
                r.clocks < 4_000_000,
                "{}: a transfer does not end",
                case.name
            );
        }
        r.bound = None;
        assert!(
            r.seen.0 > 10 && r.seen.1 > 10,
            "{}: the processor saw DMA_BUSY {} times and DMA_FULL {} times; it was not \
             answered while a transfer ran",
            case.name,
            r.seen.0,
            r.seen.1
        );
    }
    // An RTL that is wrong may never reach BREAK. No instruction takes 40
    // clocks, so past that many for each one the executor ran it is lost,
    // and what it has done so far is what is compared.
    let budget = 40 * case.end.steps + 200_000;
    let dma_busy = r.net_named("dma_busy");
    let before = r.unhalted;
    let mut running = 0;
    'run: loop {
        r.port(R_STATUS, Some(1));
        let from = r.clocks;
        while r.get(r.halted) == 0 || r.get(dma_busy) == 1 {
            r.clock();
            if running + r.clocks - from > budget {
                break 'run;
            }
        }
        running += r.clocks - from;
        if r.port(R_STATUS, None) & 2 != 0 || r.end.restarts > case.end.steps {
            break;
        }
        r.end.restarts += 1;
    }
    let mut end = std::mem::take(&mut r.end);
    let regs = r.memory_ending(".regs");
    for (i, gpr) in end.gpr.iter_mut().enumerate().skip(1) {
        *gpr = u32::try_from(r.word(regs, i as u64)).expect("32 bits");
    }
    for lane in 0..8 {
        let mem = r.memory_ending(&format!("g_lane[{lane}].mem"));
        for (reg, lanes) in end.vpr.iter_mut().enumerate() {
            lanes[lane] = u16::try_from(r.word(mem, reg as u64)).expect("16 bits");
        }
    }
    let acc = r.sim.get(r.net_named("acc"));
    for (lane, a) in end.acc.iter_mut().enumerate() {
        let lo = 48 * u32::try_from(lane).expect("eight");
        *a = acc
            .slice(lo + 47, lo)
            .to_u64()
            .expect("the accumulator holds x");
    }
    let flag = |r: &mut Rsp, name: &str| {
        let net = r.net_named(name);
        r.get(net)
    };
    end.flags = (
        u16::try_from(flag(&mut r, "vco")).expect("16 bits"),
        u16::try_from(flag(&mut r, "vcc")).expect("16 bits"),
        u8::try_from(flag(&mut r, "vce")).expect("8 bits"),
    );
    end.irq = flag(&mut r, "irq") == 1;
    end.pc = r.port(R_PC, None);
    end.status = r.port(R_STATUS, None);
    for i in 0..1024 {
        let now = r.port(R_DMEM + u64::from(i), None);
        if now != case.dmem.get(&i).copied().unwrap_or(0) {
            end.out.insert(i, now);
        }
        let now = r.port(R_IMEM + u64::from(i), None);
        if now != case.imem.get(&i).copied().unwrap_or(0) {
            end.iout.insert(i, now);
        }
    }
    for (from, to) in rsp_corpus::RDRAM_WINDOWS {
        for i in from..to {
            let half = |a: u32| u32::from(r.ram.mem.get(&a).copied().unwrap_or(0));
            let now = half(2 * i) << 16 | half(2 * i + 1);
            if now != case.rdram.get(&i).copied().unwrap_or(0) {
                end.rout.insert(i, now);
            }
        }
    }
    // Nothing may have been written outside the windows: the model keeps
    // only what was written or given.
    for &addr in r.ram.mem.keys() {
        let word = addr / 2;
        assert!(
            rsp_corpus::RDRAM_WINDOWS
                .iter()
                .any(|&(from, to)| (from..to).contains(&word)),
            "{}: RDRAM was written at word {word:x}, outside every window",
            case.name
        );
    }
    let _ = running;
    (end, r.unhalted - before, r.xbus.take())
}

/// The RDP reads its command list out of DMEM through `xbus_*` while the
/// RSP that is writing it runs. Seven of the corpus's cases — the four
/// that are loads and stores, one of the control registers with its
/// halts, and one of each kind of DMA — are run with an RDP asking for
/// one eight-byte word after another at random addresses, without a
/// pause.
///
/// Catches: an answer that is not what DMEM held when the RSP made the
/// read, at either half of a line; a read that disturbs the RSP, the
/// processor or a DMA, since each case must still end as the executor
/// says; a port that only answers while the core is idle.
///
/// Does not catch: anything about what the RDP does with it, which is
/// another package's; a wait longer than it need be. And it knows when a
/// read was made from an internal net.
#[test]
fn the_rdp_reads_dmem_while_the_rsp_runs() {
    let chosen = [
        "mem_000",
        "mem_001",
        "mem_002",
        "mem_003",
        "ctl_000",
        "dma_000",
        "cpu_dma_000",
    ];
    let mut total = (0, 0);
    for name in chosen {
        let case = committed_cases()
            .iter()
            .find(|c| c.name == name)
            .unwrap_or_else(|| panic!("no case `{name}`"));
        let (got, _, xbus) = run_with(rsp_design(), case, true);
        let wrong = differences(case, &got);
        assert!(
            wrong.is_empty(),
            "{name}, with the RDP reading: {}",
            wrong.join("; ")
        );
        let x = xbus.expect("an RDP");
        assert!(
            x.wrong.is_empty(),
            "{name}: {}",
            x.wrong[..x.wrong.len().min(4)].join("; ")
        );
        total.0 += x.answered.0;
        total.1 += x.answered.1;
    }
    assert!(
        total.1 > 500,
        "only {} reads were answered while the core ran",
        total.1
    );
    println!(
        "{} reads of DMEM answered, {} of them while the core ran",
        total.0, total.1
    );
}

/// How a run on the RTL differs from the executor's, in words.
fn differences(case: &Case, got: &Outcome) -> Vec<String> {
    let want = &case.end;
    let mut wrong = Vec::new();
    if got.steps != want.steps {
        wrong.push(format!("{} steps, not {}", got.steps, want.steps));
    }
    if got.restarts != want.restarts {
        wrong.push(format!("{} restarts, not {}", got.restarts, want.restarts));
    }
    if got.hash != want.hash {
        wrong.push("the events hash differently".to_owned());
    }
    for r in 0..32 {
        if got.gpr[r] != want.gpr[r] {
            wrong.push(format!("r{r} is {:x}, not {:x}", got.gpr[r], want.gpr[r]));
        }
        if got.vpr[r] != want.vpr[r] {
            wrong.push(format!("v{r} is {:x?}, not {:x?}", got.vpr[r], want.vpr[r]));
        }
    }
    if got.acc != want.acc {
        wrong.push(format!(
            "the accumulator is {:x?}, not {:x?}",
            got.acc, want.acc
        ));
    }
    if got.flags != want.flags {
        wrong.push(format!(
            "VCO, VCC, VCE are {:x?}, not {:x?}",
            got.flags, want.flags
        ));
    }
    if (got.pc, got.status, got.irq) != (want.pc, want.status, want.irq) {
        wrong.push(format!(
            "SP_PC, SP_STATUS and the interrupt are {:x?}, not {:x?}",
            (got.pc, got.status, got.irq),
            (want.pc, want.status, want.irq)
        ));
    }
    for (what, g, w) in [
        ("IMEM", &got.iout, &want.iout),
        ("RDRAM", &got.rout, &want.rout),
    ] {
        if g != w {
            let at = g
                .keys()
                .chain(w.keys())
                .find(|i| g.get(i) != w.get(i))
                .expect("they differ somewhere");
            wrong.push(format!(
                "{what} differs, first at word {at:x}: {:x?}, not {:x?}",
                g.get(at),
                w.get(at)
            ));
        }
    }
    if got.out != want.out {
        let at = (0..1024)
            .find(|i| got.out.get(i) != want.out.get(i))
            .expect("they differ somewhere");
        wrong.push(format!(
            "DMEM differs, first at word {at:x}: {:x?}, not {:x?}",
            got.out.get(&at),
            want.out.get(&at)
        ));
    }
    wrong
}

fn committed_cases() -> &'static [Case] {
    static CASES: OnceLock<Vec<Case>> = OnceLock::new();
    CASES.get_or_init(|| {
        let path = root().join("testdata/ip/n64_rsp_corpus.txt");
        let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        rsp_corpus::parse(&text)
    })
}

/// Runs the cases and returns (instructions, clocks) over all of them and
/// over those that do no DMA — a DMA's clocks are RDRAM's and the
/// transfer's length, not the instructions'.
fn run_all(design: &Design, cases: &[Case]) -> [(u64, u64); 2] {
    let mut failures = Vec::new();
    let mut total = [(0, 0); 2];
    for case in cases {
        let (got, running) = run_on_rtl(design, case);
        let wrong = differences(case, &got);
        if !wrong.is_empty() {
            let shown: Vec<&str> = wrong.iter().take(6).map(String::as_str).collect();
            failures.push(format!("{}: {}", case.name, shown.join("; ")));
        }
        total[0].0 += got.steps;
        total[0].1 += running;
        if case.rdram.is_empty() {
            total[1].0 += got.steps;
            total[1].1 += running;
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} cases differ from the executor:\n  {}",
        failures.len(),
        cases.len(),
        failures.join("\n  ")
    );
    total
}

/// The RTL against the executor over the committed corpus: every step's
/// event, and at the end the 32 scalar registers, the 32 vector registers,
/// the accumulator, the three flag registers, SP_PC, SP_STATUS, the
/// interrupt and all of DMEM.
///
/// What it does not catch: what the executor has wrong — it is the
/// specification here, and README.md says what stands behind it and what
/// does not; anything the corpus's random programs do not do; SP DMA and
/// the RDP's registers, which no case touches; and anything about time.
#[test]
fn the_rsp_runs_the_corpus_as_the_executor_does() {
    let cases = committed_cases();
    assert_eq!(cases.len(), 10 + 4 * CORPUS.0 as usize);
    let [(steps, clocks), (plain_steps, plain_clocks)] = run_all(rsp_design(), cases);
    #[allow(clippy::cast_precision_loss, reason = "ratios to print")]
    let (each, plain) = (
        clocks as f64 / steps as f64,
        plain_clocks as f64 / plain_steps as f64,
    );
    println!(
        "{} cases, {steps} instructions in {clocks} clocks ({each:.2} each; {plain:.2} each over \
         the {plain_steps} of the cases with no DMA): the RTL and the executor agree on every one",
        cases.len()
    );
}

/// Here the executor writes the sweeps again and eight more random
/// programs, all from another seed, and the RTL has to match those too,
/// so the RTL cannot have been fitted to the committed ones.
#[test]
fn the_rsp_runs_vectors_the_executor_generates_now() {
    let cases = rsp_corpus::cases(2, 7, 220);
    let [(steps, clocks), _] = run_all(rsp_design(), &cases);
    println!(
        "{} fresh cases, {steps} instructions, {clocks} clocks",
        cases.len()
    );
}

/// A harness that cannot fail proves nothing, so the RTL is broken on
/// purpose, one rule at a time, and the committed corpus has to notice
/// each. Most of these are the rule somebody would write who had not been
/// told: the wiki's rule for a reciprocal's source lane, a clamp of the
/// wrong kind, a load that wraps like a store.
#[test]
fn a_broken_rsp_does_not_pass() {
    let faults = [
        (
            "the next vector operation reads the previous destination before writeback",
            "&& im_q[15:11] != sa && im_q[20:16] != sa;",
            ";",
        ),
        (
            "VMULU clamps as a signed number",
            "v_ctl = {R_BIG, N_ADD, K_UNS, b_mlf, T_P, 2'd0};",
            "v_ctl = {R_BIG, N_ADD, K_MID, b_mlf, T_P, 2'd0};",
        ),
        (
            "the low third of the accumulator saturates like the middle",
            "big_neg ? 16'h0000 : big_pos ? 16'hFFFF : big[15:0];",
            "big_neg ? 16'h0000 : big_pos ? 16'h7FFF : big[15:0];",
        ),
        (
            "a reciprocal reads the lane VMOV would, as the wiki says",
            "wire [15:0] rc_pick = vlane(qb, ve[2:0]);",
            "wire [15:0] rc_pick = vlane(bc_vt, ir[13:11]);",
        ),
        ("VCH leaves VCE clear", "ce_n = rf;", "ce_n = 1'b0;"),
        (
            "SPV and SUV are each other",
            "((g < 8) == (mk == 5'd6)) ? ln[15:8] : ln[14:7];",
            "((g < 8) == (mk == 5'd7)) ? ln[15:8] : ln[14:7];",
        ),
        (
            "LLV past the register's end wraps to its beginning",
            "5'd0, 5'd1, 5'd2, 5'd3: mk_b = past & (de < m_len);",
            "5'd0, 5'd1, 5'd2, 5'd3: mk_b = (de < m_len);",
        ),
        (
            "SFV's lanes for element 11 are element 4's",
            "4'd11:       sf_sel = {3'd3, 3'd0, 3'd1, 3'd2};",
            "4'd11:       sf_sel = {3'd1, 3'd2, 3'd3, 3'd0};",
        ),
        (
            "LFV takes its second half four bytes on, not eight",
            "wire [3:0] fv = (g < 4) ? 4 * g : (4 * g + 8) % 16;",
            "wire [3:0] fv = (g < 4) ? 4 * g : (4 * g + 4) % 16;",
        ),
        (
            "a DMA past the end of DMEM goes on into IMEM",
            "dma_mem[11:3] <= dma_mem[11:3] + 9'd1;\n                            dma_st <= D_ADV;",
            "dma_mem <= dma_mem + 10'd1;\n                            dma_st <= D_ADV;",
        ),
        (
            "a DMA from beyond RDRAM reads what is 8 MiB below",
            "else if (dma_far) begin",
            "else if (1'b0) begin",
        ),
        (
            "the skip between a DMA's rows is forgotten",
            "dma_ram  <= dma_ram + 21'd1 + {12'd0, dma_skip};",
            "dma_ram  <= dma_ram + 21'd1;",
        ),
        (
            "the processor's write of a DMA register waits for the transfer to end",
            "& ~(dma_busy & rp_dmareg & (q_full | dma_fin));",
            "& ~(dma_busy & rp_dmareg);",
        ),
        (
            "a transfer that waited begins where the one before it ended",
            "if (p_mem_v) dma_mem <= p_mem;",
            "if (1'b0) dma_mem <= p_mem;",
        ),
        (
            "set and clear written together clear",
            "pair = (clr & ~set) ? 1'b0 : (set & ~clr) ? 1'b1 : cur;",
            "pair = clr ? 1'b0 : set ? 1'b1 : cur;",
        ),
        (
            "the instruction that sets single step is not itself stepped",
            "if (sstep_n) halted <= 1'b1;",
            "if (sstep) halted <= 1'b1;",
        ),
        (
            "a jump through a register keeps bits above the 12-bit counter out of step",
            "6'd8: begin x_taken = 1'b1; x_target = a[11:2]; end",
            "6'd8: begin x_taken = 1'b1; x_target = a[9:0]; end",
        ),
        (
            "BLTZAL links only when it branches",
            "if (rt[4:1] == 4'b1000) begin x_dest = 5'd31; x_val = link; end",
            "if (rt[4:1] == 4'b1000 && x_taken) begin x_dest = 5'd31; x_val = link; end",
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
        let design = design_from(&sources);
        // The first case that notices is enough, and is named.
        // A run that the harness itself refuses — the processor kept
        // waiting, a memory holding x — is noticed as well.
        let caught = committed_cases().iter().find(|case| {
            catch_unwind(AssertUnwindSafe(|| {
                !differences(case, &run_on_rtl(&design, case).0).is_empty()
            }))
            .unwrap_or(true)
        });
        let Some(case) = caught else {
            panic!("an RSP in which {what} passes the corpus");
        };
        println!("caught by {}: {what}", case.name);
    }
}

/// The clocks an instruction takes, counted: the figures in the RTL's
/// header and the README.
#[test]
fn instructions_take_the_clocks_the_header_says() {
    let program: [(u32, u64, &str); 28] = [
        // The first is only there to be counted from.
        (0x0000_0000, 0, "NOP"),
        (0x2401_0001, 1, "ADDIU"),
        (0x4A02_08D0, 2, "VADD"),
        (0x4A02_0910, 1, "independent VADD"),
        (0x4A02_2150, 2, "VADD reading the preceding result as VS"),
        (0x4A05_0990, 2, "VADD reading the preceding result as VT"),
        (0x4A02_09CF, 1, "independent VMADH"),
        (0x4A02_0A0E, 1, "VMADN consuming the updated accumulator"),
        (0x4A01_00F0, 4, "VRCP"),
        (0xC801_2000, 2, "LQV of sixteen bytes"),
        (0xC821_2000, 2, "LQV from byte one"),
        (0xC821_2800, 2, "LRV at byte one"),
        (0xC801_1801, 2, "LDV ending at byte fifteen"),
        (0xC821_1801, 3, "LDV across two lines"),
        (0xC801_3000, 2, "LPV in the first half"),
        (0xC801_3001, 3, "LPV in the second half"),
        (0xE803_2002, 1, "SQV of sixteen bytes"),
        (0xE803_5800, 2, "STV reads a group of registers"),
        (0x8C02_0000, 2, "LW"),
        (0x8C02_000C, 2, "LW ending at byte fifteen"),
        (0x8C02_000D, 3, "LW across two lines"),
        (0x9402_000E, 2, "LHU ending at byte fifteen"),
        (0x9402_0FFF, 3, "LHU wrapping through byte zero"),
        (0x8002_000F, 2, "LB at byte fifteen"),
        (0xAC02_0040, 1, "SW"),
        (0xAC02_0FFF, 1, "SW wrapping through byte zero"),
        (0x4803_0800, 1, "MFC2"),
        (0x0000_000D, 1, "BREAK"),
    ];
    let mut r = Rsp::new(rsp_design());
    for (i, (word, _, _)) in program.iter().enumerate() {
        r.port(R_IMEM + i as u64, Some(*word));
    }
    r.port(R_PC, Some(0));
    r.port(R_STATUS, Some(1));
    // The clock after the write is answered is the first fetch.
    let mut wrong = Vec::new();
    for (_, clocks, name) in &program {
        let before = r.clocks;
        let steps = r.end.steps;
        while r.end.steps == steps {
            r.clock();
            assert!(r.clocks - before < 100, "{name} does not complete");
        }
        let took = r.clocks - before;
        if *clocks != 0 && took != *clocks {
            wrong.push(format!("{name} took {took} clocks, not {clocks}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("; "));
}

/// The XBUS port broken on purpose, three ways, and the test above has
/// to notice each: by an answer that is not what DMEM held, or by the
/// case no longer ending as the executor says.
#[test]
fn a_broken_xbus_does_not_pass() {
    // (what is broken, the text to find, what replaces it, the case)
    let faults = [
        (
            "the RDP's read is made while the core has the memory",
            "wire        xb_free  = ~dm_rsp & ~dma_mem_use & ~(in_idle & rp_ask);",
            "wire        xb_free  = ~dma_mem_use & ~(in_idle & rp_ask);",
            "mem_000",
        ),
        (
            "the second eight bytes of a line are its first",
            "xb_data <= xb_half ? dl_q[63:0] : dl_q[127:64];",
            "xb_data <= dl_q[127:64];",
            "mem_000",
        ),
        (
            "the RDP's address takes the memory from a DMA",
            "wire        xb_free  = ~dm_rsp & ~dma_mem_use & ~(in_idle & rp_ask);",
            "wire        xb_free  = ~dm_rsp & ~(in_idle & rp_ask);",
            "cpu_dma_000",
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
        let design = design_from(&sources);
        let case = committed_cases()
            .iter()
            .find(|c| c.name == name)
            .unwrap_or_else(|| panic!("no case `{name}`"));
        let (got, _, xbus) = run_with(&design, case, true);
        let wrong = differences(case, &got);
        let answers = xbus.expect("an RDP").wrong;
        assert!(
            !wrong.is_empty() || !answers.is_empty(),
            "an RSP in which {what} passes `{name}`"
        );
        println!(
            "caught, by {} wrong answers and {} differences: {what}",
            answers.len(),
            wrong.len()
        );
    }
}

/// What [`processor_beside_a_transfer`] counted.
struct Beside {
    /// Accesses to a memory answered while a transfer ran.
    answered: u64,
    /// The most clocks one of them took, from asking to the answer taken.
    longest: u64,
    /// What was not as it should be.
    wrong: Vec<String>,
}

/// Two transfers, with the processor in the memories all the while, as
/// libdragon's boot code is: it runs from DMEM, its stack is there, and
/// it clears RDRAM by SP DMA out of IMEM as it goes.
///
/// First 8 KiB out of IMEM to RDRAM, with the processor reading and
/// writing all of DMEM and reading IMEM. Then 2 KiB from RDRAM into the
/// lower half of DMEM, with the processor reading and writing the upper
/// half and IMEM. Every read is compared with a model of the two
/// memories kept here, and at the end RDRAM, DMEM and IMEM are.
///
/// The processor never touches a word a running transfer writes, nor
/// writes one it reads: what happens there is a matter of clocks, and no
/// document says.
fn processor_beside_a_transfer(design: &Design) -> Beside {
    let mut r = Rsp::new(design);
    let mut rng = 0x2545_F491_4F6C_DD1Du64;
    let mut next = move || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng
    };
    let low = |v: u64| u32::try_from(v & 0xFFFF_FFFF).expect("32 bits");
    // [0] is DMEM and [1] IMEM, as the processor should find them.
    let mut model = [[0u32; 1024]; 2];
    for (bank, base) in [(0, R_DMEM), (1, R_IMEM)] {
        for i in 0..1024u64 {
            let word = low(next());
            model[bank][usize::try_from(i).expect("small")] = word;
            r.port(base + i, Some(word));
        }
    }
    let source = model[1];
    let mut out = Beside {
        answered: 0,
        longest: 0,
        wrong: Vec::new(),
    };
    let dma_busy = r.net_named("dma_busy");
    // `from` is the first word of DMEM the processor may touch, and
    // `imem` whether it may write IMEM.
    let mut beside =
        |r: &mut Rsp, out: &mut Beside, model: &mut [[u32; 1024]; 2], from: u64, imem: bool| {
            r.bound = Some(7);
            while r.get(dma_busy) == 1 {
                let pick = next();
                let bank = usize::try_from(pick >> 8 & 1).expect("a bit");
                let index = if bank == 0 {
                    from + (pick >> 16) % (1024 - from)
                } else {
                    (pick >> 16) % 1024
                };
                let write = pick & 3 == 0 && (bank == 0 || imem);
                let base = if bank == 0 { R_DMEM } else { R_IMEM };
                let slot = &mut model[bank][usize::try_from(index).expect("small")];
                let before = r.clocks;
                if write {
                    *slot = low(next());
                    r.port(base + index, Some(*slot));
                } else {
                    let got = r.port(base + index, None);
                    if got != *slot && out.wrong.len() < 8 {
                        out.wrong.push(format!(
                            "word {index:#x} of memory {bank} read {got:08x} during a transfer and \
                         holds {:08x}",
                            *slot
                        ));
                    }
                }
                out.answered += 1;
                out.longest = out.longest.max(r.clocks - before);
                assert!(r.clocks < 400_000, "a transfer does not end");
            }
            r.bound = None;
        };

    // Out of IMEM: two rows of 4 KiB, the second wrapping onto the first.
    r.port(R_REGS, Some(0x1000));
    r.port(R_REGS + 1, Some(0));
    r.port(R_REGS + 3, Some(1 << 12 | 0xFFF));
    beside(&mut r, &mut out, &mut model, 0, false);
    for i in 0..2048u32 {
        let half = |a: u32| u32::from(r.ram.mem.get(&a).copied().unwrap_or(0));
        let got = half(2 * i) << 16 | half(2 * i + 1);
        let want = source[(i % 1024) as usize];
        if got != want && out.wrong.len() < 8 {
            out.wrong.push(format!(
                "RDRAM word {i:#x} is {got:08x} after the transfer out of IMEM, not {want:08x}"
            ));
        }
    }
    // Into the lower half of DMEM, from where RDRAM now holds IMEM's
    // upper half.
    r.port(R_REGS, Some(0));
    r.port(R_REGS + 1, Some(0x800));
    r.port(R_REGS + 2, Some(0x7FF));
    model[0][..512].copy_from_slice(&source[512..]);
    beside(&mut r, &mut out, &mut model, 512, true);
    for (bank, base) in [(0, R_DMEM), (1, R_IMEM)] {
        for i in 0..1024u64 {
            let got = r.port(base + i, None);
            let want = model[bank][usize::try_from(i).expect("small")];
            if got != want && out.wrong.len() < 8 {
                out.wrong.push(format!(
                    "word {i:#x} of memory {bank} is {got:08x} at the end, not {want:08x}"
                ));
            }
        }
    }
    out
}

/// Two 56-byte rows starting eight bytes before an SDRAM row boundary.
/// The skip makes the second row start on the same 32-byte alignment.
/// Check commands, IMEM wrap and skipped words in both directions.
/// Pause at each of the first two beats of a continuing group in turn.
#[test]
fn sp_dma_groups_units_without_crossing_a_row_or_a_skip() {
    for gap in [None, Some(12), Some(11)] {
        let mut r = Rsp::new(rsp_design());
        let busy = r.net_named("dma_busy");
        for i in 0u16..64 {
            r.ram.mem.insert(0x1fc + u32::from(i), 0x4000 + i);
        }
        for write in [false, true] {
            let start = if write { 0x7f8 } else { 0x3f8 };
            r.port(R_REGS, Some(0x1ff8));
            r.port(R_REGS + 1, Some(start));
            r.port(
                R_REGS + if write { 3 } else { 2 },
                Some(8 << 20 | 1 << 12 | 55),
            );
            let mut commands = Vec::new();
            let mut paused = false;
            for _ in 0..1000 {
                if r.get(busy) == 0 {
                    break;
                }
                if matches!(r.ram.state, RamState::Granted) {
                    commands.push((r.get(r.ram.cmd_addr), r.get(r.ram.cmd_len) + 1));
                    assert_eq!(r.get(r.ram.cmd_we), u64::from(write));
                }
                if let RamState::Read {
                    addr,
                    left,
                    wait: 0,
                } = r.ram.state
                    && Some(left) == gap
                    && !paused
                {
                    r.ram.state = RamState::Read {
                        addr,
                        left,
                        wait: 3,
                    };
                    paused = true;
                }
                r.clock();
            }
            assert_eq!(r.get(busy), 0);
            assert_eq!(paused, !write && gap.is_some());
            let base = u64::from(start / 2);
            assert_eq!(
                commands,
                [
                    (base, 4),
                    (base + 4, 16),
                    (base + 20, 8),
                    (base + 32, 4),
                    (base + 36, 16),
                    (base + 52, 8)
                ]
            );
            if !write {
                for i in 0..28 {
                    let k = 2 * i + 4 * (i / 14);
                    let address = R_IMEM + u64::from((1022 + i) % 1024);
                    assert_eq!(r.port(address, None), ((0x4000 + k) << 16) | (0x4001 + k));
                }
            }
        }
        for i in 0u16..64 {
            let want = (i % 32 < 28).then_some(0x4000 + i);
            assert_eq!(r.ram.mem.get(&(0x3fc + u32::from(i))).copied(), want);
        }
    }
}

/// Credit three reads before supplying data. Stop for a save at the
/// first burst boundary with the last short read still awaiting a grant.
/// Check the SP memory wrap with and without gaps in the return stream.
#[test]
fn sp_dma_can_accept_consecutive_read_bursts() {
    let mut r = Rsp::new(rsp_design());
    let busy = r.net_named("dma_busy");
    r.port(R_REGS, Some(0xff8));
    r.port(R_REGS + 1, Some(0x3f8));
    r.port(R_REGS + 2, Some(87));
    // Take over the first grant from the serial responder.
    assert!(matches!(r.ram.state, RamState::Granted));
    r.ram.state = RamState::Idle;
    let drive = |r: &mut Rsp, grant: bool, word: Option<u64>| {
        let bit = |v: bool| Logic::from_u64(u64::from(v), 1);
        r.sim.set(r.ram.cmd_ready, bit(grant));
        r.sim.set(r.ram.rd_valid, bit(word.is_some()));
        r.sim.set(
            r.ram.rd_data,
            Logic::from_u64(0x4000 + word.unwrap_or(0), 18),
        );
        r.sim
            .set(r.ram.rd_last, bit(matches!(word, Some(3 | 19 | 35 | 43))));
        r.sim.step();
    };
    let check = |r: &mut Rsp, addr, len| {
        assert_eq!(r.get(r.ram.cmd_valid), 1);
        assert_eq!(r.get(r.ram.cmd_addr), addr);
        assert_eq!(r.get(r.ram.cmd_we), 0);
        assert_eq!(r.get(r.ram.cmd_len) + 1, len);
    };
    for (addr, len) in [(0x1fc, 4), (0x200, 16), (0x210, 16)] {
        check(&mut r, addr, len);
        drive(&mut r, false, None);
        check(&mut r, addr, len);
        drive(&mut r, true, None);
    }
    for i in 0..4 {
        check(&mut r, 0x220, 8);
        drive(&mut r, false, Some(i));
    }
    let ss = SaveState::of(&r);
    let saved = ss.save(&mut r);
    for pause in [false, true] {
        if pause {
            ss.restore(&mut r, &saved);
        }
        for i in 4..44 {
            if pause && matches!(i, 4 | 21 | 36) {
                drive(&mut r, false, None);
            }
            if i <= 7 {
                check(&mut r, 0x220, 8);
            } else {
                assert_eq!(r.get(r.ram.cmd_valid), 0);
            }
            drive(&mut r, i == 7, Some(i));
        }
        for _ in 0..4 {
            r.clock();
        }
        assert_eq!(r.get(busy), 0);
        for i in 0..22 {
            let addr = R_DMEM + u64::from((1022 + i) % 1024);
            assert_eq!(
                r.port(addr, None),
                ((0x4000 + 2 * i) << 16) | (0x4001 + 2 * i)
            );
        }
    }
}

/// The first unit ends at 8 MiB. None of the later units may issue a
/// wrapped request even if the arbiter has room before the first reply.
#[test]
fn sp_dma_never_prefetches_past_installed_ram() {
    let mut r = Rsp::new(rsp_design());
    let busy = r.net_named("dma_busy");
    for i in 0u16..4 {
        r.ram.mem.insert(0x3f_fffc + u32::from(i), 0x1000 + i);
    }
    r.port(R_REGS, Some(0));
    r.port(R_REGS + 1, Some(0x7f_fff8));
    r.port(R_REGS + 2, Some(39));
    assert_eq!(r.get(r.ram.cmd_addr), 0x3f_fffc);
    assert_eq!(r.get(r.ram.cmd_len), 3);
    r.clock();
    for _ in 0..100 {
        assert_eq!(r.get(r.ram.cmd_valid), 0);
        if r.get(busy) == 0 {
            break;
        }
        r.clock();
    }
    assert_eq!(r.get(busy), 0);
    assert_eq!(r.port(R_DMEM, None), 0x1000_1001);
    assert_eq!(r.port(R_DMEM + 1, None), 0x1002_1003);
    for i in 2..10 {
        assert_eq!(r.port(R_DMEM + i, None), 0);
    }
}

/// Each granted write supplies a beat on every clock, even across
/// eight-byte units. Stop the receiver at each beat in turn, including
/// while the next pair of words is being read out of SP memory.
#[test]
fn sp_dma_streams_writes_and_holds_a_stalled_beat() {
    for pause in 0..16 {
        let mut r = Rsp::new(rsp_design());
        for i in 0..8 {
            r.port(R_DMEM + u64::from(i), Some(0x1234_5678 + i * 0x0101_0101));
        }
        r.port(R_REGS, Some(0));
        r.port(R_REGS + 1, Some(0x400));
        r.port(R_REGS + 3, Some(31));
        for _ in 0..20 {
            if matches!(r.ram.state, RamState::Write { .. }) {
                break;
            }
            r.clock();
        }
        for i in 0..16 {
            let expected = if i % 2 == 0 { 0x1234 } else { 0x5678 } + i / 2 * 0x101;
            r.ram.pause_write = i == pause;
            for _ in 0..if i == pause { 4 } else { 1 } {
                assert_eq!(r.get(r.ram.wr_valid), 1);
                assert_eq!(r.get(r.ram.wr_data), expected);
                r.clock();
            }
            if r.ram.pause_write {
                r.ram.pause_write = false;
                assert_eq!(r.get(r.ram.wr_data), expected);
                r.clock();
            }
        }
        assert!(matches!(r.ram.state, RamState::Idle));
    }
}

/// The console's processor is not held by an SP DMA: it reads and writes
/// the RSP's two memories while one runs. libdragon's boot code relies on
/// it — it executes from DMEM, with its stack there, while its own
/// transfers out of IMEM clear RDRAM "in background" — and the n64brew
/// wiki says the part has no arbiter there at all (README.md, "The
/// processor during a transfer").
///
/// Catches: a port that makes a memory access wait for the transfer (the
/// bound is seven clocks; this RTL did exactly that); an access that
/// returns something other than the memory's word; an access that takes
/// the memory in a clock the transfer needs it, by what the transfer then
/// moves; a write by the processor lost.
///
/// Does not catch: what the processor sees in a word the running transfer
/// is writing, or what the transfer sends of a word the processor writes
/// under it — the test stays out of those, the part corrupts there by the
/// wiki's account, and here it is a matter of clocks. Nor anything with
/// the core running: a transfer stops it.
#[test]
fn the_processor_reaches_a_memory_while_a_transfer_runs() {
    let seen = processor_beside_a_transfer(rsp_design());
    assert!(seen.wrong.is_empty(), "{}", seen.wrong.join("; "));
    assert!(
        seen.answered > 1000,
        "only {} accesses were made while a transfer ran",
        seen.answered
    );
    println!(
        "{} reads and writes of DMEM and IMEM answered while a transfer ran, the slowest {} \
         clocks from asking to the answer taken",
        seen.answered, seen.longest
    );
}

/// That test broken three ways, each of which it has to notice.
#[test]
fn a_broken_arbiter_does_not_pass() {
    let faults = [
        (
            "the memories wait for a transfer to end",
            "& ~(rp_ismem & dma_mem_use)",
            "& ~(rp_ismem & dma_busy)",
        ),
        (
            "the processor takes the memory while a transfer asks for its second word",
            "dma_put | (dma_act & ((dma_st == D_GET0) | (dma_st == D_GET1)));",
            "dma_put | (dma_act & (dma_st == D_GET0));",
        ),
        (
            "the processor takes the memory from a transfer's put",
            "dma_put | (dma_act & ((dma_st == D_GET0) | (dma_st == D_GET1)));",
            "dma_act & ((dma_st == D_GET0) | (dma_st == D_GET1));",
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
        let design = design_from(&sources);
        // A processor kept waiting is a panic in the port; anything else
        // is in the list.
        let caught = catch_unwind(AssertUnwindSafe(|| processor_beside_a_transfer(&design)))
            .map_or(true, |seen| !seen.wrong.is_empty());
        assert!(caught, "an RSP in which {what} passes");
        println!("caught: {what}");
    }
}

// ---------------------------------------------------------------------------
// Single-step
// ---------------------------------------------------------------------------

/// SP_STATUS's single-step bit, set together with the halt-clear so a write
/// of `0x41` releases the core for exactly one instruction. Bit 0 clears
/// HALT; bit 6 sets the single-step flag (status bit 5), whose effect is to
/// halt again after the next instruction retires (`ip/cpu/n64_rsp`,
/// SP_STATUS; the console model is `tests/n64/machine.rs`, `sp_write`).
const STATUS_STEP_GO: u32 = 0x41;

/// Single-stepping the RTL runs exactly one instruction per release, and
/// the instruction it runs — its address, the register it wrote and the
/// value — is the one the executor runs from the same state and the one
/// worked out by hand.
///
/// A five-instruction straight-line program is loaded into IMEM; the sixth
/// release steps the zero word past it, which is `SLL $0, $0, 0`, a NOP that
/// still retires and writes register zero. Each release writes
/// [`STATUS_STEP_GO`] and the core is clocked until it halts again; the
/// number of instructions it retired in that span (counted through the
/// debug port that folds every step) must be one, and the single event it
/// shows must match.
///
/// Catches: a release that runs more than one instruction or none (the
/// single-step flag ignored, or cleared with the halt), and a stepped
/// instruction whose debug event differs from the executor's or from the
/// hand value. Does not catch: single-stepping interleaved with a DMA, or
/// the interrupt a single-stepped BREAK raises — the corpus and
/// `tests/n64_lockstep.rs` cover BREAK and its interrupt.
#[test]
fn the_rsp_single_steps() {
    // addiu writing four distinct registers, then a zero word (a NOP).
    let program: [u32; 5] = [
        0x2408_0011, // addiu t0, zero, 0x11
        0x2409_0022, // addiu t1, zero, 0x22
        0x250A_0100, // addiu t2, t0, 0x100  -> 0x111
        0x240B_FFFF, // addiu t3, zero, -1   -> 0xFFFF_FFFF
        0x0000_0000, // sll   zero, zero, 0  (NOP, retires writing r0)
    ];
    // (pc, register, value) worked out by hand.
    let expect: [(u64, u64, u64); 6] = [
        (0, 8, 0x11),
        (4, 9, 0x22),
        (8, 10, 0x111),
        (12, 11, 0xFFFF_FFFF),
        (16, 0, 0),
        (20, 0, 0), // the second zero word
    ];

    // The executor, released one instruction at a time, as the model is.
    let mut m = Machine::new(&[]);
    const E_IMEM: u32 = 0x0400_1000;
    const E_PC: u32 = 0x0408_0000;
    const E_STATUS: u32 = 0x0404_0010;
    for (i, &w) in program.iter().enumerate() {
        m.bus
            .write(E_IMEM + 4 * u32::try_from(i).expect("small"), w, 0xF);
    }
    m.bus.write(E_PC, 0, 0xF);
    let mut exec: Vec<(u64, u64, u64)> = Vec::new();
    for _ in 0..expect.len() {
        m.bus.write(E_STATUS, STATUS_STEP_GO, 0xF);
        let mut ran = 0;
        while let Some(ev) = m.step_rsp() {
            exec.push((u64::from(ev.pc), u64::from(ev.reg), u64::from(ev.value)));
            ran += 1;
        }
        assert_eq!(
            ran, 1,
            "the executor ran {ran} instructions for one release"
        );
    }
    assert_eq!(exec, expect, "the executor did not match the hand program");

    // The RTL, the same.
    let mut r = Rsp::new(rsp_design());
    for (i, &w) in program.iter().enumerate() {
        r.port(R_IMEM + i as u64, Some(w));
    }
    r.port(R_PC, Some(0));
    let mut rtl: Vec<(u64, u64, u64)> = Vec::new();
    for release in 0..expect.len() {
        let before = r.end.steps;
        r.port(R_STATUS, Some(STATUS_STEP_GO));
        assert_eq!(
            r.get(r.halted),
            0,
            "release {release}: the core did not leave HALT"
        );
        let begin = r.clocks;
        while r.get(r.halted) == 0 {
            if r.get(r.dbg_step) == 1 {
                rtl.push((r.get(r.dbg_pc), r.get(r.dbg_reg), r.get(r.dbg_data)));
            }
            r.clock();
            assert!(
                r.clocks - begin < 200,
                "release {release}: the single step did not halt"
            );
        }
        let ran = r.end.steps - before;
        assert_eq!(ran, 1, "release {release}: the RTL ran {ran} instructions");
    }
    assert_eq!(
        rtl.len(),
        expect.len(),
        "the debug port showed {} events for {} releases",
        rtl.len(),
        expect.len()
    );
    assert_eq!(rtl, expect, "the RTL's single-stepped events differ");
    assert_eq!(
        rtl, exec,
        "the RTL and the executor single-stepped differently"
    );
    println!(
        "{} single-step releases, each one instruction, matching the executor and the hand program",
        expect.len()
    );
}

// ---------------------------------------------------------------------------
// Save-state round-trip
// ---------------------------------------------------------------------------

/// The save ports of `n64_rsp`, gathered for the round-trip test.
struct SaveState {
    o: NetHandle,
    i: NetHandle,
    we: NetHandle,
    imem_addr: NetHandle,
    imem_we: NetHandle,
    imem_wd: NetHandle,
    imem_rd: NetHandle,
    dmem_addr: NetHandle,
    dmem_we: NetHandle,
    dmem_wd: NetHandle,
    dmem_rd: NetHandle,
    regs_addr: NetHandle,
    regs_we: NetHandle,
    regs_din: NetHandle,
    regs_dout: NetHandle,
    vreg_addr: NetHandle,
    vreg_we: NetHandle,
    vreg_din: NetHandle,
    vreg_dout: NetHandle,
}

/// What a save captured: the scalar vector and the four memories, each as
/// the save port reads it (IMEM and DMEM word by word, the two register
/// files register by register).
struct Snapshot {
    scalar: Logic,
    imem: Vec<Logic>,
    dmem: Vec<Logic>,
    regs: Vec<Logic>,
    vreg: Vec<Logic>,
}

impl SaveState {
    fn of(r: &Rsp) -> SaveState {
        let n = |s: &str| r.net_named(s);
        SaveState {
            o: n("ss_o"),
            i: n("ss_i"),
            we: n("ss_we"),
            imem_addr: n("ss_imem_addr"),
            imem_we: n("ss_imem_we"),
            imem_wd: n("ss_imem_wd"),
            imem_rd: n("ss_imem_rd"),
            dmem_addr: n("ss_dmem_addr"),
            dmem_we: n("ss_dmem_we"),
            dmem_wd: n("ss_dmem_wd"),
            dmem_rd: n("ss_dmem_rd"),
            regs_addr: n("ss_regs_addr"),
            regs_we: n("ss_regs_we"),
            regs_din: n("ss_regs_din"),
            regs_dout: n("ss_regs_dout"),
            vreg_addr: n("ss_vreg_addr"),
            vreg_we: n("ss_vreg_we"),
            vreg_din: n("ss_vreg_din"),
            vreg_dout: n("ss_vreg_dout"),
        }
    }

    /// A save: `ss_o` and every memory word, all read combinationally with
    /// no clock, so the whole capture is one instant of the core's state.
    fn save(&self, r: &mut Rsp) -> Snapshot {
        let read = |r: &mut Rsp, addr: NetHandle, data: NetHandle, n: u64, bits: u32| {
            (0..n)
                .map(|idx| {
                    r.sim.set(addr, Logic::from_u64(idx, bits));
                    r.sim.get(data)
                })
                .collect::<Vec<Logic>>()
        };
        Snapshot {
            scalar: r.sim.get(self.o),
            imem: read(r, self.imem_addr, self.imem_rd, 1024, 10),
            dmem: read(r, self.dmem_addr, self.dmem_rd, 1024, 10),
            regs: read(r, self.regs_addr, self.regs_dout, 32, 5),
            vreg: read(r, self.vreg_addr, self.vreg_dout, 32, 5),
        }
    }

    /// Streams one memory back, the given write port held high across the
    /// pass. `ss_we` must already be high so the core stands frozen; its
    /// own writes of the memory are off while it is.
    fn stream(
        &self,
        r: &mut Rsp,
        addr: NetHandle,
        we: NetHandle,
        wd: NetHandle,
        bits: u32,
        words: &[Logic],
    ) {
        r.sim.set(we, Logic::from_u64(1, 1));
        for (idx, word) in words.iter().enumerate() {
            r.sim.set(
                addr,
                Logic::from_u64(u64::try_from(idx).expect("small"), bits),
            );
            r.sim.set(wd, word.clone());
            r.sim.step();
        }
        r.sim.set(we, Logic::from_u64(0, 1));
    }

    /// A restore: hold `ss_we` so the core freezes at `snapshot.scalar`,
    /// stream each memory back under it, then let go. `scribble` first
    /// overwrites every memory with a value nothing in the snapshot holds,
    /// so that a restore path left out shows as a divergence rather than a
    /// memory that happened to be right already (IMEM in particular is
    /// never written by the core, so without this its restore would be
    /// untested).
    fn restore(&self, r: &mut Rsp, snapshot: &Snapshot) {
        r.sim.set(self.we, Logic::from_u64(1, 1));
        r.sim.set(self.i, snapshot.scalar.clone());

        let junk32 = |n: usize| vec![Logic::from_u64(0xA5A5_5A5A, 32); n];
        let junk128 = vec![
            Logic::from_u64(0xA5A5_5A5A_A5A5_5A5A, 64)
                .concat(&Logic::from_u64(0x5A5A_A5A5_5A5A_A5A5, 64));
            32
        ];
        self.stream(
            r,
            self.imem_addr,
            self.imem_we,
            self.imem_wd,
            10,
            &junk32(1024),
        );
        self.stream(
            r,
            self.dmem_addr,
            self.dmem_we,
            self.dmem_wd,
            10,
            &junk32(1024),
        );
        self.stream(
            r,
            self.regs_addr,
            self.regs_we,
            self.regs_din,
            5,
            &junk32(32),
        );
        self.stream(r, self.vreg_addr, self.vreg_we, self.vreg_din, 5, &junk128);

        self.stream(
            r,
            self.imem_addr,
            self.imem_we,
            self.imem_wd,
            10,
            &snapshot.imem,
        );
        self.stream(
            r,
            self.dmem_addr,
            self.dmem_we,
            self.dmem_wd,
            10,
            &snapshot.dmem,
        );
        self.stream(
            r,
            self.regs_addr,
            self.regs_we,
            self.regs_din,
            5,
            &snapshot.regs,
        );
        self.stream(
            r,
            self.vreg_addr,
            self.vreg_we,
            self.vreg_din,
            5,
            &snapshot.vreg,
        );

        r.sim.set(self.we, Logic::from_u64(0, 1));
    }
}

/// A rich mid-flight state saved, the core free-run and its `ss_o` traced
/// every clock, the save restored and the same clocks replayed: the two
/// traces must be identical. The scalar vector rides `ss_o` and is loaded
/// in the held `ss_we`; the four block RAMs — IMEM, DMEM, the scalar
/// register file and the 4096-bit vector register file — are streamed
/// through their addressed save ports, never a parallel restore, so the
/// default build keeps inferring them as RAM.
///
/// Why it is sharp. Three guards stand after the restore. The scalar
/// vector is compared whole (`ss_o == snapshot.scalar`), and then every
/// clock of the replay against the ground trace: a scalar the free-run
/// moved — the accumulator, the products, the program counter, the state,
/// the operand latches — that is dropped from the restore keeps its
/// post-run value and shows at once, even where the continuation never
/// reads it. The four memories are read back and compared directly; since
/// `restore` first scribbles each with a pattern the snapshot never held,
/// a dropped memory stream shows whether or not the program would touch
/// that word (IMEM, which the core never writes, is covered only because
/// of the scribble). The non-vacuity check on the accumulator guarantees
/// the save point is live state, not a reset the restore need not have
/// reproduced.
///
/// Verified sharp by hand, each reverted: routing `acc` to a scratch
/// register in the restore branch (the scalar comparison and the replay
/// both fail); disabling the product `p_r` restore (the replay fails);
/// and skipping the IMEM stream and the vector-register stream in
/// `restore` (the memory read-back fails). The DMEM and register-file
/// streams are the same read-back comparison, term for term.
///
/// What it does not catch: a scalar flip-flop the free-run leaves at its
/// reset value — the DMA-queue and signal registers, with a program that
/// does no DMA — is carried on `ss_o` and restored but is not told from a
/// drop here, since both runs read it the same (the known limitation of a
/// trace-equality save-state test). And, being pure simulation, nothing
/// about RAM inference on a part: that rests on `SS_ENABLE` gating every
/// save-port write, read by eye.
#[test]
fn a_saved_state_restores_and_the_rsp_retraces_itself() {
    let design = rsp_design();
    // A sweep of the func-0..15 vector ops — the multiplies and the
    // multiply-accumulates. It keeps the accumulator, the products, the
    // operand latches, the flags and the vector registers all churning
    // back to back, and does no DMA, so nothing but the clock moves while
    // a restore streams the memories back and the save point lands on live
    // state rather than something already dead.
    let case = committed_cases()
        .iter()
        .find(|c| c.name == "sweep_ops_00")
        .expect("the sweep_ops_00 case");

    let mut r = Rsp::new(design);
    let ss = SaveState::of(&r);
    for (&i, &w) in &case.imem {
        r.port(R_IMEM + u64::from(i), Some(w));
    }
    for (&i, &w) in &case.dmem {
        r.port(R_DMEM + u64::from(i), Some(w));
    }
    r.port(R_PC, Some(0));
    r.port(R_STATUS, Some(1)); // clear HALT: the core runs

    // Into a rich mid-flight state: run past the prologue's loads until
    // the accumulator (the low 384 bits of `ss_o`) is non-zero and the
    // core is mid vector-arithmetic, then a few clocks more. This keeps
    // the save point off reset and on live state without pinning a clock
    // count to the program.
    const TRACE: u64 = 40;
    let mut setup = 0;
    while r.sim.get(ss.o).slice(383, 0) == Logic::zero(384) {
        r.clock();
        setup += 1;
        assert!(
            setup < 2000 && r.get(r.halted) == 0,
            "the accumulator never came alive before the program ended"
        );
    }
    for _ in 0..8 {
        r.clock();
    }
    assert_eq!(
        r.get(r.halted),
        0,
        "the setup halted the core before the save"
    );

    let snapshot = ss.save(&mut r);

    // Not vacuous: the save must have moved the core off reset.
    let reset_scalar = Rsp::new(design).sim.get(ss.o);
    assert_ne!(
        snapshot.scalar, reset_scalar,
        "the setup left the core at reset; the round-trip would be vacuous"
    );

    // Free-run from the save, tracing `ss_o` every clock.
    let mut ground = Vec::new();
    for _ in 0..TRACE {
        r.clock();
        ground.push(r.sim.get(ss.o));
    }
    assert_eq!(
        r.get(r.halted),
        0,
        "the core halted during the traced run; shorten TRACE"
    );

    // The scalar restore is only proven sharp for state the free-run
    // actually moved: a field static across the trace reads the same
    // whether or not it is restored. The accumulator rides the low 384
    // bits of `ss_o`; assert it changed, so that dropping it from the
    // restore would be caught here rather than slipping through.
    let post = r.sim.get(ss.o);
    assert_ne!(
        post.slice(383, 0),
        snapshot.scalar.slice(383, 0),
        "the accumulator did not move during the trace; the save point is dead for it"
    );

    // Restore and replay the same clocks.
    ss.restore(&mut r, &snapshot);
    assert_eq!(
        r.sim.get(ss.o),
        snapshot.scalar,
        "restore did not reproduce the saved scalar state"
    );
    let after = ss.save(&mut r);
    assert!(
        after.imem == snapshot.imem
            && after.dmem == snapshot.dmem
            && after.regs == snapshot.regs
            && after.vreg == snapshot.vreg,
        "restore did not reproduce the four memories"
    );

    let mut replay = Vec::new();
    for _ in 0..TRACE {
        r.clock();
        replay.push(r.sim.get(ss.o));
    }

    assert_eq!(
        ground, replay,
        "the restored core did not retrace its state"
    );
    println!(
        "saved {} scalar bits plus four memories, traced {TRACE} clocks, restored and retraced \
         them exactly",
        snapshot.scalar.width()
    );
}

/// Restore right as a load commits. The data on the read port belongs
/// to the previous clock's address, even if DMEM has since changed.
#[test]
fn a_restore_keeps_the_returning_load_and_the_prefetched_instruction() {
    let mut r = Rsp::new(rsp_design());
    let ss = SaveState::of(&r);
    r.port(R_DMEM + 4, Some(0x1827_3645));
    r.port(R_IMEM, Some(0x8c01_0010)); // LW r1,16(r0)
    r.port(R_IMEM + 1, Some(0x2422_0001)); // ADDIU r2,r1,1
    r.port(R_IMEM + 2, Some(0x0000_000d)); // BREAK
    r.port(R_PC, Some(0));
    r.port(R_STATUS, Some(1));
    for _ in 0..16 {
        if r.get(r.dbg_step) != 0 {
            break;
        }
        r.clock();
    }
    assert_eq!(r.get(r.dbg_step), 1);
    assert_eq!(r.get(r.dbg_data), 0x1827_3645);
    let snap = ss.save(&mut r);
    for _ in 0..5 {
        r.clock();
    }
    ss.restore(&mut r, &snap);
    assert_eq!(r.get(r.dbg_data), 0x1827_3645);
    r.clock();
    assert_eq!(r.get(r.dbg_step), 1);
    assert_eq!(r.get(r.dbg_reg), 2);
    assert_eq!(r.get(r.dbg_data), 0x1827_3646);
}
