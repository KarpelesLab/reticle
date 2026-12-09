//! The bench `ip/cpu/rv32i_serial` is simulated on: `rv32imac`'s, which
//! this module includes whole rather than copying (`tests/rv32imac_bench/`),
//! plus what is the serial core's own — its sources, its parameters, and
//! which `CHUNK` widths it builds.
//!
//! Shared by `tests/ip_rv32i_serial.rs` (the model, planted faults) and
//! `tests/ip_rv32i_serial_sw.rs` (the architecture tests, compiled C).
//!
//! The platform, the memories with their random wait states, the
//! handshake checks made every cycle and the retirement record are
//! `rv32imac`'s unchanged: `rv32i_serial` has the same bus contract and
//! the same `rvfi_*` port list. It has no `sleep` port, and the shared
//! bench reads that as a hart that is never asleep.
//!
//! `RETICLE_RV32I_SERIAL_STANDIN=1` swaps the core for
//! `testdata/ip/rv32i_serial/standin/rv32i_serial.v`, `rv32imac` built as
//! RV32I behind `rv32i_serial`'s ports: a core already known to be right,
//! for telling a fault of the bench from one of the core. Without it the
//! sources are `ip/cpu/rv32i_serial/`, and every test skips, saying so,
//! when that directory is not there.

#![allow(dead_code)]
#![allow(unreachable_pub)]

#[path = "../rv32imac_bench/mod.rs"]
mod imac;

// What each test binary uses of it differs.
#[allow(unused_imports)]
pub use imac::{
    Bench, DEV_HALT, DEV_IRQ, Program, Record, Rng, TraceText, elaborate_sources, first_difference,
    parse_program, python, read_file, root, scratch,
};

use std::fs;
use std::path::PathBuf;

use reticle::diag::Diagnostics;
use reticle::ir::Design;
use reticle::source::SourceMap;
use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};

/// Where the core lives.
pub const PACKAGE: &str = "ip/cpu/rv32i_serial";

/// The stand-in, relative to the crate.
pub const STANDIN: &str = "testdata/ip/rv32i_serial/standin/rv32i_serial.v";

/// The `CHUNK` widths worth trying: those that divide thirty-two and are
/// narrower than it. Which of them the core builds is found by
/// [`chunks`].
pub const CHUNK_CANDIDATES: [u32; 4] = [1, 2, 4, 8];

/// The width `CHUNK` has when nothing sets it.
pub const DEFAULT_CHUNK: u32 = 4;

/// Whether this run is on the stand-in.
pub fn standin() -> bool {
    std::env::var_os("RETICLE_RV32I_SERIAL_STANDIN").is_some_and(|v| !v.is_empty() && v != "0")
}

/// The core's sources as (name, text), in the order its manifest lists
/// them (every `rtl/*.v`, sorted, if it has none), or `None` with the
/// reason printed.
pub fn sources() -> Option<Vec<(String, String)>> {
    if standin() {
        let mut out = imac::sources()?;
        out.push((STANDIN.to_owned(), read_file(&root().join(STANDIN))));
        println!("on the stand-in: rv32imac as RV32I behind rv32i_serial's ports ({STANDIN})");
        return Some(out);
    }
    let dir = root().join(PACKAGE);
    if !dir.join("rtl").is_dir() {
        println!(
            "skipping: {PACKAGE}/rtl is not in this copy of the crate (set \
             RETICLE_RV32I_SERIAL_STANDIN=1 to run the bench on its stand-in)"
        );
        return None;
    }
    let mut names: Vec<String> = match fs::read_to_string(dir.join("reticle.ip")) {
        Ok(manifest) => manifest
            .lines()
            .filter_map(|l| l.trim().strip_prefix("source "))
            .map(|s| s.trim().to_owned())
            .collect(),
        Err(_) => Vec::new(),
    };
    if names.is_empty() {
        names = fs::read_dir(dir.join("rtl"))
            .expect("the directory was there")
            .map(|e| e.expect("an entry").path())
            .filter(|p| p.extension().is_some_and(|x| x == "v"))
            .map(|p| format!("rtl/{}", p.file_name().expect("a name").to_string_lossy()))
            .collect();
        names.sort();
    }
    let out: Vec<(String, String)> = names
        .into_iter()
        .map(|name| {
            let rel = format!("{PACKAGE}/{name}");
            let text = read_file(&root().join(&rel));
            (rel, text)
        })
        .collect();
    if out.is_empty() {
        println!("skipping: {PACKAGE}/rtl has no Verilog in it");
        return None;
    }
    Some(out)
}

/// The nets of `rv32i_serial` that together mean a WFI is waiting: it
/// has no `sleep` port, and the bench raises an armed line only when it
/// sees the hart asleep. The stand-in has its own `sleep`.
pub const SLEEP_NETS: [(&str, u32); 3] = [("wfi_hold", 1), ("st_exec", 1), ("run", 0)];

/// A bench on the platform, as [`Bench::new`], that can see the core
/// asleep in WFI.
pub fn new_bench(design: &Design, ram_words: usize, stalls: u64, seed: u64) -> Bench<'_> {
    let mut bench = Bench::new(design, ram_words, stalls, seed);
    if !standin()
        && let Err(why) = bench.sleep_when(&SLEEP_NETS)
    {
        println!("WFI cannot be seen, so a program that waits in it will hang: {why}");
    }
    bench
}

/// How a core is built: the parameters the bench varies.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Serial {
    pub chunk: u32,
    /// `CSR = 1`: Zicsr, traps and interrupts.
    pub csr: bool,
}

impl Serial {
    pub fn new(chunk: u32) -> Serial {
        Serial { chunk, csr: true }
    }

    pub fn params(self) -> Vec<(&'static str, String)> {
        vec![
            ("CHUNK", self.chunk.to_string()),
            ("CSR", u32::from(self.csr).to_string()),
            ("RVFI", "1".to_owned()),
        ]
    }

    /// The design, or what the elaborator said about it.
    pub fn try_design(self, sources: &[(String, String)]) -> Result<Design, String> {
        try_elaborate(sources, "rv32i_serial", &self.params())
    }

    /// The design; panics, with the diagnostics, if it does not build.
    pub fn design(self, sources: &[(String, String)]) -> Design {
        self.try_design(sources)
            .unwrap_or_else(|why| panic!("{self:?} does not elaborate:\n{why}"))
    }
}

/// [`elaborate_sources`] that reports rather than panics.
pub fn try_elaborate(
    sources: &[(String, String)],
    top: &str,
    params: &[(&str, String)],
) -> Result<Design, String> {
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let mut parsed = Vec::new();
    for (name, text) in sources {
        let id = map.add(name.clone(), text).expect("the source fits");
        parsed.push(parse_source(
            &mut map,
            id,
            Dialect::Verilog2005,
            &mut NoIncludes,
            &mut diags,
        ));
    }
    if diags.has_errors() {
        return Err(diags.render(&map));
    }
    let mut options = ElabOptions::new(Dialect::Verilog2005).with_top(top);
    for (name, value) in params {
        options = options.with_param(*name, value.as_str());
    }
    let refs: Vec<_> = parsed.iter().collect();
    let design = elaborate(&refs, &options, &mut diags);
    if diags.has_errors() {
        return Err(diags.render(&map));
    }
    design.ok_or_else(|| format!("{top} produced no design"))
}

/// The range a manifest gives a parameter (`param CHUNK int 4 1..8`).
fn manifest_range(name: &str) -> Option<(u32, u32)> {
    let manifest = fs::read_to_string(root().join(PACKAGE).join("reticle.ip")).ok()?;
    let line = manifest
        .lines()
        .find(|l| l.split_whitespace().nth(1) == Some(name))?;
    let range = line.split_whitespace().nth(4)?;
    let (lo, hi) = range.split_once("..")?;
    Some((lo.parse().ok()?, hi.parse().ok()?))
}

/// The `CHUNK` widths to test, each with its CSR = 1 design: every
/// candidate the manifest's range admits that elaborates. The default
/// width must be among them. `RETICLE_RV32I_SERIAL_CHUNKS` (`4` or
/// `1,4`) narrows the list. The stand-in has no `CHUNK`, so one width
/// is enough there.
pub fn chunks(sources: &[(String, String)]) -> Vec<(u32, Design)> {
    let asked: Option<Vec<u32>> = std::env::var("RETICLE_RV32I_SERIAL_CHUNKS")
        .ok()
        .map(|v| v.split(',').filter_map(|w| w.trim().parse().ok()).collect());
    let range = manifest_range("CHUNK");
    let mut out = Vec::new();
    let mut refused = Vec::new();
    for chunk in CHUNK_CANDIDATES {
        if standin() && chunk != DEFAULT_CHUNK {
            continue;
        }
        if asked.as_ref().is_some_and(|a| !a.contains(&chunk)) {
            continue;
        }
        if range.is_some_and(|(lo, hi)| chunk < lo || chunk > hi) {
            refused.push(format!("{chunk} (outside the manifest's range)"));
            continue;
        }
        match Serial::new(chunk).try_design(sources) {
            Ok(design) => out.push((chunk, design)),
            Err(why) => {
                let first = why.lines().next().unwrap_or("").to_owned();
                refused.push(format!("{chunk} ({first})"));
            }
        }
    }
    let widths: Vec<u32> = out.iter().map(|(c, _)| *c).collect();
    println!("CHUNK widths under test: {widths:?}; not built: {refused:?}");
    if asked.is_none() {
        assert!(
            widths.contains(&DEFAULT_CHUNK),
            "the default CHUNK = {DEFAULT_CHUNK} does not build: {refused:?}"
        );
    }
    out
}

pub fn corpus_dir() -> PathBuf {
    root().join("testdata/ip/rv32i_serial")
}

/// The corpus: name, program, model trace, sorted by name.
pub fn corpus() -> Vec<(String, Program, String)> {
    let dir = corpus_dir();
    let mut names: Vec<String> = fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
        .map(|e| e.expect("a directory entry").path())
        .filter(|p| p.extension().is_some_and(|x| x == "hex"))
        .map(|p| {
            p.file_stem()
                .expect("a name")
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
        .into_iter()
        .map(|name| {
            let program = parse_program(&read_file(&dir.join(format!("{name}.hex"))));
            let trace = read_file(&dir.join(format!("{name}.trace")));
            (name, program, trace)
        })
        .collect()
}

/// Records outside the trap handler, as text without the CSR column and
/// without the handler mark. The handler is everything from `0x40` to
/// `start`, which is where the reset jump goes; `rv32imac`'s test has the
/// same filter for the same layout.
#[derive(Default)]
pub struct OutsideHandler {
    /// Where the reset jump went: the end of the handler.
    start: Option<u32>,
}

impl OutsideHandler {
    /// The line as it is compared, or `None` for one inside the handler.
    pub fn keep(&mut self, line: &str) -> Option<String> {
        let mut fields = line.split(' ');
        let pc = u32::from_str_radix(fields.next().expect("a pc"), 16).expect("hex");
        let _insn = fields.next();
        let npc = u32::from_str_radix(fields.next().expect("a next pc"), 16).expect("hex");
        let start = *self.start.get_or_insert(npc);
        if (0x40..start).contains(&pc) {
            return None;
        }
        let kept: Vec<String> = line
            .split(' ')
            .enumerate()
            .filter(|(i, f)| *i < 4 || !f.starts_with('c'))
            .map(|(i, f)| {
                if i == 3 {
                    let flags = f.replace('I', "");
                    if flags.is_empty() {
                        "-".to_owned()
                    } else {
                        flags
                    }
                } else {
                    f.to_owned()
                }
            })
            .collect();
        Some(kept.join(" "))
    }

    pub fn all<'a>(lines: impl Iterator<Item = &'a str>) -> Vec<String> {
        let mut filter = OutsideHandler::default();
        lines.filter_map(|line| filter.keep(line)).collect()
    }
}
