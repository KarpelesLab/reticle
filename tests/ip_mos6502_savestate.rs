//! `ip/cpu/mos6502`: the save-state port, driven alone against a toy
//! RAM a cycle at a time.
//!
//! The core gained three ports — `ss_o`, `ss_i`, `ss_we` — that read out
//! and load back every functional flip-flop of the processor: the
//! architectural registers (A, X, Y, S, the six flag flops and PC), the
//! microarchitectural state (the opcode latch, the address and data
//! scratch, the `st` cycle sequencer, the interrupt bookkeeping and the
//! `op_pc` of the instruction in flight) and the retirement-trace
//! registers. There is no memory inside the core, so the RAM the core
//! runs against is the harness's, not the save-state's.
//!
//! | Test | What it shows |
//! |------|---------------|
//! | `a_saved_state_restores_and_the_core_retraces_itself` | a mid-flight snapshot, taken while a small program is partway through an instruction, reloads and the core steps on bit-for-bit as it did the first time |
//!
//! What the round-trip test covers, and what it does not, is set out at
//! the test itself.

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

const SOURCE: &str = "ip/cpu/mos6502/rtl/mos6502.v";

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
    let options = ElabOptions::new(Dialect::Verilog2005).with_top("mos6502");
    let design = elaborate(&[&parsed], &options, &mut diags);
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    design.expect("mos6502 elaborates")
}

/// A hand-assembled program that keeps every part of the core busy: the
/// accumulator and its flags through ADC, both index registers, the
/// stack through PHA/PLA and a JSR/RTS, and a load and a store to RAM.
/// The core runs it forever from `$0400`; the vectors below point reset
/// at it.
///
///   $0400  A9 00      LDA #$00
///   $0402  A2 05      LDX #$05
///   $0404  A0 03      LDY #$03
///   $0406  18         CLC          ; loop:
///   $0407  69 07      ADC #$07
///   $0409  E8         INX
///   $040A  88         DEY
///   $040B  48         PHA
///   $040C  68         PLA
///   $040D  8D 00 03   STA $0300
///   $0410  AD 00 03   LDA $0300
///   $0413  20 20 04   JSR sub
///   $0416  4C 06 04   JMP loop
///   $0420  EA         NOP          ; sub:
///   $0421  CA         DEX
///   $0422  60         RTS
const PROGRAM: &[(u16, &[u8])] = &[
    (0x0400, &[0xA9, 0x00]),
    (0x0402, &[0xA2, 0x05]),
    (0x0404, &[0xA0, 0x03]),
    (0x0406, &[0x18]),
    (0x0407, &[0x69, 0x07]),
    (0x0409, &[0xE8]),
    (0x040A, &[0x88]),
    (0x040B, &[0x48]),
    (0x040C, &[0x68]),
    (0x040D, &[0x8D, 0x00, 0x03]),
    (0x0410, &[0xAD, 0x00, 0x03]),
    (0x0413, &[0x20, 0x20, 0x04]),
    (0x0416, &[0x4C, 0x06, 0x04]),
    (0x0420, &[0xEA]),
    (0x0421, &[0xCA]),
    (0x0422, &[0x60]),
    // Reset vector -> $0400. NMI and IRQ are never raised here, but the
    // part reads all three, so give them an address too.
    (0xFFFA, &[0x00, 0x04]),
    (0xFFFC, &[0x00, 0x04]),
    (0xFFFE, &[0x00, 0x04]),
];

/// The core wired to a flat 64 KiB RAM, one bus access a clock.
struct Cpu<'d> {
    sim: CompiledSim<'d>,
    addr: NetHandle,
    dout: NetHandle,
    din: NetHandle,
    we: NetHandle,
    ready: NetHandle,
    halt: NetHandle,
    ss_o: NetHandle,
    ss_i: NetHandle,
    ss_we: NetHandle,
    /// The memory the core reads and writes. External to the core, so it
    /// is snapshotted alongside `ss_o` to make a replay deterministic.
    ram: Vec<u8>,
}

impl<'d> Cpu<'d> {
    fn boot(design: &'d Design) -> Cpu<'d> {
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
                "mos6502 is not eligible for the compiled simulator:\n  {}",
                why.join("\n  ")
            )
        });
        let net = |name: &str| {
            sim.net(&format!("mos6502.{name}"))
                .unwrap_or_else(|| panic!("no net `{name}`"))
        };
        let (rst_n, irq, nmi) = (net("rst_n"), net("irq"), net("nmi"));
        let mut ram = vec![0u8; 0x1_0000];
        for (base, bytes) in PROGRAM {
            for (i, b) in bytes.iter().enumerate() {
                ram[usize::from(*base) + i] = *b;
            }
        }
        let mut cpu = Cpu {
            addr: net("addr"),
            dout: net("dout"),
            din: net("din"),
            we: net("we"),
            ready: net("ready"),
            halt: net("halt"),
            ss_o: net("ss_o"),
            ss_i: net("ss_i"),
            ss_we: net("ss_we"),
            sim,
            ram,
        };
        for (net, width) in [(irq, 1), (nmi, 1), (cpu.halt, 1), (rst_n, 1)] {
            cpu.sim.set(net, Logic::from_u64(0, width));
        }
        cpu.sim.set(cpu.din, Logic::from_u64(0, 8));
        cpu.sim.set(cpu.ready, Logic::from_u64(1, 1));
        // Two edges with reset asserted, then release it.
        cpu.sim.step();
        cpu.sim.step();
        cpu.sim.set(rst_n, Logic::from_u64(1, 1));
        cpu
    }

    fn get(&mut self, net: NetHandle) -> u64 {
        self.sim.get(net).to_u64().expect("two-state")
    }

    /// One bus cycle: serve the current address, then clock. On a write
    /// the core drives `dout`; on a read the memory drives `din`. Neither
    /// `addr` nor `we` depends on `din` (the core's own comment says so),
    /// so settling the data after the address is safe.
    fn tick(&mut self) {
        let a = usize::try_from(self.get(self.addr)).expect("16-bit address");
        if self.get(self.we) == 1 {
            let d = u8::try_from(self.get(self.dout)).expect("byte");
            self.ram[a] = d;
        }
        self.sim
            .set(self.din, Logic::from_u64(u64::from(self.ram[a]), 8));
        self.sim.set(self.ready, Logic::from_u64(1, 1));
        self.sim.set(self.halt, Logic::from_u64(0, 1));
        self.sim.step();
    }

    fn run(&mut self, cycles: u64) {
        for _ in 0..cycles {
            self.tick();
        }
    }

    /// The whole functional state of the core, as the `ss_o` port.
    fn state(&mut self) -> Logic {
        self.sim.get(self.ss_o)
    }

    /// Loads a previously captured state, the core paused. The core has
    /// no clock enable, so it is stalled by holding `ready` low (and
    /// `halt` low): with `go` low nothing in the functional path moves,
    /// and the `ss_we` branch loads every register ahead of it. The
    /// harness's RAM, being external to the core, is restored too.
    fn restore(&mut self, snapshot: &Logic, ram: &[u8]) {
        self.ram.copy_from_slice(ram);
        self.sim.set(self.ss_i, snapshot.clone());
        self.sim.set(self.ss_we, Logic::from_u64(1, 1));
        self.sim.set(self.ready, Logic::from_u64(0, 1));
        self.sim.set(self.halt, Logic::from_u64(0, 1));
        self.sim.step();
        self.sim.set(self.ss_we, Logic::from_u64(0, 1));
        self.sim.set(self.ready, Logic::from_u64(1, 1));
    }
}

/// Save the core mid-flight, run on, restore the save, and run the same
/// cycles again: the state `ss_o` must retrace itself exactly.
///
/// This checks that every bit named in `ss_o`/`ss_i` is both captured and
/// reloaded, and that the capture and restore concatenations pack
/// identically — a dropped or mis-ordered bit shows as a divergence on
/// one of the compared cycles, because the restored state would evolve
/// differently from the ground run. Running the continuation as ordinary
/// program execution (no injected interrupts, a fixed RAM) is what makes
/// it sharp: PC, the `st` sequencer, the scratch registers, the stack
/// pointer and the flags all keep changing every few cycles, so one wrong
/// bit diverges quickly.
///
/// It would NOT catch a true flip-flop left out of `ss_o` entirely unless
/// that flop feeds one that is in it; the state inventory was built
/// against the RTL's full list of `<=` targets for exactly that reason.
/// It also would not catch a save-state defect that only shows under an
/// interrupt or a bus stall, since the replay window takes neither — the
/// restore itself, though, is performed with the core stalled on `ready`,
/// so it does exercise the "paused load" path.
#[test]
fn a_saved_state_restores_and_the_core_retraces_itself() {
    let design = design();
    let mut cpu = Cpu::boot(&design);

    // Let the reset sequence finish and the loop turn over many times, so
    // the snapshot lands deep in a running program rather than at a clean
    // instruction boundary from reset.
    cpu.run(517);

    let snapshot = cpu.state();
    let ram_snapshot = cpu.ram.clone();

    // The snapshot must differ from the core's reset state, or a restore
    // that did nothing but reset would pass the test vacuously.
    let reset_state = Cpu::boot(&design).state();
    assert_ne!(
        snapshot, reset_state,
        "setup left the core at its reset state; the round-trip would be vacuous"
    );

    // Ground truth: the state each cycle for a while from the save point.
    const WINDOW: u64 = 1500;
    let ground: Vec<Logic> = (0..WINDOW)
        .map(|_| {
            cpu.tick();
            cpu.state()
        })
        .collect();

    // Restore the save (state and the RAM it ran against) and replay.
    cpu.restore(&snapshot, &ram_snapshot);
    assert_eq!(
        cpu.state(),
        snapshot,
        "restore did not reproduce the saved state"
    );
    let replay: Vec<Logic> = (0..WINDOW)
        .map(|_| {
            cpu.tick();
            cpu.state()
        })
        .collect();

    assert_eq!(
        ground, replay,
        "the restored core did not retrace its state"
    );
}
