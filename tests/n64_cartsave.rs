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
//! **What the device-level test would and would not catch.** It would catch
//! the save path storing or returning the wrong bytes, a wrong address
//! decode (the first word past 32 KiB must read open bus, not alias into the
//! chip), a save that does not persist across a read, and the device
//! answering when no chip is fitted. It would **not** catch a fault in how
//! the chip is wired into the console, because it drives the device's own
//! `cart_*` port by hand; the RTL device and the executor's model were also
//! written together, so a shared misreading of how the chip behaves would
//! pass here, and the pinned literals are the one check independent of both.
//!
//! **The in-console test closes the wiring gap.** `n64_core` now takes a
//! `SAVE_KIB` parameter (default 0 = no chip = today's open bus); set to 32
//! it muxes `n64_cartsave` onto the cartridge bus for domain 2 and falls
//! everything else through to the ROM cart, the way `BLKDEV` claims its own
//! window. `a_console_program_saves_and_loads_in_lockstep` runs a CPU
//! program inside the whole console built that way — it PI-DMAs a pattern to
//! `0x0800_0000`, DMAs it back into RDRAM, and prints — and holds it to the
//! executor (with its save SRAM fitted) step for step: every retired
//! instruction agrees but for reads of PI_STATUS, which the RTL's DMA takes
//! real clocks over and the executor's does not, forgiven only at that one
//! address. Then the pattern, recomputed here as an independent oracle, is
//! shown byte for byte in the RTL's read-back RDRAM, in the executor's, and
//! in the executor's save region. It would catch the save window being
//! mis-decoded inside the console, the DMA not reaching the chip, or the
//! read-back returning the wrong bytes through the PI. It would **not**
//! catch anything the program does not do (it saves 256 bytes, not the whole
//! 32 KiB), nor a processor fault both models share, nor FlashRAM or the
//! 64DD. At `SAVE_KIB = 0` the console is byte-for-byte the one without the
//! chip, so every other console test is unchanged.
//!
//! FlashRAM and the 64DD, which also answer domain 2 but as a command
//! interface and a disk rather than flat memory, are follow-ups and are
//! not modelled on either side.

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

// ---------------------------------------------------------------------------
// The save SRAM inside the running console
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

/// PI_STATUS, the one register the save program polls whose value is how long
/// the DMA took: the executor's DMA is instantaneous and the RTL's is not, so
/// a poll reads different values. The lockstep forgives exactly that, at this
/// address, and nothing else.
const PI_STATUS: u32 = 0x0460_0010;

/// The save pattern a word by its index, recomputed as an independent oracle
/// of what the program's staging loop stores: `0x12345678 + i * 0x11111111`.
fn pat(index: u32) -> u32 {
    0x1234_5678u32.wrapping_add(index.wrapping_mul(0x1111_1111))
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

/// The console built with the 32 KiB save SRAM switched on (`SAVE_KIB = 32`),
/// every other parameter the console tests' default. `n64_cartsave.v` is only
/// named in the branch `SAVE_KIB` selects, so it is added to the sources here.
fn save_console_design() -> Design {
    let mut sources = n64_bench::core_sources();
    sources.push(n64_bench::file("examples/n64/rtl/n64_cartsave.v"));
    n64_bench::elaborate_top(
        &sources,
        "n64_core",
        &[
            ("EXPANSION", "1".to_owned()),
            ("CACHE", "1".to_owned()),
            ("VCLK_NUM", "2".to_owned()),
            ("VCLK_DEN", "2".to_owned()),
            ("SAVE_KIB", "32".to_owned()),
        ],
    )
}

/// A program that stages a pattern of `patwords` words into RDRAM, PI-DMAs it
/// into the domain-2 save SRAM at `0x0800_0000`, DMAs it back into a second
/// RDRAM region, and prints `ok`.
fn save_program(patwords: u32) -> Image {
    let dma_len = patwords * 4 - 1;
    let body = format!(
        "
main:   li    t0, 0xA0100000               # stage the pattern in RDRAM
        li    t1, {patwords}
        li    t2, 0x12345678
        li    t3, 0x11111111
stage:  sw    t2, 0(t0)
        addu  t2, t2, t3
        addiu t0, t0, 4
        addiu t1, t1, -1
        bnez  t1, stage
        nop

        li    t0, PI_BASE                   # RDRAM -> the save SRAM
        li    t1, 0x00100000
        sw    t1, 0x00(t0)                  # PI_DRAM_ADDR
        li    t1, 0x08000000
        sw    t1, 0x04(t0)                  # PI_CART_ADDR: domain 2
        li    t1, {dma_len}
        sw    t1, 0x08(t0)                  # the save DMA
w1:     lw    t1, 0x10(t0)                  # PI_STATUS: DMA busy
        andi  t1, t1, 1
        bnez  t1, w1
        nop

        li    t1, 0x00200000                # the save SRAM -> RDRAM
        sw    t1, 0x00(t0)                  # PI_DRAM_ADDR: read-back
        li    t1, 0x08000000
        sw    t1, 0x04(t0)                  # PI_CART_ADDR: domain 2
        li    t1, {dma_len}
        sw    t1, 0x0C(t0)                  # the load DMA
w2:     lw    t1, 0x10(t0)
        andi  t1, t1, 1
        bnez  t1, w2
        nop

        la    a0, msg
        li    a1, 2
        jal   print
        nop
done:   b     done
        nop
msg:    .ascii \"ok\"
"
    );
    assemble(&format!("{PRELUDE}\n{body}"), ENTRY, &[])
        .unwrap_or_else(|e| panic!("the save program: {e}"))
}

/// The RTL's events from the first one at `start`.
fn after_stub(trace: &[Step], start: u64) -> &[Step] {
    let at = trace
        .iter()
        .position(|s| s.pc == start && !s.trap)
        .unwrap_or_else(|| panic!("the RTL never reached {start:#x}"));
    &trace[at..]
}

/// Steps the executor once for each RTL event and compares. A read of
/// PI_STATUS through an unmapped segment at the same instruction, same
/// register, is the DMA's time: the executor is given the RTL's value and the
/// run goes on. Anything else — a different place, a trap on one side, a value
/// that is not such a poll — is a divergence. `rom` is the cartridge both were
/// given, for reading the instruction of a patch when the program runs from
/// it. Returns the number of events that agreed.
fn lockstep(m: &mut Machine, rom: &[u8], rtl: &[Step]) -> Result<usize, String> {
    let mut agreed = 0usize;
    for (i, want) in rtl.iter().enumerate() {
        let pc = m.cpu.pc;
        let pa = (pc & 0x1FFF_FFFF) as u32;
        let direct = pc >> 30 & 3 == 2;
        let cart = pa.checked_sub(0x1000_0000).map(|o| o as usize);
        // The instruction about to run, for the effective address of a
        // patched load. Only places a read changes nothing are looked into.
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

/// The save SRAM switched on inside the whole console: a program saves a
/// pattern and loads it back by PI DMA, and is held to the executor — whose
/// save region is fitted — step for step and byte for byte. See the file
/// header for what this does and does not catch.
#[test]
fn a_console_program_saves_and_loads_in_lockstep() {
    if !example() {
        return;
    }
    const PATWORDS: u32 = 64; // 256 bytes: two of the PI's 128-byte blocks

    let program = save_program(PATWORDS);
    let rom = rom_image(ENTRY, &program);
    let stub = boot_stub(u32::try_from(program.words.len() * 4).expect("a small program"));
    let design = save_console_design();
    let sdram = sdram_design();
    let mut console = Console::new(&design, &sdram, &stub, &rom, Setup::default());
    console.trace = Some(Vec::new());
    console.run_until(300_000, "the program's text", |c| c.text.len() >= 2);
    for _ in 0..200 {
        console.clock();
    }
    console.check_sdram();
    assert_eq!(console.text(), "ok");
    assert_eq!(console.traps, 0, "an exception was taken");

    // The RTL events from the first instruction after the stub, up to the
    // final loop.
    let trace = console.trace.take().expect("a trace");
    let rtl = after_stub(&trace, sext(ENTRY));
    let done = sext(program.symbol("done"));
    let end = rtl.iter().position(|s| s.pc == done).expect("it finished");
    let rtl = &rtl[..end];

    // The executor with the save SRAM fitted, booted to what the stub leaves,
    // held to the RTL step for step.
    let mut m = Machine::new(&rom);
    m.bus.fit_save_sram();
    m.boot_direct();
    let agreed = lockstep(&mut m, &rom, rtl).unwrap_or_else(|e| panic!("after agreeing: {e}"));
    assert_eq!(agreed, rtl.len(), "every event agreed");

    // Byte for byte: the pattern, recomputed here, is what the RTL's save chip
    // read back into RDRAM, what the executor's model read back, and what the
    // executor's save region holds — so the in-console save path matches the
    // executor's through the whole PI round trip.
    for i in 0..PATWORDS {
        let want = pat(i);
        let at = 0x0020_0000 + 4 * i; // the read-back region
        assert_eq!(console.rdram_word(at), want, "RTL read-back word {i}");
        assert_eq!(m.bus.rdram_word(at), want, "executor read-back word {i}");
        let save_byte = |b: u32| {
            m.bus
                .save_byte(0x0800_0000 + 4 * i + b)
                .expect("the save region is fitted")
        };
        assert_eq!(
            [save_byte(0), save_byte(1), save_byte(2), save_byte(3)],
            want.to_be_bytes(),
            "executor save word {i}"
        );
    }
    // Nothing was saved past the 32 KiB chip.
    assert_eq!(m.bus.save_byte(0x0800_8000), None);
}
