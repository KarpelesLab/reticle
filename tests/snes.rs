//! `examples/snes` and `ip/cpu/cpu5a22`: a Super Nintendo compatible
//! console and its processor chip, running programs written here.
//!
//! `docs/snes.md` is the plan. The tests are of two kinds. Most drive
//! `tb/snes_far_side.v` — the processor's side of the console with a
//! raster counted from the master clock and two small register files
//! where the picture unit and the sound module go — one master clock per
//! step: they time the processor chip and need neither. The ones under
//! "The whole console" drive `snes_console` itself, with the real
//! `ppu5c77` and `snes_apu`, four clocks to the master clock.
//!
//! | Test | What it holds the RTL to |
//! |------|--------------------------|
//! | `hello_hex_is_the_assembled_program` | the checked-in ROM image is the program [`hello`] builds, with the reset vector where the part reads it |
//! | `the_line_comes_out_and_every_cycle_is_as_long_as_the_table_says` | the line is decoded from the serial pin's waveform, and **every bus cycle** from reset to `STP` ends on the master clock a model in this file predicts from the address, `vda`, `vpa`, `$420D` and the refresh pause; every row of the speed table is reached at least once |
//! | `the_multiplier_and_the_divider_give_the_documented_answers` | products and quotients after the documented wait, the two documented side effects, division by zero, and what an early read sees |
//! | `the_nmi_follows_the_vertical_blank_flag` | the flag's master clock, its two ways down, the frame's NMI, and the second NMI that re-enabling raises |
//! | `the_timer_raises_its_flag_where_the_formula_says` | the three timer modes, the flag's master clock in the line for each, the IRQ taken, `$4211`'s acknowledge |
//! | `the_controllers_are_read_by_the_chip_and_by_hand` | the automatic read's 4224 master clocks and its sixteen bits in order from both ports, and the same bits again through `$4016` and `$4017` |
//! | `dma_copies_in_the_documented_pattern_and_takes_the_documented_time` | five transfers: every byte's bus B address and value in order, both directions, two channels in one write, a fixed and a falling A address, the registers afterwards, and the master clocks each one stopped the processor for |
//! | `hdma_follows_its_tables_line_by_line_and_takes_the_documented_time` | three HDMA channels over two frames: every byte with its register and master clock, every line's stop, line 0's set-up, nothing in the vertical blank, the registers afterwards |
//! | seven `the_..._test_catches_each_deliberate_fault` | forty-three faults, each one line of `cpu5a22.v` made wrong, each failing the test above that should notice |
//! | `some_faults_are_caught_by_nothing_here` | one fault every test passes with, kept so that it is known |
//! | `the_main_processor_uploads_a_sound_program_and_talks_to_it` | the documented upload handshake, by a 65C816 program on the real `cpu5a22` against the real `snes_apu` loader: the bytes in sound RAM, the program started and answering |
//! | `a_mode_1_picture_set_up_by_a_program_hashes_as_the_model_says`, `the_picture_script_and_trace_are_what_the_model_says` | six lines of a mode 1 picture a program set up by register writes and DMA hash as `tools/ppu5c77_model.py` says for the same writes |
//! | `the_whole_console_tests_catch_each_deliberate_fault` (`#[ignore]`) | five faults in the wiring and the DMA, each failing one of those two |
//! | `the_console_maps_onto_the_xc7a100t` | the Artix-7 flow leaves nothing generic: every cell a primitive of the part, work RAM and the ROM in block RAM |
//! | `the_project_resolves_and_synthesises` | the manifest builds from seven library packages and two sources, and generic synthesis reports nothing |
//!
//! # What these would and would not catch
//!
//! **Every number asserted here comes from the same reading of the same
//! three documents the RTL was written from** — Fullsnes, the SNESdev
//! wiki and anomie's timing notes. The model in this file is a second
//! statement of that reading, written as tables of ranges where the RTL
//! is bit tests, so it catches the RTL disagreeing with the reading: a
//! wrong row of the speed table, a pause that lands a clock out, a DMA
//! one byte long or eight clocks short, a timer flag a dot early. It does
//! **not** catch the reading being wrong. What would is a timing test ROM
//! reporting on a picture unit's screen, and there is no picture unit
//! yet; `docs/snes.md` section 6 names the ROMs.
//!
//! The cycle-length test takes the *kind* of each cycle — the address,
//! `vda`, `vpa` — from the core, which is measured elsewhere
//! (`tests/w65c816.rs`), and predicts only its length. A core that made
//! the wrong cycles would be timed correctly here.
//!
//! The windows for "the vector is read so long after the flag" were put
//! round what the RTL does. They notice a change; they do not show the
//! one cycle of delay `cpu5a22` gives the interrupt lines to be right.
//!
//! No test asserts a time of day. Counts are of master clocks. The
//! whole file is a few minutes of simulation, most of it the fault
//! lists, which run a frame or two of the console per fault.
//!
//! `examples/` is not in the published crate, so every test skips with a
//! message when it is absent.

#![cfg(all(
    feature = "ip",
    feature = "verilog",
    feature = "sim",
    feature = "synth",
    feature = "fpga"
))]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use reticle::diag::{Diagnostics, Severity};
use reticle::fpga::{self, Constraints, FpgaOptions};
use reticle::ip::{self, PathProvider, Project, SourceEntry};
use reticle::ir::{CellKind, Design};
use reticle::logic::Logic;
use reticle::sim::compiled::{CompileOptions, CompiledSim};
use reticle::sim::{MemHandle, MemoryFiles, NetHandle};
use reticle::source::SourceMap;
use reticle::synth::{SynthOptions, run as synth_run};

/// The 8N1 receiver that reads the line off the pin's waveform.
#[path = "serial/mod.rs"]
mod serial;

/// The walk that finds the IP library's manifests.
#[path = "library_walk/mod.rs"]
mod library_walk;

use serial::{Waveform, decode_uart};

/// `assert!` for a check that a deliberate fault is supposed to fail:
/// it returns the message instead of panicking, so that the tests which
/// put faults in can see a failure without one.
macro_rules! check {
    ($cond:expr, $($arg:tt)+) => {
        if !$cond {
            return Err(format!($($arg)+));
        }
    };
}

/// `assert_eq!`, the same way.
macro_rules! check_eq {
    ($left:expr, $right:expr, $($arg:tt)+) => {{
        let (left, right) = (&$left, &$right);
        if left != right {
            return Err(format!(
                "{}\n  left: {:?}\n right: {:?}",
                format!($($arg)+),
                left,
                right
            ));
        }
    }};
}

/// The line `sw/hello.hex` prints.
const HELLO: &str = "Hello from the 5A22\n";

/// System clocks per serial bit, as `tb/snes_far_side.v` builds the
/// console.
const CLK_DIV: u64 = 8;

/// How many bytes the test cartridge holds: one LoROM bank.
const ROM_BYTES: u32 = 32768;

/// Master clocks to a scanline, and the processor's pause inside it.
const LINE: u64 = 1364;
const REFRESH_FROM: u64 = 536;
const REFRESH_TO: u64 = 576;

/// The first line of vertical blank.
const VBLANK_LINE: u64 = 225;

// ---------------------------------------------------------------------------
// Programs
// ---------------------------------------------------------------------------

/// A ROM image, by offset into the cartridge.
type Rom = BTreeMap<u32, u8>;

/// How a label's address is written into the bytes that name it.
#[derive(Clone, Copy)]
enum Fix {
    /// A branch's signed displacement from the next instruction.
    Rel8,
    /// The low sixteen bits, low byte first.
    Abs16,
}

/// 65C816 machine code with labels: the opcode bytes are written out,
/// and what is counted by hand elsewhere — a branch's displacement, the
/// address of a handler or a table — is not.
struct Asm {
    org: u32,
    bytes: Vec<u8>,
    labels: BTreeMap<&'static str, u32>,
    fixups: Vec<(usize, &'static str, Fix)>,
}

impl Asm {
    /// Code for `$00:org`, which a LoROM cartridge holds at `org & $7FFF`.
    fn at(org: u32) -> Asm {
        assert!((0x8000..0x1_0000).contains(&org), "LoROM code is at $8000");
        Asm {
            org,
            bytes: Vec::new(),
            labels: BTreeMap::new(),
            fixups: Vec::new(),
        }
    }

    fn here(&self) -> u32 {
        self.org + u32::try_from(self.bytes.len()).expect("small")
    }

    fn label(&mut self, name: &'static str) {
        let here = self.here();
        assert!(self.labels.insert(name, here).is_none(), "{name} twice");
    }

    /// Opcode and operand bytes, as written.
    fn op(&mut self, bytes: &[u8]) {
        self.bytes.extend_from_slice(bytes);
    }

    /// A branch to a label.
    fn branch(&mut self, opcode: u8, to: &'static str) {
        self.bytes.push(opcode);
        self.fixups.push((self.bytes.len(), to, Fix::Rel8));
        self.bytes.push(0);
    }

    /// An instruction whose operand is a label's sixteen-bit address.
    fn abs(&mut self, opcode: u8, to: &'static str) {
        self.bytes.push(opcode);
        self.fixups.push((self.bytes.len(), to, Fix::Abs16));
        self.bytes.extend_from_slice(&[0, 0]);
    }

    /// `lda #value : sta address`, with an eight-bit accumulator.
    fn poke(&mut self, address: u16, value: u8) {
        let [lo, hi] = address.to_le_bytes();
        self.op(&[0xA9, value]);
        self.op(&[0x8D, lo, hi]);
    }

    /// `lda from : sta to`, with an eight-bit accumulator.
    fn copy(&mut self, from: u16, to: u16) {
        let [lo, hi] = from.to_le_bytes();
        self.op(&[0xAD, lo, hi]);
        let [lo, hi] = to.to_le_bytes();
        self.op(&[0x8D, lo, hi]);
    }

    /// What every program here starts with: native mode, an eight-bit
    /// accumulator, sixteen-bit index registers, the stack at `$1FFF`.
    fn prologue(&mut self) {
        self.op(&[0x78]); //             sei
        self.op(&[0x18]); //             clc
        self.op(&[0xFB]); //             xce
        self.op(&[0xC2, 0x10]); //       rep #$10
        self.op(&[0xE2, 0x20]); //       sep #$20
        self.op(&[0xA2, 0xFF, 0x1F]); // ldx #$1FFF
        self.op(&[0x9A]); //             txs
    }

    /// Resolves the labels and writes the bytes into `rom`.
    fn finish(mut self, rom: &mut Rom) -> BTreeMap<&'static str, u32> {
        for (at, name, fix) in &self.fixups {
            let target = *self
                .labels
                .get(name)
                .unwrap_or_else(|| panic!("no label {name}"));
            match fix {
                Fix::Rel8 => {
                    let next = i64::from(self.org) + i64::try_from(*at).expect("small") + 1;
                    let delta = i8::try_from(i64::from(target) - next)
                        .unwrap_or_else(|_| panic!("the branch to {name} is out of range"));
                    self.bytes[*at] = delta.to_le_bytes()[0];
                }
                Fix::Abs16 => {
                    let [lo, hi, ..] = target.to_le_bytes();
                    self.bytes[*at] = lo;
                    self.bytes[*at + 1] = hi;
                }
            }
        }
        for (i, byte) in self.bytes.iter().enumerate() {
            let address = self.org + u32::try_from(i).expect("small");
            let was = rom.insert(address & 0x7FFF, *byte);
            assert!(was.is_none(), "two things at {address:04x}");
        }
        self.labels
    }
}

/// Points a vector at an address in bank zero.
fn vector(rom: &mut Rom, at: u16, target: u32) {
    let [lo, hi, ..] = target.to_le_bytes();
    rom.insert(u32::from(at) & 0x7FFF, lo);
    rom.insert((u32::from(at) + 1) & 0x7FFF, hi);
}

/// The reset vector, and the two native-mode interrupt vectors.
const VEC_RESET: u16 = 0xFFFC;
const VEC_NMI: u16 = 0xFFEA;
const VEC_IRQ: u16 = 0xFFEE;

/// The program in `sw/hello.hex`.
///
/// It prints [`HELLO`] through the TEST serial register and then walks
/// through every row of the speed table: work RAM through its mirror and
/// in its own bank, bus B, the serial joypad port, the chip's own
/// registers, the expansion range, ROM in a slow bank and in a fast one
/// before and after `$420D` says fast, and the two upper quarters.
fn hello() -> Rom {
    let mut rom = Rom::new();
    let mut a = Asm::at(0x8000);
    a.prologue();
    a.op(&[0xA2, 0x00, 0x00]); //       ldx #0
    a.label("next");
    a.label("wait");
    a.op(&[0xAD, 0x01, 0x30]); //       lda $3001      ; TEST status
    a.op(&[0x4A]); //                   lsr
    a.branch(0x90, "wait"); //          bcc wait
    a.abs(0xBD, "text"); //             lda text,x
    a.branch(0xF0, "said"); //          beq said
    a.op(&[0x8D, 0x00, 0x30]); //       sta $3000      ; TEST data
    a.op(&[0xE8]); //                   inx
    a.branch(0x80, "next"); //          bra next
    a.label("said");
    a.op(&[0xA5, 0x10]); //             lda $10        ; work RAM, the mirror
    a.op(&[0xAF, 0x10, 0x00, 0x7E]); // lda $7E0010    ; work RAM, its bank
    a.op(&[0xAD, 0x40, 0x21]); //       lda $2140      ; bus B
    a.op(&[0xAD, 0x16, 0x40]); //       lda $4016      ; the serial joypad
    a.op(&[0xAD, 0x10, 0x42]); //       lda $4210      ; the chip itself
    a.op(&[0xAD, 0x00, 0x60]); //       lda $6000      ; expansion
    a.op(&[0xAF, 0x00, 0x80, 0x40]); // lda $408000    ; ROM, a slow bank
    a.op(&[0xAF, 0x00, 0x80, 0xC0]); // lda $C08000    ; ROM, not yet fast
    a.op(&[0x5C, 0x00, 0x90, 0x80]); // jml $809000
    a.label("text");
    a.op(HELLO.as_bytes());
    a.op(&[0x00]);
    a.finish(&mut rom);

    // The same ROM, seen from bank $80.
    let mut b = Asm::at(0x9000);
    b.op(&[0xA5, 0x10]); //             lda $10        ; before $420D: 8
    b.poke(0x420D, 0x01); //            fast ROM
    b.op(&[0xA5, 0x10]); //             lda $10        ; fetched in 6 now
    b.op(&[0xAF, 0x00, 0x80, 0xC0]); // lda $C08000    ; and read in 6
    b.op(&[0xAF, 0x00, 0x80, 0x40]); // lda $408000    ; still 8
    b.op(&[0xEA]); //                   nop
    b.op(&[0xDB]); //                   stp
    b.finish(&mut rom);

    vector(&mut rom, VEC_RESET, 0x8000);
    rom
}

/// A ROM image as `$readmemh` reads it.
fn render_hex(image: &Rom) -> String {
    let mut out = String::from(
        "// hello.hex: the program `hello` in tests/snes.rs builds, one byte per\n\
         // line, by offset into a LoROM cartridge: offset 0 is $00:8000, and an\n\
         // `@` line moves the next byte to that offset, which is how the reset\n\
         // vector reaches $7FFC. Generated by tests/snes.rs; do not edit. Run\n\
         // that test with UPDATE_EXPECT=1 to write it again.\n",
    );
    let mut next = None;
    for (offset, byte) in image {
        if next != Some(*offset) {
            out.push_str(&format!("@{offset:04x}\n"));
        }
        out.push_str(&format!("{byte:02x}\n"));
        next = Some(offset + 1);
    }
    out
}

// ---------------------------------------------------------------------------
// The project
// ---------------------------------------------------------------------------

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

fn read(dir: &Path, rel: &str) -> String {
    fs::read_to_string(dir.join(rel)).unwrap_or_else(|e| panic!("examples/snes/{rel}: {e}"))
}

/// One line of `cpu5a22.v` replaced by a wrong one, to see a test fail.
struct Fault {
    what: &'static str,
    from: &'static str,
    to: &'static str,
}

/// The files a [`Fault`] may be in: it names its place by text that is
/// in exactly one of them, once.
const FAULTY: [&str; 3] = ["cpu5a22.v", "snes_main.v", "snes_console.v"];

/// Loads `reticle.proj`, lets `adjust` change it, then resolves and
/// elaborates it, requiring no diagnostics at error level. With a
/// `fault`, the processor chip's source is read with that one change.
fn build(dir: &Path, fault: Option<&Fault>, adjust: impl FnOnce(&mut Project)) -> ip::Elaboration {
    let text = read(dir, "reticle.proj");
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let mut project =
        ip::load_project(&mut map, "reticle.proj", &text, &mut diags).expect("reticle.proj parses");
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    adjust(&mut project);

    let index = library_walk::index(dir, &project);
    let root = dir.to_path_buf();
    let change = fault.map(|f| (f.from, f.to));
    let placed = Rc::new(std::cell::Cell::new(0usize));
    let count = Rc::clone(&placed);
    let mut provider = PathProvider::new(".", move |path: &str| {
        let text = fs::read_to_string(root.join(path)).ok()?;
        match change {
            Some((from, to)) if FAULTY.iter().any(|f| path.ends_with(f)) => {
                count.set(count.get() + text.matches(from).count());
                Some(text.replace(from, to))
            }
            _ => Some(text),
        }
    })
    .with_library(index);
    let mut resolved = ip::resolve(map, &project, &mut provider, &mut diags);
    assert!(
        resolved.is_complete(),
        "the project does not resolve:\n{}",
        diags.render(resolved.source_map())
    );
    let elaboration = ip::elaborate(&project, &mut resolved, &mut diags);
    assert!(
        !diags.has_errors(),
        "the project does not build:\n{}",
        diags.render(resolved.source_map())
    );
    if let Some(fault) = fault {
        assert_eq!(
            placed.get(),
            1,
            "the fault `{}` does not name exactly one place in {FAULTY:?}",
            fault.what
        );
    }
    elaboration
}

/// The console with `tb/snes_far_side.v` round it: the top every
/// simulation here runs.
fn far_side_design(dir: &Path, fault: Option<&Fault>) -> Design {
    const BENCH: &str = "tb/snes_far_side.v";
    build(dir, fault, |project| {
        assert!(
            project.testbenches.iter().any(|t| t == BENCH),
            "reticle.proj does not list {BENCH}"
        );
        project.sources.push(SourceEntry {
            path: BENCH.to_owned(),
            language: None,
            encrypted: false,
            span: project.span,
        });
        project.top = Some("snes_far_side".to_owned());
    })
    .design
    .expect("the testbench elaborates")
}

fn example_files(dir: &Path) -> MemoryFiles {
    let mut files = MemoryFiles::new();
    files.insert("sw/hello.hex", read(dir, "sw/hello.hex"));
    files
}

// ---------------------------------------------------------------------------
// The console, a master clock at a time
// ---------------------------------------------------------------------------

/// One bus cycle of the processor, as the chip's pins had it in the
/// master clock that ended it.
#[derive(Clone, Debug)]
struct Cycle {
    /// The master clock that ended it, counted from the first one after
    /// reset.
    end: u64,
    addr: u32,
    vda: bool,
    vpa: bool,
    write: bool,
    /// The byte written; zero for a read.
    data: u8,
}

/// One strobe on the picture unit's register port.
#[derive(Clone, Debug, PartialEq, Eq)]
struct BusB {
    /// The master clock it was strobed in.
    at: u64,
    /// By a DMA, and not by the processor.
    dma: bool,
    write: bool,
    addr: u8,
    data: u8,
}

/// The nets a test reads.
struct Nets {
    rst_n: NetHandle,
    joy1: NetHandle,
    joy2: NetHandle,
    uart_tx: NetHandle,
    mclk_en: NetHandle,
    h: NetHandle,
    v: NetHandle,
    cycle: NetHandle,
    dma: NetHandle,
    stopped: NetHandle,
    c_addr: NetHandle,
    c_vda: NetHandle,
    c_vpa: NetHandle,
    c_we: NetHandle,
    c_dout: NetHandle,
    rdnmi: NetHandle,
    timeup: NetHandle,
    aj_busy: NetHandle,
    ppu_rd: NetHandle,
    ppu_wr: NetHandle,
    ppu_addr: NetHandle,
    ppu_din: NetHandle,
    ppu_dout: NetHandle,
}

/// The far-side testbench in the compiled simulator.
struct Console<'d> {
    sim: CompiledSim<'d>,
    n: Nets,
    wram: MemHandle,
    /// Master clocks since reset was released; the one about to happen.
    m: u64,
    /// Every processor cycle so far.
    cycles: Vec<Cycle>,
    /// Every strobe on the picture unit's port so far.
    bus_b: Vec<BusB>,
    /// The serial pin's changes, by system clock.
    tx: Waveform,
    clocks: u64,
}

/// What one master clock showed, for a test that watches a flag.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Seen {
    m: u64,
    h: u64,
    v: u64,
    rdnmi: bool,
    timeup: bool,
    aj_busy: bool,
    dma: bool,
    stopped: bool,
}

impl Seen {
    /// Master clocks into the line. The raster starts with reset, so
    /// this is the model's own count and not the RTL's.
    fn lx(&self) -> u64 {
        self.m % LINE
    }

    fn line(&self) -> u64 {
        self.m / LINE
    }
}

impl<'d> Console<'d> {
    /// Builds the simulator, puts `rom` in the cartridge and holds the
    /// two controllers at `joy1` and `joy2`.
    fn boot(design: &'d Design, dir: &Path, rom: &Rom, joy1: u16, joy2: u16) -> Console<'d> {
        let options = CompileOptions {
            top: Some("snes_far_side".to_owned()),
            zero_init: true,
            files: Some(Box::new(example_files(dir))),
            ..CompileOptions::default()
        };
        let mut sim = CompiledSim::new(design, options).unwrap_or_else(|problems| {
            let why: Vec<String> = problems
                .iter()
                .map(|i| format!("{}: {}", i.object, i.reason))
                .collect();
            panic!(
                "the console is not eligible for the compiled simulator:\n  {}",
                why.join("\n  ")
            )
        });
        let net = |sim: &CompiledSim<'_>, name: &str| {
            sim.net(&format!("snes_far_side.{name}"))
                .unwrap_or_else(|| panic!("no net `{name}`"))
        };
        let cpu = |sim: &CompiledSim<'_>, name: &str| {
            sim.net(&format!("snes_far_side.u_main.u_cpu.{name}"))
                .unwrap_or_else(|| panic!("no net `{name}` in cpu5a22"))
        };
        let n = Nets {
            rst_n: net(&sim, "rst_n"),
            joy1: net(&sim, "joy1"),
            joy2: net(&sim, "joy2"),
            uart_tx: net(&sim, "uart_tx"),
            mclk_en: net(&sim, "mclk_en"),
            h: net(&sim, "h"),
            v: net(&sim, "v"),
            cycle: net(&sim, "dbg_cycle"),
            dma: net(&sim, "dbg_dma"),
            stopped: net(&sim, "dbg_stopped"),
            c_addr: cpu(&sim, "c_addr"),
            c_vda: cpu(&sim, "c_vda"),
            c_vpa: cpu(&sim, "c_vpa"),
            c_we: cpu(&sim, "c_we"),
            c_dout: cpu(&sim, "c_dout"),
            rdnmi: cpu(&sim, "rdnmi"),
            timeup: cpu(&sim, "timeup"),
            aj_busy: cpu(&sim, "aj_busy"),
            ppu_rd: net(&sim, "ppu_b_rd"),
            ppu_wr: net(&sim, "ppu_b_wr"),
            ppu_addr: net(&sim, "ppu_b_addr"),
            ppu_din: net(&sim, "ppu_b_din"),
            ppu_dout: net(&sim, "ppu_b_dout"),
        };
        let rom_mem = sim
            .memory("snes_far_side.u_main.rom")
            .expect("the console has a ROM");
        let wram = sim
            .memory("snes_far_side.u_main.wram")
            .expect("the console has work RAM");
        for offset in 0..ROM_BYTES {
            let byte = rom.get(&offset).copied().unwrap_or(0);
            assert!(sim.set_mem(
                rom_mem,
                u64::from(offset),
                Logic::from_u64(u64::from(byte), 8)
            ));
        }
        sim.set(n.joy1, Logic::from_u64(u64::from(joy1), 12));
        sim.set(n.joy2, Logic::from_u64(u64::from(joy2), 12));
        // Reset, for long enough that every register has seen it.
        sim.set(n.rst_n, Logic::from_bool(false));
        sim.step();
        sim.step();
        sim.set(n.rst_n, Logic::from_bool(true));
        Console {
            sim,
            n,
            wram,
            m: 0,
            cycles: Vec::new(),
            bus_b: Vec::new(),
            tx: Waveform::new(),
            clocks: 0,
        }
    }

    fn get(&mut self, net: NetHandle) -> u64 {
        self.sim.get(net).to_u64().expect("two-state")
    }

    fn high(&mut self, net: NetHandle) -> bool {
        self.get(net) != 0
    }

    /// One system clock. Returns what the master clock showed, when this
    /// clock was one.
    fn step(&mut self) -> Option<Seen> {
        let level = self.high(self.n.uart_tx);
        if self.tx.last().is_none_or(|(_, was)| *was != Some(level)) {
            self.tx.push((self.clocks, Some(level)));
        }
        let seen = if self.high(self.n.mclk_en) {
            let seen = Seen {
                m: self.m,
                h: self.get(self.n.h),
                v: self.get(self.n.v),
                rdnmi: self.high(self.n.rdnmi),
                timeup: self.high(self.n.timeup),
                aj_busy: self.high(self.n.aj_busy),
                dma: self.high(self.n.dma),
                stopped: self.high(self.n.stopped),
            };
            if self.high(self.n.cycle) {
                let write = self.high(self.n.c_we);
                let cycle = Cycle {
                    end: self.m,
                    addr: u32::try_from(self.get(self.n.c_addr)).expect("24 bits"),
                    vda: self.high(self.n.c_vda),
                    vpa: self.high(self.n.c_vpa),
                    write,
                    data: if write {
                        u8::try_from(self.get(self.n.c_dout)).expect("a byte")
                    } else {
                        0
                    },
                };
                self.cycles.push(cycle);
            }
            let (rd, wr) = (self.high(self.n.ppu_rd), self.high(self.n.ppu_wr));
            if rd || wr {
                let data = if wr { self.n.ppu_din } else { self.n.ppu_dout };
                let strobe = BusB {
                    at: self.m,
                    dma: seen.dma,
                    write: wr,
                    addr: u8::try_from(self.get(self.n.ppu_addr)).expect("six bits"),
                    data: u8::try_from(self.get(data)).expect("a byte"),
                };
                self.bus_b.push(strobe);
            }
            self.m += 1;
            Some(seen)
        } else {
            None
        };
        self.sim.step();
        self.clocks += 1;
        seen
    }

    /// Runs until the program's `STP`, giving `watch` every master
    /// clock, and fails if that takes more than `limit` of them.
    fn run(&mut self, limit: u64, mut watch: impl FnMut(&Seen)) -> Result<(), String> {
        loop {
            check!(
                self.m < limit,
                "the program did not reach its STP in {limit} master clocks; the last \
                 cycle was {:?}",
                self.cycles.last()
            );
            if let Some(seen) = self.step() {
                watch(&seen);
                if seen.stopped {
                    return Ok(());
                }
            }
        }
    }

    /// A byte of work RAM, by its address in bank `$7E`.
    fn ram(&self, address: u32) -> u8 {
        let value = self
            .sim
            .get_mem(self.wram, u64::from(address))
            .and_then(|v| v.to_u64())
            .unwrap_or_else(|| panic!("work RAM {address:05x} is not a number"));
        u8::try_from(value).expect("a byte")
    }

    /// Two bytes of work RAM, low first.
    fn ram16(&self, address: u32) -> u16 {
        u16::from_le_bytes([self.ram(address), self.ram(address + 1)])
    }
}

// ---------------------------------------------------------------------------
// The model: how long a cycle is, and where the pause falls
// ---------------------------------------------------------------------------

/// A row of the speed table, for saying which were reached.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Row {
    Internal,
    WramMirror,
    BusB,
    Joypad,
    Chip,
    Expansion,
    RomLow,
    BanksFrom40,
    Wram,
    RomHighSlow,
    RomHighFast,
}

/// The length of a cycle in master clocks: Fullsnes "CPU Clock Cycles"
/// and the SNESdev wiki's "Timing", as a table of ranges.
fn speed(cycle: &Cycle, fast_rom: bool) -> (u64, Row) {
    if !cycle.vda && !cycle.vpa {
        return (6, Row::Internal);
    }
    let bank = cycle.addr >> 16;
    let offset = cycle.addr & 0xFFFF;
    match bank {
        0x00..=0x3F | 0x80..=0xBF => match offset {
            0x0000..=0x1FFF => (8, Row::WramMirror),
            0x2000..=0x3FFF => (6, Row::BusB),
            0x4000..=0x41FF => (12, Row::Joypad),
            0x4200..=0x5FFF => (6, Row::Chip),
            0x6000..=0x7FFF => (8, Row::Expansion),
            _ if bank < 0x80 => (8, Row::RomLow),
            _ if fast_rom => (6, Row::RomHighFast),
            _ => (8, Row::RomHighSlow),
        },
        0x40..=0x7D => (8, Row::BanksFrom40),
        0x7E..=0x7F => (8, Row::Wram),
        _ if fast_rom => (6, Row::RomHighFast),
        _ => (8, Row::RomHighSlow),
    }
}

/// The master clock on which the `count`-th processor clock after
/// master clock `from` ends, when the processor's clock stops for the
/// refresh pause of every line. `from` is the first master clock that
/// could count.
fn after_ticks(from: u64, count: u64) -> u64 {
    let mut m = from;
    let mut left = count;
    loop {
        let lx = m % LINE;
        if !(REFRESH_FROM..REFRESH_TO).contains(&lx) {
            left -= 1;
            if left == 0 {
                return m;
            }
        }
        m += 1;
    }
}

// ---------------------------------------------------------------------------
// The tests
// ---------------------------------------------------------------------------

#[test]
fn hello_hex_is_the_assembled_program() {
    let Some(dir) = example() else { return };
    let want = render_hex(&hello());
    let path = dir.join("sw/hello.hex");
    if std::env::var_os("UPDATE_EXPECT").is_some() {
        fs::write(&path, &want).expect("write sw/hello.hex");
    }
    let found = read(&dir, "sw/hello.hex").replace("\r\n", "\n");
    assert_eq!(
        found, want,
        "examples/snes/sw/hello.hex is not the program in tests/snes.rs; run with \
         UPDATE_EXPECT=1 to write it"
    );
    let rom = hello();
    assert_eq!(
        (rom[&0x7FFC], rom[&0x7FFD]),
        (0x00, 0x80),
        "the reset vector is not $8000"
    );
}

fn cycles_body(design: &Design, dir: &Path) -> Result<(), String> {
    let mut console = Console::boot(design, dir, &hello(), 0, 0);
    console.run(200_000, |_| {})?;

    // The line, off the pin.
    let bytes = decode_uart(&console.tx, CLK_DIV)?;
    check_eq!(
        String::from_utf8_lossy(&bytes),
        HELLO,
        "the line on the serial pin"
    );

    // Every cycle, against the table. The first cycle's first master
    // clock is the first one after reset.
    let mut fast_rom = false;
    let mut from = 0u64;
    let mut reached: BTreeMap<Row, u64> = BTreeMap::new();
    let mut stretched = 0u64;
    for (i, cycle) in console.cycles.iter().enumerate() {
        let (length, row) = speed(cycle, fast_rom);
        let want = after_ticks(from, length);
        check_eq!(
            cycle.end,
            want,
            "cycle {i} ({cycle:?}) is a {row:?} cycle of {length} master clocks starting at \
             {from}: it should end at master clock {want}"
        );
        if want - from + 1 != length {
            stretched += 1;
        }
        *reached.entry(row).or_default() += 1;
        if cycle.write && (cycle.vda || cycle.vpa) && cycle.addr & 0x40_FFFF == 0x00_420D {
            fast_rom = cycle.data & 1 == 1;
        }
        from = cycle.end + 1;
    }

    // And the table was all there to be compared with.
    for row in [
        Row::Internal,
        Row::WramMirror,
        Row::BusB,
        Row::Joypad,
        Row::Chip,
        Row::Expansion,
        Row::RomLow,
        Row::BanksFrom40,
        Row::Wram,
        Row::RomHighSlow,
        Row::RomHighFast,
    ] {
        check!(
            reached.contains_key(&row),
            "the program never made a {row:?} cycle; reached: {reached:?}"
        );
    }
    check!(
        stretched > 0,
        "no cycle of the run crossed a refresh pause, so the pause was not compared"
    );
    let total = console.cycles.last().expect("cycles").end + 1;
    println!(
        "{} bus cycles in {total} master clocks from reset to STP; {stretched} crossed a \
         refresh pause; by row: {reached:?}",
        console.cycles.len()
    );
    Ok(())
}

#[test]
fn the_line_comes_out_and_every_cycle_is_as_long_as_the_table_says() {
    let Some(dir) = example() else { return };
    let design = far_side_design(&dir, None);
    cycles_body(&design, &dir).unwrap_or_else(|e| panic!("{e}"));
}

// ---------------------------------------------------------------------------
// Multiply and divide
// ---------------------------------------------------------------------------

/// Instructions that take `cycles` processor cycles and change nothing
/// a test here reads: `nop` is two, `lda $00` three.
fn filler(a: &mut Asm, cycles: u32) {
    let mut left = cycles;
    if left % 2 == 1 {
        a.op(&[0xA5, 0x00]);
        left -= 3;
    }
    for _ in 0..left / 2 {
        a.op(&[0xEA]);
    }
}

/// `x * y`, with `fill` cycles between the write that starts it and the
/// instruction that reads the product; then the quotient register.
/// Leaves RDMPY at `dest` and RDDIV at `dest + 2`.
fn emit_mul(a: &mut Asm, x: u8, y: u8, fill: u32, dest: u16) {
    let [lo, hi] = dest.to_le_bytes();
    let [lo2, hi2] = (dest + 2).to_le_bytes();
    a.poke(0x4202, x);
    a.poke(0x4203, y);
    filler(a, fill);
    a.op(&[0xAE, 0x16, 0x42]); // ldx $4216
    a.op(&[0x8E, lo, hi]); //     stx dest
    a.op(&[0xAE, 0x14, 0x42]); // ldx $4214
    a.op(&[0x8E, lo2, hi2]); //   stx dest + 2
}

/// `n / d`, the same way. Leaves RDDIV at `dest` and RDMPY at `dest + 2`.
fn emit_div(a: &mut Asm, n: u16, d: u8, fill: u32, dest: u16) {
    let [lo, hi] = dest.to_le_bytes();
    let [lo2, hi2] = (dest + 2).to_le_bytes();
    let [n_lo, n_hi] = n.to_le_bytes();
    a.poke(0x4204, n_lo);
    a.poke(0x4205, n_hi);
    a.poke(0x4206, d);
    filler(a, fill);
    a.op(&[0xAE, 0x14, 0x42]); // ldx $4214
    a.op(&[0x8E, lo, hi]); //     stx dest
    a.op(&[0xAE, 0x16, 0x42]); // ldx $4216
    a.op(&[0x8E, lo2, hi2]); //   stx dest + 2
}

/// The cycles a program has to put between the starting write and an
/// `ldx absolute` that reads the result: the SNESdev wiki's five for a
/// product and thirteen for a quotient.
const MUL_WAIT: u32 = 5;
const DIV_WAIT: u32 = 13;

const PRODUCTS: &[(u8, u8)] = &[
    (0, 0),
    (255, 255),
    (17, 93),
    (200, 3),
    (1, 128),
    (128, 1),
    (0xA5, 0x5A),
];

const QUOTIENTS: &[(u16, u8)] = &[
    (65535, 1),
    (1000, 7),
    (0xFFFF, 0xFF),
    (5, 9),
    (0x8000, 0x80),
    (1234, 0),
    (0, 0),
];

fn math_body(design: &Design, dir: &Path) -> Result<(), String> {
    let mut rom = Rom::new();
    let mut a = Asm::at(0x8000);
    a.prologue();
    let mut dest = 0x0200u16;
    for (x, y) in PRODUCTS {
        emit_mul(&mut a, *x, *y, MUL_WAIT, dest);
        dest += 4;
    }
    for (n, d) in QUOTIENTS {
        emit_div(&mut a, *n, *d, DIV_WAIT, dest);
        dest += 4;
    }
    // One cycle too soon, with a factor whose top bit is set and with
    // one whose top bit is clear; and a quotient one cycle too soon.
    let early = dest;
    emit_mul(&mut a, 0xFF, 0xFF, MUL_WAIT - 1, early);
    emit_mul(&mut a, 0x7F, 0xFF, MUL_WAIT - 1, early + 4);
    emit_div(&mut a, 0xFFFF, 0x03, DIV_WAIT - 1, early + 8);
    a.op(&[0xDB]); // stp
    a.finish(&mut rom);
    vector(&mut rom, VEC_RESET, 0x8000);

    let mut console = Console::boot(design, dir, &rom, 0, 0);
    console.run(200_000, |_| {})?;

    let mut at = 0x0200u32;
    for (x, y) in PRODUCTS {
        let product = u16::from(*x) * u16::from(*y);
        check_eq!(console.ram16(at), product, "{x} * {y}");
        // Documented, if odd: a multiplication leaves its second factor
        // in the quotient register.
        check_eq!(
            console.ram16(at + 2),
            u16::from(*y),
            "RDDIV after {x} * {y}"
        );
        at += 4;
    }
    for (n, d) in QUOTIENTS {
        let (quotient, remainder) = if *d == 0 {
            (0xFFFF, *n)
        } else {
            (n / u16::from(*d), n % u16::from(*d))
        };
        check_eq!(console.ram16(at), quotient, "{n} / {d}");
        check_eq!(console.ram16(at + 2), remainder, "{n} mod {d}");
        at += 4;
    }

    // Too soon by one cycle: the low byte is read after seven steps and
    // the high byte after eight. A factor of $FF still lacks its top
    // bit's share in the low byte...
    let seven = 0x7Fu16 * 0xFF;
    let eight = 0xFFu16 * 0xFF;
    assert_ne!(seven & 0xFF, eight & 0xFF);
    check_eq!(
        console.ram16(at),
        (eight & 0xFF00) | (seven & 0x00FF),
        "$FF * $FF read a cycle early is not seven steps then eight"
    );
    // ...and a factor with its top bit clear is ready a cycle sooner,
    // which is the rule the SNESdev wiki states.
    check_eq!(
        console.ram16(at + 4),
        0x7F * 0xFF,
        "$7F * $FF a cycle early"
    );
    // A quotient a cycle early has not had its last bit shifted in.
    let quotient = 0xFFFFu16 / 3;
    check_eq!(
        console.ram16(at + 8),
        (quotient & 0xFF00) | ((quotient >> 1) & 0x00FF),
        "$FFFF / 3 read a cycle early"
    );
    Ok(())
}

#[test]
fn the_multiplier_and_the_divider_give_the_documented_answers() {
    let Some(dir) = example() else { return };
    let design = far_side_design(&dir, None);
    math_body(&design, &dir).unwrap_or_else(|e| panic!("{e}"));
}

// ---------------------------------------------------------------------------
// The vertical-blank flag and the NMI
// ---------------------------------------------------------------------------

/// The first master clock at which `flag` is seen high after being low,
/// every time that happens.
fn rises(seen: &[Seen], flag: impl Fn(&Seen) -> bool) -> Vec<Seen> {
    seen.windows(2)
        .filter(|w| !flag(&w[0]) && flag(&w[1]))
        .map(|w| w[1])
        .collect()
}

/// The cycles that read the low byte of a vector.
fn vector_pulls(console: &Console<'_>, vector: u16) -> Vec<Cycle> {
    console
        .cycles
        .iter()
        .filter(|c| c.addr == u32::from(vector) && c.vda && !c.write)
        .cloned()
        .collect()
}

fn nmi_body(design: &Design, dir: &Path) -> Result<(), String> {
    let mut rom = Rom::new();
    let mut a = Asm::at(0x8000);
    a.prologue();
    a.op(&[0x64, 0x10]); //             stz $10        ; NMIs taken
    a.op(&[0x64, 0x11]); //             stz $11        ; 1: read $4210
    a.copy(0x4210, 0x0200); //          outside vertical blank
    // A whole vertical blank with the NMI off and the flag unread: the
    // end of the blank takes the flag down by itself.
    a.label("blank");
    a.op(&[0xAD, 0x12, 0x42]); //       lda $4212
    a.branch(0x10, "blank"); //         bpl blank
    a.label("drawn");
    a.op(&[0xAD, 0x12, 0x42]); //       lda $4212
    a.branch(0x30, "drawn"); //         bmi drawn
    a.copy(0x4210, 0x0206);
    a.poke(0x4200, 0x80); //            enable the NMI
    a.op(&[0xCB]); //                   wai            ; the next frame's
    // The flag is still up, because the handler did not read it the
    // first time: enabling again raises the line again.
    a.op(&[0x9C, 0x00, 0x42]); //       stz $4200
    a.poke(0x4200, 0x80);
    a.op(&[0xEA, 0xEA]); //             nop : nop      ; a second is taken here
    a.copy(0x0010, 0x0203);
    // That handler read it. The same again: nothing.
    a.op(&[0x9C, 0x00, 0x42]); //       stz $4200
    a.poke(0x4200, 0x80);
    a.op(&[0xEA, 0xEA]); //             nop : nop
    a.copy(0x0010, 0x0205);
    a.op(&[0xDB]); //                   stp
    a.label("nmi");
    a.op(&[0x48]); //                   pha
    a.op(&[0xA5, 0x11]); //             lda $11
    a.branch(0xD0, "second"); //        bne second
    a.op(&[0xE6, 0x11]); //             inc $11
    a.branch(0x80, "counted"); //       bra counted
    a.label("second");
    a.copy(0x4210, 0x0201); //          the flag, up
    a.copy(0x4210, 0x0202); //          and down again, having been read
    a.copy(0x4212, 0x0204);
    a.label("counted");
    a.op(&[0xE6, 0x10]); //             inc $10
    a.op(&[0x68]); //                   pla
    a.op(&[0x40]); //                   rti
    let labels = a.finish(&mut rom);
    vector(&mut rom, VEC_RESET, 0x8000);
    vector(&mut rom, VEC_NMI, labels["nmi"]);

    let mut console = Console::boot(design, dir, &rom, 0, 0);
    let mut seen = Vec::new();
    console.run(3 * 262 * LINE, |s| seen.push(*s))?;

    // The flag: two master clocks into the first line of vertical blank
    // (H = 0.5), in both frames.
    let up = rises(&seen, |s| s.rdnmi);
    let places: Vec<(u64, u64)> = up.iter().map(|s| (s.line(), s.lx())).collect();
    check_eq!(
        places,
        [(VBLANK_LINE, 2), (262 + VBLANK_LINE, 2)],
        "where the vertical-blank flag went up, as (line, master clock)"
    );
    for s in &up {
        check_eq!((s.v, s.h), (VBLANK_LINE, 0), "the raster at the flag");
    }

    check_eq!(
        console.ram(0x206) & 0x80,
        0,
        "$4210 after a vertical blank in which nothing read it"
    );
    // $4210: clear outside vertical blank, set in the handler, clear on
    // the second read; version 2. Bits 6 to 4 are not the chip's.
    check_eq!(
        console.ram(0x200) & 0x8F,
        0x02,
        "$4210 before vertical blank"
    );
    check_eq!(console.ram(0x201) & 0x8F, 0x82, "$4210 in the handler");
    check_eq!(console.ram(0x202) & 0x8F, 0x02, "$4210 read again");
    // $4212 in the handler: vertical blank, not horizontal, not reading
    // the controllers.
    check_eq!(console.ram(0x204) & 0xC1, 0x80, "$4212 in the handler");

    // Two NMIs: the frame's, and the one that enabling again raised
    // while the flag was still up. None after the flag was read.
    check_eq!(
        console.ram(0x203),
        2,
        "NMIs after enabling with the flag up"
    );
    check_eq!(
        console.ram(0x205),
        2,
        "NMIs after enabling with the flag read"
    );
    let pulls = vector_pulls(&console, VEC_NMI);
    check_eq!(pulls.len(), 2, "NMI vector pulls");

    // How long after the flag the vector is read. The processor is in
    // WAI: up to a cycle for the line to be seen, a cycle for WAI to
    // end, then the sequence — a fetch, an internal cycle, four pushes
    // and the vector.
    for (pull, frame) in pulls.iter().zip([1u64]) {
        let flag = (frame * 262 + VBLANK_LINE) * LINE + 2;
        let Some(after) = pull.end.checked_sub(flag) else {
            return Err(format!(
                "frame {frame}: the NMI vector was read before the flag"
            ));
        };
        check!(
            (60..=80).contains(&after),
            "the NMI vector was read {after} master clocks after the flag"
        );
        println!("frame {frame}: the NMI vector is read {after} master clocks after the flag");
    }
    Ok(())
}

#[test]
fn the_nmi_follows_the_vertical_blank_flag() {
    let Some(dir) = example() else { return };
    let design = far_side_design(&dir, None);
    nmi_body(&design, &dir).unwrap_or_else(|e| panic!("{e}"));
}

// ---------------------------------------------------------------------------
// The H/V timer
// ---------------------------------------------------------------------------

fn timer_body(design: &Design, dir: &Path) -> Result<(), String> {
    let mut rom = Rom::new();
    let mut a = Asm::at(0x8000);
    a.prologue();
    a.op(&[0x64, 0x10]); //             stz $10        ; IRQs taken
    // Mode 3: line 50, dot 100.
    a.poke(0x4207, 100);
    a.poke(0x4208, 0);
    a.poke(0x4209, 50);
    a.poke(0x420A, 0);
    a.poke(0x4200, 0x30);
    a.op(&[0x58]); //                   cli
    a.op(&[0xCB]); //                   wai
    // Mode 2: line 60, and HTIME is not looked at.
    a.poke(0x4209, 60);
    a.poke(0x4200, 0x20);
    a.op(&[0xCB]); //                   wai
    // Mode 1: dot 20 of every line. Three of them.
    a.poke(0x4207, 20);
    a.poke(0x4200, 0x10);
    a.op(&[0xCB, 0xCB, 0xCB]); //       wai : wai : wai
    // With interrupts masked the flag still goes up, and a read takes
    // it down.
    a.op(&[0x78]); //                   sei
    a.label("poll");
    a.op(&[0xAD, 0x11, 0x42]); //       lda $4211
    a.branch(0x10, "poll"); //          bpl poll
    a.copy(0x4211, 0x0200);
    // More than a line later it is up again, and writing mode 0 takes
    // it down.
    a.op(&[0xA2, 0x64, 0x00]); //       ldx #100
    a.label("spin");
    a.op(&[0xCA]); //                   dex
    a.branch(0xD0, "spin"); //          bne spin
    a.op(&[0x9C, 0x00, 0x42]); //       stz $4200
    a.copy(0x4211, 0x0201);
    a.op(&[0xDB]); //                   stp
    a.label("irq");
    a.op(&[0x48]); //                   pha
    a.op(&[0xAD, 0x11, 0x42]); //       lda $4211      ; acknowledge
    a.op(&[0xE6, 0x10]); //             inc $10
    a.op(&[0x68]); //                   pla
    a.op(&[0x40]); //                   rti
    let labels = a.finish(&mut rom);
    vector(&mut rom, VEC_RESET, 0x8000);
    vector(&mut rom, VEC_IRQ, labels["irq"]);

    let mut console = Console::boot(design, dir, &rom, 0, 0);
    let mut seen = Vec::new();
    console.run(262 * LINE, |s| seen.push(*s))?;

    // Where the flag went up. anomie: 14 + 4 x HTIME master clocks into
    // the line, or 10 when the timer is not looking at H.
    let up: Vec<(u64, u64)> = rises(&seen, |s| s.timeup)
        .iter()
        .map(|s| (s.line(), s.lx()))
        .collect();
    check_eq!(up.len(), 7, "the timer flag went up at {up:?}");
    check_eq!(up[0], (50, 14 + 4 * 100), "mode 3, line 50, dot 100");
    check_eq!(up[1], (60, 10), "mode 2, line 60");
    let first = up[2].0;
    check!(first > 60, "mode 1 began on line {first}");
    for (i, place) in up[2..5].iter().enumerate() {
        let line = first + u64::try_from(i).expect("small");
        check_eq!(*place, (line, 14 + 4 * 20), "mode 1, dot 20 of every line");
    }
    for place in &up[5..] {
        check_eq!(place.1, 14 + 4 * 20, "mode 1 with interrupts masked");
    }

    // Five were taken as interrupts, each through the native vector.
    check_eq!(console.ram(0x10), 5, "IRQs taken");
    let pulls = vector_pulls(&console, VEC_IRQ);
    check_eq!(pulls.len(), 5, "IRQ vector pulls");
    let flag = 50 * LINE + 14 + 400;
    let Some(after) = pulls[0].end.checked_sub(flag) else {
        return Err("the IRQ vector was read before the flag".to_owned());
    };
    check!(
        (60..=80).contains(&after),
        "the IRQ vector was read {after} master clocks after the flag"
    );

    // The read that saw the flag took it down, and so did mode 0.
    check_eq!(
        console.ram(0x200) & 0x80,
        0,
        "$4211 after a read saw it set"
    );
    check_eq!(
        console.ram(0x201) & 0x80,
        0,
        "$4211 after mode 0 was written"
    );
    check!(
        !seen.last().expect("clocks").timeup,
        "the flag is still up at the end"
    );
    Ok(())
}

#[test]
fn the_timer_raises_its_flag_where_the_formula_says() {
    let Some(dir) = example() else { return };
    let design = far_side_design(&dir, None);
    timer_body(&design, &dir).unwrap_or_else(|e| panic!("{e}"));
}

// ---------------------------------------------------------------------------
// The controllers
// ---------------------------------------------------------------------------

fn pads_body(design: &Design, dir: &Path) -> Result<(), String> {
    // {B, Y, Select, Start, Up, Down, Left, Right, A, X, L, R}
    let (pad1, pad2) = (0xA5C_u16, 0x123_u16);

    let mut rom = Rom::new();
    let mut a = Asm::at(0x8000);
    a.prologue();
    a.poke(0x4200, 0x01); //            read them for me
    a.label("blank");
    a.op(&[0xAD, 0x12, 0x42]); //       lda $4212
    a.branch(0x10, "blank"); //         bpl blank      ; until vertical blank
    a.label("begun");
    a.op(&[0xAD, 0x12, 0x42]); //       lda $4212
    a.op(&[0x4A]); //                   lsr
    a.branch(0x90, "begun"); //         bcc begun      ; until the read begins
    a.label("busy");
    a.op(&[0xAD, 0x12, 0x42]); //       lda $4212
    a.op(&[0x4A]); //                   lsr
    a.branch(0xB0, "busy"); //          bcs busy       ; until it ends
    for (to, reg) in [
        (0x00u8, 0x4218u16),
        (0x02, 0x421A),
        (0x04, 0x421C),
        (0x06, 0x421E),
    ] {
        let [lo, hi] = reg.to_le_bytes();
        a.op(&[0xAE, lo, hi]); //       ldx JOYn
        a.op(&[0x8E, to, 0x02]); //     stx $0200 + 2n
    }
    // And by hand: latch, then sixteen bits from each port.
    a.poke(0x4016, 0x01);
    a.op(&[0x9C, 0x16, 0x40]); //       stz $4016
    a.op(&[0xA0, 0x10, 0x00]); //       ldy #16
    a.label("bit");
    a.op(&[0xAD, 0x16, 0x40]); //       lda $4016
    a.op(&[0x4A]); //                   lsr
    a.op(&[0x2E, 0x10, 0x02]); //       rol $0210
    a.op(&[0x2E, 0x11, 0x02]); //       rol $0211
    a.op(&[0xAD, 0x17, 0x40]); //       lda $4017
    a.op(&[0x4A]); //                   lsr
    a.op(&[0x2E, 0x12, 0x02]); //       rol $0212
    a.op(&[0x2E, 0x13, 0x02]); //       rol $0213
    a.op(&[0x88]); //                   dey
    a.branch(0xD0, "bit"); //           bne bit
    // A seventeenth read: a standard pad answers one for ever after.
    a.copy(0x4016, 0x0214);
    a.copy(0x4017, 0x0215);
    a.op(&[0xDB]); //                   stp
    a.finish(&mut rom);
    vector(&mut rom, VEC_RESET, 0x8000);

    let mut console = Console::boot(design, dir, &rom, pad1, pad2);
    let mut seen = Vec::new();
    console.run(262 * LINE, |s| seen.push(*s))?;

    // The automatic read: the first bit in bit 15, four zeros below the
    // twelve buttons, and nothing on the second data line of each port.
    check_eq!(console.ram16(0x200), pad1 << 4, "JOY1");
    check_eq!(console.ram16(0x202), pad2 << 4, "JOY2");
    check_eq!(console.ram16(0x204), 0, "JOY3");
    check_eq!(console.ram16(0x206), 0, "JOY4");
    // By hand, the same.
    check_eq!(console.ram16(0x210), pad1 << 4, "port 1 by hand");
    check_eq!(console.ram16(0x212), pad2 << 4, "port 2 by hand");
    check_eq!(
        console.ram(0x214) & 0x03,
        0x01,
        "$4016, the seventeenth bit"
    );
    check_eq!(
        console.ram(0x215) & 0x1F,
        0x1D,
        "$4017, the seventeenth bit"
    );

    // When: once, on the first line of vertical blank, beginning at the
    // first multiple of 256 master clocks — of a count that reads 2 at
    // reset — that is 130 clocks or more into the line; 4224 long.
    let begun = rises(&seen, |s| s.aj_busy);
    check_eq!(begun.len(), 1, "automatic reads in one frame");
    let mut start = VBLANK_LINE * LINE + 130;
    while !(start + 2).is_multiple_of(256) {
        start += 1;
    }
    check_eq!(
        begun[0].m,
        start + 1,
        "the master clock the busy flag went up"
    );
    let busy = u64::try_from(seen.iter().filter(|s| s.aj_busy).count()).expect("small");
    check_eq!(busy, 4224, "master clocks the busy flag was up for");
    println!(
        "automatic read: line {}, master clock {} of it",
        begun[0].line(),
        begun[0].lx()
    );
    Ok(())
}

#[test]
fn the_controllers_are_read_by_the_chip_and_by_hand() {
    let Some(dir) = example() else { return };
    let design = far_side_design(&dir, None);
    pads_body(&design, &dir).unwrap_or_else(|e| panic!("{e}"));
}

// ---------------------------------------------------------------------------
// DMA
// ---------------------------------------------------------------------------

/// What a test says a transfer should have done on bus B.
struct Transfer {
    /// The value written to `$420B`.
    mask: u8,
    /// Per channel in the order they run: the bytes on bus B, as
    /// `(address, value)`.
    channels: Vec<Vec<(u8, u8)>>,
    /// Bus B is the source.
    b_to_a: bool,
    /// The address is in the picture unit's port, where the test sees
    /// the strobes.
    on_port: bool,
}

/// Whether the processor's clock is stopped for the refresh pause in
/// master clock `m`.
fn paused(m: u64) -> bool {
    (REFRESH_FROM..REFRESH_TO).contains(&(m % LINE))
}

/// Processor clocks from master clock `from` to master clock `to`, both
/// included.
fn ticks_between(from: u64, to: u64) -> u64 {
    u64::try_from((from..=to).filter(|m| !paused(*m)).count()).expect("small")
}

fn dma_body(design: &Design, dir: &Path) -> Result<(), String> {
    let data: Vec<u8> = (0x10..0x20).collect();

    let mut rom = Rom::new();
    let mut a = Asm::at(0x8000);
    a.prologue();
    // 1. Channel 0: six bytes of ROM to $2118 and $2119 alternately.
    a.poke(0x4300, 0x01);
    a.poke(0x4301, 0x18);
    a.abs(0xA2, "data"); //             ldx #data
    a.op(&[0x8E, 0x02, 0x43]); //       stx $4302
    a.poke(0x4304, 0x00);
    a.op(&[0xA2, 0x06, 0x00]); //       ldx #6
    a.op(&[0x8E, 0x05, 0x43]); //       stx $4305
    a.poke(0x420B, 0x01);
    a.op(&[0xEA]); //                   nop
    a.op(&[0xAE, 0x02, 0x43, 0x8E, 0x00, 0x02]); // ldx $4302 : stx $0200
    a.op(&[0xAE, 0x05, 0x43, 0x8E, 0x02, 0x02]); // ldx $4305 : stx $0202
    // 2. Channels 1 and 2 in one write. 1: three bytes from a fixed
    //    address to $2104. 2: five bytes downwards to $2110, $2110,
    //    $2111, $2111, $2110.
    a.poke(0x4310, 0x08);
    a.poke(0x4311, 0x04);
    a.abs(0xA2, "data8"); //            ldx #data + 8
    a.op(&[0x8E, 0x12, 0x43]); //       stx $4312
    a.poke(0x4314, 0x00);
    a.op(&[0xA2, 0x03, 0x00]); //       ldx #3
    a.op(&[0x8E, 0x15, 0x43]); //       stx $4315
    a.poke(0x4320, 0x13);
    a.poke(0x4321, 0x10);
    a.abs(0xA2, "data15"); //           ldx #data + 15
    a.op(&[0x8E, 0x22, 0x43]); //       stx $4322
    a.poke(0x4324, 0x00);
    a.op(&[0xA2, 0x05, 0x00]); //       ldx #5
    a.op(&[0x8E, 0x25, 0x43]); //       stx $4325
    a.poke(0x420B, 0x06);
    a.op(&[0xEA]); //                   nop
    a.op(&[0xAE, 0x12, 0x43, 0x8E, 0x04, 0x02]); // ldx $4312 : stx $0204
    a.op(&[0xAE, 0x22, 0x43, 0x8E, 0x06, 0x02]); // ldx $4322 : stx $0206
    a.op(&[0xAE, 0x15, 0x43, 0x8E, 0x08, 0x02]); // ldx $4315 : stx $0208
    a.op(&[0xAE, 0x25, 0x43, 0x8E, 0x0A, 0x02]); // ldx $4325 : stx $020A
    // 3. Channel 3, the other way: $2120-$2123 to work RAM at $7E0300.
    a.poke(0x2120, 0xC1);
    a.poke(0x2121, 0xC2);
    a.poke(0x2122, 0xC3);
    a.poke(0x2123, 0xC4);
    a.poke(0x4330, 0x84);
    a.poke(0x4331, 0x20);
    a.op(&[0xA2, 0x00, 0x03]); //       ldx #$0300
    a.op(&[0x8E, 0x32, 0x43]); //       stx $4332
    a.poke(0x4334, 0x7E);
    a.op(&[0xA2, 0x04, 0x00]); //       ldx #4
    a.op(&[0x8E, 0x35, 0x43]); //       stx $4335
    a.poke(0x420B, 0x08);
    a.op(&[0xEA]); //                   nop
    // 4. Channel 0 again: sixteen bytes of ROM into work RAM at $0400
    //    through its port at $2180, and two of them read back that way.
    a.poke(0x2181, 0x00);
    a.poke(0x2182, 0x04);
    a.poke(0x2183, 0x00);
    a.poke(0x4300, 0x00);
    a.poke(0x4301, 0x80);
    a.abs(0xA2, "data"); //             ldx #data
    a.op(&[0x8E, 0x02, 0x43]); //       stx $4302
    a.op(&[0xA2, 0x10, 0x00]); //       ldx #16
    a.op(&[0x8E, 0x05, 0x43]); //       stx $4305
    a.poke(0x420B, 0x01);
    a.op(&[0xEA]); //                   nop
    a.poke(0x2181, 0x00);
    a.poke(0x2182, 0x04);
    a.copy(0x2180, 0x0220);
    a.copy(0x2180, 0x0221);
    // 5. A transfer cannot read the chip's own registers on the A side:
    //    two bytes "from" $4216 to $2130 still take their time.
    a.poke(0x4202, 0x03);
    a.poke(0x4203, 0x05); //            RDMPYL = 15, were it readable
    a.poke(0x4300, 0x00);
    a.poke(0x4301, 0x30);
    a.op(&[0xA2, 0x16, 0x42]); //       ldx #$4216
    a.op(&[0x8E, 0x02, 0x43]); //       stx $4302
    a.op(&[0xA2, 0x02, 0x00]); //       ldx #2
    a.op(&[0x8E, 0x05, 0x43]); //       stx $4305
    a.poke(0x420B, 0x01);
    a.op(&[0xEA]); //                   nop
    a.op(&[0xDB]); //                   stp
    a.label("data");
    a.op(&data[..8]);
    a.label("data8");
    a.op(&data[8..15]);
    a.label("data15");
    a.op(&data[15..]);
    let labels = a.finish(&mut rom);
    vector(&mut rom, VEC_RESET, 0x8000);
    let base = u16::try_from(labels["data"]).expect("bank zero");

    let mut console = Console::boot(design, dir, &rom, 0, 0);
    let mut seen = Vec::new();
    console.run(200_000, |s| seen.push(*s))?;

    let transfers = [
        Transfer {
            mask: 0x01,
            channels: vec![vec![
                (0x18, data[0]),
                (0x19, data[1]),
                (0x18, data[2]),
                (0x19, data[3]),
                (0x18, data[4]),
                (0x19, data[5]),
            ]],
            b_to_a: false,
            on_port: true,
        },
        Transfer {
            mask: 0x06,
            channels: vec![
                vec![(0x04, data[8]); 3],
                vec![
                    (0x10, data[15]),
                    (0x10, data[14]),
                    (0x11, data[13]),
                    (0x11, data[12]),
                    (0x10, data[11]),
                ],
            ],
            b_to_a: false,
            on_port: true,
        },
        Transfer {
            mask: 0x08,
            channels: vec![vec![(0x20, 0xC1), (0x21, 0xC2), (0x22, 0xC3), (0x23, 0xC4)]],
            b_to_a: true,
            on_port: true,
        },
        Transfer {
            mask: 0x01,
            channels: vec![vec![(0x80, 0x00); 16]],
            b_to_a: false,
            on_port: false,
        },
        // The byte "read" from $4216 is $FF, not the 15 that is there.
        Transfer {
            mask: 0x01,
            channels: vec![vec![(0x30, 0xFF); 2]],
            b_to_a: false,
            on_port: true,
        },
    ];

    // The writes of $420B, in order, and the times the processor was
    // stopped.
    let starts: Vec<usize> = console
        .cycles
        .iter()
        .enumerate()
        .filter(|(_, c)| c.write && c.vda && c.addr == 0x00_420B)
        .map(|(i, _)| i)
        .collect();
    check_eq!(starts.len(), transfers.len(), "writes of $420B");
    let stopped_from = rises(&seen, |s| s.dma);
    check_eq!(stopped_from.len(), transfers.len(), "times a DMA ran");

    let mut on_port = console.bus_b.iter().filter(|s| s.dma);
    for (n, (transfer, start)) in transfers.iter().zip(&starts).enumerate() {
        let what = format!("transfer {}", n + 1);
        check_eq!(console.cycles[*start].data, transfer.mask, "{what}: $420B");
        // The processor makes one more cycle — the next opcode fetch —
        // and stops as it ends.
        let fetch = &console.cycles[start + 1];
        check!(fetch.vpa && fetch.vda, "{what}: the cycle after the write");
        let pause = fetch.end;
        check_eq!(
            stopped_from[n].m,
            pause + 1,
            "{what}: where the processor stopped"
        );

        // To a multiple of eight master clocks since reset: one to eight.
        let mut aligned = pause + 1;
        while aligned % 8 != 7 || paused(aligned) {
            aligned += 1;
        }
        // Eight for the transfer, then eight and eight a byte for each
        // channel.
        let mut at = after_ticks(aligned + 1, 8);
        for bytes in &transfer.channels {
            at = after_ticks(at + 1, 8);
            for (addr, value) in bytes {
                // The source is strobed in the seventh master clock of
                // the byte's eight and the destination in the eighth.
                let (read, write) = (after_ticks(at + 1, 7), after_ticks(at + 1, 8));
                at = write;
                if !transfer.on_port {
                    continue;
                }
                let Some(strobe) = on_port.next() else {
                    return Err(format!("{what}: bus B strobes ran out"));
                };
                let want = BusB {
                    at: if transfer.b_to_a { read } else { write },
                    dma: true,
                    write: !transfer.b_to_a,
                    addr: *addr,
                    data: *value,
                };
                check_eq!(*strobe, want, "{what}: a strobe on bus B");
            }
        }
        // Then to a whole number of the next cycle's clocks since the
        // pause, and never none.
        let next = &console.cycles[start + 2];
        let (length, _) = speed(next, false);
        let mut resume = at + 1;
        while paused(resume) || !ticks_between(pause + 1, resume).is_multiple_of(length) {
            resume += 1;
        }
        let stopped = seen
            .iter()
            .filter(|s| s.dma && s.m > pause && s.m <= resume + 64)
            .count();
        check_eq!(
            u64::try_from(stopped).expect("small"),
            resume - pause,
            "{what}: master clocks the processor was stopped for"
        );
        check_eq!(
            next.end,
            after_ticks(resume + 1, length),
            "{what}: the end of the first cycle after it"
        );
        println!(
            "{what}: stopped {} master clocks for {} byte(s) on {} channel(s)",
            resume - pause,
            transfer.channels.iter().map(Vec::len).sum::<usize>(),
            transfer.channels.len()
        );
    }
    check!(
        on_port.next().is_none(),
        "a DMA strobed the picture unit's port more than the transfers account for"
    );

    // The registers afterwards: the count at zero, the address stepped,
    // held, or stepped back.
    check_eq!(
        console.ram16(0x200),
        base + 6,
        "1: A1T after six bytes upwards"
    );
    check_eq!(console.ram16(0x202), 0, "1: DAS");
    check_eq!(
        console.ram16(0x204),
        base + 8,
        "2: A1T of the fixed channel"
    );
    check_eq!(
        console.ram16(0x206),
        base + 10,
        "2: A1T after five bytes downwards"
    );
    check_eq!(console.ram16(0x208), 0, "2: DAS of channel 1");
    check_eq!(console.ram16(0x20A), 0, "2: DAS of channel 2");
    // The other direction landed in work RAM.
    let got: Vec<u8> = (0x300..0x304).map(|a| console.ram(a)).collect();
    check_eq!(got, [0xC1, 0xC2, 0xC3, 0xC4], "3: work RAM at $7E0300");
    // And the port at $2180 wrote sixteen bytes and reads them back.
    let got: Vec<u8> = (0x400..0x410).map(|a| console.ram(a)).collect();
    check_eq!(got, data, "4: work RAM at $7E0400");
    check_eq!(console.ram(0x410), 0, "4: one byte too many");
    check_eq!(
        (console.ram(0x220), console.ram(0x221)),
        (data[0], data[1]),
        "4: read back through $2180"
    );
    Ok(())
}

#[test]
fn dma_copies_in_the_documented_pattern_and_takes_the_documented_time() {
    let Some(dir) = example() else { return };
    let design = far_side_design(&dir, None);
    dma_body(&design, &dir).unwrap_or_else(|e| panic!("{e}"));
}

// ---------------------------------------------------------------------------
// HDMA
// ---------------------------------------------------------------------------

/// Master clocks to a frame of the far side's raster, which has no
/// short line.
const FRAME: u64 = 262 * LINE;

/// Where the three HDMA tables and the two indirect blocks are.
const HDMA_T0: u16 = 0x9000;
const HDMA_T1: u16 = 0x9010;
const HDMA_T2: u16 = 0x9020;
const HDMA_PA: u16 = 0x9030;
const HDMA_PB: u16 = 0x9034;

/// The program: three channels set up, `$420C` written, `STP`.
///
/// * Channel 0, direct, one byte a line to `$2105`: `$11` and then two
///   lines of nothing; `$21` and `$22` on two lines running (the repeat
///   flag); `$33`; the end.
/// * Channel 1, indirect, two bytes a line to `$2110` and `$2111`: a
///   pair, a line of nothing, another pair from somewhere else, the end.
/// * Channel 2, direct, to `$2106`: `$55` and 126 lines of nothing,
///   `$56` and 126 more, and a `$57` that is due on line 254, in the
///   vertical blank, where HDMA does not run.
fn hdma_program() -> Rom {
    let mut rom = Rom::new();
    let mut a = Asm::at(0x8000);
    a.prologue();
    for (ch, mode, port, table) in [
        (0u16, 0x00u8, 0x05u8, HDMA_T0),
        (1, 0x41, 0x10, HDMA_T1),
        (2, 0x00, 0x06, HDMA_T2),
    ] {
        let base = 0x4300 + 0x10 * ch;
        let [lo, hi] = table.to_le_bytes();
        a.poke(base, mode);
        a.poke(base + 1, port);
        a.poke(base + 2, lo);
        a.poke(base + 3, hi);
        a.poke(base + 4, 0x00); //      the table's bank
        a.poke(base + 7, 0x00); //      the indirect bank
    }
    a.poke(0x420C, 0x07);
    a.op(&[0xDB]); // stp
    a.finish(&mut rom);
    vector(&mut rom, VEC_RESET, 0x8000);

    let [pa_lo, pa_hi] = HDMA_PA.to_le_bytes();
    let [pb_lo, pb_hi] = HDMA_PB.to_le_bytes();
    let tables: [(u16, &[u8]); 5] = [
        (HDMA_T0, &[0x03, 0x11, 0x82, 0x21, 0x22, 0x01, 0x33, 0x00]),
        (
            HDMA_T1,
            &[0x02, pa_lo, pa_hi, 0x81, pb_lo, pb_hi, 0x00, 0xEE, 0xEE],
        ),
        (HDMA_T2, &[0x7F, 0x55, 0x7F, 0x56, 0x7F, 0x57, 0x00]),
        (HDMA_PA, &[0xA1, 0xA2]),
        (HDMA_PB, &[0xB1, 0xB2]),
    ];
    for (at, bytes) in tables {
        for (i, byte) in bytes.iter().enumerate() {
            let address = u32::from(at) + u32::try_from(i).expect("small");
            rom.insert(address & 0x7FFF, *byte);
        }
    }
    rom
}

/// What HDMA does on a line of the program's frame: how many
/// eight-master-clock steps, and the bytes it writes as `(step,
/// register, byte)`, the step being the one whose last clock strobes it.
fn hdma_line(line: u64) -> (u64, Vec<(u64, u8, u8)>) {
    // Channel 2 is alive on every line: a byte and its line step on the
    // lines it writes, the line step alone on the others.
    match line {
        // 0: a byte and a step; 1: two bytes and a step; 2: the same.
        0 => (
            7,
            vec![
                (0, 0x05, 0x11),
                (2, 0x10, 0xA1),
                (3, 0x11, 0xA2),
                (5, 0x06, 0x55),
            ],
        ),
        // 0 counts; 1 counts out and reads its entry and its pointer.
        1 => (5, vec![]),
        // 0 counts out and reads; 1 writes, counts out, reads the end
        // and, being indirect, the two bytes after it.
        2 => (7, vec![(1, 0x10, 0xB1), (2, 0x11, 0xB2)]),
        3 => (3, vec![(0, 0x05, 0x21)]),
        4 => (3, vec![(0, 0x05, 0x22)]),
        5 => (3, vec![(0, 0x05, 0x33)]),
        127 => (2, vec![(0, 0x06, 0x56)]),
        _ => (1, vec![]),
    }
}

/// Two frames and the start of a third: the program's own frame, which
/// began before `$420C` was written; a frame of HDMA; and enough of the
/// next to see it begin again.
fn hdma_body(design: &Design, dir: &Path) -> Result<(), String> {
    hdma_run(design, dir, 2 * FRAME + 2 * LINE)
}

/// The first eight lines of the frame of HDMA, which is where most of
/// what can go wrong shows.
fn hdma_body_short(design: &Design, dir: &Path) -> Result<(), String> {
    hdma_run(design, dir, FRAME + 8 * LINE)
}

fn hdma_run(design: &Design, dir: &Path, until: u64) -> Result<(), String> {
    let whole = until >= 2 * FRAME + 2 * LINE;
    let mut console = Console::boot(design, dir, &hdma_program(), 0, 0);
    let hdma = console
        .sim
        .net("snes_far_side.u_main.u_cpu.dbg_hdma")
        .ok_or("no dbg_hdma")?;
    let mut busy: Vec<u64> = Vec::new();
    while console.m < until {
        let m = console.m;
        if console.get(hdma) != 0 {
            busy.push(m);
        }
        console.step();
    }

    // The first frame is not looked at. Line 0 had gone by when `$420C`
    // was written, so the channels ran on the line counters and table
    // addresses power-on leaves — `$FF`, whose repeat flag is set — and
    // what they wrote is what that makes.
    let writes: Vec<&BusB> = console
        .bus_b
        .iter()
        .filter(|s| !s.dma && s.write && s.at >= FRAME)
        .collect();

    // The second frame, line by line.
    let cycle_ends: Vec<u64> = console.cycles.iter().map(|c| c.end).collect();
    let after = |m: u64| -> Result<u64, String> {
        let i = cycle_ends.partition_point(|e| *e < m);
        cycle_ends
            .get(i)
            .copied()
            .ok_or_else(|| format!("no bus cycle ends after master clock {m}"))
    };
    let mut want: Vec<BusB> = Vec::new();
    let mut want_busy = 0u64;
    // Line 0's set-up, at H = 6: eighteen, and a step for each table
    // byte read — one for a direct channel, three for an indirect one.
    for frame in [1u64, 2] {
        let asked = frame * FRAME + 24;
        if asked + 200 > until {
            continue;
        }
        let taken = after(asked + 1)?;
        let steps = 5;
        let resumed = after(taken + 1)?;
        check_eq!(
            resumed - taken,
            18 + 8 * steps + 6,
            "frame {frame}: master clocks from the cycle the set-up waited for to the next"
        );
        want_busy += 18 + 8 * steps;
    }
    for (frame, lines) in [(1u64, 0..262u64), (2, 0..2)] {
        for line in lines {
            let asked = frame * FRAME + line * LINE + 1112;
            if asked + 200 > until {
                continue;
            }
            let taken = after(asked + 1)?;
            let resumed = after(taken + 1)?;
            // The vertical blank: nothing, and the processor's cycles
            // one after another.
            if line >= VBLANK_LINE {
                check_eq!(
                    resumed - taken,
                    6,
                    "line {line}: a bus cycle in the vertical blank"
                );
                continue;
            }
            let (steps, bytes) = hdma_line(line);
            check_eq!(
                resumed - taken,
                18 + 8 * steps + 6,
                "frame {frame}, line {line}: master clocks the processor was stopped, and a cycle"
            );
            want_busy += 18 + 8 * steps;
            for (step, reg, byte) in bytes {
                want.push(BusB {
                    at: taken + 18 + 8 * (step + 1),
                    dma: false,
                    write: true,
                    addr: reg,
                    data: byte,
                });
            }
        }
    }
    let got: Vec<BusB> = writes.iter().map(|s| (*s).clone()).collect();
    check_eq!(got.len(), want.len(), "bytes HDMA wrote: {got:?}");
    for (g, w) in got.iter().zip(&want) {
        check_eq!(g, w, "a byte HDMA wrote");
    }

    // Master clocks HDMA had the buses for. (In the first frame it ran
    // too, on line counters nobody had set: that is not counted.)
    let later = u64::try_from(busy.iter().filter(|m| **m >= FRAME).count()).expect("small");
    check_eq!(
        later,
        want_busy,
        "master clocks of HDMA from the second frame on"
    );

    if !whole {
        return Ok(());
    }
    // Where it left the channels, in the third frame's second line:
    // channel 0 two lines into its first entry, channel 1 waiting out
    // its first, channel 2 one line into 127.
    let cpu_mem = |console: &Console<'_>, name: &str, ch: u64| -> Result<u8, String> {
        let handle = console
            .sim
            .memory(&format!("snes_far_side.u_main.u_cpu.{name}"))
            .ok_or_else(|| format!("no memory {name}"))?;
        let value = console
            .sim
            .get_mem(handle, ch)
            .and_then(|v| v.to_u64())
            .ok_or_else(|| format!("{name}[{ch}] is not a number"))?;
        Ok(u8::try_from(value).expect("a byte"))
    };
    let word = |console: &Console<'_>, lo: &str, hi: &str, ch: u64| -> Result<u16, String> {
        Ok(u16::from_le_bytes([
            cpu_mem(console, lo, ch)?,
            cpu_mem(console, hi, ch)?,
        ]))
    };
    check_eq!(
        cpu_mem(&console, "ntrl", 0)?,
        0x01,
        "channel 0's line counter"
    );
    check_eq!(
        word(&console, "a2al", "a2ah", 0)?,
        HDMA_T0 + 2,
        "channel 0's table address"
    );
    check_eq!(
        cpu_mem(&console, "ntrl", 1)?,
        0x81,
        "channel 1's line counter"
    );
    check_eq!(
        word(&console, "a2al", "a2ah", 1)?,
        HDMA_T1 + 6,
        "channel 1's table address"
    );
    check_eq!(
        word(&console, "dasl", "dash", 1)?,
        HDMA_PB,
        "channel 1's indirect address"
    );
    check_eq!(
        cpu_mem(&console, "ntrl", 2)?,
        0x7D,
        "channel 2's line counter"
    );
    // The table's start is not touched.
    check_eq!(
        word(&console, "a1tl", "a1th", 1)?,
        HDMA_T1,
        "channel 1's A1T"
    );
    println!(
        "{} bytes written by HDMA in a frame and two lines; {later} master clocks of it",
        got.len()
    );
    Ok(())
}

#[test]
fn hdma_follows_its_tables_line_by_line_and_takes_the_documented_time() {
    let Some(dir) = example() else { return };
    let design = far_side_design(&dir, None);
    hdma_body(&design, &dir).unwrap_or_else(|e| panic!("{e}"));
}

const HDMA_FAULTS: &[Fault] = &[
    Fault {
        what: "the repeat flag is ignored",
        from: "h_do[hch]   <= ntrl_dec[7];",
        to: "h_do[hch]   <= 1'b0;",
    },
    Fault {
        what: "an indirect channel reads its data from the table",
        from: "wire        h_x_ind  = (hst == H_XFER) & h_ind;",
        to: "wire        h_x_ind  = 1'b0;",
    },
    Fault {
        what: "a zero line counter does not finish a channel",
        from: "h_term[hch] <= (dma_data == 8'h00);",
        to: "h_term[hch] <= 1'b0;",
    },
    Fault {
        what: "the overhead is sixteen master clocks",
        from: "if (hcnt == 5'd17) hst <= H_PICK;",
        to: "if (hcnt == 5'd15) hst <= H_PICK;",
    },
    Fault {
        what: "the set-up leaves do-transfer clear",
        from: "h_do[hch]   <= 1'b1;",
        to: "h_do[hch]   <= (hst == H_LINE);",
    },
];

/// The one fault that shows only in the vertical blank, 225 lines in.
const HDMA_BLANK_FAULTS: &[Fault] = &[Fault {
    what: "HDMA runs in the vertical blank",
    from: "end else if (~vblank & (lx_now == 11'd1112) & (h_live != 8'h00)) begin",
    to: "end else if ((lx_now == 11'd1112) & (h_live != 8'h00)) begin",
}];

#[test]
fn the_hdma_test_catches_each_deliberate_fault() {
    each_fault_is_caught(HDMA_FAULTS, hdma_body_short);
    each_fault_is_caught(HDMA_BLANK_FAULTS, hdma_body);
}

// ---------------------------------------------------------------------------
// Deliberate faults
//
// A test that passes proves nothing until it has been seen to fail. Each
// fault below is one line of `cpu5a22.v` replaced by a wrong one; the
// test named beside it must then fail. The last list is the other kind:
// faults that every test here still passes with, kept so that the day a
// test starts catching one, this file says so and the README is put
// right.
// ---------------------------------------------------------------------------

/// A test's body: the console's design in, a complaint out.
type Body = fn(&Design, &Path) -> Result<(), String>;

/// Runs `body` against the RTL with each fault in turn and requires it
/// to complain every time.
fn each_fault_is_caught(faults: &[Fault], body: Body) {
    let Some(dir) = example() else { return };
    for fault in faults {
        let design = far_side_design(&dir, Some(fault));
        match body(&design, &dir) {
            Err(why) => println!(
                "{}: caught — {}",
                fault.what,
                why.lines().next().unwrap_or_default()
            ),
            Ok(()) => panic!("the fault `{}` was not caught", fault.what),
        }
    }
}

const CYCLE_FAULTS: &[Fault] = &[
    Fault {
        what: "work RAM's mirror is a six-clock cycle",
        from: "2'd0:    c_len = 4'd8;",
        to: "2'd0:    c_len = 4'd6;",
    },
    Fault {
        what: "the serial joypad port is a six-clock cycle",
        from: "(c_lo[12:9] == 4'd0) ? 4'd12 : 4'd6",
        to: "(c_lo[12:9] == 4'd0) ? 4'd6 : 4'd6",
    },
    Fault {
        what: "an internal cycle is eight clocks",
        from: "if (!c_access)                     c_len = 4'd6;",
        to: "if (!c_access)                     c_len = 4'd8;",
    },
    Fault {
        what: "$420D is ignored",
        from: "5'h0D: memsel      <= c_dout[0] & (FASTROM != 0);",
        to: "5'h0D: memsel      <= 1'b0;",
    },
    Fault {
        what: "$420D makes every bank fast",
        from: "c_len = (c_bank[7] & memsel) ? 4'd6 : 4'd8;\n        end else if (c_lo[15])",
        to: "c_len = memsel ? 4'd6 : 4'd8;\n        end else if (c_lo[15])",
    },
    Fault {
        what: "there is no refresh pause",
        from: "refresh <= (REFRESH != 0);",
        to: "refresh <= 1'b0;",
    },
    Fault {
        what: "the refresh pause begins a clock late",
        from: "if (lx_now == 11'd535)",
        to: "if (lx_now == 11'd536)",
    },
    Fault {
        what: "the refresh pause is 39 clocks",
        from: "else if (lx_now == 11'd575)",
        to: "else if (lx_now == 11'd574)",
    },
];

const MATH_FAULTS: &[Fault] = &[
    Fault {
        what: "a multiplication is seven steps",
        from: "math_n   <= 5'd8;",
        to: "math_n   <= 5'd7;",
    },
    Fault {
        what: "the multiplier steps on master clocks, not cycles",
        from: "end else if (acc_end & (math_n != 5'd0)) begin",
        to: "end else if (tick & (math_n != 5'd0)) begin",
    },
    Fault {
        what: "a multiplication leaves the quotient register alone",
        from: "rddiv    <= {8'h00, c_dout};",
        to: "rddiv    <= rddiv;",
    },
    Fault {
        what: "the divider starts a bit too low",
        from: "shifter  <= {c_dout, 15'd0};",
        to: "shifter  <= {1'b0, c_dout, 14'd0};",
    },
];

const NMI_FAULTS: &[Fault] = &[
    Fault {
        what: "reading $4210 does not clear the flag",
        from: "if (rd_cpu & (rn == 5'h10)) rdnmi <= 1'b0;",
        to: "",
    },
    Fault {
        what: "the NMI ignores its enable",
        from: "wire nmi_line = rdnmi & nmi_en;",
        to: "wire nmi_line = rdnmi;",
    },
    Fault {
        what: "the flag goes up a master clock early",
        from: "if (nmi_due) rdnmi <= 1'b1;",
        to: "if (vblank & ~vblank_q) rdnmi <= 1'b1;",
    },
    Fault {
        what: "the flag stays up after vertical blank",
        from: "if (~vblank) rdnmi <= 1'b0;",
        to: "",
    },
];

const TIMER_FAULTS: &[Fault] = &[
    Fault {
        what: "the timer flag is a master clock early",
        from: "irq_dly   <= h_zero ? 4'd9 : 4'd13;",
        to: "irq_dly   <= h_zero ? 4'd9 : 4'd12;",
    },
    Fault {
        what: "mode 2 waits as long as the others",
        from: "irq_dly   <= h_zero ? 4'd9 : 4'd13;",
        to: "irq_dly   <= 4'd13;",
    },
    Fault {
        what: "mode 3 ignores the line",
        from: "(v_match | (hv_mode == 2'd1));",
        to: "1'b1;",
    },
    Fault {
        what: "mode 2 looks at HTIME",
        from: "(lx_now[10:2] == (hv_mode == 2'd2 ? 9'd0 : htime))",
        to: "(lx_now[10:2] == htime)",
    },
    Fault {
        what: "reading $4211 does not clear the flag",
        from: "if (rd_cpu & (rn == 5'h11)) timeup <= 1'b0;",
        to: "",
    },
    Fault {
        what: "writing mode 0 does not clear the flag",
        from: "if (wr_cpu & (rn == 5'h00) & (c_dout[5:4] == 2'd0)) timeup <= 1'b0;",
        to: "",
    },
    // Caught only by where the window for "the vector is read so long
    // after the flag" was put, and that was put round what the RTL does:
    // 63 master clocks with the delay, 55 without. This notices a
    // change. It is not evidence that a cycle's delay is right.
    Fault {
        what: "the core sees an interrupt line at once, not a cycle late",
        from: "if (ce_core) begin\n                irq_core <= timeup | irq_ext;",
        to: "if (1'b1) begin\n                irq_core <= timeup | irq_ext;",
    },
];

const PAD_FAULTS: &[Fault] = &[
    Fault {
        what: "the automatic read takes fifteen bits",
        from: "if (aj_step == 6'd32) aj_busy <= 1'b0;",
        to: "if (aj_step == 6'd30) aj_busy <= 1'b0;",
    },
    Fault {
        what: "JOY2 is read from port 1",
        from: "joy2 <= {joy2[14:0], joy2_d[0]};",
        to: "joy2 <= {joy2[14:0], joy1_d[0]};",
    },
    Fault {
        what: "the automatic read does not latch",
        from: "aj_latch <= 1'b1;",
        to: "aj_latch <= 1'b0;",
    },
    Fault {
        what: "the automatic read ignores its enable",
        from: "if (joy_en) begin",
        to: "if (1'b0) begin",
    },
    Fault {
        what: "$4017 clocks port 1",
        from: "joy2_clk_q <= ~(aj_clk_low | (rd_4017 & joy_live));",
        to: "joy2_clk_q <= ~(aj_clk_low | (rd_4016 & joy_live));",
    },
];

const DMA_FAULTS: &[Fault] = &[
    Fault {
        what: "pattern 1 writes one address",
        from: "3'd1:       b_off = {1'b0, bstep[0]};",
        to: "3'd1:       b_off = 2'd0;",
    },
    Fault {
        what: "pattern 3 alternates every byte",
        from: "3'd3, 3'd7: b_off = {1'b0, bstep[1]};",
        to: "3'd3, 3'd7: b_off = {1'b0, bstep[0]};",
    },
    Fault {
        what: "a transfer does not wait for a multiple of eight",
        from: "D_ALIGN: if (tick & (g8 == 3'd7)) begin",
        to: "D_ALIGN: if (tick) begin",
    },
    Fault {
        what: "the processor resumes without waiting for its own clock",
        from: "D_SYNC: if (tick & (pc_cnt == c_len - 4'd1)) begin",
        to: "D_SYNC: if (tick) begin",
    },
    Fault {
        what: "the A address never steps down",
        from: "2'd2:    a1t_next = ch_a1t - 16'd1;",
        to: "2'd2:    a1t_next = ch_a1t + 16'd1;",
    },
    Fault {
        what: "a fixed A address steps",
        from: "default: a1t_next = ch_a1t;",
        to: "default: a1t_next = ch_a1t + 16'd1;",
    },
    Fault {
        what: "the processor stops a cycle early",
        from: "dma_go <= (c_dout != 8'h00);",
        to: "dma_go <= 1'b0; if (c_dout != 8'h00) begin dst <= D_ALIGN; pc_cnt <= 4'd0; end",
    },
    Fault {
        what: "a transfer reads the chip's own registers",
        from: "wire [7:0] d_din = d_to_a ? b_din : d_a_own ? 8'hFF : a_din;",
        to: "wire [7:0] d_din = d_to_a ? b_din : a_din;",
    },
    Fault {
        what: "the source and the destination are strobed together",
        from: "wire d_src    = d_byte & tick & (slot == 3'd6);",
        to: "wire d_src    = d_byte & tick & (slot == 3'd7);",
    },
];

/// Faults that every test in this file passes with. Each is something
/// the RTL does on the strength of a document and nothing here measures.
const UNCAUGHT: &[(Fault, Body)] = &[
    // The auto-joypad read is documented to begin between dots 32.5 and
    // 95.5. The lower bound decides nothing in the one phase a test
    // from reset reaches: the read begins at master clock 299 of the
    // line either way.
    (
        Fault {
            what: "the automatic read may begin 100 clocks into the line",
            from: "(lx_now >= 11'd130)",
            to: "(lx_now >= 11'd100)",
        },
        pads_body,
    ),
];

#[test]
fn the_cycle_length_test_catches_each_deliberate_fault() {
    each_fault_is_caught(CYCLE_FAULTS, cycles_body);
}

#[test]
fn the_multiply_and_divide_test_catches_each_deliberate_fault() {
    each_fault_is_caught(MATH_FAULTS, math_body);
}

#[test]
fn the_nmi_test_catches_each_deliberate_fault() {
    each_fault_is_caught(NMI_FAULTS, nmi_body);
}

#[test]
fn the_timer_test_catches_each_deliberate_fault() {
    each_fault_is_caught(TIMER_FAULTS, timer_body);
}

#[test]
fn the_controller_test_catches_each_deliberate_fault() {
    each_fault_is_caught(PAD_FAULTS, pads_body);
}

#[test]
fn the_dma_test_catches_each_deliberate_fault() {
    each_fault_is_caught(DMA_FAULTS, dma_body);
}

#[test]
fn some_faults_are_caught_by_nothing_here() {
    let Some(dir) = example() else { return };
    for (fault, body) in UNCAUGHT {
        let design = far_side_design(&dir, Some(fault));
        if let Err(why) = body(&design, &dir) {
            panic!(
                "the fault `{}` is caught now, which is good news: move it to the list of \
                 faults its test catches and correct ip/cpu/cpu5a22/README.md.\n{why}",
                fault.what
            );
        }
    }
}

// ---------------------------------------------------------------------------
// The project
// ---------------------------------------------------------------------------

#[test]
fn the_project_resolves_and_synthesises() {
    let Some(dir) = example() else { return };
    let built = build(&dir, None, |_| {});
    // Who each elaborated source belongs to: seven library packages and
    // the project itself.
    let mut owners: Vec<&str> = built.sources.iter().map(|(o, _, _)| o.as_str()).collect();
    owners.sort_unstable();
    owners.dedup();
    assert_eq!(
        owners,
        [
            "cpu5a22", "ppu5c77", "sdsp", "snes", "snes_apu", "spc700", "uart", "w65c816"
        ]
    );
    assert!(built.blackboxes.is_empty(), "a package became a black box");
    assert!(built.skipped.is_empty(), "a source was skipped");

    let mut design = built.design.expect("the project elaborates to a design");
    let mut diags = Diagnostics::new();
    let options = SynthOptions {
        files: Some(Rc::new(example_files(&dir))),
        ..SynthOptions::default()
    };
    synth_run(&mut design, &options, &mut diags);
    let complaints: Vec<String> = diags
        .iter()
        .filter(|d| d.severity >= Severity::Warning)
        .map(|d| format!("{}: {}", d.severity, d.message))
        .collect();
    assert!(
        complaints.is_empty(),
        "the console synthesises with complaints:\n  {}",
        complaints.join("\n  ")
    );
    let module = design.module(design.top.expect("a top"));
    let latches = module
        .cells
        .iter()
        .filter(|(_, c)| matches!(c.kind, CellKind::Dlatch))
        .count();
    assert_eq!(latches, 0, "the console inferred {latches} latch(es)");
}

/// The part the console is for: `docs/snes.md` section 5.
const DEVICE: &str = "xc7a100t-fgg484";

#[test]
fn the_console_maps_onto_the_xc7a100t() {
    let Some(dir) = example() else { return };
    let mut design = build(&dir, None, |_| {})
        .design
        .expect("the project elaborates");
    let top = design.top.expect("a top");
    let device = fpga::target(DEVICE).expect("the XC7A100T is a built-in device");

    // No board: the console is board-neutral, so no pin is placed and
    // the only constraints are the design's own attributes.
    let mut diags = Diagnostics::new();
    let mut map = SourceMap::new();
    let file = map.add("none.rcf", "").expect("fits");
    let mut constraints = Constraints::parse("", file, &mut diags);
    constraints.merge_attrs(&design, top, &mut diags);

    let mut options = FpgaOptions {
        synth: SynthOptions {
            files: Some(Rc::new(example_files(&dir))),
            ..SynthOptions::default()
        },
        ..FpgaOptions::default()
    };
    // As `reticle fpga` maps memories on a 7-series part.
    options.map.vivado_memories = true;
    let flow = fpga::synthesize_for(&mut design, top, device, &constraints, &options, &mut diags)
        .unwrap_or_else(|e| panic!("the Artix-7 flow failed: {e:?}"));
    // A memory that stayed generic is reported here: four of the DMA
    // channel registers did, when two statements wrote each of them.
    let errors: Vec<String> = diags
        .iter()
        .filter(|d| d.severity >= Severity::Error)
        .map(|d| d.message.clone())
        .collect();
    assert!(errors.is_empty(), "the Artix-7 flow reported: {errors:#?}");
    let problems: Vec<String> = fpga::check_nextpnr_json(&design, top, device, &constraints)
        .iter()
        .map(ToString::to_string)
        .collect();
    assert!(
        problems.is_empty(),
        "something is not a primitive of the part:\n  {}",
        problems.join("\n  ")
    );

    println!("{DEVICE}:");
    for (cell, count) in &flow.netlist {
        println!("  {count:>5} x {cell}");
    }
    println!("  {} LUTs, depth {}", flow.luts, flow.lut_depth);
    let mut in_block_ram: Vec<&str> = Vec::new();
    for bram in &flow.primitives.block_rams {
        println!(
            "  {} -> {} block(s) in {}x{} mode, initialised {}",
            bram.memory,
            bram.blocks(),
            bram.mode.0,
            bram.mode.1,
            bram.initialised
        );
        in_block_ram.push(bram.memory.as_str());
    }
    for memory in ["wram", "rom"] {
        assert!(
            in_block_ram.iter().any(|m| m.ends_with(memory)),
            "`{memory}` is not in block RAM; these are: {in_block_ram:?}"
        );
    }
    // The part has 63 400 LUT6. This is a bound to notice a blow-up by,
    // not a budget; README.md has the measured figure.
    assert!(flow.luts < 16_000, "{} LUTs", flow.luts);
}

// ---------------------------------------------------------------------------
// The whole console: the real picture unit and the real sound module
//
// Everything above runs `snes_main` with a raster and two register files
// on its far side, one master clock a clock. From here on it is
// `snes_console` itself, as a board would build it: four clocks to the
// master clock, which is the least the picture unit works with.
// ---------------------------------------------------------------------------

/// System clocks to a master clock, as the console is planned.
const MCLK_DIV: u64 = 4;

/// The console's design: the project as `reticle build` builds it.
fn console_design(dir: &Path, fault: Option<&Fault>) -> Design {
    build(dir, fault, |_| {})
        .design
        .expect("the project elaborates")
}

/// What a board says of the cartridge.
struct CartPins {
    hirom: bool,
    rom_mask: u32,
    ram: bool,
}

impl Default for CartPins {
    fn default() -> CartPins {
        CartPins {
            hirom: false,
            rom_mask: 0x3F_FFFF,
            ram: false,
        }
    }
}

/// A ROM outside the console, on its `rom_*` port: a memory that takes
/// `delay` clocks to answer.
struct Cart {
    image: Rom,
    delay: u64,
    rom_addr: NetHandle,
    rom_rd: NetHandle,
    rom_data: NetHandle,
    rom_ready: NetHandle,
    rom_late: NetHandle,
    rom_quiet: NetHandle,
    /// The clock at which the byte asked for is to appear, and the byte.
    due: Option<(u64, u8)>,
    reads: u64,
    /// The last clock `rom_quiet` was high in, how often it was, and the
    /// fewest clocks from one of those to the next `rom_rd`.
    last_quiet: Option<u64>,
    quiets: u64,
    least_after_quiet: u64,
}

/// `snes_console` in the compiled simulator.
struct Whole<'d> {
    sim: CompiledSim<'d>,
    stopped: NetHandle,
    vid_valid: NetHandle,
    vid_x: NetHandle,
    vid_y: NetHandle,
    vid_rgb: NetHandle,
    vid_frame: NetHandle,
    vid_hsync: NetHandle,
    vid_vsync: NetHandle,
    audio_valid: NetHandle,
    ppu_h: NetHandle,
    ppu_v: NetHandle,
    wram: MemHandle,
    aram: MemHandle,
    hold: NetHandle,
    uart_tx: NetHandle,
    /// The serial pin's changes, by clock.
    tx: Waveform,
    /// The ROM, when it is outside the console.
    cart: Option<Cart>,
    clocks: u64,
    /// The pixels so far, by line, in the order they came.
    lines: BTreeMap<u64, Vec<(u64, u16)>>,
    /// Clocks at which `vid_frame`, `audio_valid` were high; rising
    /// edges of the two sync lines as `(clock, h, v)`.
    frames: Vec<u64>,
    samples: u64,
    hsyncs: Vec<(u64, u64, u64)>,
    vsyncs: Vec<(u64, u64, u64)>,
    sync_was: (bool, bool),
}

impl<'d> Whole<'d> {
    /// The console with its ROM inside, holding `rom`.
    fn boot(design: &'d Design, dir: &Path, rom: &Rom) -> Whole<'d> {
        let cart = CartPins::default();
        Whole::boot_as(
            design,
            dir,
            rom,
            "snes_console",
            "snes_console",
            None,
            &cart,
        )
    }

    /// `top` in the simulator, with the console at `inner`. With `ext`
    /// the ROM is outside and this plays it: `rom_ready` rises that many
    /// clocks after the clock of `rom_rd`.
    fn boot_as(
        design: &'d Design,
        dir: &Path,
        rom: &Rom,
        top: &str,
        inner: &str,
        ext: Option<u64>,
        pins: &CartPins,
    ) -> Whole<'d> {
        let options = CompileOptions {
            top: Some(top.to_owned()),
            zero_init: true,
            files: Some(Box::new(example_files(dir))),
            ..CompileOptions::default()
        };
        let mut sim = CompiledSim::new(design, options).unwrap_or_else(|problems| {
            let why: Vec<String> = problems
                .iter()
                .map(|i| format!("{}: {}", i.object, i.reason))
                .collect();
            panic!(
                "the console is not eligible for the compiled simulator:\n  {}",
                why.join("\n  ")
            )
        });
        let net = |sim: &CompiledSim<'_>, name: &str| {
            sim.net(&format!("{top}.{name}"))
                .unwrap_or_else(|| panic!("no net `{name}`"))
        };
        let within = |sim: &CompiledSim<'_>, name: &str| {
            sim.net(&format!("{inner}.{name}"))
                .unwrap_or_else(|| panic!("no net `{name}` in the console"))
        };
        let mem = |sim: &CompiledSim<'_>, name: &str| {
            sim.memory(&format!("{inner}.{name}"))
                .unwrap_or_else(|| panic!("no memory `{name}`"))
        };
        if ext.is_none() {
            let rom_mem = mem(&sim, "u_main.rom");
            for offset in 0..ROM_BYTES {
                let byte = rom.get(&offset).copied().unwrap_or(0);
                assert!(sim.set_mem(
                    rom_mem,
                    u64::from(offset),
                    Logic::from_u64(u64::from(byte), 8)
                ));
            }
        }
        let (rst_n, hold) = (net(&sim, "rst_n"), net(&sim, "hold"));
        for (name, value, width) in [
            ("joy1", 0, 12),
            ("joy2", 0, 12),
            ("cart_hirom", u64::from(pins.hirom), 1),
            ("cart_rom_mask", u64::from(pins.rom_mask), 22),
            ("cart_ram_en", u64::from(pins.ram), 1),
            ("cart_ram_mask", 0x7FFF, 15),
            ("rom_data", 0, 8),
            ("rom_ready", 0, 1),
        ] {
            sim.set(net(&sim, name), Logic::from_u64(value, width));
        }
        // The battery RAM's side port, where the top has one.
        for (name, width) in [("save_addr", 15), ("save_we", 1), ("save_din", 8)] {
            if let Some(handle) = sim.net(&format!("{top}.{name}")) {
                sim.set(handle, Logic::from_u64(0, width));
            }
        }
        sim.set(hold, Logic::from_bool(false));
        sim.set(rst_n, Logic::from_bool(false));
        sim.step();
        sim.step();
        sim.set(rst_n, Logic::from_bool(true));
        // `hold` is taken on a clock; one more and the console runs.
        sim.step();
        Whole {
            stopped: net(&sim, "dbg_stopped"),
            vid_valid: net(&sim, "vid_valid"),
            vid_x: net(&sim, "vid_x"),
            vid_y: net(&sim, "vid_y"),
            vid_rgb: net(&sim, "vid_rgb"),
            vid_frame: net(&sim, "vid_frame"),
            vid_hsync: net(&sim, "vid_hsync"),
            vid_vsync: net(&sim, "vid_vsync"),
            audio_valid: net(&sim, "audio_valid"),
            ppu_h: within(&sim, "ppu_h"),
            ppu_v: within(&sim, "ppu_v"),
            wram: mem(&sim, "u_main.wram"),
            aram: mem(&sim, "u_apu.ram"),
            hold,
            uart_tx: net(&sim, "uart_tx"),
            tx: Waveform::new(),
            cart: ext.map(|delay| Cart {
                image: rom.clone(),
                delay,
                rom_addr: net(&sim, "rom_addr"),
                rom_rd: net(&sim, "rom_rd"),
                rom_data: net(&sim, "rom_data"),
                rom_ready: net(&sim, "rom_ready"),
                rom_late: net(&sim, "rom_late"),
                rom_quiet: net(&sim, "rom_quiet"),
                due: None,
                reads: 0,
                last_quiet: None,
                quiets: 0,
                least_after_quiet: u64::MAX,
            }),
            sim,
            clocks: 0,
            lines: BTreeMap::new(),
            frames: Vec::new(),
            samples: 0,
            hsyncs: Vec::new(),
            vsyncs: Vec::new(),
            sync_was: (false, false),
        }
    }

    fn get(&mut self, net: NetHandle) -> u64 {
        self.sim.get(net).to_u64().expect("two-state")
    }

    /// One system clock.
    fn step(&mut self) {
        let level = self.get(self.uart_tx) != 0;
        if self.tx.last().is_none_or(|(_, was)| *was != Some(level)) {
            self.tx.push((self.clocks, Some(level)));
        }
        if let Some(mut cart) = self.cart.take() {
            if self.get(cart.rom_quiet) != 0 {
                cart.last_quiet = Some(self.clocks);
                cart.quiets += 1;
            }
            if self.get(cart.rom_rd) != 0 {
                if let Some(at) = cart.last_quiet {
                    cart.least_after_quiet = cart.least_after_quiet.min(self.clocks - at);
                }
                // Asked in this clock: not ready, and the byte in `delay`.
                let offset = u32::try_from(self.get(cart.rom_addr)).expect("22 bits");
                let byte = cart.image.get(&offset).copied().unwrap_or(0);
                cart.due = Some((self.clocks + cart.delay, byte));
                cart.reads += 1;
                self.sim.set(cart.rom_ready, Logic::from_bool(false));
            } else if let Some((at, byte)) = cart.due
                && self.clocks >= at
            {
                self.sim
                    .set(cart.rom_data, Logic::from_u64(u64::from(byte), 8));
                self.sim.set(cart.rom_ready, Logic::from_bool(true));
                cart.due = None;
            }
            self.cart = Some(cart);
        }
        if self.get(self.vid_valid) != 0 {
            let (x, y) = (self.get(self.vid_x), self.get(self.vid_y));
            let rgb = u16::try_from(self.get(self.vid_rgb)).expect("fifteen bits");
            self.lines.entry(y).or_default().push((x, rgb));
        }
        if self.get(self.vid_frame) != 0 {
            self.frames.push(self.clocks);
        }
        if self.get(self.audio_valid) != 0 {
            self.samples += 1;
        }
        let sync = (self.get(self.vid_hsync) != 0, self.get(self.vid_vsync) != 0);
        if sync.0 && !self.sync_was.0 {
            let at = (self.clocks, self.get(self.ppu_h), self.get(self.ppu_v));
            self.hsyncs.push(at);
        }
        if sync.1 && !self.sync_was.1 {
            let at = (self.clocks, self.get(self.ppu_h), self.get(self.ppu_v));
            self.vsyncs.push(at);
        }
        self.sync_was = sync;
        self.sim.step();
        self.clocks += 1;
    }

    /// Runs until the main processor's `STP`.
    fn run_to_stp(&mut self, limit: u64) -> Result<(), String> {
        while self.get(self.stopped) == 0 {
            check!(
                self.clocks < limit,
                "the program did not reach its STP in {limit} clocks"
            );
            self.step();
        }
        Ok(())
    }

    /// Runs until every pixel of line `y` has come out.
    fn run_to_line(&mut self, y: u64, limit: u64) -> Result<(), String> {
        while self.lines.get(&y).is_none_or(|l| l.len() < 256) {
            check!(
                self.clocks < limit,
                "line {y} did not come out in {limit} clocks"
            );
            self.step();
        }
        Ok(())
    }

    fn ram(&self, address: u32) -> u8 {
        let value = self
            .sim
            .get_mem(self.wram, u64::from(address))
            .and_then(|v| v.to_u64())
            .expect("work RAM is two-state");
        u8::try_from(value).expect("a byte")
    }

    /// A byte of the sound module's RAM.
    fn sound_ram(&self, address: u16) -> u8 {
        let value = self
            .sim
            .get_mem(self.aram, u64::from(address))
            .and_then(|v| v.to_u64())
            .expect("sound RAM is two-state");
        u8::try_from(value).expect("a byte")
    }

    /// A line's hash as `tools/ppu5c77_model.py` writes it: FNV-1a 64 of
    /// its colours, two bytes each, low first. The pixels must be 256
    /// and in order.
    fn line_hash(&self, y: u64) -> Result<String, String> {
        let Some(line) = self.lines.get(&y) else {
            return Err(format!("no pixel of line {y} came out"));
        };
        let mut hash: u64 = 0xCBF2_9CE4_8422_2325;
        for (want_x, (x, colour)) in (0u64..).zip(line) {
            check_eq!(*x, want_x, "line {y}: the pixels' own x");
            for byte in colour.to_le_bytes() {
                hash = (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01B3);
            }
        }
        Ok(format!("l {y} {} {hash:016x}", line.len()))
    }
}

// ---------------------------------------------------------------------------
// The upload handshake: cpu5a22 against snes_apu's loader
// ---------------------------------------------------------------------------

/// The SPC700 assembler, built on the documented opcode matrix.
#[path = "spc700_asm/mod.rs"]
mod spc_asm;

/// The sound program the main processor uploads. It says where the
/// loader left the stack, shows a byte of its own image back, signs, and
/// then answers for ever: whatever is in port 1, plus one.
const SOUND: &str = "
        .org $0200
main:   mov  x, sp
        mov  $F6, x             ; the stack pointer the loader left
        mov  a, !mark
        mov  $F7, a             ; a byte of this program, read from RAM
        mov  $F4, #$5A          ; running
live:   mov  a, $F5
        inc  a
        mov  $F5, a
        bra  live
mark:   .byte $C3
";

/// The main processor's side of the handshake, as `docs/snes.md` 3.7 has
/// it, uploading `image` to `base` and starting it there.
fn uploader(image: &[u8], base: u16) -> Rom {
    let [base_lo, base_hi] = base.to_le_bytes();
    let len = u8::try_from(image.len()).expect("one short block");
    let mut rom = Rom::new();
    let mut a = Asm::at(0x8000);
    a.prologue();
    a.label("ready0");
    a.op(&[0xAD, 0x40, 0x21]); //       lda $2140
    a.op(&[0xC9, 0xAA]); //             cmp #$AA
    a.branch(0xD0, "ready0"); //        bne ready0
    a.label("ready1");
    a.op(&[0xAD, 0x41, 0x21]); //       lda $2141
    a.op(&[0xC9, 0xBB]); //             cmp #$BB
    a.branch(0xD0, "ready1"); //        bne ready1
    // A block at `base`.
    a.poke(0x2142, base_lo);
    a.poke(0x2143, base_hi);
    a.poke(0x2141, 0x01);
    a.poke(0x2140, 0xCC);
    a.label("kicked");
    a.op(&[0xCD, 0x40, 0x21]); //       cmp $2140
    a.branch(0xD0, "kicked"); //        bne kicked
    a.op(&[0xA2, 0x00, 0x00]); //       ldx #0
    a.label("byte");
    a.abs(0xBD, "image"); //            lda image,x
    a.op(&[0x8D, 0x41, 0x21]); //       sta $2141      ; the byte
    a.op(&[0x8A]); //                   txa
    a.op(&[0x8D, 0x40, 0x21]); //       sta $2140      ; its index
    a.label("echo");
    a.op(&[0xCD, 0x40, 0x21]); //       cmp $2140
    a.branch(0xD0, "echo"); //          bne echo
    a.op(&[0xE8]); //                   inx
    a.op(&[0xE0, len, 0x00]); //        cpx #len
    a.branch(0xD0, "byte"); //          bne byte
    // Start it: the address, zero in port 1, and two past the last index.
    a.poke(0x2142, base_lo);
    a.poke(0x2143, base_hi);
    a.op(&[0x9C, 0x41, 0x21]); //       stz $2141
    a.op(&[0x8A]); //                   txa
    a.op(&[0x1A]); //                   inc a
    a.op(&[0x8D, 0x40, 0x21]); //       sta $2140
    a.label("started");
    a.op(&[0xCD, 0x40, 0x21]); //       cmp $2140
    a.branch(0xD0, "started"); //       bne started
    a.op(&[0x8D, 0x00, 0x02]); //       sta $0200      ; the jump's echo
    // The sound program's own word.
    a.label("signed");
    a.op(&[0xAD, 0x40, 0x21]); //       lda $2140
    a.op(&[0xC9, 0x5A]); //             cmp #$5A
    a.branch(0xD0, "signed"); //        bne signed
    a.copy(0x2142, 0x0201);
    a.copy(0x2143, 0x0202);
    // And a conversation with it.
    a.poke(0x2141, 0x77);
    a.label("answer");
    a.op(&[0xAD, 0x41, 0x21]); //       lda $2141
    a.op(&[0xC9, 0x78]); //             cmp #$78
    a.branch(0xD0, "answer"); //        bne answer
    a.op(&[0x8D, 0x03, 0x02]); //       sta $0203
    a.op(&[0xDB]); //                   stp
    a.label("image");
    a.op(image);
    a.finish(&mut rom);
    vector(&mut rom, VEC_RESET, 0x8000);
    rom
}

fn upload_body(design: &Design, dir: &Path) -> Result<(), String> {
    let image = spc_asm::assemble(SOUND).unwrap_or_else(|e| panic!("the sound program: {e}"));
    let base = *image.bytes.keys().next().expect("a program");
    let bytes: Vec<u8> = image.bytes.values().copied().collect();
    assert_eq!(base, 0x0200);

    let mut console = Whole::boot(design, dir, &uploader(&bytes, base));
    console.run_to_stp(500_000)?;

    // The program is in the sound module's RAM, byte for byte.
    let got: Vec<u8> = (0u16..)
        .zip(&bytes)
        .map(|(i, _)| console.sound_ram(base + i))
        .collect();
    check_eq!(got, bytes, "the sound RAM at ${base:04x}");
    // The jump's echo was two past the last index.
    let kick = u8::try_from(bytes.len()).expect("short") + 1;
    check_eq!(console.ram(0x200), kick, "the jump's echo");
    // It ran: the stack pointer the loader leaves, and its own byte.
    check_eq!(
        console.ram(0x201),
        0xEF,
        "the stack pointer, through port 2"
    );
    check_eq!(
        console.ram(0x202),
        0xC3,
        "the program's own byte, through port 3"
    );
    // And it answers.
    check_eq!(console.ram(0x203), 0x78, "the answer to $77");
    println!(
        "{} bytes uploaded and started in {} clocks ({} master clocks); {} sample strobes",
        bytes.len(),
        console.clocks,
        console.clocks / MCLK_DIV,
        console.samples
    );
    // 32 kHz from 85.909 MHz is a strobe every 2684.66 clocks.
    let want = console.clocks * 32_000 / 85_909_091;
    check!(
        console.samples.abs_diff(want) <= 1,
        "{} sample strobes in {} clocks, not {want}",
        console.samples,
        console.clocks
    );
    Ok(())
}

#[test]
fn the_main_processor_uploads_a_sound_program_and_talks_to_it() {
    let Some(dir) = example() else { return };
    let design = console_design(&dir, None);
    upload_body(&design, &dir).unwrap_or_else(|e| panic!("{e}"));
}

// ---------------------------------------------------------------------------
// A picture: mode 1, a tile map and two sprites, by register writes and DMA
// ---------------------------------------------------------------------------

/// A small generator of numbers that are the same every run.
struct Dice(u64);

impl Dice {
    fn byte(&mut self) -> u8 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0.to_le_bytes()[3]
    }

    fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| self.byte()).collect()
    }
}

/// What the picture program loads, and where.
struct Scene {
    /// Four 4-bit tiles for BG1, at VRAM word $0000.
    bg_chars: Vec<u8>,
    /// The first four rows of BG1's 32 x 32 map, at VRAM word $0400.
    map: Vec<u8>,
    /// Eighteen 4-bit tiles for the sprites, at VRAM word $4000.
    obj_chars: Vec<u8>,
    /// All of CGRAM.
    palette: Vec<u8>,
    /// The first two sprites of OAM. The other 126 are left as reset
    /// leaves the memory — at 0, 0, where they are on the first eight
    /// lines and nowhere near the ones compared.
    oam: Vec<u8>,
}

/// The lines of the picture that are compared, as `pix_y`.
const PICTURE_LINES: std::ops::Range<u64> = 16..22;

fn scene() -> Scene {
    let mut dice = Dice(0x5A22_5C77_0000_0001);
    let bg_chars = dice.bytes(4 * 32);
    // Map entries: a tile of the four, any palette, either priority,
    // either flip.
    let mut map = Vec::new();
    for _ in 0..4 * 32 {
        map.push(dice.byte() & 0x03);
        map.push(dice.byte() & 0xFC);
    }
    let obj_chars = dice.bytes(18 * 32);
    let mut palette = Vec::new();
    for _ in 0..256 {
        palette.push(dice.byte());
        palette.push(dice.byte() & 0x7F);
    }
    // A 16 x 16 sprite across the compared lines, and an 8 x 8 one in
    // front of part of it.
    let oam = vec![
        100, 10, 0x00, 0x26, // palette 3, priority 2
        108, 15, 0x01, 0x7A, // palette 5, priority 3, flipped across
    ];
    Scene {
        bg_chars,
        map,
        obj_chars,
        palette,
        oam,
    }
}

/// The register writes of the picture, in order, as `(register, bytes)`:
/// the bytes go to the register in turn, or alternately to it and the
/// next one when `pair` is set — which is what a DMA to `$2118` does.
struct Write {
    reg: u8,
    pair: bool,
    bytes: Vec<u8>,
}

fn picture_writes(scene: &Scene) -> Vec<Write> {
    let one = |reg: u8, value: u8| Write {
        reg,
        pair: false,
        bytes: vec![value],
    };
    let vram = |words: u16, bytes: &[u8]| {
        let [lo, hi] = words.to_le_bytes();
        vec![
            one(0x16, lo),
            one(0x17, hi),
            Write {
                reg: 0x18,
                pair: true,
                bytes: bytes.to_vec(),
            },
        ]
    };
    let mut out = vec![
        one(0x00, 0x8F), // forced blank
        one(0x05, 0x01), // mode 1, 8 x 8 tiles
        one(0x07, 0x04), // BG1's map at word $0400, 32 x 32
        one(0x0B, 0x00), // BG1's tiles at word $0000
        one(0x01, 0x02), // sprites 8 x 8 and 16 x 16, tiles at word $4000
        one(0x2C, 0x11), // BG1 and sprites on the main screen
        one(0x15, 0x80), // VRAM steps after the high byte
    ];
    out.extend(vram(0x0000, &scene.bg_chars));
    out.extend(vram(0x0400, &scene.map));
    out.extend(vram(0x4000, &scene.obj_chars));
    out.push(one(0x21, 0x00));
    out.push(Write {
        reg: 0x22,
        pair: false,
        bytes: scene.palette.clone(),
    });
    out.push(one(0x02, 0x00));
    out.push(one(0x03, 0x00));
    out.push(Write {
        reg: 0x04,
        pair: false,
        bytes: scene.oam.clone(),
    });
    // The high table: sprite 0 is the large size.
    out.push(one(0x02, 0x00));
    out.push(one(0x03, 0x01));
    out.push(one(0x04, 0x02));
    // BG1 scrolled by 5 across and 3 down.
    out.push(Write {
        reg: 0x0D,
        pair: false,
        bytes: vec![0x05, 0x00],
    });
    out.push(Write {
        reg: 0x0E,
        pair: false,
        bytes: vec![0x03, 0x00],
    });
    out.push(one(0x00, 0x0F)); // the display on, full brightness
    out
}

/// The same writes as a script for `tools/ppu5c77_model.py`.
///
/// The model makes them all at once, on line 0, and the console takes a
/// dozen lines over them; both have the display forced blank until the
/// last one, and the lines compared are well after it in both.
fn picture_script(writes: &[Write]) -> String {
    let mut out = String::from(
        "# The register writes of the picture program in tests/snes.rs, for the\n\
         # model. Generated by that test; run it with UPDATE_EXPECT=1 to write\n\
         # this file and its trace again.\n",
    );
    for write in writes {
        if write.pair {
            out.push_str(&format!("wp {:02X}", write.reg));
            for word in write.bytes.chunks(2) {
                out.push_str(&format!(" {:02X}{:02X}", word[1], word[0]));
            }
        } else {
            out.push_str(&format!("wb {:02X}", write.reg));
            for byte in &write.bytes {
                out.push_str(&format!(" {byte:02X}"));
            }
        }
        out.push('\n');
    }
    out.push_str("to 230 0\n");
    out
}

/// The program: the same writes, single ones by `sta` and the long ones
/// by DMA from tables in the cartridge.
fn picture_program(writes: &[Write]) -> Rom {
    let mut rom = Rom::new();
    let mut a = Asm::at(0x8000);
    a.prologue();
    let mut table = 0x9000u16;
    for write in writes {
        let reg = 0x2100 + u16::from(write.reg);
        if write.bytes.len() <= 2 {
            for byte in &write.bytes {
                a.poke(reg, *byte);
            }
            continue;
        }
        for (i, byte) in write.bytes.iter().enumerate() {
            let at = u32::from(table) + u32::try_from(i).expect("small");
            rom.insert(at & 0x7FFF, *byte);
        }
        let [t_lo, t_hi] = table.to_le_bytes();
        let [n_lo, n_hi] = u16::try_from(write.bytes.len())
            .expect("a table fits a bank")
            .to_le_bytes();
        a.poke(0x4300, u8::from(write.pair)); // pattern 1 or pattern 0
        a.poke(0x4301, write.reg);
        a.op(&[0xA2, t_lo, t_hi]); //   ldx #table
        a.op(&[0x8E, 0x02, 0x43]); //   stx $4302
        a.op(&[0x9C, 0x04, 0x43]); //   stz $4304
        a.op(&[0xA2, n_lo, n_hi]); //   ldx #length
        a.op(&[0x8E, 0x05, 0x43]); //   stx $4305
        a.poke(0x420B, 0x01);
        table += u16::try_from(write.bytes.len()).expect("small");
    }
    a.op(&[0xDB]); // stp
    a.finish(&mut rom);
    vector(&mut rom, VEC_RESET, 0x8000);
    rom
}

/// Where the script and the model's trace of it are committed.
const PICTURE_SCRIPT: &str = "testdata/snes/picture.script";
const PICTURE_TRACE: &str = "testdata/snes/picture.trace";
const PPU_MODEL: &str = "tools/ppu5c77_model.py";

/// The model's trace of a script file, when Python is here to run it.
fn model_trace(script: &Path) -> Option<String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("python3")
        .arg("-I")
        .arg(root.join(PPU_MODEL))
        .arg("run")
        .arg(script)
        .output();
    match out {
        Ok(out) if out.status.success() => {
            // Python's text mode writes each line's end as the platform's,
            // so on Windows the model's lines end in CR LF. The trace is
            // compared with a file kept in LF.
            Some(
                String::from_utf8(out.stdout)
                    .expect("the model writes text")
                    .replace("\r\n", "\n"),
            )
        }
        Ok(out) => panic!(
            "{PPU_MODEL} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        ),
        Err(_) => {
            println!("skipping the model's run: python3 is not installed");
            None
        }
    }
}

#[test]
fn the_picture_script_and_trace_are_what_the_model_says() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    if !root.join(PPU_MODEL).is_file() {
        println!("skipping: {PPU_MODEL} is not in this copy of the crate");
        return;
    }
    let script = picture_script(&picture_writes(&scene()));
    let (script_path, trace_path) = (root.join(PICTURE_SCRIPT), root.join(PICTURE_TRACE));
    let update = std::env::var_os("UPDATE_EXPECT").is_some();
    if update {
        fs::write(&script_path, &script).expect("write the script");
    }
    let found = fs::read_to_string(&script_path)
        .unwrap_or_else(|e| panic!("{PICTURE_SCRIPT}: {e}"))
        .replace("\r\n", "\n");
    assert_eq!(
        found, script,
        "{PICTURE_SCRIPT} is not the picture program's writes; run with UPDATE_EXPECT=1"
    );
    let Some(trace) = model_trace(&script_path) else {
        return;
    };
    if update {
        fs::write(&trace_path, &trace).expect("write the trace");
    }
    let found = fs::read_to_string(&trace_path)
        .unwrap_or_else(|e| panic!("{PICTURE_TRACE}: {e}"))
        .replace("\r\n", "\n");
    assert_eq!(
        found, trace,
        "{PICTURE_TRACE} is not what {PPU_MODEL} writes for the script; run with UPDATE_EXPECT=1"
    );
}

fn picture_body(design: &Design, dir: &Path) -> Result<(), String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let trace = fs::read_to_string(root.join(PICTURE_TRACE))
        .map_err(|e| format!("{PICTURE_TRACE}: {e}"))?;
    let writes = picture_writes(&scene());
    let mut console = Whole::boot(design, dir, &picture_program(&writes));
    console.run_to_stp(300_000)?;
    let set_up_by = console.get(console.ppu_v);
    check!(
        set_up_by + 2 < PICTURE_LINES.start,
        "the program was still writing on line {set_up_by}"
    );
    console.run_to_line(PICTURE_LINES.end - 1, 300_000)?;

    let mut distinct = std::collections::BTreeSet::new();
    for y in PICTURE_LINES {
        let got = console.line_hash(y)?;
        let prefix = format!("l {y} ");
        let Some(want) = trace.lines().find(|l| l.starts_with(&prefix)) else {
            return Err(format!("the model's trace has no line {y}"));
        };
        check_eq!(got, want, "line {y} of the picture");
        distinct.insert(got.rsplit(' ').next().map(str::to_owned));
    }
    // A picture that was all one colour would hash the same on every
    // line, and so would a model and a console that both drew nothing.
    check_eq!(distinct.len(), 6, "the six lines are not all different");
    let colours: std::collections::BTreeSet<u16> = console.lines[&PICTURE_LINES.start]
        .iter()
        .map(|(_, c)| *c)
        .collect();
    check!(
        colours.len() > 16,
        "only {} colours on a line",
        colours.len()
    );
    println!(
        "set up by line {set_up_by}; lines {PICTURE_LINES:?} agree with the model; {} clocks",
        console.clocks
    );

    // The sync outputs, which are this console's own: once a line, on
    // dot 290, and nothing of the vertical one this early in the frame.
    check!(console.hsyncs.len() > 12, "hsyncs");
    for (_, h, _) in &console.hsyncs {
        check_eq!(*h, 290, "where hsync rose");
    }
    for pair in console.hsyncs.windows(2) {
        check_eq!(
            pair[1].0 - pair[0].0,
            LINE * MCLK_DIV,
            "clocks from one hsync to the next"
        );
    }
    check!(console.vsyncs.is_empty(), "vsync on a drawn line");
    check!(
        console.frames.is_empty(),
        "the frame pulse is for the start of a frame, and reset is not one"
    );
    Ok(())
}

#[test]
fn a_mode_1_picture_set_up_by_a_program_hashes_as_the_model_says() {
    let Some(dir) = example() else { return };
    let design = console_design(&dir, None);
    picture_body(&design, &dir).unwrap_or_else(|e| panic!("{e}"));
}

/// Faults in how the console is put together, and in what the picture
/// leans on, each against the whole-console test that should notice.
const WHOLE_FAULTS: &[(Fault, Body)] = &[
    (
        Fault {
            what: "every sound port is port 0",
            from: ".port_addr   (apu_port_addr),",
            to: ".port_addr   (2'd0),",
        },
        upload_body,
    ),
    (
        Fault {
            what: "the sound module's ports are not written",
            from: "assign apu_port_wr   = b_wr & b_apu;",
            to: "assign apu_port_wr   = 1'b0;",
        },
        upload_body,
    ),
    (
        Fault {
            what: "a long dot is as short as the others",
            from: "(ppu_dot_long ? 3'd5 : 3'd3)",
            to: "(3'd3)",
        },
        picture_body,
    ),
    (
        Fault {
            what: "pattern 1 writes one address",
            from: "3'd1:       b_off = {1'b0, bstep[0]};",
            to: "3'd1:       b_off = 2'd0;",
        },
        picture_body,
    ),
    (
        Fault {
            what: "a transfer's last byte is not written",
            from: ": dma_run ? (d_dst & ~d_to_a) : (c_wr & c_b_sel);",
            to: ": dma_run ? (d_dst & ~d_to_a & ~d_last) : (c_wr & c_b_sel);",
        },
        picture_body,
    ),
];

#[test]
#[ignore = "five builds of the whole console, a quarter of a minute of simulation each"]
fn the_whole_console_tests_catch_each_deliberate_fault() {
    let Some(dir) = example() else { return };
    for (fault, body) in WHOLE_FAULTS {
        let design = console_design(&dir, Some(fault));
        match body(&design, &dir) {
            Err(why) => println!(
                "{}: caught — {}",
                fault.what,
                why.lines().next().unwrap_or_default()
            ),
            Ok(()) => panic!("the fault `{}` was not caught", fault.what),
        }
    }
}

// ---------------------------------------------------------------------------
// The cartridge outside: the ROM port, the two maps, battery RAM
// ---------------------------------------------------------------------------

/// The console with its ROM outside (`tb/snes_ext_rom.v`), as `top`.
fn ext_rom_design(dir: &Path, top: &str) -> Design {
    const BENCH: &str = "tb/snes_ext_rom.v";
    build(dir, None, |project| {
        assert!(
            project.testbenches.iter().any(|t| t == BENCH),
            "reticle.proj does not list {BENCH}"
        );
        project.sources.push(SourceEntry {
            path: BENCH.to_owned(),
            language: None,
            encrypted: false,
            span: project.span,
        });
        project.top = Some(top.to_owned());
    })
    .design
    .expect("the testbench elaborates")
}

/// What the console allows a ROM, in clocks from the clock of `rom_rd`
/// to the last clock `rom_ready` may first be high in: on a bus cycle of
/// six master clocks and of eight (`rtl/snes_main.v`). The same two
/// numbers are in `tests/ip_sdram_burst.rs`, which measures what an
/// SDRAM takes against them.
const ROM_DEADLINE_FAST: u64 = 18;
const ROM_DEADLINE_SLOW: u64 = 26;

/// What `tests/ip_sdram_burst.rs` measures an SDRAM to take for a byte
/// in the row it has open.
const ROM_HIT: u64 = 8;

/// What `rom_quiet` promises: the clocks from one to the soonest
/// `rom_rd` that may follow — twelve clear clocks between them.
const ROM_QUIET_PROMISE: u64 = 13;

/// What a run of `sw/hello.hex`'s program on an outside ROM came to.
struct ExtRun {
    line: String,
    late: bool,
    stopped: bool,
    clocks: u64,
    reads: u64,
    quiets: u64,
    least_after_quiet: u64,
}

/// Runs the program of `hello()` with the ROM answering in `delay`
/// clocks, until its `STP`, or until `rom_late` rises.
fn hello_outside(design: &Design, dir: &Path, top: &str, inner: &str, delay: u64) -> ExtRun {
    let cart = CartPins::default();
    let mut console = Whole::boot_as(design, dir, &hello(), top, inner, Some(delay), &cart);
    let late_net = console.cart.as_ref().expect("a cartridge").rom_late;
    let mut late = false;
    let mut stopped = false;
    while console.clocks < 400_000 {
        console.step();
        late = console.get(late_net) != 0;
        stopped = console.get(console.stopped) != 0;
        if late || stopped {
            break;
        }
    }
    let bytes = decode_uart(&console.tx, CLK_DIV).unwrap_or_default();
    ExtRun {
        line: String::from_utf8_lossy(&bytes).into_owned(),
        late,
        stopped,
        clocks: console.clocks,
        reads: console.cart.as_ref().expect("a cartridge").reads,
        quiets: console.cart.as_ref().expect("a cartridge").quiets,
        least_after_quiet: console
            .cart
            .as_ref()
            .expect("a cartridge")
            .least_after_quiet,
    }
}

#[test]
fn a_rom_outside_is_in_time_at_the_deadline_and_late_a_clock_past_it() {
    let Some(dir) = example() else { return };
    let (top, inner) = ("snes_ext_rom", "snes_ext_rom.u_console");
    let design = ext_rom_design(&dir, top);

    // A memory that answers at once, and one that answers in the last
    // clock allowed: the same program, the same line, **the same number
    // of clocks** — the processor does not wait for the memory.
    let quick = hello_outside(&design, &dir, top, inner, 4);
    let slow = hello_outside(&design, &dir, top, inner, ROM_DEADLINE_FAST);
    for run in [&quick, &slow] {
        assert!(
            run.stopped && !run.late,
            "stopped {} late {}",
            run.stopped,
            run.late
        );
        assert_eq!(run.line, HELLO);
    }
    assert_eq!(quick.clocks, slow.clocks, "clocks from reset to STP");
    // Every byte was asked for once: far fewer reads than bus cycles,
    // because the polling loop's fetches are not all new addresses.
    println!(
        "{} clocks to STP with the ROM outside, {} ROM reads",
        slow.clocks, slow.reads
    );

    // `rom_quiet`: the console's promise that no read is coming, which
    // is where a memory's refresh goes. It is made often — here, at
    // least four times as often as an SDRAM needs, which is once in 651
    // of these clocks — and kept: no `rom_rd` within the twelve clocks after one, whether
    // the memory is quick or as slow as it may be.
    for run in [&quick, &slow] {
        assert!(
            run.quiets * 651 > 4 * run.clocks,
            "{} rom_quiet clocks in {}",
            run.quiets,
            run.clocks
        );
        assert!(
            run.least_after_quiet >= ROM_QUIET_PROMISE,
            "a rom_rd came {} clocks after a rom_quiet",
            run.least_after_quiet
        );
    }
    println!(
        "rom_quiet {} and {} times; the soonest rom_rd after one, {} and {} clocks",
        quick.quiets, slow.quiets, quick.least_after_quiet, slow.least_after_quiet
    );

    // One clock later the program's fast section — after it sets $420D —
    // takes a byte that has not come, and the console says so.
    let late = hello_outside(&design, &dir, top, inner, ROM_DEADLINE_FAST + 1);
    assert!(late.late, "rom_late did not rise with the ROM a clock late");
    // It had printed its line by then: that part runs in slow cycles.
    assert_eq!(late.line, HELLO);

    // With FASTROM = 0 the console ignores $420D, and a memory that
    // needs the whole of a slow cycle is in time throughout.
    let (top, inner) = ("snes_ext_rom_slow", "snes_ext_rom_slow.u_ext.u_console");
    let design = ext_rom_design(&dir, top);
    let run = hello_outside(&design, &dir, top, inner, ROM_DEADLINE_SLOW);
    assert!(
        run.stopped && !run.late,
        "FASTROM = 0, at the slow deadline"
    );
    assert_eq!(run.line, HELLO);
    let run = hello_outside(&design, &dir, top, inner, ROM_DEADLINE_SLOW + 1);
    assert!(run.late, "FASTROM = 0, a clock past the slow deadline");
}

/// `lda long : sta $02xx`, with an eight-bit accumulator.
fn fetch_long(a: &mut Asm, from: u32, to: u8) {
    let [lo, hi, bank, _] = from.to_le_bytes();
    a.op(&[0xAF, lo, hi, bank]);
    a.op(&[0x8D, to, 0x02]);
}

/// `lda #value : sta long`.
fn store_long(a: &mut Asm, value: u8, to: u32) {
    let [lo, hi, bank, _] = to.to_le_bytes();
    a.op(&[0xA9, value]);
    a.op(&[0x8F, lo, hi, bank]);
}

#[test]
fn both_cartridge_maps_and_the_battery_ram_are_where_the_documents_put_them() {
    let Some(dir) = example() else { return };
    let (top, inner) = ("snes_ext_rom", "snes_ext_rom.u_console");
    let design = ext_rom_design(&dir, top);

    // HiROM: 64 KiB to a bank, and the reset vector at offset $FFFC.
    let mut code = Rom::new();
    let mut a = Asm::at(0x8000);
    a.prologue();
    fetch_long(&mut a, 0xC0_1234, 0x00); //   offset $001234
    fetch_long(&mut a, 0x40_FFFF, 0x01); //   offset $00FFFF
    fetch_long(&mut a, 0x3F_8005, 0x02); //   offset $3F8005
    fetch_long(&mut a, 0xFF_0005, 0x03); //   offset $3F0005
    store_long(&mut a, 0x5A, 0x30_6000); //   battery RAM, byte 0
    store_long(&mut a, 0xA5, 0x31_6001); //   battery RAM, byte $2001
    fetch_long(&mut a, 0xA0_6000, 0x04); //   the same byte 0, from $A0
    fetch_long(&mut a, 0xB1_6001, 0x05); //   the same byte $2001, from $B1
    fetch_long(&mut a, 0x20_6000, 0x06); //   and byte 0 again, from $20
    a.op(&[0xDB]); // stp
    a.finish(&mut code);
    // `Asm` files code where a LoROM cartridge has it. Here the offset
    // of $00:8000 is $8000.
    let mut rom: Rom = code.iter().map(|(at, b)| (at | 0x8000, *b)).collect();
    rom.insert(0x00_FFFC, 0x00);
    rom.insert(0x00_FFFD, 0x80);
    rom.insert(0x00_1234, 0x11);
    rom.insert(0x00_FFFF, 0x22);
    rom.insert(0x3F_8005, 0x33);
    rom.insert(0x3F_0005, 0x44);
    let cart = CartPins {
        hirom: true,
        ram: true,
        ..CartPins::default()
    };
    let mut console = Whole::boot_as(&design, &dir, &rom, top, inner, Some(4), &cart);
    console
        .run_to_stp(200_000)
        .unwrap_or_else(|e| panic!("{e}"));
    let got: Vec<u8> = (0x200..0x207).map(|a| console.ram(a)).collect();
    assert_eq!(
        got,
        [0x11, 0x22, 0x33, 0x44, 0x5A, 0xA5, 0x5A],
        "HiROM: four bytes of ROM and three of battery RAM"
    );

    // LoROM: 32 KiB to a bank, battery RAM in the lower half of $70, and
    // an image of 32 KiB repeating through the space.
    let mut rom = Rom::new();
    let mut a = Asm::at(0x8000);
    a.prologue();
    fetch_long(&mut a, 0x81_8000, 0x00); //   offset $008000, masked to 0
    fetch_long(&mut a, 0x40_0001, 0x01); //   the lower half is the upper: 1
    store_long(&mut a, 0x77, 0x70_0010); //   battery RAM
    fetch_long(&mut a, 0xF0_0010, 0x02); //   the same byte, from $F0
    fetch_long(&mut a, 0x7D_0010, 0x03); //   and from $7D
    fetch_long(&mut a, 0x70_8000, 0x04); //   the upper half of $70 is ROM
    a.op(&[0xDB]); // stp
    a.finish(&mut rom);
    vector(&mut rom, VEC_RESET, 0x8000);
    let cart = CartPins {
        rom_mask: 0x7FFF,
        ram: true,
        ..CartPins::default()
    };
    let (first, second) = (rom[&0], rom[&1]);
    let mut console = Whole::boot_as(&design, &dir, &rom, top, inner, Some(4), &cart);
    console
        .run_to_stp(200_000)
        .unwrap_or_else(|e| panic!("{e}"));
    let got: Vec<u8> = (0x200..0x205).map(|a| console.ram(a)).collect();
    assert_eq!(
        got,
        [first, second, 0x77, 0x77, first],
        "LoROM: ROM through its mask, and battery RAM"
    );
    let late = console.cart.as_ref().expect("a cartridge").rom_late;
    assert_eq!(console.get(late), 0, "rom_late");
}

#[test]
fn the_console_keeps_its_promise_of_quiet_through_a_dma_from_rom() {
    let Some(dir) = example() else { return };
    let (top, inner) = ("snes_ext_rom", "snes_ext_rom.u_console");
    let design = ext_rom_design(&dir, top);
    // The picture program: nine transfers out of the ROM, the processor
    // stopped and started round each, 1500 bytes in all.
    let writes = picture_writes(&scene());
    let cart = CartPins::default();
    let mut console = Whole::boot_as(
        &design,
        &dir,
        &picture_program(&writes),
        top,
        inner,
        Some(ROM_HIT),
        &cart,
    );
    console
        .run_to_stp(300_000)
        .unwrap_or_else(|e| panic!("{e}"));
    let cart = console.cart.as_ref().expect("a cartridge");
    let (late, quiets, least, reads) = (
        cart.rom_late,
        cart.quiets,
        cart.least_after_quiet,
        cart.reads,
    );
    assert_eq!(console.get(late), 0, "rom_late");
    assert!(reads > 1500, "{reads} ROM reads");
    assert!(
        least >= ROM_QUIET_PROMISE,
        "a rom_rd came {least} clocks after a rom_quiet"
    );
    // Often enough for a refresh every 651 clocks, four times over. (A
    // memory that took all twenty clocks would be told far less often:
    // a byte that arrives late in its cycle is followed by no promise.)
    assert!(
        quiets * 651 > 4 * console.clocks,
        "{quiets} rom_quiet clocks in {}",
        console.clocks
    );
    println!(
        "{reads} ROM reads in {} clocks; rom_quiet {quiets} times; the soonest rom_rd after \
         one, {least} clocks",
        console.clocks
    );
}

// ---------------------------------------------------------------------------
// `hold`, and a whole frame
// ---------------------------------------------------------------------------

#[test]
fn hold_keeps_the_console_in_reset_and_lets_it_start_again() {
    let Some(dir) = example() else { return };
    let design = console_design(&dir, None);
    // A program that counts for ever.
    let mut rom = Rom::new();
    let mut a = Asm::at(0x8000);
    a.prologue();
    a.label("count");
    a.op(&[0xE6, 0x10]); //             inc $10
    a.branch(0x80, "count"); //         bra count
    a.finish(&mut rom);
    vector(&mut rom, VEC_RESET, 0x8000);
    let mut console = Whole::boot(&design, &dir, &rom);
    let cycle = console
        .sim
        .net("snes_console.dbg_cycle")
        .expect("dbg_cycle");
    let count = |console: &mut Whole<'_>, clocks: u64| {
        let mut cycles = 0u64;
        for _ in 0..clocks {
            cycles += console.get(cycle);
            console.step();
        }
        cycles
    };
    // Running: a bus cycle every six to twelve master clocks.
    let running = count(&mut console, 4_000);
    assert!(running > 80, "{running} bus cycles in 4000 clocks");
    let reached = console.get(console.ppu_h) + console.get(console.ppu_v);
    assert!(reached > 0, "the raster has not moved");

    // Held: nothing. No bus cycle, no pixel, no sample, and the raster
    // back where reset puts it.
    console.sim.set(console.hold, Logic::from_bool(true));
    console.step();
    console.step();
    let (pixels, samples) = (
        console.lines.values().map(Vec::len).sum::<usize>(),
        console.samples,
    );
    let held = count(&mut console, 4_000);
    assert_eq!(held, 0, "bus cycles while held");
    assert_eq!(
        (console.get(console.ppu_h), console.get(console.ppu_v)),
        (0, 0),
        "the raster while held"
    );
    assert_eq!(
        console.lines.values().map(Vec::len).sum::<usize>(),
        pixels,
        "pixels while held"
    );
    assert_eq!(console.samples, samples, "sample strobes while held");

    // Released: it runs again, from reset.
    console.sim.set(console.hold, Logic::from_bool(false));
    let again = count(&mut console, 4_000);
    assert!(
        again.abs_diff(running) <= 2,
        "{again} bus cycles in the 4000 clocks after hold fell; {running} after reset"
    );
}

#[test]
#[ignore = "a whole frame of the whole console: 1.4 million clocks, six minutes"]
fn a_whole_frame_comes_out_with_its_sync_and_its_frame_pulse() {
    let Some(dir) = example() else { return };
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let trace = fs::read_to_string(root.join(PICTURE_TRACE)).expect("the picture's trace");
    let design = console_design(&dir, None);
    let writes = picture_writes(&scene());
    let mut console = Whole::boot(&design, &dir, &picture_program(&writes));
    // To the second frame's first clocks.
    let frame = (262 * LINE - 4) * MCLK_DIV;
    while console.frames.is_empty() {
        assert!(console.clocks < frame + 100_000, "no frame pulse");
        console.step();
    }

    // The frame pulse: once, a frame after reset. The first frame after
    // reset is the one whose field flag reads 1, so it is the one with
    // the short line: four master clocks less than 262 whole lines.
    let at = console.frames[0];
    assert!(
        at.abs_diff(frame) <= 2,
        "the frame pulse came at clock {at}, not about {frame}"
    );

    // 224 lines of 256 pixels, each with its own coordinates.
    assert_eq!(console.lines.len(), 224, "lines of pixels");
    // From the line after the program finished, the picture is the
    // model's, to the bottom. Above the map's four rows it is backdrop.
    let mut compared = 0;
    for y in PICTURE_LINES.start..224 {
        let got = console.line_hash(y).unwrap_or_else(|e| panic!("{e}"));
        let prefix = format!("l {y} ");
        let want = trace
            .lines()
            .find(|l| l.starts_with(&prefix))
            .unwrap_or_else(|| panic!("the model's trace has no line {y}"));
        assert_eq!(got, want, "line {y} of the picture");
        compared += 1;
    }

    // Sync: one hsync a line, on dot 290; one vsync, rising at the start
    // of a line a few lines into the vertical blank.
    assert_eq!(console.hsyncs.len(), 262, "hsyncs in a frame");
    assert!(console.hsyncs.iter().all(|(_, h, _)| *h == 290));
    assert_eq!(console.vsyncs.len(), 1, "vsyncs in a frame");
    let (_, h, v) = console.vsyncs[0];
    assert_eq!((h, v), (0, 228), "where vsync rose");
    println!(
        "frame pulse at clock {at}; {compared} lines agree with the model; vsync rose at line {v}"
    );
}

// ---------------------------------------------------------------------------
// Battery RAM, kept by the board
// ---------------------------------------------------------------------------

#[test]
fn the_board_reads_and_writes_battery_ram_while_the_console_is_held() {
    let Some(dir) = example() else { return };
    let design = console_design(&dir, None);

    // The program: what was at $70:0010 goes to work RAM, and four
    // bytes go into battery RAM.
    let mut rom = Rom::new();
    let mut a = Asm::at(0x8000);
    a.prologue();
    fetch_long(&mut a, 0x70_0010, 0x00);
    for (i, byte) in [0xC1u8, 0xC2, 0xC3, 0xC4].iter().enumerate() {
        store_long(&mut a, *byte, 0x70_0000 + u32::try_from(i).expect("small"));
    }
    a.op(&[0xDB]); // stp
    a.finish(&mut rom);
    vector(&mut rom, VEC_RESET, 0x8000);

    let cart = CartPins {
        ram: true,
        ..CartPins::default()
    };
    let top = "snes_console";
    let mut console = Whole::boot_as(&design, &dir, &rom, top, top, None, &cart);
    let net = |console: &Whole<'_>, name: &str| {
        console
            .sim
            .net(&format!("snes_console.{name}"))
            .unwrap_or_else(|| panic!("no net `{name}`"))
    };
    let (addr, we, din) = (
        net(&console, "save_addr"),
        net(&console, "save_we"),
        net(&console, "save_din"),
    );
    let (dout, dirty) = (net(&console, "save_dout"), net(&console, "save_dirty"));

    // While the console runs the port does nothing: a write through it
    // at the address the program is about to read is not made.
    console.sim.set(addr, Logic::from_u64(0x10, 15));
    console.sim.set(din, Logic::from_u64(0xEE, 8));
    console.sim.set(we, Logic::from_bool(true));
    let mut dirtied = 0u64;
    while console.get(console.stopped) == 0 {
        assert!(
            console.clocks < 200_000,
            "the program did not reach its STP"
        );
        dirtied += console.get(dirty);
        console.step();
    }
    console.sim.set(we, Logic::from_bool(false));
    assert_eq!(
        console.ram(0x200),
        0x00,
        "what the program read at $70:0010"
    );
    assert_eq!(dirtied, 4, "save_dirty clocks for four bytes written");

    // Held: the board reads the four bytes out...
    console.sim.set(console.hold, Logic::from_bool(true));
    console.step();
    console.step();
    let mut got = Vec::new();
    for i in 0..4u64 {
        console.sim.set(addr, Logic::from_u64(i, 15));
        console.step();
        got.push(console.get(dout));
    }
    assert_eq!(
        got,
        [0xC1, 0xC2, 0xC3, 0xC4],
        "battery RAM, read by the board"
    );
    // ...and puts a byte in.
    console.sim.set(addr, Logic::from_u64(0x10, 15));
    console.sim.set(din, Logic::from_u64(0x99, 8));
    console.sim.set(we, Logic::from_bool(true));
    console.step();
    console.sim.set(we, Logic::from_bool(false));
    assert_eq!(
        console.get(dirty),
        0,
        "save_dirty for the board's own write"
    );

    // Let go: the program runs again from reset and finds the byte.
    console.sim.set(console.hold, Logic::from_bool(false));
    console.step();
    console.step();
    let start = console.clocks;
    while console.get(console.stopped) == 0 {
        assert!(
            console.clocks < start + 200_000,
            "the program did not reach its STP again"
        );
        console.step();
    }
    assert_eq!(
        console.ram(0x200),
        0x99,
        "what the program read the second time"
    );
}

// ---------------------------------------------------------------------------
// What the multicycle exceptions rest on
// ---------------------------------------------------------------------------

/// A board gives two sets of registers more than one clock period
/// (`testdata/snes/timing_xc7a100t_fgg484.rcf`): the main processor's
/// core two, and the sound processor four. Each is only true if the
/// registers are enabled rarely enough and what they read has stood
/// still long enough, and this holds the console to that, as a board
/// builds it: four clocks to the master clock.
///
/// It would catch a change that made either processor's enable come
/// sooner, or that put the byte into `din_q` in the clock the core takes
/// it. It cannot see a path that is late: no simulation here can. And it
/// does not look at every input of either processor — the interrupt
/// lines and the sound module's ports are argued in the READMEs, not
/// measured here.
#[test]
fn the_processors_are_enabled_as_rarely_as_their_timing_exceptions_assume() {
    let Some(dir) = example() else { return };
    let design = console_design(&dir, None);
    let mut console = Whole::boot(&design, &dir, &hello());
    let net = |console: &Whole<'_>, name: &str| {
        console
            .sim
            .net(&format!("snes_console.{name}"))
            .unwrap_or_else(|| panic!("no net `{name}`"))
    };
    let ce_core = net(&console, "u_main.u_cpu.ce_core");
    let din_q = net(&console, "u_main.u_cpu.din_q");
    let spc_ce = net(&console, "u_apu.cpu_ce");

    let (mut last_core, mut last_spc) = (None::<u64>, None::<u64>);
    let (mut least_core, mut least_spc) = (u64::MAX, u64::MAX);
    let (mut cores, mut spcs) = (0u64, 0u64);
    let mut din_was = console.get(din_q);
    for _ in 0..60_000 {
        let din = console.get(din_q);
        if console.get(ce_core) != 0 {
            // The byte the core takes now was already there a clock ago.
            assert_eq!(
                din, din_was,
                "clock {}: din_q changed in the clock before the core took it",
                console.clocks
            );
            if let Some(at) = last_core {
                least_core = least_core.min(console.clocks - at);
            }
            last_core = Some(console.clocks);
            cores += 1;
        }
        if console.get(spc_ce) != 0 {
            if let Some(at) = last_spc {
                least_spc = least_spc.min(console.clocks - at);
            }
            last_spc = Some(console.clocks);
            spcs += 1;
        }
        din_was = din;
        console.step();
    }
    println!(
        "{cores} cycles of the main processor, never fewer than {least_core} clocks apart; \
         {spcs} of the sound processor, never fewer than {least_spc}"
    );
    assert!(cores > 500 && spcs > 500, "{cores} and {spcs} cycles");
    // Six master clocks of four clocks: the shortest bus cycle.
    assert!(
        least_core >= 24,
        "two cycles of the main processor {least_core} clocks apart"
    );
    // The sound module's README: four periods ask for nine clocks
    // between two cycles. It has some eighty.
    assert!(
        least_spc >= 9,
        "two cycles of the sound processor {least_spc} clocks apart"
    );
}
