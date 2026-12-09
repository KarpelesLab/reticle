//! n64-systemtest on the **RTL** processor, in lockstep with the executor.
//!
//! `tests/n64_executor.rs` runs the ROM on the executor, a model, to its
//! verdict. `tests/ip_vr4300.rs` holds the RTL to that model on corpora
//! of a few thousand steps. Neither is the ROM on the RTL. This is, as
//! far as simulation reaches: `ip/cpu/vr4300` with its FPU and its
//! caches on one side, the executor's processor on the other, each with a
//! console of its own (the executor's, twice), both booted the same way
//! and stepped one instruction at a time, and **every step's event
//! compared** — the address, whether it trapped, the register written
//! and its value. The first difference stops the run and is the finding.
//!
//! How the two are made comparable:
//!
//! * **The bus.** The RTL's request/ready bus is answered at once out of
//!   the executor's `Console`, through the same `Bus` trait the
//!   executor's own processor uses: `bus_lo` gives a small load its low
//!   address bits, `bus_size` says which transfer is a doubleword's
//!   second half, and a cache line comes as the run of transfers
//!   `bus_len` announces, each checked to be the next of its run.
//! * **Time.** The console is stepped once for each instruction on both
//!   sides, as `Machine::step` does, and the RTL is built with
//!   `COUNT_ON_STEP`, so Count, Random, the RSP beside the processor and
//!   the video line counter move alike. Nothing here is about clocks.
//! * **The boot.** The RTL cannot be handed registers. So neither side
//!   is: both start at the reset vector and run the same eleven
//!   instructions, served at `1FC0_0000` by a wrapper round the console,
//!   which leave what `Machine::boot_ipl3` leaves — Status, the stack
//!   pointer, the PIF's values in `s4` and `s6` — and jump to the boot
//!   code in DMEM. Count is therefore eleven further on than in the
//!   executor's own run of the ROM; the ROM's default tests do not look.
//!
//! | Test | What it does |
//! |------|--------------|
//! | `the_rtl_runs_n64_systemtest_in_step_with_the_executor` (`#[ignore]`) | the lockstep, for `RETICLE_N64_LOCKSTEP_STEPS` instructions (two million unless said), printing how fast it went and what the ROM had printed |
//! | `the_lockstep_notices_a_difference` (`#[ignore]`) | the same with one bit of the RTL's adder broken, which has to be found within the first thousand steps |
//!
//! Both skip, saying why, without the ROM (`tools/n64_systemtest_fetch.sh`).
//!
//! What it does not catch: what the executor and the RTL share, which is
//! their one reader's reading wherever the ROM's own verdict does not
//! check it; anything past the step it was run to; anything of time.

#![cfg(all(feature = "verilog", feature = "sim"))]

mod n64;

use std::fs;
use std::path::PathBuf;
use std::time::Instant;

use n64::cpu::{Bus, Cpu, Event};
use n64::machine::{Console, Machine};
use reticle::diag::Diagnostics;
use reticle::ir::Design;
use reticle::logic::Logic;
use reticle::sim::NetHandle;
use reticle::sim::compiled::{CompileOptions, CompiledSim};
use reticle::source::SourceMap;
use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};

/// The commit of n64-systemtest `tools/n64_systemtest_fetch.sh` builds.
const SYSTEMTEST_COMMIT: &str = "196f5421173220eb2f63a7a99c64795dc0ea0698";

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn systemtest_rom() -> Option<Vec<u8>> {
    if let Ok(path) = std::env::var("RETICLE_N64_SYSTEMTEST_ROM") {
        return Some(fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}")));
    }
    let cache = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(|home| PathBuf::from(home).join(".cache"))
        })?;
    let path = cache
        .join("reticle/n64-systemtest")
        .join(SYSTEMTEST_COMMIT)
        .join("n64-systemtest.z64");
    match fs::read(&path) {
        Ok(rom) => Some(rom),
        Err(_) => {
            println!(
                "skipping: {} is not there; tools/n64_systemtest_fetch.sh fetches and \
                 builds it, or RETICLE_N64_SYSTEMTEST_ROM names one",
                path.display()
            );
            None
        }
    }
}

/// The package's sources, in the order its manifest lists them.
fn sources() -> Vec<(String, String)> {
    let dir = root().join("ip/cpu/vr4300");
    let manifest = fs::read_to_string(dir.join("reticle.ip")).expect("the manifest");
    manifest
        .lines()
        .filter_map(|l| l.strip_prefix("source "))
        .map(|rel| {
            let path = dir.join(rel.trim());
            let text = fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
                .replace("\r\n", "\n");
            (format!("ip/cpu/vr4300/{}", rel.trim()), text)
        })
        .collect()
}

/// The core as a console builds it but for Count, which follows
/// instructions here as the executor's does.
fn design_from(sources: &[(String, String)]) -> Design {
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let mut files = Vec::new();
    for (path, text) in sources {
        let id = map.add(path.clone(), text).expect("the source fits");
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
        .with_top("vr4300")
        .with_param("COUNT_ON_STEP", "1")
        .with_param("FPU", "1")
        .with_param("CACHE", "1");
    let design = elaborate(&refs, &options, &mut diags);
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    design.expect("a design")
}

/// What stands at the reset vector for both processors: the processor's
/// half of `Machine::boot_ipl3`, as instructions.
const STUB: [u32; 11] = [
    0x3C14_3400, // LUI   s4, 0x3400
    0x4094_6000, // MTC0  s4, Status
    0x3C14_A400, // LUI   s4, 0xA400
    0x3694_0040, // ORI   s4, s4, 0x0040      the boot code, in DMEM
    0x3C1D_A400, // LUI   sp, 0xA400
    0x37BD_1FF0, // ORI   sp, sp, 0x1FF0
    0x2416_003F, // ADDIU s6, zero, 0x3F      the CIC's seed
    0x0280_0008, // JR    s4
    0x2414_0001, // ADDIU s4, zero, 1         the TV type, in the slot
    0,
    0,
];

/// A console with the stub at the reset vector.
struct Booted<'a>(&'a mut Console);

impl Bus for Booted<'_> {
    fn read(&mut self, pa: u32) -> u32 {
        let at = (pa & !3).wrapping_sub(0x1FC0_0000) / 4;
        match STUB.get(at as usize) {
            Some(&word) if pa >= 0x1FC0_0000 => word,
            _ => self.0.read(pa),
        }
    }

    fn write(&mut self, pa: u32, data: u32, be: u8) {
        self.0.write(pa, data, be);
    }

    fn write_second(&mut self, pa: u32, data: u32, be: u8) {
        self.0.write_second(pa, data, be);
    }
}

/// The RTL core, and its side of the bus.
struct Rtl<'d> {
    sim: CompiledSim<'d>,
    bus_addr: NetHandle,
    bus_req: NetHandle,
    bus_we: NetHandle,
    bus_be: NetHandle,
    bus_wdata: NetHandle,
    bus_len: NetHandle,
    bus_size: NetHandle,
    bus_lo: NetHandle,
    bus_ready: NetHandle,
    bus_rdata: NetHandle,
    irq: NetHandle,
    dbg_step: NetHandle,
    dbg_trap: NetHandle,
    dbg_pc: NetHandle,
    dbg_reg: NetHandle,
    dbg_data: NetHandle,
    clocks: u64,
    transfers: u64,
    /// What `bus_len` promised of the next transfer: its address, its
    /// direction and its own count.
    run: Option<(u32, bool, u64)>,
}

impl<'d> Rtl<'d> {
    fn new(design: &'d Design) -> Rtl<'d> {
        let options = CompileOptions {
            zero_init: true,
            ..CompileOptions::default()
        };
        let sim = CompiledSim::new(design, options).unwrap_or_else(|problems| {
            let why: Vec<String> = problems.iter().map(ToString::to_string).collect();
            panic!(
                "the core does not qualify for compiled simulation:\n  {}",
                why.join("\n  ")
            )
        });
        let net = |name: &str| {
            let path = format!("{}.{name}", sim.top_name());
            sim.net(&path)
                .unwrap_or_else(|| panic!("no net `{path}` in the simulation"))
        };
        let (rst_n, nmi, count_tick, ce) = (net("rst_n"), net("nmi"), net("count_tick"), net("ce"));
        let mut rtl = Rtl {
            bus_addr: net("bus_addr"),
            bus_req: net("bus_req"),
            bus_we: net("bus_we"),
            bus_be: net("bus_be"),
            bus_wdata: net("bus_wdata"),
            bus_len: net("bus_len"),
            bus_size: net("bus_size"),
            bus_lo: net("bus_lo"),
            bus_ready: net("bus_ready"),
            bus_rdata: net("bus_rdata"),
            irq: net("irq"),
            dbg_step: net("dbg_step"),
            dbg_trap: net("dbg_trap"),
            dbg_pc: net("dbg_pc"),
            dbg_reg: net("dbg_reg"),
            dbg_data: net("dbg_data"),
            sim,
            clocks: 0,
            transfers: 0,
            run: None,
        };
        for (net, width) in [
            (count_tick, 1),
            (nmi, 1),
            (rtl.bus_ready, 1),
            (rtl.bus_rdata, 32),
            (rtl.irq, 5),
            (rst_n, 1),
        ] {
            rtl.sim.set(net, Logic::from_u64(0, width));
        }
        // The core now has a clock-enable; this harness runs it free.
        rtl.sim.set(ce, Logic::from_u64(1, 1));
        rtl.sim.step();
        rtl.sim.step();
        rtl.sim.set(rst_n, Logic::from_u64(1, 1));
        rtl
    }

    fn get(&mut self, net: NetHandle) -> u64 {
        let value = self.sim.get(net);
        value
            .to_u64()
            .unwrap_or_else(|| panic!("{} holds x: {value}", self.sim.net_name(net)))
    }

    /// Runs the core to the end of its next step, answering its bus out
    /// of `bus` at once, and returns the step.
    fn step<B: Bus>(&mut self, bus: &mut B, irq: u8) -> Event {
        self.sim.set(self.irq, Logic::from_u64(u64::from(irq), 5));
        for _ in 0..4000 {
            if self.get(self.bus_req) == 1 {
                let addr = u32::try_from(self.get(self.bus_addr)).expect("32 bits");
                let writing = self.get(self.bus_we) == 1;
                let len = self.get(self.bus_len);
                if let Some((next, way, left)) = self.run {
                    assert_eq!(
                        (addr, writing, len),
                        (next, way, left),
                        "a run of transfers did not go on as `bus_len` said"
                    );
                }
                self.run = (len != 0).then_some((addr + 4, writing, len.wrapping_sub(1)));
                if writing {
                    let data = u32::try_from(self.get(self.bus_wdata)).expect("32 bits");
                    let be = u8::try_from(self.get(self.bus_be)).expect("four bits");
                    if self.get(self.bus_size) == 3 && addr & 4 != 0 {
                        bus.write_second(addr, data, be);
                    } else {
                        bus.write(addr, data, be);
                    }
                } else {
                    let lo = u32::try_from(self.get(self.bus_lo)).expect("two bits");
                    let data = bus.read(addr | lo);
                    self.sim
                        .set(self.bus_rdata, Logic::from_u64(u64::from(data), 32));
                }
                self.sim.set(self.bus_ready, Logic::from_u64(1, 1));
                self.transfers += 1;
            } else {
                assert!(self.run.is_none(), "the request dropped inside a run");
                self.sim.set(self.bus_ready, Logic::from_u64(0, 1));
            }
            let event = (self.get(self.dbg_step) == 1).then(|| Event {
                trap: self.get(self.dbg_trap) == 1,
                pc: self.get(self.dbg_pc),
                reg: self.get(self.dbg_reg),
                value: self.get(self.dbg_data),
            });
            self.sim.step();
            self.clocks += 1;
            if let Some(event) = event {
                return event;
            }
        }
        panic!("the core completed no step in 4000 clocks");
    }
}

/// What a lockstep run came to.
struct Outcome {
    /// Steps on which the two agreed.
    agreed: u64,
    /// The first on which they did not: the executor's event, the RTL's.
    differed: Option<(Event, Event)>,
    /// The last events before that, the executor's.
    trail: Vec<Event>,
    clocks: u64,
    transfers: u64,
    seconds: f64,
    /// What the ROM had printed, on the executor's side and the RTL's.
    text: (String, String),
}

/// Runs the ROM on both for `limit` steps, or to the first difference.
fn lockstep(design: &Design, rom: &[u8], limit: u64) -> Outcome {
    let mut model = Machine::new(rom);
    model.boot_devices();
    let mut cpu = Cpu::new();
    cpu.fpu = true;
    cpu.cache = true;
    let mut other = Machine::new(rom);
    other.boot_devices();
    let mut rtl = Rtl::new(design);

    let started = Instant::now();
    let mut trail: Vec<Event> = Vec::new();
    let mut differed = None;
    let mut agreed = 0;
    while agreed < limit {
        cpu.irq = model.bus.irq();
        let want = cpu.step(&mut Booted(&mut model.bus));
        model.bus.tick();

        let irq = other.bus.irq();
        let got = rtl.step(&mut Booted(&mut other.bus), irq);
        other.bus.tick();

        if want != got {
            differed = Some((want, got));
            break;
        }
        if trail.len() == 12 {
            trail.remove(0);
        }
        trail.push(want);
        agreed += 1;
    }
    Outcome {
        agreed,
        differed,
        trail,
        clocks: rtl.clocks,
        transfers: rtl.transfers,
        seconds: started.elapsed().as_secs_f64(),
        text: (model.text(), other.text()),
    }
}

/// The ROM on the RTL, in step with the executor, for as far as it is
/// asked to go. Every step's event is compared; the first difference
/// fails the test with the step, both events and the dozen before.
///
/// It also prints, and does not assert, how fast the simulation went,
/// from which how far an hour reaches follows.
///
/// What it would not catch is in this file's header. And a run that
/// ends without a difference has shown agreement up to that step and
/// nothing about the ROM's verdict, which is 289 million steps in.
#[test]
#[ignore = "minutes to hours: the ROM on the RTL, by RETICLE_N64_LOCKSTEP_STEPS"]
fn the_rtl_runs_n64_systemtest_in_step_with_the_executor() {
    let Some(rom) = systemtest_rom() else { return };
    let limit = std::env::var("RETICLE_N64_LOCKSTEP_STEPS")
        .ok()
        .map_or(2_000_000, |s| {
            s.parse()
                .unwrap_or_else(|e| panic!("RETICLE_N64_LOCKSTEP_STEPS: {e}"))
        });
    let design = design_from(&sources());
    let out = lockstep(&design, &rom, limit);
    #[allow(clippy::cast_precision_loss, reason = "rates to print")]
    let (steps, clocks) = (out.agreed as f64, out.clocks as f64);
    println!(
        "{} steps agreed in {:.1} s: {:.0} steps and {:.0} clocks a second, {:.2} clocks a step, \
         {} bus transfers (printed, not asserted)",
        out.agreed,
        out.seconds,
        steps / out.seconds,
        clocks / out.seconds,
        clocks / steps.max(1.0),
        out.transfers
    );
    println!(
        "the ROM had printed {} bytes; the last of them: {:?}",
        out.text.0.len(),
        out.text.0.lines().last().unwrap_or_default()
    );
    assert_eq!(
        out.text.0, out.text.1,
        "the two consoles printed differently"
    );
    if let Some((want, got)) = out.differed {
        let trail: Vec<String> = out.trail.iter().map(|e| format!("{e:x?}")).collect();
        panic!(
            "step {} differs:\n  the executor: {want:x?}\n  the RTL:      {got:x?}\n  after:\n    {}",
            out.agreed,
            trail.join("\n    ")
        );
    }
}

/// A lockstep that cannot fail proves nothing: the RTL's adder loses its
/// carry into bit 8 and the comparison has to say so, early.
#[test]
#[ignore = "needs the ROM, and a minute"]
fn the_lockstep_notices_a_difference() {
    let Some(rom) = systemtest_rom() else { return };
    let mut sources = sources();
    let (find, replace) = (
        "wire [64:0] sum65 = {1'b0, a} + {1'b0, addb} + {64'd0, d_sub};",
        "wire [64:0] sum65 = ({1'b0, a} + {1'b0, addb} + {64'd0, d_sub}) & ~65'h100;",
    );
    let mut found = 0;
    for (_, text) in &mut sources {
        found += text.matches(find).count();
        *text = text.replace(find, replace);
    }
    assert_eq!(found, 1, "the adder's text is in the RTL {found} times");
    let design = design_from(&sources);
    let out = lockstep(&design, &rom, 100_000);
    let Some((want, got)) = out.differed else {
        panic!("a core whose adder drops a bit ran 100 000 steps of the ROM unnoticed");
    };
    println!(
        "noticed at step {}: the executor {want:x?}, the RTL {got:x?}",
        out.agreed
    );
}

/// Where the ROM is, by steps: the executor alone, booted by the stub as
/// the lockstep boots it, run to the ROM's last line, with the step at
/// which each test was announced. It prints the first test to begin
/// after every ten million steps — a map for choosing how far a lockstep
/// run has to go — and, with `RETICLE_N64_LOCKSTEP_MAP` naming a file,
/// writes every line there with its step.
///
/// It asserts that the stub's boot does not change the verdict: the same
/// count of failures as `tests/n64_executor.rs` pins for
/// `Machine::boot_ipl3`.
#[test]
#[ignore = "needs the ROM, and a quarter of a minute"]
fn where_the_roms_tests_begin() {
    let Some(rom) = systemtest_rom() else { return };
    let mut m = Machine::new(&rom);
    m.boot_devices();
    let mut cpu = Cpu::new();
    cpu.fpu = true;
    cpu.cache = true;
    let mut map: Vec<(u64, String)> = Vec::new();
    let (mut seen, mut lines) = (0, 0);
    let mut steps = 0u64;
    while steps < 400_000_000 {
        cpu.irq = m.bus.irq();
        cpu.step(&mut Booted(&mut m.bus));
        m.bus.tick();
        steps += 1;
        if m.text_len() != seen {
            seen = m.text_len();
            let text = m.text();
            let all: Vec<&str> = text.lines().collect();
            let whole = if text.ends_with('\n') {
                all.len()
            } else {
                all.len() - 1
            };
            for line in &all[lines..whole] {
                map.push((steps, (*line).to_owned()));
            }
            lines = whole;
            if text.contains("Finished in") && text.ends_with('\n') {
                break;
            }
        }
    }
    let last = map.last().expect("the ROM printed something");
    assert!(
        last.1.contains("Failed 0 of 3721"),
        "booted by the stub the ROM ends differently: {:?} at step {}",
        last.1,
        last.0
    );
    println!(
        "{} lines; the last at step {}: {}",
        map.len(),
        last.0,
        last.1
    );
    let mut next = 0;
    for (step, line) in &map {
        if *step >= next {
            println!("{step:>11}  {line}");
            next = (step / 10_000_000 + 1) * 10_000_000;
        }
    }
    if let Ok(path) = std::env::var("RETICLE_N64_LOCKSTEP_MAP") {
        let out: String = map.iter().map(|(s, l)| format!("{s} {l}\n")).collect();
        fs::write(&path, out).unwrap_or_else(|e| panic!("{path}: {e}"));
    }
}
