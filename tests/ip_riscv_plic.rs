//! `ip/bus/riscv_plic`, the RISC-V platform-level interrupt controller,
//! in simulation.
//!
//! The block alone on the compiled simulator, its 64-bit request/ready
//! port driven by the test the way a core drives it, and its source
//! lines driven by the test.
//!
//! | Test | What it proves |
//! |------|----------------|
//! | `the_registers_reset_as_documented` | every priority, pending bit, enable and threshold zero, a claim of zero, both lines low, the holes reading zero |
//! | `every_register_reads_back_what_was_written` | priorities and thresholds keep PRIO_BITS (WARL), enables a bit per source in both words of a 40-source instance and only under their byte lane, source 0 hardwired to zero, pending not writable |
//! | `the_claim_takes_the_highest_priority_and_the_lowest_id_on_a_tie` | four sources pending at once claimed in priority order, a tie going to the lower ID, priority 0 never claimed |
//! | `the_threshold_masks_priorities_at_or_below_it` | a source at the threshold is not signalled; raising the source or lowering the threshold signals it |
//! | `a_claim_with_nothing_pending_returns_zero` | 0 from an idle PLIC, from a PLIC whose pending sources are not enabled, and after the last claim |
//! | `both_contexts_see_their_own_enables_and_threshold` | context 0 and context 1 with different enables and thresholds, a source enabled for both claimed by one and gone for the other, `eip` per context |
//! | `a_level_source_pends_again_only_after_completion` | the gateway: nothing new until completion, a level still high pending again after it, a level gone not pending, a completion for a source not enabled for the context ignored |
//! | `only_a_read_of_the_claim_half_claims` | a 32-bit read of the threshold does not claim; a 64-bit read of the doubleword does |
//! | `a_random_walk_matches_a_model` | 3000 random accesses and source changes on two contexts against a model of the specification's claim rule |
//!
//! **What these would and would not catch.** A register at the wrong
//! offset, a lane written that `be` did not select, a priority compared
//! with `>=` against the threshold, a tie broken toward the higher ID, a
//! claim that does not clear pending or a completion that does not end
//! the flight, one context's enables leaking into the other's. They
//! would not catch a misreading of the PLIC specification shared by the
//! RTL, the model and these tests, which are one author's; and they do
//! not run Linux's or OpenSBI's driver against it.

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

const PRIORITY: u64 = 0x0;
const PENDING: u64 = 0x1000;
const ENABLE: u64 = 0x2000;
const CONTEXT: u64 = 0x20_0000;

fn enable(ctx: u64) -> u64 {
    ENABLE + 0x80 * ctx
}
fn threshold(ctx: u64) -> u64 {
    CONTEXT + 0x1000 * ctx
}
fn claim(ctx: u64) -> u64 {
    CONTEXT + 0x1000 * ctx + 4
}

/// (SOURCES, PRIO_BITS, CONTEXTS)
type Params = (u32, u32, u32);
const DEFAULT: Params = (31, 3, 2);

/// A value known to fit in thirty-two bits.
fn n32(v: u64) -> u32 {
    u32::try_from(v).expect("the value fits")
}

fn design(params: Params) -> &'static Design {
    static DESIGNS: OnceLock<Mutex<BTreeMap<Params, &'static Design>>> = OnceLock::new();
    let mut map = DESIGNS
        .get_or_init(|| Mutex::new(BTreeMap::new()))
        .lock()
        .unwrap();
    map.entry(params).or_insert_with(|| {
        let path = "ip/bus/riscv_plic/rtl/riscv_plic.v";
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
            .with_top("riscv_plic")
            .with_param("SOURCES", params.0.to_string())
            .with_param("PRIO_BITS", params.1.to_string())
            .with_param("CONTEXTS", params.2.to_string());
        let design = elaborate(&[&file], &options, &mut diags);
        assert!(!diags.has_errors(), "{}", diags.render(&sources));
        Box::leak(Box::new(design.expect("a design")))
    })
}

struct Plic {
    sim: CompiledSim<'static>,
    src: u64,
}

impl Plic {
    fn new(params: Params) -> Plic {
        let options = CompileOptions {
            zero_init: true,
            ..CompileOptions::default()
        };
        let sim = CompiledSim::new(design(params), options).unwrap_or_else(|problems| {
            let why: Vec<String> = problems.iter().map(ToString::to_string).collect();
            panic!("the block does not qualify:\n  {}", why.join("\n  "))
        });
        let mut plic = Plic { sim, src: 0 };
        for name in ["rst_n", "req", "we", "addr", "wdata", "be", "src"] {
            plic.set(name, 0);
        }
        plic.sim.step();
        plic.sim.step();
        plic.set("rst_n", 1);
        plic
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

    /// Drives source `i`'s line; `src` bit 0 is source 1.
    fn line(&mut self, i: u32, high: bool) {
        let bit = 1u64 << (i - 1);
        self.src = if high {
            self.src | bit
        } else {
            self.src & !bit
        };
        self.set("src", self.src);
        // Two clocks: the gateway sees it, then the claim register.
        self.clock();
        self.clock();
    }

    fn access(&mut self, we: bool, addr: u64, wdata: u64, be: u64) -> u64 {
        self.set("req", 1);
        self.set("we", u64::from(we));
        self.set("addr", addr);
        self.set("wdata", wdata);
        self.set("be", be);
        for _ in 0..4 {
            let ready = self.get("ready") == 1;
            let rdata = self.get("rdata");
            self.clock();
            if ready {
                self.set("req", 0);
                return rdata;
            }
        }
        panic!("the access at {addr:#x} was never answered");
    }

    fn sw(&mut self, addr: u64, value: u32) {
        let shift = (addr & 4) * 8;
        self.access(
            true,
            addr & !7,
            u64::from(value) << shift,
            0xF << (addr & 4),
        );
    }

    fn lw(&mut self, addr: u64) -> u32 {
        let word = self.access(false, addr & !7, 0, 0xF << (addr & 4));
        n32(word >> ((addr & 4) * 8) & 0xFFFF_FFFF)
    }

    fn claim(&mut self, ctx: u64) -> u32 {
        self.lw(claim(ctx))
    }

    fn complete(&mut self, ctx: u64, id: u32) {
        self.sw(claim(ctx), id);
    }

    fn eip(&mut self) -> u64 {
        self.get("eip")
    }
}

#[test]
fn the_registers_reset_as_documented() {
    let mut p = Plic::new(DEFAULT);
    assert_eq!(p.eip(), 0);
    for i in 0..=32u64 {
        assert_eq!(p.lw(PRIORITY + 4 * i), 0, "priority {i}");
    }
    assert_eq!(p.lw(PENDING), 0);
    for ctx in 0..2 {
        assert_eq!(p.lw(enable(ctx)), 0);
        assert_eq!(p.lw(threshold(ctx)), 0);
        assert_eq!(p.claim(ctx), 0);
    }
    // Holes: the second pending word of a 31-source PLIC, a third
    // context, the reserved word after claim, the gap before pending.
    for hole in [
        PENDING + 4,
        enable(0) + 4,
        enable(2),
        threshold(2),
        claim(2),
        CONTEXT + 8,
        0x0F00,
        0x1F_FFFC,
    ] {
        assert_eq!(p.lw(hole), 0, "{hole:#x} is a hole");
    }
}

#[test]
fn every_register_reads_back_what_was_written() {
    let mut p = Plic::new(DEFAULT);
    // Priorities are WARL: PRIO_BITS of them stick.
    for i in 1..=31u64 {
        p.sw(PRIORITY + 4 * i, 0xFFFF_FFF0 | n32(i & 7));
    }
    for i in 1..=31u64 {
        assert_eq!(p.lw(PRIORITY + 4 * i), n32(i & 7), "priority {i}");
    }
    // Source 0 has none.
    p.sw(PRIORITY, 7);
    assert_eq!(p.lw(PRIORITY), 0);
    // A write with no lane of the low byte keeps the priority.
    p.access(true, PRIORITY + 8, 0, 0b0010);
    assert_eq!(p.lw(PRIORITY + 8), 2);
    // Both halves of a doubleword in one 64-bit store.
    p.access(true, PRIORITY + 8, 5 << 32 | 6, 0xFF);
    assert_eq!(p.lw(PRIORITY + 8), 6);
    assert_eq!(p.lw(PRIORITY + 12), 5);

    for ctx in 0..2 {
        p.sw(threshold(ctx), 0xFFFF_FFFF);
        assert_eq!(p.lw(threshold(ctx)), 7, "threshold {ctx} is WARL");
        p.sw(threshold(ctx), 3 + n32(ctx));
        let other = 1 - ctx;
        p.sw(enable(ctx), 0xFFFF_FFFF);
        assert_eq!(p.lw(enable(ctx)), 0xFFFF_FFFE, "bit 0 is hardwired");
        p.sw(enable(ctx), 0);
        // One byte lane at a time.
        p.access(true, enable(ctx), 0xFFFF_FFFF, 0b0100);
        assert_eq!(p.lw(enable(ctx)), 0x00FF_0000);
        assert_eq!(p.lw(enable(other)) & 0x00FF_0000, 0, "no leak to {other}");
        p.sw(enable(ctx), 0);
    }
    assert_eq!(p.lw(threshold(0)), 3);
    assert_eq!(p.lw(threshold(1)), 4);

    // Pending is read only.
    p.sw(PENDING, 0xFFFF_FFFF);
    assert_eq!(p.lw(PENDING), 0);
    p.line(5, true);
    assert_eq!(p.lw(PENDING), 1 << 5);
    p.sw(PENDING, 0);
    assert_eq!(p.lw(PENDING), 1 << 5, "a write does not clear pending");

    // Forty sources: the second word of pending and of each enable.
    let mut p = Plic::new((40, 3, 2));
    p.sw(enable(1) + 4, 0xFFFF_FFFF);
    assert_eq!(p.lw(enable(1) + 4), 0x1FF, "sources 32 to 40");
    assert_eq!(p.lw(enable(1)), 0);
    assert_eq!(p.lw(enable(0) + 4), 0);
    p.line(39, true);
    p.line(32, true);
    assert_eq!(p.lw(PENDING + 4), 0x81);
    assert_eq!(p.lw(PENDING), 0);
    p.sw(PRIORITY + 4 * 39, 1);
    p.sw(PRIORITY + 4 * 41, 1);
    assert_eq!(p.lw(PRIORITY + 4 * 39), 1);
    assert_eq!(p.lw(PRIORITY + 4 * 41), 0, "no source 41");
    assert_eq!(p.claim(1), 39);
}

#[test]
fn the_claim_takes_the_highest_priority_and_the_lowest_id_on_a_tie() {
    let mut p = Plic::new(DEFAULT);
    for (i, prio) in [(3u64, 2u32), (7, 5), (9, 5), (20, 1), (30, 7), (12, 0)] {
        p.sw(PRIORITY + 4 * i, prio);
    }
    p.sw(enable(0), 0xFFFF_FFFE);
    for i in [3, 7, 9, 20, 30, 12] {
        p.line(i, true);
    }
    assert_eq!(
        p.lw(PENDING),
        1 << 3 | 1 << 7 | 1 << 9 | 1 << 20 | 1 << 30 | 1 << 12
    );
    assert_eq!(p.eip(), 0b01);
    let mut order = Vec::new();
    loop {
        let id = p.claim(0);
        if id == 0 {
            break;
        }
        order.push(id);
    }
    // 30 (7), then 7 and 9 (5) lower ID first, then 3 (2), then 20 (1);
    // 12 at priority 0 never.
    assert_eq!(order, [30, 7, 9, 3, 20]);
    assert_eq!(p.lw(PENDING), 1 << 12, "priority 0 is never claimed");
    assert_eq!(p.eip(), 0);
}

#[test]
fn the_threshold_masks_priorities_at_or_below_it() {
    let mut p = Plic::new(DEFAULT);
    p.sw(PRIORITY + 4 * 4, 3);
    p.sw(enable(0), 1 << 4);
    p.sw(threshold(0), 3);
    p.line(4, true);
    assert_eq!(p.eip(), 0, "priority 3 at threshold 3 is masked");
    assert_eq!(p.claim(0), 0);
    assert_eq!(
        p.lw(PENDING),
        1 << 4,
        "and a masked claim leaves it pending"
    );
    p.sw(PRIORITY + 4 * 4, 4);
    p.clock();
    assert_eq!(p.eip(), 1, "priority 4 over threshold 3");
    p.sw(PRIORITY + 4 * 4, 3);
    p.clock();
    assert_eq!(p.eip(), 0);
    p.sw(threshold(0), 2);
    p.clock();
    assert_eq!(p.eip(), 1, "threshold 2 under priority 3");
    p.sw(threshold(0), 0);
    assert_eq!(p.claim(0), 4);
}

#[test]
fn a_claim_with_nothing_pending_returns_zero() {
    let mut p = Plic::new(DEFAULT);
    assert_eq!(p.claim(0), 0);
    assert_eq!(p.claim(1), 0);
    // Pending, prioritised, but enabled for nobody.
    p.sw(PRIORITY + 4 * 2, 1);
    p.line(2, true);
    assert_eq!(p.claim(0), 0);
    assert_eq!(p.claim(1), 0);
    assert_eq!(p.lw(PENDING), 1 << 2, "a claim of zero clears nothing");
    p.sw(enable(1), 1 << 2);
    assert_eq!(p.claim(1), 2);
    assert_eq!(p.claim(1), 0, "after the last claim");
    // Completing ID 0 does nothing.
    p.complete(1, 0);
    assert_eq!(p.claim(1), 0);
}

#[test]
fn both_contexts_see_their_own_enables_and_threshold() {
    let mut p = Plic::new(DEFAULT);
    for i in 1..=31u64 {
        p.sw(PRIORITY + 4 * i, 1 + n32(i % 7));
    }
    // Context 0 (hart 0, M) takes 1..=8; context 1 (hart 0, S) takes
    // 5..=16 with threshold 2. 5 to 8 are enabled for both.
    p.sw(enable(0), 0x1FE);
    p.sw(enable(1), 0x1FFE0);
    p.sw(threshold(1), 2);
    p.line(6, true); // priority 7
    p.line(2, true); // priority 3, context 0 only
    p.line(14, true); // priority 1, under context 1's threshold
    p.line(15, true); // priority 2, at it
    assert_eq!(p.eip(), 0b11);
    // Context 1 claims 6, which context 0 then no longer sees.
    assert_eq!(p.claim(1), 6);
    assert_eq!(p.eip(), 0b01, "context 1 has nothing over its threshold");
    assert_eq!(p.claim(0), 2);
    assert_eq!(p.eip(), 0b00);
    assert_eq!(p.claim(0), 0);
    assert_eq!(p.claim(1), 0);
    assert_eq!(p.lw(PENDING), 1 << 14 | 1 << 15);
    p.sw(threshold(1), 0);
    p.clock();
    assert_eq!(p.eip(), 0b10);
    assert_eq!(p.claim(1), 15);
    assert_eq!(p.claim(1), 14);
}

#[test]
fn a_level_source_pends_again_only_after_completion() {
    let mut p = Plic::new(DEFAULT);
    p.sw(PRIORITY + 4 * 9, 1);
    p.sw(enable(0), 1 << 9);
    p.line(9, true);
    assert_eq!(p.claim(0), 9);
    // Still high, but in flight: nothing new.
    p.line(9, true);
    for _ in 0..10 {
        p.clock();
    }
    assert_eq!(p.lw(PENDING), 0);
    assert_eq!(p.eip(), 0);
    // A completion through a context the source is not enabled for is
    // ignored.
    p.complete(1, 9);
    p.clock();
    assert_eq!(p.lw(PENDING), 0, "completion via context 1 was not ignored");
    // A completion of a different ID is ignored too.
    p.complete(0, 8);
    p.clock();
    assert_eq!(p.lw(PENDING), 0);
    // The real one: the level is still high, so it pends again.
    p.complete(0, 9);
    p.clock();
    p.clock();
    assert_eq!(p.lw(PENDING), 1 << 9);
    assert_eq!(p.eip(), 1);
    assert_eq!(p.claim(0), 9);
    // This time the device is serviced before the completion.
    p.line(9, false);
    p.complete(0, 9);
    for _ in 0..4 {
        p.clock();
    }
    assert_eq!(p.lw(PENDING), 0);
    assert_eq!(p.eip(), 0);
    // A pulse while idle is caught and held.
    p.set("src", 1 << 8);
    p.clock();
    p.set("src", 0);
    p.clock();
    p.clock();
    assert_eq!(p.lw(PENDING), 1 << 9);
}

#[test]
fn only_a_read_of_the_claim_half_claims() {
    let mut p = Plic::new(DEFAULT);
    p.sw(PRIORITY + 4 * 11, 2);
    p.sw(threshold(0), 1);
    p.sw(enable(0), 1 << 11);
    p.line(11, true);
    // A 32-bit read of the threshold: the claim half is not selected.
    assert_eq!(p.lw(threshold(0)), 1);
    assert_eq!(p.lw(PENDING), 1 << 11);
    // A 64-bit read of the doubleword claims, and returns both.
    let both = p.access(false, threshold(0), 0, 0xFF);
    assert_eq!(both, 11 << 32 | 1);
    assert_eq!(p.lw(PENDING), 0);
}

/// The specification's rules, as a model.
struct Model {
    prio: Vec<u32>,
    pending: Vec<bool>,
    flight: Vec<bool>,
    enable: [Vec<bool>; 2],
    thr: [u32; 2],
}

impl Model {
    fn best(&self, ctx: usize) -> u32 {
        let mut best = (0, 0);
        for i in 1..self.prio.len() {
            if self.pending[i]
                && self.enable[ctx][i]
                && self.prio[i] > self.thr[ctx]
                && self.prio[i] > best.1
            {
                best = (u32::try_from(i).expect("fits"), self.prio[i]);
            }
        }
        best.0
    }
}

#[test]
fn a_random_walk_matches_a_model() {
    let mut p = Plic::new(DEFAULT);
    let n = 32;
    let mut m = Model {
        prio: vec![0; n],
        pending: vec![false; n],
        flight: vec![false; n],
        enable: [vec![false; n], vec![false; n]],
        thr: [0; 2],
    };
    let mut rng = 0x2545_F491_4F6C_DD1Du64;
    let mut next = |bound: u64| {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng % bound
    };
    let mut claims = 0;
    let mut claimed = Vec::new();
    for step in 0..3000 {
        let ctx = usize::from(next(2) == 1);
        match next(8) {
            0 => {
                let i = 1 + usize::try_from(next(31)).expect("fits");
                let v = n32(next(8));
                p.sw(PRIORITY + 4 * i as u64, v);
                m.prio[i] = v;
            }
            1 => {
                let bits = n32(next(1 << 32)) & !1;
                p.sw(enable(ctx as u64), bits);
                for (i, e) in m.enable[ctx].iter_mut().enumerate().skip(1) {
                    *e = bits >> i & 1 == 1;
                }
            }
            2 => {
                let v = n32(next(4));
                p.sw(threshold(ctx as u64), v);
                m.thr[ctx] = v;
            }
            3 | 4 => {
                let want = m.best(ctx);
                let got = p.claim(ctx as u64);
                assert_eq!(got, want, "step {step}: claim on context {ctx}");
                if want != 0 {
                    m.pending[want as usize] = false;
                    claimed.push(want);
                    claims += 1;
                }
            }
            5 => {
                // Mostly an ID that was claimed, as a handler would.
                let i = match claimed.pop() {
                    Some(id) if next(4) != 0 => id,
                    _ => n32(next(32)),
                };
                p.complete(ctx as u64, i);
                if i != 0 && m.enable[ctx][i as usize] {
                    m.flight[i as usize] = false;
                }
            }
            _ => {
                let i = 1 + n32(next(31));
                let high = next(2) == 1;
                p.line(i, high);
            }
        }
        // The gateways, as the clocks since the last step have run them.
        for i in 1..n {
            if p.src >> (i - 1) & 1 == 1 && !m.flight[i] {
                m.pending[i] = true;
                m.flight[i] = true;
            }
        }
        p.clock();
        p.clock();
        let pend = u64::from(p.lw(PENDING));
        let want: u64 = (1..n).filter(|&i| m.pending[i]).map(|i| 1 << i).sum();
        assert_eq!(pend, want, "step {step}: pending");
        let eip = p.eip();
        let want = u64::from(m.best(0) != 0) | u64::from(m.best(1) != 0) << 1;
        assert_eq!(eip, want, "step {step}: eip");
    }
    assert!(claims > 100, "only {claims} claims: the walk is too quiet");
}
