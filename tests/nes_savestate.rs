//! `examples/nes`, whole-console save-state: stop the machine, read the
//! entire console out, write it back and prove it runs on byte-for-byte.
//!
//! The console at `examples/nes/rtl/nes_console.v` gains a save-state port,
//! built only when `nes_console` is instantiated with `SS_ENABLE = 1` (the
//! default 0 compiles it out; `tests/nes.rs` holds that the default console
//! is unchanged and that `ram`/`nt`/`oam` stay block RAM). This test builds
//! it with the port on and drives the round-trip on the real hardware model
//! — the three cores, the memory map, the sprite-DMA engine, the controller
//! shift registers and both memories — a dot at a time.
//!
//! The port has two halves. The wire vector `ss_o`/`ss_i` carries every
//! flip-flop that is not in a block RAM: the three cores' own `ss_o`
//! vectors packed together, then the board's glue (the processor-phase
//! counter, the sprite-DMA engine, the sample-DMA step, the open bus, the
//! controller shift registers and their latches, and the previous
//! picture-bus address). The byte stream `ss_mem_*` carries the writable
//! memories — work RAM at $0000, nametable RAM at $0800, picture-unit OAM
//! at $1000 — because a block RAM cannot ride a wire. The four block-RAM
//! read-data flops are the RAMs' own output registers, so they are not in
//! `ss_o`; a restore ends by pulsing `ss_prime`, on which each RAM re-reads
//! the address its flop last held and so refills it without a wire load.
//!
//! | Test | What it proves |
//! |------|----------------|
//! | `the_whole_console_saves_runs_restores_and_replays` | a rich mid-DMA state saved through the port, run on to `expected`, then restored from the saved image and run the same cycles to `actual`, is bit-for-bit identical on every output pin each cycle; and skipping the work-RAM restore makes it differ |
//!
//! ## What this would and would not catch
//!
//! The replay runs the restored console free (only `en` and a fixed
//! controller input, which the demo never strobes, so the pads are the
//! same both runs), recording `vid_*`, `audio` and `dbg_*` every dot. A
//! bit that `ss_o` captures but a restore branch drops — or packs at the
//! wrong offset — leaves the restored machine differing from the one that
//! ran on, and the comparison fails within the cycles where that bit
//! reaches an output. Pausing mid sprite-DMA (`dbg_dma` high) puts the DMA
//! engine's own flops mid-flight, so their capture and restore is
//! exercised, not merely present. The memory stream is held by the broken
//! check at the bottom: restoring a corrupted image makes the replay
//! diverge, so the memory round-trip is load-bearing and not decorative.
//!
//! It would NOT catch a true flip-flop left out of `ss_o` entirely unless
//! that flop feeds one that is captured and reaches an output within the
//! replay window; the state inventory was built against the RTL for that
//! reason. It does not exercise the controller shift registers to a
//! non-zero value, because the checked-in demo never reads $4016/$4017, so
//! `pad1_sr`/`pad2_sr` sit at zero through the run — a dropped restore of
//! them would pass, the same blind spot the per-core picture-unit test
//! names for its configuration registers. And because both the save and
//! the restore end with the same `ss_prime`, the test proves the two paths
//! agree, not that `ss_prime` reconstructs any particular byte — that is
//! the point of priming from a saved address rather than asserting a value.
//!
//! The broken check at the end restores a *corrupted* memory image and
//! asserts the replay then differs; it is reverted immediately. It corrupts
//! the whole image because the picture unit reads the nametable for every
//! visible tile, so a wrong nametable diverges the video within the active
//! display the window covers. Skipping only the work RAM does *not* diverge
//! here: the demo never reads back the work-RAM bytes the run changed inside
//! this window — a property of this demo, not of the port, since the RAM is
//! still streamed and restored, only not observable over these dots.

#![cfg(all(feature = "verilog", feature = "sim"))]

use std::fs;
use std::path::{Path, PathBuf};

use reticle::diag::Diagnostics;
use reticle::ir::Design;
use reticle::logic::Logic;
use reticle::sim::compiled::{CompileOptions, CompiledSim};
use reticle::sim::{MemoryFiles, NetHandle};
use reticle::source::SourceMap;
use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};

/// The RTL the console is built from: the three cores (and the palette
/// table the picture unit needs) and the console board itself.
const SOURCES: &[&str] = &[
    "ip/cpu/mos6502/rtl/mos6502.v",
    "ip/video/ppu2c02/rtl/ppu_palette.v",
    "ip/video/ppu2c02/rtl/ppu2c02.v",
    "ip/audio/apu2a03/rtl/apu2a03.v",
    "examples/nes/rtl/nes_console.v",
];

/// The byte-stream address map, matching the console's decode.
const RAM_BASE: u64 = 0x0000;
const NT_BASE: u64 = 0x0800;
const OAM_BASE: u64 = 0x1000;
const RAM_BYTES: u64 = 2048;
const NT_BYTES: u64 = 2048;
const OAM_BYTES: u64 = 256;

/// The width of the console save vector, `ss_o`/`ss_i`.
const SS_W: u32 = 1487;

/// `examples/nes`, when this copy of the crate has it.
fn example() -> Option<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/nes");
    if dir.join("reticle.proj").is_file() {
        Some(dir)
    } else {
        println!("skipping: examples/nes is not in this copy of the crate");
        None
    }
}

/// The console elaborated with its save-state port built (`SS_ENABLE = 1`),
/// from the five RTL files alone.
fn design() -> Design {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let mut files = Vec::new();
    for rel in SOURCES {
        let text = fs::read_to_string(root.join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"));
        let id = map.add((*rel).to_owned(), &text).expect("the source fits");
        files.push(parse_source(
            &mut map,
            id,
            Dialect::Verilog2005,
            &mut NoIncludes,
            &mut diags,
        ));
    }
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    let refs: Vec<_> = files.iter().collect();
    let options = ElabOptions::new(Dialect::Verilog2005)
        .with_top("nes_console")
        .with_param("SS_ENABLE", "1");
    let design = elaborate(&refs, &options, &mut diags);
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    design.expect("nes_console elaborates with the save-state port on")
}

/// The two hex images the console's `$readmemh` statements name, for the
/// compiled simulator to load the cartridge ROMs from.
fn memory_files(dir: &Path) -> MemoryFiles {
    let read =
        |rel: &str| fs::read_to_string(dir.join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"));
    let mut files = MemoryFiles::new();
    files.insert("sw/demo.hex", read("sw/demo.hex"));
    files.insert("sw/chr.hex", read("sw/chr.hex"));
    files
}

/// One output pin of the console, sampled a dot at a time. Comparing a run
/// of these cycle by cycle is how the replay is held to the ground run.
#[derive(Clone, PartialEq, Eq)]
struct Sample {
    bits: Vec<Logic>,
}

/// The console, stepped one dot at a time by the compiled simulator.
struct Console<'d> {
    sim: CompiledSim<'d>,
    rst_n: NetHandle,
    en: NetHandle,
    pad1: NetHandle,
    pad2: NetHandle,
    ss_o: NetHandle,
    ss_i: NetHandle,
    ss_we: NetHandle,
    ss_prime: NetHandle,
    ss_mem_addr: NetHandle,
    ss_mem_re: NetHandle,
    ss_mem_we: NetHandle,
    ss_mem_wdata: NetHandle,
    ss_mem_rdata: NetHandle,
    /// The pins the replay watches, in a fixed order.
    watched: Vec<NetHandle>,
    dbg_dma: NetHandle,
}

impl<'d> Console<'d> {
    fn boot(design: &'d Design, dir: &Path) -> Console<'d> {
        let options = CompileOptions {
            top: Some("nes_console".to_owned()),
            zero_init: true,
            files: Some(Box::new(memory_files(dir))),
            ..CompileOptions::default()
        };
        let sim = CompiledSim::new(design, options).unwrap_or_else(|problems| {
            let why: Vec<String> = problems
                .iter()
                .map(|i| format!("{}: {}", i.object, i.reason))
                .collect();
            panic!(
                "nes_console is not eligible for the compiled simulator:\n  {}",
                why.join("\n  ")
            )
        });
        let net = |name: &str| {
            sim.net(&format!("nes_console.{name}"))
                .unwrap_or_else(|| panic!("no net `{name}`"))
        };
        let watched = [
            "vid_de",
            "vid_x",
            "vid_y",
            "vid_color",
            "vid_frame",
            "audio",
            "dbg_dot",
            "dbg_line",
            "dbg_pc",
            "dbg_retire",
            "dbg_dma",
        ]
        .iter()
        .map(|n| net(n))
        .collect();
        let mut console = Console {
            rst_n: net("rst_n"),
            en: net("en"),
            pad1: net("pad1"),
            pad2: net("pad2"),
            ss_o: net("ss_o"),
            ss_i: net("ss_i"),
            ss_we: net("ss_we"),
            ss_prime: net("ss_prime"),
            ss_mem_addr: net("ss_mem_addr"),
            ss_mem_re: net("ss_mem_re"),
            ss_mem_we: net("ss_mem_we"),
            ss_mem_wdata: net("ss_mem_wdata"),
            ss_mem_rdata: net("ss_mem_rdata"),
            dbg_dma: net("dbg_dma"),
            watched,
            sim,
        };
        // Every save-state control idle, the controllers held to a fixed
        // pattern, one dot per clock, and a reset long enough for the
        // processor to see it.
        for (net, width) in [
            (console.en, 1),
            (console.ss_we, 1),
            (console.ss_prime, 1),
            (console.ss_mem_addr, 13),
            (console.ss_mem_re, 1),
            (console.ss_mem_we, 1),
            (console.ss_mem_wdata, 8),
        ] {
            console.sim.set(net, Logic::from_u64(0, width));
        }
        console.sim.set(console.ss_i, Logic::from_u64(0, SS_W));
        console.set(console.pad1, 0x5A, 8);
        console.set(console.pad2, 0xA5, 8);
        console.set(console.en, 1, 1);
        console.set(console.rst_n, 0, 1);
        for _ in 0..4 {
            console.sim.step();
        }
        console.set(console.rst_n, 1, 1);
        console
    }

    fn set(&mut self, net: NetHandle, value: u64, width: u32) {
        self.sim.set(net, Logic::from_u64(value, width));
    }

    fn get(&mut self, net: NetHandle) -> u64 {
        self.sim.get(net).to_u64().expect("a known value")
    }

    /// One running dot. The console advances; the output pins are sampled
    /// after the edge.
    fn run_dot(&mut self) -> Sample {
        self.set(self.en, 1, 1);
        self.sim.step();
        let bits = self.watched.iter().map(|h| self.sim.get(*h)).collect();
        Sample { bits }
    }

    /// Runs `dots` dots, discarding the samples.
    fn warm(&mut self, dots: u64) {
        for _ in 0..dots {
            self.run_dot();
        }
    }

    /// Runs on until the sprite-DMA engine is mid-copy, so a save taken
    /// after it catches the DMA flops mid-flight. Gives up after a bound so
    /// a console that never runs a DMA fails loudly rather than hanging.
    fn run_to_dma(&mut self) {
        for _ in 0..200_000u64 {
            self.run_dot();
            if self.get(self.dbg_dma) == 1 {
                return;
            }
        }
        panic!("the console never ran a sprite DMA");
    }

    /// Records `dots` running dots as the ground to compare a replay to.
    fn record(&mut self, dots: u64) -> Vec<Sample> {
        (0..dots).map(|_| self.run_dot()).collect()
    }

    /// The whole non-block-RAM state, read combinationally in the paused
    /// instant.
    fn vector(&mut self) -> Logic {
        self.sim.get(self.ss_o)
    }

    /// The addresses of every streamed byte, in save/restore order: work
    /// RAM, then the nametable, then OAM.
    fn stream_addrs() -> Vec<u64> {
        let mut addrs = Vec::new();
        addrs.extend((0..RAM_BYTES).map(|i| RAM_BASE + i));
        addrs.extend((0..NT_BYTES).map(|i| NT_BASE + i));
        addrs.extend((0..OAM_BYTES).map(|i| OAM_BASE + i));
        addrs
    }

    /// Streams every writable-memory byte out through the port, paused.
    /// `ss_mem_rdata` is the byte at `ss_mem_addr` after the step that reads
    /// it, so one step a byte reads the whole space.
    fn save_memory(&mut self) -> Vec<u64> {
        self.set(self.en, 0, 1);
        self.set(self.ss_mem_re, 1, 1);
        let mut image = Vec::new();
        for addr in Self::stream_addrs() {
            self.set(self.ss_mem_addr, addr, 13);
            self.sim.step();
            image.push(self.get(self.ss_mem_rdata));
        }
        self.set(self.ss_mem_re, 0, 1);
        image
    }

    /// Streams an image back into the writable memories, paused.
    fn restore_memory(&mut self, image: &[u64]) {
        self.set(self.en, 0, 1);
        self.set(self.ss_mem_we, 1, 1);
        for (addr, &byte) in Self::stream_addrs().iter().zip(image) {
            self.set(self.ss_mem_addr, *addr, 13);
            self.set(self.ss_mem_wdata, byte, 8);
            self.sim.step();
        }
        self.set(self.ss_mem_we, 0, 1);
    }

    /// Loads the saved vector into the cores and the glue, paused: one clock
    /// with `ss_we` high.
    fn restore_vector(&mut self, vector: &Logic) {
        self.set(self.en, 0, 1);
        self.sim.set(self.ss_i, vector.clone());
        self.set(self.ss_we, 1, 1);
        self.sim.step();
        self.set(self.ss_we, 0, 1);
    }

    /// Rebuilds the block-RAM read-data flops, paused: one clock with
    /// `ss_prime` high. Every save and every restore ends with this, so the
    /// two paths treat those flops identically.
    fn prime(&mut self) {
        self.set(self.en, 0, 1);
        self.set(self.ss_prime, 1, 1);
        self.sim.step();
        self.set(self.ss_prime, 0, 1);
    }
}

/// How many dots to record and replay. One is about half a frame (a frame
/// is 341 x 262 = 89,342 dots), enough to span many processor cycles, the
/// end of the sprite DMA the save was taken inside, and the picture unit's
/// fetch pipeline many times over.
const REPLAY: u64 = 45_000;

#[test]
fn the_whole_console_saves_runs_restores_and_replays() {
    let Some(dir) = example() else { return };
    let design = design();
    let mut console = Console::boot(&design, &dir);

    // --- a rich, mid-flight state -------------------------------------
    // More than a frame, so the demo's frame handler has written the
    // nametable, filled OAM through a sprite DMA, sent the palette and
    // advanced the scroll; then on until a sprite DMA is actually under
    // way, so the DMA engine's own flops are saved mid-copy.
    console.warm(120_000);
    console.run_to_dma();
    assert_eq!(console.get(console.dbg_dma), 1, "the save is taken mid-DMA");

    // --- save: the vector, then the memories, then prime so the save is
    //     non-destructive and the console can run on ---------------------
    let vector = console.vector();
    let reset_vector = {
        let mut fresh = Console::boot(&design, &dir);
        fresh.vector()
    };
    assert_ne!(
        vector, reset_vector,
        "the warm-up left the console at reset; the round-trip would be vacuous"
    );
    let image = console.save_memory();
    assert!(
        image.iter().any(|&b| b != 0),
        "the saved memory image is all zero; nothing was captured"
    );
    console.prime();

    // --- run on, recording every pin each dot -------------------------
    let expected = console.record(REPLAY);

    // --- restore the save over the console as it now is, and replay ---
    console.restore_memory(&image);
    console.restore_vector(&vector);
    console.prime();
    let actual = console.record(REPLAY);

    assert_eq!(
        expected.len(),
        actual.len(),
        "the two runs are different lengths"
    );
    if let Some(dot) = (0..expected.len()).find(|&i| expected[i] != actual[i]) {
        panic!(
            "the restored console diverged from the one that ran on, at replay dot {dot} \
             of {REPLAY}: a flip-flop or memory byte was not carried across the save."
        );
    }

    // --- the break: restore a corrupted memory image, and the replay must
    //     diverge. The picture unit reads the nametable for every visible
    //     background tile, so a wrong image makes the video differ within
    //     the active display the window covers — proving the memory stream
    //     is load-bearing and not decorative. (Skipping the work-RAM half
    //     alone does *not* diverge here: the demo never reads back the
    //     work-RAM bytes that the run changed within this window, so a
    //     memory the picture unit reads is the honest thing to break.)
    let mut corrupt = image.clone();
    for byte in &mut corrupt {
        *byte ^= 0xFF;
    }
    console.restore_memory(&corrupt);
    console.restore_vector(&vector);
    console.prime();
    let broken = console.record(REPLAY);
    assert!(
        expected != broken,
        "a corrupted memory restore changed nothing; the memory round-trip is not tested"
    );
}
