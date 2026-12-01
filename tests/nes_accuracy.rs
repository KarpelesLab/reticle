//! `examples/nes` against **AccuracyCoin**, a cartridge of accuracy tests
//! for the NES (<https://github.com/100thCoin/AccuracyCoin>, MIT).
//!
//! AccuracyCoin is somebody else's build output, so it is **not in this
//! repository**. The tests that need it look for it and skip, saying
//! why, when it is not there:
//!
//! 1. `RETICLE_NES_ACCURACYCOIN`, the path of `AccuracyCoin.nes`;
//! 2. the per-user cache `reticle fetch` uses for fabric databases,
//!    `$XDG_CACHE_HOME/reticle/accuracycoin/<commit>/AccuracyCoin.nes`
//!    or `~/.cache/reticle/...` without it, for any `<commit>`.
//!
//! What the harness does is what a person with a controller does. It
//! loads the iNES file into the console's two cartridge memories, lets
//! the program boot to its menu, presses **Start** — which the menu
//! takes as "run every test and draw the table" — and waits. Nothing is
//! timed by a clock on the wall: the harness watches the program's own
//! state in the console's work RAM (`RunningAllTests` at `$35`, the test
//! counter at `$37`) a frame at a time, and reads each test's result
//! byte from page four, where the program keeps them. The encoding is
//! the program's, read out of `AccuracyCoin.asm`:
//!
//! | byte | meaning |
//! |------|---------|
//! | `$00` | not run |
//! | bit 0 set | **pass**; the bits above bit 1 name which of several accepted behaviours was seen |
//! | bit 1 set, bit 0 clear | **fail**, and `byte >> 2` is the error code the screen would print |
//! | `$FF` | marked to be skipped |
//!
//! The names and the addresses come from the cartridge too — the menu's
//! table at `$8100` is parsed, not transcribed — so a newer build of the
//! ROM with more tests is read as it is.
//!
//! **A test that never returns** would stop the whole run, so the
//! harness gives each one [`HANG_FRAMES`] frames (or as many as
//! `RETICLE_NES_ACCURACYCOIN_HANG` says) and records `HANG` when they
//! run out. A test can also take the program somewhere it does not come
//! back from — into its own reset routine, usually — and that is
//! recorded as `CRASH`. Either way the console's reset line is pulsed,
//! every test up to and including that one is marked to be skipped —
//! the program's own mechanism, `$FF` in the result byte, which is what
//! its B button does — and Start is pressed again. A table with a
//! `HANG` or a `CRASH` in it was therefore produced across a warm
//! reset, and says so. Each result is read as the program moves on to
//! the next test, because the reset routine clears the page they are
//! kept in.
//!
//! | Test | What it shows |
//! |------|---------------|
//! | `an_ines_header_is_read_or_refused` | the loader takes an NROM image apart and refuses what the console cannot hold; needs no ROM |
//! | `the_menu_table_is_parsed_from_the_cartridge` | the menu parser on a table written here in the cartridge's format; needs no ROM |
//! | `accuracycoin_scoreboard` (ignored) | the whole run: every test, pass or fail, and the simulator's speed |
//!
//! Set `RETICLE_NES_ACCURACYCOIN_ONLY` to run less than everything: a
//! page number (`page:3`, counted from one as the screen counts them)
//! runs that page, anything else is matched against the test names and
//! the test of that name — or failing that the first whose name contains
//! it — is run alone.
//!
//! ```sh
//! cargo test --all-features --test nes_accuracy -- --ignored --nocapture
//! ```
//!
//! What this would and would not catch: the scoreboard is a
//! *measurement*, printed and never asserted, so by itself it fails only
//! when the program does not reach its menu or does not finish. The
//! numbers are pinned where they are cheap to pin — in the small
//! self-written tests of `tests/nes.rs` — and written into
//! `examples/nes/README.md`.

#![cfg(all(feature = "verilog", feature = "sim"))]

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use reticle::diag::Diagnostics;
use reticle::ir::Design;
use reticle::logic::Logic;
use reticle::sim::compiled::{CompileOptions, CompiledSim};
use reticle::sim::{MemHandle, MemoryFiles, NetHandle};
use reticle::source::SourceMap;
use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};

/// The variable that names `AccuracyCoin.nes`.
const ROM_ENV: &str = "RETICLE_NES_ACCURACYCOIN";
/// The variable that narrows a run to a page or a test.
const ONLY_ENV: &str = "RETICLE_NES_ACCURACYCOIN_ONLY";

/// 341 dots by 262 lines. The console is run at one dot a clock.
const DOTS_PER_FRAME: u64 = 341 * 262;

/// The variable that changes [`HANG_FRAMES`].
const HANG_ENV: &str = "RETICLE_NES_ACCURACYCOIN_HANG";

/// How long one test may take before it is called a hang, in frames.
///
/// Counted in frames of simulated time, never seconds.
const HANG_FRAMES: u64 = 600;

/// [`HANG_FRAMES`], or what `RETICLE_NES_ACCURACYCOIN_HANG` says.
fn hang_frames() -> u64 {
    std::env::var(HANG_ENV)
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(HANG_FRAMES)
}

/// The program's own variables, from the top of `AccuracyCoin.asm`.
const RUNNING_ALL_TESTS: u16 = 0x35;
const AUTOMATE_SUITE: u16 = 0x34;
const ALL_TEST_TALLY: u16 = 0x37;
const ALL_PASS_TALLY: u16 = 0x38;
/// `Debug_EC`: counts the steps of loading the menu, and stops at ten.
const DEBUG_EC: u16 = 0xEC;
const MENU_LOADED: u8 = 0x0A;

/// The buttons, in the order a standard pad shifts them out — which is
/// the order of `nes_console`'s `pad1` bits.
const PAD_A: u64 = 0x01;
const PAD_START: u64 = 0x08;
const PAD_DOWN: u64 = 0x20;
const PAD_RIGHT: u64 = 0x80;

// ---------------------------------------------------------------------------
// The cartridge
// ---------------------------------------------------------------------------

/// An NROM cartridge out of an iNES file.
#[derive(Debug)]
struct Cartridge {
    /// 16 or 32 KiB.
    prg: Vec<u8>,
    /// 8 KiB.
    chr: Vec<u8>,
    /// True when the two nametables sit side by side.
    vertical: bool,
}

impl Cartridge {
    /// Takes an iNES image apart, or says why this console cannot hold
    /// it. Nothing but mapper 0 with one or two program banks and one
    /// pattern bank is accepted: that is the board `nes_console` is.
    fn parse(file: &[u8]) -> Result<Cartridge, String> {
        if file.len() < 16 || &file[0..4] != b"NES\x1a" {
            return Err("not an iNES file: no `NES<EOF>` at the start".to_owned());
        }
        let prg_banks = usize::from(file[4]);
        let chr_banks = usize::from(file[5]);
        let mapper = (file[6] >> 4) | (file[7] & 0xF0);
        if mapper != 0 {
            return Err(format!(
                "mapper {mapper}: the console is an NROM board, mapper 0"
            ));
        }
        if !(1..=2).contains(&prg_banks) {
            return Err(format!(
                "{prg_banks} program banks: NROM has one or two of 16 KiB"
            ));
        }
        if chr_banks != 1 {
            return Err(format!(
                "{chr_banks} pattern banks: the console has 8 KiB of pattern ROM"
            ));
        }
        if file[6] & 0x08 != 0 {
            return Err("four-screen nametables: the console has two".to_owned());
        }
        let trainer = if file[6] & 0x04 != 0 { 512 } else { 0 };
        let prg_at = 16 + trainer;
        let chr_at = prg_at + prg_banks * 16384;
        let end = chr_at + 8192;
        if file.len() < end {
            return Err(format!(
                "the file is {} bytes and its header describes {end}",
                file.len()
            ));
        }
        Ok(Cartridge {
            prg: file[prg_at..chr_at].to_vec(),
            chr: file[chr_at..end].to_vec(),
            vertical: file[6] & 0x01 != 0,
        })
    }

    /// The byte the processor reads at `addr`, `$8000` and up.
    fn at(&self, addr: u16) -> u8 {
        self.prg[usize::from(addr - 0x8000) % self.prg.len()]
    }

    fn word(&self, addr: u16) -> u16 {
        u16::from(self.at(addr)) | (u16::from(self.at(addr + 1)) << 8)
    }
}

/// One line of the menu.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Test {
    /// Which page, from zero.
    page: usize,
    /// Which line of it, from zero.
    line: usize,
    name: String,
    /// Where the program keeps the result. Page three means the test
    /// only draws something and is not scored.
    result: u16,
}

impl Test {
    fn scored(&self) -> bool {
        self.result >> 8 != 3
    }
}

/// Where the menu's table of pages is in the cartridge.
const TABLE_TABLE: u16 = 0x8100;

/// Reads the menu out of the cartridge: every page, every test on it,
/// and where each keeps its result.
///
/// The format is the `table` macro's in `AccuracyCoin.asm`. A list of
/// page addresses starts at `$8100` and ends where the first page
/// begins. A page is its title, `$FF`, then tests; a test is its name,
/// `$FF`, the address of its result and the address of its code; `$FF`
/// where a name would start ends the page. Five bytes above `$EF` in a
/// name stand for whole words, which is how the program saves space.
fn menu(cart: &Cartridge) -> Result<(Vec<String>, Vec<Test>), String> {
    let first = cart.word(TABLE_TABLE);
    if first <= TABLE_TABLE || (first - TABLE_TABLE) & 1 != 0 || first - TABLE_TABLE > 128 {
        return Err(format!(
            "no menu table at ${TABLE_TABLE:04X}: its first entry is ${first:04X}"
        ));
    }
    let pages = usize::from((first - TABLE_TABLE) / 2);
    let mut titles = Vec::new();
    let mut tests = Vec::new();
    for page in 0..pages {
        let offset = u16::try_from(page * 2).expect("a small table");
        let mut at = cart.word(TABLE_TABLE + offset);
        if at < 0x8000 {
            return Err(format!("page {page} of the menu is at ${at:04X}"));
        }
        let text = |at: &mut u16| -> Result<String, String> {
            let mut out = String::new();
            loop {
                let byte = cart.at(*at);
                *at = at
                    .checked_add(1)
                    .ok_or("a menu string runs off the end of the cartridge")?;
                match byte {
                    0xFF => return Ok(out),
                    // The four addressing-mode words follow a mnemonic
                    // with no space of their own in the table.
                    0xF0..=0xF3 => {
                        if !out.is_empty() && !out.ends_with(' ') {
                            out.push(' ');
                        }
                        out.push_str(match byte {
                            0xF0 => "Indirect",
                            0xF1 => "Zero Page",
                            0xF2 => "Absolute",
                            _ => "Immediate",
                        });
                    }
                    0xF4 => out.push_str("Unofficial Instructions: "),
                    0x20..=0x7E => out.push(char::from(byte)),
                    other => write!(out, "<{other:02X}>").expect("a string"),
                }
                if out.len() > 80 {
                    return Err(format!("a menu string does not end: `{out}`"));
                }
            }
        };
        titles.push(text(&mut at)?);
        let mut line = 0;
        while cart.at(at) != 0xFF {
            let name = text(&mut at)?;
            let result = cart.word(at);
            at += 4;
            tests.push(Test {
                page,
                line,
                name,
                result,
            });
            line += 1;
            if line > 16 {
                return Err(format!("page {page} of the menu does not end"));
            }
        }
    }
    Ok((titles, tests))
}

/// A memory image as `$readmemh` text.
fn hex_text(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 3);
    for row in bytes.chunks(16) {
        for byte in row {
            write!(out, "{byte:02x} ").expect("a string");
        }
        out.push('\n');
    }
    out
}

/// Where AccuracyCoin is, or `None` with a line saying how to supply it.
fn rom_path() -> Option<PathBuf> {
    let var = |v| std::env::var(v).ok().filter(|s: &String| !s.is_empty());
    if let Some(path) = var(ROM_ENV) {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
        eprintln!(
            "skipped: {ROM_ENV} names `{}`, which is not a file",
            path.display()
        );
        return None;
    }
    let root = var("XDG_CACHE_HOME")
        .or_else(|| var("LOCALAPPDATA").filter(|_| cfg!(windows)))
        .map(|d| format!("{d}/reticle"))
        .or_else(|| var("HOME").map(|h| format!("{h}/.cache/reticle")));
    if let Some(root) = root {
        let mut found: Vec<PathBuf> = fs::read_dir(Path::new(&root).join("accuracycoin"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path().join("AccuracyCoin.nes"))
            .filter(|path| path.is_file())
            .collect();
        found.sort();
        if let Some(path) = found.pop() {
            return Some(path);
        }
    }
    eprintln!(
        "skipped: needs the AccuracyCoin test ROM, which is not in this repository; \
         set {ROM_ENV} to the path of AccuracyCoin.nes \
         (https://github.com/100thCoin/AccuracyCoin), or put it at \
         ~/.cache/reticle/accuracycoin/<commit>/AccuracyCoin.nes"
    );
    None
}

// ---------------------------------------------------------------------------
// The console
// ---------------------------------------------------------------------------

/// The console's sources, relative to the repository.
const SOURCES: [&str; 4] = [
    "ip/cpu/mos6502/rtl/mos6502.v",
    "ip/audio/apu2a03/rtl/apu2a03.v",
    "ip/video/ppu2c02/rtl/ppu2c02.v",
    "examples/nes/rtl/nes_console.v",
];

/// `nes_console` elaborated for a cartridge of this shape, or `None`
/// when `examples/` is not in this checkout.
fn console_design(cart: &Cartridge) -> Option<Design> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    if !root.join("examples/nes/rtl/nes_console.v").is_file() {
        eprintln!("skipped: examples/nes is not in this checkout");
        return None;
    }
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let mut parsed = Vec::new();
    for rel in SOURCES {
        let path = root.join(rel);
        let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let id = map.add(rel.to_owned(), &text).expect("the source fits");
        parsed.push(parse_source(
            &mut map,
            id,
            Dialect::Verilog2005,
            &mut NoIncludes,
            &mut diags,
        ));
    }
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    let prg_bytes = cart.prg.len().to_string();
    let options = ElabOptions::new(Dialect::Verilog2005)
        .with_top("nes_console")
        .with_param("PRG_BYTES", prg_bytes.as_str())
        .with_param("MIRROR", if cart.vertical { "1" } else { "0" });
    let refs: Vec<_> = parsed.iter().collect();
    let design = elaborate(&refs, &options, &mut diags);
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    Some(design.expect("nes_console elaborates"))
}

/// The console in the compiled simulator, one dot a step.
struct Console<'d> {
    sim: CompiledSim<'d>,
    rst_n: NetHandle,
    pad1: NetHandle,
    ram: MemHandle,
    /// Dots run since the simulation began.
    dots: u64,
}

impl<'d> Console<'d> {
    /// The console with the cartridge in it, held in reset for a few
    /// dots and released.
    fn new(design: &'d Design, cart: &Cartridge) -> Console<'d> {
        // The cartridge goes in the way a hex file would: as the two
        // files the console's `$readmemh` statements name.
        let mut files = MemoryFiles::new();
        files.insert("sw/demo.hex", hex_text(&cart.prg));
        files.insert("sw/chr.hex", hex_text(&cart.chr));
        let options = CompileOptions {
            top: Some("nes_console".to_owned()),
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
                "the console is not eligible for the compiled simulator:\n  {}",
                why.join("\n  ")
            )
        });
        let net = |name: &str| {
            sim.net(&format!("nes_console.{name}"))
                .unwrap_or_else(|| panic!("no net `{name}`"))
        };
        let (rst_n, pad1, pad2, en) = (net("rst_n"), net("pad1"), net("pad2"), net("en"));
        let ram = sim
            .memory("nes_console.ram")
            .expect("the console has work RAM");
        let mut console = Console {
            sim,
            rst_n,
            pad1,
            ram,
            dots: 0,
        };
        console.sim.set(en, Logic::from_u64(1, 1));
        console.sim.set(pad2, Logic::from_u64(0, 8));
        console.sim.set(pad1, Logic::from_u64(0, 8));
        console.reset();
        console
    }

    /// Pulses the reset line, as the button on the front does.
    fn reset(&mut self) {
        self.sim.set(self.rst_n, Logic::from_u64(0, 1));
        self.run(4);
        self.sim.set(self.rst_n, Logic::from_u64(1, 1));
    }

    fn run(&mut self, dots: u64) {
        let ran = self.sim.run_cycles(dots);
        assert_eq!(ran, dots, "the simulation stopped by itself");
        self.dots += dots;
    }

    fn frame(&mut self) {
        self.run(DOTS_PER_FRAME);
    }

    fn frames(&self) -> u64 {
        self.dots / DOTS_PER_FRAME
    }

    fn peek(&self, addr: u16) -> u8 {
        let value = self
            .sim
            .get_mem(self.ram, u64::from(addr & 0x07FF))
            .and_then(|v| v.to_u64())
            .unwrap_or(0);
        u8::try_from(value).expect("a byte of RAM")
    }

    fn poke(&mut self, addr: u16, value: u8) {
        self.sim.set_mem(
            self.ram,
            u64::from(addr & 0x07FF),
            Logic::from_u64(u64::from(value), 8),
        );
    }

    /// Holds a button for two frames and lets go for two, which is a
    /// press as far as a menu that reads the pad once a frame can tell.
    fn press(&mut self, buttons: u64) {
        self.sim.set(self.pad1, Logic::from_u64(buttons, 8));
        self.frame();
        self.frame();
        self.sim.set(self.pad1, Logic::from_u64(0, 8));
        self.frame();
        self.frame();
    }

    /// Runs until the program has drawn its menu and is waiting in it.
    fn wait_for_menu(&mut self) -> Result<(), String> {
        for _ in 0..240 {
            self.frame();
            if self.peek(DEBUG_EC) == MENU_LOADED {
                // One more, so the menu's own interrupt handler has run.
                self.frame();
                return Ok(());
            }
        }
        Err(format!(
            "the program never reached its menu: its progress counter at $EC is {:#04x} \
             after 240 frames",
            self.peek(DEBUG_EC)
        ))
    }
}

// ---------------------------------------------------------------------------
// The scoreboard
// ---------------------------------------------------------------------------

/// What became of one test.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    /// Passed; the number is which accepted behaviour, zero if only one.
    Pass(u8),
    /// Failed with this error code.
    Fail(u8),
    /// Did not return inside [`HANG_FRAMES`].
    Hang,
    /// Took the program out of the run: it ended up back in its reset
    /// routine, or anywhere else that cleared `RunningAllTests`.
    Crash,
    /// The program left its result byte at zero.
    NotRun,
}

impl Outcome {
    fn of(byte: u8) -> Outcome {
        if byte == 0 || byte == 0xFF {
            Outcome::NotRun
        } else if byte & 1 != 0 {
            Outcome::Pass(byte >> 2)
        } else {
            Outcome::Fail(byte >> 2)
        }
    }

    fn passed(self) -> bool {
        matches!(self, Outcome::Pass(_))
    }

    /// The error code as the screen prints it: one character, digits
    /// and then letters.
    fn text(self) -> String {
        let code =
            |n: u8| char::from_digit(u32::from(n), 36).map_or('?', |c| c.to_ascii_uppercase());
        match self {
            Outcome::Pass(0) => "PASS".to_owned(),
            Outcome::Pass(n) => format!("PASS (behaviour {})", code(n)),
            Outcome::Fail(n) => format!("FAIL {}", code(n)),
            Outcome::Hang => "HANG".to_owned(),
            Outcome::Crash => "CRASH".to_owned(),
            Outcome::NotRun => "not run".to_owned(),
        }
    }
}

/// Presses Start on the menu and waits for every test to have run.
///
/// Returns each scored test's outcome by its index in `tests`, and how
/// many warm resets it took to get past tests that never returned or
/// that took the program somewhere it did not come back from.
///
/// A result is read the moment the program moves on to the next test,
/// not at the end: a test that crashes the program into its reset
/// routine takes page four of RAM with it.
fn run_everything(
    console: &mut Console<'_>,
    tests: &[Test],
) -> Result<(BTreeMap<usize, Outcome>, u32), String> {
    let scored: Vec<usize> = (0..tests.len()).filter(|&i| tests[i].scored()).collect();
    let mut outcomes = BTreeMap::new();
    let mut resets = 0;
    // How many of `scored` are already settled, by a hang or before one.
    let mut settled = 0;
    loop {
        console.press(PAD_START);
        let mut tally = 0;
        let mut since = 0;
        let mut started = false;
        // The test that stopped the run, and what to call it.
        let stuck = loop {
            console.frame();
            let running = console.peek(RUNNING_ALL_TESTS) != 0;
            started |= running;
            if started && !running {
                if tally == scored.len() {
                    break None;
                }
                // The flag is cleared by the end of the run and by the
                // reset routine, and this was not the end of the run.
                break Some((tally.max(1) - 1, Outcome::Crash));
            }
            let now = usize::from(console.peek(ALL_TEST_TALLY)).min(scored.len());
            if now == tally || !running {
                since += 1;
            } else {
                // Tests `tally` to `now - 1`, counted from one, are done.
                for at in (tally.max(1) - 1..now - 1).filter(|&at| at >= settled) {
                    let index = scored[at];
                    outcomes.insert(index, Outcome::of(console.peek(tests[index].result)));
                }
                if now > settled {
                    eprintln!(
                        "  frame {:>6}: {:>3} {}",
                        console.frames(),
                        now,
                        tests[scored[now - 1]].name
                    );
                }
                tally = now;
                since = 0;
            }
            if since > hang_frames() {
                if !started || tally == 0 {
                    return Err("Start was pressed and no test began".to_owned());
                }
                break Some((tally - 1, Outcome::Hang));
            }
        };
        let Some((at, what)) = stuck else {
            // The last test has nothing after it to move on to.
            if let Some(&index) = scored.last().filter(|_| settled < scored.len()) {
                outcomes.insert(index, Outcome::of(console.peek(tests[index].result)));
            }
            return Ok((outcomes, resets));
        };
        if at < settled {
            return Err(format!(
                "the run stopped at `{}`, which was marked to be skipped",
                tests[scored[at]].name
            ));
        }
        outcomes.insert(scored[at], what);
        eprintln!(
            "  `{}`: {}; reset, and skipping it",
            tests[scored[at]].name,
            what.text()
        );
        settled = at + 1;
        resets += 1;
        if settled == scored.len() {
            return Ok((outcomes, resets));
        }
        console.reset();
        console.poke(DEBUG_EC, 0);
        console.wait_for_menu()?;
        for &index in &scored[..settled] {
            console.poke(tests[index].result, 0xFF);
        }
    }
}

/// Runs one page from its top line, or one test, as the menu does it.
fn run_some(
    console: &mut Console<'_>,
    tests: &[Test],
    chosen: &[usize],
    whole_page: bool,
) -> BTreeMap<usize, Outcome> {
    let first = &tests[chosen[0]];
    for _ in 0..first.page {
        console.press(PAD_RIGHT);
    }
    if !whole_page {
        for _ in 0..=first.line {
            console.press(PAD_DOWN);
        }
    }
    console.press(PAD_A);
    let mut outcomes = BTreeMap::new();
    let mut waited = 0;
    let budget = hang_frames() * u64::try_from(chosen.len()).expect("a few tests");
    loop {
        console.frame();
        waited += 1;
        let busy = console.peek(AUTOMATE_SUITE) != 0
            || chosen.iter().any(|&i| {
                let byte = console.peek(tests[i].result);
                tests[i].scored() && (byte == 0 || byte == 3)
            });
        if !busy || waited > budget {
            break;
        }
    }
    for &index in chosen {
        if !tests[index].scored() {
            continue;
        }
        let byte = console.peek(tests[index].result);
        let outcome = if byte == 3 {
            Outcome::Hang
        } else {
            Outcome::of(byte)
        };
        outcomes.insert(index, outcome);
    }
    outcomes
}

/// The table, a line a test.
fn render(titles: &[String], tests: &[Test], outcomes: &BTreeMap<usize, Outcome>) -> String {
    let mut out = String::new();
    let mut page = usize::MAX;
    for (index, test) in tests.iter().enumerate() {
        let Some(outcome) = outcomes.get(&index) else {
            continue;
        };
        if test.page != page {
            page = test.page;
            writeln!(out, "page {:>2}: {}", page + 1, titles[page]).expect("a string");
        }
        writeln!(out, "    {:<34} {}", test.name, outcome.text()).expect("a string");
    }
    out
}

#[test]
#[ignore = "minutes of simulation, and needs the AccuracyCoin ROM"]
fn accuracycoin_scoreboard() {
    let Some(path) = rom_path() else { return };
    let file = fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let cart = match Cartridge::parse(&file) {
        Ok(cart) => cart,
        Err(why) => panic!("{}: {why}", path.display()),
    };
    let (titles, tests) = menu(&cart).unwrap_or_else(|why| panic!("{}: {why}", path.display()));
    let Some(design) = console_design(&cart) else {
        return;
    };
    let scored = tests.iter().filter(|t| t.scored()).count();
    eprintln!(
        "{}: {} pages, {} tests of which {} are scored",
        path.display(),
        titles.len(),
        tests.len(),
        scored
    );

    let mut console = Console::new(&design, &cart);
    eprintln!("the console, compiled: {}", console.sim.stats());
    // The clock starts here, with the design built, so the rate below
    // is the simulator running and not the compiler compiling.
    let began = Instant::now();
    console
        .wait_for_menu()
        .unwrap_or_else(|why| panic!("{why}"));
    eprintln!("the menu is up after {} frames", console.frames());

    let only = std::env::var(ONLY_ENV).ok().filter(|s| !s.is_empty());
    let (outcomes, resets) = if let Some(only) = only {
        let (chosen, whole_page): (Vec<usize>, bool) =
            if let Some(number) = only.strip_prefix("page:") {
                let page: usize = number
                    .parse()
                    .ok()
                    .filter(|&n| n >= 1 && n <= titles.len())
                    .unwrap_or_else(|| panic!("{ONLY_ENV}: there is no page `{number}`"));
                (
                    (0..tests.len())
                        .filter(|&i| tests[i].page == page - 1)
                        .collect(),
                    true,
                )
            } else {
                let wanted = only.to_lowercase();
                let index = tests
                    .iter()
                    .position(|t| t.name.to_lowercase() == wanted)
                    .or_else(|| {
                        tests
                            .iter()
                            .position(|t| t.name.to_lowercase().contains(&wanted))
                    })
                    .unwrap_or_else(|| panic!("{ONLY_ENV}: no test is named like `{only}`"));
                (vec![index], false)
            };
        (run_some(&mut console, &tests, &chosen, whole_page), 0)
    } else {
        let (outcomes, resets) =
            run_everything(&mut console, &tests).unwrap_or_else(|why| panic!("{why}"));
        if resets == 0 {
            // The number the program itself draws under its table.
            let passes = outcomes.values().filter(|o| o.passed()).count();
            assert_eq!(
                usize::from(console.peek(ALL_PASS_TALLY)),
                passes,
                "the program's own count of passes is not the count of passing result bytes"
            );
            assert_eq!(usize::from(console.peek(ALL_TEST_TALLY)), scored);
        }
        (outcomes, resets)
    };

    let seconds = began.elapsed().as_secs_f64();
    let frames = console.frames();
    println!("{}", render(&titles, &tests, &outcomes));
    let passes = outcomes.values().filter(|o| o.passed()).count();
    println!(
        "passed {passes} of {} run ({scored} scored tests on the cartridge)",
        outcomes.len()
    );
    if resets != 0 {
        println!(
            "{resets} test(s) hung or crashed; the table was finished across {resets} warm \
             reset(s), with the tests before each marked to be skipped"
        );
    }
    // A measurement, printed and never asserted: it is this machine's,
    // under whatever else this machine was doing.
    #[allow(
        clippy::cast_precision_loss,
        reason = "a frame count for a rate printed to one decimal"
    )]
    let rate = frames as f64 / seconds;
    println!(
        "{frames} frames of simulated time in {seconds:.0} s: {rate:.2} frames a second, \
         against the console's 60"
    );
    assert!(!outcomes.is_empty(), "no test produced a result");
}

// ---------------------------------------------------------------------------
// The loader, without the ROM
// ---------------------------------------------------------------------------

/// An iNES file with this header and enough zeroes after it.
fn ines(prg_banks: u8, chr_banks: u8, flags6: u8, flags7: u8) -> Vec<u8> {
    let mut file = vec![b'N', b'E', b'S', 0x1A, prg_banks, chr_banks, flags6, flags7];
    file.resize(
        16 + usize::from(prg_banks) * 16384 + usize::from(chr_banks) * 8192,
        0,
    );
    file
}

/// Would catch a loader that mis-sliced the two memories or took the
/// mirroring bit backwards, and one that accepted a board this console
/// is not. Would not catch a wrong idea of the iNES format shared with
/// whoever wrote the file: the images here are written by this test.
#[test]
fn an_ines_header_is_read_or_refused() {
    let mut file = ines(2, 1, 0x00, 0x00);
    file[16] = 0x11;
    file[16 + 32767] = 0x22;
    file[16 + 32768] = 0x33;
    let cart = Cartridge::parse(&file).expect("an NROM-256 image");
    assert_eq!(cart.prg.len(), 32768);
    assert_eq!(cart.chr.len(), 8192);
    assert!(!cart.vertical);
    assert_eq!(
        (cart.at(0x8000), cart.at(0xFFFF), cart.chr[0]),
        (0x11, 0x22, 0x33)
    );

    // One bank is seen twice, and bit 0 of the sixth byte is vertical
    // mirroring.
    let mut file = ines(1, 1, 0x01, 0x00);
    file[16 + 0x3FFC] = 0x44;
    let cart = Cartridge::parse(&file).expect("an NROM-128 image");
    assert!(cart.vertical);
    assert_eq!((cart.at(0xBFFC), cart.at(0xFFFC)), (0x44, 0x44));

    // A trainer is 512 bytes between the header and the program.
    let mut file = ines(1, 1, 0x04, 0x00);
    file.resize(file.len() + 512, 0);
    file[16 + 512] = 0x55;
    assert_eq!(Cartridge::parse(&file).expect("a trainer").at(0x8000), 0x55);

    for (file, why) in [
        (b"NES".to_vec(), "not an iNES file"),
        (ines(2, 1, 0x10, 0x00), "mapper 1"),
        (ines(2, 1, 0x00, 0x40), "mapper 64"),
        (ines(4, 1, 0x00, 0x00), "4 program banks"),
        (ines(2, 0, 0x00, 0x00), "0 pattern banks"),
        (ines(2, 1, 0x08, 0x00), "four-screen"),
        (
            ines(2, 1, 0x00, 0x00)[..1000].to_vec(),
            "its header describes",
        ),
    ] {
        let refused = Cartridge::parse(&file).expect_err(why);
        assert!(refused.contains(why), "`{refused}` does not say `{why}`");
    }
}

/// Would catch a parser that lost count of a page or misread where a
/// result is kept. It reads a table written here in the format
/// `AccuracyCoin.asm` describes, so it would not catch that description
/// being misread — the scoreboard run, which finds 22 pages whose names
/// are English, is what checks that.
#[test]
fn the_menu_table_is_parsed_from_the_cartridge() {
    let mut file = ines(2, 1, 0x00, 0x00);
    let mut table: Vec<u8> = Vec::new();
    // Two pages: the list is four bytes, so the first page is at $8104.
    let page0: Vec<u8> = [
        b"First\xFF".as_slice(),
        b"One\xFF\x05\x04\x00\x90",
        b"$0F   SLO\xF2,X\xFF\x0B\x04\x00\x91",
        b"\xFF",
    ]
    .concat();
    let page1: Vec<u8> = [
        b"\xF4SLO\xFF".as_slice(),
        b"Draws\xFF\xFF\x03\x00\x92",
        b"\xFF",
    ]
    .concat();
    let second = 0x8104 + u16::try_from(page0.len()).expect("short");
    table.extend_from_slice(&[0x04, 0x81]);
    table.extend_from_slice(&second.to_le_bytes());
    table.extend_from_slice(&page0);
    table.extend_from_slice(&page1);
    file[16 + 0x100..16 + 0x100 + table.len()].copy_from_slice(&table);

    let cart = Cartridge::parse(&file).expect("an image");
    let (titles, tests) = menu(&cart).expect("a menu");
    assert_eq!(titles, ["First", "Unofficial Instructions: SLO"]);
    let brief: Vec<(usize, usize, &str, u16, bool)> = tests
        .iter()
        .map(|t| (t.page, t.line, t.name.as_str(), t.result, t.scored()))
        .collect();
    assert_eq!(
        brief,
        [
            (0, 0, "One", 0x0405, true),
            (0, 1, "$0F   SLO Absolute,X", 0x040B, true),
            (1, 0, "Draws", 0x03FF, false),
        ]
    );

    // And the result byte, as the program encodes it.
    assert_eq!(Outcome::of(0x01), Outcome::Pass(0));
    assert_eq!(Outcome::of(0x09), Outcome::Pass(2));
    assert_eq!(Outcome::of(0x06), Outcome::Fail(1));
    assert_eq!(Outcome::of(0x2A).text(), "FAIL A");
    assert_eq!(Outcome::of(0x00), Outcome::NotRun);
    assert_eq!(Outcome::of(0xFF), Outcome::NotRun);

    // A cartridge with no table there is refused, not walked.
    let blank = Cartridge::parse(&ines(2, 1, 0x00, 0x00)).expect("an image");
    assert!(menu(&blank).is_err());
}
