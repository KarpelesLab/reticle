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
