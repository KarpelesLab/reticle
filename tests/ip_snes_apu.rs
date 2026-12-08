//! `ip/audio/snes_apu`: the Super Nintendo's sound module without its
//! DSP, driven from the main processor's side of the four ports.
//!
//! There is no vector suite for this block. What these tests hold it to
//! is **the documented behaviour, as read for this repository**: the
//! upload handshake as the SNESdev wiki describes what the main processor
//! does, and the registers at `$F0`–`$FF` as the same wiki lists them.
//! That makes the block consistent with a reading, not measured against a
//! console.
//!
//! | Test | What it does |
//! |------|--------------|
//! | `the_loader_is_its_assembled_source` | `examples/snes/sw/ipl.s`, assembled by the opcode matrix in `tests/spc700_asm`, is at most 64 bytes with the reset vector in place, and `rtl/snes_apu_ipl.v` holds exactly those bytes |
//! | `the_assembler_has_every_opcode_once` | the assembler's table names each of the 256 opcodes exactly once |
//! | `the_upload_handshake_loads_and_starts_a_program` | the documented handshake, driven here as a main processor would drive it, puts two blocks in sound RAM — one of 300 bytes, across a page — and starts the program, which reports back what it found: the data's sum, the stack pointer, page zero, its own entry address |
//! | `the_handshake_does_not_depend_on_the_enable_s_rate` | the same with `aclk_en` one clock in five instead of one in two: the same answers |
//! | `the_dsp_plays_through_the_module` | a program uploaded by the handshake writes the DSP's registers through `$F2` and `$F3` and keys a voice on; the samples that come out of `audio_l` and `audio_r` are the ones `tools/sdsp_model.py` computes for the same registers and the same sample data, and a register reads back through `$F3` and through its mirror |
//! | `the_boot_rom_is_an_overlay_on_ram` | bytes uploaded *under* the boot ROM are read back once CONTROL unmaps it, and the ROM's own byte before |
//! | `a_boot_rom_can_come_from_a_file_instead` | with `IPL_FROM_FILE` = 1 the module runs the 64 bytes of the file `IPL_FILE` names — here a program written for the test |
//! | `the_timers_count_at_their_rates` | each timer's output goes up every *target* × 128 (or 16) processor cycles, zero meaning 256, wraps at sixteen, and is cleared by a read that returns what it held |
//! | `a_test_rom_s_millisecond_wait_takes_its_ticks`, `the_test_roms_millisecond_wait_takes_a_second` (ignored) | the wait loop Peter Lemon's SPC700 test ROMs run between tests, byte for byte, takes 32 × 128 processor cycles a pass: four passes in the gate, the ROM's 256 — a million cycles — in the ignored run |
//! | `enabling_a_timer_restarts_it_and_rewriting_its_bit_does_not` | CONTROL's timer bit going from 0 to 1 clears the output and restarts the count, so the next count is a whole period away; writing the bit as 1 while it is already 1 changes neither |
//! | `control_clears_the_ports_it_names` | CONTROL bits 4 and 5 clear the bytes the main processor sent, two ports each |
//! | `each_deliberate_fault_is_caught` | fifteen faults, three in the loader's source and twelve in the RTL, each put in alone: the check named beside each must fail |
//! | `reset_reaches_the_ready_signature_with_no_x` | on the four-state simulator, with RAM that holds nothing, the ports read `$AA` and `$BB` and never `x` |
//!
//! # What these would and would not catch
//!
//! A loader that mishandled any step of the handshake *as this file
//! drives it* is caught: a lost byte, a wrong address, a block that does
//! not cross a page, a jump to the wrong place. The main-processor side
//! here was written from the same description as the loader, by the same
//! hand, so **a misreading of the protocol shared by both is not caught**
//! — that needs a program written by somebody else, which means a real
//! sound driver or blargg's test ROMs (`docs/snes.md` §6). Nor is any
//! timing of the part: how long the original takes to answer, or what it
//! does when the main processor breaks the protocol.
//!
//! The timer test would catch a wrong rate, a wrong reading of target
//! zero, an output that does not clear or clears without being read. It
//! would not catch a wrong *phase* — the first count after an enable
//! comes within one period, and which cycle exactly is not asserted,
//! because nothing here knows the part's.
//!
//! No test here asserts a time; every wait is a bound on clocks.

#![cfg(all(feature = "verilog", feature = "sim"))]

mod jobs;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;

use reticle::diag::Diagnostics;
use reticle::ir::Design;
use reticle::logic::Logic;
use reticle::sim::compiled::{CompileOptions, CompiledSim};
use reticle::sim::{MemoryFiles, NetHandle, SimOptions, Simulator};
use reticle::source::SourceMap;
use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};

/// The SPC700 assembler built from the documented opcode matrix.
#[path = "spc700_asm/mod.rs"]
mod asm;

// ---------------------------------------------------------------------------
// The design
// ---------------------------------------------------------------------------

/// The sources, relative to the crate: the processor, the module, and
/// the built-in loader's ROM.
const SOURCES: &[&str] = &[
    "ip/cpu/spc700/rtl/spc700.v",
    "ip/audio/sdsp/rtl/sdsp_gauss.v",
    "ip/audio/sdsp/rtl/sdsp.v",
    "ip/audio/snes_apu/rtl/snes_apu_ipl.v",
    "ip/audio/snes_apu/rtl/snes_apu.v",
];

/// How often most of these tests pulse `aclk_en`: every second clock,
/// which is as fast as the module allows. The DSP cannot keep up at that
/// rate and is not what those tests are about; the one that listens to
/// it runs slower.
const FAST: u64 = 2;

/// The loader's source and the ROM generated from it.
const IPL_SOURCE: &str = "examples/snes/sw/ipl.s";
const IPL_ROM: &str = "ip/audio/snes_apu/rtl/snes_apu_ipl.v";

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// A file of the repository, or `None` — having said so — in a copy of
/// the crate that does not ship `ip/` and `examples/`.
fn read(rel: &str) -> Option<String> {
    match fs::read_to_string(root().join(rel)) {
        Ok(text) => Some(text),
        Err(_) => {
            println!("skipping: {rel} is not in this copy of the crate");
            None
        }
    }
}

/// Elaborates the module, or `None` where the sources are not shipped.
///
/// **Without the DSP** (`DSP` = 0): most of this file is about the loader,
/// the ports and the timers, the DSP changes none of them, and with it
/// the simulation is several times slower. The tests that are about the
/// DSP, or about the module as it is built by default, use
/// [`design_dsp`].
fn design() -> Option<Design> {
    design_with(|_, text| text.to_owned())
}

/// The module as it is built by default: with the DSP.
fn design_dsp() -> Option<Design> {
    design_from(|_, text| text.to_owned(), &[("DSP", "1")])
}

/// The same, with each source passed through `edit` first: its path and
/// its text.
fn design_with(edit: impl Fn(&str, &str) -> String) -> Option<Design> {
    design_from(edit, &[("DSP", "0")])
}

/// The same again, with parameters of the top overridden.
fn design_from(edit: impl Fn(&str, &str) -> String, params: &[(&str, &str)]) -> Option<Design> {
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let mut files = Vec::new();
    for rel in SOURCES {
        let text = edit(rel, &read(rel)?);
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
    let mut options = ElabOptions::new(Dialect::Verilog2005).with_top("snes_apu");
    for (name, value) in params {
        options = options.with_param(*name, *value);
    }
    let refs: Vec<_> = files.iter().collect();
    let design = elaborate(&refs, &options, &mut diags);
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    Some(design.expect("a design"))
}

// ---------------------------------------------------------------------------
// The loader and its ROM
// ---------------------------------------------------------------------------

/// Where the boot ROM sits and how long it is.
const IPL_BASE: u16 = 0xFFC0;
const IPL_BYTES: usize = 64;

/// The loader assembled: 64 bytes, `$FF` where the source places nothing.
fn ipl_bytes() -> Option<[u8; IPL_BYTES]> {
    Some(ipl_from(&read(IPL_SOURCE)?))
}

fn ipl_from(source: &str) -> [u8; IPL_BYTES] {
    let image = asm::assemble(source).unwrap_or_else(|e| panic!("{IPL_SOURCE}: {e}"));
    let mut out = [0xFFu8; IPL_BYTES];
    for (addr, byte) in &image.bytes {
        assert!(
            *addr >= IPL_BASE,
            "{IPL_SOURCE} places a byte at {addr:#06x}, outside the 64 bytes of the ROM"
        );
        out[usize::from(addr - IPL_BASE)] = *byte;
    }
    assert_eq!(
        u16::from_le_bytes([out[62], out[63]]),
        image.label("reset"),
        "the reset vector is the loader's entry"
    );
    out
}

/// The ROM as a Verilog module: a case over six address bits.
fn render_rom(bytes: &[u8; IPL_BYTES]) -> String {
    let mut out = String::from(
        "// snes_apu_ipl — the boot ROM built into snes_apu: 64 bytes at $FFC0.\n\
         //\n\
         // These are examples/snes/sw/ipl.s assembled — the loader written for\n\
         // this repository from the documented upload handshake. They are NOT\n\
         // the bytes of the ROM in a Super Nintendo, which is not here.\n\
         // Generated by tests/ip_snes_apu.rs (UPDATE_EXPECT=1); do not edit.\n\
         module snes_apu_ipl (\n\
         \x20   input  wire [5:0] addr,   // offset from $FFC0\n\
         \x20   output reg  [7:0] data\n\
         );\n\
         \x20   always @* begin\n\
         \x20       case (addr)\n",
    );
    for (i, byte) in bytes.iter().enumerate() {
        let _ = writeln!(out, "            6'h{i:02X}: data = 8'h{byte:02X};");
    }
    out.push_str(
        "            default: data = 8'hFF;\n\
         \x20       endcase\n\
         \x20   end\n\
         endmodule\n",
    );
    out
}

#[test]
fn the_loader_is_its_assembled_source() {
    let Some(bytes) = ipl_bytes() else { return };
    let expected = render_rom(&bytes);
    let path = root().join(IPL_ROM);
    if std::env::var_os("UPDATE_EXPECT").is_some() {
        fs::write(&path, &expected).unwrap_or_else(|e| panic!("write {IPL_ROM}: {e}"));
    }
    let actual = fs::read_to_string(&path).unwrap_or_default();
    assert!(
        actual == expected,
        "{IPL_ROM} is not {IPL_SOURCE} assembled; rerun with UPDATE_EXPECT=1 and commit both"
    );
}

#[test]
fn the_assembler_has_every_opcode_once() {
    let mut seen = BTreeMap::new();
    for form in asm::table() {
        if let Some(other) = seen.insert(form.opcode, form.clone()) {
            panic!(
                "opcode {:02x} is both `{} {}` and `{} {}`",
                form.opcode, other.mnemonic, other.operands, form.mnemonic, form.operands
            );
        }
    }
    assert_eq!(seen.len(), 256, "the SPC700 has no undefined opcode");
}

// ---------------------------------------------------------------------------
// The module, with a main processor on its ports
// ---------------------------------------------------------------------------

fn bit(value: bool) -> Logic {
    Logic::from_bool(value)
}

fn word(width: u32, value: u64) -> Logic {
    Logic::from_u64(value, width)
}

/// The compiled engine around the module.
struct Apu<'d> {
    sim: CompiledSim<'d>,
    top: String,
    aclk_en: NetHandle,
    port_addr: NetHandle,
    port_din: NetHandle,
    port_dout: NetHandle,
    port_wr: NetHandle,
    /// `aclk_en` is high one clock in this many.
    every: u64,
    clocks: u64,
    /// `aclk_en` pulses so far. The processor takes a cycle on every
    /// second one, so its cycles are counted here and not read off the
    /// design: asking the simulator for a net every clock costs as much
    /// as the clock.
    pulses: u64,
    /// Processor cycles so far.
    cycles: u64,
    /// The clock just taken ended a processor cycle.
    ce_last: bool,
    /// Clocks the main processor lets pass after each answer it waited
    /// for, before it writes again. A real one is not infinitely fast,
    /// and a loader can be wrong in a way only a slow one sees.
    pace: u64,
}

impl<'d> Apu<'d> {
    fn new(design: &'d Design, every: u64) -> Apu<'d> {
        Apu::with_files(design, every, None)
    }

    /// With the files the design's `$readmemh` statements name.
    fn with_files(design: &'d Design, every: u64, files: Option<MemoryFiles>) -> Apu<'d> {
        let options = CompileOptions {
            zero_init: true,
            files: files.map(|f| Box::new(f) as Box<dyn reticle::sim::FileProvider>),
            ..CompileOptions::default()
        };
        let sim = CompiledSim::new(design, options).unwrap_or_else(|problems| {
            let mut text = String::new();
            for p in &problems {
                let _ = writeln!(text, "{p:?}");
            }
            panic!("the module is not eligible for compiled simulation:\n{text}")
        });
        let top = sim.top_name().to_owned();
        let name = |what: &str| {
            sim.net(&format!("{top}.{what}"))
                .unwrap_or_else(|| panic!("no net `{what}`"))
        };
        let rst_n = name("rst_n");
        let port_rd = name("port_rd");
        let mut apu = Apu {
            aclk_en: name("aclk_en"),
            port_addr: name("port_addr"),
            port_din: name("port_din"),
            port_dout: name("port_dout"),
            port_wr: name("port_wr"),
            every,
            clocks: 0,
            pulses: 0,
            cycles: 0,
            ce_last: false,
            pace: 0,
            top,
            sim,
        };
        apu.sim.set(port_rd, bit(false));
        apu.sim.set(apu.port_wr, bit(false));
        apu.sim.set(apu.port_addr, word(2, 0));
        apu.sim.set(apu.port_din, word(8, 0));
        apu.sim.set(apu.aclk_en, bit(false));
        apu.sim.set(rst_n, bit(false));
        apu.sim.step();
        apu.sim.set(rst_n, bit(true));
        apu
    }

    fn net(&self, what: &str) -> NetHandle {
        self.sim
            .net(&format!("{}.{what}", self.top))
            .unwrap_or_else(|| panic!("no net `{what}`"))
    }

    fn get(&mut self, net: NetHandle) -> u64 {
        self.sim.get(net).to_u64().expect("two-state")
    }

    /// One clock.
    fn step(&mut self) {
        let enabled = self.clocks.is_multiple_of(self.every);
        self.sim.set(self.aclk_en, bit(enabled));
        self.ce_last = false;
        if enabled {
            self.pulses += 1;
            if self.pulses.is_multiple_of(2) {
                self.cycles += 1;
                self.ce_last = true;
            }
        }
        self.sim.step();
        self.clocks += 1;
    }

    /// The main processor writes one of `$2140`–`$2143`.
    fn write(&mut self, port: u8, value: u8) {
        self.sim.set(self.port_addr, word(2, u64::from(port)));
        self.sim.set(self.port_din, word(8, u64::from(value)));
        self.sim.set(self.port_wr, bit(true));
        self.step();
        self.sim.set(self.port_wr, bit(false));
    }

    /// The main processor reads one of them.
    fn read(&mut self, port: u8) -> u8 {
        self.sim.set(self.port_addr, word(2, u64::from(port)));
        u8::try_from(self.get(self.port_dout)).expect("eight bits")
    }

    /// Clocks until a port reads `value`, looking once per `aclk_en`.
    /// The bound is on clocks, and is far past anything the loader needs.
    fn wait(&mut self, port: u8, value: u8, what: &str) {
        let limit = self.clocks + 50_000 * self.every;
        loop {
            if self.clocks.is_multiple_of(self.every) {
                if self.read(port) == value {
                    break;
                }
                assert!(
                    self.clocks < limit,
                    "{what}: port {port} never read {value:02x}; it reads {:02x}",
                    self.read(port)
                );
            }
            self.step();
        }
        for _ in 0..self.pace {
            self.step();
        }
    }

    /// Puts `blocks` straight into the sound RAM, as a simulator can, and
    /// then starts the program with the handshake's last step alone: an
    /// address, a zero in port 1, and `$CC`. For the tests that are not
    /// about the upload, which is thousands of clocks a byte.
    fn load(&mut self, blocks: &[(u16, &[u8])], entry: u16) {
        let ram = self
            .sim
            .memory(&format!("{}.ram", self.top))
            .expect("the module's RAM");
        for (addr, data) in blocks {
            for (i, byte) in data.iter().enumerate() {
                let at = u64::from(*addr) + u64::try_from(i).expect("small");
                assert!(
                    self.sim.set_mem(ram, at, word(8, u64::from(*byte))),
                    "a byte past the end of the RAM"
                );
            }
        }
        self.wait(0, 0xAA, "the ready signature");
        self.wait(1, 0xBB, "the ready signature");
        let [lo, hi] = entry.to_le_bytes();
        self.write(2, lo);
        self.write(3, hi);
        self.write(1, 0x00);
        self.write(0, 0xCC);
        self.wait(0, 0xCC, "the jump's echo");
    }

    /// The upload, as the documentation tells a main processor to do it:
    /// each block to its address, then a jump to `entry`.
    fn upload(&mut self, blocks: &[(u16, &[u8])], entry: u16) {
        self.wait(0, 0xAA, "the ready signature");
        self.wait(1, 0xBB, "the ready signature");
        let mut kick = 0xCCu8;
        for (addr, data) in blocks {
            assert!(!data.is_empty(), "a block has at least one byte");
            let [lo, hi] = addr.to_le_bytes();
            self.write(2, lo);
            self.write(3, hi);
            self.write(1, 0x01);
            self.write(0, kick);
            self.wait(0, kick, "a block's start");
            let mut index = 0u8;
            for byte in *data {
                self.write(1, *byte);
                self.write(0, index);
                self.wait(0, index, "a byte's echo");
                index = index.wrapping_add(1);
            }
            // At least two more than the last index, and not zero.
            kick = index.wrapping_add(1);
            if kick == 0 {
                kick = 1;
            }
        }
        let [lo, hi] = entry.to_le_bytes();
        self.write(2, lo);
        self.write(3, hi);
        self.write(1, 0x00);
        self.write(0, kick);
        self.wait(0, kick, "the jump's echo");
    }
}

/// Assembles a program written in this file.
fn program(source: &str) -> asm::Image {
    asm::assemble(source).unwrap_or_else(|e| panic!("a test program: {e}"))
}

/// The bytes of an image from its lowest address, which must be dense.
fn block_of(image: &asm::Image) -> (u16, Vec<u8>) {
    let base = *image.bytes.keys().next().expect("a program");
    let bytes: Vec<u8> = image.bytes.values().copied().collect();
    let last = *image.bytes.keys().next_back().expect("a program");
    assert_eq!(
        usize::from(last - base) + 1,
        bytes.len(),
        "the image is dense"
    );
    (base, bytes)
}

/// The program the handshake test uploads. It reports, through the
/// ports, what the loader left and what it loaded.
const REPORTER: &str = "
        .org $0200
main:   mov  x, #$02
        mov  a, #$00
zp:     or   a, (x)             ; everything the loader cleared
        inc  x
        cmp  x, #$F0
        bne  zp
        mov  !$0500, a
        mov  x, sp
        mov  !$0501, x
        mov  $10, #$00          ; the data, at $0300
        mov  $11, #$03
        mov  $14, #$2C          ; 300 bytes of it
        mov  $15, #$01
        mov  $12, #$00
        mov  $13, #$00
        mov  y, #$00
loop:   mov  a, [$10]+y
        clrc
        adc  a, $12
        mov  $12, a             ; the sum
        mov  a, [$10]+y
        eor  a, $13
        mov  $13, a             ; and the exclusive or
        incw $10
        decw $14
        bne  loop
        mov  $F6, $12
        mov  $F7, $13
        mov  a, !$0501
        mov  $F5, a             ; the stack pointer at entry
        mov  $F4, #$A5
ask:    cmp  $F4, #$01
        bne  ask
        mov  a, !$0500
        mov  $F5, a             ; page zero, or'ed together
        mov  $F6, $00           ; the address the loader jumped through
        mov  $F7, $01
        mov  $F4, #$5A
        stop
";

/// 300 bytes that are not a pattern a shifted or repeated copy matches —
/// and whose first is zero. A loader that took a block's first byte for
/// the flag of a command would jump on it; one such was written here as
/// a deliberate fault and passed until this byte was made zero.
fn data_block() -> Vec<u8> {
    let mut state = 0x1234_5678u32;
    let mut data: Vec<u8> = (0..300)
        .map(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            state.to_be_bytes()[0]
        })
        .collect();
    data[0] = 0;
    data
}

/// What the reporter answers: the four ports after its first report and
/// after its second.
fn run_reporter(design: &Design, every: u64, pace: u64) -> ([u8; 4], [u8; 4]) {
    let mut apu = Apu::new(design, every);
    apu.pace = pace;
    let (base, code) = block_of(&program(REPORTER));
    let data = data_block();
    // The data first and the program second, so that the order of the
    // blocks is not the order of the addresses.
    apu.upload(&[(0x0300, &data), (base, &code)], base);
    apu.wait(0, 0xA5, "the program's first report");
    let first = [apu.read(0), apu.read(1), apu.read(2), apu.read(3)];
    apu.write(0, 0x01);
    apu.wait(0, 0x5A, "the program's second report");
    let second = [apu.read(0), apu.read(1), apu.read(2), apu.read(3)];
    let stopped = apu.net("cpu_stopped");
    for _ in 0..8 * every {
        apu.step();
    }
    assert_eq!(apu.get(stopped), 1, "and it reaches its STOP");
    (first, second)
}

fn reporter_answers() -> ([u8; 4], [u8; 4]) {
    let data = data_block();
    let sum = data.iter().fold(0u8, |a, b| a.wrapping_add(*b));
    let xor = data.iter().fold(0u8, |a, b| a ^ b);
    assert!(
        sum != 0 && xor != 0 && sum != xor,
        "the data tells them apart"
    );
    // The stack pointer, the sum, the exclusive or; then page zero all
    // clear and the entry address, $0200.
    ([0xA5, 0xEF, sum, xor], [0x5A, 0x00, 0x00, 0x02])
}

fn check_upload(design: &Design) {
    // A main processor that writes the clock after it is answered, and
    // one that takes its time: the loader sees each of the main
    // processor's writes separately only with the second.
    assert_eq!(run_reporter(design, FAST, 0), reporter_answers());
    assert_eq!(run_reporter(design, FAST, 60), reporter_answers());
}

#[test]
fn the_upload_handshake_loads_and_starts_a_program() {
    let Some(design) = design() else { return };
    check_upload(&design);
    // And once as the module is built by default, the DSP beside the
    // processor on the one RAM.
    let Some(design) = design_dsp() else { return };
    assert_eq!(run_reporter(&design, FAST, 0), reporter_answers());
}

#[test]
fn the_handshake_does_not_depend_on_the_enable_s_rate() {
    let Some(design) = design() else { return };
    assert_eq!(run_reporter(&design, 5, 20), reporter_answers());
}

#[test]
fn the_boot_rom_is_an_overlay_on_ram() {
    let Some(design) = design() else { return };
    check_overlay(&design);
}

fn check_overlay(design: &Design) {
    let rom = ipl_bytes().expect("the loader's source is here if the design is");
    let mut apu = Apu::new(design, FAST);
    let (base, code) = block_of(&program(
        "
        .org $0200
        mov  a, !$FFC0
        mov  $F5, a             ; the ROM's first byte
        mov  a, !$FFFF
        mov  $F6, a             ; and its last
        mov  $F1, #$00          ; unmap it
        mov  a, !$FFC0
        mov  $F7, a             ; what was uploaded underneath
        mov  a, !$FFC1
        mov  !$0400, a
        mov  $F1, #$80          ; and map it again
        mov  a, !$FFC1
        cmp  a, !$0400
        beq  bad                ; the ROM's byte is not the RAM's
        mov  $F4, #$A5
        stop
bad:    mov  $F4, #$EE
        stop
",
    ));
    let under = [0x3Cu8, !rom[1]];
    assert_ne!(
        under[0], rom[0],
        "the byte underneath differs from the ROM's"
    );
    apu.upload(&[(IPL_BASE, &under), (base, &code)], base);
    apu.wait(0, 0xA5, "the program's report");
    assert_eq!(
        [apu.read(1), apu.read(2), apu.read(3)],
        [rom[0], rom[63], under[0]],
        "the ROM while it is mapped, the RAM a write went through to once it is not"
    );
}

#[test]
fn control_clears_the_ports_it_names() {
    let Some(design) = design() else { return };
    check_control(&design);
}

fn check_control(design: &Design) {
    for (control, cleared) in [
        (0x90u8, [true, true, false, false]),
        (0xA0, [false, false, true, true]),
    ] {
        let mut apu = Apu::new(design, FAST);
        let source = format!(
            "
        .org $0200
go:     cmp  $F4, #$11          ; until the main processor has written all four
        bne  go
        mov  $F1, #${control:02X}
        mov  $10, $F4
        mov  $11, $F5
        mov  $12, $F6
        mov  $13, $F7
        mov  $F5, $11
        mov  $F6, $12
        mov  $F7, $13
        mov  a, $10
        eor  a, #$FF            ; port 0 inverted, so that it changes
        mov  $F4, a
        stop
"
        );
        let (base, code) = block_of(&program(&source));
        apu.load(&[(base, &code)], base);
        let sent = [0x11u8, 0x22, 0x33, 0x44];
        for port in [3u8, 2, 1, 0] {
            apu.write(port, sent[usize::from(port)]);
        }
        let want: Vec<u8> = (0..4)
            .map(|i| if cleared[i] { 0 } else { sent[i] })
            .collect();
        apu.wait(0, !want[0], "the program's report");
        assert_eq!(
            [!apu.read(0), apu.read(1), apu.read(2), apu.read(3)],
            want[..],
            "CONTROL = {control:02x}"
        );
    }
}

/// The other thing the slot can hold: a file the user names. The one
/// here is a program written for this test — nobody's ROM — that says so
/// on the ports, which the built-in loader never does.
#[test]
fn a_boot_rom_can_come_from_a_file_instead() {
    let image = program(
        "
        .org $FFC0
start:  mov  $F4, #$12
        mov  $F5, #$34
        stop
        .org $FFFE
        .word start
",
    );
    let mut hex = String::new();
    for offset in 0..IPL_BYTES {
        let addr = IPL_BASE + u16::try_from(offset).expect("small");
        let _ = writeln!(
            hex,
            "{:02x}",
            image.bytes.get(&addr).copied().unwrap_or(0xFF)
        );
    }
    let mut files = MemoryFiles::new();
    files.insert("user_rom.hex", hex);

    let params = [
        ("IPL_FROM_FILE", "1"),
        ("IPL_FILE", "user_rom.hex"),
        ("DSP", "0"),
    ];
    let Some(design) = design_from(|_, text| text.to_owned(), &params) else {
        return;
    };
    let mut apu = Apu::with_files(&design, FAST, Some(files));
    apu.wait(0, 0x12, "the file's program");
    apu.wait(1, 0x34, "the file's program");
}

// ---------------------------------------------------------------------------
// The DSP, through the module
// ---------------------------------------------------------------------------

/// A scenario of the DSP's own corpus: one voice at direct gain into a
/// one-entry echo buffer with a filter that overflows — so the DSP both
/// reads and *writes* the RAM it shares with the processor.
/// `tests/ip_sdsp.rs` holds `sdsp` to all the scenarios; this one is
/// played again here through the processor, as far as its first 190
/// samples: only the registers it writes before its first two samples
/// are written, since the program writes them all at once.
struct DspScenario {
    memory: Vec<(u16, u8)>,
    writes: Vec<(u8, u8)>,
    samples: Vec<(u16, u16)>,
}

fn dsp_scenario() -> DspScenario {
    let corpus = include_str!("../testdata/sdsp/scenarios.txt");
    let mut sc = DspScenario {
        memory: Vec::new(),
        writes: Vec::new(),
        samples: Vec::new(),
    };
    let mut inside = false;
    let mut left = 0usize;
    for line in corpus.lines() {
        if line == "scenario echo: a one-entry buffer and a filter that overflows" {
            inside = true;
            continue;
        }
        if !inside {
            continue;
        }
        let fields: Vec<&str> = line.split_whitespace().collect();
        let hex8 = |t: &str| u8::from_str_radix(t, 16).expect("a hex byte");
        let hex16 = |t: &str| u16::from_str_radix(t, 16).expect("a hex word");
        if left > 0 {
            sc.samples.push((hex16(fields[0]), hex16(fields[1])));
            left -= 1;
            continue;
        }
        match fields[0] {
            "m" => {
                let base = hex16(fields[1]);
                for (i, byte) in fields[2..].iter().enumerate() {
                    sc.memory
                        .push((base + u16::try_from(i).expect("short"), hex8(byte)));
                }
            }
            "w" => {
                if fields[1].parse::<usize>().expect("a sample number") <= 1 {
                    sc.writes.push((hex8(fields[2]), hex8(fields[3])));
                }
            }
            "run" => left = fields[1].parse().expect("a count"),
            "end" => break,
            _ => {}
        }
    }
    assert!(!sc.samples.is_empty(), "the scenario is in the corpus");
    sc
}

/// The bytes at consecutive addresses, as upload blocks.
fn blocks_of(memory: &[(u16, u8)]) -> Vec<(u16, Vec<u8>)> {
    let mut out: Vec<(u16, Vec<u8>)> = Vec::new();
    for (addr, byte) in memory {
        match out.last_mut() {
            Some((base, bytes)) if usize::from(*addr) == usize::from(*base) + bytes.len() => {
                bytes.push(*byte);
            }
            _ => out.push((*addr, vec![*byte])),
        }
    }
    out
}

#[test]
fn the_dsp_plays_through_the_module() {
    let Some(design) = design_dsp() else { return };
    check_dsp(&design);
}

fn check_dsp(design: &Design) {
    let sc = dsp_scenario();

    // The registers the program writes. First where the echo buffer is:
    // until then the echo reads page zero, where the loader left the
    // entry address, and that must be out of the filter's history —
    // eight samples of it — before the filter's coefficients are set.
    // The model's scenario has no such thing in it, being all written
    // before its first sample; the first version of this test did, and
    // heard it. Then the other seven voices, at the fastest pitch and
    // with no volume and no envelope — unheard, but each reading the RAM
    // for its samples several times a sample, which is what the
    // processor has to share the RAM with — and then the scenario's, in
    // its order, the key on last.
    let mut table: Vec<(u8, u8)> = Vec::new();
    let esa = sc
        .writes
        .iter()
        .find(|(reg, _)| *reg == 0x6D)
        .expect("the scenario places its echo buffer");
    table.push(*esa);
    for voice in 1..8u8 {
        table.push(((voice << 4) | 2, 0xFF));
        table.push(((voice << 4) | 3, 0x3F));
    }
    table.extend_from_slice(&sc.writes);
    let bytes = u8::try_from(table.len() * 2).expect("a short table");
    // What four passes of adding the table's bytes come to: the program
    // works that out *while the voice plays*, so that a byte the
    // processor is given wrongly shows.
    let sum = table
        .iter()
        .fold(0u8, |a, (r, v)| a.wrapping_add(*r).wrapping_add(*v))
        .wrapping_mul(4);

    let mut source = format!(
        "
        .org $0400
        mov  x, #$00
next:   mov  a, !table+x
        mov  $F2, a
        inc  x
        mov  a, !table+x
        mov  $F3, a
        inc  x
        cmp  x, #{bytes}
        bne  next
        mov  $10, #$00
        mov  y, #$04
pass:   mov  x, #$00
add:    mov  a, !table+x
        clrc
        adc  a, $10
        mov  $10, a
        inc  x
        cmp  x, #{bytes}
        bne  add
        dbnz y, pass
        cmp  a, #${sum:02X}
        bne  bad
        mov  $F2, #$5D          ; the directory's page
        mov  a, $F3
        mov  $F5, a
        mov  $F2, #$DD          ; and its mirror, which a write must not reach
        mov  a, $F3
        mov  $F6, a
        mov  $F3, #$77
        mov  $F2, #$5D
        mov  a, $F3
        mov  $F7, a
        mov  $F4, #$A5
spin:   bra  spin
bad:    mov  $F4, #$EE
        bra  spin
table:
"
    );
    for (reg, value) in &table {
        let _ = writeln!(source, "        .byte ${reg:02X}, ${value:02X}");
    }
    let (base, code) = block_of(&program(&source));

    // Slow enough for the DSP: sixteen clocks to an `aclk_en` leaves it
    // 960 of the 1 024 clocks of a sample.
    let mut apu = Apu::new(design, 16);
    let mut blocks = blocks_of(&sc.memory);
    blocks.push((base, code));
    let borrowed: Vec<(u16, &[u8])> = blocks.iter().map(|(a, b)| (*a, b.as_slice())).collect();
    apu.load(&borrowed, base);

    // A sample is asked for at every 32nd processor cycle and stays on
    // the outputs until the next is ready: it is read here two cycles
    // before the next is asked for.
    let (left, right) = (apu.net("audio_l"), apu.net("audio_r"));
    let mut heard = Vec::new();
    let loaded = apu.clocks;
    while heard.len() < 130 {
        assert!(
            apu.clocks < loaded + 400_000,
            "the module gives no sound: {} samples heard",
            heard.len()
        );
        if apu.ce_last && apu.cycles % 32 == 30 && apu.cycles > 32 {
            let l = u16::try_from(apu.get(left)).expect("sixteen bits");
            let r = u16::try_from(apu.get(right)).expect("sixteen bits");
            // From the first that is not silence.
            if !heard.is_empty() || (l, r) != (0, 0) {
                heard.push((l, r));
            }
        }
        apu.step();
    }
    let overrun = apu.net("dsp_overrun");
    assert_eq!(apu.get(overrun), 0, "the DSP kept up");

    // The registers the program read back: the directory's page through
    // $5D and through $DD, and $5D again after a write to $DD.
    apu.wait(0, 0xA5, "the program's report");
    assert_eq!(
        [apu.read(1), apu.read(2), apu.read(3)],
        [0x02, 0x02, 0x02],
        "a DSP register reads back, its mirror reads the same, and a write to the mirror is dropped"
    );

    // The model's samples, from its first that is not silence. When the
    // key on lands relative to a sample is the processor's business and
    // differs from the scenario's; what follows it does not.
    let first = sc
        .samples
        .iter()
        .position(|s| *s != (0, 0))
        .expect("the scenario is not silent");
    // The scenario writes more registers at its sample 200; up to there
    // it is what the program set up.
    let want = &sc.samples[first..190];
    let n = want.len().min(heard.len());
    assert!(n >= 120, "{n} samples to compare");
    assert!(
        heard[..n] == want[..n],
        "the samples differ from the model's: first {:04x?}, the model has {:04x?}",
        &heard[..4],
        &want[..4]
    );
}

// ---------------------------------------------------------------------------
// The timers
// ---------------------------------------------------------------------------

/// Runs a program that sets the three targets and enables the timers,
/// watches each output for `cycles` processor cycles, and then has the
/// program read all three.
fn timer_run(design: &Design, targets: [u8; 3], cycles: u64) {
    let mut apu = Apu::new(design, FAST);
    let source = format!(
        "
        .org $0200
        mov  $FA, #${:02X}
        mov  $FB, #${:02X}
        mov  $FC, #${:02X}
        mov  $F1, #$87          ; the three timers on, the ROM left mapped
idle:   cmp  $F4, #$01
        bne  idle
        mov  a, $FD
        mov  $F5, a
        mov  a, $FE
        mov  $F6, a
        mov  a, $FF
        mov  $F7, a
        mov  $F4, #$A5
spin:   bra  spin
",
        targets[0], targets[1], targets[2]
    );
    let (base, code) = block_of(&program(&source));
    apu.load(&[(base, &code)], base);

    let outs = [apu.net("t0_out"), apu.net("t1_out"), apu.net("t2_out")];
    let enables = apu.net("timer_en");
    while !(apu.ce_last && apu.get(enables) == 7) {
        apu.step();
        assert!(
            apu.clocks < 2_000_000,
            "the program never enables the timers"
        );
    }
    let started = apu.cycles;
    let period = |n: usize| {
        let target = if targets[n] == 0 {
            256
        } else {
            u64::from(targets[n])
        };
        target * if n == 2 { 16 } else { 128 }
    };

    // Each output's changes: the cycle, and the new value.
    let mut seen: [Vec<(u64, u64)>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    let mut last = [0u64; 3];
    while apu.cycles < started + cycles {
        apu.step();
        if !apu.ce_last {
            continue;
        }
        for (n, out) in outs.iter().enumerate() {
            let now = apu.get(*out);
            if now != last[n] {
                seen[n].push((apu.cycles, now));
                last[n] = now;
            }
        }
    }
    for (n, changes) in seen.iter().enumerate() {
        let p = period(n);
        let count = u64::try_from(changes.len()).expect("small");
        assert!(
            count >= (cycles / p).saturating_sub(1).max(2),
            "timer {n} counted {count} times in {cycles} cycles of period {p}"
        );
        let (first, _) = changes[0];
        assert!(
            first - started <= p + 1 && first - started + 128 > p,
            "timer {n}'s first count came {} cycles after it was enabled; its period is {p}",
            first - started
        );
        for (i, pair) in changes.windows(2).enumerate() {
            assert_eq!(
                pair[1].0 - pair[0].0,
                p,
                "timer {n}: counts {i} and {} are not one period apart",
                i + 1
            );
        }
        for (i, (_, value)) in (1u64..).zip(changes) {
            assert_eq!(*value, i % 16, "timer {n} counts up and wraps at 16");
        }
    }

    // Now the program reads them: each read returns what the output
    // held and leaves it clear, or at one if a count landed in the read.
    let held = last;
    apu.write(0, 0x01);
    let before = apu.cycles;
    apu.wait(0, 0xA5, "the program's report");
    let took = apu.cycles - before;
    for (n, out) in outs.iter().enumerate() {
        let port = u8::try_from(n + 1).expect("small");
        let read = u64::from(apu.read(port));
        // Between the last sample and the read the output can have gone
        // up by as many counts as fit in the cycles that passed.
        let most = took / period(n) + 1;
        let ahead = (read + 16 - held[n]) % 16;
        assert!(
            ahead <= most,
            "timer {n} read {read} having held {} a moment before",
            held[n]
        );
        let after = apu.get(*out);
        assert!(
            after <= most,
            "timer {n} holds {after} just after being read; reading clears it"
        );
    }
}

fn check_timers(design: &Design) {
    // Twenty-odd counts of timer 0, past the wrap at sixteen.
    timer_run(design, [2, 3, 37], 2 * 128 * 21);
    // The fastest setting, and the slowest there is: zero is 256. That
    // one is given to timer 2, whose ticks are eight times as frequent;
    // the three timers are one module instantiated three times.
    timer_run(design, [1, 2, 0], 256 * 16 * 3 + 200);
}

#[test]
fn the_timers_count_at_their_rates() {
    let Some(design) = design() else { return };
    check_timers(&design);
}

/// Timer 0 at a target of 4 (512 processor cycles a count) is enabled
/// and left to count; then the program writes CONTROL with its bit set
/// again, and later clears and sets it. The SNESdev wiki's S-SMP page:
/// "A transition from clear to set (0 -> 1) will reset the timer's
/// internal counter and TxOUT to 0" — a quotation, and the page does not
/// say what writing a 1 over a 1 does; this module takes it as nothing.
/// Peter Lemon's SPC700 ROMs write a 1 over a 1 at every wait.
///
/// It would catch an enable that does not restart the timer, one that
/// restarts it on every write of the bit, and a restart that leaves the
/// output standing. It would not catch a restart that keeps the stage
/// count but clears the output (the first count after it would come
/// early by up to a period less a tick, inside what is allowed for the
/// divider's phase), and it holds the module to a reading, not a part.
fn check_enable(design: &Design) {
    let mut apu = Apu::new(design, FAST);
    let source = "
        .org $0200
        mov  $FA, #$04          ; timer 0: four ticks, 512 cycles
        mov  $F1, #$01          ; on
one:    cmp  $F4, #$01
        bne  one
        mov  $F1, #$01          ; a 1 over a 1
        mov  $F5, #$11
two:    cmp  $F4, #$02
        bne  two
        mov  $F1, #$00          ; off
        mov  $F1, #$01          ; and on: 0 to 1
        mov  $F5, #$22
spin:   bra  spin
";
    let (base, code) = block_of(&program(source));
    apu.load(&[(base, &code)], base);
    let out = apu.net("t0_out");
    let enables = apu.net("timer_en");
    while !(apu.ce_last && apu.get(enables) == 1) {
        apu.step();
        assert!(apu.clocks < 2_000_000, "the program never enables timer 0");
    }
    // Three counts and half a period.
    let period = 4 * 128;
    let started = apu.cycles;
    while apu.cycles < started + 3 * period + period / 2 {
        apu.step();
    }
    let held = apu.get(out);
    assert_eq!(
        held, 3,
        "timer 0 counted {held} times in three and a half periods"
    );

    // A 1 written over the 1: a few cycles later, nothing has moved.
    apu.write(0, 0x01);
    apu.wait(1, 0x11, "the program's second write of CONTROL");
    let now = apu.get(out);
    assert_eq!(
        now, held,
        "writing a timer's bit while it is set changed its output from {held} to {now}"
    );

    // Cleared and set: the output is zero, and the next count is a whole
    // period away, less no more than the divider's phase.
    apu.write(0, 0x02);
    apu.wait(1, 0x22, "the program's restart of timer 0");
    let restarted = apu.cycles;
    let now = apu.get(out);
    assert_eq!(now, 0, "enabling timer 0 left its output at {now}");
    while apu.get(out) == 0 {
        apu.step();
        assert!(
            apu.cycles < restarted + period + 128,
            "timer 0 did not count again within a period of being enabled"
        );
    }
    let first = apu.cycles - restarted;
    assert!(
        first + 128 + 16 > period,
        "timer 0 counted {first} cycles after being enabled, so its count was not restarted"
    );
}

#[test]
fn enabling_a_timer_restarts_it_and_rewriting_its_bit_does_not() {
    let Some(design) = design() else { return };
    check_enable(&design);
}

/// Peter Lemon's SPC700 test ROMs wait between tests with a macro of
/// theirs, `SPCWaitSHIFTMS(256, 2)`. Its bytes, as assembled into each
/// ROM (`8D 00 8F 20 FA 8F 01 F1 13 FD FD FE FB`), are the loop below:
/// timer 0's target set to 32, the timer enabled, and bit 0 of its
/// output polled with `bbc` — which reads, and so clears, the output —
/// 256 times. By `docs/snes.md` §3.5 a pass is 32 ticks of 128 cycles,
/// 4 096 cycles (4 ms), and the wait 256 of them: 1 048 576 processor
/// cycles, a second of the part's time, less up to one tick for the
/// free-running divider's phase at the enable.
///
/// This runs that loop with `passes` passes (256 is the ROM's, written
/// as zero) and counts the processor cycles from the write that enables
/// the timer to the program's report after the loop. It would catch a
/// wrong 8 kHz divider, a target read wrongly, a poll that loses or
/// doubles counts — an output cleared by the read without the tick in
/// it, or not cleared. It would not catch a wrong *phase* of the divider
/// by less than a tick, nor whether writing `CONTROL` with a timer's bit
/// already set restarts it (the ROM does that once a wait, and either
/// answer is within a tick), and it is the same reading of the rules as
/// the other timer test.
fn millisecond_wait(design: &Design, passes: u8) {
    let mut apu = Apu::new(design, FAST);
    let source = "
        .org $0200
        mov  $F4, #$00
        mov  y, #$PASSES        ; zero is 256
        mov  $FA, #$20          ; 8 << 2: timer 0's target, 4 ms
        mov  $F1, #$01          ; timer 0 on
wait:   bbc  $FD.0, wait
        dbnz y, wait
        mov  $F4, #$A5
spin:   bra  spin
"
    .replace("PASSES", &format!("{passes:02X}"));
    let (base, code) = block_of(&program(&source));
    // The ROM's own bytes, from `mov y` to the `dbnz`, but for the count.
    assert_eq!(
        &code[3..16],
        &[
            0x8D, passes, 0x8F, 0x20, 0xFA, 0x8F, 0x01, 0xF1, 0x13, 0xFD, 0xFD, 0xFE, 0xFB
        ],
        "the loop is not the ROM's"
    );
    apu.load(&[(base, &code)], base);
    let enables = apu.net("timer_en");
    while !(apu.ce_last && apu.get(enables) == 1) {
        apu.step();
        assert!(apu.clocks < 2_000_000, "the program never enables timer 0");
    }
    let started = apu.cycles;
    let pass = 32 * 128;
    let expected = if passes == 0 { 256 } else { u64::from(passes) } * pass;
    loop {
        apu.step();
        if apu.ce_last && apu.read(0) == 0xA5 {
            break;
        }
        assert!(
            apu.cycles - started < expected + 10_000,
            "the wait has not ended {} cycles after the timer was enabled",
            apu.cycles - started
        );
    }
    let took = apu.cycles - started;
    println!("the wait took {took} processor cycles; the rules say {expected}, less up to 127");
    // The last pass ends at its 32nd tick; the first is short by the
    // divider's phase, up to 127 cycles. Then `bbc` sees it and the loop
    // and the report take a few dozen cycles more.
    assert!(
        took >= expected - 127 && took <= expected + 40,
        "the wait took {took} processor cycles, not about {expected}"
    );
}

/// The ROM's loop with four passes instead of 256: the same rules, in
/// 16 384 processor cycles.
#[test]
fn a_test_rom_s_millisecond_wait_takes_its_ticks() {
    let Some(design) = design() else { return };
    millisecond_wait(&design, 4);
}

/// The ROM's loop exactly, 256 passes: about a million processor cycles,
/// which is why the gate runs four. Measured on 3 December 2026:
/// 1 048 563 cycles, thirteen short of 1 048 576 by the divider's phase.
#[test]
#[ignore = "four million clocks; the gate runs the same loop with four passes"]
fn the_test_roms_millisecond_wait_takes_a_second() {
    let Some(design) = design() else { return };
    millisecond_wait(&design, 0);
}

// ---------------------------------------------------------------------------
// Deliberate faults
// ---------------------------------------------------------------------------

/// One deliberate fault: a line of a source, what replaces it, and the
/// check that has to notice.
struct Fault {
    what: &'static str,
    file: &'static str,
    from: &'static str,
    to: &'static str,
    caught_by: fn(&Design),
    /// Whether the check is of the module with its DSP.
    dsp: bool,
}

const FAULTS: &[Fault] = &[
    Fault {
        what: "the loader does not go on to the next page after 256 bytes",
        file: IPL_SOURCE,
        from: "inc  $01                ; 256 bytes in: the next page",
        to: "nop\n        nop",
        caught_by: check_upload,
        dsp: false,
    },
    Fault {
        what: "the loader does not wait for a block's first index",
        file: IPL_SOURCE,
        from: "bne  block              ; until the first index, which is zero",
        to: "nop\n        nop",
        caught_by: check_upload,
        dsp: false,
    },
    Fault {
        what: "the loader takes any change of port 0 for a command",
        file: IPL_SOURCE,
        from: "other:  bpl  next               ; the old index still: nothing has come",
        to: "other:  nop\n        nop",
        caught_by: check_upload,
        dsp: false,
    },
    Fault {
        what: "a write under the mapped boot ROM does not reach the RAM",
        file: "ip/audio/snes_apu/rtl/snes_apu.v",
        from: "wire        ram_we    = wr_now | dsp_mem_wr;",
        to: "wire        ram_we    = (wr_now & ~(in_ipl & rom_en)) | dsp_mem_wr;",
        caught_by: check_overlay,
        dsp: false,
    },
    Fault {
        what: "CONTROL bit 4 clears ports 2 and 3, and bit 5 ports 0 and 1",
        file: "ip/audio/snes_apu/rtl/snes_apu.v",
        from: "if (q_dout[4]) begin\n                    from_cpu[15:0]   <= 16'h0000;",
        to: "if (q_dout[5]) begin\n                    from_cpu[15:0]   <= 16'h0000;",
        caught_by: check_control,
        dsp: false,
    },
    Fault {
        what: "a timer counts one tick past its target",
        file: "ip/audio/snes_apu/rtl/snes_apu.v",
        from: "wire       hit  = tick & (next == goal);",
        to: "wire       hit  = tick & (count == goal);",
        caught_by: check_timers,
        dsp: false,
    },
    Fault {
        what: "reading a timer's output does not clear it",
        file: "ip/audio/snes_apu/rtl/snes_apu.v",
        from: "if (out_rd) out <= hit ? 4'h1 : 4'h0;",
        to: "if (1'b0) out <= hit ? 4'h1 : 4'h0;",
        caught_by: check_timers,
        dsp: false,
    },
    Fault {
        what: "enabling a timer does not restart it",
        file: "ip/audio/snes_apu/rtl/snes_apu.v",
        from: "wire [2:0] timer_start = {3{ctl_wr}} & q_dout[2:0] & ~timer_en;",
        to: "wire [2:0] timer_start = 3'b000;",
        caught_by: check_enable,
        dsp: false,
    },
    Fault {
        what: "writing a timer's bit restarts it even when it is already set",
        file: "ip/audio/snes_apu/rtl/snes_apu.v",
        from: "wire [2:0] timer_start = {3{ctl_wr}} & q_dout[2:0] & ~timer_en;",
        to: "wire [2:0] timer_start = {3{ctl_wr}} & q_dout[2:0];",
        caught_by: check_enable,
        dsp: false,
    },
    Fault {
        what: "timer 2 ticks at the rate of the other two",
        file: "ip/audio/snes_apu/rtl/snes_apu.v",
        from: ".tick(tick64k & timer_en[2])",
        to: ".tick(tick8k & timer_en[2])",
        caught_by: check_timers,
        dsp: false,
    },
    Fault {
        what: "the processor is given whatever the RAM read last, the DSP's bytes included",
        file: "ip/audio/snes_apu/rtl/snes_apu.v",
        from: "cpu_din = cpu_ram_q;",
        to: "cpu_din = ram_q;",
        caught_by: check_dsp,
        dsp: true,
    },
    Fault {
        what: "the echo's write lands at the processor's address",
        file: "ip/audio/snes_apu/rtl/snes_apu.v",
        from: "wire [15:0] ram_addr  = dsp_mem ? dsp_mem_addr : cpu_addr;",
        to: "wire [15:0] ram_addr  = dsp_mem_rd ? dsp_mem_addr : cpu_addr;",
        caught_by: check_dsp,
        dsp: true,
    },
    Fault {
        what: "the DSP is not kept off the RAM in the processor's clocks",
        file: "ip/audio/snes_apu/rtl/snes_apu.v",
        from: ".tick(dsp_tick), .stall(aclk_en),",
        to: ".tick(dsp_tick), .stall(1'b0),",
        caught_by: check_dsp,
        dsp: true,
    },
    Fault {
        what: "a write through the DSP's read-only mirror is taken",
        file: "ip/audio/snes_apu/rtl/snes_apu.v",
        from: ".reg_wr(wr_now & dsp_sel & ~dsp_addr[7]),",
        to: ".reg_wr(wr_now & dsp_sel),",
        caught_by: check_dsp,
        dsp: true,
    },
    Fault {
        what: "the DSP is asked for a sample every 16 processor cycles",
        file: "ip/audio/snes_apu/rtl/snes_apu.v",
        from: "wire dsp_tick = cpu_ce & (sample_div == 5'd31);",
        to: "wire dsp_tick = cpu_ce & (sample_div[3:0] == 4'd15);",
        caught_by: check_dsp,
        dsp: true,
    },
];

/// Each fault, put in alone, fails the check named beside it. The check
/// panics, which is how it fails, so the panics this test prints are the
/// faults being noticed.
#[test]
fn each_deliberate_fault_is_caught() {
    let Some(ipl_source) = read(IPL_SOURCE) else {
        return;
    };
    // The faults are independent, so they are run a few at a time.
    let next = std::sync::atomic::AtomicUsize::new(0);
    let missed = std::sync::Mutex::new(Vec::new());
    let workers = jobs::limit();
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(fault) = FAULTS.get(i) else { break };
                    let edited = |path: &str, text: &str| {
                        assert_eq!(
                            text.matches(fault.from).count(),
                            1,
                            "the line this fault replaces is no longer in {path}: `{}`",
                            fault.from
                        );
                        text.replace(fault.from, fault.to)
                    };
                    let with_dsp = [("DSP", if fault.dsp { "1" } else { "0" })];
                    let design = design_from(
                        |path, text| {
                            if fault.file == IPL_SOURCE {
                                // A fault in the loader reaches the design
                                // through its ROM.
                                if path == IPL_ROM {
                                    return render_rom(&ipl_from(&edited(IPL_SOURCE, &ipl_source)));
                                }
                            } else if path == fault.file {
                                return edited(path, text);
                            }
                            text.to_owned()
                        },
                        &with_dsp,
                    )
                    .expect("the sources are here");
                    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        (fault.caught_by)(&design);
                    }));
                    if outcome.is_ok() {
                        missed.lock().expect("no worker panicked").push(fault.what);
                    }
                }
            });
        }
    });
    let missed = missed.into_inner().expect("no worker panicked");
    assert!(
        missed.is_empty(),
        "with each of these faults its check still passes: {missed:#?}"
    );
}

// ---------------------------------------------------------------------------
// Reset, on the four-state simulator
// ---------------------------------------------------------------------------

#[test]
fn reset_reaches_the_ready_signature_with_no_x() {
    let Some(design) = design_dsp() else { return };
    let mut sim = Simulator::new(&design, SimOptions::default())
        .unwrap_or_else(|d| panic!("the module cannot be simulated: {} problem(s)", d.len()));
    let top = sim.top_name().to_owned();
    let net = |sim: &Simulator<'_>, what: &str| {
        sim.net(&format!("{top}.{what}"))
            .unwrap_or_else(|| panic!("no net `{what}`"))
    };
    let clk = net(&sim, "clk");
    let rst_n = net(&sim, "rst_n");
    let port_addr = net(&sim, "port_addr");
    let port_dout = net(&sim, "port_dout");
    let half = 500;
    let tick = |sim: &mut Simulator<'_>| {
        sim.run_for(half);
        sim.set(clk, bit(true));
        sim.run_for(half);
        sim.set(clk, bit(false));
    };
    let aclk_en = net(&sim, "aclk_en");
    sim.set(aclk_en, bit(false));
    sim.set(net(&sim, "port_rd"), bit(false));
    sim.set(net(&sim, "port_wr"), bit(false));
    sim.set(net(&sim, "port_din"), word(8, 0));
    sim.set(port_addr, word(2, 0));
    sim.set(clk, bit(false));
    sim.set(rst_n, bit(false));
    sim.run_for(half);
    tick(&mut sim);
    tick(&mut sim);
    sim.set(rst_n, bit(true));

    // The RAM holds nothing — every byte of it is x — and the loader
    // clears page zero before it says it is ready. A port is never x on
    // the way.
    let mut ports = [0u64; 2];
    let mut clocks = 0;
    while ports != [0xAA, 0xBB] {
        assert!(
            clocks < 40_000,
            "the ports never read $AA and $BB; they read {ports:x?}"
        );
        sim.set(aclk_en, bit(clocks % 2 == 0));
        tick(&mut sim);
        clocks += 1;
        for port in 0..2u64 {
            sim.set(port_addr, word(2, port));
            sim.run_for(1);
            ports[usize::try_from(port).expect("small")] = sim
                .get(port_dout)
                .to_u64()
                .unwrap_or_else(|| panic!("port {port} holds x after {clocks} clocks"));
        }
    }
}
