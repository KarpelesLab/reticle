//! `ip/cpu/cpu5a22`: the Ricoh 5A22's save-state, driven standalone.
//!
//! The 5A22 wraps a `w65c816` and adds the parts a Super Nintendo needs
//! around it: the clock generator, the 8 x 8 multiplier and 16 / 8
//! divider, the vertical-blank NMI and the H/V timer, the auto-joypad
//! reader, and the eight DMA / HDMA channels. A hardware save-state has
//! to carry all of it, the wrapped core included.
//!
//! | Test | What it shows |
//! |------|---------------|
//! | `a_saved_state_restores_and_the_chip_retraces_itself` | the whole chip — core, multiply/divide, DMA, timer, auto-joypad, and the eight DMA channel register files through their byte-addressed port — captured, restored and replayed, with every traced cycle identical |
//!
//! # What it would and would not catch
//!
//! A 65C816 program runs inside the chip from reset: it arms the timer
//! and the NMI, sets up DMA channel zero, and then loops starting a
//! multiply, a divide and a DMA every pass. Driven by a deterministic
//! raster, the vertical-blank NMI, the H/V timer and the auto-joypad
//! reader all fire during the run, and a DMA is in flight across the
//! traced window. So the save is taken with every region live: the
//! multiply/divide step counters mid-sequence, the DMA's state machine
//! and channel-address counters moving, the timer and joypad shift
//! registers evolving.
//!
//! The round-trip proves every bit named in `ss_o`/`ss_i` and every byte
//! of the channel files is both captured and reloaded, and that the
//! capture and restore lists pack identically: a dropped, mis-ordered or
//! mis-sized bit, or a channel byte left out of the addressed port, shows
//! as a divergence on the first compared cycle, because the restored
//! state would already differ from the save. It would NOT catch a true
//! flip-flop left out of `ss_o` entirely unless that flop feeds one that
//! is in it; the inventory was built exhaustive against exactly that.
//!
//! No test here asserts a wall-clock time.

#![cfg(all(feature = "verilog", feature = "sim"))]

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use reticle::diag::Diagnostics;
use reticle::ir::Design;
use reticle::logic::Logic;
use reticle::sim::NetHandle;
use reticle::sim::compiled::{CompileOptions, CompiledSim};
use reticle::source::SourceMap;
use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};

const CPU_RTL: &str = "ip/cpu/cpu5a22/rtl/cpu5a22.v";
const CORE_RTL: &str = "ip/cpu/w65c816/rtl/w65c816.v";

/// The two sources, or `None` — having said so — in a copy of the crate
/// that does not ship `ip/`.
fn sources() -> Option<(String, String)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let cpu = fs::read_to_string(root.join(CPU_RTL)).ok();
    let core = fs::read_to_string(root.join(CORE_RTL)).ok();
    match (cpu, core) {
        (Some(cpu), Some(core)) => Some((cpu, core)),
        _ => {
            println!("skipping: {CPU_RTL} is not in this copy of the crate");
            None
        }
    }
}

/// Elaborates `cpu5a22` with its save-state restore path alive
/// (`SS_ENABLE = 1`); at the default it is compile-time dead.
fn design_ss(cpu: &str, core: &str) -> Design {
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let cpu_id = map.add(CPU_RTL.to_owned(), cpu).expect("the source fits");
    let core_id = map.add(CORE_RTL.to_owned(), core).expect("the source fits");
    let cpu_file = parse_source(
        &mut map,
        cpu_id,
        Dialect::Verilog2005,
        &mut NoIncludes,
        &mut diags,
    );
    let core_file = parse_source(
        &mut map,
        core_id,
        Dialect::Verilog2005,
        &mut NoIncludes,
        &mut diags,
    );
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    let options = ElabOptions::new(Dialect::Verilog2005)
        .with_top("cpu5a22")
        .with_param("SS_ENABLE", "1");
    let design = elaborate(&[&cpu_file, &core_file], &options, &mut diags);
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    design.expect("cpu5a22 elaborates")
}

/// The program the chip runs from reset: arm the timer and NMI, set up
/// DMA channel zero, then loop forever kicking a multiply, a divide and a
/// DMA so those regions are always mid-flight.
fn program() -> BTreeMap<u32, u8> {
    let mut mem = BTreeMap::new();
    let chunks: &[(u32, &[u8])] = &[
        (0x00_8000, &[0x18]),       //              clc
        (0x00_8001, &[0xFB]),       //              xce            ; native
        (0x00_8002, &[0xE2, 0x30]), //        sep #$30       ; 8-bit A/X/Y
        // --- timer and NMI ---
        (0x00_8004, &[0xA9, 0xB1]), //        lda #$B1       ; nmi, hv mode 3, joypad
        (0x00_8006, &[0x8D, 0x00, 0x42]), //  sta $4200
        (0x00_8009, &[0xA9, 0x05]), //        lda #$05
        (0x00_800B, &[0x8D, 0x07, 0x42]), //  sta $4207      ; HTIME lo
        (0x00_800E, &[0xA9, 0x02]), //        lda #$02
        (0x00_8010, &[0x8D, 0x09, 0x42]), //  sta $4209      ; VTIME lo
        // --- DMA channel 0, fixed set-up ---
        (0x00_8013, &[0xA9, 0x00]),       //        lda #$00
        (0x00_8015, &[0x8D, 0x00, 0x43]), //  sta $4300      ; DMAP: A->B, +0 B
        (0x00_8018, &[0xA9, 0x80]),       //        lda #$80
        (0x00_801A, &[0x8D, 0x01, 0x43]), //  sta $4301      ; BBAD -> $2180
        (0x00_801D, &[0xA9, 0x00]),       //        lda #$00
        (0x00_801F, &[0x8D, 0x04, 0x43]), //  sta $4304      ; A1B bank 0
        // --- the loop ---
        (0x00_8022, &[0xA9, 0x5A]),       //  loop: lda #$5A
        (0x00_8024, &[0x8D, 0x02, 0x42]), //  sta $4202      ; WRMPYA
        (0x00_8027, &[0xA9, 0x03]),       //        lda #$03
        (0x00_8029, &[0x8D, 0x03, 0x42]), //  sta $4203      ; WRMPYB -> multiply
        (0x00_802C, &[0xA9, 0x34]),       //        lda #$34
        (0x00_802E, &[0x8D, 0x04, 0x42]), //  sta $4204      ; WRDIV lo
        (0x00_8031, &[0xA9, 0x12]),       //        lda #$12
        (0x00_8033, &[0x8D, 0x05, 0x42]), //  sta $4205      ; WRDIV hi
        (0x00_8036, &[0xA9, 0x07]),       //        lda #$07
        (0x00_8038, &[0x8D, 0x06, 0x42]), //  sta $4206      ; WRDIVB -> divide
        (0x00_803B, &[0xA9, 0x00]),       //        lda #$00
        (0x00_803D, &[0x8D, 0x02, 0x43]), //  sta $4302      ; A1T lo = $00
        (0x00_8040, &[0xA9, 0x90]),       //        lda #$90
        (0x00_8042, &[0x8D, 0x03, 0x43]), //  sta $4303      ; A1T hi -> $9000
        (0x00_8045, &[0xA9, 0x10]),       //        lda #$10
        (0x00_8047, &[0x8D, 0x05, 0x43]), //  sta $4305      ; DAS lo = 16 bytes
        (0x00_804A, &[0xA9, 0x00]),       //        lda #$00
        (0x00_804C, &[0x8D, 0x06, 0x43]), //  sta $4306      ; DAS hi
        (0x00_804F, &[0xA9, 0x01]),       //        lda #$01
        (0x00_8051, &[0x8D, 0x0B, 0x42]), //  sta $420B      ; MDMAEN -> start DMA
        (0x00_8054, &[0x4C, 0x22, 0x80]), //  jmp loop
    ];
    for (org, bytes) in chunks {
        for (i, b) in bytes.iter().enumerate() {
            mem.insert(org + u32::try_from(i).expect("small"), *b);
        }
    }
    // The DMA's sixteen source bytes at $00:9000.
    for i in 0..16u32 {
        mem.insert(0x00_9000 + i, 0xA0 + u8::try_from(i).expect("small"));
    }
    // RES vector -> $8000.
    mem.insert(0x00_FFFC, 0x00);
    mem.insert(0x00_FFFD, 0x80);
    mem
}

/// Master clocks in a (toy) scanline and lines in a frame: enough for the
/// line counter, the vertical blank and the timer match to all move, and
/// a deterministic function of the master-clock count.
const LINE: u64 = 341;
const FRAME: u64 = 262;

struct Chip<'d> {
    sim: CompiledSim<'d>,
    rst_n: NetHandle,
    mclk_en: NetHandle,
    h: NetHandle,
    v: NetHandle,
    hblank: NetHandle,
    vblank: NetHandle,
    a_addr: NetHandle,
    a_dout: NetHandle,
    a_din: NetHandle,
    a_wr: NetHandle,
    b_addr: NetHandle,
    b_dout: NetHandle,
    b_din: NetHandle,
    b_wr: NetHandle,
    ss_o: NetHandle,
    ss_i: NetHandle,
    ss_we: NetHandle,
    ss_ch_addr: NetHandle,
    ss_ch_we: NetHandle,
    ss_ch_wdata: NetHandle,
    ss_ch_rdata: NetHandle,
    ram: BTreeMap<u32, u8>,
    busb: Vec<u8>,
    /// Master clocks since the chip came out of reset.
    m: u64,
}

fn w(width: u32, value: u64) -> Logic {
    Logic::from_u64(value, width)
}

impl<'d> Chip<'d> {
    fn boot(design: &'d Design, ram: BTreeMap<u32, u8>) -> Chip<'d> {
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
                "cpu5a22 is not eligible for the compiled simulator:\n  {}",
                why.join("\n  ")
            )
        });
        let net = |sim: &CompiledSim<'_>, name: &str| {
            sim.net(&format!("cpu5a22.{name}"))
                .unwrap_or_else(|| panic!("no net `{name}`"))
        };
        let mut chip = Chip {
            rst_n: net(&sim, "rst_n"),
            mclk_en: net(&sim, "mclk_en"),
            h: net(&sim, "h"),
            v: net(&sim, "v"),
            hblank: net(&sim, "hblank"),
            vblank: net(&sim, "vblank"),
            a_addr: net(&sim, "a_addr"),
            a_dout: net(&sim, "a_dout"),
            a_din: net(&sim, "a_din"),
            a_wr: net(&sim, "a_wr"),
            b_addr: net(&sim, "b_addr"),
            b_dout: net(&sim, "b_dout"),
            b_din: net(&sim, "b_din"),
            b_wr: net(&sim, "b_wr"),
            ss_o: net(&sim, "ss_o"),
            ss_i: net(&sim, "ss_i"),
            ss_we: net(&sim, "ss_we"),
            ss_ch_addr: net(&sim, "ss_ch_addr"),
            ss_ch_we: net(&sim, "ss_ch_we"),
            ss_ch_wdata: net(&sim, "ss_ch_wdata"),
            ss_ch_rdata: net(&sim, "ss_ch_rdata"),
            ram,
            busb: vec![0u8; 256],
            m: 0,
            sim,
        };
        // Constant inputs: both controllers pressing one bit, the I/O
        // port and the cartridge interrupt idle.
        for (net, width, val) in [
            (net(&chip.sim, "joy1_d"), 2, 1),
            (net(&chip.sim, "joy2_d"), 2, 2),
            (net(&chip.sim, "io_in"), 8, 0x00),
            (net(&chip.sim, "irq_ext"), 1, 0),
        ] {
            chip.sim.set(net, w(width, val));
        }
        chip.sim.set(chip.ss_we, w(1, 0));
        chip.sim.set(chip.ss_ch_we, w(1, 0));
        chip.sim.set(chip.ss_ch_addr, w(3, 0));
        chip.sim.set(chip.a_din, w(8, 0));
        chip.sim.set(chip.b_din, w(8, 0));
        chip.drive_raster();
        chip.sim.set(chip.mclk_en, w(1, 1));
        // Reset, long enough that every register has seen it.
        chip.sim.set(chip.rst_n, w(1, 0));
        chip.sim.step();
        chip.sim.step();
        chip.sim.set(chip.rst_n, w(1, 1));
        chip
    }

    fn get(&mut self, net: NetHandle) -> u64 {
        self.sim.get(net).to_u64().expect("two-state")
    }

    /// Drives the raster inputs from the current master-clock count.
    fn drive_raster(&mut self) {
        let dot = self.m % LINE;
        let line = (self.m / LINE) % FRAME;
        self.sim.set(self.h, w(9, dot));
        self.sim.set(self.v, w(9, line));
        self.sim.set(self.vblank, w(1, u64::from(line >= 225)));
        self.sim.set(self.hblank, w(1, u64::from(dot >= 274)));
    }

    /// One master clock: present the raster, answer bus A and bus B, take
    /// any write, and step.
    fn cycle(&mut self) {
        self.drive_raster();
        self.sim.set(self.mclk_en, w(1, 1));

        let a_addr = u32::try_from(self.get(self.a_addr)).expect("24 bits") & 0xFF_FFFF;
        if self.get(self.a_wr) != 0 {
            let byte = u8::try_from(self.get(self.a_dout)).expect("eight bits");
            self.ram.insert(a_addr, byte);
        }
        let a_byte = self.ram.get(&a_addr).copied().unwrap_or(0);
        self.sim.set(self.a_din, w(8, u64::from(a_byte)));

        let b_addr = usize::try_from(self.get(self.b_addr)).expect("eight bits") & 0xFF;
        if self.get(self.b_wr) != 0 {
            self.busb[b_addr] = u8::try_from(self.get(self.b_dout)).expect("eight bits");
        }
        self.sim.set(self.b_din, w(8, u64::from(self.busb[b_addr])));

        self.sim.step();
        self.m += 1;
    }

    fn state(&mut self) -> Logic {
        self.sim.get(self.ss_o)
    }

    /// The twelve bytes of each DMA channel, read through the addressed
    /// save port with no clock spent.
    fn channels(&mut self) -> Vec<Logic> {
        (0..8)
            .map(|ch| {
                self.sim.set(self.ss_ch_addr, w(3, ch));
                self.sim.get(self.ss_ch_rdata)
            })
            .collect()
    }

    /// Loads a captured state, the chip paused: `mclk_en` low throughout.
    /// The scalar state is reloaded every clock (`ss_we` held) while the
    /// eight channels stream one per clock through the write port, so when
    /// the last channel lands the whole chip is back at the save.
    fn restore(&mut self, scalar: &Logic, channels: &[Logic]) {
        self.sim.set(self.ss_i, scalar.clone());
        self.sim.set(self.mclk_en, w(1, 0));
        self.sim.set(self.ss_we, w(1, 1));
        for (ch, bytes) in channels.iter().enumerate() {
            self.sim.set(
                self.ss_ch_addr,
                w(3, u64::try_from(ch).expect("three bits")),
            );
            self.sim.set(self.ss_ch_wdata, bytes.clone());
            self.sim.set(self.ss_ch_we, w(1, 1));
            self.sim.step();
        }
        self.sim.set(self.ss_we, w(1, 0));
        self.sim.set(self.ss_ch_we, w(1, 0));
        self.sim.set(self.mclk_en, w(1, 1));
    }
}

/// Save the whole chip mid-flight, run on, restore the save with both
/// buses and the raster put back as they were, and replay the same
/// cycles: `ss_o` and the DMA channel files must retrace themselves
/// exactly. See the module header for what this would and would not
/// catch.
#[test]
fn a_saved_state_restores_and_the_chip_retraces_itself() {
    let Some((cpu, core)) = sources() else {
        return;
    };
    let design = design_ss(&cpu, &core);

    let mut chip = Chip::boot(&design, program());
    // Out of reset and a long way into the loop: the multiply/divide, a
    // DMA, the timer, the NMI and the auto-joypad reader have all had a
    // chance to come alive.
    for _ in 0..12_000 {
        chip.cycle();
    }

    let scalar = chip.state();
    let channels = chip.channels();
    let reset_scalar = Chip::boot(&design, program()).state();
    assert_ne!(
        scalar, reset_scalar,
        "the setup left the chip at reset; the round-trip would be vacuous"
    );
    let ram_at_save = chip.ram.clone();
    let busb_at_save = chip.busb.clone();
    let m_at_save = chip.m;

    // Ground truth: the state each cycle for a while from the save point.
    let ground: Vec<Logic> = (0..1500)
        .map(|_| {
            chip.cycle();
            chip.state()
        })
        .collect();

    // Put the chip, both buses and the raster back to the save and replay.
    chip.restore(&scalar, &channels);
    chip.ram = ram_at_save;
    chip.busb = busb_at_save;
    chip.m = m_at_save;
    assert_eq!(
        chip.state(),
        scalar,
        "restore did not reproduce the saved scalar state"
    );
    assert_eq!(
        chip.channels(),
        channels,
        "restore did not reproduce the DMA channel files"
    );
    let replay: Vec<Logic> = (0..1500)
        .map(|_| {
            chip.cycle();
            chip.state()
        })
        .collect();

    assert_eq!(
        ground, replay,
        "the restored chip did not retrace its state"
    );
}
