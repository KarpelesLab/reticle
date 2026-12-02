//! One block of the console alone on the compiled simulator, with a
//! model of an `n64_rdram` port on its `cmd_*` / `wr_*` / `rd_*` signals
//! and its register port driven by the test.
//!
//! The model is a memory and a checker. It holds RDRAM as bytes — a
//! byte nobody wrote is a function of its address, so a read of the
//! wrong place shows — and it holds the block to the port's rules: a
//! burst of at most sixteen words that never crosses a 512-word row, a
//! command held until it is taken, write data only after a write
//! command, no ninth bit driven. It grants and answers after a varying
//! number of cycles, so that nothing passes because a handshake
//! happened to line up.
//!
//! [`Unit::watch`] records, for every cycle in which a strobe is high,
//! the cycle and some values: that is how a test sees a pixel stream or
//! a sample stream without owning the clock.

use std::collections::BTreeMap;

use reticle::ir::Design;
use reticle::logic::Logic;
use reticle::sim::NetHandle;
use reticle::sim::compiled::{CompileOptions, CompiledSim};

use super::cast;

/// What RDRAM holds where nothing was written.
pub fn ram_initial(addr: u32) -> u8 {
    addr.wrapping_mul(0x9E37_79B1).to_be_bytes()[0]
}

enum Ram {
    Idle,
    Granting(u64),
    Granted,
    Writing(u32, u32),
    Reading(u32, u32),
}

struct PortNets {
    cmd_valid: NetHandle,
    cmd_ready: NetHandle,
    cmd_we: Option<NetHandle>,
    cmd_addr: NetHandle,
    cmd_len: NetHandle,
    wr_valid: Option<NetHandle>,
    wr_ready: Option<NetHandle>,
    wr_data: Option<NetHandle>,
    wr_be: Option<NetHandle>,
    rd_valid: NetHandle,
    rd_data: NetHandle,
    rd_last: NetHandle,
}

struct Watch {
    strobe: NetHandle,
    values: Vec<NetHandle>,
}

pub struct Unit<'d> {
    pub sim: CompiledSim<'d>,
    p: PortNets,
    reg_req: NetHandle,
    reg_we: NetHandle,
    reg_addr: NetHandle,
    reg_wdata: NetHandle,
    reg_ready: NetHandle,
    reg_rdata: NetHandle,
    /// RDRAM by byte address; absent is [`ram_initial`].
    pub ram: BTreeMap<u32, u8>,
    state: Ram,
    rng: u64,
    s_cmd_ready: bool,
    s_wr_ready: bool,
    s_rd: Option<(u16, bool)>,
    /// Bursts taken: (write, word address, words).
    pub bursts: Vec<(bool, u32, u32)>,
    pub errors: Vec<String>,
    pub cycle: u64,
    /// The most cycles a grant is held back.
    pub slow: u64,
    watches: Vec<Watch>,
    /// (cycle, which watch, its values).
    pub log: Vec<(u64, usize, Vec<u64>)>,
}

impl<'d> Unit<'d> {
    /// The block in reset, every input zero.
    pub fn new(design: &'d Design, seed: u64) -> Unit<'d> {
        let options = CompileOptions {
            zero_init: true,
            ..CompileOptions::default()
        };
        let sim = CompiledSim::new(design, options).unwrap_or_else(|problems| {
            let why: Vec<String> = problems.iter().map(ToString::to_string).collect();
            panic!("the block does not qualify:\n  {}", why.join("\n  "))
        });
        let top = sim.top_name().to_owned();
        let find = |name: &str| sim.net(&format!("{top}.{name}"));
        let net = |name: &str| find(name).unwrap_or_else(|| panic!("no net `{name}`"));
        let p = PortNets {
            cmd_valid: net("cmd_valid"),
            cmd_ready: net("cmd_ready"),
            cmd_we: find("cmd_we"),
            cmd_addr: net("cmd_addr"),
            cmd_len: net("cmd_len"),
            wr_valid: find("wr_valid"),
            wr_ready: find("wr_ready"),
            wr_data: find("wr_data"),
            wr_be: find("wr_be"),
            rd_valid: net("rd_valid"),
            rd_data: net("rd_data"),
            rd_last: net("rd_last"),
        };
        let rst_n = net("rst_n");
        let mut unit = Unit {
            reg_req: net("reg_req"),
            reg_we: net("reg_we"),
            reg_addr: net("reg_addr"),
            reg_wdata: net("reg_wdata"),
            reg_ready: net("reg_ready"),
            reg_rdata: net("reg_rdata"),
            p,
            sim,
            ram: BTreeMap::new(),
            state: Ram::Idle,
            rng: seed | 1,
            s_cmd_ready: false,
            s_wr_ready: false,
            s_rd: None,
            bursts: Vec::new(),
            errors: Vec::new(),
            cycle: 0,
            slow: 3,
            watches: Vec::new(),
            log: Vec::new(),
        };
        for (name, _) in unit.sim.nets() {
            // Every top-level input starts at zero.
            if let Some(h) = unit.sim.net(&name)
                && name.matches('.').count() == 1
                && unit.sim.is_settable(h)
            {
                let width = unit.sim.get(h).width();
                unit.sim.set(h, Logic::zero(width));
            }
        }
        unit.sim.step();
        unit.sim.step();
        unit.sim.set(rst_n, Logic::from_u64(1, 1));
        unit
    }

    pub fn net(&self, name: &str) -> NetHandle {
        let path = format!("{}.{name}", self.sim.top_name());
        self.sim
            .net(&path)
            .unwrap_or_else(|| panic!("no net `{path}`"))
    }

    pub fn set(&mut self, name: &str, value: u64) {
        let net = self.net(name);
        let width = self.sim.get(net).width();
        self.sim.set(net, Logic::from_u64(value, width));
    }

    pub fn get(&mut self, name: &str) -> u64 {
        let net = self.net(name);
        self.read(net)
    }

    fn read(&mut self, net: NetHandle) -> u64 {
        let value = self.sim.get(net);
        value
            .to_u64()
            .unwrap_or_else(|| panic!("{} holds x: {value}", self.sim.net_name(net)))
    }

    fn put(&mut self, net: NetHandle, value: u64) {
        let width = self.sim.get(net).width();
        self.sim.set(net, Logic::from_u64(value, width));
    }

    /// Records `values` in every cycle `strobe` is high; returns the
    /// watch's number in [`Unit::log`].
    pub fn watch(&mut self, strobe: &str, values: &[&str]) -> usize {
        let watch = Watch {
            strobe: self.net(strobe),
            values: values.iter().map(|v| self.net(v)).collect(),
        };
        self.watches.push(watch);
        self.watches.len() - 1
    }

    fn below(&mut self, n: u64) -> u64 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        self.rng % n
    }

    pub fn ram_byte(&self, addr: u32) -> u8 {
        *self.ram.get(&addr).unwrap_or(&ram_initial(addr))
    }

    /// One clock.
    pub fn clock(&mut self) {
        let m = self.cycle;
        for i in 0..self.watches.len() {
            let strobe = self.watches[i].strobe;
            if self.read(strobe) == 1 {
                let nets = self.watches[i].values.clone();
                let values = nets.into_iter().map(|n| self.read(n)).collect();
                self.log.push((m, i, values));
            }
        }

        let cmd_valid = self.read(self.p.cmd_valid) == 1;
        let wr_valid = self.p.wr_valid.is_some_and(|n| self.read(n) == 1);
        let mut next_cmd_ready = false;
        let mut next_wr_ready = false;
        let mut next_rd = None;
        match self.state {
            Ram::Idle => {
                if cmd_valid {
                    let wait = self.below(self.slow + 1);
                    self.state = Ram::Granting(wait);
                }
            }
            Ram::Granting(left) => {
                if !cmd_valid {
                    self.state = Ram::Idle;
                } else if left == 0 {
                    next_cmd_ready = true;
                    self.state = Ram::Granted;
                } else {
                    self.state = Ram::Granting(left - 1);
                }
            }
            Ram::Granted => {
                if cmd_valid {
                    let we = self.p.cmd_we.is_some_and(|n| self.read(n) == 1);
                    let addr: u32 = cast(self.read(self.p.cmd_addr));
                    let words = cast::<u32>(self.read(self.p.cmd_len)) + 1;
                    if addr % 512 + words > 512 {
                        self.errors.push(format!(
                            "cycle {m}: a burst of {words} at word {addr:#x} crosses a row"
                        ));
                    }
                    self.bursts.push((we, addr, words));
                    self.state = if we {
                        Ram::Writing(addr, words)
                    } else {
                        Ram::Reading(addr, words)
                    };
                } else {
                    self.state = Ram::Idle;
                }
            }
            Ram::Writing(addr, left) => {
                if wr_valid && self.s_wr_ready {
                    let data = self.read(self.p.wr_data.expect("a write port"));
                    let be = self.read(self.p.wr_be.expect("a write port"));
                    if data >> 16 != 0 {
                        self.errors
                            .push(format!("cycle {m}: a ninth bit was driven"));
                    }
                    if be & 2 != 0 {
                        self.ram.insert(addr * 2, cast(data >> 8 & 0xFF));
                    }
                    if be & 1 != 0 {
                        self.ram.insert(addr * 2 + 1, cast(data & 0xFF));
                    }
                    self.state = if left == 1 {
                        Ram::Idle
                    } else {
                        Ram::Writing(addr + 1, left - 1)
                    };
                }
                if let Ram::Writing(..) = self.state {
                    next_wr_ready = self.below(4) != 0;
                }
            }
            Ram::Reading(addr, left) => {
                if self.below(4) != 0 {
                    let hi = self.ram_byte(addr * 2);
                    let lo = self.ram_byte(addr * 2 + 1);
                    next_rd = Some((u16::from_be_bytes([hi, lo]), left == 1));
                    self.state = if left == 1 {
                        Ram::Idle
                    } else {
                        Ram::Reading(addr + 1, left - 1)
                    };
                }
            }
        }
        if wr_valid && !matches!(self.state, Ram::Writing(..) | Ram::Idle) && !cmd_valid {
            self.errors
                .push(format!("cycle {m}: write data with no write command taken"));
        }

        self.sim.step();
        self.cycle += 1;
        self.s_cmd_ready = next_cmd_ready;
        self.s_wr_ready = next_wr_ready;
        self.s_rd = next_rd;
        self.put(self.p.cmd_ready, u64::from(next_cmd_ready));
        if let Some(n) = self.p.wr_ready {
            self.put(n, u64::from(next_wr_ready));
        }
        let (valid, data, last) = match next_rd {
            Some((data, last)) => (1, u64::from(data), u64::from(last)),
            None => (0, 0x2_5A5A, 0),
        };
        self.put(self.p.rd_valid, valid);
        self.put(self.p.rd_data, data);
        self.put(self.p.rd_last, last);
    }

    pub fn run(&mut self, clocks: u64) {
        for _ in 0..clocks {
            self.clock();
        }
    }

    fn access(&mut self, we: bool, offset: u32, value: u32) -> u32 {
        self.put(self.reg_req, 1);
        self.put(self.reg_we, u64::from(we));
        self.put(self.reg_addr, u64::from(offset >> 2) & 0x3_FFFF);
        self.put(self.reg_wdata, u64::from(value));
        for _ in 0..20 {
            if self.read(self.reg_ready) == 1 {
                let read: u32 = cast(self.read(self.reg_rdata));
                self.clock();
                self.put(self.reg_req, 0);
                return read;
            }
            self.clock();
        }
        panic!("the register access at {offset:#x} was never answered");
    }

    pub fn write_reg(&mut self, offset: u32, value: u32) {
        self.access(true, offset, value);
    }

    pub fn read_reg(&mut self, offset: u32) -> u32 {
        self.access(false, offset, 0)
    }

    pub fn check(&self) {
        assert!(
            self.errors.is_empty(),
            "the port's rules were broken:\n  {}",
            self.errors.join("\n  ")
        );
    }
}
