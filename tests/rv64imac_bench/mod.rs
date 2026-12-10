//! The bench `ip/cpu/rv64imac` is simulated on: the core, a memory on
//! each port, four device registers, a free-running `mtime`, and the
//! retirement trace read off the RVFI port.
//!
//! Shared by `tests/ip_rv64imac_arch.rs` (the official architecture
//! tests), `tests/ip_rv64imac_sv39.rs` (directed S-mode and Sv39
//! programs) and `tests/ip_rv64imac.rs` (the core against
//! `tools/rv64imac_model.py`), and by the toolchain lookup they need.
//!
//! The platform. Every device register is a doubleword, because both
//! buses are 64 bits wide. The devices sit at a base address that is
//! `0xF000_0000` for the architecture tests and the directed programs
//! ([`Bench::new`]) and `0x1000_0000` for the model's programs
//! ([`Bench::model`]), which is where `tools/rv64imac_model.py`'s
//! `Platform` puts them:
//!
//! | Address | What |
//! |---|---|
//! | `0x0000_0000` | RAM, as many doublewords as the bench is given |
//! | base + `0x00` | write: halt; the run is over, and the value written is kept |
//! | base + `0x08` | write: a byte of console output (lane 0) |
//! | base + `0x10` | read / write: the interrupt lines, bit 0 software, 1 timer, 2 machine external, 3 supervisor external |
//! | base + `0x18` | write: lines to raise once the hart is asleep in WFI |
//! | base + `0x20` | the model's platform only, read / write: what `mtime` (and so `time`) is; it changes only when written |
//!
//! A store merges its byte lanes into a device register. Anything else
//! reads as zero and ignores writes. The bench requires `dmem_be` on
//! every transfer, read or write, to be one naturally aligned access of
//! one, two, four or eight bytes, and counts the reads that ask for
//! fewer than eight. On the bench's own platform `mtime` is the number
//! of clock edges since reset; on the model's it is the `TIME` register,
//! because the model counts no clocks.
//!
//! The core's Zkr `seed` port (built with EXT_ZKR = 1) is driven from a
//! deterministic stand-in, [`seed_value`]: the value of the `n`th access,
//! counting every clock `seed_rd` is high. `tools/rv64imac_model.py` has
//! the same function (its N25), so the model and the core read the same
//! sequence. With EXT_ZKR = 0 the port is ignored and `seed_rd` stays low.
//!
//! Each port answers after a number of wait states drawn per request
//! from a seeded generator, between zero and `stalls`; the core's
//! contract is that this changes how long a program takes and nothing
//! about what it does. With `check_contract` the bench also checks,
//! each cycle, that no request changes when its answer is put on the bus
//! and that none is withdrawn or changes while it waits.

#![allow(dead_code)]
#![allow(unreachable_pub)]
#![allow(
    clippy::cast_possible_truncation,
    reason = "bus fields: every narrowing cast here is the width the bus has"
)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use reticle::diag::Diagnostics;
use reticle::ir::Design;
use reticle::logic::Logic;
use reticle::sim::NetHandle;
use reticle::sim::compiled::{CompileOptions, CompiledSim};
use reticle::source::SourceMap;
use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};

pub const DEV_HALT: u64 = 0xF000_0000;
pub const DEV_PUTC: u64 = 0xF000_0008;
pub const DEV_IRQ: u64 = 0xF000_0010;
pub const DEV_ARM: u64 = 0xF000_0018;
pub const DEV_FAULT: u64 = 0xF000_0028;

/// Where `tools/rv64imac_model.py` puts the same registers, and its
/// `TIME` register after them.
pub const MODEL_DEV: u64 = 0x1000_0000;
const OFF_HALT: u64 = 0x00;
const OFF_PUTC: u64 = 0x08;
const OFF_IRQ: u64 = 0x10;
const OFF_ARM: u64 = 0x18;
const OFF_TIME: u64 = 0x20;
/// A store of a physical doubleword address here arms a bus error on every
/// access to that doubleword, on either port; a store of 0 disarms it. The
/// model's `Platform` has the same register.
const OFF_FAULT: u64 = 0x28;

/// What the bench's stand-in entropy source shows to the `n`th access of
/// `seed` (from 0): two BIST, then over and over WAIT, ES16, ES16, WAIT,
/// ES16, DEAD, ES16, BIST; the custom byte (bits 23:16) a function of `n`
/// in every state, and sixteen bits of a function of `n` in ES16 (zero
/// otherwise, as Zkr requires). Not entropy: a sequence both sides of the
/// comparison can compute. `tools/rv64imac_model.py`'s `seed_value` is
/// this, and its N25 says so.
pub fn seed_value(n: u64) -> u32 {
    const BIST: u32 = 0;
    const WAIT: u32 = 1;
    const ES16: u32 = 2;
    const DEAD: u32 = 3;
    const CYCLE: [u32; 8] = [WAIT, ES16, ES16, WAIT, ES16, DEAD, ES16, BIST];
    let opst = if n < 2 {
        BIST
    } else {
        CYCLE[((n - 2) % 8) as usize]
    };
    let custom = (n.wrapping_mul(37) & 0xFF) as u32;
    let entropy = if opst == ES16 {
        ((n.wrapping_mul(0x9E37) ^ (n >> 2) ^ 0x5A5A) & 0xFFFF) as u32
    } else {
        0
    };
    opst << 30 | custom << 16 | entropy
}

pub fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// The package's sources, in the order its manifest lists them. The three
/// cache modules are parsed with the rest but elaborated into the design only
/// when `ICACHE` / `DCACHE` are set (the default build does not instantiate
/// them, so its netlist is unchanged).
pub const SOURCES: [&str; 8] = [
    "ip/cpu/rv64imac/rtl/rv64imac_expand.v",
    "ip/cpu/rv64imac/rtl/rv64imac_muldiv.v",
    "ip/cpu/rv64imac/rtl/rv64imac_tlb.v",
    "ip/cpu/rv64imac/rtl/rv64imac_cache.v",
    "ip/cpu/rv64imac/rtl/rv64imac_icache.v",
    "ip/cpu/rv64imac/rtl/rv64imac_dcache.v",
    // The standalone Debug Module, instantiated only when DEBUG = 1 (as the
    // cache modules are instantiated only when ICACHE / DCACHE are set), so
    // the default build's netlist is unchanged.
    "ip/cpu/rv64imac/rtl/rv64imac_debug.v",
    "ip/cpu/rv64imac/rtl/rv64imac.v",
];

/// The sources as text, or `None` (with the reason printed) when this
/// copy of the crate does not carry `ip/`.
pub fn sources() -> Option<Vec<(String, String)>> {
    let mut out = Vec::new();
    for rel in SOURCES {
        match fs::read_to_string(root().join(rel)) {
            Ok(text) => out.push((rel.to_owned(), text)),
            Err(_) => {
                println!("skipping: {rel} is not in this copy of the crate");
                return None;
            }
        }
    }
    Some(out)
}

/// Elaborates the core with the given parameters (RVFI is always on).
pub fn design(sources: &[(String, String)], params: &[(&str, String)]) -> Design {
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
    let mut options = ElabOptions::new(Dialect::Verilog2005)
        .with_top("rv64imac")
        .with_param("RVFI", "1");
    for (name, value) in params {
        options = options.with_param(*name, value.as_str());
    }
    let refs: Vec<_> = parsed.iter().collect();
    let design = elaborate(&refs, &options, &mut diags);
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    design.expect("rv64imac produced no design")
}

/// One retirement, as the RVFI port presented it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Record {
    pub pc: u64,
    pub insn: u32,
    pub npc: u64,
    pub trap: bool,
    pub intr: bool,
    pub mode: u32,
    pub rs1: u32,
    pub rs1v: u64,
    pub rs2: u32,
    pub rs2v: u64,
    pub rd: u32,
    pub rdv: u64,
    pub maddr: u64,
    pub paddr: u64,
    pub rmask: u32,
    pub rdata: u64,
    pub wmask: u32,
    pub wdata: u64,
    /// mstatus, mepc, mcause, mtval, sepc, scause, stval, satp.
    pub csrs: [u64; 8],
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

const RVFI: [&str; 27] = [
    "rvfi_valid",
    "rvfi_insn",
    "rvfi_trap",
    "rvfi_intr",
    "rvfi_mode",
    "rvfi_rd_addr",
    "rvfi_rd_wdata",
    "rvfi_pc_rdata",
    "rvfi_pc_wdata",
    "rvfi_mem_addr",
    "rvfi_mem_paddr",
    "rvfi_mem_rmask",
    "rvfi_mem_wmask",
    "rvfi_mem_wdata",
    "rvfi_csr_mstatus_wdata",
    "rvfi_csr_mepc_wdata",
    "rvfi_csr_mcause_wdata",
    "rvfi_csr_mtval_wdata",
    "rvfi_csr_sepc_wdata",
    "rvfi_csr_scause_wdata",
    "rvfi_csr_stval_wdata",
    "rvfi_csr_satp_wdata",
    "rvfi_rs1_addr",
    "rvfi_rs1_rdata",
    "rvfi_rs2_addr",
    "rvfi_rs2_rdata",
    "rvfi_mem_rdata",
];

const PORTS: [&str; 22] = [
    "imem_addr",
    "imem_req",
    "imem_ready",
    "imem_rdata",
    "dmem_addr",
    "dmem_req",
    "dmem_we",
    "dmem_be",
    "dmem_wdata",
    "dmem_ready",
    "dmem_rdata",
    "irq_timer",
    "irq_software",
    "irq_external",
    "irq_s_external",
    "sleep",
    "rst_n",
    "mtime",
    // Bus-error inputs, driven by the platform with the transfer.
    "imem_err",
    "dmem_err",
    // Zkr's entropy source port (EXT_ZKR = 1).
    "seed",
    "seed_rd",
];

/// The Debug Module Interface nets, driven as a DTM/JTAG would (see
/// `rv64imac_debug`'s header). Present on the core whether or not DEBUG is
/// built; with DEBUG = 0 the outputs are inert.
const DMI: [&str; 9] = [
    "dmi_req_valid",
    "dmi_req_ready",
    "dmi_req_addr",
    "dmi_req_op",
    "dmi_req_data",
    "dmi_resp_valid",
    "dmi_resp_ready",
    "dmi_resp_data",
    "dmi_resp_op",
];

/// A running simulation of the core on the platform.
pub struct Bench<'d> {
    sim: CompiledSim<'d>,
    p: [NetHandle; 22],
    v: [NetHandle; 27],
    /// The Debug Module Interface nets (see [`DMI`]); driven each step from
    /// the fields below and sampled before the edge. With DEBUG = 0 they are
    /// inert, so a bench that never touches them runs exactly as before.
    dmi: [NetHandle; 9],
    dmi_req_valid: bool,
    dmi_op: u64,
    dmi_addr: u64,
    dmi_data: u64,
    /// The DMI outputs sampled the instant before the last edge.
    pub dmi_req_ready: bool,
    pub dmi_resp_valid: bool,
    pub dmi_resp_data: u64,
    pub dmi_resp_op: u64,
    pub ram: Vec<u64>,
    pub lines: u64,
    pub arm: u64,
    /// The physical doubleword armed to bus-error on either port, or 0 for
    /// none (the FAULT device register).
    pub fault: u64,
    pub console: Vec<u8>,
    pub halted: Option<u64>,
    /// Where the device registers are.
    pub dev_base: u64,
    /// The model's `TIME` register, which `mtime` is driven from; `None`
    /// drives `mtime` with the clock count instead.
    pub time: Option<u64>,
    /// When set, a line is raised at random: one chance in this many
    /// per cycle, while none is raised.
    pub random_irq: Option<u64>,
    /// Interrupts the bench raised by `random_irq`.
    pub raised: u64,
    /// Accesses of `seed` the core has retired (`seed_rd` pulses): the
    /// index of the value the stand-in shows next ([`seed_value`]).
    pub seed_reads: u64,
    stalls: u64,
    rng: Rng,
    i_wait: Option<u64>,
    d_wait: Option<u64>,
    /// Clock edges since reset was released; also `mtime`.
    pub cycles: u64,
    /// Instructions retired, traps not counted.
    pub retired: u64,
    /// Records presented, traps counted.
    pub records: u64,
    /// Check each cycle that no request depends on its own answer.
    pub check_contract: bool,
    /// Data reads that asked for fewer than all eight lanes.
    pub narrow_reads: u64,
    driven_lines: u64,
    i_held: Option<u64>,
    d_held: Option<[u64; 4]>,
}

impl<'d> Bench<'d> {
    /// A core out of reset with `ram_dwords` doublewords of zeroed RAM.
    pub fn new(design: &'d Design, ram_dwords: usize, stalls: u64, seed: u64) -> Bench<'d> {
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
        let p = PORTS.map(net);
        let v = RVFI.map(net);
        let dmi = DMI.map(net);
        let mut bench = Bench {
            sim,
            p,
            v,
            dmi,
            dmi_req_valid: false,
            dmi_op: 0,
            dmi_addr: 0,
            dmi_data: 0,
            dmi_req_ready: false,
            dmi_resp_valid: false,
            dmi_resp_data: 0,
            dmi_resp_op: 0,
            ram: vec![0; ram_dwords],
            lines: 0,
            arm: 0,
            fault: 0,
            console: Vec::new(),
            halted: None,
            dev_base: 0xF000_0000,
            time: None,
            random_irq: None,
            raised: 0,
            seed_reads: 0,
            stalls,
            rng: Rng(seed | 1),
            i_wait: None,
            d_wait: None,
            cycles: 0,
            retired: 0,
            records: 0,
            check_contract: false,
            narrow_reads: 0,
            driven_lines: 0,
            i_held: None,
            d_held: None,
        };
        bench.reset();
        bench
    }

    /// The same, on `tools/rv64imac_model.py`'s platform: the devices at
    /// [`MODEL_DEV`], and `mtime` the `TIME` register, which starts at 0.
    pub fn model(design: &'d Design, ram_dwords: usize, stalls: u64, seed: u64) -> Bench<'d> {
        let mut bench = Bench::new(design, ram_dwords, stalls, seed);
        bench.dev_base = MODEL_DEV;
        bench.time = Some(0);
        bench
    }

    /// The halt register's address on this bench's platform.
    pub fn halt_addr(&self) -> u64 {
        self.dev_base + OFF_HALT
    }

    fn set(&mut self, i: usize, width: u32, value: u64) {
        self.sim.set(self.p[i], Logic::from_u64(value, width));
    }

    fn port(&mut self, i: usize) -> u64 {
        self.sim.get(self.p[i]).to_u64().expect("two-state")
    }

    fn rvfi(&mut self, i: usize) -> u64 {
        self.sim.get(self.v[i]).to_u64().expect("two-state")
    }

    fn reset(&mut self) {
        for (i, width) in [
            (2, 1),
            (9, 1),
            (11, 1),
            (12, 1),
            (13, 1),
            (14, 1),
            (16, 1),
            (18, 1),
            (19, 1),
        ] {
            self.set(i, width, 0);
        }
        self.set(17, 64, 0);
        self.set(20, 32, u64::from(seed_value(0)));
        self.sim.step();
        self.sim.step();
        self.set(16, 1, 1);
    }

    /// Copies a little-endian byte image to address zero.
    pub fn load_bytes(&mut self, bytes: &[u8]) {
        for (i, chunk) in bytes.chunks(8).enumerate() {
            let mut dword = [0u8; 8];
            dword[..chunk.len()].copy_from_slice(chunk);
            self.ram[i] = u64::from_le_bytes(dword);
        }
    }

    /// The 32-bit word at a byte address in RAM.
    pub fn word(&self, addr: u64) -> u32 {
        let dword = self.ram[(addr >> 3) as usize];
        (dword >> (8 * (addr & 4))) as u32
    }

    fn read(&self, addr: u64) -> u64 {
        let index = addr >> 3;
        if index < self.ram.len() as u64 {
            self.ram[index as usize]
        } else if addr == self.dev_base + OFF_IRQ {
            self.lines
        } else if addr == self.dev_base + OFF_TIME {
            self.time.unwrap_or(0)
        } else {
            0
        }
    }

    fn write(&mut self, addr: u64, value: u64, be: u64) {
        let index = addr >> 3;
        let mask = lanes(be);
        let merge = |old: u64| (old & !mask) | (value & mask);
        if index < self.ram.len() as u64 {
            let cell = &mut self.ram[index as usize];
            *cell = merge(*cell);
        } else if let Some(offset) = addr.checked_sub(self.dev_base) {
            match offset {
                OFF_HALT => self.halted = Some(merge(0)),
                OFF_PUTC if be & 1 == 1 => self.console.push((value & 0xFF) as u8),
                OFF_IRQ => self.lines = merge(self.lines) & 15,
                OFF_ARM => self.arm = merge(self.arm) & 15,
                OFF_FAULT => self.fault = merge(self.fault),
                OFF_TIME => {
                    if let Some(time) = self.time {
                        self.time = Some(merge(time));
                    }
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
                rng.below(stalls + 1)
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

    fn requests(&mut self) -> [u64; 8] {
        [
            self.port(1),
            self.port(0),
            self.port(5),
            self.port(4),
            self.port(6),
            self.port(7),
            self.port(8),
            self.port(15),
        ]
    }

    /// Answers both ports, takes one clock edge, and returns the record
    /// the edge retired, if it retired one.
    pub fn step(&mut self) -> Option<Record> {
        if let Some(odds) = self.random_irq
            && self.lines == 0
            && self.rng.below(odds) == 0
        {
            self.lines = 1 << self.rng.below(4);
            self.raised += 1;
        }
        if self.lines != self.driven_lines {
            let lines = self.lines;
            self.set(12, 1, lines & 1);
            self.set(11, 1, lines >> 1 & 1);
            self.set(13, 1, lines >> 2 & 1);
            self.set(14, 1, lines >> 3 & 1);
            self.driven_lines = lines;
        }
        let mtime = self.time.unwrap_or(self.cycles);
        self.set(17, 64, mtime);
        // The stand-in entropy source: the value the next access will be
        // given, which the core registers at this edge.
        self.set(20, 32, u64::from(seed_value(self.seed_reads)));

        let requests = self.requests();
        let [i_req, i_addr, d_req, d_addr, d_we, d_be, d_wdata, asleep] = requests;
        let (i_asked, d_asked) = (i_req != 0, d_req != 0);
        if i_asked {
            assert_eq!(i_addr & 7, 0, "imem_addr is doubleword aligned");
        }

        let i_ok = Bench::handshake(i_asked, &mut self.i_wait, self.stalls, &mut self.rng);
        if let Some(held) = self.i_held {
            assert_eq!(held, i_addr, "imem_addr moved while its request waited");
        }
        self.i_held = (i_asked && !i_ok).then_some(i_addr);
        let i_data = if i_ok {
            self.read(i_addr)
        } else {
            0xDEAD_BEEF_DEAD_BEEF
        };
        self.set(3, 64, i_data);
        self.set(2, 1, u64::from(i_ok));
        // The fetch bus error travels with the transfer: asserted when the
        // response is given and its doubleword is the armed one.
        let fault = self.fault;
        let armed = |addr: u64| fault != 0 && addr & !7 == fault & !7;
        let i_err = i_ok && armed(i_addr);
        self.set(18, 1, u64::from(i_err));

        let d_ok = Bench::handshake(d_asked, &mut self.d_wait, self.stalls, &mut self.rng);
        let d_shape = [d_addr, d_we, d_be, d_wdata];
        if let Some(held) = self.d_held {
            assert_eq!(
                held, d_shape,
                "[dmem_addr, dmem_we, dmem_be, dmem_wdata] moved while the request waited"
            );
        }
        self.d_held = (d_asked && !d_ok).then_some(d_shape);
        let d_data = if d_ok {
            self.read(d_addr)
        } else {
            0xDEAD_BEEF_DEAD_BEEF
        };
        self.set(10, 64, d_data);
        self.set(9, 1, u64::from(d_ok));
        let d_err = d_ok && armed(d_addr);
        self.set(19, 1, u64::from(d_err));

        if self.check_contract {
            assert_eq!(
                self.requests(),
                requests,
                "a request moved when it was answered: [imem_req, imem_addr, dmem_req, \
                 dmem_addr, dmem_we, dmem_be, dmem_wdata, sleep]"
            );
        }

        if d_ok {
            assert_eq!(d_addr & 7, 0, "dmem_addr is doubleword aligned");
            // Reads carry their own lanes too: one byte, an aligned half,
            // word or the whole doubleword.
            let aligned = match d_be.count_ones() {
                1 => true,
                2 => d_be.trailing_zeros() % 2 == 0 && d_be >> d_be.trailing_zeros() == 3,
                4 => d_be == 0x0F || d_be == 0xF0,
                8 => d_be == 0xFF,
                _ => false,
            };
            assert!(aligned, "dmem_be {d_be:#x} is not one aligned access");
            if d_we == 0 && d_be != 0xFF {
                self.narrow_reads += 1;
            }
            // A bus-errored store writes nothing (the platform rejected it).
            if d_we != 0 && !d_err {
                self.write(d_addr, d_wdata, d_be);
            }
        }

        if self.arm != 0 && asleep != 0 {
            self.lines |= self.arm;
            self.arm = 0;
        }

        // Drive the DMI request and sample the DM's response the instant
        // before the edge, as a DTM would (resp_ready is always high: the
        // debugger takes a response as soon as it is offered).
        self.sim.set(
            self.dmi[0],
            Logic::from_u64(u64::from(self.dmi_req_valid), 1),
        );
        self.sim.set(
            self.dmi[2],
            Logic::from_u64(if self.dmi_req_valid { self.dmi_addr } else { 0 }, 7),
        );
        self.sim.set(
            self.dmi[3],
            Logic::from_u64(if self.dmi_req_valid { self.dmi_op } else { 0 }, 2),
        );
        self.sim
            .set(self.dmi[4], Logic::from_u64(self.dmi_data, 32));
        self.sim.set(self.dmi[6], Logic::from_u64(1, 1));
        self.dmi_req_ready = self.sim.get(self.dmi[1]).to_u64().expect("two-state") != 0;
        self.dmi_resp_valid = self.sim.get(self.dmi[5]).to_u64().expect("two-state") != 0;
        self.dmi_resp_data = self.sim.get(self.dmi[7]).to_u64().expect("two-state");
        self.dmi_resp_op = self.sim.get(self.dmi[8]).to_u64().expect("two-state");

        // An access of `seed` retiring in this clock consumes the value.
        let seed_rd = self.port(21) != 0;
        self.sim.step();
        self.cycles += 1;
        if seed_rd {
            self.seed_reads += 1;
        }

        if self.rvfi(0) == 0 {
            return None;
        }
        let mut r = Record {
            insn: self.rvfi(1) as u32,
            trap: self.rvfi(2) != 0,
            intr: self.rvfi(3) != 0,
            mode: self.rvfi(4) as u32,
            rs1: self.rvfi(22) as u32,
            rs1v: self.rvfi(23),
            rs2: self.rvfi(24) as u32,
            rs2v: self.rvfi(25),
            rd: self.rvfi(5) as u32,
            rdv: self.rvfi(6),
            pc: self.rvfi(7),
            npc: self.rvfi(8),
            maddr: self.rvfi(9),
            paddr: self.rvfi(10),
            rmask: self.rvfi(11) as u32,
            rdata: self.rvfi(26),
            wmask: self.rvfi(12) as u32,
            wdata: self.rvfi(13),
            csrs: [0; 8],
        };
        for (i, csr) in r.csrs.iter_mut().enumerate() {
            *csr = self.rvfi(14 + i);
        }
        self.records += 1;
        if !r.trap {
            self.retired += 1;
        }
        Some(r)
    }

    /// Steps the core `n` cycles, ignoring retirements (the debugger idles
    /// while the hart runs or is halted).
    pub fn idle(&mut self, n: u64) {
        for _ in 0..n {
            self.step();
        }
    }

    /// One complete DMI transaction (op 1 read, 2 write), stepping the core
    /// each cycle so it keeps running. Returns `(resp_data, resp_op)`.
    pub fn dmi(&mut self, op: u64, addr: u64, data: u64) -> (u64, u64) {
        self.dmi_req_valid = true;
        self.dmi_op = op;
        self.dmi_addr = addr;
        self.dmi_data = data;
        let mut accepted = false;
        for _ in 0..5000 {
            self.step();
            if self.dmi_req_ready {
                accepted = true;
                break;
            }
        }
        assert!(accepted, "the DM never accepted a DMI request at {addr:#x}");
        self.dmi_req_valid = false;
        for _ in 0..5000 {
            self.step();
            if self.dmi_resp_valid {
                return (self.dmi_resp_data, self.dmi_resp_op);
            }
        }
        panic!("the DM never answered the DMI request at {addr:#x}");
    }

    /// A DMI write that must succeed (resp op 0).
    pub fn dmi_write(&mut self, addr: u64, data: u64) {
        let (_, op) = self.dmi(2, addr, data);
        assert_eq!(op, 0, "a DMI write to {addr:#x} did not succeed");
    }

    /// A DMI read that must succeed; returns the data.
    pub fn dmi_read(&mut self, addr: u64) -> u64 {
        let (d, op) = self.dmi(1, addr, 0);
        assert_eq!(op, 0, "a DMI read of {addr:#x} did not succeed");
        d
    }

    /// Runs until the program has written the halt register and the
    /// store that did it has retired. `Err` after `limit` cycles.
    pub fn run_quiet(&mut self, limit: u64) -> Result<(), String> {
        let mut last_pc = 0;
        for _ in 0..limit {
            if let Some(r) = self.step() {
                last_pc = r.pc;
                if r.wmask != 0 && r.paddr == self.halt_addr() {
                    return Ok(());
                }
            }
        }
        Err(format!(
            "no halt within {limit} cycles, after {} instructions, the last at {last_pc:#x}",
            self.retired
        ))
    }

    /// Runs until the store to the halt register has retired, keeping
    /// every record. `Err` after `limit` cycles, with what was retired.
    pub fn run(&mut self, limit: u64) -> Result<Vec<Record>, Vec<Record>> {
        let mut out = Vec::new();
        for _ in 0..limit {
            if let Some(r) = self.step() {
                let last = r.wmask != 0 && r.paddr == self.halt_addr();
                out.push(r);
                if last {
                    return Ok(out);
                }
            }
        }
        Err(out)
    }
}

fn lanes(mask: u64) -> u64 {
    (0..8)
        .filter(|lane| mask >> lane & 1 == 1)
        .fold(0, |acc, lane| acc | 0xFF << (8 * lane))
}

// ---------------------------------------------------------------------------
// The toolchain
// ---------------------------------------------------------------------------

/// A RISC-V compiler driver that assembles `.S` with the C preprocessor
/// and links, plus the two binutils beside it.
pub struct Tools {
    pub cc: String,
    /// Arguments every compilation gets ahead of its own: the target for
    /// clang, nothing for a GCC built for RISC-V.
    pub base: Vec<String>,
    pub objcopy: String,
    pub nm: String,
    /// What it is, for reports: the driver's first line of `--version`.
    pub version: String,
}

fn runs(program: &str) -> bool {
    Command::new(program)
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

fn first_line(program: &str) -> String {
    Command::new(program)
        .arg("--version")
        .output()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .next()
                .unwrap_or("")
                .to_owned()
        })
        .unwrap_or_default()
}

/// The toolchain, or `None` with the reason printed. Tried in order:
/// `RETICLE_RISCV_GCC`, `riscv64-elf-gcc`, `riscv64-unknown-elf-gcc`,
/// then `clang` with its RISC-V back end and `ld.lld`. Every candidate
/// must link a two-instruction RV64 program before it is used.
pub fn tools() -> Option<Tools> {
    let mut candidates: Vec<Tools> = Vec::new();
    let named = std::env::var("RETICLE_RISCV_GCC")
        .ok()
        .filter(|v| !v.is_empty());
    let gccs: Vec<String> = match named {
        Some(gcc) => vec![gcc],
        None => vec!["riscv64-elf-gcc".into(), "riscv64-unknown-elf-gcc".into()],
    };
    for gcc in gccs {
        if runs(&gcc) {
            let prefix = gcc.strip_suffix("gcc").unwrap_or(&gcc).to_owned();
            candidates.push(Tools {
                version: first_line(&gcc),
                objcopy: format!("{prefix}objcopy"),
                nm: format!("{prefix}nm"),
                base: Vec::new(),
                cc: gcc,
            });
        }
    }
    if runs("clang") && runs("ld.lld") {
        candidates.push(Tools {
            cc: "clang".into(),
            // clang 18 for a bare-metal RISC-V target reports
            // `-nostartfiles` as an unused argument, which a caller's
            // `-Werror` turns into a failed compile; GCC uses the flag.
            base: vec![
                "--target=riscv64-unknown-elf".into(),
                "-fuse-ld=lld".into(),
                "-Wno-unused-command-line-argument".into(),
            ],
            objcopy: "llvm-objcopy".into(),
            nm: "llvm-nm".into(),
            version: format!("{} with {}", first_line("clang"), first_line("ld.lld")),
        });
    }
    let probe_dir = scratch("probe");
    let probe = probe_dir.join("p.S");
    let _ = fs::write(
        &probe,
        ".globl _start\n_start:\n  sfence.vma\n  ld a0, 0(a0)\n",
    );
    let mut found = None;
    for tools in candidates {
        if !runs(&tools.objcopy) || !runs(&tools.nm) {
            continue;
        }
        let ok = Command::new(&tools.cc)
            .args(&tools.base)
            .args([
                "-march=rv64imac_zicsr_zifencei",
                "-mabi=lp64",
                "-nostdlib",
                "-nostartfiles",
                "-static",
            ])
            .arg("-o")
            .arg(probe_dir.join("p.elf"))
            .arg(&probe)
            .output()
            .is_ok_and(|o| o.status.success());
        if ok {
            found = Some(tools);
            break;
        }
    }
    let _ = fs::remove_dir_all(&probe_dir);
    if found.is_none() {
        println!(
            "skipping: no RISC-V toolchain that links RV64 (set RETICLE_RISCV_GCC, or install \
             riscv64-elf-gcc, or clang with ld.lld)"
        );
    }
    found
}

/// Runs a command to completion; its output on success, everything it
/// said on failure.
pub fn run(command: &mut Command) -> Result<String, String> {
    let out = command.output().map_err(|e| format!("{command:?}: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(format!(
            "{command:?}:\n{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ))
    }
}

/// A linked program as the bytes from address zero, with its symbols.
pub struct Image {
    pub bytes: Vec<u8>,
    pub symbols: Vec<(String, u64)>,
}

impl Image {
    pub fn of(tools: &Tools, elf: &Path) -> Result<Image, String> {
        let bin = elf.with_extension("bin");
        run(Command::new(&tools.objcopy)
            .args(["-O", "binary"])
            .arg(elf)
            .arg(&bin))?;
        let bytes = fs::read(&bin).map_err(|e| format!("{}: {e}", bin.display()))?;
        let listing = run(Command::new(&tools.nm).arg(elf))?;
        let symbols = listing
            .lines()
            .filter_map(|line| {
                let mut fields = line.split_whitespace();
                let value = u64::from_str_radix(fields.next()?, 16).ok()?;
                let _kind = fields.next()?;
                Some((fields.next()?.to_owned(), value))
            })
            .collect();
        Ok(Image { bytes, symbols })
    }

    pub fn symbol(&self, name: &str) -> Result<u64, String> {
        self.symbols
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| *v)
            .ok_or_else(|| format!("no symbol {name}"))
    }
}

/// Assembles and links one source for `march` (`rv64i`, `rv64imac`, ...;
/// Zicsr and Zifencei are added).
pub fn build(
    tools: &Tools,
    march: &str,
    source: &Path,
    defines: &[String],
    includes: &[PathBuf],
    script: &Path,
    elf: &Path,
) -> Result<Image, String> {
    let mut cc = Command::new(&tools.cc);
    cc.args(&tools.base)
        .arg(format!("-march={march}_zicsr_zifencei"))
        .args([
            "-mabi=lp64",
            "-static",
            "-mcmodel=medany",
            "-nostdlib",
            "-nostartfiles",
            "-w",
            "-DXLEN=64",
        ])
        .args(defines.iter().map(|d| format!("-D{d}")));
    for dir in includes {
        cc.arg("-I").arg(dir);
    }
    cc.arg("-T").arg(script).arg("-o").arg(elf).arg(source);
    run(&mut cc)?;
    Image::of(tools, elf)
}

/// A scratch directory of this call's own: tests in one process run on
/// several threads, and one must not remove what another is using.
pub fn scratch(name: &str) -> PathBuf {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "reticle-rv64imac-{name}-{}-{n}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).expect("a scratch directory");
    dir
}

pub fn read_file(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

// ---------------------------------------------------------------------------
// The model's programs and traces
// ---------------------------------------------------------------------------

/// Which optional parts a core is built with: the letters
/// `tools/rv64imac_model.py` calls a configuration, plus what the model
/// cannot see.
#[derive(Clone, Debug)]
pub struct Build {
    /// `m`, `z`, `a`, `c`, as the model reads them.
    pub letters: String,
    pub branch_pred: u32,
    pub mul_fast: bool,
    pub tlb_bits: u32,
    /// Builds Svadu (hardware A/D update); the model's `svadu` A/D policy.
    pub svadu: bool,
    /// The optional write-through instruction and data caches. Off by
    /// default; the model cannot see them (they are transparent to RVFI),
    /// so a cached build must trace the same records as an uncached one.
    pub icache: bool,
    pub dcache: bool,
    /// The number of PMP regions (the RTL core's PMP_REGIONS). 0 is none,
    /// bit-identical to before; the model's `pmp` kind builds 16.
    pub pmp: u32,
    /// Builds Sstc (the RTL core's EXT_SSTC); the model's `sstc` kind.
    pub sstc: bool,
    /// The number of hardware triggers (the RTL core's TRIGGERS). 0 is none;
    /// the model's `trig` kind builds 2.
    pub triggers: u32,
    /// Builds Zkr (the RTL core's EXT_ZKR): `seed` and `mseccfg`; the
    /// model's `zkr` kind.
    pub zkr: bool,
}

impl Build {
    pub fn new(letters: &str) -> Build {
        Build {
            letters: letters.to_owned(),
            branch_pred: 2,
            mul_fast: true,
            tlb_bits: 2,
            svadu: false,
            icache: false,
            dcache: false,
            pmp: 0,
            sstc: false,
            triggers: 0,
            zkr: false,
        }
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
            ("BRANCH_PRED", self.branch_pred.to_string()),
            ("TLB_BITS", self.tlb_bits.to_string()),
            ("SVADU", flag(self.svadu)),
            ("ICACHE", flag(self.icache)),
            ("DCACHE", flag(self.dcache)),
            ("PMP_REGIONS", self.pmp.to_string()),
            ("EXT_SSTC", flag(self.sstc)),
            ("TRIGGERS", self.triggers.to_string()),
            ("EXT_ZKR", flag(self.zkr)),
        ]
    }

    pub fn design(&self, sources: &[(String, String)]) -> Design {
        design(sources, &self.params())
    }
}

/// A program file as `tools/rv64imac_model.py` writes it: `//` header
/// lines with `key=value` items, then a 32-bit hexadecimal word a line,
/// with `@index` moving to another word index.
pub struct Program {
    pub words: Vec<(usize, u32)>,
    pub config: String,
    pub kind: String,
    /// The A/D policy the model ran it under: `hw` or `svade`.
    pub ad: String,
    /// RAM in bytes, from the header (1 MiB when it says nothing).
    pub ram: usize,
    /// PMP regions the model ran it with (header `pmp`, 0 when absent).
    pub pmp: u32,
    /// Whether the model ran it with Sstc (header `sstc=1`).
    pub sstc: bool,
    /// Triggers the model ran it with (header `triggers`, 0 when absent).
    pub triggers: u32,
    /// Whether the model ran it with Zkr (header `zkr=1`).
    pub zkr: bool,
}

pub fn parse_program(text: &str) -> Program {
    let mut program = Program {
        words: Vec::new(),
        config: "mac".to_owned(),
        kind: String::new(),
        ad: "hw".to_owned(),
        ram: 1 << 20,
        pmp: 0,
        sstc: false,
        triggers: 0,
        zkr: false,
    };
    let mut index = 0;
    for line in text.lines() {
        if let Some(comment) = line.strip_prefix("//") {
            for item in comment.split_whitespace() {
                match item.split_once('=') {
                    Some(("config", v)) => v.replace('-', "").clone_into(&mut program.config),
                    Some(("kind", v)) => v.clone_into(&mut program.kind),
                    Some(("ad", v)) => v.clone_into(&mut program.ad),
                    Some(("ram", v)) => {
                        let bytes = usize::from_str_radix(v, 16).expect("a RAM size");
                        if bytes != 0 {
                            program.ram = bytes;
                        }
                    }
                    Some(("pmp", v)) => program.pmp = v.parse().expect("a PMP region count"),
                    Some(("sstc", v)) => program.sstc = v == "1",
                    Some(("zkr", v)) => program.zkr = v == "1",
                    Some(("triggers", v)) => {
                        program.triggers = v.parse().expect("a trigger count");
                    }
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
    /// A bench on the model's platform with this program in its RAM.
    pub fn bench<'d>(&self, design: &'d Design, stalls: u64, seed: u64) -> Bench<'d> {
        let mut bench = Bench::model(design, self.ram / 8, stalls, seed);
        for (index, word) in &self.words {
            let cell = &mut bench.ram[index / 2];
            let shift = 32 * (index % 2);
            *cell = (*cell & !(0xFFFF_FFFF << shift)) | u64::from(*word) << shift;
        }
        bench
    }
}

/// `mstatus` out of reset: MPP = M, UXL = SXL = 2.
pub const MSTATUS_RESET: u64 = 0xA_0000_1800;

/// Writes records in the text form of the model's `TraceWriter`, which
/// the model's docstring defines.
pub struct TraceText {
    m: [u64; 4],
    s: [u64; 3],
    v: u64,
    /// Leave the CSR groups out altogether.
    pub no_csrs: bool,
}

impl Default for TraceText {
    fn default() -> TraceText {
        TraceText {
            m: [MSTATUS_RESET, 0, 0, 0],
            s: [0; 3],
            v: 0,
            no_csrs: false,
        }
    }
}

impl TraceText {
    pub fn line(&mut self, r: &Record) -> String {
        use std::fmt::Write as _;
        let mut flags = String::new();
        if r.trap {
            flags.push('T');
        }
        if r.intr {
            flags.push('I');
        }
        match r.mode {
            0 => flags.push('U'),
            1 => flags.push('S'),
            _ => {}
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
        let mut place = format!("{:x}", r.maddr);
        if r.paddr != r.maddr {
            write!(place, "@{:x}", r.paddr).expect("a string");
        }
        if r.rmask != 0 {
            let data = r.rdata & lanes(u64::from(r.rmask));
            write!(out, " r{place}/{:x}={data:x}", r.rmask).expect("a string");
        }
        if r.wmask != 0 {
            let data = r.wdata & lanes(u64::from(r.wmask));
            write!(out, " w{place}/{:x}={data:x}", r.wmask).expect("a string");
        }
        if !self.no_csrs {
            let c = &r.csrs;
            let m = [c[0], c[1], c[2], c[3]];
            if m != self.m {
                write!(out, " c{:x},{:x},{:x},{:x}", m[0], m[1], m[2], m[3]).expect("a string");
                self.m = m;
            }
            let s = [c[4], c[5], c[6]];
            if s != self.s {
                write!(out, " s{:x},{:x},{:x}", s[0], s[1], s[2]).expect("a string");
                self.s = s;
            }
            if c[7] != self.v {
                write!(out, " v{:x}", c[7]).expect("a string");
                self.v = c[7];
            }
        }
        out
    }
}

/// The Python interpreter, or `None` with the reason printed.
pub fn python() -> Option<&'static str> {
    if !root().join("tools/rv64imac_model.py").exists() {
        println!("skipping: tools/rv64imac_model.py is not in this copy of the crate");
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

/// The committed corpus, or the directory `RV64IMAC_CORPUS` names: one
/// that a copy of the model with a fault planted in it wrote
/// (`rv64imac_model.py corpus DIR`), to show that the comparison with the
/// core catches the fault, or an older corpus, to show what it did not.
pub fn corpus_dir() -> PathBuf {
    match std::env::var_os("RV64IMAC_CORPUS").filter(|v| !v.is_empty()) {
        Some(dir) => {
            println!("the corpus from RV64IMAC_CORPUS: {}", dir.to_string_lossy());
            PathBuf::from(dir)
        }
        None => root().join("testdata/ip/rv64imac_model"),
    }
}

/// The first place two traces part, as text a person can act on.
pub fn first_difference(expected: &[&str], got: &[String]) -> Option<String> {
    use std::fmt::Write as _;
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
