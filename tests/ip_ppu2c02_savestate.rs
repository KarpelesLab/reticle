//! `ip/video/ppu2c02`: the save-state (snapshot/restore) port of the NES
//! picture unit, driven alone, one dot at a time.
//!
//! The block carries two halves of saveable state. Every functional
//! flip-flop, latch and counter rides the `ss_o`/`ss_i` wire vector — the
//! raster position, the processor-visible registers and loopy `v`/`t`, the
//! background fetch pipeline, the sprite evaluator and its second OAM, the
//! palette RAM and the eight sprite output slots. The 256-byte primary OAM
//! is a block RAM, so it cannot ride a wire and has a byte-addressed save
//! port (`ss_oam_*`) that is live only while the block is paused (`en`
//! low), modelled on the SNES cartridge-SRAM `save_*` port.
//!
//! | Test | What it shows |
//! |------|---------------|
//! | `a_saved_state_restores_and_the_block_retraces_itself` | the full vector and the OAM port round-trip: a rich mid-frame state is captured, the block runs free for 2000 dots, the save is restored and the same 2000 dots replay to an identical state trace |
//!
//! ## What this would and would not catch
//!
//! The round-trip replays the block free — no register writes, only `en`
//! and a deterministic `vram_din` that is a pure function of the address
//! the block itself drives — so the raster, the shift registers, the
//! sprite evaluator, every counter and the slots all keep evolving. A bit
//! that `ss_o` captures but a restore branch drops (or packs at the wrong
//! offset) leaves the restored state differing from the save, which the
//! `state() == snapshot` assertion catches outright, and otherwise
//! diverges within a few dots of replay. The OAM port is checked twice:
//! the bytes streamed out through `ss_oam_rdata` must equal the pattern
//! written in during setup (the read path), and they are streamed back
//! through `ss_oam_wdata` before the replay (the write path) — a broken
//! OAM restore makes the evaluator read different bytes and the trace
//! diverges.
//!
//! It would NOT catch a true flip-flop left out of `ss_o` *entirely*,
//! unless that flop feeds one that is captured; the block's state
//! inventory was built exhaustively against the RTL for exactly that
//! reason. Nor does it assert any particular *value* — only that save and
//! restore agree and that the block is deterministic across the two runs.
//!
//! There is a sharper limit worth naming. A dropped restore is caught
//! only for a register whose value *moves* during the free continuation,
//! so that its value at restore time differs from the save: the raster, a
//! shifting background register, `v`, the evaluator, the slots and the
//! flags all qualify. The configuration registers that a free run never
//! touches — `ctrl`, `mask`, `read_buffer`, `io_latch` and the like — sit
//! unchanged across the run, so dropping *their* restore leaves them
//! already equal to the save and the round-trip passes regardless. Their
//! capture-and-restore code is present and reviewed, but this test does
//! not exercise it; a write-driven check would be needed to.
//!
//! Manually breaking one restore (dropping the raster `{dot, line,
//! odd_frame}` reload — a value that advances every dot) was tried while
//! writing this: the test fails at the `state() == snapshot` assertion.
//! Dropping `pal` instead did *not* fail, for exactly the reason above —
//! the palette never changes during the free run. Both were reverted.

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

const SOURCE: &str = "ip/video/ppu2c02/rtl/ppu2c02.v";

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
    let options = ElabOptions::new(Dialect::Verilog2005)
        .with_top("ppu2c02")
        // Build the OAM save port (default-off so a console keeps OAM as
        // block RAM); this is a simulation, where inference does not apply.
        .with_param("SS_ENABLE", "1");
    let design = elaborate(&[&parsed], &options, &mut diags);
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    design.expect("ppu2c02 elaborates")
}

/// A deterministic `vram_din` for a given bus address: a pure function of
/// the address the block drives, so the fetched byte is the same on the
/// ground run and the replay as long as the state (and thus the address)
/// is the same.
fn vram_byte(addr: u64) -> u64 {
    (addr ^ (addr >> 5) ^ 0xA5) & 0xFF
}

/// The distinctive byte stored at OAM offset `a` during setup.
fn oam_byte(a: u64) -> u64 {
    (a.wrapping_mul(7).wrapping_add(0x11)) & 0xFF
}

/// The block with one dot per step.
struct Ppu<'d> {
    sim: CompiledSim<'d>,
    reg_addr: NetHandle,
    reg_din: NetHandle,
    reg_we: NetHandle,
    reg_re: NetHandle,
    en: NetHandle,
    vram_addr: NetHandle,
    vram_din: NetHandle,
    ss_o: NetHandle,
    ss_i: NetHandle,
    ss_we: NetHandle,
    ss_oam_addr: NetHandle,
    ss_oam_we: NetHandle,
    ss_oam_wdata: NetHandle,
    ss_oam_rdata: NetHandle,
}

impl<'d> Ppu<'d> {
    fn boot(design: &'d Design) -> Ppu<'d> {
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
                "ppu2c02 is not eligible for the compiled simulator:\n  {}",
                why.join("\n  ")
            )
        });
        let net = |name: &str| {
            sim.net(&format!("ppu2c02.{name}"))
                .unwrap_or_else(|| panic!("no net `{name}`"))
        };
        let rst_n = net("rst_n");
        let mut ppu = Ppu {
            reg_addr: net("reg_addr"),
            reg_din: net("reg_din"),
            reg_we: net("reg_we"),
            reg_re: net("reg_re"),
            en: net("en"),
            vram_addr: net("vram_addr"),
            vram_din: net("vram_din"),
            ss_o: net("ss_o"),
            ss_i: net("ss_i"),
            ss_we: net("ss_we"),
            ss_oam_addr: net("ss_oam_addr"),
            ss_oam_we: net("ss_oam_we"),
            ss_oam_wdata: net("ss_oam_wdata"),
            ss_oam_rdata: net("ss_oam_rdata"),
            sim,
        };
        for (net, width) in [
            (ppu.reg_addr, 3),
            (ppu.reg_din, 8),
            (ppu.reg_we, 1),
            (ppu.reg_re, 1),
            (ppu.vram_din, 8),
            (ppu.ss_we, 1),
            (ppu.ss_oam_addr, 8),
            (ppu.ss_oam_we, 1),
            (ppu.ss_oam_wdata, 8),
            (rst_n, 1),
        ] {
            ppu.sim.set(net, Logic::from_u64(0, width));
        }
        ppu.sim.set(ppu.ss_i, Logic::from_u64(0, 919));
        ppu.sim.set(ppu.en, Logic::from_u64(1, 1));
        ppu.sim.step();
        ppu.sim.step();
        ppu.sim.set(rst_n, Logic::from_u64(1, 1));
        ppu
    }

    fn get(&mut self, net: NetHandle) -> u64 {
        self.sim.get(net).to_u64().expect("two-state")
    }

    /// One running dot, feeding `vram_din` from the address the block
    /// presents so the fetch is deterministic across runs.
    fn step(&mut self) {
        let addr = self.get(self.vram_addr);
        self.sim
            .set(self.vram_din, Logic::from_u64(vram_byte(addr), 8));
        self.sim.set(self.en, Logic::from_u64(1, 1));
        self.sim.step();
    }

    fn run(&mut self, dots: u64) {
        for _ in 0..dots {
            self.step();
        }
    }

    /// A dot that writes register `reg` (0-7, i.e. $2000 + reg).
    fn write(&mut self, reg: u64, value: u64) {
        let addr = self.get(self.vram_addr);
        self.sim
            .set(self.vram_din, Logic::from_u64(vram_byte(addr), 8));
        self.sim.set(self.reg_addr, Logic::from_u64(reg, 3));
        self.sim.set(self.reg_din, Logic::from_u64(value, 8));
        self.sim.set(self.reg_we, Logic::from_u64(1, 1));
        self.sim.set(self.en, Logic::from_u64(1, 1));
        self.sim.step();
        self.sim.set(self.reg_we, Logic::from_u64(0, 1));
    }

    /// The functional state on the `ss_o` wire vector.
    fn state(&mut self) -> Logic {
        self.sim.get(self.ss_o)
    }

    /// Streams the 256 bytes of primary OAM out through the save port,
    /// paused. `ss_oam_rdata` is the byte at `ss_oam_addr` one clock behind
    /// the address, so each byte is read after its step.
    fn oam_save(&mut self) -> Vec<u64> {
        self.sim.set(self.en, Logic::from_u64(0, 1));
        self.sim.set(self.ss_oam_we, Logic::from_u64(0, 1));
        let mut bytes = Vec::with_capacity(256);
        for a in 0..256u64 {
            self.sim.set(self.ss_oam_addr, Logic::from_u64(a, 8));
            self.sim.step();
            bytes.push(self.get(self.ss_oam_rdata));
        }
        bytes
    }

    /// Streams 256 bytes back into primary OAM through the save port,
    /// paused.
    fn oam_restore(&mut self, bytes: &[u64]) {
        self.sim.set(self.en, Logic::from_u64(0, 1));
        self.sim.set(self.ss_oam_we, Logic::from_u64(1, 1));
        for (a, &b) in bytes.iter().enumerate() {
            self.sim.set(self.ss_oam_addr, Logic::from_u64(a as u64, 8));
            self.sim.set(self.ss_oam_wdata, Logic::from_u64(b, 8));
            self.sim.step();
        }
        self.sim.set(self.ss_oam_we, Logic::from_u64(0, 1));
    }

    /// Loads a captured state, the block paused. One clock with `ss_we`
    /// high and `en` low loads the whole vector.
    fn restore(&mut self, snapshot: &Logic) {
        self.sim.set(self.ss_i, snapshot.clone());
        self.sim.set(self.ss_we, Logic::from_u64(1, 1));
        self.sim.set(self.en, Logic::from_u64(0, 1));
        self.sim.step();
        self.sim.set(self.ss_we, Logic::from_u64(0, 1));
    }
}

/// Save the whole block mid-frame, run on, restore the save, and run the
/// same dots again: the state `ss_o` must retrace itself exactly, and the
/// OAM save port must round-trip the 256 bytes it holds.
#[test]
fn a_saved_state_restores_and_the_block_retraces_itself() {
    let design = design();
    let mut ppu = Ppu::boot(&design);

    // ---- a rich, mid-frame state -------------------------------------
    // Fill primary OAM through $2004 with a distinctive pattern, while
    // rendering is off so the writes land.
    ppu.write(3, 0x00); // OAMADDR = 0
    for a in 0..256u64 {
        ppu.write(4, oam_byte(a)); // $2004, auto-increments OAMADDR
    }

    // Fill the palette RAM: point $2006 at $3F00, then 32 $2007 writes.
    ppu.write(6, 0x3F);
    ppu.write(6, 0x00);
    for i in 0..32u64 {
        ppu.write(7, (i ^ 0x2D) & 0x3F);
    }

    // Scroll and address latches, both toggles of `w`.
    ppu.write(5, 0x5D); // fine X + coarse X
    ppu.write(5, 0xA7); // fine Y + coarse Y
    ppu.write(6, 0x21); // v/t high
    ppu.write(6, 0x08); // v/t low, copies to v

    // Turn rendering on: NMI on, 8x16 sprites, both enables, left columns.
    ppu.write(0, 0xB8); // $2000
    ppu.write(1, 0x1E); // $2001: bg + sprites + both left columns

    // Run well into the frame so the fetch pipeline, the evaluator, the
    // second OAM, the slots and the flags are all partway through.
    ppu.run(6000);

    let snapshot = ppu.state();
    let reset_state = Ppu::boot(&design).state();
    assert_ne!(
        snapshot, reset_state,
        "setup left the block at reset; the round-trip would be vacuous"
    );

    // The OAM read port: the pattern written in during setup comes back.
    let oam_bytes = ppu.oam_save();
    let expected: Vec<u64> = (0..256u64).map(oam_byte).collect();
    assert_eq!(oam_bytes, expected, "the OAM save port read a wrong byte");

    // ---- ground truth: the state each dot for a while ----------------
    let ground: Vec<Logic> = (0..2000)
        .map(|_| {
            ppu.step();
            ppu.state()
        })
        .collect();

    // ---- restore the save and replay ---------------------------------
    // OAM first (streamed, paused), then the register vector.
    ppu.oam_restore(&oam_bytes);
    ppu.restore(&snapshot);
    assert_eq!(
        ppu.state(),
        snapshot,
        "restore did not reproduce the saved state"
    );

    let replay: Vec<Logic> = (0..2000)
        .map(|_| {
            ppu.step();
            ppu.state()
        })
        .collect();

    assert_eq!(
        ground, replay,
        "the restored block did not retrace its state"
    );
}
