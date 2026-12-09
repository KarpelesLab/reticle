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
    Bench, DEV_HALT, DEV_IRQ, Program, Record, Rng, TraceText, Watch, elaborate_sources,
    first_difference, parse_program, python, read_file, root, scratch,
};

use std::cell::RefCell;
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;

use reticle::diag::Diagnostics;
use reticle::ir::Design;
use reticle::sim::NetHandle;
use reticle::sim::compiled::CompiledSim;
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

// ---------------------------------------------------------------------------
// The register RAM: a read and a write of one address in one clock
// ---------------------------------------------------------------------------

/// The nets of `rv32i_serial` that are its register RAM's ports, by their
/// path below the top level. One list, so that a rename in the core is
/// one edit here.
///
/// The RAM is read on the clock edge, a port's address presented in the
/// cycle before, and written on the edge: `rf[rf_wa] <= rf_wd` when
/// `rf_we`, `ra_q <= rf[rf_ra]`, `rb_q <= rf[rf_rb]`. A read enable, if a
/// port gets one, goes in its third field; with none, the port reads
/// every clock.
pub const RAM_PORTS: RamPorts = RamPorts {
    write_enable: "rf_we",
    write_addr: "rf_wa",
    reads: [("rf_ra", "ra_q", None), ("rf_rb", "rb_q", None)],
    pc: "dbg_pc",
};

/// The collisions the core is known to make on a value it does not use:
/// each a name and the nets (below the top level) that must all have
/// the given values in that clock, as narrowly as the core's nets allow.
/// A collision that matches none of these fails the test. An entry whose
/// net is renamed or gone matches nothing, so its collisions fail too and
/// say so; one the core stops making is simply never matched, and should
/// go (`the_register_ram_is_never_read_where_it_is_written` prints the
/// count of each).
///
/// Every one is a read whose value the clock after does not look at,
/// which the checker's `poison` confirms on each run: it replaces what
/// the port read with its complement and the trace still has to match.
pub const RAM_ALLOWED: [(&str, &[(&str, u64)]); 4] = [
    // An SLT's (SLTI's, SLTU's, SLTIU's) one-bit result is known only
    // after the last chunk, so bit 0 is written in the clock after the
    // pass (the README: "bit 0 is written in the clock after, when the
    // write port is idle"). That clock is the next FETCH, whose read
    // ports still present the SLT's rs1 and rs2 at chunk 0: with rd = rs1
    // or rd = rs2 (for SLTI, the rs2 field is immediate bits) that is the
    // row being written. FETCH uses neither port.
    (
        "an SLT's deferred bit 0, in the FETCH after it",
        &[("slt_pend", 1), ("st_fetch", 1)],
    ),
    // The same, when an interrupt is taken at the end of that SLT: the
    // clock is TRAP1's prime instead. An interrupt's TRAP1 writes mtval
    // with zero and uses neither port either. (The case the core's author
    // named.)
    (
        "an SLT's deferred bit 0, in an interrupt's first TRAP1 clock",
        &[("slt_pend", 1), ("st_trap1", 1)],
    ),
    // A shift whose source chunk index runs past the end of the register
    // reads a wrapped address, which for a register shifted into itself
    // can be the chunk being written; `sh_oor` marks the read, and the
    // clock after replaces its value with the fill (`oor_q`).
    (
        "a shift reading past the end of its source, whose value it replaces with the fill",
        &[("shift_pass", 1), ("sh_oor", 1)],
    ),
    // LOAD writes a load's (or a CSR's old) value into rd from the data
    // register, while the read ports present whatever rs1, rs2 and the
    // step index give; nothing in LOAD reads either port.
    (
        "a LOAD pass, which uses neither read port",
        &[("st_load", 1)],
    ),
];

/// See [`RAM_PORTS`].
pub struct RamPorts {
    pub write_enable: &'static str,
    pub write_addr: &'static str,
    /// Each read port: its address, the register its data lands in, and
    /// its enable if it has one.
    pub reads: [(&'static str, &'static str, Option<&'static str>); 2],
    /// What a report gives as the pc: the address of the instruction
    /// that last retired or trapped.
    pub pc: &'static str,
}

/// One clock in which a port read the address the write port wrote.
#[derive(Clone, Debug)]
pub struct Collision {
    /// The clock edge it happened on.
    pub cycle: u64,
    pub pc: u32,
    /// Which read port, by its address net.
    pub port: &'static str,
    /// The RAM address, the same on both ports.
    pub addr: u64,
    /// The allow-list entry it matched, if any.
    pub allowed: Option<&'static str>,
}

/// What [`RamCollisions`] found, shared with the test that installed it.
pub type Collisions = Rc<RefCell<Vec<Collision>>>;

/// An allow-list entry's nets, each with the value it must have.
type Terms = Vec<(NetHandle, u64)>;

/// A [`Watch`] that finds, every clock, a read port presenting the
/// address the write port is writing.
///
/// Which value such a read returns is the RAM's choice — this simulator
/// returns the old one, and a block RAM may return the old, the new, or
/// neither, by its family and mode — so the core may only do it where it
/// does not use the value. With `poison` set the checker makes sure of
/// that: after each such edge it replaces what the port read with its
/// complement, so a core that uses the value disagrees with the model and
/// the trace comparison fails.
///
/// **What this catches**: every read-during-write of one address in the
/// register RAM, at any `CHUNK`, reported by clock, pc and address; with
/// poison, any use of what such a read returned. **What it does not**: a
/// read that returns the wrong row for another reason (the trace
/// comparison's business), or a collision in a clock no program reaches.
pub struct RamCollisions {
    we: NetHandle,
    wa: NetHandle,
    reads: Vec<(&'static str, NetHandle, NetHandle, Option<NetHandle>)>,
    pc: NetHandle,
    /// `RAM_ALLOWED` with its nets found; an entry with a net missing
    /// has `None` and matches nothing.
    allowed: Vec<(&'static str, Option<Terms>)>,
    poison: bool,
    /// Read-data registers to poison after this edge.
    hit: Vec<NetHandle>,
    pub found: Collisions,
}

fn value(sim: &mut CompiledSim<'_>, net: NetHandle) -> u64 {
    sim.get(net).to_u64().expect("two-state")
}

impl RamCollisions {
    /// Installs the checker on a bench, or says which net is not there.
    pub fn install(bench: &mut Bench<'_>, poison: bool) -> Result<Collisions, String> {
        let sim = bench.sim();
        let top = sim.top_name().to_owned();
        let net = |name: &str| {
            sim.net(&format!("{top}.{name}"))
                .ok_or_else(|| format!("no net {top}.{name} (RAM_PORTS names the RAM's ports)"))
        };
        let mut reads = Vec::new();
        for (addr, data, enable) in RAM_PORTS.reads {
            let enable = enable.map(&net).transpose()?;
            reads.push((addr, net(addr)?, net(data)?, enable));
        }
        let found: Collisions = Rc::default();
        let checker = RamCollisions {
            we: net(RAM_PORTS.write_enable)?,
            wa: net(RAM_PORTS.write_addr)?,
            reads,
            pc: net(RAM_PORTS.pc)?,
            allowed: RAM_ALLOWED
                .iter()
                .map(|&(why, terms)| {
                    let found: Result<Vec<_>, _> =
                        terms.iter().map(|&(n, v)| net(n).map(|h| (h, v))).collect();
                    (why, found.ok())
                })
                .collect(),
            poison,
            hit: Vec::new(),
            found: Rc::clone(&found),
        };
        bench.watch = Some(Box::new(checker));
        Ok(found)
    }

    /// The entry of [`RAM_ALLOWED`] this clock matches, if any.
    fn allowed(&self, sim: &mut CompiledSim<'_>) -> Option<&'static str> {
        self.allowed.iter().find_map(|(why, terms)| {
            let terms = terms.as_ref()?;
            terms
                .iter()
                .all(|&(net, want)| value(sim, net) == want)
                .then_some(*why)
        })
    }
}

impl<'d> Watch<'d> for RamCollisions {
    fn before_edge(&mut self, sim: &mut CompiledSim<'d>, cycle: u64) {
        self.hit.clear();
        if value(sim, self.we) == 0 {
            return;
        }
        let wa = value(sim, self.wa);
        let mut hit = Vec::new();
        for &(port, addr, data, enable) in &self.reads {
            if enable.is_some_and(|e| value(sim, e) == 0) || value(sim, addr) != wa {
                continue;
            }
            let allowed = self.allowed(sim);
            let pc = u32::try_from(value(sim, self.pc)).expect("thirty-two bits");
            self.found.borrow_mut().push(Collision {
                cycle,
                pc,
                port,
                addr: wa,
                allowed,
            });
            hit.push(data);
        }
        self.hit = hit;
    }

    fn after_edge(&mut self, sim: &mut CompiledSim<'d>, _cycle: u64) {
        if !self.poison {
            return;
        }
        for &data in &self.hit {
            let poisoned = sim.get(data).not();
            sim.set(data, poisoned);
        }
    }
}
