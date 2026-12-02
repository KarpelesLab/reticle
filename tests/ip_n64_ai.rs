//! `ip/audio/n64_ai`, the Nintendo 64's Audio Interface, in simulation.
//!
//! The block alone on the compiled simulator, its video clock enabled
//! every cycle, reading its samples through a model of an `n64_rdram`
//! port whose memory is a function of the address where nothing was
//! written, so every sample is different and one read from the wrong
//! place shows.
//!
//! | Test | What it proves |
//! |------|----------------|
//! | `a_buffer_plays_at_the_rate_dacrate_sets` | every sample of a buffer, left and right, in order, one every AI_DACRATE + 1 video clocks; BUSY, the bytes remaining, and the interrupt at the buffer's start |
//! | `one_buffer_waits_while_one_plays` | FULL, a third buffer dropped, the second starting where the first ends with no sample lost or repeated, the interrupt at each start |
//! | `nothing_plays_until_the_dma_is_enabled` | AI_CONTROL, and a buffer given before it |
//! | `the_registers_read_as_the_wiki_says` | the write-only registers reading as AI_LENGTH, AI_STATUS's fixed bits, the mirror, a length of zero |
//!
//! **What these would and would not catch.** A sample from the wrong
//! address, the two channels exchanged, a wrong rate, a buffer lost or
//! played twice, an interrupt at a buffer's end instead of its start.
//! They would not catch a misreading of the wiki's page shared with the
//! RTL, and they do not look at what the block says it does not do: the
//! serial DAC's clocks and the part's delayed carry.

#![cfg(all(feature = "verilog", feature = "sim"))]

mod n64_asm;
mod n64_bench;
mod sdram_model;

use std::sync::OnceLock;

use reticle::ir::Design;

use n64_bench::unit::Unit;

fn design() -> &'static Design {
    static DESIGN: OnceLock<Design> = OnceLock::new();
    DESIGN.get_or_init(|| {
        n64_bench::elaborate_top(&n64_bench::package("ip/audio/n64_ai"), "n64_ai", &[])
    })
}

const DRAM_ADDR: u32 = 0x00;
const LENGTH: u32 = 0x04;
const CONTROL: u32 = 0x08;
const STATUS: u32 = 0x0C;
const DACRATE: u32 = 0x10;
const BITRATE: u32 = 0x14;

const FULL: u32 = 0x8000_0001;
const BUSY: u32 = 0x4000_0000;
const ENABLED: u32 = 0x0200_0000;
/// The two bits of AI_STATUS the wiki's table gives as always one.
const ONES: u32 = 0x0110_0000;

fn ai(seed: u64) -> (Unit<'static>, usize) {
    let mut ai = Unit::new(design(), seed);
    ai.set("vclk_en", 1);
    let samples = ai.watch("aud_valid", &["aud_l", "aud_r"]);
    (ai, samples)
}

/// The stereo samples of `bytes` bytes at `addr`, as memory has them.
fn in_memory(ai: &Unit<'_>, addr: u32, bytes: u32) -> Vec<[u64; 2]> {
    (0..bytes / 4)
        .map(|i| {
            let at = addr + 4 * i;
            let word =
                |o: u32| u64::from(ai.ram_byte(at + o)) << 8 | u64::from(ai.ram_byte(at + o + 1));
            [word(0), word(2)]
        })
        .collect()
}

/// Every sample given so far, with the cycle it was given in.
fn given(ai: &Unit<'_>, watch: usize) -> Vec<(u64, [u64; 2])> {
    ai.log
        .iter()
        .filter(|e| e.1 == watch)
        .map(|e| (e.0, [e.2[0], e.2[1]]))
        .collect()
}

fn wait_idle(ai: &mut Unit<'_>) {
    for _ in 0..200_000 {
        if ai.read_reg(STATUS) & BUSY == 0 {
            return;
        }
        ai.run(16);
    }
    panic!("the buffer never ended");
}

#[test]
fn a_buffer_plays_at_the_rate_dacrate_sets() {
    let (mut ai, samples) = ai(1);
    let addr = 0x0012_3458;
    // "The sample rate is the Video clock, divided by one more than this
    // number": forty clocks a sample.
    ai.write_reg(DACRATE, 39);
    ai.write_reg(BITRATE, 9);
    ai.write_reg(CONTROL, 1);
    ai.write_reg(DRAM_ADDR, addr);
    assert_eq!(ai.get("irq"), 0);
    ai.write_reg(LENGTH, 256);
    // "the AI IRQ is triggered when a DMA transfer starts, not when it
    // ends".
    assert_eq!(ai.get("irq"), 1);
    assert_eq!(ai.read_reg(STATUS), BUSY | ENABLED | ONES);
    ai.write_reg(STATUS, 0);
    assert_eq!(ai.get("irq"), 0);
    // "Reads return the number of bytes remaining".
    let left = ai.read_reg(LENGTH);
    assert!(
        left <= 256 && left > 240 && left % 4 == 0,
        "{left} bytes left"
    );
    wait_idle(&mut ai);
    assert_eq!(ai.read_reg(LENGTH), 0);
    assert_eq!(ai.read_reg(STATUS), ENABLED | ONES);
    assert_eq!(ai.get("irq"), 0, "an interrupt at the buffer's end");

    let got = given(&ai, samples);
    let want = in_memory(&ai, addr, 256);
    let values: Vec<[u64; 2]> = got.iter().map(|g| g.1).collect();
    assert_eq!(values, want, "sixty-four samples, left then right");
    // One every forty clocks. The memory answers when it likes, so a
    // sample may be given a few cycles late; the lateness does not add
    // up, so over sixty-four samples a period one clock wrong shows.
    let first = got[0].0;
    for (i, (cycle, _)) in got.iter().enumerate() {
        let due = first + 40 * i as u64;
        assert!(
            cycle + 16 >= due && *cycle <= due + 16,
            "sample {i} at cycle {cycle}, due at {due}"
        );
    }
    // Two words a sample, and nothing else read.
    assert_eq!(ai.bursts.len(), 64);
    assert!(ai.bursts.iter().all(|b| !b.0 && b.2 == 2));
    ai.check();
}

#[test]
fn one_buffer_waits_while_one_plays() {
    let (mut ai, samples) = ai(2);
    let (a, b, c) = (0x0001_0000, 0x0030_0100, 0x0005_0000);
    ai.write_reg(DACRATE, 29);
    ai.write_reg(CONTROL, 1);
    ai.write_reg(DRAM_ADDR, a);
    ai.write_reg(LENGTH, 40);
    ai.write_reg(STATUS, 0);
    // "it is possible to enqueue a second buffer while the first one is
    // playing back".
    ai.write_reg(DRAM_ADDR, b);
    ai.write_reg(LENGTH, 24);
    assert_eq!(ai.read_reg(STATUS), FULL | BUSY | ENABLED | ONES);
    assert_eq!(ai.get("irq"), 0, "the waiting buffer has not started");
    // A third has nowhere to wait.
    ai.write_reg(DRAM_ADDR, c);
    ai.write_reg(LENGTH, 400);
    // The second starts when the first ends: FULL drops and the
    // interrupt rises together.
    let mut started = None;
    for _ in 0..20_000 {
        if ai.get("irq") == 1 {
            started = Some(given(&ai, samples).len());
            break;
        }
        ai.clock();
    }
    let started = started.expect("the second buffer never started");
    assert!(
        (9..=10).contains(&started),
        "it started after {started} samples"
    );
    assert_eq!(ai.read_reg(STATUS), BUSY | ENABLED | ONES);
    let left = ai.read_reg(LENGTH);
    assert!((16..=24).contains(&left), "{left} bytes left of the second");
    wait_idle(&mut ai);
    ai.run(200);

    let values: Vec<[u64; 2]> = given(&ai, samples).iter().map(|g| g.1).collect();
    let mut want = in_memory(&ai, a, 40);
    want.extend(in_memory(&ai, b, 24));
    assert_eq!(
        values, want,
        "the first buffer, then the second, and no third"
    );
    ai.check();
}

#[test]
fn nothing_plays_until_the_dma_is_enabled() {
    let (mut ai, samples) = ai(3);
    ai.write_reg(DACRATE, 19);
    ai.write_reg(DRAM_ADDR, 0x2000);
    ai.write_reg(LENGTH, 16);
    ai.run(2_000);
    assert!(given(&ai, samples).is_empty(), "it played while disabled");
    assert!(ai.bursts.is_empty());
    assert_eq!(ai.read_reg(STATUS), BUSY | ONES, "the buffer is held");
    assert_eq!(ai.read_reg(LENGTH), 16);
    ai.write_reg(CONTROL, 1);
    wait_idle(&mut ai);
    let values: Vec<[u64; 2]> = given(&ai, samples).iter().map(|g| g.1).collect();
    assert_eq!(values, in_memory(&ai, 0x2000, 16));
    // Disabled again, the outputs hold the last sample and nothing
    // strobes.
    ai.write_reg(CONTROL, 0);
    ai.write_reg(LENGTH, 16);
    ai.run(2_000);
    assert_eq!(given(&ai, samples).len(), 4);
    assert_eq!(ai.get("aud_l"), values[3][0]);
    assert_eq!(ai.get("aud_r"), values[3][1]);
    ai.check();
}

#[test]
fn the_registers_read_as_the_wiki_says() {
    let (mut ai, _) = ai(4);
    assert_eq!(ai.read_reg(STATUS), ONES);
    // "The register is write-only. Reading it returns a mirror of
    // AI_LENGTH", of the address, the control, the rate and the bit
    // rate.
    ai.write_reg(DRAM_ADDR, 0x00FF_FFFF);
    ai.write_reg(DACRATE, 0x3FFF);
    ai.write_reg(BITRATE, 0xF);
    // The length's low three bits are not held: 0x3FFFF gives 0x3FFF8.
    ai.write_reg(LENGTH, 0xFFFF_FFFF);
    for offset in [DRAM_ADDR, LENGTH, CONTROL, DACRATE, BITRATE, 0x20 + LENGTH] {
        assert_eq!(ai.read_reg(offset), 0x3_FFF8, "register {offset:#x}");
    }
    assert_eq!(ai.read_reg(0x20 + STATUS), BUSY | ONES, "the mirror");
    // A write of AI_STATUS acknowledges the interrupt and changes
    // nothing else.
    assert_eq!(ai.get("irq"), 1);
    ai.write_reg(STATUS, 0xFFFF_FFFF);
    assert_eq!(ai.get("irq"), 0);
    assert_eq!(ai.read_reg(STATUS), BUSY | ONES);
    // A length of zero gives no buffer: nothing waits behind the one
    // held.
    ai.write_reg(LENGTH, 7);
    assert_eq!(ai.read_reg(STATUS) & FULL, 0);
    ai.check();
}
