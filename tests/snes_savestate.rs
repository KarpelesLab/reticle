//! `examples/snes`, whole-console save-state: stop the machine, read the
//! entire console out, write it back and prove it runs on byte-for-byte.
//!
//! The console at `examples/snes/rtl/snes_console.v` gains a save-state port,
//! built only when it is instantiated with `SS_ENABLE = 1` (the default 0
//! compiles it out; `tests/snes.rs` holds that the default console is
//! unchanged, that its size does not balloon, and that WRAM, VRAM and the
//! ROM stay block RAM). This test builds it with the port on and drives the
//! round-trip on the real hardware model — the processor chip (with its DMA
//! channel files), the picture unit (with VRAM, CGRAM, OAM, the sprite line
//! buffer and the sprite list), the sound module (the `spc700`, the `sdsp`
//! with its registers, voice state and echo history, and the 64 KiB sound
//! RAM), work RAM, the battery SRAM and the board glue — a system clock at a
//! time.
//!
//! The port has two halves. The wire vector `ss_o`/`ss_i` carries every
//! flip-flop that is not in a block RAM, packed as `snes_main` (the processor
//! chip plus the board glue), then the picture unit, then the sound module,
//! then this file's clock-enable phase and sync registers. The addressed
//! streams carry the writable memories, each borrowing the one read/write
//! port its array already has so the default build keeps block RAM.
//!
//! The console has no `en` the way the NES console does: it makes its own
//! clock enables from the single clock. `pause` is the save/restore boundary
//! — it freezes those enables (and pauses the picture unit) without a reset,
//! which `hold` could not give because `hold` drops the sub-blocks into
//! reset. Freezing `aclk_en` low also lets the sound DSP run its current
//! sample to the end and park idle, which is the one point its save is valid;
//! the test steps a settling window after raising `pause` for that reason.
//!
//! The block-RAM read-data registers (work RAM's, the sound RAM's) are the
//! arrays' own output registers, so they are not in `ss_o`. Streaming a RAM
//! out through the shared read port disturbs them, so both the save and the
//! restore end by stepping a short "prime" window with `pause` still high:
//! each register refills from the frozen functional address it will read on,
//! leaving the two paths in the same state at the instant `pause` falls.
//!
//! | Test | What it proves |
//! |------|----------------|
//! | `the_whole_console_saves_runs_restores_and_replays` | a rich mid-flight state saved through the port, run on to `expected`, then restored from the saved image and run the same cycles to `actual`, is bit-for-bit identical on every watched output each clock; and restoring a corrupted memory image makes the replay differ |
//!
//! ## What this would and would not catch
//!
//! The replay runs the restored console free (a fixed controller input the
//! program never reads) and records `vid_*`, `audio_*` and the `dbg_*` lines
//! every clock. A flip-flop that `ss_o` captures but a restore branch drops —
//! or packs at the wrong offset — leaves the restored machine differing from
//! the one that ran on, within the clocks where that bit reaches a watched
//! output. The memory round-trip is held by the broken check at the end:
//! restoring a corrupted image makes the replay diverge, so the streams are
//! load-bearing and not decorative. The program leaves the screen un-blanked
//! with a non-zero backdrop (CGRAM entry 0), so a wrong CGRAM changes every
//! main-screen pixel the window records — which is why corrupting the image
//! is observable even with the background layers off.
//!
//! It would NOT catch a true flip-flop left out of `ss_o` entirely unless
//! that flop feeds one that is captured and reaches a watched output within
//! the replay window; the state inventory was built against the RTL for that
//! reason. The serial transmitter inside `uart` has shift state on no port,
//! so this test builds the console with `UART = 0` to exclude it (a board
//! that keeps the UART must drain it before saving; `snes_main.v` says so).
//! Because both the save and the restore end with the same prime window, the
//! test proves the two paths agree on the block-RAM read registers, not that
//! the prime rebuilds any particular byte.

#![cfg(all(feature = "verilog", feature = "sim"))]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use reticle::diag::Diagnostics;
use reticle::ir::Design;
use reticle::logic::Logic;
use reticle::sim::compiled::{CompileOptions, CompiledSim};
use reticle::sim::{MemoryFiles, NetHandle};
use reticle::source::SourceMap;
use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};

/// The RTL the console is built from: the processor chip and its core, the
/// picture unit, the sound module and its two cores, the serial port, and
/// the console board itself.
const SOURCES: &[&str] = &[
    "ip/cpu/w65c816/rtl/w65c816.v",
    "ip/cpu/cpu5a22/rtl/cpu5a22.v",
    "ip/video/ppu5c77/rtl/ppu5c77.v",
    "ip/cpu/spc700/rtl/spc700.v",
    "ip/audio/sdsp/rtl/sdsp_gauss.v",
    "ip/audio/sdsp/rtl/sdsp.v",
    "ip/audio/snes_apu/rtl/snes_apu_ipl.v",
    "ip/audio/snes_apu/rtl/snes_apu.v",
    "ip/bus/uart/rtl/uart_tx.v",
    "ip/bus/uart/rtl/uart_rx.v",
    "ip/bus/uart/rtl/uart.v",
    "ip/bus/uart/rtl/uart_baud_div.v",
    "examples/snes/rtl/snes_main.v",
    "examples/snes/rtl/snes_console.v",
];

/// The file `snes_console`'s `$readmemh` names for the internal ROM.
const ROM_FILE: &str = "sw/hello.hex";
/// The width of the console save vector, `ss_o`/`ss_i`.
const SS_W: u32 = 4692;

/// `examples/snes`, when this copy of the crate has it.
fn example() -> Option<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/snes");
    if dir.join("reticle.proj").is_file() {
        Some(dir)
    } else {
        println!("skipping: examples/snes is not in this copy of the crate");
        None
    }
}

/// The console elaborated with its save-state port built (`SS_ENABLE = 1`)
/// and the serial port left out (`UART = 0`), from the RTL files alone.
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
        .with_top("snes_console")
        .with_param("SS_ENABLE", "1")
        .with_param("UART", "0");
    let design = elaborate(&refs, &options, &mut diags);
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    design.expect("snes_console elaborates with the save-state port on")
}

/// A small 65C816 program for the test's LoROM cartridge, as the bytes the
/// internal ROM holds by offset. It turns the screen on with a non-zero
/// backdrop, writes the sound module's ports and a little work RAM, and then
/// spins — so the picture unit rasters, the sound module runs and the state
/// evolves while the processor sits in a tight, deterministic loop.
fn program_hex() -> String {
    // A flat image at $8000 (LoROM: offset = address & $7FFF), with the one
    // backward branch patched by hand below.
    let mut code: Vec<u8> = Vec::new();
    // Native mode, 8-bit A, 16-bit index, stack at $1FFF.
    code.extend_from_slice(&[0x78, 0x18, 0xFB]); //       sei : clc : xce
    code.extend_from_slice(&[0xC2, 0x10]); //             rep #$10
    code.extend_from_slice(&[0xE2, 0x20]); //             sep #$20
    code.extend_from_slice(&[0xA2, 0xFF, 0x1F]); //       ldx #$1FFF
    code.push(0x9A); //                                   txs
    // Screen on, full brightness (INIDISP = $0F).
    code.extend_from_slice(&[0xA9, 0x0F, 0x8D, 0x00, 0x21]);
    // CGADD = 0, then four CGRAM data bytes: entry 0 = $2211, entry 1 = $4433,
    // both non-zero, so the backdrop is a visible colour.
    code.extend_from_slice(&[0x9C, 0x21, 0x21]); //       stz $2121
    code.extend_from_slice(&[0xA9, 0x11, 0x8D, 0x22, 0x21]);
    code.extend_from_slice(&[0xA9, 0x22, 0x8D, 0x22, 0x21]);
    code.extend_from_slice(&[0xA9, 0x33, 0x8D, 0x22, 0x21]);
    code.extend_from_slice(&[0xA9, 0x44, 0x8D, 0x22, 0x21]);
    // The sound module's ports $2140/$2141.
    code.extend_from_slice(&[0xA9, 0xAA, 0x8D, 0x40, 0x21]);
    code.extend_from_slice(&[0xA9, 0x55, 0x8D, 0x41, 0x21]);
    // A little work RAM, through the direct page at $0000/$0001.
    code.extend_from_slice(&[0xA9, 0x5A, 0x85, 0x00]);
    code.extend_from_slice(&[0xA9, 0xA5, 0x85, 0x01]);
    // done: inc $00 : bra done  — keep the processor and work RAM busy.
    let done = code.len();
    code.extend_from_slice(&[0xE6, 0x00]); //             inc $00
    code.push(0x80); //                                   bra done
    let next = code.len() + 1;
    let delta = i8::try_from(done as i64 - next as i64).expect("in range");
    code.push(delta.to_le_bytes()[0]);

    // Lay it out by LoROM offset, with the reset vector at $FFFC -> $8000.
    let mut image: BTreeMap<u32, u8> = BTreeMap::new();
    for (i, byte) in code.iter().enumerate() {
        image.insert(u32::try_from(i).expect("small"), *byte);
    }
    image.insert(0xFFFC & 0x7FFF, 0x00);
    image.insert(0xFFFD & 0x7FFF, 0x80);

    let mut out = String::from("// generated by tests/snes_savestate.rs\n");
    let mut expect = None;
    for (offset, byte) in &image {
        if expect != Some(*offset) {
            out.push_str(&format!("@{offset:04x}\n"));
        }
        out.push_str(&format!("{byte:02x}\n"));
        expect = Some(offset + 1);
    }
    out
}

/// One addressed memory stream, as a set of nets and the addresses to walk.
struct Stream {
    name: &'static str,
    addr: NetHandle,
    addr_w: u32,
    /// A read enable, where the array needs one raised to read.
    re: Option<NetHandle>,
    we: NetHandle,
    wdata: NetHandle,
    rdata: NetHandle,
    data_w: u32,
    /// True when the read lands one clock after the address (block RAM),
    /// false when `rdata` is combinational (the register files).
    registered: bool,
    addrs: Vec<u64>,
}

/// The console, stepped one system clock at a time by the compiled simulator.
struct Console<'d> {
    sim: CompiledSim<'d>,
    pause: NetHandle,
    ss_o: NetHandle,
    ss_i: NetHandle,
    ss_we: NetHandle,
    /// The battery-SRAM address, zeroed by the prime step; its read, write
    /// and data lines live in the SRAM `Stream`, which `pause` lets through.
    save_addr: NetHandle,
    /// Every writable memory, in the order the save and the restore walk.
    streams: Vec<Stream>,
    /// The watched outputs, in a fixed order.
    watched: Vec<NetHandle>,
}

/// One clock's worth of watched outputs.
type Sample = Vec<Logic>;

impl<'d> Console<'d> {
    fn boot(design: &'d Design) -> Console<'d> {
        let mut files = MemoryFiles::new();
        files.insert(ROM_FILE, program_hex());
        let options = CompileOptions {
            top: Some("snes_console".to_owned()),
            zero_init: true,
            files: Some(Box::new(files)),
            ..CompileOptions::default()
        };
        let sim = CompiledSim::new(design, options).unwrap_or_else(|problems| {
            let why: Vec<String> = problems
                .iter()
                .map(|i| format!("{}: {}", i.object, i.reason))
                .collect();
            panic!(
                "snes_console is not eligible for the compiled simulator:\n  {}",
                why.join("\n  ")
            )
        });
        let net = |name: &str| {
            sim.net(&format!("snes_console.{name}"))
                .unwrap_or_else(|| panic!("no net `{name}`"))
        };

        // The addresses each memory's stream walks.
        let seq = |n: u64| (0..n).collect::<Vec<u64>>();
        // OAM: 256 words of the low table (bit 8 clear), then 32 bytes of the
        // high table (bit 8 set), matching ppu5c77's addressed port.
        let oam_addrs = {
            let mut a = seq(256);
            a.extend((0..32).map(|i| 0x100 | i));
            a
        };

        let streams = vec![
            Stream {
                name: "cpu channels",
                addr: net("ss_ch_addr"),
                addr_w: 3,
                re: None,
                we: net("ss_ch_we"),
                wdata: net("ss_ch_wdata"),
                rdata: net("ss_ch_rdata"),
                data_w: 96,
                registered: false,
                addrs: seq(8),
            },
            Stream {
                name: "work RAM",
                addr: net("ss_wram_addr"),
                addr_w: 17,
                re: Some(net("ss_wram_re")),
                we: net("ss_wram_we"),
                wdata: net("ss_wram_wdata"),
                rdata: net("ss_wram_rdata"),
                data_w: 8,
                registered: true,
                addrs: seq(131072),
            },
            Stream {
                name: "sound RAM",
                addr: net("ss_aram_addr"),
                addr_w: 16,
                re: Some(net("ss_aram_re")),
                we: net("ss_aram_we"),
                wdata: net("ss_aram_wdata"),
                rdata: net("ss_aram_rdata"),
                data_w: 8,
                registered: true,
                addrs: seq(65536),
            },
            Stream {
                name: "battery SRAM",
                addr: net("save_addr"),
                addr_w: 15,
                re: None,
                we: net("save_we"),
                wdata: net("save_din"),
                rdata: net("save_dout"),
                data_w: 8,
                registered: true,
                addrs: seq(32768),
            },
            Stream {
                name: "VRAM",
                addr: net("ss_vram_addr"),
                addr_w: 15,
                re: None,
                we: net("ss_vram_we"),
                wdata: net("ss_vram_wdata"),
                rdata: net("ss_vram_rdata"),
                data_w: 16,
                registered: true,
                addrs: seq(32768),
            },
            Stream {
                name: "CGRAM",
                addr: net("ss_cgram_addr"),
                addr_w: 8,
                re: None,
                we: net("ss_cgram_we"),
                wdata: net("ss_cgram_wdata"),
                rdata: net("ss_cgram_rdata"),
                data_w: 15,
                registered: true,
                addrs: seq(256),
            },
            Stream {
                name: "OAM",
                addr: net("ss_oam_addr"),
                addr_w: 9,
                re: None,
                we: net("ss_oam_we"),
                wdata: net("ss_oam_wdata"),
                rdata: net("ss_oam_rdata"),
                data_w: 16,
                registered: true,
                addrs: oam_addrs,
            },
            Stream {
                name: "sprite line buffer",
                addr: net("ss_objbuf_addr"),
                addr_w: 8,
                re: None,
                we: net("ss_objbuf_we"),
                wdata: net("ss_objbuf_wdata"),
                rdata: net("ss_objbuf_rdata"),
                data_w: 9,
                registered: true,
                addrs: seq(256),
            },
            Stream {
                name: "sprite list",
                addr: net("ss_objlist_addr"),
                addr_w: 5,
                re: None,
                we: net("ss_objlist_we"),
                wdata: net("ss_objlist_wdata"),
                rdata: net("ss_objlist_rdata"),
                data_w: 7,
                registered: true,
                addrs: seq(32),
            },
            Stream {
                name: "DSP registers",
                addr: net("ss_dsp_reg_addr"),
                addr_w: 7,
                re: None,
                we: net("ss_dsp_reg_we"),
                wdata: net("ss_dsp_reg_din"),
                rdata: net("ss_dsp_reg_dout"),
                data_w: 8,
                registered: false,
                addrs: seq(128),
            },
            Stream {
                name: "DSP voice state",
                addr: net("ss_dsp_vst_addr"),
                addr_w: 3,
                re: None,
                we: net("ss_dsp_vst_we"),
                wdata: net("ss_dsp_vst_din"),
                rdata: net("ss_dsp_vst_dout"),
                data_w: 143,
                registered: false,
                addrs: seq(8),
            },
            Stream {
                name: "DSP echo history",
                addr: net("ss_dsp_fir_addr"),
                addr_w: 3,
                re: None,
                we: net("ss_dsp_fir_we"),
                wdata: net("ss_dsp_fir_din"),
                rdata: net("ss_dsp_fir_dout"),
                data_w: 30,
                registered: false,
                addrs: seq(8),
            },
        ];

        let watched = [
            "vid_valid",
            "vid_x",
            "vid_y",
            "vid_rgb",
            "vid_frame",
            "vid_hsync",
            "vid_vsync",
            "vid_hblank",
            "vid_vblank",
            "audio_valid",
            "audio_l",
            "audio_r",
            "dbg_cycle",
            "dbg_dma",
            "dbg_stopped",
        ]
        .iter()
        .map(|n| net(n))
        .collect();

        let (rst_n, hold, pause) = (net("rst_n"), net("hold"), net("pause"));
        let (ss_o, ss_i, ss_we) = (net("ss_o"), net("ss_i"), net("ss_we"));
        let save_addr = net("save_addr");

        // Every save-state control idle, the cartridge pins fixed, the
        // controllers held. Resolve all these handles up front, so the `net`
        // closure (which borrows `sim`) is done before `sim` is used mutably.
        let zeroed: Vec<(NetHandle, u32)> = [
            ("joy1", 12),
            ("joy2", 12),
            ("cart_hirom", 1),
            ("cart_ram_en", 1),
            ("rom_data", 8),
            ("rom_ready", 1),
            ("ss_we", 1),
            ("pause", 1),
            ("save_we", 1),
            ("save_addr", 15),
            ("save_din", 8),
        ]
        .iter()
        .map(|(n, w)| (net(n), *w))
        .collect();
        let rom_mask = net("cart_rom_mask");
        let ram_mask = net("cart_ram_mask");

        // From here the `net` closure is no longer used, so `sim` is free.
        let mut sim = sim;
        for (handle, width) in zeroed {
            sim.set(handle, Logic::from_u64(0, width));
        }
        sim.set(rom_mask, Logic::from_u64(0x3F_FFFF, 22));
        sim.set(ram_mask, Logic::from_u64(0x7FFF, 15));
        // All memory-stream strobes and addresses low to start.
        for s in &streams {
            sim.set(s.addr, Logic::zero(s.addr_w));
            sim.set(s.we, Logic::zero(1));
            sim.set(s.wdata, Logic::zero(s.data_w));
            if let Some(re) = s.re {
                sim.set(re, Logic::zero(1));
            }
        }
        sim.set(ss_i, Logic::zero(SS_W));
        sim.set(hold, Logic::from_u64(0, 1));
        sim.set(rst_n, Logic::from_u64(0, 1));
        sim.step();
        sim.step();
        sim.set(rst_n, Logic::from_u64(1, 1));
        sim.step();

        Console {
            pause,
            ss_o,
            ss_i,
            ss_we,
            save_addr,
            streams,
            watched,
            sim,
        }
    }

    fn set(&mut self, net: NetHandle, value: u64, width: u32) {
        self.sim.set(net, Logic::from_u64(value, width));
    }

    /// Steps `n` system clocks with the console running.
    fn run(&mut self, n: u64) {
        for _ in 0..n {
            self.sim.step();
        }
    }

    /// Raises `pause` and steps a settling window, long enough for the sound
    /// DSP to finish any sample in flight and park idle — the one point its
    /// save is valid.
    fn pause_and_settle(&mut self) {
        self.set(self.pause, 1, 1);
        self.run(2048);
    }

    fn release(&mut self) {
        self.set(self.pause, 0, 1);
    }

    /// The whole non-block-RAM state, read combinationally while paused.
    fn vector(&mut self) -> Logic {
        self.sim.get(self.ss_o)
    }

    /// Reads one memory out through its stream, paused.
    fn save_stream(&mut self, i: usize) -> Vec<Logic> {
        let s = &self.streams[i];
        let (addr, addr_w, re, rdata, registered) = (s.addr, s.addr_w, s.re, s.rdata, s.registered);
        let addrs = s.addrs.clone();
        if let Some(re) = re {
            self.sim.set(re, Logic::from_u64(1, 1));
        }
        let mut out = Vec::with_capacity(addrs.len());
        for a in addrs {
            self.sim.set(addr, Logic::from_u64(a, addr_w));
            if registered {
                self.sim.step();
            }
            out.push(self.sim.get(rdata));
        }
        if let Some(re) = re {
            self.sim.set(re, Logic::from_u64(0, 1));
        }
        out
    }

    /// Writes one memory back through its stream, paused.
    fn restore_stream(&mut self, i: usize, image: &[Logic]) {
        let s = &self.streams[i];
        let (addr, addr_w, we, wdata) = (s.addr, s.addr_w, s.we, s.wdata);
        let addrs = s.addrs.clone();
        assert_eq!(addrs.len(), image.len(), "{} image size", s.name);
        self.sim.set(we, Logic::from_u64(1, 1));
        for (a, value) in addrs.into_iter().zip(image) {
            self.sim.set(addr, Logic::from_u64(a, addr_w));
            self.sim.set(wdata, value.clone());
            self.sim.step();
        }
        self.sim.set(we, Logic::from_u64(0, 1));
    }

    /// The whole writable state, one image per memory.
    fn save_memories(&mut self) -> Vec<Vec<Logic>> {
        (0..self.streams.len())
            .map(|i| self.save_stream(i))
            .collect()
    }

    fn restore_memories(&mut self, images: &[Vec<Logic>]) {
        for (i, image) in images.iter().enumerate() {
            self.restore_stream(i, image);
        }
    }

    /// Loads the saved vector into the sub-blocks, paused: one clock with
    /// `ss_we` high.
    fn restore_vector(&mut self, vector: &Logic) {
        self.sim.set(self.ss_i, vector.clone());
        self.set(self.ss_we, 1, 1);
        self.sim.step();
        self.set(self.ss_we, 0, 1);
    }

    /// The prime window: with the streams idle and `pause` still high, step a
    /// few clocks so the block-RAM read registers refill from the frozen
    /// functional address. Both the save and the restore end with this, so
    /// the two paths reach `pause` low in the same state.
    fn prime(&mut self) {
        for s in &self.streams {
            self.sim.set(s.addr, Logic::zero(s.addr_w));
        }
        self.sim.set(self.save_addr, Logic::zero(15));
        self.run(4);
    }

    /// Records `n` running clocks, the watched outputs after each.
    fn record(&mut self, n: u64) -> Vec<Sample> {
        (0..n)
            .map(|_| {
                self.sim.step();
                self.watched.iter().map(|h| self.sim.get(*h)).collect()
            })
            .collect()
    }
}

/// How many clocks to record and replay. A line is 1364 system clocks and
/// active pixels come every sixteen, so this spans several lines — enough for
/// many pixels, a `vid_frame`, the sync edges and many processor cycles.
const REPLAY: u64 = 20_000;

#[test]
fn the_whole_console_saves_runs_restores_and_replays() {
    if example().is_none() {
        return;
    }
    let design = design();
    let mut console = Console::boot(&design);

    // --- a rich, mid-flight state -------------------------------------
    // Long enough for the program to set the picture unit up and reach its
    // spin, for the picture unit to be well into a frame, and for the sound
    // module to be running.
    console.run(400_000);
    let reset_vector = {
        let mut fresh = Console::boot(&design);
        fresh.vector()
    };

    // --- save: settle, read the vector, stream the memories, prime -----
    console.pause_and_settle();
    let vector = console.vector();
    assert_ne!(
        vector, reset_vector,
        "the warm-up left the console at reset; the round-trip would be vacuous"
    );
    let images = console.save_memories();
    assert!(
        images.iter().flatten().any(|b| b.to_u64() != Some(0)),
        "the saved memory image is all zero; nothing was captured"
    );
    console.prime();

    // --- run on, recording every watched output each clock -------------
    console.release();
    let expected = console.record(REPLAY);

    // --- restore the save over the console as it now is, and replay ----
    console.pause_and_settle();
    console.restore_memories(&images);
    console.restore_vector(&vector);
    console.prime();
    console.release();
    let actual = console.record(REPLAY);

    assert_eq!(
        expected.len(),
        actual.len(),
        "the two runs differ in length"
    );
    if let Some(clock) = (0..expected.len()).find(|&i| expected[i] != actual[i]) {
        panic!(
            "the restored console diverged from the one that ran on, at replay \
             clock {clock} of {REPLAY}: a flip-flop or memory byte was not carried \
             across the save."
        );
    }

    // --- the break: restore a corrupted image, and the replay must differ.
    //     The backdrop is CGRAM entry 0, which every main-screen pixel shows
    //     while the layers are off, so a wrong CGRAM changes the recorded
    //     pixels — proving the memory round-trip is load-bearing.
    let corrupt: Vec<Vec<Logic>> = images
        .iter()
        .enumerate()
        .map(|(i, image)| {
            let w = console.streams[i].data_w;
            image
                .iter()
                .map(|value| {
                    let bits = value.to_u64().unwrap_or(0) ^ ((1u64 << w.min(63)) - 1);
                    Logic::from_u64(bits, w)
                })
                .collect()
        })
        .collect();
    console.pause_and_settle();
    console.restore_memories(&corrupt);
    console.restore_vector(&vector);
    console.prime();
    console.release();
    let broken = console.record(REPLAY);
    assert!(
        expected != broken,
        "a corrupted memory restore changed nothing; the memory round-trip is not tested"
    );
}
