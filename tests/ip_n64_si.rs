//! `ip/bus/n64_si`, the Nintendo 64's Serial Interface with the PIF's
//! RAM and one controller, in simulation.
//!
//! The block alone on the compiled simulator, with a model of an
//! `n64_rdram` port for its two copies and its PIF RAM port and pad
//! wires driven here. Every expected byte is a sentence of the n64brew
//! wiki's PIF-NUS, Serial Interface or Joybus Protocol page, quoted
//! beside it.
//!
//! | Test | What it proves |
//! |------|----------------|
//! | `pif_ram_reads_back_and_a_write_interrupts` | the sixteen words, big-endian, and the interrupt a direct write raises |
//! | `a_frame_is_executed_when_the_ram_is_read_back` | a frame of five channels copied in from RDRAM, announced, executed on the copy back: the controller's state and identity, the error bits of an absent device and of a short answer, an unknown command, the skip bit, the bytes left alone |
//! | `escapes_move_through_the_channels` | 00, FD, FF and FE, and a handshake that does not fit the RAM |
//! | `the_pad_wires_are_the_controllers_bits` | each button's place, the stick's two bytes, L + R + Start as RST, and a controller unplugged between two reads of one frame |
//! | `the_command_byte_is_acted_on_and_cleared` | 10, 20, 40, 08 while booting and 08 after, by direct write and by copy |
//! | `the_registers_and_an_overlapping_copy` | SI_DRAM_ADDR, the busy bit, DMA error, the address after a copy |
//!
//! **What these would and would not catch.** A byte of a frame in the
//! wrong place, a button on the wrong bit, an error bit missing or
//! spurious, a command bit not cleared. They would not catch a
//! misreading of the wiki shared with the RTL, and they cannot say
//! anything about the wire: there is none, so no timing, no stop bit
//! and no order of channels is tested or exists.

#![cfg(all(feature = "verilog", feature = "sim"))]

mod n64_asm;
mod n64_bench;
mod sdram_model;

use std::sync::OnceLock;

use reticle::ir::Design;
use reticle::logic::Logic;
use reticle::sim::NetHandle;

use n64_bench::unit::Unit;

fn design() -> &'static Design {
    static DESIGN: OnceLock<Design> = OnceLock::new();
    DESIGN.get_or_init(|| {
        n64_bench::elaborate_top(&n64_bench::package("ip/bus/n64_si"), "n64_si", &[])
    })
}

/// The same block with the save-state ports built (`SS_ENABLE` on). In
/// simulation the parameter costs nothing; the functional tests above
/// elaborate it off, so both shapes are exercised.
fn ss_design() -> &'static Design {
    static DESIGN: OnceLock<Design> = OnceLock::new();
    DESIGN.get_or_init(|| {
        n64_bench::elaborate_top(
            &n64_bench::package("ip/bus/n64_si"),
            "n64_si",
            &[("SS_ENABLE", "1".to_owned())],
        )
    })
}

/// The block with one optional joybus device parameter set, for the
/// EEPROM, RTC and second-controller tests. Each variant is elaborated
/// once and cached.
fn with_param(name: &'static str, value: &'static str) -> &'static Design {
    use std::collections::HashMap;
    use std::sync::Mutex;
    static CACHE: OnceLock<Mutex<HashMap<(&str, &str), &'static Design>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut map = cache.lock().expect("lock");
    map.entry((name, value)).or_insert_with(|| {
        let design = n64_bench::elaborate_top(
            &n64_bench::package("ip/bus/n64_si"),
            "n64_si",
            &[(name, value.to_owned())],
        );
        Box::leak(Box::new(design))
    })
}

/// Like [`with_param`] but for a feature that needs more than one parameter
/// set at once (the watchdog wants its enable and a shortened timeout).
/// Keyed by a label so each distinct configuration is elaborated once.
fn with_params(label: &'static str, params: &[(&'static str, &'static str)]) -> &'static Design {
    use std::collections::HashMap;
    use std::sync::Mutex;
    static CACHE: OnceLock<Mutex<HashMap<&str, &'static Design>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut map = cache.lock().expect("lock");
    map.entry(label).or_insert_with(|| {
        let owned: Vec<(&str, String)> =
            params.iter().map(|(n, v)| (*n, (*v).to_owned())).collect();
        let design =
            n64_bench::elaborate_top(&n64_bench::package("ip/bus/n64_si"), "n64_si", &owned);
        Box::leak(Box::new(design))
    })
}

const DRAM_ADDR: u32 = 0x00;
const RD64B: u32 = 0x04;
const WR64B: u32 = 0x10;
const STATUS: u32 = 0x18;

/// One word of PIF RAM through the processor's port.
fn pif(si: &mut Unit<'_>, we: bool, word: u32, value: u32) -> u32 {
    si.set("pif_req", 1);
    si.set("pif_we", u64::from(we));
    si.set("pif_addr", u64::from(word));
    si.set("pif_wdata", u64::from(value));
    for _ in 0..20 {
        if si.get("pif_ready") == 1 {
            let read = u32::try_from(si.get("pif_rdata")).expect("a word");
            si.clock();
            si.set("pif_req", 0);
            si.clock();
            return read;
        }
        si.clock();
    }
    panic!("PIF RAM word {word} was never answered");
}

/// All of PIF RAM, read a word at a time.
fn pif_ram(si: &mut Unit<'_>) -> Vec<u8> {
    (0..16)
        .flat_map(|w| pif(si, false, w, 0).to_be_bytes())
        .collect()
}

fn wait_dma(si: &mut Unit<'_>) {
    for _ in 0..20_000 {
        if si.read_reg(STATUS) & 1 == 0 {
            return;
        }
    }
    panic!("the copy never ended");
}

/// Copies `ram` (64 bytes) into PIF RAM from RDRAM at `addr`.
fn copy_in(si: &mut Unit<'_>, addr: u32, ram: &[u8]) {
    assert_eq!(ram.len(), 64);
    for (i, byte) in ram.iter().enumerate() {
        si.ram
            .insert(addr + u32::try_from(i).expect("small"), *byte);
    }
    si.write_reg(DRAM_ADDR, addr);
    si.write_reg(WR64B, 0x7C0);
    wait_dma(si);
}

/// Copies PIF RAM out to RDRAM at `addr` and returns the 64 bytes.
fn copy_out(si: &mut Unit<'_>, addr: u32) -> Vec<u8> {
    si.write_reg(DRAM_ADDR, addr);
    si.write_reg(RD64B, 0x7C0);
    wait_dma(si);
    (0..64).map(|i| si.ram_byte(addr + i)).collect()
}

/// A frame: `bytes` from offset 0, FF to offset 62, and the command
/// byte 01 that announces it.
fn frame(bytes: &[u8]) -> Vec<u8> {
    let mut ram = vec![0xFF; 64];
    ram[..bytes.len()].copy_from_slice(bytes);
    ram[63] = 0x01;
    ram
}

#[test]
fn pif_ram_reads_back_and_a_write_interrupts() {
    let mut si = Unit::new(design(), 1);
    for word in 0..15u32 {
        pif(&mut si, true, word, 0x0102_0304u32.wrapping_mul(word + 7));
    }
    // "Direct writes to the memory mapped areas cause interrupts on the
    // VR4300, exactly like DMA transfers."
    assert_eq!(si.get("irq"), 1);
    assert_eq!(si.read_reg(STATUS), 0x1000);
    // "Writing any value to SI_STATUS acknowledges the interrupt."
    si.write_reg(STATUS, 0);
    assert_eq!(si.read_reg(STATUS), 0);
    for word in 0..15u32 {
        assert_eq!(
            pif(&mut si, false, word, 0),
            0x0102_0304u32.wrapping_mul(word + 7),
            "word {word}"
        );
    }
    assert_eq!(si.get("irq"), 0, "a read interrupted");
    // Big-endian: byte 0 of the RAM is the top of word 0, and a copy
    // out says so.
    pif(&mut si, true, 0, 0xAABB_CCDD);
    let out = copy_out(&mut si, 0x4000);
    assert_eq!(out[..4], [0xAA, 0xBB, 0xCC, 0xDD]);
    si.check();
}

#[test]
fn a_frame_is_executed_when_the_ram_is_read_back() {
    let mut si = Unit::new(design(), 2);
    si.set("pad_present", 1);
    si.set("pad_buttons", 0x9041); // A, Start, C-right, bit 6
    si.set("pad_x", 0x7F);
    si.set("pad_y", 0x80);
    // Channel 0: the controller's state. "the 'Info' command (0x00) is
    // made by transmitting only one byte ... and receiving three":
    // channel 1 asks that of nothing. Channels 2 to 4: an unknown
    // command to nothing, a skipped handshake, and the end.
    let sent = frame(&[
        0x01, 0x04, 0x01, 0xEE, 0xEE, 0xEE, 0xEE, // channel 0
        0x01, 0x03, 0x00, 0xDD, 0xDD, 0xDD, // channel 1
        0x02, 0x01, 0x02, 0x33, 0xCC, // channel 2
        0x81, 0x02, 0x00, 0xBB, 0xBB, // channel 3, skip bit
        0xFE,
    ]);
    copy_in(&mut si, 0x1000, &sent);
    assert_eq!(si.get("irq"), 1, "the copy in ended");
    si.write_reg(STATUS, 0);
    // "After the parsing is done, bit 0x01 in the command byte is
    // turned off", and nothing has been executed yet.
    let mut held = sent.clone();
    held[63] = 0;
    assert_eq!(pif_ram(&mut si), held);

    let out = copy_out(&mut si, 0x2000);
    assert_eq!(si.get("irq"), 1, "the copy out ended");
    let mut want = held.clone();
    // The state: A and Start in byte 0, C-right in byte 1 (bit 6 of
    // the wires is no button), then X and Y.
    want[3..7].copy_from_slice(&[0x90, 0x01, 0x7F, 0x80]);
    // "No device: This bit is set if ... no device appears to be
    // connected to the joybus channel", and the bytes are left alone.
    want[8] = 0x83;
    want[14] = 0x81;
    // The skipped handshake is untouched, RX byte included.
    assert_eq!(out, want);
    // And PIF RAM itself holds the answers.
    assert_eq!(pif_ram(&mut si), want);

    // "It is perfectly valid to write a new frame to PIF-RAM once, and
    // then execute it multiple times": the pad moves, the frame is not
    // written again.
    si.set("pad_buttons", 0x0020); // L
    si.set("pad_x", 0x01);
    si.set("pad_y", 0xFE);
    let out = copy_out(&mut si, 0x3000);
    assert_eq!(out[3..7], [0x00, 0x20, 0x01, 0xFE]);
    assert_eq!(out[1], 0x04, "the RX byte's error bits are clear");
    si.check();
}

#[test]
fn escapes_move_through_the_channels() {
    let mut si = Unit::new(design(), 3);
    si.set("pad_present", 1);
    si.set("pad_buttons", 0x4000); // B
    // 00 skips channel 0, so the state is asked of channel 1, where
    // nothing is; FF is nothing at all.
    let sent = frame(&[
        0xFF, 0x00, 0xFF, 0x01, 0x04, 0x01, 0xEE, 0xEE, 0xEE, 0xEE, 0xFE,
    ]);
    copy_in(&mut si, 0x1000, &sent);
    let out = copy_out(&mut si, 0x2000);
    assert_eq!(out[4], 0x84, "channel 1 has no device");
    assert_eq!(out[6..10], [0xEE; 4]);
    // FD takes a channel as 00 does.
    let sent = frame(&[0xFD, 0x01, 0x04, 0x01, 0xEE, 0xEE, 0xEE, 0xEE, 0xFE]);
    copy_in(&mut si, 0x1000, &sent);
    let out = copy_out(&mut si, 0x2000);
    assert_eq!(out[2], 0x84);
    // FE ends the frame: the handshake after it is not run.
    let sent = frame(&[0xFE, 0x01, 0x04, 0x01, 0xEE, 0xEE, 0xEE, 0xEE]);
    copy_in(&mut si, 0x1000, &sent);
    let out = copy_out(&mut si, 0x2000);
    assert_eq!(out[..8], sent[..8]);
    // With none of them the same handshake is channel 0's and is
    // answered.
    let sent = frame(&[0x01, 0x04, 0x01, 0xEE, 0xEE, 0xEE, 0xEE, 0xFE]);
    copy_in(&mut si, 0x1000, &sent);
    let out = copy_out(&mut si, 0x2000);
    assert_eq!(out[..7], [0x01, 0x04, 0x01, 0x40, 0x00, 0x00, 0x00]);
    // "If a handshake does not fully fit in PIF-RAM, parsing is aborted
    // and the last incomplete handshake is ignored": one at byte 59
    // that would end at byte 65.
    let mut sent = frame(&[]);
    sent[59..63].copy_from_slice(&[0x01, 0x04, 0x01, 0xEE]);
    copy_in(&mut si, 0x1000, &sent);
    let out = copy_out(&mut si, 0x2000);
    let mut want = sent.clone();
    want[63] = 0;
    assert_eq!(out, want);
    // One that ends exactly at the RAM's end fits, command byte and
    // all: the wiki does not say the last byte is spared, and it is
    // not.
    let mut sent = frame(&[]);
    sent[57..60].copy_from_slice(&[0x01, 0x04, 0x01]);
    copy_in(&mut si, 0x1000, &sent);
    let out = copy_out(&mut si, 0x2000);
    assert_eq!(out[58], 0x04);
    assert_eq!(out[60..64], [0x40, 0x00, 0x00, 0x00]);
    si.check();
}

#[test]
fn the_pad_wires_are_the_controllers_bits() {
    let mut si = Unit::new(design(), 4);
    si.set("pad_present", 1);
    // Info, then state, on channel 0: two handshakes cannot share a
    // channel, so two frames.
    copy_in(
        &mut si,
        0x1000,
        &frame(&[0x01, 0x03, 0x00, 0xEE, 0xEE, 0xEE, 0xFE]),
    );
    let out = copy_out(&mut si, 0x2000);
    // "0x0500 ... Controller", and a third byte of 2: "an accessory is
    // currently not inserted".
    assert_eq!(out[..6], [0x01, 0x03, 0x00, 0x05, 0x00, 0x02]);
    // FF, "Reset & Info", answers the same.
    copy_in(
        &mut si,
        0x1000,
        &frame(&[0x01, 0x03, 0xFF, 0xEE, 0xEE, 0xEE, 0xFE]),
    );
    assert_eq!(copy_out(&mut si, 0x2000)[3..6], [0x05, 0x00, 0x02]);
    // Asked for four bytes of a three-byte answer: "Timeout: ... when
    // the handshake instructed the PIF to receive more bytes than those
    // actually sent back by the device".
    copy_in(
        &mut si,
        0x1000,
        &frame(&[0x01, 0x04, 0x00, 0xEE, 0xEE, 0xEE, 0xEE, 0xFE]),
    );
    assert_eq!(
        copy_out(&mut si, 0x2000)[..7],
        [0x01, 0x44, 0x00, 0x05, 0x00, 0x02, 0xEE]
    );
    // A command a standard controller does not have gets no answer.
    copy_in(&mut si, 0x1000, &frame(&[0x01, 0x01, 0x02, 0xEE, 0xFE]));
    assert_eq!(copy_out(&mut si, 0x2000)[..4], [0x01, 0x41, 0x02, 0xEE]);

    // The state, a wire at a time. The diagram on the wiki's Joybus
    // page orders the bits A B Z S dU dD dL dR, RST - LT RT cU cD cL cR.
    copy_in(
        &mut si,
        0x1000,
        &frame(&[0x01, 0x04, 0x01, 0, 0, 0, 0, 0xFE]),
    );
    for bit in 0..16u32 {
        si.set("pad_buttons", 1 << bit);
        let out = copy_out(&mut si, 0x2000);
        let got = u32::from(out[3]) << 8 | u32::from(out[4]);
        // Bits 7 and 6 are RST and nothing: no wire sets them.
        let want = if bit == 7 || bit == 6 { 0 } else { 1 << bit };
        assert_eq!(got, want, "wire {bit}");
    }
    // "If LT, RT, and Start are pressed, RST is One, Start becomes
    // Zero".
    si.set("pad_buttons", 0x1030 | 0x8000);
    let out = copy_out(&mut si, 0x2000);
    assert_eq!(out[3..5], [0x80, 0xB0]);
    // The stick: "a Two's Complement byte" each, X then Y.
    si.set("pad_buttons", 0);
    for (x, y) in [(0x00u8, 0x00u8), (0x50, 0xB0), (0x80, 0x7F), (0xFF, 0x01)] {
        si.set("pad_x", u64::from(x));
        si.set("pad_y", u64::from(y));
        let out = copy_out(&mut si, 0x2000);
        assert_eq!(out[3..7], [0, 0, x, y]);
    }
    // Unplugged, the same frame says so, and plugged in again it
    // answers again: the error bits are "reset by the PIF firmware at
    // the beginning of the execution phase".
    si.set("pad_present", 0);
    assert_eq!(copy_out(&mut si, 0x2000)[1], 0x84);
    si.set("pad_present", 1);
    assert_eq!(copy_out(&mut si, 0x2000)[1], 0x04);
    si.check();
}

#[test]
fn the_command_byte_is_acted_on_and_cleared() {
    let mut si = Unit::new(design(), 5);
    let command = |si: &mut Unit<'_>| pif(si, false, 15, 0) & 0xFF;
    // 0x10, "ROM lockout".
    assert_eq!(si.get("rom_lock"), 0);
    pif(&mut si, true, 15, 0x10);
    assert_eq!(si.get("rom_lock"), 1);
    assert_eq!(command(&mut si), 0);
    // 0x20: "it sets bit 0x80 in the command byte to notify the CPU
    // that the command has finished".
    pif(&mut si, true, 15, 0x20);
    assert_eq!(command(&mut si), 0x80);
    // 0x40: the checksum is run, and there is nobody to fail it.
    pif(&mut si, true, 15, 0x40);
    assert_eq!(command(&mut si), 0);
    // 0x08, "Terminate boot process", by a copy this time; after it
    // the same bit is a flag of the joybus frame and is left where it
    // was put.
    let mut ram = vec![0u8; 64];
    ram[63] = 0x08;
    copy_in(&mut si, 0x1000, &ram);
    assert_eq!(command(&mut si), 0);
    copy_in(&mut si, 0x1000, &ram);
    assert_eq!(command(&mut si), 0x08);
    // And the boot's bits mean nothing once it is over.
    pif(&mut si, true, 15, 0x20);
    assert_eq!(command(&mut si), 0x20);
    assert_eq!(si.get("rom_lock"), 1, "the lock does not come off");
    // 0x02, the CIC's challenge, is not built: left set, not answered.
    pif(&mut si, true, 15, 0x02);
    assert_eq!(command(&mut si), 0x02);
    si.check();
}

#[test]
fn the_registers_and_an_overlapping_copy() {
    let mut si = Unit::new(design(), 6);
    assert_eq!(si.read_reg(DRAM_ADDR), 0);
    assert_eq!(si.read_reg(STATUS), 0);
    si.write_reg(DRAM_ADDR, 0xFFFF_FFFF);
    assert_eq!(si.read_reg(DRAM_ADDR), 0x00FF_FFFF);
    // A copy with no frame announced is the RAM as it stands, and
    // "at the end of the transfer, it points to the last word in RDRAM
    // that was written to".
    // (The last byte is left zero: it is the command byte, and this
    // test is not about what the PIF does with one.)
    let held = |word: u32| (0x1111_1111 * word) & if word == 15 { !0xFF } else { !0 };
    for word in 0..16u32 {
        pif(&mut si, true, word, held(word));
    }
    si.write_reg(STATUS, 0);
    si.write_reg(DRAM_ADDR, 0x0007_1234);
    si.write_reg(RD64B, 0);
    assert_eq!(si.read_reg(STATUS) & 1, 1, "DMA busy");
    // "DMA_ERROR: Set when overlapping DMA requests occur".
    si.write_reg(WR64B, 0);
    assert_eq!(si.read_reg(STATUS) & 8, 8);
    wait_dma(&mut si);
    assert_eq!(
        si.read_reg(STATUS),
        0x1008,
        "the interrupt, and the error stays"
    );
    assert_eq!(si.read_reg(DRAM_ADDR), 0x0007_1234 + 60);
    for i in 0..64u32 {
        let want = held(i / 4).to_be_bytes()[(i % 4) as usize];
        assert_eq!(si.ram_byte(0x0007_1234 + i), want, "byte {i}");
    }
    // Thirty-two words went out one to a burst, and the overlapped copy
    // never ran.
    assert_eq!(si.bursts.len(), 32);
    assert!(si.bursts.iter().all(|b| b.0 && b.2 == 1));
    si.check();
}

// ---------------------------------------------------------------------------
// The optional joybus devices: a second controller, the EEPROM, the RTC.
//
// Each is reached through the same copy-in / announce / copy-out path as
// the first controller, on its own channel. A frame addresses a channel
// by skipping the ones before it with 0x00. A handshake in PIF-RAM is
// `[TX][RX][TX bytes...][RX bytes...]`; the device's answer overwrites
// the RX bytes, which the copy-out brings back.
// ---------------------------------------------------------------------------

/// Copies `ram` into PIF RAM (which announces the frame), executes it on
/// the copy-out, and returns the 64 bytes that came back.
fn exec_frame(si: &mut Unit<'_>, ram: &[u8]) -> Vec<u8> {
    copy_in(si, 0x1000, ram);
    si.write_reg(STATUS, 0);
    copy_out(si, 0x2000)
}

/// A frame that skips channels 0..`ch` and runs `handshake` on channel
/// `ch`, ending with 0xFE.
fn channel_frame(ch: usize, handshake: &[u8]) -> Vec<u8> {
    let mut v = vec![0x00u8; ch]; // one 0x00 skips one channel
    v.extend_from_slice(handshake);
    v.push(0xFE);
    frame(&v)
}

#[test]
fn a_second_controller_answers_on_channel_1() {
    // "no second controller" is what the default leaves out; `PAD2` puts
    // a standard controller on channel 1, answering the same commands as
    // the first from its own wires.
    let mut si = Unit::new(with_param("PAD2", "1"), 10);
    si.set("pad_present", 1); // the first controller is also plugged in
    si.set("pad_buttons", 0x4002); // B and C-left (no L+R+Start combo)
    si.set("pad2_present", 1);
    si.set("pad2_buttons", 0x8001); // A and C-right
    si.set("pad2_x", 0x20);
    si.set("pad2_y", 0xE0);

    // Info on channel 1: TX 1, RX 3. The identity of a standard
    // controller is the well-known 0x05 0x00 0x02 — asserted here as a
    // fixed value independent of the RTL, not just against a model.
    let info = channel_frame(1, &[0x01, 0x03, 0x00, 0xFF, 0xFF, 0xFF]);
    let out = exec_frame(&mut si, &info);
    // Channel 0's handshake was skipped (just a 0x00), channel 1's is the
    // one at offset 1: TX at 1, RX at 2, cmd at 3, reply at 4..7.
    assert_eq!(&out[4..7], &[0x05, 0x00, 0x02], "controller 2 identity");

    // State on channel 1: TX 1, RX 4. The four state bytes are the pad2
    // wires, in the same order the first controller's are.
    let state = channel_frame(1, &[0x01, 0x04, 0x01, 0, 0, 0, 0]);
    let out = exec_frame(&mut si, &state);
    // A and C-right -> 0x80 0x01, then the stick's two bytes.
    assert_eq!(&out[4..8], &[0x80, 0x01, 0x20, 0xE0], "controller 2 state");

    // Channel 0 still answers the first controller independently from
    // its own wires: B is 0x40 in byte 0, C-left is 0x02 in byte 1.
    let state0 = channel_frame(0, &[0x01, 0x04, 0x01, 0, 0, 0, 0]);
    let out = exec_frame(&mut si, &state0);
    assert_eq!(&out[3..5], &[0x40, 0x02], "controller 1 unaffected");
    si.check();
}

/// A software model of a joybus EEPROM: 8-byte blocks, read and written
/// whole, holding what was written.
struct Eeprom {
    mem: Vec<u8>,
}

impl Eeprom {
    fn new(bytes: usize) -> Eeprom {
        Eeprom {
            mem: vec![0; bytes],
        }
    }
    fn write(&mut self, block: u8, data: &[u8; 8]) {
        let base = usize::from(block) * 8;
        self.mem[base..base + 8].copy_from_slice(data);
    }
    fn read(&self, block: u8) -> [u8; 8] {
        let base = usize::from(block) * 8;
        self.mem[base..base + 8].try_into().expect("8 bytes")
    }
}

fn eeprom_read_frame(block: u8) -> Vec<u8> {
    let mut hs = vec![0x02, 0x08, 0x04, block]; // TX=2, RX=8, cmd read, block
    hs.extend_from_slice(&[0xFF; 8]); // room for the eight bytes read
    channel_frame(4, &hs)
}

fn eeprom_write_frame(block: u8, data: &[u8; 8]) -> Vec<u8> {
    let mut hs = vec![0x0A, 0x01, 0x05, block]; // TX=10, RX=1, cmd write, block
    hs.extend_from_slice(data); // the eight data bytes
    hs.push(0xFF); // room for the status byte
    channel_frame(4, &hs)
}

/// Exercises one EEPROM size against a model: the identity word, a block
/// written and read back, several blocks independent, an unwritten block,
/// and the highest block of the part.
fn eeprom_case(param: &'static str, bytes: usize, type_byte: u8, last: u8) {
    let mut si = Unit::new(with_param("EEPROM", param), u64::from(last) + 100);
    let mut model = Eeprom::new(bytes);

    // Status (command 0x00) on channel 4: TX 1, RX 3. The identity of an
    // EEPROM is 0x00, the type (0x80 for 4K, 0xC0 for 16K), 0x00 — a
    // fixed, documented value, asserted independently of the model.
    let status = channel_frame(4, &[0x01, 0x03, 0x00, 0xFF, 0xFF, 0xFF]);
    let out = exec_frame(&mut si, &status);
    // Channels 0..3 skipped; channel 4's handshake at offset 4: TX 4,
    // RX 5, cmd 6, reply 7..10.
    assert_eq!(&out[7..10], &[0x00, type_byte, 0x00], "EEPROM identity");

    // An unwritten block reads zero (the simulator zero-inits its RAM),
    // and the model agrees.
    let out = exec_frame(&mut si, &eeprom_read_frame(0));
    assert_eq!(&out[8..16], &model.read(0), "unwritten block 0");

    // Write a block and read it back; the model is written in step.
    let data = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88];
    let out = exec_frame(&mut si, &eeprom_write_frame(0, &data));
    assert_eq!(out[16], 0x00, "write status byte");
    assert_eq!(out[5], 0x01, "no error on the RX byte of a write");
    model.write(0, &data);
    let out = exec_frame(&mut si, &eeprom_read_frame(0));
    assert_eq!(out[5], 0x08, "no error on the RX byte of a read");
    assert_eq!(&out[8..16], &model.read(0), "block 0 reads back");

    // Several blocks, including the highest one the part has, each with a
    // pattern that is a function of the block number so a crossed address
    // shows. Written first, then all read back and checked against the
    // model, so a write that landed in the wrong block is caught on read.
    let probe: [u8; 4] = [0, 1, last / 2, last];
    for &b in &probe {
        let d: [u8; 8] = core::array::from_fn(|i| {
            let i = u8::try_from(i).expect("0..8");
            b.wrapping_mul(8).wrapping_add(i).wrapping_add(1)
        });
        let out = exec_frame(&mut si, &eeprom_write_frame(b, &d));
        assert_eq!(out[16], 0x00, "write status, block {b}");
        model.write(b, &d);
    }
    for &b in &probe {
        let out = exec_frame(&mut si, &eeprom_read_frame(b));
        assert_eq!(&out[8..16], &model.read(b), "block {b} reads back");
    }
    si.check();
}

#[test]
fn eeprom_4k_holds_and_returns_its_blocks() {
    // 4 Kbit = 512 bytes = 64 eight-byte blocks (0..63); type byte 0x80.
    eeprom_case("1", 512, 0x80, 63);
}

#[test]
fn eeprom_16k_holds_and_returns_its_blocks() {
    // 16 Kbit = 2048 bytes = 256 blocks (0..255); type byte 0xC0.
    eeprom_case("2", 2048, 0xC0, 255);
}

fn rtc_read_frame(block: u8) -> Vec<u8> {
    let mut hs = vec![0x02, 0x09, 0x07, block]; // TX=2, RX=9, cmd read, block
    hs.extend_from_slice(&[0xFF; 9]); // eight data bytes and a status byte
    channel_frame(4, &hs)
}

fn rtc_write_frame(block: u8, data: &[u8; 8]) -> Vec<u8> {
    let mut hs = vec![0x0A, 0x01, 0x08, block]; // TX=10, RX=1, cmd write, block
    hs.extend_from_slice(data);
    hs.push(0xFF); // status byte room
    channel_frame(4, &hs)
}

#[test]
fn rtc_status_and_blocks_hold_what_is_written() {
    // The joybus RTC, on channel 4. The clock does NOT advance here (no
    // time source in a sans-I/O block), so each block reads back what was
    // last written to it — which is what this checks, holding it to a
    // model block-for-block.
    let mut si = Unit::new(with_param("RTC", "1"), 20);
    let mut model = [[0u8; 8]; 3];

    // Status (command 0x06): TX 1, RX 3, answering 0x00 0x10 0x00. The
    // 0x0010 identity distinguishes the RTC; it is asserted as a fixed
    // value. CAVEAT: unlike the EEPROM and controller identities, the
    // author could not cross-check this word against a second source, so
    // it shares the RTL's reading of the wiki (an author-shared oracle).
    let status = channel_frame(4, &[0x01, 0x03, 0x06, 0xFF, 0xFF, 0xFF]);
    let out = exec_frame(&mut si, &status);
    assert_eq!(&out[7..10], &[0x00, 0x10, 0x00], "RTC status/identity");

    // Each of the three blocks: written, then read back (the read returns
    // the eight data bytes and a trailing status byte of 0x00).
    for block in 0u8..3 {
        let data: [u8; 8] = core::array::from_fn(|i| {
            let i = u8::try_from(i).expect("0..8");
            block.wrapping_mul(0x10).wrapping_add(i).wrapping_add(1)
        });
        let out = exec_frame(&mut si, &rtc_write_frame(block, &data));
        assert_eq!(out[16], 0x00, "RTC write status, block {block}");
        model[usize::from(block)] = data;
    }
    for block in 0u8..3 {
        let out = exec_frame(&mut si, &rtc_read_frame(block));
        // Read handshake: reply at offset 8..16, then the status at 16.
        assert_eq!(
            &out[8..16],
            &model[usize::from(block)],
            "RTC block {block} reads back"
        );
        assert_eq!(out[16], 0x00, "RTC read status byte, block {block}");
    }
    si.check();
}

// ---------------------------------------------------------------------------
// The Controller Pak: the 32 KiB memory accessory in controller 0's slot.
//
// With `CPAK` set, the first controller reports an accessory present in its
// identity (third byte 0x01, not 0x02) and answers two more commands on
// channel 0: 0x02 reads 32 bytes from an address (plus a trailing data CRC
// byte), 0x03 writes 32 bytes (answering with that data CRC). The console
// sends a 16-bit address word whose top 11 bits are the sector and whose
// low 5 bits are a CRC it computes; the pak uses the top bits and ignores
// the CRC, which is the console's to get right. See n64brew's Joybus
// Protocol / Controller Pak documentation.
// ---------------------------------------------------------------------------

/// The 5-bit Controller Pak address CRC, from libdragon's published
/// xor-table (polynomial x^5+x^4+x^2+1). A console puts it in the low five
/// bits of the 16-bit address word. Widely attested; asserted independently
/// of the RTL — and the RTL does not even use it (it reads the top bits),
/// so this lives wholly in the test, as it does on a real console.
fn pak_addr_crc(address: u16) -> u8 {
    // One entry per address bit 5..=15; bits 0..4 are the CRC's own place.
    const T: [u16; 16] = [
        0, 0, 0, 0, 0, 0x15, 0x1F, 0x0B, 0x16, 0x19, 0x07, 0x0E, 0x1C, 0x0D, 0x1A, 0x01,
    ];
    let mut crc = 0u16;
    for i in (5..=15).rev() {
        if address & (1 << i) != 0 {
            crc ^= T[i];
        }
    }
    (crc & 0x1F) as u8
}

/// The same 5-bit CRC computed bit-serially from the polynomial, an
/// independent shape used only to cross-check [`pak_addr_crc`] over every
/// address — a table of constants against a shift register.
fn pak_addr_crc_serial(address: u16) -> u8 {
    // A straight polynomial remainder of the 16-bit address (bits 4..0
    // taken as zero — they are the CRC's own place) modulo the degree-5
    // polynomial, MSB first: every degree 15..0, reducing with 0x15 (the
    // low five bits of x^5+x^4+x^2+1) whenever a degree-5 term appears.
    let mut crc = 0u8;
    for i in (0..=15).rev() {
        let bit = if i >= 5 {
            ((address >> i) & 1) as u8
        } else {
            0
        };
        let msb = (crc >> 4) & 1;
        crc = ((crc << 1) & 0x1F) | bit;
        if msb == 1 {
            crc ^= 0x15;
        }
    }
    crc & 0x1F
}

/// The 8-bit Controller Pak data CRC (polynomial x^8+x^7+x^2+1 = 0x85),
/// MSB first over the 32 data bytes and eight zero bits of flush —
/// libdragon's `__calc_data_crc`. The pak returns it; the console checks
/// it. CAVEAT: the test and the RTL both transcribe this one published
/// algorithm, so it is an author-shared oracle, not a second measurement.
fn pak_data_crc(data: &[u8; 32]) -> u8 {
    let mut ret = 0u8;
    // The 32 data bytes, then one zero byte of flush.
    for &byte in data.iter().chain(std::iter::once(&0u8)) {
        for j in (0..8).rev() {
            let tmp = if ret & 0x80 != 0 { 0x85 } else { 0 };
            ret <<= 1;
            if byte & (1 << j) != 0 {
                ret |= 1;
            }
            ret ^= tmp;
        }
    }
    ret
}

/// The 16-bit address word the console transmits for a 32-byte sector: the
/// sector in bits 15..5, the address CRC in bits 4..0.
fn pak_addr_word(sector: u16) -> u16 {
    let base = sector << 5;
    base | u16::from(pak_addr_crc(base))
}

/// A software model of a Controller Pak: 32 KiB, read and written 32 bytes
/// at a time, holding what was written.
struct ControllerPak {
    mem: Vec<u8>,
}

impl ControllerPak {
    fn new() -> ControllerPak {
        ControllerPak {
            mem: vec![0; 32 * 1024],
        }
    }
    fn write(&mut self, sector: u16, data: &[u8; 32]) {
        let base = usize::from(sector) * 32;
        self.mem[base..base + 32].copy_from_slice(data);
    }
    fn read(&self, sector: u16) -> [u8; 32] {
        let base = usize::from(sector) * 32;
        self.mem[base..base + 32].try_into().expect("32 bytes")
    }
}

/// A read handshake on channel 0: command 0x02, TX 3 (cmd + two address
/// bytes), RX 33 (32 data bytes and the data CRC).
fn pak_read_frame(word: u16) -> Vec<u8> {
    let mut hs = vec![0x03, 0x21, 0x02, (word >> 8) as u8, (word & 0xFF) as u8];
    hs.extend_from_slice(&[0xFF; 33]);
    channel_frame(0, &hs)
}

/// A write handshake on channel 0: command 0x03, TX 35 (cmd + two address
/// bytes + 32 data bytes), RX 1 (the data CRC).
fn pak_write_frame(word: u16, data: &[u8; 32]) -> Vec<u8> {
    let mut hs = vec![0x23, 0x01, 0x03, (word >> 8) as u8, (word & 0xFF) as u8];
    hs.extend_from_slice(data);
    hs.push(0xFF);
    channel_frame(0, &hs)
}

#[test]
fn a_controller_pak_identifies_reads_and_writes() {
    // The address CRC, two independent ways over every address word: the
    // libdragon xor-table and a bit-serial shift of the same polynomial
    // must agree. This is the test's own cross-check; the RTL never uses
    // the address CRC (it reads the top address bits), which the "ignores
    // the CRC bits" assertion below proves.
    for a in 0..=0xFFFFu16 {
        assert_eq!(
            pak_addr_crc(a),
            pak_addr_crc_serial(a),
            "address CRC of {a:#06x}"
        );
    }

    let mut si = Unit::new(with_param("CPAK", "1"), 30);
    let mut pak = ControllerPak::new();
    si.set("pad_present", 1);
    si.set("pad_buttons", 0x8001); // A and C-right

    // Identity: a controller with an accessory present answers 0x05 0x00
    // 0x01 — the third byte is 0x01 (accessory present), not the empty
    // slot's 0x02. Asserted as a fixed, documented value independent of
    // the model, as the empty-slot 0x02 is in the controller test.
    let info = channel_frame(0, &[0x01, 0x03, 0x00, 0xFF, 0xFF, 0xFF]);
    let out = exec_frame(&mut si, &info);
    assert_eq!(&out[3..6], &[0x05, 0x00, 0x01], "pak-present identity");

    // The controller's own state command still answers from its wires: a
    // pak in the slot does not take the controller away.
    let state = channel_frame(0, &[0x01, 0x04, 0x01, 0, 0, 0, 0]);
    let out = exec_frame(&mut si, &state);
    assert_eq!(
        &out[3..7],
        &[0x80, 0x01, 0x00, 0x00],
        "controller state still works"
    );

    // An unwritten sector reads zero (the simulator zero-inits its RAM),
    // and the data CRC of 32 zero bytes is 0x00 (asserted independently).
    assert_eq!(pak_data_crc(&[0; 32]), 0x00, "CRC of 32 zero bytes");
    let out = exec_frame(&mut si, &pak_read_frame(pak_addr_word(0)));
    assert_eq!(&out[5..37], &pak.read(0), "unwritten sector 0 reads zero");
    assert_eq!(out[37], pak_data_crc(&pak.read(0)), "unwritten sector CRC");

    // Write several sectors, each a pattern that is a function of the
    // sector so a crossed address shows, then read them all back. The
    // model is kept in step, and the returned data CRC is checked against
    // the oracle on both the write and the read. 1023 is the top sector of
    // the 32 KiB part.
    let sectors: [u16; 4] = [0, 1, 500, 1023];
    for &s in &sectors {
        let data: [u8; 32] = core::array::from_fn(|i| {
            let i = u8::try_from(i).expect("0..32");
            s.to_le_bytes()[0]
                .wrapping_mul(32)
                .wrapping_add(i)
                .wrapping_add(1)
        });
        let out = exec_frame(&mut si, &pak_write_frame(pak_addr_word(s), &data));
        pak.write(s, &data);
        assert_eq!(out[37], pak_data_crc(&data), "write data CRC, sector {s}");
        assert_eq!(
            out[1], 0x01,
            "no error bit on the write's RX byte, sector {s}"
        );
    }
    for &s in &sectors {
        let out = exec_frame(&mut si, &pak_read_frame(pak_addr_word(s)));
        let got: [u8; 32] = out[5..37].try_into().expect("32 bytes");
        assert_eq!(got, pak.read(s), "sector {s} reads back");
        assert_eq!(
            out[37],
            pak_data_crc(&pak.read(s)),
            "read data CRC, sector {s}"
        );
        assert_eq!(out[1], 0x21, "read RX byte, no error bits, sector {s}");
    }

    // The pak addresses on the top bits and ignores the low 5 CRC bits: a
    // read whose address word carries a deliberately wrong CRC returns the
    // same sector's data. This is the RTL's half of the address CRC split.
    let good = pak_addr_word(500);
    let bad = (good & 0xFFE0) | ((good ^ 0x1F) & 0x1F);
    assert_ne!(good & 0x1F, bad & 0x1F, "the CRC bits really differ");
    let out = exec_frame(&mut si, &pak_read_frame(bad));
    assert_eq!(
        &out[5..37],
        &pak.read(500),
        "pak ignores the address CRC bits"
    );

    si.check();
}

// ---------------------------------------------------------------------------
// Save-state round-trip
// ---------------------------------------------------------------------------

/// The save ports of `n64_si`, gathered for the round-trip test.
struct SaveState {
    o: NetHandle,
    i: NetHandle,
    we: NetHandle,
    pif_addr: NetHandle,
    pif_we: NetHandle,
    pif_wd: NetHandle,
    pif_rd: NetHandle,
}

/// What a save captured: the scalar vector and the 64 bytes of PIF RAM,
/// read combinationally with no clock, so the whole capture is one
/// instant of the block's state.
struct Snapshot {
    scalar: Logic,
    ram: Vec<Logic>,
}

impl SaveState {
    fn of(si: &Unit) -> SaveState {
        SaveState {
            o: si.net("ss_o"),
            i: si.net("ss_i"),
            we: si.net("ss_we"),
            pif_addr: si.net("ss_pif_addr"),
            pif_we: si.net("ss_pif_we"),
            pif_wd: si.net("ss_pif_wd"),
            pif_rd: si.net("ss_pif_rd"),
        }
    }

    fn save(&self, si: &mut Unit) -> Snapshot {
        let ram = (0..64)
            .map(|a| {
                si.sim.set(self.pif_addr, Logic::from_u64(a, 6));
                si.sim.get(self.pif_rd)
            })
            .collect();
        Snapshot {
            scalar: si.sim.get(self.o),
            ram,
        }
    }

    fn stream(&self, si: &mut Unit, bytes: &[Logic]) {
        si.sim.set(self.pif_we, Logic::from_u64(1, 1));
        for (a, byte) in bytes.iter().enumerate() {
            si.sim.set(
                self.pif_addr,
                Logic::from_u64(u64::try_from(a).expect("small"), 6),
            );
            si.sim.set(self.pif_wd, byte.clone());
            si.sim.step();
        }
        si.sim.set(self.pif_we, Logic::from_u64(0, 1));
    }

    /// Hold `ss_we` so the block freezes at `snapshot.scalar`, scribble
    /// PIF RAM with a byte it never held, stream it back, then let go.
    fn restore(&self, si: &mut Unit, snapshot: &Snapshot) {
        si.sim.set(self.we, Logic::from_u64(1, 1));
        si.sim.set(self.i, snapshot.scalar.clone());
        let junk = vec![Logic::from_u64(0xA5, 8); 64];
        self.stream(si, &junk);
        self.stream(si, &snapshot.ram);
        si.sim.set(self.we, Logic::from_u64(0, 1));
    }
}

/// A joybus frame caught mid-parse is saved off `ss_o` and PIF RAM's save
/// port, the block free-run with every external input held constant for a
/// run of clocks and its `ss_o` traced, then that state restored — the
/// scalar vector loaded in a held `ss_we`, PIF RAM streamed through its
/// save port — and the identical clocks replayed for a trace that must
/// match bit for bit.
///
/// The parse is the ideal window: executing a frame reads and writes only
/// PIF RAM (the error flags and the controller's answers), touching
/// neither the RDRAM port nor the register port, so with the pad wires
/// held the block runs wholly on its own and the free-run is a pure
/// function of the saved state. That is what makes the replay
/// deterministic without having to restore any model outside the block;
/// the raw `sim.step` here never advances the RDRAM model, and the
/// transfer stalls harmlessly if the parse finishes within the trace.
///
/// Why it is sharp. The parse moves the frame cursor, the channel, the
/// handshake fields and the reply counter every clock, and writes PIF RAM
/// as it goes, so the state at the end differs from the save point in many
/// fields and several RAM bytes. The restore is held to `ss_o == snapshot`
/// and PIF RAM is read back and compared right after it — the scribble
/// making a dropped RAM stream show as a divergence — and the replay trace
/// catches a scalar whose continuation would diverge. PIF RAM rides an
/// addressed save port, never a parallel restore, so the default build
/// (SS_ENABLE 0) keeps inferring it as RAM, read by eye in the RTL.
///
/// What it does not catch: RAM inference on a part, this being pure
/// simulation; and a field the parse happens never to move.
#[test]
fn a_saved_state_restores_and_the_block_retraces_itself() {
    const TRACE: usize = 24;
    const S_JTOP: u64 = 9;
    const S_JREP: u64 = 13;

    let mut si = Unit::new(ss_design(), 7);
    let ss = SaveState::of(&si);
    si.set("pad_present", 1);
    si.set("pad_buttons", 0x8001); // A, C-right
    si.set("pad_x", 0x12);
    si.set("pad_y", 0x34);

    // A frame: the controller's state on channel 0, an info command of
    // the empty channel 1, and the end. Copied into PIF RAM, which
    // announces it; the copy back executes it.
    let sent = frame(&[
        0x01, 0x04, 0x01, 0xEE, 0xEE, 0xEE, 0xEE, // channel 0
        0x01, 0x03, 0x00, 0xDD, 0xDD, 0xDD, // channel 1
        0xFE,
    ]);
    copy_in(&mut si, 0x1000, &sent);
    si.write_reg(STATUS, 0); // clear the interrupt
    si.write_reg(DRAM_ADDR, 0x2000);
    si.write_reg(RD64B, 0x7C0); // ask for the copy out: the parse begins

    // Hold every external input constant for the traced window: the parse
    // needs none of them, and the RDRAM port stays idle so a copy that
    // reaches its write-back merely stalls.
    for (name, value) in [
        ("reg_req", 0),
        ("reg_we", 0),
        ("pif_req", 0),
        ("cmd_ready", 0),
        ("wr_ready", 0),
        ("rd_valid", 0),
        ("rd_data", 0),
        ("rd_last", 0),
        ("ss_we", 0),
        ("ss_pif_we", 0),
    ] {
        si.set(name, value);
    }

    // Step into the parse, past the first byte so the cursor and the
    // handshake fields are off zero: a richer save point.
    let state = si.net("state");
    let ji = si.net("ji");
    let mut guard = 0;
    loop {
        let s = si.sim.get(state).to_u64().expect("no x");
        let cursor = si.sim.get(ji).to_u64().expect("no x");
        if (S_JTOP..=S_JREP).contains(&s) && cursor >= 1 {
            break;
        }
        si.sim.step();
        guard += 1;
        assert!(guard < 200, "the parse never began");
    }

    let snapshot = ss.save(&mut si);
    let reset = Unit::new(ss_design(), 7).sim.get(ss.o);
    assert_ne!(
        snapshot.scalar, reset,
        "the setup left the block at reset; the round-trip would be vacuous"
    );

    // Free-run the parse, tracing `ss_o` after every edge.
    let mut ground = Vec::new();
    for _ in 0..TRACE {
        si.sim.step();
        ground.push(si.sim.get(ss.o));
    }
    assert_ne!(
        si.sim.get(ss.o),
        snapshot.scalar,
        "the parse did not move the state; the trace would be vacuous"
    );

    // Restore and replay the identical clocks.
    ss.restore(&mut si, &snapshot);
    assert_eq!(
        si.sim.get(ss.o),
        snapshot.scalar,
        "restore did not reproduce the saved scalar state"
    );
    let after = ss.save(&mut si);
    assert_eq!(after.ram, snapshot.ram, "restore did not reproduce PIF RAM");

    let mut replay = Vec::new();
    for _ in 0..TRACE {
        si.sim.step();
        replay.push(si.sim.get(ss.o));
    }
    assert_eq!(ground, replay, "the restored block did not retrace itself");
    println!(
        "saved {} scalar bits plus the 64 bytes of PIF RAM, traced {TRACE} clocks, restored and \
         retraced them exactly",
        snapshot.scalar.width()
    );
}

// ---------------------------------------------------------------------------
// The reset button and the boot watchdog.
//
// Both are behind default-off parameters (RESET, WATCHDOG), so every test
// above elaborates them away and the block is byte-for-byte the one without
// them. The two outputs the reset button drives — pre_nmi (the VR4300's INT2,
// the save-your-data window) and nmi (the line that resets the CPU) — are not
// yet carried out of n64_core; these tests drive the block directly, which is
// where a unit bench is strongest. Written from the n64brew PIF-NUS page.
// ---------------------------------------------------------------------------

/// Writes `value` into PIF-RAM's command byte (its last byte, word 15's low
/// byte) and lets the PIF act on it.
fn command_byte(si: &mut Unit<'_>, value: u8) {
    pif(si, true, 15, u32::from(value));
}

#[test]
fn the_reset_button_drives_pre_nmi_then_nmi_and_unlocks_the_rom() {
    // The reset button alone; the watchdog stays off.
    let mut si = Unit::new(with_param("RESET", "1"), 40);

    // "Setting this bit enables the use of the reset button" [W: PIF-NUS]:
    // until that 0x08 is written the button does nothing. A full press and
    // release leaves both NMI lines quiet.
    assert_eq!(si.get("pre_nmi"), 0, "pre-NMI is quiet at reset");
    assert_eq!(si.get("nmi"), 0, "NMI is quiet at reset");
    assert_eq!(si.get("reset_en"), 0, "the button starts disarmed");
    si.set("reset_btn", 1);
    for _ in 0..4 {
        si.clock();
    }
    assert_eq!(si.get("pre_nmi"), 0, "a disarmed button opens no window");
    si.set("reset_btn", 0);
    for _ in 0..4 {
        si.clock();
    }
    assert_eq!(si.get("nmi"), 0, "a disarmed button fires no NMI");

    // Lock the PIF ROM (0x10) so the release's unlock is visible, then arm
    // the reset button (0x08, which also terminates boot). The command byte
    // reads back clear — the PIF clears the bits it acts on — but the button
    // is now armed.
    command_byte(&mut si, 0x10);
    assert_eq!(si.get("rom_lock"), 1, "the ROM is locked");
    command_byte(&mut si, 0x08);
    assert_eq!(si.get("reset_en"), 1, "0x08 armed the reset button");

    // The press opens the pre-NMI window and holds it while the button is
    // down; no NMI yet — "the time and opportunity for the game to finish
    // saving game data".
    si.set("reset_btn", 1);
    si.clock();
    assert_eq!(si.get("pre_nmi"), 1, "the press opened the pre-NMI window");
    assert_eq!(si.get("nmi"), 0, "no NMI while the button is held");
    for _ in 0..6 {
        si.clock();
    }
    assert_eq!(si.get("pre_nmi"), 1, "the window is held down");
    assert_eq!(si.get("nmi"), 0, "still no NMI while held");

    // The release toggles the NMI (a one-cycle pulse), drops the window, and
    // "also unlocks PIF-ROM so IPL1 can run".
    si.set("reset_btn", 0);
    si.clock();
    assert_eq!(si.get("nmi"), 1, "the release fired the NMI");
    assert_eq!(si.get("pre_nmi"), 0, "the window closed on release");
    assert_eq!(si.get("rom_lock"), 0, "the NMI unlocked the PIF ROM");
    si.clock();
    assert_eq!(si.get("nmi"), 0, "the NMI is a one-cycle pulse");

    // "This bit must also be set again after soft resets": the release
    // disarmed the button, so a second press without re-writing 0x08 is
    // ignored.
    assert_eq!(si.get("reset_en"), 0, "the reset disarmed the button");
    si.set("reset_btn", 1);
    for _ in 0..4 {
        si.clock();
    }
    assert_eq!(
        si.get("pre_nmi"),
        0,
        "a disarmed button opens no window again"
    );
    assert_eq!(si.get("nmi"), 0, "and fires no NMI again");
    si.check();
}

#[test]
fn the_boot_watchdog_halts_unless_boot_terminates_in_time() {
    // A short timeout so the five-second count is reached in a handful of
    // cycles; the behaviour is identical to the real count, only shorter.
    // No wall-clock is asserted — the two runs below are compared cycle for
    // cycle against the same WD_CYCLES.
    const WD: &str = "200";
    let wd: u64 = WD.parse().expect("a number");
    let design = with_params("WD200", &[("WATCHDOG", "1"), ("WD_CYCLES", WD)]);

    // Run A: the boot code never writes 0x08. The PIF counts WD_CYCLES clocks
    // while still booting and then "halts the VR4300 via the NMI line".
    let mut a = Unit::new(design, 50);
    assert_eq!(a.get("nmi"), 0, "the watchdog has not fired at reset");
    let mut fired_at = None;
    for c in 0..(wd + 4) {
        if a.get("nmi") == 1 {
            fired_at = Some(c);
            break;
        }
        a.clock();
    }
    let fired_at = fired_at.expect("the watchdog never fired though boot never ended");
    assert!(
        fired_at >= wd - 1,
        "the watchdog fired at {fired_at}, earlier than its WD_CYCLES={wd} timeout"
    );
    // Once it has fired it stays asserted (a held halt, not a pulse).
    for _ in 0..4 {
        a.clock();
        assert_eq!(a.get("nmi"), 1, "the halt is held");
    }

    // Run B: the boot code writes 0x08 (terminate boot) promptly. That clears
    // `booting` and stops the counter, so the same number of cycles — well
    // past the timeout — pass with the NMI never raised.
    let mut b = Unit::new(design, 50);
    command_byte(&mut b, 0x08); // terminate boot, within a dozen cycles
    for _ in 0..(wd + 16) {
        b.clock();
        assert_eq!(
            b.get("nmi"),
            0,
            "terminating boot in time stops the watchdog"
        );
    }
    b.check();
    a.check();
}
