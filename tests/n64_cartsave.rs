//! The cartridge save SRAM of cartridge domain 2 (`0x0800_0000`), held in
//! lockstep between two independent models: the RTL device
//! `examples/n64/rtl/n64_cartsave.v`, driven a halfword at a time on the
//! cartridge bus, and the executor's save memory in `tests/n64/machine.rs`,
//! driven through the PI the way a game saves — a DMA from RDRAM into the
//! chip and a DMA back out.
//!
//! The SRAM is the common 32 KiB chip, byte-addressable, read and written
//! by PI DMA like the ROM, with no CRC and no banking. It is held to the
//! executor **byte for byte**: every one of the 16 384 halfwords the RTL
//! device returns is the halfword the executor's model holds at the same
//! address, and a hand-written pattern — distinct in every word, nothing a
//! zeroed or address-mirrored memory would produce — is read back
//! unchanged through both. A handful of values are pinned to literals
//! worked out here, so the agreement is of a real pattern and not of two
//! empty memories.
//!
//! **What this would and would not catch.** It would catch the save path
//! storing or returning the wrong bytes, a wrong address decode (the first
//! word past 32 KiB must read open bus, not alias into the chip), a save
//! that does not persist across a read, and the device answering when no
//! chip is fitted. It would **not** catch anything a running game program
//! does that this directed sequence does not, and — because this round
//! could not wire the device into `n64_core` (that file is off-limits, and
//! it instantiates `n64_cart` with no way to pass a parameter down, so the
//! save chip cannot be switched on inside the running console) — it does
//! not hold the device to the executor through the processor and the PI's
//! own `cart_*` bus the way `tests/n64_lockstep.rs` holds the console. The
//! RTL device and the executor's model were also written together this
//! round, so a shared misreading of how the chip behaves would pass here;
//! the pinned literals are the one check independent of both.
//!
//! FlashRAM and the 64DD, which also answer domain 2 but as a command
//! interface and a disk rather than flat memory, are follow-ups and are
//! not modelled on either side.

#![cfg(all(feature = "verilog", feature = "sim"))]

mod n64;
mod n64_asm;
mod n64_bench;
mod sdram_model;

use reticle::logic::Logic;
use reticle::sim::{NetHandle, SimOptions, Simulator};

use n64::cpu::Bus;
use n64::machine::Machine;

/// Half a clock of the event simulator, in its ticks, as the bench uses.
const HALF: u64 = 500;

/// Cartridge save SRAM: 32 KiB in domain 2 at physical `0x0800_0000`.
const SAVE_BASE: u32 = 0x0800_0000;
const SAVE_SIZE: u32 = 0x8000;
/// Its size in 16-bit halfwords, the unit of the cartridge bus.
const WORDS: u32 = SAVE_SIZE / 2;

/// The save pattern, a halfword by its index: deterministic, every value
/// distinct from its neighbours, and nothing a zeroed or address-mirrored
/// memory would produce by accident.
fn hw(index: u32) -> u16 {
    (index.wrapping_mul(0x1234).wrapping_add(0xBEEF) & 0xFFFF) as u16
}

/// The 32-bit big-endian word two consecutive halfwords make, the way a
/// `.z64` image and the PI order them: the byte at the lower address high.
fn word_pattern(word32: u32) -> u32 {
    (u32::from(hw(2 * word32)) << 16) | u32::from(hw(2 * word32 + 1))
}

/// The nets of the `n64_cartsave` device under test.
struct Dut {
    clk: NetHandle,
    rst_n: NetHandle,
    req: NetHandle,
    we: NetHandle,
    addr: NetHandle,
    wdata: NetHandle,
    ready: NetHandle,
    none: NetHandle,
    rdata: NetHandle,
}

impl Dut {
    fn new(sim: &Simulator<'_>) -> Dut {
        let top = sim.top_name().to_owned();
        let net = |name: &str| {
            sim.net(&format!("{top}.{name}"))
                .unwrap_or_else(|| panic!("n64_cartsave has no net `{name}`"))
        };
        Dut {
            clk: net("clk"),
            rst_n: net("rst_n"),
            req: net("cart_req"),
            we: net("cart_we"),
            addr: net("cart_addr"),
            wdata: net("cart_wdata"),
            ready: net("cart_ready"),
            none: net("cart_none"),
            rdata: net("cart_rdata"),
        }
    }
}

fn bit(value: u64) -> Logic {
    Logic::from_u64(value, 1)
}

/// The value of a one-or-more-bit net, which must not be `x`.
fn get(sim: &Simulator<'_>, net: NetHandle) -> u64 {
    sim.get(net)
        .to_u64()
        .unwrap_or_else(|| panic!("a net holds x: {}", sim.net_name(net)))
}

/// One clock of the device: the low half, a rising edge, the high half,
/// then the falling edge — the bench's own clocking.
fn cycle(sim: &mut Simulator<'_>, dut: &Dut) {
    sim.run_for(HALF);
    sim.set(dut.clk, bit(1));
    sim.run_for(HALF);
    sim.set(dut.clk, bit(0));
}

/// Holds the device in reset through two edges, inputs idle, then releases
/// it — the way the bench brings the SDRAM controller up.
fn reset(sim: &mut Simulator<'_>, dut: &Dut) {
    sim.set(dut.clk, bit(0));
    sim.set(dut.rst_n, bit(0));
    sim.set(dut.req, bit(0));
    sim.set(dut.we, bit(0));
    sim.set(dut.addr, Logic::from_u64(0, 31));
    sim.set(dut.wdata, Logic::from_u64(0, 16));
    sim.run_for(HALF);
    for _ in 0..2 {
        sim.run_for(HALF);
        sim.set(dut.clk, bit(1));
        sim.run_for(HALF);
        sim.set(dut.clk, bit(0));
    }
    sim.set(dut.rst_n, bit(1));
}

/// One cartridge-bus transaction at halfword address `addr_hw`: a write of
/// `wdata` when `we`, else a read. Returns the read data and whether the
/// bus answered open (`cart_none`). The request is held until `cart_ready`
/// and dropped at once, exactly as `n64_pi` drives it.
fn xact(sim: &mut Simulator<'_>, dut: &Dut, we: bool, addr_hw: u32, wdata: u16) -> (u16, bool) {
    sim.set(dut.we, bit(u64::from(we)));
    sim.set(dut.addr, Logic::from_u64(u64::from(addr_hw), 31));
    sim.set(dut.wdata, Logic::from_u64(u64::from(wdata), 16));
    sim.set(dut.req, bit(1));
    let (mut rdata, mut none, mut answered) = (0u16, false, false);
    for _ in 0..16 {
        cycle(sim, dut);
        if get(sim, dut.ready) == 1 {
            rdata = u16::try_from(get(sim, dut.rdata)).expect("a 16-bit net");
            none = get(sim, dut.none) == 1;
            answered = true;
            break;
        }
    }
    assert!(
        answered,
        "the cartridge bus never answered address {:#x}",
        addr_hw << 1
    );
    sim.set(dut.req, bit(0));
    cycle(sim, dut);
    (rdata, none)
}

/// The executor's save memory filled by a PI DMA and read back by another,
/// then the RTL device driven with the same pattern and held to it word
/// for word.
#[test]
fn cartridge_sram_holds_a_save_and_matches_the_executor() {
    // The pinned hand values: the formula above at three indices, worked
    // out independently of it, so the agreement below is of these exact
    // numbers and not merely of one model echoing the other.
    assert_eq!(hw(0), 0xBEEF);
    assert_eq!(hw(16), 0xE22F);
    assert_eq!(hw(WORDS - 1), 0xACBB);

    // ---- the executor, through the PI the way a game saves ------------
    let rom = vec![0u8; 0x1000];
    let mut m = Machine::new(&rom);
    m.bus.fit_save_sram();

    // Stage the pattern into RDRAM, then PI-DMA it into the save chip
    // (RDRAM -> cartridge is PI_WR_LEN).
    for w in 0..WORDS / 2 {
        m.bus.set_rdram_word(0x0010_0000 + 4 * w, word_pattern(w));
    }
    m.bus.write(0x0460_0000, 0x0010_0000, 0xF); // PI_DRAM_ADDR
    m.bus.write(0x0460_0004, SAVE_BASE, 0xF); // PI_CART_ADDR
    m.bus.write(0x0460_0008, SAVE_SIZE - 1, 0xF); // PI_WR_LEN: the save

    // The chip now holds the pattern, byte for byte and big-endian.
    for b in 0..SAVE_SIZE {
        let half = hw(b / 2);
        let want = if b & 1 == 0 {
            (half >> 8) as u8
        } else {
            (half & 0xFF) as u8
        };
        assert_eq!(
            m.bus.save_byte(SAVE_BASE + b),
            Some(want),
            "executor SRAM byte {b:#x} after the save DMA"
        );
    }

    // And a DMA back out (cartridge -> RDRAM is PI_RD_LEN) round-trips it.
    m.bus.write(0x0460_0000, 0x0020_0000, 0xF); // PI_DRAM_ADDR
    m.bus.write(0x0460_0004, SAVE_BASE, 0xF); // PI_CART_ADDR
    m.bus.write(0x0460_000C, SAVE_SIZE - 1, 0xF); // PI_RD_LEN: the load
    for w in 0..WORDS / 2 {
        assert_eq!(
            m.bus.rdram_word(0x0020_0000 + 4 * w),
            word_pattern(w),
            "RDRAM word {w} after the load DMA"
        );
    }

    // A direct processor read of the chip returns the same, at a sample of
    // words including the two ends.
    for &w in &[0u32, 1, 2, 1000, WORDS / 2 - 2, WORDS / 2 - 1] {
        assert_eq!(
            m.bus.read(SAVE_BASE + 4 * w),
            word_pattern(w),
            "executor direct read of word {w}"
        );
    }

    // ---- the RTL device, a halfword at a time on the cartridge bus ----
    let design = n64_bench::elaborate_top(
        &[n64_bench::file("examples/n64/rtl/n64_cartsave.v")],
        "n64_cartsave",
        &[("SAVE_KIB", "32".to_owned())],
    );
    let mut sim = Simulator::new(&design, SimOptions::default())
        .unwrap_or_else(|d| panic!("cannot simulate n64_cartsave: {} problem(s)", d.len()));
    let dut = Dut::new(&sim);
    reset(&mut sim, &dut);

    let base_hw = SAVE_BASE >> 1;
    for k in 0..WORDS {
        xact(&mut sim, &dut, true, base_hw + k, hw(k));
    }
    // Read every word back and hold it to the executor's model byte for
    // byte: the RTL device returns exactly what the executor's chip holds.
    for k in 0..WORDS {
        let (rdata, none) = xact(&mut sim, &dut, false, base_hw + k, 0);
        assert!(!none, "the save window read open bus at word {k}");
        assert_eq!(rdata, hw(k), "RTL device read of word {k}");
        let hi = m.bus.save_byte(SAVE_BASE + 2 * k).expect("executor SRAM");
        let lo = m
            .bus
            .save_byte(SAVE_BASE + 2 * k + 1)
            .expect("executor SRAM");
        assert_eq!(
            rdata,
            (u16::from(hi) << 8) | u16::from(lo),
            "RTL device and executor disagree at word {k}"
        );
    }

    // The first halfword past the 32 KiB chip must read open bus, not
    // alias into it; the executor agrees nothing is stored there.
    let (_r, none) = xact(&mut sim, &dut, false, (SAVE_BASE + SAVE_SIZE) >> 1, 0);
    assert!(none, "an address past the 32 KiB SRAM must read open bus");
    assert_eq!(m.bus.save_byte(SAVE_BASE + SAVE_SIZE), None);
}

/// With no save chip fitted, domain 2 is the PI's open bus on both models,
/// which is what keeps every other test byte-for-byte unchanged.
#[test]
fn absent_by_default_is_open_bus() {
    // The executor fits no SRAM unless asked.
    let rom = vec![0u8; 0x1000];
    let bare = Machine::new(&rom);
    assert_eq!(
        bare.bus.save_byte(SAVE_BASE),
        None,
        "no save SRAM is fitted by default"
    );

    // The RTL device at SAVE_KIB = 0 answers the whole bus open.
    let design = n64_bench::elaborate_top(
        &[n64_bench::file("examples/n64/rtl/n64_cartsave.v")],
        "n64_cartsave",
        &[("SAVE_KIB", "0".to_owned())],
    );
    let mut sim = Simulator::new(&design, SimOptions::default())
        .unwrap_or_else(|d| panic!("cannot simulate n64_cartsave: {} problem(s)", d.len()));
    let dut = Dut::new(&sim);
    reset(&mut sim, &dut);

    let (_r, none) = xact(&mut sim, &dut, false, SAVE_BASE >> 1, 0);
    assert!(none, "with no save chip the save window must read open bus");
}
