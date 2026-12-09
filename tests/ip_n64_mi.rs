//! `ip/bus/n64_mi`, the Nintendo 64's MIPS Interface, in simulation.
//!
//! The block alone on the compiled simulator, driven through its
//! register port. Every expected value is a sentence of the n64brew
//! wiki's MIPS Interface page, quoted beside it.
//!
//! | Test | What it proves |
//! |------|----------------|
//! | `the_registers_read_what_the_wiki_says` | reset values, the version, and that the block is mirrored every sixteen bytes |
//! | `mode_bits_are_set_and_cleared_in_pairs` | each of MI_MODE's three flags by its own set and clear bit, both together changing nothing, the repeat count, and the pulse that clears the RDP's interrupt |
//! | `repeat_mode_is_armed_here_and_used_up_from_outside` | the armed bit and the count on `rep` and `rep_count`, and `rep_used` disarming one arming and not the next |
//! | `masks_gate_the_six_interrupts` | each mask by its pair; MI_INTERRUPT reading the flags whatever the masks are; the processor's line following flag AND mask, at once in both directions |
//!
//! **What these would and would not catch.** A set or clear bit wired
//! to the wrong flag, a mask that leaks or blocks, a wrong reset value.
//! They would not catch a misreading of the wiki's bit numbers that
//! this file shares with the RTL — one reader wrote both — and they do
//! not touch what repeat mode *does*, which is done in `n64_rdram_cpu`
//! and tested there; EBus and Upper mode do nothing anywhere.

#![cfg(all(feature = "verilog", feature = "sim"))]

mod n64_asm;
mod n64_bench;
mod sdram_model;

use std::sync::OnceLock;

use reticle::ir::Design;
use reticle::logic::Logic;
use reticle::sim::NetHandle;
use reticle::sim::compiled::{CompileOptions, CompiledSim};

use n64_bench::cast;

fn design() -> &'static Design {
    static DESIGN: OnceLock<Design> = OnceLock::new();
    DESIGN.get_or_init(|| {
        n64_bench::elaborate_top(&n64_bench::package("ip/bus/n64_mi"), "n64_mi", &[])
    })
}

/// The same block with the save-state port built (`SS_ENABLE` on). In
/// simulation the parameter costs nothing; the functional tests above
/// elaborate it off, so both shapes are exercised.
fn ss_design() -> &'static Design {
    static DESIGN: OnceLock<Design> = OnceLock::new();
    DESIGN.get_or_init(|| {
        n64_bench::elaborate_top(
            &n64_bench::package("ip/bus/n64_mi"),
            "n64_mi",
            &[("SS_ENABLE", "1".to_owned())],
        )
    })
}

struct Mi<'d> {
    sim: CompiledSim<'d>,
    reg_req: NetHandle,
    reg_we: NetHandle,
    reg_addr: NetHandle,
    reg_wdata: NetHandle,
    reg_ready: NetHandle,
    reg_rdata: NetHandle,
    irq_in: NetHandle,
    cpu_irq: NetHandle,
    dp_clear: NetHandle,
    rep: NetHandle,
    rep_count: NetHandle,
    rep_used: NetHandle,
    /// Cycles in which `dp_clear` was high.
    dp_clears: u64,
}

const MODE: u32 = 0x00;
const VERSION: u32 = 0x04;
const INTERRUPT: u32 = 0x08;
const MASK: u32 = 0x0C;

impl<'d> Mi<'d> {
    fn new() -> Mi<'static> {
        Mi::new_on(design())
    }

    fn new_on(design: &'d Design) -> Mi<'d> {
        let options = CompileOptions {
            zero_init: true,
            ..CompileOptions::default()
        };
        let sim = CompiledSim::new(design, options).unwrap_or_else(|problems| {
            let why: Vec<String> = problems.iter().map(ToString::to_string).collect();
            panic!("n64_mi does not qualify:\n  {}", why.join("\n  "))
        });
        let net = |name: &str| {
            let path = format!("{}.{name}", sim.top_name());
            sim.net(&path).unwrap_or_else(|| panic!("no net `{path}`"))
        };
        let rst_n = net("rst_n");
        let mut mi = Mi {
            reg_req: net("reg_req"),
            reg_we: net("reg_we"),
            reg_addr: net("reg_addr"),
            reg_wdata: net("reg_wdata"),
            reg_ready: net("reg_ready"),
            reg_rdata: net("reg_rdata"),
            irq_in: net("irq_in"),
            cpu_irq: net("cpu_irq"),
            dp_clear: net("dp_clear"),
            rep: net("rep"),
            rep_count: net("rep_count"),
            rep_used: net("rep_used"),
            sim,
            dp_clears: 0,
        };
        mi.set(mi.reg_req, 1, 0);
        mi.set(mi.reg_we, 1, 0);
        mi.set(mi.reg_addr, 18, 0);
        mi.set(mi.reg_wdata, 32, 0);
        mi.set(mi.irq_in, 6, 0);
        mi.set(mi.rep_used, 1, 0);
        mi.set(rst_n, 1, 0);
        mi.sim.step();
        mi.sim.step();
        mi.set(rst_n, 1, 1);
        mi
    }

    fn set(&mut self, net: NetHandle, width: u32, value: u64) {
        self.sim.set(net, Logic::from_u64(value, width));
    }

    fn get(&mut self, net: NetHandle) -> u64 {
        self.sim.get(net).to_u64().expect("no x")
    }

    fn net_named(&self, name: &str) -> NetHandle {
        let path = format!("{}.{name}", self.sim.top_name());
        self.sim
            .net(&path)
            .unwrap_or_else(|| panic!("no net `{path}`"))
    }

    fn clock(&mut self) {
        self.dp_clears += self.get(self.dp_clear);
        self.sim.step();
    }

    /// One access, held until the edge that sees `reg_ready`.
    fn access(&mut self, we: bool, offset: u32, value: u32) -> u32 {
        self.set(self.reg_req, 1, 1);
        self.set(self.reg_we, 1, u64::from(we));
        self.set(self.reg_addr, 18, u64::from(offset >> 2) & 0x3_FFFF);
        self.set(self.reg_wdata, 32, u64::from(value));
        for _ in 0..8 {
            if self.get(self.reg_ready) == 1 {
                let read = cast(self.get(self.reg_rdata));
                self.clock();
                self.set(self.reg_req, 1, 0);
                return read;
            }
            self.clock();
        }
        panic!("the access at {offset:#x} was never answered");
    }

    fn write(&mut self, offset: u32, value: u32) {
        self.access(true, offset, value);
    }

    fn read(&mut self, offset: u32) -> u32 {
        self.access(false, offset, 0)
    }
}

#[test]
fn the_registers_read_what_the_wiki_says() {
    let mut mi = Mi::new();
    assert_eq!(mi.read(MODE), 0);
    // "Most consoles report 0x0202_0102".
    assert_eq!(mi.read(VERSION), 0x0202_0102);
    assert_eq!(mi.read(INTERRUPT), 0);
    assert_eq!(mi.read(MASK), 0);
    // The version cannot be written.
    mi.write(VERSION, 0xFFFF_FFFF);
    assert_eq!(mi.read(VERSION), 0x0202_0102);
    // "Accesses beyond 0x0430 0010 are mirrored, so only the least
    // significant four bits are taken into account".
    mi.write(MASK, 0x0AAA);
    assert_eq!(mi.read(0x1C), 0x3F);
    assert_eq!(mi.read(0xF_FFF0 + VERSION), 0x0202_0102);
    mi.write(0x40 + MASK, 0x0001);
    assert_eq!(mi.read(MASK), 0x3E);
}

#[test]
fn mode_bits_are_set_and_cleared_in_pairs() {
    let mut mi = Mi::new();
    // Read: RepeatCount in 6:0, Repeat 7, EBus 8, Upper 9.
    // Write: ClearRepeat 7, SetRepeat 8, ClearEBus 9, SetEBus 10,
    // ClearDP 11, ClearUpper 12, SetUpper 13.
    mi.write(MODE, 0x0100 | 0x55);
    assert_eq!(mi.read(MODE), 0x0080 | 0x55, "repeat set, with its count");
    mi.write(MODE, 0x0400 | 0x2A);
    assert_eq!(
        mi.read(MODE),
        0x0180 | 0x2A,
        "EBus set; the count is always written"
    );
    mi.write(MODE, 0x2000);
    assert_eq!(mi.read(MODE), 0x0380, "upper set");
    // "When writing 1's to both Set and Clear bits in a pair at the same
    // time results in no effect, the previous state is preserved."
    mi.write(MODE, 0x0180 | 0x0600 | 0x3000);
    assert_eq!(mi.read(MODE), 0x0380);
    mi.write(MODE, 0x0080);
    assert_eq!(mi.read(MODE), 0x0300, "repeat cleared");
    mi.write(MODE, 0x0200);
    assert_eq!(mi.read(MODE), 0x0200, "EBus cleared");
    mi.write(MODE, 0x1000);
    assert_eq!(mi.read(MODE), 0);
    mi.write(MODE, 0x0180 | 0x0600 | 0x3000 | 0x7F);
    assert_eq!(mi.read(MODE), 0x7F, "both of every pair, from clear");

    // Bit 11 "Clear the DP Interrupt": one pulse, and only for it.
    assert_eq!(mi.dp_clears, 0);
    mi.write(MODE, 0x0800);
    mi.clock();
    assert_eq!(mi.dp_clears, 1);
    assert_eq!(mi.read(MODE), 0, "and it is not a mode bit");
    mi.write(MODE, 0x1000 | 0x0400);
    mi.write(MASK, 0x0800);
    mi.clock();
    assert_eq!(mi.dp_clears, 1);
}

#[test]
fn masks_gate_the_six_interrupts() {
    let mut mi = Mi::new();
    // SP, SI, AI, VI, PI, DP in bits 0 to 5; each mask's clear bit is
    // 2n and its set bit 2n + 1.
    for n in 0..6u32 {
        mi.write(MASK, 2 << (2 * n));
        assert_eq!(mi.read(MASK), 1 << n, "mask {n} set alone");
        // "Notice that disabling an interrupt does not prevent the
        // interrupt to be raised in MI_INTERRUPT."
        for flag in 0..6u64 {
            mi.set(mi.irq_in, 6, 1 << flag);
            assert_eq!(mi.read(INTERRUPT), 1 << flag);
            assert_eq!(
                mi.get(mi.cpu_irq),
                u64::from(flag == u64::from(n)),
                "flag {flag} with only mask {n}"
            );
        }
        mi.set(mi.irq_in, 6, 0);
        assert_eq!(mi.get(mi.cpu_irq), 0);
        // Both bits of the pair: no change.
        mi.write(MASK, 3 << (2 * n));
        assert_eq!(mi.read(MASK), 1 << n);
        mi.write(MASK, 1 << (2 * n));
        assert_eq!(mi.read(MASK), 0, "mask {n} cleared");
        mi.write(MASK, 3 << (2 * n));
        assert_eq!(mi.read(MASK), 0, "both bits of pair {n}, from clear");
    }
    // "If a mask is enabled while the respective interrupt is already
    // set in MI_INTERRUPT, the interrupt is signaled to the CPU right
    // away."
    mi.set(mi.irq_in, 6, 0b01_0000);
    assert_eq!(mi.get(mi.cpu_irq), 0);
    mi.write(MASK, 0x0200);
    assert_eq!(mi.get(mi.cpu_irq), 1);
    // And masking it again takes it away, though the flag stands.
    mi.write(MASK, 0x0100);
    assert_eq!(mi.get(mi.cpu_irq), 0);
    assert_eq!(mi.read(INTERRUPT), 0b01_0000);
    // All six at once.
    mi.write(MASK, 0x0AAA);
    assert_eq!(mi.read(MASK), 0x3F);
    mi.write(MASK, 0x0555);
    assert_eq!(mi.read(MASK), 0);
}

/// Repeat mode is armed here and done elsewhere: the armed bit and the
/// count go out on `rep` and `rep_count`, and a pulse on `rep_used` —
/// from `n64_rdram_cpu`, when a write to RDRAM has been repeated —
/// disarms it. "Init mode ... is automatically cleared after a single
/// write" (the wiki's MIPS Interface page, MI_MODE).
///
/// Catches: the bit not going out, or with the wrong count; the pulse
/// not disarming, or disarming for longer than this write — the mode
/// armed again afterwards must stay armed; the count lost with the bit.
///
/// Does not catch: anything about what a repeated write writes, which
/// is `tests/ip_n64_rdram.rs`'s and the lockstep program's.
#[test]
fn repeat_mode_is_armed_here_and_used_up_from_outside() {
    let mut mi = Mi::new();
    assert_eq!(mi.get(mi.rep), 0);
    mi.access(true, MODE, 0x100 | 0x2A);
    assert_eq!(mi.access(false, MODE, 0), 0x80 | 0x2A);
    assert_eq!((mi.get(mi.rep), mi.get(mi.rep_count)), (1, 0x2A));
    // It stays armed for as long as nothing uses it, whatever else is
    // read or written here.
    mi.access(true, MASK, 0xAAA);
    mi.access(false, INTERRUPT, 0);
    assert_eq!(mi.get(mi.rep), 1);
    mi.set(mi.rep_used, 1, 1);
    mi.clock();
    mi.set(mi.rep_used, 1, 0);
    assert_eq!(mi.get(mi.rep), 0);
    // The count is still what was written.
    assert_eq!(mi.access(false, MODE, 0), 0x2A);
    assert_eq!(mi.get(mi.rep_count), 0x2A);
    // Armed again, it is: the pulse was one write's.
    mi.access(true, MODE, 0x100 | 0x7F);
    for _ in 0..4 {
        mi.clock();
    }
    assert_eq!((mi.get(mi.rep), mi.get(mi.rep_count)), (1, 0x7F));
    // And software's own clear bit still disarms it.
    mi.access(true, MODE, 0x80 | 0x7F);
    assert_eq!(mi.get(mi.rep), 0);
}

// ---------------------------------------------------------------------------
// Save-state round-trip
// ---------------------------------------------------------------------------

/// A fixed, deterministic stimulus for the traced run, applied the same
/// way to the free-run and to the replay so the two must agree. It churns
/// every saved flop: the mode flags and count, the mask, the latched read
/// data, the register-port `ack`, and the one-cycle RDP-clear pulse.
/// Returns (reg_req, reg_we, addr word, wdata, irq_in, rep_used).
fn stimulus(cycle: usize) -> (u64, u64, u64, u32, u64, u64) {
    match cycle % 8 {
        0 => (1, 1, u64::from(MODE >> 2), 0x0100 | 0x2A, 0b01_0101, 0), // arm repeat, count
        1 => (0, 0, 0, 0, 0b01_0101, 0),
        2 => (1, 1, u64::from(MASK >> 2), 0x0555, 0, 0), // clear the masks
        3 => (0, 0, 0, 0, 0, 1),                         // a rep_used pulse disarms
        4 => (1, 0, u64::from(INTERRUPT >> 2), 0, 0b11_0011, 0), // read: rdata <- flags
        5 => (0, 0, 0, 0, 0b11_0011, 0),
        6 => (1, 1, u64::from(MODE >> 2), 0x0800 | 0x0100 | 0x55, 0, 0), // DP pulse + arm
        _ => (0, 0, 0, 0, 0, 0),
    }
}

/// A rich mid-flight state saved off `ss_o`, the block driven by a fixed
/// stimulus for a run of clocks with its `ss_o` traced, then that state
/// restored and the identical clocks replayed: the two traces must match
/// bit for bit, and the restore must reproduce the saved state exactly.
///
/// Why it is sharp. The stimulus moves every saved flop during the trace,
/// so the state at the end of the free-run differs from the save point in
/// each field. The restore is then held to `ss_o == snapshot` right after
/// it, which catches any flop left out of the restore branch (its value
/// would still be the post-run one), and the replay trace catches a flop
/// whose continuation would diverge. There is no RAM in this block, so the
/// whole state rides `ss_o`; the default build (SS_ENABLE 0) leaves the
/// port dead, read by eye in the RTL.
///
/// What it does not catch: RAM inference on a part, this being pure
/// simulation; and anything the stimulus does not move — here nothing,
/// since every saved flop is churned.
#[test]
fn a_saved_state_restores_and_the_block_retraces_itself() {
    const SS_W: u32 = 50;
    const TRACE: usize = 24;

    let mut mi = Mi::new_on(ss_design());
    let ss_o = mi.net_named("ss_o");
    let ss_i = mi.net_named("ss_i");
    let ss_we = mi.net_named("ss_we");
    mi.set(ss_we, 1, 0);
    mi.set(ss_i, SS_W, 0);

    // Into a rich mid-flight state: repeat armed with a count, EBus set,
    // every mask set, and a read's data latched.
    mi.write(MODE, 0x0100 | 0x0400 | 0x2A);
    mi.write(MASK, 0x0AAA);
    mi.set(mi.irq_in, 6, 0b10_1010);
    mi.read(INTERRUPT);

    let snapshot = mi.sim.get(ss_o);
    let reset = Mi::new_on(ss_design()).sim.get(ss_o);
    assert_ne!(
        snapshot, reset,
        "the setup left the block at reset; the round-trip would be vacuous"
    );

    // Free-run under the stimulus, tracing `ss_o` after every edge.
    let drive = |mi: &mut Mi, cycle: usize| {
        let (req, we, addr, wdata, irq, rep_used) = stimulus(cycle);
        mi.set(mi.reg_req, 1, req);
        mi.set(mi.reg_we, 1, we);
        mi.set(mi.reg_addr, 18, addr);
        mi.set(mi.reg_wdata, 32, u64::from(wdata));
        mi.set(mi.irq_in, 6, irq);
        mi.set(mi.rep_used, 1, rep_used);
    };
    let mut ground = Vec::new();
    for cycle in 0..TRACE {
        drive(&mut mi, cycle);
        mi.clock();
        ground.push(mi.sim.get(ss_o));
    }
    assert_ne!(
        mi.sim.get(ss_o),
        snapshot,
        "the stimulus did not move the state; the trace would be vacuous"
    );

    // Restore: hold `ss_we`, drive `ss_i` with the snapshot, one edge loads
    // it. There is no RAM to stream.
    mi.set(mi.reg_req, 1, 0);
    mi.set(ss_we, 1, 1);
    mi.sim.set(ss_i, snapshot.clone());
    mi.sim.step();
    mi.set(ss_we, 1, 0);
    assert_eq!(
        mi.sim.get(ss_o),
        snapshot,
        "restore did not reproduce the saved state"
    );

    // Replay the identical clocks.
    let mut replay = Vec::new();
    for cycle in 0..TRACE {
        drive(&mut mi, cycle);
        mi.clock();
        replay.push(mi.sim.get(ss_o));
    }
    assert_eq!(ground, replay, "the restored block did not retrace itself");
    println!("saved {SS_W} scalar bits, traced {TRACE} clocks, restored and retraced them exactly");
}
