//! `ip/audio/apu2a03`: the sound and timing unit of an NES-compatible
//! console, driven alone, a processor cycle at a time.
//!
//! What is checked here is what a *program* could observe, because that
//! is what the block is for beyond making noise: the frame counter's
//! interrupt flag on its cycle, the length counters through `$4015`, and
//! the sample channel's requests for the bus.
//!
//! | Test | What it shows |
//! |------|---------------|
//! | `the_frame_interrupt_flag_goes_up_29828_cycles_after_the_counter_restarts` | the flag's three cycles, the interrupt line, the read that clears it and the five-step mode that never raises it |
//! | `a_length_counter_is_loaded_from_the_table_and_counted_down_by_the_frame_counter` | all 32 entries of the table through pulse 1, the two clocks a frame, the halt bit and the enable bit |
//! | `the_sample_channel_asks_for_its_bytes_and_says_when_the_last_was_read` | the request after `$4015`, the address counter and its wrap to `$8000`, the 432 cycles between refills at the fastest rate, the loop, and the interrupt |
//!
//! **Nothing here listens to the sound.** `pcm` is checked for one
//! thing only — that it rises when the sample channel's level is
//! loaded — which would catch the mixer being disconnected and nothing
//! subtler.
//!
//! The numbers asserted are the NESdev wiki's, and where AccuracyCoin
//! (`tests/nes_accuracy.rs`) passes a test that depends on one, that is
//! said next to it. A number both this file and the block took from the
//! same misreading would pass here; the test cartridge is the outside
//! check, and it is not in the gate.

#![cfg(all(feature = "verilog", feature = "sim"))]

use std::fs;
use std::path::Path;

use reticle::diag::Diagnostics;
use reticle::ir::Design;
use reticle::logic::Logic;
use reticle::sim::NetHandle;
use reticle::sim::compiled::{CompileOptions, CompiledSim};
use reticle::source::SourceMap;
use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};

const SOURCE: &str = "ip/audio/apu2a03/rtl/apu2a03.v";

fn design() -> Design {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(SOURCE);
    let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let id = map.add(SOURCE.to_owned(), &text).expect("the source fits");
    let parsed = parse_source(
        &mut map,
        id,
        Dialect::Verilog2005,
        &mut NoIncludes,
        &mut diags,
    );
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    let options = ElabOptions::new(Dialect::Verilog2005).with_top("apu2a03");
    let design = elaborate(&[&parsed], &options, &mut diags);
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    design.expect("apu2a03 elaborates")
}

/// The block with `ce` held high, so one step is one processor cycle.
struct Apu<'d> {
    sim: CompiledSim<'d>,
    addr: NetHandle,
    din: NetHandle,
    we: NetHandle,
    re: NetHandle,
    dout: NetHandle,
    irq: NetHandle,
    put: NetHandle,
    dmc_req: NetHandle,
    dmc_addr: NetHandle,
    dmc_ack: NetHandle,
    dmc_din: NetHandle,
    pcm: NetHandle,
    ce: NetHandle,
    ss_o: NetHandle,
    ss_i: NetHandle,
    ss_we: NetHandle,
    /// Cycles since reset was released.
    cycles: u64,
}

impl<'d> Apu<'d> {
    fn boot(design: &'d Design) -> Apu<'d> {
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
                .map(|i| format!("{}: {}", i.object, i.reason))
                .collect();
            panic!(
                "apu2a03 is not eligible for the compiled simulator:\n  {}",
                why.join("\n  ")
            )
        });
        let net = |name: &str| {
            sim.net(&format!("apu2a03.{name}"))
                .unwrap_or_else(|| panic!("no net `{name}`"))
        };
        let (rst_n, ce) = (net("rst_n"), net("ce"));
        let mut apu = Apu {
            ce,
            ss_o: net("ss_o"),
            ss_i: net("ss_i"),
            ss_we: net("ss_we"),
            addr: net("addr"),
            din: net("din"),
            we: net("we"),
            re: net("re"),
            dout: net("dout"),
            irq: net("irq"),
            put: net("put"),
            dmc_req: net("dmc_req"),
            dmc_addr: net("dmc_addr"),
            dmc_ack: net("dmc_ack"),
            dmc_din: net("dmc_din"),
            pcm: net("pcm"),
            sim,
            cycles: 0,
        };
        for (net, width) in [
            (apu.addr, 5),
            (apu.din, 8),
            (apu.we, 1),
            (apu.re, 1),
            (apu.dmc_ack, 1),
            (apu.dmc_din, 8),
            (rst_n, 1),
        ] {
            apu.sim.set(net, Logic::from_u64(0, width));
        }
        apu.sim.set(ce, Logic::from_u64(1, 1));
        apu.sim.step();
        apu.sim.step();
        apu.sim.set(rst_n, Logic::from_u64(1, 1));
        apu
    }

    fn get(&mut self, net: NetHandle) -> u64 {
        self.sim.get(net).to_u64().expect("two-state")
    }

    fn step(&mut self) {
        self.sim.step();
        self.cycles += 1;
    }

    fn run(&mut self, cycles: u64) {
        for _ in 0..cycles {
            self.step();
        }
    }

    /// A cycle that writes `$4000 + reg`.
    fn write(&mut self, reg: u64, value: u64) {
        self.sim.set(self.addr, Logic::from_u64(reg, 5));
        self.sim.set(self.din, Logic::from_u64(value, 8));
        self.sim.set(self.we, Logic::from_u64(1, 1));
        self.step();
        self.sim.set(self.we, Logic::from_u64(0, 1));
    }

    /// A cycle that reads `$4015`, and what it gave.
    fn status(&mut self) -> u64 {
        self.sim.set(self.addr, Logic::from_u64(0x15, 5));
        self.sim.set(self.re, Logic::from_u64(1, 1));
        let value = self.get(self.dout);
        self.step();
        self.sim.set(self.re, Logic::from_u64(0, 1));
        value
    }

    /// `$4015` without the read's side effect.
    fn peek(&mut self) -> u64 {
        self.get(self.dout)
    }

    /// Steps until the cycle about to run is a get cycle or a put cycle.
    fn align(&mut self, put: bool) {
        while (self.get(self.put) == 1) != put {
            self.step();
        }
    }

    /// Restarts the frame counter with `mode` and returns having run to
    /// the cycle the count is zero in. A write on a put cycle takes
    /// effect three cycles later and one on a get cycle four.
    fn restart_frame_counter(&mut self, mode: u64, on_put: bool) {
        self.align(on_put);
        self.write(0x17, mode);
        self.run(if on_put { 2 } else { 3 });
    }

    /// The whole functional state of the block, as the `ss_o` port.
    fn state(&mut self) -> Logic {
        self.sim.get(self.ss_o)
    }

    /// Loads a previously captured state, the block paused. One clock
    /// with `ss_we` high and `ce` low: the restore beats both the
    /// functional update and any register write that cycle.
    fn restore(&mut self, snapshot: &Logic) {
        self.sim.set(self.ss_i, snapshot.clone());
        self.sim.set(self.ss_we, Logic::from_u64(1, 1));
        self.sim.set(self.ce, Logic::from_u64(0, 1));
        self.sim.step();
        self.sim.set(self.ss_we, Logic::from_u64(0, 1));
        self.sim.set(self.ce, Logic::from_u64(1, 1));
    }
}

const FRAME_FLAG: u64 = 0x40;
const DMC_FLAG: u64 = 0x80;

/// Would catch the flag moving by a cycle either way, the interrupt
/// line following a flag it should not, a read that failed to clear it
/// and a five-step mode that raised it.
///
/// AccuracyCoin's "Frame Counter IRQ" is the outside check of the same
/// cycle numbers, and of the two delays after a write to `$4017`, which
/// this test takes on trust from `restart_frame_counter`.
#[test]
fn the_frame_interrupt_flag_goes_up_29828_cycles_after_the_counter_restarts() {
    let design = design();
    for on_put in [true, false] {
        let mut apu = Apu::boot(&design);
        apu.restart_frame_counter(0x00, on_put);
        apu.run(29827);
        assert_eq!(apu.peek() & FRAME_FLAG, 0, "not after 29827 cycles");
        assert_eq!(apu.get(apu.irq), 0);
        apu.step();
        assert_eq!(apu.peek() & FRAME_FLAG, FRAME_FLAG, "but after 29828");
        assert_eq!(apu.get(apu.irq), 1, "and the line with it");

        // It stays up until it is read, and a read gives it and then
        // puts it down — at the end of the next put cycle.
        apu.run(1000);
        apu.align(true);
        assert_eq!(apu.status() & FRAME_FLAG, FRAME_FLAG);
        assert_eq!(
            apu.peek() & FRAME_FLAG,
            0,
            "a read on a put cycle clears at once"
        );
        assert_eq!(apu.get(apu.irq), 0);
    }

    // A read on a get cycle leaves it standing for one cycle more.
    let mut apu = Apu::boot(&design);
    apu.restart_frame_counter(0x00, true);
    apu.run(29900);
    apu.align(false);
    assert_eq!(apu.status() & FRAME_FLAG, FRAME_FLAG);
    assert_eq!(
        apu.peek() & FRAME_FLAG,
        FRAME_FLAG,
        "still up after a get-cycle read"
    );
    apu.step();
    assert_eq!(apu.peek() & FRAME_FLAG, 0, "and down a cycle later");

    // Inhibited, the flag is still raised for two cycles — a program
    // can read it — and put down again without the line having moved.
    let mut apu = Apu::boot(&design);
    apu.restart_frame_counter(0x40, true);
    let mut seen = Vec::new();
    let mut line = false;
    apu.run(29826);
    for _ in 0..6 {
        apu.step();
        seen.push(apu.peek() & FRAME_FLAG != 0);
        line |= apu.get(apu.irq) == 1;
    }
    assert_eq!(seen, [false, true, true, false, false, false]);
    assert!(!line, "an inhibited flag never reaches the interrupt line");

    // Five steps: 37,282 cycles a round, and no flag in any of them.
    let mut apu = Apu::boot(&design);
    apu.restart_frame_counter(0x80, true);
    let mut any = false;
    for _ in 0..80_000 {
        apu.step();
        any |= apu.peek() & FRAME_FLAG != 0;
    }
    assert!(!any, "the five-step mode has no interrupt");
}

/// The table every NES sound driver is written around.
const LENGTHS: [u64; 32] = [
    10, 254, 20, 2, 40, 4, 80, 6, 160, 8, 60, 10, 14, 12, 26, 14, 12, 16, 24, 18, 48, 20, 96, 22,
    192, 24, 72, 26, 16, 28, 32, 30,
];

/// How many length-counter clocks it takes pulse 1 to fall silent.
///
/// In five-step mode a write of `$80` to `$4017` clocks the counters
/// once by itself, which is the cheapest clock there is: one write and
/// four cycles.
fn clocks_until_silent(apu: &mut Apu<'_>, limit: u64) -> u64 {
    for clocks in 0..=limit {
        if apu.peek() & 1 == 0 {
            return clocks;
        }
        apu.write(0x17, 0x80);
        apu.run(4);
    }
    panic!("pulse 1 was still counting after {limit} clocks");
}

/// Would catch a wrong table entry, a counter clocked at the wrong
/// steps of the frame counter, a halt bit that did not halt and an
/// enable bit that did not clear.
///
/// AccuracyCoin's "Length Counter" and "Length Table" check the same
/// table through the same register, and "Frame Counter 4-step" and
/// "5-step" check the cycle each clock lands on to the cycle; here the
/// clocks are only counted.
#[test]
fn a_length_counter_is_loaded_from_the_table_and_counted_down_by_the_frame_counter() {
    let design = design();
    let mut apu = Apu::boot(&design);
    apu.write(0x15, 0x01);
    assert_eq!(
        apu.peek() & 1,
        0,
        "nothing is counting before $4003 is written"
    );
    for (index, length) in LENGTHS.iter().enumerate() {
        apu.write(0x00, 0x00);
        apu.write(0x03, u64::try_from(index).expect("five bits") << 3);
        assert_eq!(apu.peek() & 1, 1, "entry {index} loads something");
        assert_eq!(
            clocks_until_silent(&mut apu, 300),
            *length,
            "entry {index} of the length table"
        );
    }

    // The halt bit stops the count and keeps the value.
    apu.write(0x00, 0x20);
    apu.write(0x03, 3 << 3);
    for _ in 0..10 {
        apu.write(0x17, 0x80);
        apu.run(4);
    }
    assert_eq!(apu.peek() & 1, 1, "halted, two clocks' worth outlasts ten");
    apu.write(0x00, 0x00);
    assert_eq!(
        clocks_until_silent(&mut apu, 10),
        2,
        "and the two are still there"
    );

    // Clearing the enable bit empties the counter, and it cannot be
    // loaded while the bit is clear.
    apu.write(0x03, 1 << 3);
    assert_eq!(apu.peek() & 1, 1);
    apu.write(0x15, 0x00);
    assert_eq!(apu.peek() & 1, 0, "disabling a channel clears its counter");
    apu.write(0x03, 1 << 3);
    assert_eq!(apu.peek() & 1, 0, "and a disabled channel takes no length");

    // Four-step mode clocks the counters twice a round: a length of two
    // lasts one round of 29,830 cycles and not two.
    let mut apu = Apu::boot(&design);
    apu.write(0x15, 0x01);
    apu.write(0x00, 0x00);
    apu.restart_frame_counter(0x40, true);
    apu.write(0x03, 3 << 3);
    apu.run(14_000);
    assert_eq!(apu.peek() & 1, 1, "no clock in the first 14,000 cycles");
    apu.run(1_000);
    assert_eq!(apu.peek() & 1, 1, "one clock at 14,913 leaves one");
    apu.run(14_000);
    assert_eq!(apu.peek() & 1, 1);
    apu.run(1_000);
    assert_eq!(apu.peek() & 1, 0, "and the second, at 29,829, ends it");
}

/// Answers a request the way a DMA unit would, on the cycle it is seen.
fn feed(apu: &mut Apu<'_>, byte: u64) -> u64 {
    let addr = apu.get(apu.dmc_addr);
    apu.sim.set(apu.dmc_din, Logic::from_u64(byte, 8));
    apu.sim.set(apu.dmc_ack, Logic::from_u64(1, 1));
    apu.step();
    apu.sim.set(apu.dmc_ack, Logic::from_u64(0, 1));
    addr
}

/// Runs until the channel asks for a byte, and says how long that took.
fn until_request(apu: &mut Apu<'_>, limit: u64) -> u64 {
    for waited in 0..limit {
        if apu.get(apu.dmc_req) == 1 {
            return waited;
        }
        apu.step();
    }
    panic!("no request within {limit} cycles");
}

/// Would catch a request on the wrong cycle after `$4015`, a refill on
/// a get cycle, a wrong period, an address counter that wrapped to
/// zero, a loop that did not reload and an interrupt raised by one.
///
/// It answers every request at once, which a console does not: the
/// three or four cycles a real fetch takes are `nes_console`'s, and
/// AccuracyCoin's DMA tests are what check them.
#[test]
fn the_sample_channel_asks_for_its_bytes_and_says_when_the_last_was_read() {
    let design = design();

    // The first byte: asked for on the get cycle of the second
    // sound-clock cycle after the write, whichever half the write was.
    for on_put in [true, false] {
        let mut apu = Apu::boot(&design);
        apu.write(0x10, 0x0F);
        apu.write(0x12, 0xFF);
        apu.write(0x13, 0x00);
        apu.align(on_put);
        apu.write(0x15, 0x10);
        let waited = until_request(&mut apu, 20);
        assert_eq!(waited, if on_put { 2 } else { 3 });
        assert_eq!(
            apu.get(apu.put),
            0,
            "the request is first seen on a get cycle"
        );
        assert_eq!(apu.peek() & 0x10, 0x10, "a byte is outstanding");
        assert_eq!(feed(&mut apu, 0x00), 0xFFC0, "$C000 + $FF * 64");
        assert_eq!(apu.peek() & 0x10, 0, "one byte was the whole sample");
        assert_eq!(apu.peek() & DMC_FLAG, 0, "and no interrupt was asked for");
    }

    // A sample of seventeen bytes from $FFC0 runs off the top of memory
    // and carries on at $8000.
    let mut apu = Apu::boot(&design);
    apu.write(0x10, 0x8F);
    apu.write(0x12, 0xFF);
    apu.write(0x13, 0x04);
    apu.write(0x15, 0x10);
    let mut addresses = Vec::new();
    let mut gaps = Vec::new();
    let mut puts = Vec::new();
    for _ in 0..65 {
        let before = apu.cycles;
        until_request(&mut apu, 5000);
        gaps.push(apu.cycles - before);
        puts.push(apu.get(apu.put));
        assert_eq!(
            apu.peek() & DMC_FLAG,
            0,
            "no interrupt before the last byte"
        );
        addresses.push(feed(&mut apu, 0xAA));
    }
    assert_eq!(addresses[0], 0xFFC0);
    assert_eq!(addresses[63], 0xFFFF);
    assert_eq!(addresses[64], 0x8000, "the address counter wraps to $8000");
    // Once the output unit is taking a byte every eight of its clocks,
    // refills are 8 * 54 cycles apart and are asked for on a put cycle.
    assert!(
        gaps[3..].iter().all(|&gap| gap == 431),
        "refills were {:?} apart",
        &gaps[3..8]
    );
    assert!(
        puts[3..].iter().all(|&put| put == 1),
        "a refill is asked for on a put cycle"
    );
    assert_eq!(apu.peek() & 0x10, 0, "65 bytes were the whole sample");
    assert_eq!(apu.peek() & DMC_FLAG, DMC_FLAG, "and the interrupt says so");
    assert_eq!(apu.get(apu.irq), 1);
    apu.write(0x15, 0x00);
    assert_eq!(
        apu.peek() & DMC_FLAG,
        0,
        "any write to $4015 acknowledges it"
    );

    // Looping, the same sample starts again from the top and never
    // interrupts.
    let mut apu = Apu::boot(&design);
    apu.write(0x10, 0xCF);
    apu.write(0x12, 0x00);
    apu.write(0x13, 0x00);
    apu.write(0x15, 0x10);
    for _ in 0..5 {
        until_request(&mut apu, 5000);
        assert_eq!(
            feed(&mut apu, 0x55),
            0xC000,
            "a one-byte loop reads one address"
        );
        assert_eq!(apu.peek() & 0x90, 0x10, "still playing, and no interrupt");
    }

    // The one thing checked about the sound: the sample channel's
    // level reaches the output. (Silence is not zero: the triangle
    // rests at the top of its wave.)
    let mut apu = Apu::boot(&design);
    let quiet = apu.get(apu.pcm);
    apu.write(0x11, 0x7F);
    assert!(apu.get(apu.pcm) > quiet, "the level register is mixed in");
}

/// Save the whole block mid-flight, run on, restore the save, and run the
/// same cycles again: the state `ss_o` must retrace itself exactly.
///
/// This checks every bit named in `ss_o`/`ss_i` is both captured and
/// reloaded, and that the capture and restore lists pack identically — a
/// dropped or mis-packed bit shows as a divergence on the first compared
/// cycle (the restored state would already differ from the save). It
/// would NOT catch a true flip-flop left out of `ss_o` entirely, unless
/// that flop feeds one that is in it; the block's state inventory was
/// built to be exhaustive for exactly that reason. Running the
/// continuation free (no register writes) is what makes it sharp: the
/// noise LFSR, the frame counter, the sweep/envelope dividers and every
/// timer keep evolving, so one wrong bit diverges within a few cycles.
#[test]
fn a_saved_state_restores_and_the_block_retraces_itself() {
    let design = design();
    let mut apu = Apu::boot(&design);

    // Drive the block into a rich, mid-flight state: every channel
    // enabled and set up, the DMC started, then thousands of cycles so
    // the counters, the LFSR, the envelopes and the sweep are all partway
    // through.
    for (reg, value) in [
        (0x15, 0x1F),
        (0x00, 0xBF),
        (0x01, 0x8A),
        (0x02, 0x55),
        (0x03, 0x02),
        (0x04, 0x7A),
        (0x06, 0xAA),
        (0x07, 0x05),
        (0x08, 0xC5),
        (0x0A, 0x33),
        (0x0B, 0x01),
        (0x0C, 0x3A),
        (0x0E, 0x05),
        (0x0F, 0x08),
        (0x10, 0x0F),
        (0x11, 0x40),
        (0x12, 0x40),
        (0x13, 0x10),
        (0x17, 0x00),
    ] {
        apu.write(reg, value);
    }
    apu.run(5000);

    // The setup must have moved the block off its reset state, or the
    // test would pass vacuously.
    let snapshot = apu.state();
    let reset_state = Apu::boot(&design).state();
    assert_ne!(
        snapshot, reset_state,
        "setup left the block at reset; the round-trip would be vacuous"
    );

    // Ground truth: the state each cycle for a while from the save point.
    let ground: Vec<Logic> = (0..2000)
        .map(|_| {
            apu.step();
            apu.state()
        })
        .collect();

    // Restore the save and replay the same cycles.
    apu.restore(&snapshot);
    assert_eq!(
        apu.state(),
        snapshot,
        "restore did not reproduce the saved state"
    );
    let replay: Vec<Logic> = (0..2000)
        .map(|_| {
            apu.step();
            apu.state()
        })
        .collect();

    assert_eq!(
        ground, replay,
        "the restored block did not retrace its state"
    );
}
