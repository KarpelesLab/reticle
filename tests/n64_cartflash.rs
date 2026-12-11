//! The cartridge save FlashRAM of cartridge domain 2 (`0x0800_0000`), held
//! in lockstep between two independent models: the RTL device
//! `examples/n64/rtl/n64_cartflash.v`, driven a halfword at a time on the
//! cartridge bus, and the executor's FlashRAM in `tests/n64/machine.rs`,
//! driven the way a game does — commands to the register at `0x0801_0000`,
//! a PI DMA to fill the page buffer, an execute to commit it, and a PI DMA
//! back out to read the array.
//!
//! FlashRAM is **not** flat memory the way the SRAM of `n64_cartsave` is: a
//! read of `0x0800_0000` returns a 64-bit silicon identifier in status
//! mode and the flash array in read mode, and the array is written only a
//! 128-byte page at a time, buffered and then committed. The documented
//! core command set is modelled on both sides — status read (`0xE1`), read
//! mode (`0xF0`), page program (`0xB4` / fill / `0xA5`|page / `0xD2`) and
//! sector-as-page erase (`0x4B`|page / `0x78` / `0xD2`) — and the two are
//! held **byte for byte**: every array byte the RTL device returns for a
//! programmed or erased page is the byte the executor holds at the same
//! address. A hand-written pattern, distinct in every byte and nothing a
//! zeroed or address-mirrored memory would make, is read back unchanged
//! through both, with a handful of values pinned to literals worked out
//! here, so the agreement is of a real pattern and not of two empty chips.
//! The silicon identifier is pinned too — the one check independent of
//! both models, since it is a documented constant, not something either
//! model derives.
//!
//! **What this would and would not catch.** It would catch the command
//! register driving the wrong mode, a page-program that stores or commits
//! the wrong bytes or to the wrong page, an erase that clears the wrong
//! page or the wrong value, the status word read back wrong, a wrong
//! address decode (a read must distinguish status from array by mode, not
//! by address), the device answering when no chip is fitted, and — because
//! the RTL commits a 128-byte page one word per cycle through its block RAM
//! — a commit that drops or doubles a word. It would **not** catch: the
//! erase-before-write constraint real flash has (both models replace a page
//! on a program rather than AND-ing it, stated in both files); whether the
//! real part erases a 128-byte page or a larger sector (a reading, modelled
//! as a page here); the exact silicon identifier beyond the one documented
//! value pinned; and anything a running game does that this directed
//! sequence does not. Only a **representative set of pages** (the first
//! three, the middle and the last two of the 1024) is exercised, not every
//! one, to keep the halfword-level simulation bounded; the pages exercised
//! are held byte for byte. The RTL device and the executor's model were
//! written together, so a shared misreading of the protocol would pass here;
//! the pinned silicon identifier is the one check independent of both.
//!
//! **The in-console test closes the wiring gap.** `n64_core` now takes a
//! `FLASH_KIB` parameter alongside `SAVE_KIB` (both default 0 = no chip =
//! today's open bus); set to 128 it muxes `n64_cartflash` onto the cartridge
//! bus for the domain-2 window from `0x0800_0000`, the same single save-chip
//! selector the SRAM uses — a cartridge carries at most one save chip, so
//! fitting both is an elaboration error. `a_console_program_flashes_and_reads_\
//! in_lockstep` runs a CPU program inside the whole console built that way: it
//! drives the real command+DMA sequence — page mode, a PI DMA that fills the
//! 128-byte page buffer, set-write-page, execute, for two pages — then read
//! mode and a PI DMA of both pages back into RDRAM, and holds it to the
//! executor (with its FlashRAM fitted) step for step. Every retired
//! instruction agrees but for reads of PI_STATUS, whose I/O-busy and DMA-busy
//! bits the RTL takes real clocks to clear and the executor does not, forgiven
//! only at that one address. Then the pattern, recomputed here as an
//! independent oracle, is shown byte for byte in the RTL's read-back RDRAM, in
//! the executor's, and in the executor's flash array. It would catch the
//! command register not driving the chip through the PI's halfword split, the
//! fill DMA not reaching the page buffer, an execute committing to the wrong
//! page in-console, or the read-back DMA returning the wrong bytes. It would
//! **not** catch anything the program does not do (it programs two pages, not
//! the whole 128 KiB — the device-level test above sweeps more), nor a
//! processor fault both models share. At `FLASH_KIB = 0` the console is
//! byte-for-byte the one without the chip, so every other console test is
//! unchanged.
//!
//! The 64DD, which also answers domain 2 but as a disk drive through its
//! own registers, is a follow-up and is not modelled on either side.

#![cfg(all(feature = "verilog", feature = "sim"))]

mod n64;
mod n64_asm;
mod n64_bench;
mod sdram_model;

use reticle::ir::Design;
use reticle::logic::Logic;
use reticle::sim::{NetHandle, SimOptions, Simulator};

use n64::cpu::Bus;
use n64::machine::Machine;
use n64_asm::{Image, assemble};
use n64_bench::{Console, ENTRY, PRELUDE, Setup, Step, boot_stub, rom_image, sdram_design};

/// Half a clock of the event simulator, in its ticks, as the bench uses.
const HALF: u64 = 500;

/// Cartridge save FlashRAM: 128 KiB in domain 2 at physical `0x0800_0000`,
/// the command register four 64 KiB on at `0x0801_0000`.
const FLASH_BASE: u32 = 0x0800_0000;
const FLASH_CMD: u32 = 0x0801_0000;
/// Its geometry: 1024 pages of 128 bytes.
const PAGES: u16 = 1024;
const PAGE_BYTES: u32 = 128;
/// The documented Macronix silicon identifier a status read returns.
const SILICON_ID: u64 = 0x1111_8001_00C2_001D;

/// The FlashRAM commands, each a 32-bit value written to [`FLASH_CMD`].
const CMD_STATUS: u32 = 0xE100_0000;
const CMD_READ: u32 = 0xF000_0000;
const CMD_PAGE: u32 = 0xB400_0000;
const CMD_ERASE_MODE: u32 = 0x7800_0000;
const CMD_EXECUTE: u32 = 0xD200_0000;
const fn cmd_set_write(page: u16) -> u32 {
    0xA500_0000 | page as u32
}
const fn cmd_set_erase(page: u16) -> u32 {
    0x4B00_0000 | page as u32
}

/// The pages exercised byte for byte: the first three, the middle and the
/// last two, so the whole 128 KiB address range and both ends are decoded.
const SAMPLE_PAGES: [u16; 6] = [0, 1, 2, PAGES / 2, PAGES - 2, PAGES - 1];

/// The save pattern, a byte by its page and offset: deterministic, every
/// value distinct from its neighbours, and nothing a zeroed or
/// address-mirrored memory would produce by accident.
fn fbyte(page: u16, off: u32) -> u8 {
    (u32::from(page)
        .wrapping_mul(0x61)
        .wrapping_add(off.wrapping_mul(0x17))
        .wrapping_add(0xC3)
        & 0xFF) as u8
}

/// The nets of the `n64_cartflash` device under test.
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
                .unwrap_or_else(|| panic!("n64_cartflash has no net `{name}`"))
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
/// and dropped at once, exactly as `n64_pi` drives it. An execute holds the
/// bus for the length of a page commit, so the wait is generous.
fn xact(sim: &mut Simulator<'_>, dut: &Dut, we: bool, addr_hw: u32, wdata: u16) -> (u16, bool) {
    sim.set(dut.we, bit(u64::from(we)));
    sim.set(dut.addr, Logic::from_u64(u64::from(addr_hw), 31));
    sim.set(dut.wdata, Logic::from_u64(u64::from(wdata), 16));
    sim.set(dut.req, bit(1));
    let (mut rdata, mut none, mut answered) = (0u16, false, false);
    for _ in 0..256 {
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

/// A read of one halfword at byte address `byte_addr`.
fn read_hw(sim: &mut Simulator<'_>, dut: &Dut, byte_addr: u32) -> (u16, bool) {
    xact(sim, dut, false, byte_addr >> 1, 0)
}

/// A write of one halfword at byte address `byte_addr`.
fn write_hw(sim: &mut Simulator<'_>, dut: &Dut, byte_addr: u32, wdata: u16) {
    xact(sim, dut, true, byte_addr >> 1, wdata);
}

/// A 32-bit command to the register, as the PI writes it: the high halfword
/// (the opcode) then the low (an offset).
fn flash_cmd(sim: &mut Simulator<'_>, dut: &Dut, cmd: u32) {
    write_hw(sim, dut, FLASH_CMD, (cmd >> 16) as u16);
    write_hw(sim, dut, FLASH_CMD + 2, (cmd & 0xFFFF) as u16);
}

/// Programs one page of the RTL device with `bytes`: page mode, fill the
/// 128-byte buffer at `0x0800_0000` a halfword at a time (big-endian, the
/// byte at the lower address high), set the write page, execute.
fn rtl_program(sim: &mut Simulator<'_>, dut: &Dut, page: u16, bytes: &[u8; 128]) {
    flash_cmd(sim, dut, CMD_PAGE);
    for k in 0..64u32 {
        let hw = (u16::from(bytes[2 * k as usize]) << 8) | u16::from(bytes[2 * k as usize + 1]);
        write_hw(sim, dut, FLASH_BASE + 2 * k, hw);
    }
    flash_cmd(sim, dut, cmd_set_write(page));
    flash_cmd(sim, dut, CMD_EXECUTE);
}

/// Programs one page of the executor the same way, through a real PI DMA
/// into the page buffer and the same four commands.
fn exec_program(m: &mut Machine, page: u16, bytes: &[u8; 128]) {
    m.bus.write(FLASH_CMD, CMD_PAGE, 0xF);
    // Stage the page in RDRAM and PI-DMA it into the buffer at 0x0800_0000.
    for w in 0..32u32 {
        let word = u32::from_be_bytes([
            bytes[4 * w as usize],
            bytes[4 * w as usize + 1],
            bytes[4 * w as usize + 2],
            bytes[4 * w as usize + 3],
        ]);
        m.bus.set_rdram_word(0x0010_0000 + 4 * w, word);
    }
    m.bus.write(0x0460_0000, 0x0010_0000, 0xF); // PI_DRAM_ADDR
    m.bus.write(0x0460_0004, FLASH_BASE, 0xF); // PI_CART_ADDR
    m.bus.write(0x0460_0008, PAGE_BYTES - 1, 0xF); // PI_WR_LEN: fill the buffer
    m.bus.write(FLASH_CMD, cmd_set_write(page), 0xF);
    m.bus.write(FLASH_CMD, CMD_EXECUTE, 0xF);
}

/// Erases one page on the executor: set the erase page, erase mode, execute.
fn exec_erase(m: &mut Machine, page: u16) {
    m.bus.write(FLASH_CMD, cmd_set_erase(page), 0xF);
    m.bus.write(FLASH_CMD, CMD_ERASE_MODE, 0xF);
    m.bus.write(FLASH_CMD, CMD_EXECUTE, 0xF);
}

/// Erases one page on the RTL device the same way.
fn rtl_erase(sim: &mut Simulator<'_>, dut: &Dut, page: u16) {
    flash_cmd(sim, dut, cmd_set_erase(page));
    flash_cmd(sim, dut, CMD_ERASE_MODE);
    flash_cmd(sim, dut, CMD_EXECUTE);
}

/// The executor programmed and read through the command interface, then the
/// RTL device driven with the same commands and held to it byte for byte.
#[test]
fn flashram_programs_and_matches_the_executor() {
    // The pinned hand values: the pattern at a few points, worked out
    // independently of the formula, and the silicon identifier, which is a
    // documented constant neither model derives.
    assert_eq!(fbyte(0, 0), 0xC3);
    assert_eq!(fbyte(1, 1), 0x3B);
    assert_eq!(fbyte(PAGES - 1, 127), 0xCB);
    assert_eq!(SILICON_ID, 0x1111_8001_00C2_001D);

    let pattern = |page: u16| {
        let mut p = [0u8; 128];
        for off in 0..128u32 {
            p[off as usize] = fbyte(page, off);
        }
        p
    };

    // ---- the executor, through the command interface a game uses --------
    let rom = vec![0u8; 0x1000];
    let mut m = Machine::new(&rom);
    m.bus.fit_save_flash();

    // The status word, in status mode, read two ways and pinned.
    assert_eq!(m.bus.flash_status(), Some(SILICON_ID));
    m.bus.write(FLASH_CMD, CMD_STATUS, 0xF);
    let id = (u64::from(m.bus.read(FLASH_BASE)) << 32) | u64::from(m.bus.read(FLASH_BASE + 4));
    assert_eq!(id, SILICON_ID, "executor status read");

    // Program the sample pages, then check the array byte for byte.
    for &page in &SAMPLE_PAGES {
        exec_program(&mut m, page, &pattern(page));
    }
    m.bus.write(FLASH_CMD, CMD_READ, 0xF);
    for &page in &SAMPLE_PAGES {
        for off in 0..PAGE_BYTES {
            assert_eq!(
                m.bus
                    .flash_byte(FLASH_BASE + u32::from(page) * PAGE_BYTES + off),
                Some(fbyte(page, off)),
                "executor flash byte page {page} offset {off}"
            );
        }
    }

    // The read path out: a PI DMA of the last sample page into RDRAM lands
    // byte for byte, big-endian, like the SRAM load does.
    let last = PAGES - 1;
    m.bus.write(0x0460_0000, 0x0020_0000, 0xF); // PI_DRAM_ADDR
    m.bus
        .write(0x0460_0004, FLASH_BASE + u32::from(last) * PAGE_BYTES, 0xF); // PI_CART_ADDR
    m.bus.write(0x0460_000C, PAGE_BYTES - 1, 0xF); // PI_RD_LEN: the load
    for w in 0..PAGE_BYTES / 4 {
        let want = u32::from_be_bytes([
            fbyte(last, 4 * w),
            fbyte(last, 4 * w + 1),
            fbyte(last, 4 * w + 2),
            fbyte(last, 4 * w + 3),
        ]);
        assert_eq!(
            m.bus.rdram_word(0x0020_0000 + 4 * w),
            want,
            "RDRAM word {w} after the flash load DMA"
        );
    }

    // ---- the RTL device, a halfword at a time on the cartridge bus ------
    let design = n64_bench::elaborate_top(
        &[n64_bench::file("examples/n64/rtl/n64_cartflash.v")],
        "n64_cartflash",
        &[("FLASH_KIB", "128".to_owned())],
    );
    let mut sim = Simulator::new(&design, SimOptions::default())
        .unwrap_or_else(|d| panic!("cannot simulate n64_cartflash: {} problem(s)", d.len()));
    let dut = Dut::new(&sim);
    reset(&mut sim, &dut);

    // The status word out of the RTL device, four halfwords, pinned and held
    // to the executor. Reset leaves it in status mode; name it anyway.
    flash_cmd(&mut sim, &dut, CMD_STATUS);
    let mut rtl_id = 0u64;
    for h in 0..4u32 {
        let (hw, none) = read_hw(&mut sim, &dut, FLASH_BASE + 2 * h);
        assert!(!none, "the status window read open bus");
        rtl_id = (rtl_id << 16) | u64::from(hw);
    }
    assert_eq!(rtl_id, SILICON_ID, "RTL status read");
    assert_eq!(rtl_id, m.bus.flash_status().unwrap());

    // Program the same pages, then read the array back in read mode and hold
    // every byte to the executor's model.
    for &page in &SAMPLE_PAGES {
        rtl_program(&mut sim, &dut, page, &pattern(page));
    }
    flash_cmd(&mut sim, &dut, CMD_READ);
    for &page in &SAMPLE_PAGES {
        for k in 0..64u32 {
            let base = FLASH_BASE + u32::from(page) * PAGE_BYTES + 2 * k;
            let (hw, none) = read_hw(&mut sim, &dut, base);
            assert!(!none, "the array read open bus in page {page}");
            let hi = (hw >> 8) as u8;
            let lo = (hw & 0xFF) as u8;
            assert_eq!(hi, fbyte(page, 2 * k), "RTL page {page} byte {}", 2 * k);
            assert_eq!(
                lo,
                fbyte(page, 2 * k + 1),
                "RTL page {page} byte {}",
                2 * k + 1
            );
            assert_eq!(
                Some(hi),
                m.bus.flash_byte(base),
                "RTL and executor disagree at page {page} byte {}",
                2 * k
            );
            assert_eq!(
                Some(lo),
                m.bus.flash_byte(base + 1),
                "RTL and executor disagree at page {page} byte {}",
                2 * k + 1
            );
        }
    }

    // An address past the 128 KiB chip reads open bus on the RTL device, and
    // the executor holds nothing there.
    let (_r, none) = read_hw(&mut sim, &dut, FLASH_BASE + FLASH_KIB_BYTES);
    assert!(none, "an address past the 128 KiB flash must read open bus");
    assert_eq!(m.bus.flash_byte(FLASH_BASE + FLASH_KIB_BYTES), None);
}

/// 128 KiB, the fitted flash's size in bytes.
const FLASH_KIB_BYTES: u32 = 0x2_0000;

/// An erase clears a page to all ones on both models, over the same page.
#[test]
fn flashram_erase_matches_the_executor() {
    let page = 7u16;
    let mut filled = [0u8; 128];
    for off in 0..128u32 {
        filled[off as usize] = fbyte(page, off);
    }

    // The executor: program the page, then erase it.
    let rom = vec![0u8; 0x1000];
    let mut m = Machine::new(&rom);
    m.bus.fit_save_flash();
    exec_program(&mut m, page, &filled);
    assert_eq!(
        m.bus.flash_byte(FLASH_BASE + u32::from(page) * PAGE_BYTES),
        Some(filled[0])
    );
    exec_erase(&mut m, page);
    for off in 0..PAGE_BYTES {
        assert_eq!(
            m.bus
                .flash_byte(FLASH_BASE + u32::from(page) * PAGE_BYTES + off),
            Some(0xFF),
            "executor erased byte {off}"
        );
    }

    // The RTL device: the same, held to the executor.
    let design = n64_bench::elaborate_top(
        &[n64_bench::file("examples/n64/rtl/n64_cartflash.v")],
        "n64_cartflash",
        &[("FLASH_KIB", "128".to_owned())],
    );
    let mut sim = Simulator::new(&design, SimOptions::default())
        .unwrap_or_else(|d| panic!("cannot simulate n64_cartflash: {} problem(s)", d.len()));
    let dut = Dut::new(&sim);
    reset(&mut sim, &dut);

    rtl_program(&mut sim, &dut, page, &filled);
    rtl_erase(&mut sim, &dut, page);
    flash_cmd(&mut sim, &dut, CMD_READ);
    for k in 0..64u32 {
        let base = FLASH_BASE + u32::from(page) * PAGE_BYTES + 2 * k;
        let (hw, none) = read_hw(&mut sim, &dut, base);
        assert!(!none, "the array read open bus after erase");
        assert_eq!(hw, 0xFFFF, "RTL erased halfword {k}");
        assert_eq!(m.bus.flash_byte(base), Some(0xFF));
        assert_eq!(m.bus.flash_byte(base + 1), Some(0xFF));
    }
}

/// With no save chip fitted, domain 2 is the PI's open bus on both models,
/// which is what keeps every other test byte-for-byte unchanged.
#[test]
fn absent_by_default_is_open_bus() {
    // The executor fits no FlashRAM unless asked.
    let rom = vec![0u8; 0x1000];
    let bare = Machine::new(&rom);
    assert_eq!(
        bare.bus.flash_byte(FLASH_BASE),
        None,
        "no FlashRAM is fitted by default"
    );
    assert_eq!(bare.bus.flash_status(), None);

    // The RTL device at FLASH_KIB = 0 answers the whole bus open.
    let design = n64_bench::elaborate_top(
        &[n64_bench::file("examples/n64/rtl/n64_cartflash.v")],
        "n64_cartflash",
        &[("FLASH_KIB", "0".to_owned())],
    );
    let mut sim = Simulator::new(&design, SimOptions::default())
        .unwrap_or_else(|d| panic!("cannot simulate n64_cartflash: {} problem(s)", d.len()));
    let dut = Dut::new(&sim);
    reset(&mut sim, &dut);

    let (_r, none) = read_hw(&mut sim, &dut, FLASH_BASE);
    assert!(none, "with no save chip the data window must read open bus");
    let (_r, none) = read_hw(&mut sim, &dut, FLASH_CMD);
    assert!(
        none,
        "with no save chip the command window must read open bus"
    );
}

// ---------------------------------------------------------------------------
// The save FlashRAM inside the running console
// ---------------------------------------------------------------------------

/// Whether `examples/n64` is in this copy of the crate. `examples/` is not in
/// the published one, so the in-console test skips there, saying so.
fn example() -> bool {
    let here = n64_bench::root()
        .join("examples/n64/reticle.proj")
        .is_file();
    if !here {
        println!("skipping: examples/n64 is not in this copy of the crate");
    }
    here
}

/// PI_STATUS, the one register the program polls whose value is how far along a
/// DMA or a direct write is: the executor finishes both instantly and the RTL
/// does not, so a poll reads different values. The lockstep forgives exactly
/// that, at this address, and nothing else.
const PI_STATUS: u32 = 0x0460_0010;

/// The save pattern a word by its index, recomputed as an independent oracle of
/// what the program's staging loop stores: `0xABCD0000 + i * 0x01234567`.
fn pat(index: u32) -> u32 {
    0xABCD_0000u32.wrapping_add(index.wrapping_mul(0x0123_4567))
}

/// A 32-bit address as the processor's sign-extended 64-bit one.
fn sext(addr: u32) -> u64 {
    u64::from(addr)
        | if addr >> 31 == 1 {
            0xFFFF_FFFF_0000_0000
        } else {
            0
        }
}

/// The pages the program programs and reads back: two, 256 bytes, kept small as
/// the save-SRAM in-console test does; the device-level tests above sweep more.
const FLASH_PATWORDS: u32 = 2 * 32; // 128 bytes a page, four bytes a word

/// The console built with the 128 KiB FlashRAM switched on (`FLASH_KIB = 128`),
/// every other parameter the console tests' default. `n64_cartflash.v` is only
/// named in the branch `FLASH_KIB` selects, so it is added to the sources here.
fn flash_console_design() -> Design {
    let mut sources = n64_bench::core_sources();
    sources.push(n64_bench::file("examples/n64/rtl/n64_cartflash.v"));
    n64_bench::elaborate_top(
        &sources,
        "n64_core",
        &[
            ("EXPANSION", "1".to_owned()),
            ("CACHE", "1".to_owned()),
            ("VCLK_NUM", "2".to_owned()),
            ("VCLK_DEN", "2".to_owned()),
            ("FLASH_KIB", "128".to_owned()),
        ],
    )
}

/// A program that stages two pages of a pattern in RDRAM, programs them into the
/// domain-2 FlashRAM through the real command interface — page mode, a PI DMA
/// that fills the 128-byte page buffer, set-write-page, execute, once a page —
/// then puts the chip in read mode, DMAs both pages back into a second RDRAM
/// region, and prints `ok`. Every FlashRAM command is a 32-bit store to the
/// register at 0x0801_0000, issued through `flashcmd` after PI I/O busy clears,
/// the way the ROM's own `print` waits before each IS-Viewer write.
fn flash_program() -> Image {
    let body = "
main:   li    t0, 0xA0100000               # stage the pattern in RDRAM
        li    t1, 64                        # two pages, 32 words a page
        li    t2, 0xABCD0000
        li    t3, 0x01234567
stage:  sw    t2, 0(t0)
        addu  t2, t2, t3
        addiu t0, t0, 4
        addiu t1, t1, -1
        bnez  t1, stage
        nop

        li    a2, 0xB4000000                # page 0: page mode
        jal   flashcmd
        nop
        li    t0, PI_BASE                   # fill the 128-byte page buffer
        li    t1, 0x00100000
        sw    t1, 0x00(t0)                  # PI_DRAM_ADDR
        li    t1, 0x08000000
        sw    t1, 0x04(t0)                  # PI_CART_ADDR: the page buffer
        li    t1, 127
        sw    t1, 0x08(t0)                  # the fill DMA (RDRAM -> cart)
f0:     lw    t1, 0x10(t0)                  # PI_STATUS: DMA busy
        andi  t1, t1, 1
        bnez  t1, f0
        nop
        li    a2, 0xA5000000                # set write page 0
        jal   flashcmd
        nop
        li    a2, 0xD2000000                # execute: commit the buffer
        jal   flashcmd
        nop

        li    a2, 0xB4000000                # page 1: page mode
        jal   flashcmd
        nop
        li    t0, PI_BASE
        li    t1, 0x00100080                # the second staged page
        sw    t1, 0x00(t0)
        li    t1, 0x08000000
        sw    t1, 0x04(t0)
        li    t1, 127
        sw    t1, 0x08(t0)
f1:     lw    t1, 0x10(t0)
        andi  t1, t1, 1
        bnez  t1, f1
        nop
        li    a2, 0xA5000001                # set write page 1
        jal   flashcmd
        nop
        li    a2, 0xD2000000                # execute
        jal   flashcmd
        nop

        li    a2, 0xF0000000                # read mode
        jal   flashcmd
        nop
        li    t0, PI_BASE                   # both pages -> RDRAM read-back
        li    t1, 0x00200000
        sw    t1, 0x00(t0)                  # PI_DRAM_ADDR
        li    t1, 0x08000000
        sw    t1, 0x04(t0)                  # PI_CART_ADDR: the array
        li    t1, 255
        sw    t1, 0x0C(t0)                  # the read-back DMA (cart -> RDRAM)
f2:     lw    t1, 0x10(t0)
        andi  t1, t1, 1
        bnez  t1, f2
        nop

        la    a0, msg
        li    a1, 2
        jal   print
        nop
done:   b     done
        nop

        # flashcmd: wait for PI I/O busy to clear, then store the 32-bit
        # command in a2 to the FlashRAM command register (physical
        # 0x0801_0000, uncached 0xA8010000). A direct write stands for the
        # slower cartridge bus with I/O busy set; a second write while it is
        # set is dropped, so each command waits first, as `print` does before
        # each buffer write. The PI splits the 32-bit store into the opcode
        # halfword to 0x0801_0000 and the offset halfword to 0x0801_0002, which
        # is how `n64_cartflash` reconstructs a command on the 16-bit bus.
flashcmd:
        li    t9, PI_BASE
fcw:    lw    t8, 0x10(t9)                  # PI_STATUS: I/O busy (bit 1)
        andi  t8, t8, 2
        bnez  t8, fcw
        nop
        li    t8, 0xA8010000
        sw    a2, 0(t8)
        jr    ra
        nop
msg:    .ascii \"ok\"
";
    assemble(&format!("{PRELUDE}\n{body}"), ENTRY, &[])
        .unwrap_or_else(|e| panic!("the flash program: {e}"))
}

/// The RTL's events from the first one at `start`.
fn after_stub(trace: &[Step], start: u64) -> &[Step] {
    let at = trace
        .iter()
        .position(|s| s.pc == start && !s.trap)
        .unwrap_or_else(|| panic!("the RTL never reached {start:#x}"));
    &trace[at..]
}

/// Steps the executor once for each RTL event and compares. A read of PI_STATUS
/// through an unmapped segment at the same instruction, same register, is how
/// far a DMA or a direct write has got: the executor is given the RTL's value
/// and the run goes on. Anything else — a different place, a trap on one side, a
/// value that is not such a poll — is a divergence. `rom` is the cartridge both
/// were given, for reading the instruction of a patch when the program runs
/// from it. Returns the number of events that agreed.
fn lockstep(m: &mut Machine, rom: &[u8], rtl: &[Step]) -> Result<usize, String> {
    let mut agreed = 0usize;
    for (i, want) in rtl.iter().enumerate() {
        let pc = m.cpu.pc;
        let pa = (pc & 0x1FFF_FFFF) as u32;
        let direct = pc >> 30 & 3 == 2;
        let cart = pa.checked_sub(0x1000_0000).map(|o| o as usize);
        let insn = if !direct {
            0
        } else if pa < 0x0080_0000 || (0x0400_0000..0x0400_2000).contains(&pa) {
            m.bus.read(pa)
        } else if let Some(word) = cart.and_then(|o| rom.get(o..o + 4)) {
            u32::from_be_bytes(word.try_into().expect("4 bytes"))
        } else {
            0
        };
        let base = m.cpu.gpr[(insn >> 21 & 31) as usize];
        let got = m.step();
        let same_place = got.trap == want.trap && got.pc == want.pc && got.reg == want.reg;
        if same_place && got.value == want.value {
            agreed += 1;
            continue;
        }
        if same_place && !got.trap && got.reg != 0 {
            let op = insn >> 26;
            let load = matches!(op, 0x20..=0x27 | 0x37);
            let offset = i64::from(i16::from_be_bytes([
                (insn >> 8 & 0xFF) as u8,
                (insn & 0xFF) as u8,
            ]));
            let addr = u32::try_from(base.wrapping_add(offset.cast_unsigned()) & 0xFFFF_FFFF)
                .expect("32 bits");
            let unmapped = (0x8000_0000..0xC000_0000).contains(&addr);
            if load && unmapped && addr & 0x1FFF_FFFF == PI_STATUS {
                m.cpu.gpr[usize::try_from(got.reg).expect("a register")] = want.value;
                agreed += 1;
                continue;
            }
            return Err(format!(
                "event {i}: instruction {insn:#010x} at {pc:#018x} writing r{} differs \
                 (executor {:#018x}, RTL {:#018x}) and is not a PI_STATUS poll",
                got.reg, got.value, want.value
            ));
        }
        return Err(format!(
            "event {i}: the RTL {} at {:#018x} writing r{} = {:#018x}; the executor {} at \
             {:#018x} writing r{} = {:#018x} (instruction {insn:#010x})",
            if want.trap { "trapped" } else { "retired" },
            want.pc,
            want.reg,
            want.value,
            if got.trap { "trapped" } else { "retired" },
            got.pc,
            got.reg,
            got.value
        ));
    }
    Ok(agreed)
}

/// The FlashRAM switched on inside the whole console: a program programs two
/// pages and reads them back through the real command+DMA interface, and is held
/// to the executor — whose flash array is fitted — step for step and byte for
/// byte. See the file header for what this does and does not catch.
#[test]
fn a_console_program_flashes_and_reads_in_lockstep() {
    if !example() {
        return;
    }
    // The pattern pinned at a few indices, worked out independently of the
    // formula, and the silicon identifier, a documented constant neither model
    // derives.
    assert_eq!(pat(0), 0xABCD_0000);
    assert_eq!(pat(1), 0xACF0_4567);
    assert_eq!(pat(FLASH_PATWORDS - 1), 0xF37B_1459);
    assert_eq!(SILICON_ID, 0x1111_8001_00C2_001D);

    let program = flash_program();
    let rom = rom_image(ENTRY, &program);
    let stub = boot_stub(u32::try_from(program.words.len() * 4).expect("a small program"));
    let design = flash_console_design();
    let sdram = sdram_design();
    let mut console = Console::new(&design, &sdram, &stub, &rom, Setup::default());
    console.trace = Some(Vec::new());
    console.run_until(400_000, "the program's text", |c| c.text.len() >= 2);
    for _ in 0..200 {
        console.clock();
    }
    console.check_sdram();
    assert_eq!(console.text(), "ok");
    assert_eq!(console.traps, 0, "an exception was taken");

    // The RTL events from the first instruction after the stub, up to the final
    // loop.
    let trace = console.trace.take().expect("a trace");
    let rtl = after_stub(&trace, sext(ENTRY));
    let done = sext(program.symbol("done"));
    let end = rtl.iter().position(|s| s.pc == done).expect("it finished");
    let rtl = &rtl[..end];

    // The executor with the FlashRAM fitted, booted to what the stub leaves,
    // held to the RTL step for step.
    let mut m = Machine::new(&rom);
    m.bus.fit_save_flash();
    m.boot_direct();
    let agreed = lockstep(&mut m, &rom, rtl).unwrap_or_else(|e| panic!("after agreeing: {e}"));
    assert_eq!(agreed, rtl.len(), "every event agreed");

    // Byte for byte: the pattern, recomputed here, is what the RTL's flash read
    // back into RDRAM, what the executor's model read back, and what the
    // executor's flash array holds — so the in-console command+DMA round trip
    // matches the executor's.
    for i in 0..FLASH_PATWORDS {
        let want = pat(i);
        let at = 0x0020_0000 + 4 * i; // the read-back region
        assert_eq!(console.rdram_word(at), want, "RTL read-back word {i}");
        assert_eq!(m.bus.rdram_word(at), want, "executor read-back word {i}");
        let fb = |b: u32| {
            m.bus
                .flash_byte(FLASH_BASE + 4 * i + b)
                .expect("the flash array is fitted")
        };
        assert_eq!(
            [fb(0), fb(1), fb(2), fb(3)],
            want.to_be_bytes(),
            "executor flash word {i}"
        );
    }
    // The status identifier a game would read in status mode: the documented
    // constant, independent of the round trip above.
    assert_eq!(m.bus.flash_status(), Some(SILICON_ID));
    // Nothing was programmed past the 128 KiB chip.
    assert_eq!(m.bus.flash_byte(FLASH_BASE + FLASH_KIB_BYTES), None);
}

/// A domain-2 cartridge carries at most one save chip, so `n64_core` refuses a
/// build that fits both the save SRAM and the FlashRAM: the `g_two_save_chips`
/// branch is a zero-size array, which fails elaboration ("dimension size must
/// be positive"). This proves the two can never both be muxed onto domain 2 —
/// exactly the invariant the executor's model enforces by fitting `sram` XOR
/// `flash`. It would **not** catch a wrong message or code, only that fitting
/// both is rejected rather than silently letting one win.
#[test]
fn fitting_both_save_chips_is_an_elaboration_error() {
    if !example() {
        return;
    }
    // `elaborate_top` asserts on a diagnostic error, so the refusal is a
    // panic; catch it rather than let it fail the test. The panic message is
    // the rendered diagnostic, shown only if this assertion fails.
    let both = std::panic::catch_unwind(|| {
        let mut sources = n64_bench::core_sources();
        sources.push(n64_bench::file("examples/n64/rtl/n64_cartsave.v"));
        sources.push(n64_bench::file("examples/n64/rtl/n64_cartflash.v"));
        n64_bench::elaborate_top(
            &sources,
            "n64_core",
            &[
                ("SAVE_KIB", "32".to_owned()),
                ("FLASH_KIB", "128".to_owned()),
            ],
        );
    });
    assert!(
        both.is_err(),
        "fitting both a save SRAM and a FlashRAM on domain 2 must fail elaboration"
    );
}
