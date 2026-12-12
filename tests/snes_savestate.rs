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
//! **What a board has to count, and what it does not.** A save and a
//! restore each wait 2048 clocks after raising `pause`, for the DSP; that
//! is the board's and the tests' `pause_and_settle`. Nothing else is
//! counted here, because the
//! console counts it (`snes_console.v`, at the port): it takes the vector
//! into a register in the one clock of `ss_we` and holds the load on its
//! registers for as long as the board's multicycle exceptions need; it
//! stands still for some clocks after `pause` falls, so that each block
//! RAM's read register — the array's own, not in `ss_o`, and left by a
//! stream holding the stream's last word — reads again at the address the
//! console had; and with the ROM outside it does not run until the ROM
//! port has the byte at the restored address. These tests used to step a
//! four-clock "prime" with `pause` high before every release, and with the
//! ROM outside four was too few. They now lower `pause` in the clock after
//! `ss_we`, put something else on `ss_i`, and wait for `ss_busy`.
//!
//! | Test | What it proves |
//! |------|----------------|
//! | `the_whole_console_saves_runs_restores_and_replays` | a rich mid-flight state saved through the port, run on to `expected`, then restored from the saved image and run the same cycles to `actual`, is bit-for-bit identical on every watched output each clock; and restoring a corrupted memory image makes the replay differ |
//! | `a_rom_outside_is_waited_for_and_left_alone_while_the_console_stands_still` | the same round trip with `ROM_INTERNAL = 0` and a ROM sixteen clocks slow: bit-for-bit, `rom_late` never; `rom_quiet` is high while the console stands still and no `rom_rd` comes within twelve clocks of one, the restore's own read included |
//! | `only_the_wait_for_the_rom_keeps_a_fast_restore_from_a_stale_byte` | with both of the console's waits cut to a clock, eight restores leave `rom_late` low; with the wait for the ROM port taken out as well, it rises |
//! | `a_console_stopped_and_let_go_draws_and_plays_what_it_would_have` | a console stopped two thousand times, in every clock of a dot, puts out the pixels and the samples of one left alone, in order; one that stops in a master clock, as the console did, loses a pixel |
//! | `the_console_with_the_port_keeps_its_memories_in_block_ram` | mapped onto an XC7A100T with the port built and the ROM outside, VRAM, OAM, CGRAM, the line buffer, work RAM, battery RAM and the sound RAM are block RAM, and the distributed RAM is a small part of what the part has |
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
//!
//! **No test here can see why the load is held for several clocks.** The
//! two processors' registers are given two and four clock periods by a
//! board's timing exceptions, and whether a one-clock load reaches them is
//! a question of delays on a part, which a simulation does not have. What
//! is held is what the hold must not break: that a vector taken in one
//! clock and loaded for eight restores the console bit for bit, with
//! `ss_i` changed under it. The two replays also prove less than they
//! look: both runs resume through the same waits, so they show the two
//! paths agree on the block-RAM read registers, not that a wait rebuilds
//! any particular byte. The fourth test is the one with something outside
//! to compare with, a console never stopped; it compares pixels and
//! samples in order and not the clocks they came on, since a stop moves
//! those, and the program in it writes no picture register after its
//! first few hundred cycles, so a register write lost to a stop would
//! pass it.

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

mod jobs;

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
/// and the serial port left out (`UART = 0`), from the RTL files alone, with
/// the ROM inside.
fn design() -> Design {
    design_with(&[], None)
}

/// The same with more parameters set, and with one piece of the console's
/// own source replaced when a test plants a fault.
fn design_with(params: &[(&str, &str)], fault: Option<(&str, &str)>) -> Design {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let mut files = Vec::new();
    for rel in SOURCES {
        let mut text = fs::read_to_string(root.join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"));
        if let Some((from, to)) = fault
            && rel.ends_with("snes_console.v")
        {
            assert_eq!(
                text.matches(from).count(),
                1,
                "the fault does not name exactly one place in {rel}"
            );
            text = text.replace(from, to);
        }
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
    let mut options = ElabOptions::new(Dialect::Verilog2005)
        .with_top("snes_console")
        .with_param("SS_ENABLE", "1")
        .with_param("UART", "0");
    for (name, value) in params {
        options = options.with_param(*name, *value);
    }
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
    let image = program_image();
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

/// The same program by offset into the cartridge, for a ROM the bench holds.
fn program_image() -> BTreeMap<u32, u8> {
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
    image
}

/// A ROM outside the console, as slow as the port allows a board's to be
/// without more: the byte is there `latency` clocks after `rom_rd`.
struct ExtRom {
    image: BTreeMap<u32, u8>,
    latency: u64,
    rom_addr: NetHandle,
    rom_rd: NetHandle,
    rom_data: NetHandle,
    rom_ready: NetHandle,
    rom_late: NetHandle,
    rom_quiet: NetHandle,
    /// Clocks until the byte asked for is there; 0 when none is owed.
    owed: u64,
    /// Clocks since `rom_quiet` was last high, and the fewest a `rom_rd`
    /// ever came after one.
    since_quiet: u64,
    least_after_quiet: u64,
    reads: u64,
    quiets_while_paused: u64,
}

/// What `rom_quiet` promises: no `rom_rd` for this many clocks after it.
const QUIET: u64 = 12;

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
    ss_busy: NetHandle,
    /// The ROM, when the console was built with it outside.
    rom: Option<ExtRom>,
    /// Every writable memory, in the order the save and the restore walk.
    streams: Vec<Stream>,
    /// The watched outputs, in a fixed order.
    watched: Vec<NetHandle>,
}

/// One clock's worth of watched outputs.
type Sample = Vec<Logic>;

impl<'d> Console<'d> {
    fn boot(design: &'d Design) -> Console<'d> {
        Console::boot_with(design, None)
    }

    /// With `latency`, the ROM is the bench's and that slow.
    fn boot_with(design: &'d Design, latency: Option<u64>) -> Console<'d> {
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
        let ss_busy = net("ss_busy");
        let rom = latency.map(|latency| ExtRom {
            image: program_image(),
            latency,
            rom_addr: net("rom_addr"),
            rom_rd: net("rom_rd"),
            rom_data: net("rom_data"),
            rom_ready: net("rom_ready"),
            rom_late: net("rom_late"),
            rom_quiet: net("rom_quiet"),
            owed: 0,
            since_quiet: u64::MAX,
            least_after_quiet: u64::MAX,
            reads: 0,
            quiets_while_paused: 0,
        });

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
        // One LoROM bank, as the ROM inside is.
        sim.set(rom_mask, Logic::from_u64(0x7FFF, 22));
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
            ss_busy,
            rom,
            streams,
            watched,
            sim,
        }
    }

    fn set(&mut self, net: NetHandle, value: u64, width: u32) {
        self.sim.set(net, Logic::from_u64(value, width));
    }

    /// One clock, and the ROM outside with it: a byte asked for with
    /// `rom_rd` is on `rom_data`, with `rom_ready`, `latency` clocks later.
    fn step(&mut self) {
        let Some(rom) = &mut self.rom else {
            self.sim.step();
            return;
        };
        let rd = self.sim.get(rom.rom_rd).to_u64() == Some(1);
        let quiet = self.sim.get(rom.rom_quiet).to_u64() == Some(1);
        if rd {
            rom.reads += 1;
            rom.least_after_quiet = rom.least_after_quiet.min(rom.since_quiet);
        }
        if quiet {
            rom.since_quiet = 0;
            if self.sim.get(self.pause).to_u64() == Some(1) {
                rom.quiets_while_paused += 1;
            }
        } else {
            rom.since_quiet = rom.since_quiet.saturating_add(1);
        }
        self.sim.step();
        if rd {
            rom.owed = rom.latency;
            self.sim.set(rom.rom_ready, Logic::zero(1));
        } else if rom.owed != 0 {
            rom.owed -= 1;
            if rom.owed == 0 {
                let addr = self.sim.get(rom.rom_addr).to_u64().expect("an address");
                let byte = rom
                    .image
                    .get(&u32::try_from(addr).expect("22 bits"))
                    .copied()
                    .unwrap_or(0);
                self.sim
                    .set(rom.rom_data, Logic::from_u64(u64::from(byte), 8));
                self.sim.set(rom.rom_ready, Logic::from_u64(1, 1));
            }
        }
    }

    /// Whether the processor was ever given a ROM byte that had not come.
    fn rom_late(&mut self) -> bool {
        let rom = self.rom.as_ref().expect("the ROM is outside");
        self.sim.get(rom.rom_late).to_u64() != Some(0)
    }

    /// Steps `n` system clocks.
    fn run(&mut self, n: u64) {
        for _ in 0..n {
            self.step();
        }
    }

    /// Raises `pause` and steps the 2048 clocks a save waits, long enough
    /// for the sound DSP to finish any sample in flight and park idle — the
    /// one point its save is valid.
    fn pause_and_settle(&mut self) {
        self.set(self.pause, 1, 1);
        self.run(2048);
    }

    /// Lowers `pause` and steps until the console runs again, which is
    /// the console's to decide and not this bench's: it returns how many
    /// clocks that took. The next clock is the first the console runs in.
    fn release(&mut self) -> u64 {
        self.set(self.pause, 0, 1);
        let mut waited = 0;
        while self.sim.get(self.ss_busy).to_u64() != Some(0) {
            self.step();
            waited += 1;
            assert!(waited < 10_000, "the console never ran again");
        }
        waited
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
                self.step();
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
            self.step();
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

    /// Gives the console the saved vector as the port asks: on `ss_i`
    /// with `ss_we` high for one clock, and nothing after it. `ss_i` is
    /// something else from the next clock on, so a console that still read
    /// the port then would load that.
    fn restore_vector(&mut self, vector: &Logic) {
        self.sim.set(self.ss_i, vector.clone());
        self.set(self.ss_we, 1, 1);
        self.step();
        self.set(self.ss_we, 0, 1);
        self.sim.set(self.ss_i, Logic::ones(SS_W));
    }

    /// Records `n` running clocks, the watched outputs after each.
    fn record(&mut self, n: u64) -> Vec<Sample> {
        (0..n)
            .map(|_| {
                self.step();
                self.watched.iter().map(|h| self.sim.get(*h)).collect()
            })
            .collect()
    }
}

/// How many clocks to record and replay. A line is 1364 system clocks and
/// active pixels come every sixteen, so this spans several lines — enough for
/// many pixels, a `vid_frame`, the sync edges and many processor cycles.
const REPLAY: u64 = 20_000;

/// What a save took out of the console.
struct Saved {
    vector: Logic,
    images: Vec<Vec<Logic>>,
}

impl Console<'_> {
    /// A save as the port asks for it: `pause`, the 2048 clocks, the
    /// vector and the memories. `pause` is left high.
    fn save(&mut self) -> Saved {
        self.pause_and_settle();
        let vector = self.vector();
        let images = self.save_memories();
        Saved { vector, images }
    }

    /// A restore as the port asks for it and no more: `pause`, the 2048
    /// clocks, the memories, the vector for one clock, and `pause` low
    /// **in the very next clock**. No clock is counted after the vector:
    /// what a restore must wait for then is the console's to know.
    /// Returns how long the console took to run again.
    fn restore(&mut self, images: &[Vec<Logic>], vector: &Logic) -> u64 {
        self.pause_and_settle();
        self.restore_memories(images);
        self.restore_vector(vector);
        self.release()
    }
}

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

    // --- save: settle, read the vector, stream the memories ------------
    let saved = console.save();
    assert_ne!(
        saved.vector, reset_vector,
        "the warm-up left the console at reset; the round-trip would be vacuous"
    );
    assert!(
        saved.images.iter().flatten().any(|b| b.to_u64() != Some(0)),
        "the saved memory image is all zero; nothing was captured"
    );

    // --- run on, recording every watched output each clock -------------
    let after_save = console.release();
    let expected = console.record(REPLAY);

    // --- restore the save over the console as it now is, and replay ----
    let after_restore = console.restore(&saved.images, &saved.vector);
    let actual = console.record(REPLAY);
    println!(
        "the console ran again {after_save} clocks after the save's `pause` fell and \
         {after_restore} after the restore's"
    );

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
    let corrupt: Vec<Vec<Logic>> = saved
        .images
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
    console.restore(&corrupt, &saved.vector);
    let broken = console.record(REPLAY);
    assert!(
        expected != broken,
        "a corrupted memory restore changed nothing; the memory round-trip is not tested"
    );
}

/// The ROM's latency in these tests: sixteen clocks, where the port allows
/// a board's memory eighteen on the shortest bus cycle.
const ROM_LATENCY: u64 = 16;

#[test]
fn a_rom_outside_is_waited_for_and_left_alone_while_the_console_stands_still() {
    if example().is_none() {
        return;
    }
    let design = design_with(&[("ROM_INTERNAL", "0")], None);
    let mut console = Console::boot_with(&design, Some(ROM_LATENCY));
    console.run(400_000);
    assert!(
        !console.rom_late(),
        "the ROM is too slow for the console as it runs"
    );

    let saved = console.save();
    let after_save = console.release();
    let expected = console.record(REPLAY);
    let after_restore = console.restore(&saved.images, &saved.vector);
    let actual = console.record(REPLAY);
    if let Some(clock) = (0..expected.len()).find(|&i| expected[i] != actual[i]) {
        panic!(
            "with the ROM outside, the restored console diverged from the one that ran \
             on at replay clock {clock} of {REPLAY}"
        );
    }
    assert!(
        !console.rom_late(),
        "the processor was given a ROM byte that had not come"
    );

    let rom = console.rom.as_ref().expect("the ROM is outside");
    println!(
        "{} ROM reads; the console ran again {after_save} clocks after the save's `pause` \
         fell and {after_restore} after the restore's; rom_quiet was high for {} clocks of \
         `pause`; the soonest rom_rd after a rom_quiet was {} clocks later",
        rom.reads,
        rom.quiets_while_paused,
        rom.least_after_quiet.saturating_add(1)
    );
    assert!(rom.reads > 1000, "{} ROM reads", rom.reads);
    // `rom_quiet`'s promise, through two pauses, a restore and what the
    // console ran before, between and after: the restore's own read of the
    // saved address comes after a clock in which the memory was told it
    // would be left alone.
    assert!(
        rom.least_after_quiet >= QUIET,
        "a rom_rd came {} clocks after a rom_quiet",
        rom.least_after_quiet.saturating_add(1)
    );
    // And a memory with housekeeping is told so while the console stands
    // still: all of the save's streaming but its first clocks.
    assert!(
        rom.quiets_while_paused > 300_000,
        "rom_quiet was high for {} clocks of `pause`",
        rom.quiets_while_paused
    );
}

/// Restores into a console whose two waits are a clock each, so that only
/// the wait for the ROM stands between a restore and the processor's next
/// byte: eight of them, at eight places in the program. Returns whether
/// `rom_late` rose.
fn restores_with_no_time_to_spare(design: &Design) -> bool {
    let mut console = Console::boot_with(design, Some(ROM_LATENCY));
    for n in 0..8u64 {
        console.run(20_000 + 37 * n);
        assert!(!console.rom_late(), "rom_late before any restore");
        // The vector is all this needs: the memories are as they were.
        console.pause_and_settle();
        let vector = console.vector();
        console.release();
        console.run(3_000 + 11 * n);
        console.pause_and_settle();
        console.restore_vector(&vector);
        console.release();
        console.run(200);
        if console.rom_late() {
            return true;
        }
    }
    false
}

#[test]
fn only_the_wait_for_the_rom_keeps_a_fast_restore_from_a_stale_byte() {
    if example().is_none() {
        return;
    }
    let hurried = [("ROM_INTERNAL", "0"), ("SS_LOAD", "1"), ("SS_SETTLE", "1")];
    let built = [
        None,
        // The console as it was: it ran when its clocks were counted,
        // whether or not the ROM port had its byte.
        Some((
            "else if (!rom_pending)   state <= S_RUN;",
            "else                     state <= S_RUN;",
        )),
    ];
    let late = jobs::map(&built, |fault| {
        restores_with_no_time_to_spare(&design_with(&hurried, *fault))
    });
    assert!(
        !late[0],
        "the processor was given a ROM byte that had not come, after a restore"
    );
    assert!(
        late[1],
        "a console that does not wait for the ROM port was never late: this test \
         does not hold the wait"
    );
}

/// What a board sees of the picture and the sound, in order and without
/// the clocks they came on: each pixel with its place, each sample.
#[derive(Default, PartialEq)]
struct Seen {
    pixels: Vec<(u64, u64, u64)>,
    samples: Vec<(u64, u64)>,
}

/// Runs the console for `clocks` clocks in which it is not stopped, and
/// stops it for `stop(n)` clocks before the `n`th of them when that is not
/// zero.
fn watch(design: &Design, clocks: u64, stop: impl Fn(u64) -> u64) -> Seen {
    let mut console = Console::boot(design);
    let net = |console: &Console<'_>, name: &str| {
        console
            .sim
            .net(&format!("snes_console.{name}"))
            .unwrap_or_else(|| panic!("no net `{name}`"))
    };
    let [valid, x, y, rgb, audio, left, right] = [
        "vid_valid",
        "vid_x",
        "vid_y",
        "vid_rgb",
        "audio_valid",
        "audio_l",
        "audio_r",
    ]
    .map(|name| net(&console, name));
    let mut seen = Seen::default();
    let get = |console: &mut Console<'_>, net| console.sim.get(net).to_u64().expect("known");
    let mut look = |console: &mut Console<'_>| {
        if get(console, valid) == 1 {
            seen.pixels
                .push((get(console, x), get(console, y), get(console, rgb)));
        }
        if get(console, audio) == 1 {
            seen.samples.push((get(console, left), get(console, right)));
        }
    };
    for n in 0..clocks {
        let stopped = stop(n);
        if stopped != 0 {
            console.set(console.pause, 1, 1);
            for _ in 0..stopped {
                console.step();
                look(&mut console);
            }
            console.set(console.pause, 0, 1);
            while console.sim.get(console.ss_busy).to_u64() != Some(0) {
                console.step();
                look(&mut console);
            }
        }
        console.step();
        look(&mut console);
    }
    seen
}

/// Whether one of two runs is the other's beginning, pixel for pixel and
/// sample for sample, with no more left over than a pipeline holds.
fn same_as_far_as_it_goes(a: &Seen, b: &Seen) -> Result<(), String> {
    let pixels = a.pixels.len().min(b.pixels.len());
    if let Some(at) = (0..pixels).find(|&i| a.pixels[i] != b.pixels[i]) {
        return Err(format!(
            "pixel {at} is {:?} from one and {:?} from the other",
            a.pixels[at], b.pixels[at]
        ));
    }
    let samples = a.samples.len().min(b.samples.len());
    if let Some(at) = (0..samples).find(|&i| a.samples[i] != b.samples[i]) {
        return Err(format!(
            "sample {at} is {:?} from one and {:?} from the other",
            a.samples[at], b.samples[at]
        ));
    }
    // A stop that comes in a master clock begins a clock later, so the
    // console stopped runs a few hundred clocks more of the same.
    if a.pixels.len().abs_diff(b.pixels.len()) > 64 || a.samples.len().abs_diff(b.samples.len()) > 1
    {
        return Err(format!(
            "{} pixels and {} samples from one, {} and {} from the other",
            a.pixels.len(),
            a.samples.len(),
            b.pixels.len(),
            b.samples.len()
        ));
    }
    Ok(())
}

#[test]
fn a_console_stopped_and_let_go_draws_and_plays_what_it_would_have() {
    if example().is_none() {
        return;
    }
    // Twenty lines or so of picture and some forty samples.
    const CLOCKS: u64 = 120_000;
    // A stop every 61 running clocks, of one to five clocks: 61 is odd and
    // prime to the sixteen clocks of a dot, so `pause` rises in every one
    // of a dot's clocks, the master clocks and the dot's own among them.
    // The third console is the one that was: stopped in the clock `pause`
    // rose whatever that clock was, so that the picture unit was paused
    // through a master clock the processor chip acted on.
    let runs = [
        (false, None),
        (true, None),
        (
            true,
            Some((
                "assign ss_stop = ss_busy & ~mclk_q;",
                "assign ss_stop = ss_busy;",
            )),
        ),
    ];
    let seen = jobs::map(&runs, |(stops, fault)| {
        watch(&design_with(&[], *fault), CLOCKS, |n| {
            if *stops && n % 61 == 60 {
                1 + (n / 61) % 5
            } else {
                0
            }
        })
    });
    let (free, stopped, as_it_was) = (&seen[0], &seen[1], &seen[2]);
    println!(
        "{} pixels and {} samples left alone; {} and {} stopped and let go",
        free.pixels.len(),
        free.samples.len(),
        stopped.pixels.len(),
        stopped.samples.len()
    );
    assert!(free.pixels.len() > 4000, "{} pixels", free.pixels.len());
    assert!(free.samples.len() > 30, "{} samples", free.samples.len());
    if let Err(why) = same_as_far_as_it_goes(free, stopped) {
        panic!("the console left alone and the one stopped and let go: {why}");
    }
    let lost = same_as_far_as_it_goes(free, as_it_was).expect_err(
        "a console stopped in its master clocks lost nothing: this test does not hold it",
    );
    println!("stopped in a master clock: {lost}");
}

/// The part a console is built for, and what it has of the two things a
/// memory can be made of (`reticle fpga` says so when a design wants more:
/// "the design needs 6278 `lutram_m64` site(s) and the part has 4750").
#[cfg(all(feature = "synth", feature = "fpga"))]
const DEVICE: &str = "xc7a100t-fgg484";
#[cfg(all(feature = "synth", feature = "fpga"))]
const LUTRAM_SITES: usize = 4750;
#[cfg(all(feature = "synth", feature = "fpga"))]
const RAMB36_SITES: usize = 135;

/// The console with the port built, as a board builds it — the ROM
/// outside, the whole of work RAM — is mapped onto the part, and its
/// memories are where they are without the port.
///
/// It would catch what was: VRAM read into two registers and so made of
/// 6144 `RAM64M`, which with the rest was more than the part has. It maps
/// and counts; it does not place or route, so that the console *fits* is
/// held only as far as these two counts go.
#[cfg(all(feature = "synth", feature = "fpga"))]
#[test]
fn the_console_with_the_port_keeps_its_memories_in_block_ram() {
    use reticle::diag::Severity;
    use reticle::fpga::{self, Constraints, FpgaOptions};

    if example().is_none() {
        return;
    }
    let mut design = design_with(&[("ROM_INTERNAL", "0")], None);
    let top = design.top.expect("a top");
    let device = fpga::target(DEVICE).expect("the XC7A100T is a built-in device");
    let mut diags = Diagnostics::new();
    let mut map = SourceMap::new();
    let file = map.add("none.rcf", "").expect("fits");
    let mut constraints = Constraints::parse("", file, &mut diags);
    constraints.merge_attrs(&design, top, &mut diags);
    let mut options = FpgaOptions::default();
    // As `reticle fpga` maps memories on a 7-series part.
    options.map.vivado_memories = true;
    let flow = fpga::synthesize_for(&mut design, top, device, &constraints, &options, &mut diags)
        .unwrap_or_else(|e| panic!("the Artix-7 flow failed: {e:?}"));
    let errors: Vec<String> = diags
        .iter()
        .filter(|d| d.severity >= Severity::Error)
        .map(|d| d.message.clone())
        .collect();
    assert!(errors.is_empty(), "the Artix-7 flow reported: {errors:#?}");

    let count = |cell: &str| -> usize {
        flow.netlist
            .iter()
            .filter(|(name, _)| name.as_str() == cell)
            .map(|(_, n)| *n)
            .sum()
    };
    let lutram: usize = flow
        .netlist
        .iter()
        .filter(|(name, _)| name.starts_with("RAM") && !name.starts_with("RAMB"))
        .map(|(_, n)| *n)
        .sum();
    let ramb36 = count("RAMB36E1") + count("RAMB18E1").div_ceil(2);
    println!(
        "{DEVICE}, SS_ENABLE = 1: {} LUTs, {lutram} distributed RAM cells, {} RAMB36E1, {} RAMB18E1",
        flow.luts,
        count("RAMB36E1"),
        count("RAMB18E1")
    );
    for fallback in &flow.primitives.bram_fallbacks {
        println!(
            "  {} -> {} ({})",
            fallback.memory, fallback.style, fallback.reason
        );
    }
    let in_block_ram: Vec<&str> = flow
        .primitives
        .block_rams
        .iter()
        .map(|b| b.memory.as_str())
        .collect();
    for memory in [
        "u_ppu.vram_lo",
        "u_ppu.vram_hi",
        "u_ppu.oam_lo",
        "u_ppu.cgram",
        "u_ppu.objbuf",
        "u_main.wram",
        "u_main.sram",
        "u_apu.ram",
    ] {
        assert!(
            in_block_ram.iter().any(|m| m.ends_with(memory)),
            "`{memory}` is not in block RAM; these are: {in_block_ram:?}"
        );
    }
    // 152 distributed RAM cells (the processor chip's channel files, the
    // picture unit's two 32-entry memories, the DSP's three), 72
    // RAMB36E1 and 3 RAMB18E1 when this was written: bounds to notice a
    // memory's worth by, well inside the part.
    assert!(
        lutram < LUTRAM_SITES / 4,
        "{lutram} distributed RAM cells, of the part's {LUTRAM_SITES}"
    );
    assert!(
        ramb36 <= RAMB36_SITES,
        "{ramb36} RAMB36E1 sites wanted, of the part's {RAMB36_SITES}"
    );
}
