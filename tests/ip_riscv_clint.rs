//! `ip/bus/riscv_clint`, the RISC-V core-local interruptor, in simulation.
//!
//! The block alone on the compiled simulator, its 64-bit request/ready
//! port driven by the test the way a core drives it: the request held
//! until an edge sees `ready`. `tick` is the test's to drive, so `mtime`
//! moves only when a test says.
//!
//! | Test | What it proves |
//! |------|----------------|
//! | `the_registers_reset_as_documented` | msip 0, mtimecmp all ones, mtime 0, both interrupt lines low, every hole in the map reading zero |
//! | `every_register_is_written_by_halves_bytes_and_whole` | mtimecmp and mtime written by 32-bit halves, by single bytes and by one 64-bit store, each read back whole and by halves; a write to a hole changes nothing |
//! | `msip_holds_bit_zero_alone` | msip keeps only bit 0 and drives the hart's line; three harts each in their own lane |
//! | `mtime_counts_the_clocks_tick_is_high_in` | the count is the number of ticked clocks, `mtime_o` is the register, a write in a ticked clock takes the written bytes |
//! | `mtip_follows_the_unsigned_compare_across_the_halves` | mtip clock by clock as mtime carries from the low half into the high, and against compare values whose halves disagree with mtime's in both directions |
//! | `a_two_halves_mtimecmp_write_races_and_the_three_store_sequence_does_not` | the race of two 32-bit stores, both orders, and the privileged manual's three-store sequence and a single 64-bit store that do not raise it |
//! | `a_halves_read_of_mtime_tears_across_the_carry` | that `mtime` keeps counting between two 32-bit loads, which is why a 32-bit reader needs the high-low-high loop |
//! | `each_hart_has_its_own_compare` | three harts, three compare registers, three independent mtip lines |
//!
//! **What these would and would not catch.** A register at the wrong
//! offset, a byte lane written that `be` did not select, a compare that
//! is signed or looks at one half, a reset value other than the README's,
//! an interrupt line wired to the wrong hart, a tick counted twice or
//! dropped. They would not catch a misreading of the ACLINT document
//! shared between the RTL and these tests (both are this author's), and
//! they do not exercise a real core's `time` CSR or an OpenSBI build:
//! the block has not been under software yet.

#![cfg(all(feature = "verilog", feature = "sim"))]

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use reticle::diag::Diagnostics;
use reticle::ir::Design;
use reticle::logic::Logic;
use reticle::sim::compiled::{CompileOptions, CompiledSim};
use reticle::source::SourceMap;
use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};

const MSIP: u64 = 0x0000;
const MTIMECMP: u64 = 0x4000;
const MTIME: u64 = 0xBFF8;

/// A value known to fit in thirty-two bits.
fn n32(v: u64) -> u32 {
    u32::try_from(v).expect("the value fits")
}

fn design(harts: u32) -> &'static Design {
    static DESIGNS: OnceLock<Mutex<BTreeMap<u32, &'static Design>>> = OnceLock::new();
    let mut map = DESIGNS
        .get_or_init(|| Mutex::new(BTreeMap::new()))
        .lock()
        .unwrap();
    map.entry(harts).or_insert_with(|| {
        let path = "ip/bus/riscv_clint/rtl/riscv_clint.v";
        let text = fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(path))
            .expect("the source");
        let mut sources = SourceMap::new();
        let mut diags = Diagnostics::new();
        let id = sources.add(path.to_owned(), &text).expect("fits");
        let file = parse_source(
            &mut sources,
            id,
            Dialect::Verilog2005,
            &mut NoIncludes,
            &mut diags,
        );
        let options = ElabOptions::new(Dialect::Verilog2005)
            .with_top("riscv_clint")
            .with_param("HARTS", harts.to_string());
        let design = elaborate(&[&file], &options, &mut diags);
        assert!(!diags.has_errors(), "{}", diags.render(&sources));
        Box::leak(Box::new(design.expect("a design")))
    })
}

struct Clint<'d> {
    sim: CompiledSim<'d>,
}

impl<'d> Clint<'d> {
    fn new(harts: u32) -> Clint<'static> {
        let options = CompileOptions {
            zero_init: true,
            ..CompileOptions::default()
        };
        let sim = CompiledSim::new(design(harts), options).unwrap_or_else(|problems| {
            let why: Vec<String> = problems.iter().map(ToString::to_string).collect();
            panic!("the block does not qualify:\n  {}", why.join("\n  "))
        });
        let mut clint = Clint { sim };
        for name in ["rst_n", "req", "we", "addr", "wdata", "be", "tick"] {
            clint.set(name, 0);
        }
        clint.sim.step();
        clint.sim.step();
        clint.set("rst_n", 1);
        clint
    }

    fn set(&mut self, name: &str, value: u64) {
        let net = self
            .sim
            .net(&format!("{}.{name}", self.sim.top_name()))
            .unwrap_or_else(|| panic!("no net {name}"));
        let width = self.sim.get(net).width();
        self.sim.set(net, Logic::from_u64(value, width));
    }

    fn get(&mut self, name: &str) -> u64 {
        let net = self
            .sim
            .net(&format!("{}.{name}", self.sim.top_name()))
            .unwrap_or_else(|| panic!("no net {name}"));
        let value = self.sim.get(net);
        value
            .to_u64()
            .unwrap_or_else(|| panic!("{name} holds x: {value}"))
    }

    fn clock(&mut self) {
        self.sim.step();
    }

    /// One access, the request held until an edge sees `ready`; returns
    /// `rdata` as that edge saw it. `on_clock` sees every clock of it.
    fn access_watching(
        &mut self,
        we: bool,
        addr: u64,
        wdata: u64,
        be: u64,
        on_clock: &mut dyn FnMut(&mut Clint<'d>),
    ) -> u64 {
        self.set("req", 1);
        self.set("we", u64::from(we));
        self.set("addr", addr);
        self.set("wdata", wdata);
        self.set("be", be);
        for _ in 0..4 {
            let ready = self.get("ready") == 1;
            let rdata = self.get("rdata");
            self.clock();
            on_clock(self);
            if ready {
                self.set("req", 0);
                return rdata;
            }
        }
        panic!("the access at {addr:#x} was never answered");
    }

    fn write(&mut self, addr: u64, wdata: u64, be: u64) {
        self.access_watching(true, addr, wdata, be, &mut |_| {});
    }

    /// A 32-bit store, as a 64-bit bus carries it.
    fn sw(&mut self, addr: u64, value: u32) {
        let shift = (addr & 4) * 8;
        self.write(addr & !7, u64::from(value) << shift, 0xF << (addr & 4));
    }

    fn sd(&mut self, addr: u64, value: u64) {
        self.write(addr, value, 0xFF);
    }

    fn ld(&mut self, addr: u64) -> u64 {
        self.access_watching(false, addr, 0, 0xFF, &mut |_| {})
    }

    fn lw(&mut self, addr: u64) -> u32 {
        let word = self.access_watching(false, addr & !7, 0, 0xF << (addr & 4), &mut |_| {});
        n32(word >> ((addr & 4) * 8) & 0xFFFF_FFFF)
    }
}

#[test]
fn the_registers_reset_as_documented() {
    let mut c = Clint::new(1);
    assert_eq!(c.get("msip"), 0);
    assert_eq!(c.get("mtip"), 0);
    assert_eq!(c.get("mtime_o"), 0);
    assert_eq!(c.get("ready"), 0);
    assert_eq!(c.ld(MSIP), 0);
    assert_eq!(c.ld(MTIMECMP), u64::MAX, "mtimecmp resets to all ones");
    assert_eq!(c.ld(MTIME), 0);
    // Holes: msip of a hart that does not exist, the compare of one,
    // the doubleword below mtime, the top of the msip region.
    for hole in [0x0008, 0x3FF8, 0x4008, 0xBFF0, 0x8000] {
        assert_eq!(c.ld(hole), 0, "{hole:#x} is a hole");
    }
    assert_eq!(c.get("mtip"), 0, "no interrupt out of reset");
}

#[test]
fn every_register_is_written_by_halves_bytes_and_whole() {
    let mut c = Clint::new(1);
    for reg in [MTIMECMP, MTIME] {
        c.sw(reg, 0x1122_3344);
        c.sw(reg + 4, 0x5566_7788);
        assert_eq!(c.ld(reg), 0x5566_7788_1122_3344, "{reg:#x} by halves");
        assert_eq!(c.lw(reg), 0x1122_3344);
        assert_eq!(c.lw(reg + 4), 0x5566_7788);
        // One byte, lane 5.
        c.write(reg, 0xAB << 40, 1 << 5);
        assert_eq!(c.ld(reg), 0x5566_AB88_1122_3344, "{reg:#x} by a byte");
        c.sd(reg, 0x0123_4567_89AB_CDEF);
        assert_eq!(c.ld(reg), 0x0123_4567_89AB_CDEF, "{reg:#x} whole");
        // No lane selected is no write.
        c.write(reg, 0, 0);
        assert_eq!(c.ld(reg), 0x0123_4567_89AB_CDEF, "{reg:#x} with no lane");
    }
    assert_eq!(c.get("mtime_o"), 0x0123_4567_89AB_CDEF);
    // A write to a hole lands nowhere.
    c.sd(0xBFF0, u64::MAX);
    c.sd(0x4008, u64::MAX);
    c.sd(0x0008, u64::MAX);
    assert_eq!(c.ld(MTIMECMP), 0x0123_4567_89AB_CDEF);
    assert_eq!(c.ld(MTIME), 0x0123_4567_89AB_CDEF);
    assert_eq!(c.ld(MSIP), 0);
    assert_eq!(c.ld(0xBFF0), 0);
}

#[test]
fn msip_holds_bit_zero_alone() {
    let mut c = Clint::new(1);
    c.sw(MSIP, 0xFFFF_FFFF);
    assert_eq!(c.lw(MSIP), 1, "the upper 31 bits are wired to zero");
    assert_eq!(c.get("msip"), 1);
    // A store to the upper half of the doubleword is msip[1], which does
    // not exist here.
    c.sw(MSIP + 4, 0);
    assert_eq!(c.get("msip"), 1);
    // A byte store to lane 1 does not reach bit 0.
    c.write(MSIP, 0, 0b10);
    assert_eq!(c.get("msip"), 1);
    c.sw(MSIP, 0xFFFF_FFFE);
    assert_eq!(c.get("msip"), 0);
    assert_eq!(c.ld(MSIP), 0);

    let mut c = Clint::new(3);
    c.sw(MSIP + 4, 1);
    assert_eq!(c.get("msip"), 0b010);
    c.sw(MSIP + 8, 1);
    assert_eq!(c.get("msip"), 0b110);
    assert_eq!(c.ld(MSIP), 1 << 32);
    assert_eq!(c.ld(MSIP + 8), 1);
    c.sd(MSIP, 1);
    assert_eq!(c.get("msip"), 0b101, "a 64-bit store writes both harts");
}

#[test]
fn mtime_counts_the_clocks_tick_is_high_in() {
    let mut c = Clint::new(1);
    let mut want = 0u64;
    // An irregular pattern of ticks.
    for i in 0..300u64 {
        let tick = (i * 7 + i / 5) % 3 == 0;
        c.set("tick", u64::from(tick));
        c.clock();
        want += u64::from(tick);
        assert_eq!(c.get("mtime_o"), want, "clock {i}");
    }
    c.set("tick", 0);
    assert_eq!(c.ld(MTIME), want);
    // A write in a ticked clock takes the written bytes and drops the
    // tick; the next ticked clock counts from what was written.
    c.set("tick", 1);
    c.sd(MTIME, 0x10);
    // The access took two clocks; the second (the transfer) ticked.
    assert_eq!(c.get("mtime_o"), 0x11);
    c.sw(MTIME, 0x100);
    assert_eq!(c.get("mtime_o"), 0x101);
    c.set("tick", 0);
}

/// The mtip line, clock by clock, as mtime ticks from `start` for `n`
/// clocks against `cmp`; checks it against the registered compare.
fn watch_compare(c: &mut Clint<'_>, start: u64, cmp: u64, n: u64) {
    c.set("tick", 0);
    c.sd(MTIMECMP, cmp);
    c.sd(MTIME, start);
    c.clock();
    c.set("tick", 1);
    for _ in 0..n {
        let before = c.get("mtime_o");
        c.clock();
        // mtip is the compare of the registers as they were before the
        // edge.
        assert_eq!(
            c.get("mtip"),
            u64::from(before >= cmp),
            "mtime {before:#x}, mtimecmp {cmp:#x}"
        );
    }
    c.set("tick", 0);
}

#[test]
fn mtip_follows_the_unsigned_compare_across_the_halves() {
    let mut c = Clint::new(1);
    // Crossing the carry out of the low half, with the compare just
    // past it.
    watch_compare(&mut c, 0x0000_0000_FFFF_FFF0, 0x0000_0001_0000_0004, 40);
    // The low half of mtime above the compare's, the high half below:
    // not pending, however large the low half.
    watch_compare(&mut c, 0x0000_0001_FFFF_FFF0, 0x0000_0002_0000_0000, 8);
    // The low half below, the high half above: pending.
    watch_compare(&mut c, 0x0000_0003_0000_0000, 0x0000_0002_FFFF_FFFF, 8);
    // Unsigned: a compare with the top bit set is far in the future.
    watch_compare(&mut c, 0x7FFF_FFFF_FFFF_FFF0, 0x8000_0000_0000_0000, 40);
    // Equal is pending.
    watch_compare(&mut c, 0x41, 0x44, 8);
    // Rewriting mtimecmp above mtime drops the line a clock later.
    c.sd(MTIMECMP, u64::MAX);
    c.clock();
    assert_eq!(c.get("mtip"), 0);
}

/// Runs `stores` (32-bit stores to mtimecmp's halves, or one 64-bit
/// store when the offset is 8) and returns whether mtip was ever high.
fn mtip_during(c: &mut Clint<'_>, stores: &[(u64, u64)]) -> bool {
    let mut seen = false;
    for &(offset, value) in stores {
        let (addr, data, be) = match offset {
            0 => (MTIMECMP, value & 0xFFFF_FFFF, 0x0F),
            4 => (MTIMECMP, value << 32, 0xF0),
            _ => (MTIMECMP, value, 0xFF),
        };
        c.access_watching(true, addr, data, be, &mut |c| {
            seen |= c.get("mtip") == 1;
        });
        // And the clocks between two stores, which a core spends too.
        for _ in 0..3 {
            c.clock();
            seen |= c.get("mtip") == 1;
        }
    }
    seen
}

#[test]
fn a_two_halves_mtimecmp_write_races_and_the_three_store_sequence_does_not() {
    // Raising the compare from 0x1_FFFF_0000 to 0x2_0000_0000 with mtime
    // at 0x1_8000_0000: both are in the future.
    let (mtime, old, new) = (0x1_8000_0000u64, 0x1_FFFF_0000u64, 0x2_0000_0000u64);
    let lo = new & 0xFFFF_FFFF;
    let hi = new >> 32;
    let fresh = |c: &mut Clint<'_>| {
        c.sd(MTIME, mtime);
        c.sd(MTIMECMP, old);
        for _ in 0..3 {
            c.clock();
        }
        assert_eq!(c.get("mtip"), 0);
    };
    let mut c = Clint::new(1);
    // Low half first: in between, mtimecmp is 0x1_0000_0000, in the past.
    fresh(&mut c);
    assert!(
        mtip_during(&mut c, &[(0, lo), (4, hi)]),
        "low half first should raise a spurious mtip"
    );
    assert_eq!(c.ld(MTIMECMP), new);
    c.clock();
    assert_eq!(c.get("mtip"), 0, "and it falls once both halves are in");

    // Lowering from 0x2_0000_0000 to 0x1_9000_0000 high half first: in
    // between, 0x1_0000_0000.
    let (old2, new2) = (0x2_0000_0000u64, 0x1_9000_0000u64);
    c.sd(MTIME, mtime);
    c.sd(MTIMECMP, old2);
    c.clock();
    assert!(
        mtip_during(&mut c, &[(4, new2 >> 32), (0, new2 & 0xFFFF_FFFF)]),
        "high half first should raise a spurious mtip when lowering"
    );

    // The privileged manual's sequence: all ones into the low half, then
    // the high half, then the low half. Both directions, no pulse.
    for (from, to) in [(old, new), (old2, new2)] {
        c.sd(MTIME, mtime);
        c.sd(MTIMECMP, from);
        c.clock();
        assert!(
            !mtip_during(
                &mut c,
                &[(0, 0xFFFF_FFFF), (4, to >> 32), (0, to & 0xFFFF_FFFF)]
            ),
            "the three-store sequence from {from:#x} to {to:#x}"
        );
        assert_eq!(c.ld(MTIMECMP), to);
        // And one 64-bit store, which is a single write.
        c.sd(MTIMECMP, from);
        c.clock();
        assert!(!mtip_during(&mut c, &[(8, to)]), "one 64-bit store");
    }
}

#[test]
fn a_halves_read_of_mtime_tears_across_the_carry() {
    let mut c = Clint::new(1);
    c.sd(MTIME, 0xFFFF_FFFE);
    c.set("tick", 1);
    // Low half, then high half: the low half was read before the carry
    // and the high half after it.
    let lo = c.lw(MTIME);
    let hi = c.lw(MTIME + 4);
    let torn = u64::from(hi) << 32 | u64::from(lo);
    assert!(
        hi == 1 && torn > c.get("mtime_o"),
        "{torn:#x} should be a torn value ahead of mtime"
    );
    // The high-low-high loop sees the halves disagree and reads again.
    c.set("tick", 0);
    c.sd(MTIME, 0x1_FFFF_FFFC);
    c.set("tick", 1);
    let value = loop {
        let hi = c.lw(MTIME + 4);
        let lo = c.lw(MTIME);
        if c.lw(MTIME + 4) == hi {
            break u64::from(hi) << 32 | u64::from(lo);
        }
    };
    let now = c.get("mtime_o");
    assert!(
        value <= now && now - value < 16,
        "{value:#x} against {now:#x}"
    );
    c.set("tick", 0);
}

#[test]
fn each_hart_has_its_own_compare() {
    let mut c = Clint::new(3);
    c.sd(MTIMECMP, 100);
    c.sd(MTIMECMP + 8, 200);
    c.sd(MTIMECMP + 16, 150);
    assert_eq!(c.ld(MTIMECMP + 24), 0, "no fourth hart");
    c.set("tick", 1);
    let mut rose = [None; 3];
    for _ in 0..260 {
        c.clock();
        let mtip = c.get("mtip");
        let now = c.get("mtime_o");
        for (h, r) in rose.iter_mut().enumerate() {
            if mtip >> h & 1 == 1 && r.is_none() {
                *r = Some(now);
            }
        }
    }
    // Registered: the line is up in the clock after mtime reaches the
    // compare, by which time mtime has moved on by one.
    assert_eq!(rose, [Some(101), Some(201), Some(151)]);
}
