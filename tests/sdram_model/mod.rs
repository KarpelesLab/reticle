//! A model of the Winbond W9825G6KH SDRAM that checks every command it
//! is sent, shared by the tests that put a design on `sdram_burst`.
//!
//! It was written for `tests/ip_sdram_burst.rs`, whose header is the
//! account of it: the rules it holds a controller to, each with the
//! datasheet section it comes from, and the `the_model_*` tests there
//! that hold the model itself to hand-made sequences. It lives here so
//! that a console built on the controller can run against the same part.

// Each test binary uses a different part of it.
#![allow(dead_code)]
#![allow(unreachable_pub)]

use std::collections::{BTreeMap, HashMap};

/// A value narrowed to the type it is known to fit.
fn cast<T: TryFrom<u64>>(v: u64) -> T
where
    T::Error: std::fmt::Debug,
{
    T::try_from(v).expect("the value fits")
}

/// An index narrowed to thirty-two bits.
fn n32(v: usize) -> u32 {
    u32::try_from(v).expect("the index fits")
}

/// What the part holds before anything is written: a hash of the
/// address, so a read of a word nobody wrote is checked too.
pub fn initial(addr: u32) -> u16 {
    let mut x = u64::from(addr).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    x ^= x >> 29;
    (x & 0xFFFF) as u16
}

// ---------------------------------------------------------------------------
// The SDRAM model
// ---------------------------------------------------------------------------

/// The datasheet's numbers (§9.5, the -6 column), in picoseconds or
/// cycles as §9.5 gives them.
#[derive(Clone, Copy)]
pub struct Timing {
    pub tck_ps: u64,
    pub cas: u64,
    pub init_ps: u64,
    pub rcd_ps: u64,
    pub rp_ps: u64,
    pub ras_ps: u64,
    pub ras_max_ps: u64,
    pub rc_ps: u64,
    pub refi_ps: u64,
    pub rrd: u64,
    pub wr: u64,
    pub rsc: u64,
}

impl Timing {
    pub fn w9825g6kh6(mhz: u64, cas: u64) -> Timing {
        Timing {
            tck_ps: 1_000_000 / mhz,
            cas,
            init_ps: 200_000_000,
            rcd_ps: 15_000,
            rp_ps: 15_000,
            ras_ps: 42_000,
            ras_max_ps: 100_000_000,
            rc_ps: 60_000,
            // 64 ms over 8192 rows.
            refi_ps: 7_812_500,
            rrd: 2,
            wr: 2,
            rsc: 2,
        }
    }
}

/// One cycle of the pins.
#[derive(Clone, Copy, Debug, Default)]
pub struct Pins {
    pub cke: bool,
    pub cs_n: bool,
    pub ras_n: bool,
    pub cas_n: bool,
    pub we_n: bool,
    pub ba: usize,
    pub a: u16,
    pub dqm: u8,
    pub dq: u16,
    pub oe: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cmd {
    Inhibit,
    Nop,
    Active,
    Read,
    Write,
    Precharge,
    Refresh,
    Mode,
    Stop,
}

impl Pins {
    pub fn cmd(&self) -> Cmd {
        if self.cs_n {
            return Cmd::Inhibit;
        }
        match (self.ras_n, self.cas_n, self.we_n) {
            (true, true, true) => Cmd::Nop,
            (false, true, true) => Cmd::Active,
            (true, false, true) => Cmd::Read,
            (true, false, false) => Cmd::Write,
            (false, true, false) => Cmd::Precharge,
            (false, false, true) => Cmd::Refresh,
            (false, false, false) => Cmd::Mode,
            (true, true, false) => Cmd::Stop,
        }
    }
}

#[derive(Clone, Copy, Default)]
pub struct Bank {
    pub row: Option<u16>,
    pub act_at: Option<u64>,
    pub pre_at: Option<u64>,
    pub wr_at: Option<u64>,
}

#[derive(Clone, Copy)]
pub struct Burst {
    pub read: bool,
    pub bank: usize,
    pub row: u16,
    pub col: u16,
    pub start: u64,
}

/// A word on the bus from the part: which cycle, the value, and which
/// bytes DQM turned off.
#[derive(Clone, Copy)]
pub struct Out {
    pub value: u16,
    pub masked: u8,
}

pub struct Sdram {
    pub t: Timing,
    pub banks: [Bank; 4],
    pub last_act: Option<u64>,
    pub last_ref: Option<u64>,
    pub last_mrs: Option<u64>,
    pub first_cke: Option<u64>,
    pub started: bool,
    pub refs: u32,
    pub mode: Option<u16>,
    pub burst: Option<Burst>,
    pub outs: BTreeMap<u64, Out>,
    pub dqm: BTreeMap<u64, u8>,
    pub mem: HashMap<u32, u16>,
    pub errors: Vec<String>,
    /// Data cycles on the bus, read and written, and commands by kind.
    pub words: u64,
    pub count: BTreeMap<&'static str, u64>,
    pub ref_times: Vec<u64>,
}

impl Sdram {
    pub fn new(t: Timing) -> Sdram {
        Sdram {
            t,
            banks: [Bank::default(); 4],
            last_act: None,
            last_ref: None,
            last_mrs: None,
            first_cke: None,
            started: false,
            refs: 0,
            mode: None,
            burst: None,
            outs: BTreeMap::new(),
            dqm: BTreeMap::new(),
            mem: HashMap::new(),
            errors: Vec::new(),
            words: 0,
            count: BTreeMap::new(),
            ref_times: Vec::new(),
        }
    }

    pub fn err(&mut self, n: u64, what: String) {
        if self.errors.len() < 50 {
            self.errors.push(format!("cycle {n}: {what}"));
        }
    }

    /// `n - then` cycles are at least `ps` picoseconds.
    pub fn elapsed(&self, n: u64, then: Option<u64>, ps: u64) -> bool {
        then.is_none_or(|t| (n - t) * self.t.tck_ps >= ps)
    }

    pub fn word(&self, bank: usize, row: u16, col: u16) -> u32 {
        (u32::from(row) << 11) | (n32(bank) << 9) | u32::from(col)
    }

    pub fn read_mem(&self, addr: u32) -> u16 {
        *self.mem.get(&addr).unwrap_or(&initial(addr))
    }

    /// What the part drives in cycle `k`, if anything.
    pub fn output(&self, k: u64) -> Option<Out> {
        self.outs.get(&k).copied()
    }

    pub fn step(&mut self, n: u64, p: Pins) {
        let cmd = p.cmd();
        self.dqm.insert(n, p.dqm);
        // Keep the histories short.
        if n > 64 {
            let old = n - 64;
            self.dqm.retain(|&k, _| k >= old);
            self.outs.retain(|&k, _| k >= old);
        }

        // The power-up pause (§7.1).
        if p.cke && self.first_cke.is_none() {
            self.first_cke = Some(n);
        }
        if !p.cke && self.first_cke.is_some() {
            self.err(
                n,
                "CKE fell: the controller never suspends the clock (§7.20)".into(),
            );
        }
        if !p.cke && !matches!(cmd, Cmd::Inhibit | Cmd::Nop) {
            self.err(n, format!("{cmd:?} with CKE low (§8)"));
        }
        if !self.started {
            if matches!(cmd, Cmd::Inhibit | Cmd::Nop) {
                if self.first_cke.is_some() && p.dqm != 3 {
                    self.err(n, "DQM low during the power-up pause (§7.1)".into());
                }
                return;
            }
            self.started = true;
            let from = self.first_cke.unwrap_or(n);
            if (n - from) * self.t.tck_ps < self.t.init_ps {
                self.err(
                    n,
                    format!(
                        "first command {} ns after CKE rose, before the {} µs pause (§7.1)",
                        (n - from) * self.t.tck_ps / 1000,
                        self.t.init_ps / 1_000_000
                    ),
                );
            }
            if !(cmd == Cmd::Precharge && p.a & 0x400 != 0) {
                self.err(
                    n,
                    format!("first command {cmd:?}, not PRECHARGE ALL (§7.1)"),
                );
            }
        }
        if let Some(m) = self.last_mrs
            && !matches!(cmd, Cmd::Inhibit | Cmd::Nop)
            && n - m < self.t.rsc
        {
            self.err(
                n,
                format!("{cmd:?} {} cycle(s) after MODE REGISTER SET: tRSC", n - m),
            );
        }
        *self.count.entry(cmd_name(cmd)).or_insert(0) += 1;

        // The burst in progress: this cycle is its data cycle unless the
        // command ends it here.
        let ends = match cmd {
            Cmd::Read | Cmd::Write | Cmd::Stop => true,
            Cmd::Precharge => self
                .burst
                .is_some_and(|b| p.a & 0x400 != 0 || b.bank == p.ba),
            _ => false,
        };
        if let Some(b) = self.burst {
            if ends {
                self.burst = None;
            } else {
                let i = n - b.start;
                self.slot(n, b, i, p);
            }
        }

        match cmd {
            Cmd::Inhibit | Cmd::Nop | Cmd::Stop => {}
            Cmd::Active => self.active(n, p),
            Cmd::Read | Cmd::Write => {
                let bank = p.ba;
                let b = self.banks[bank];
                match b.row {
                    None => self.err(n, format!("{cmd:?} to bank {bank}, which is idle (§7.4)")),
                    Some(row) => {
                        if !self.elapsed(n, b.act_at, self.t.rcd_ps) {
                            self.err(n, format!("{cmd:?} to bank {bank} before tRCD"));
                        }
                        if p.a & 0x400 != 0 {
                            self.err(n, "auto-precharge in full-page mode (§7.14)".into());
                        }
                        let burst = Burst {
                            read: cmd == Cmd::Read,
                            bank,
                            row,
                            col: p.a & 0x1FF,
                            start: n,
                        };
                        self.burst = Some(burst);
                        self.slot(n, burst, 0, p);
                    }
                }
            }
            Cmd::Precharge => {
                let all = p.a & 0x400 != 0;
                for bank in 0..4 {
                    if all || bank == p.ba {
                        self.precharge(n, bank);
                    }
                }
            }
            Cmd::Refresh => {
                for bank in 0..4 {
                    let b = self.banks[bank];
                    if b.row.is_some() {
                        self.err(n, format!("AUTO REFRESH with bank {bank} open (§7.16)"));
                    }
                    if !self.elapsed(n, b.pre_at, self.t.rp_ps) {
                        self.err(n, format!("AUTO REFRESH before tRP of bank {bank}"));
                    }
                    if !self.elapsed(n, b.act_at, self.t.rc_ps) {
                        self.err(n, format!("AUTO REFRESH before tRC of bank {bank}"));
                    }
                }
                if !self.elapsed(n, self.last_ref, self.t.rc_ps) {
                    self.err(n, "AUTO REFRESH before tRC of the last one".into());
                }
                self.last_ref = Some(n);
                self.refs += 1;
                self.ref_times.push(n);
            }
            Cmd::Mode => {
                for bank in 0..4 {
                    let b = self.banks[bank];
                    if b.row.is_some() {
                        self.err(n, format!("MODE REGISTER SET with bank {bank} open (§7.2)"));
                    }
                    if !self.elapsed(n, b.pre_at, self.t.rp_ps) {
                        self.err(n, "MODE REGISTER SET before tRP".into());
                    }
                }
                if !self.elapsed(n, self.last_ref, self.t.rc_ps) {
                    self.err(n, "MODE REGISTER SET before tRC of a refresh".into());
                }
                let want = 0b111 | (cast::<u16>(self.t.cas) << 4);
                if p.a != want || p.ba != 0 {
                    self.err(
                        n,
                        format!("mode {:#06x} on bank {}, wanted {want:#06x}", p.a, p.ba),
                    );
                }
                self.mode = Some(p.a);
                self.last_mrs = Some(n);
            }
        }

        // Rows open too long (tRAS max), and refresh too rare.
        for bank in 0..4 {
            let b = self.banks[bank];
            if b.row.is_some() && !self.elapsed(n, b.act_at, self.t.ras_max_ps + 1) {
                // still inside the limit
            } else if b.row.is_some() {
                self.err(n, format!("bank {bank} open longer than tRAS(max)"));
                self.banks[bank].act_at = Some(n);
            }
        }
        if self.mode.is_some()
            && let Some(r) = self.last_ref
            && (n - r) * self.t.tck_ps > self.t.refi_ps
        {
            self.err(
                n,
                format!("no AUTO REFRESH for {} ns", (n - r) * self.t.tck_ps / 1000),
            );
            self.last_ref = Some(n);
        }

        // The bus: the FPGA drives this cycle from half a cycle before
        // its edge to half a cycle after its end; the part drives a word
        // from its cycle's edge to tHZ after the next.
        if p.oe {
            for k in n.saturating_sub(2)..=n {
                if let Some(o) = self.output(k)
                    && o.masked != 3
                {
                    // Part: half cycles [2k, 2k+3]; FPGA: [2n-1, 2n+2].
                    if 2 * n - 1 <= 2 * k + 3 {
                        self.err(n, format!("bus contention with the read word of cycle {k}"));
                    }
                }
            }
        }
    }

    pub fn active(&mut self, n: u64, p: Pins) {
        let bank = p.ba;
        if self.mode.is_none() || self.refs < 8 {
            self.err(
                n,
                "ACTIVE before the mode is set and eight refreshes done (§7.1)".into(),
            );
        }
        let b = self.banks[bank];
        if b.row.is_some() {
            self.err(n, format!("ACTIVE to bank {bank}, which is open (§7.3)"));
        }
        if !self.elapsed(n, b.act_at, self.t.rc_ps) {
            self.err(n, format!("ACTIVE to bank {bank} before tRC"));
        }
        if !self.elapsed(n, b.pre_at, self.t.rp_ps) {
            self.err(n, format!("ACTIVE to bank {bank} before tRP"));
        }
        if let Some(a) = self.last_act
            && n - a < self.t.rrd
        {
            self.err(n, format!("ACTIVE {} cycle(s) after another: tRRD", n - a));
        }
        if !self.elapsed(n, self.last_ref, self.t.rc_ps) {
            self.err(n, "ACTIVE before tRC of a refresh".into());
        }
        self.banks[bank].row = Some(p.a & 0x1FFF);
        self.banks[bank].act_at = Some(n);
        self.last_act = Some(n);
    }

    pub fn precharge(&mut self, n: u64, bank: usize) {
        let b = self.banks[bank];
        if b.row.is_some() {
            if !self.elapsed(n, b.act_at, self.t.ras_ps) {
                self.err(n, format!("PRECHARGE of bank {bank} before tRAS"));
            }
            if let Some(w) = b.wr_at
                && n - w < self.t.wr
            {
                self.err(
                    n,
                    format!(
                        "PRECHARGE of bank {bank} {} cycle(s) after data: tWR",
                        n - w
                    ),
                );
            }
        }
        self.banks[bank].row = None;
        self.banks[bank].pre_at = Some(n);
    }

    /// The `i`th data cycle of burst `b`, which is cycle `n`.
    pub fn slot(&mut self, n: u64, b: Burst, i: u64, p: Pins) {
        if i >= 16 {
            self.err(
                n,
                "a burst longer than sixteen words (the controller's rule)".into(),
            );
        }
        let col = u64::from(b.col) + i;
        if col >= 512 {
            self.err(
                n,
                "a burst wrapped round its row (the controller's rule)".into(),
            );
        }
        let col = (col % 512) as u16;
        let addr = self.word(b.bank, b.row, col);
        self.words += 1;
        if b.read {
            let k = n + self.t.cas;
            let value = self.read_mem(addr);
            self.outs.insert(k, Out { value, masked: 0 });
        } else {
            if !p.oe {
                self.err(
                    n,
                    "a write data cycle with the bus not driven (the controller's rule)".into(),
                );
            }
            let old = self.read_mem(addr);
            let mut v = old;
            if p.dqm & 1 == 0 {
                v = (v & 0xFF00) | (p.dq & 0x00FF);
            }
            if p.dqm & 2 == 0 {
                v = (v & 0x00FF) | (p.dq & 0xFF00);
            }
            self.mem.insert(addr, v);
            self.banks[b.bank].wr_at = Some(n);
        }
    }

    /// DQM masks read output two cycles later (§5); applied when the
    /// word goes out.
    pub fn settle_output(&mut self, k: u64) {
        let mask = self.dqm.get(&(k.wrapping_sub(2))).copied().unwrap_or(0);
        if let Some(o) = self.outs.get_mut(&k) {
            o.masked = mask;
        }
    }
}

pub fn cmd_name(c: Cmd) -> &'static str {
    match c {
        Cmd::Inhibit => "INHIBIT",
        Cmd::Nop => "NOP",
        Cmd::Active => "ACTIVE",
        Cmd::Read => "READ",
        Cmd::Write => "WRITE",
        Cmd::Precharge => "PRECHARGE",
        Cmd::Refresh => "REFRESH",
        Cmd::Mode => "MODE",
        Cmd::Stop => "BURST STOP",
    }
}
