//! The RTL console of `examples/n64` in lockstep with the executor of
//! `tests/n64`: one program, two machines, and every step compared.
//!
//! The RTL console is simulated as `tests/n64_console.rs` simulates it
//! and its processor's `dbg_*` port is recorded: for every instruction
//! retired or exception taken, the address, the register written and
//! the value. The executor is given the same cartridge and booted into
//! the state the RTL's boot stub is supposed to leave, and its events
//! are compared with the RTL's from the first instruction after the
//! stub, one for one.
//!
//! **Time is the one thing the two do not share**, and the comparison
//! says exactly how it lets that through. The executor's DMAs take no
//! time and its PI write latch a fixed number of steps; the RTL's take
//! as long as an SDRAM takes. So a program that polls a status register
//! reads `busy` a different number of times on each. The rule: **when
//! both are at the same instruction writing the same register and the
//! values differ, the executor is given the RTL's value and the event
//! is recorded as a *patch***, with the instruction and, for a load,
//! the address it read. Nothing else is forgiven: a different address,
//! a different register, a trap on one side only, ends the run as a
//! divergence. A patch could hide a load that returned wrong data —
//! and did: a run of n64-systemtest whose every event agreed hid 41 of
//! the ROM's own failures this way, two faults of `n64_pi` (`docs/n64.md`,
//! section 7). So **a patch is time only if it reads time**: `mfc0` of
//! Count or Random, or a load through an unmapped segment from one of
//! the status registers [`TIMED`] lists. Every test fails on any other
//! patch, an instruction the check could not read included, and the
//! ROM's run also fails on any test the ROM reports failed in the RTL's
//! text, which is a witness no patch can hide.
//!
//! | Test | What it proves |
//! |------|----------------|
//! | `a_small_program_runs_the_same_on_both`, and `…_without_caches` | that the check can fail: the same trace with one load made wrong by a bit is a patch that is not time, at that load. And a program of arithmetic, loads and stores of every size, a multiply and a divide, six stores made runs by MI's repeat mode through the uncached segment, an exception and its return, halfwords and bytes off the cartridge from each half of a word, a doubleword stored to the RSP's memory, a PI DMA and text through IS-Viewer: every event equal but for patched reads of PI_STATUS; then every word of RDRAM and the text |
//! | `the_boot_stub_leaves_what_the_executor_starts_from` | both boot paths: the general registers the stub leaves against the executor's after `boot_direct` and `boot_ipl3`, and for the second the 4 KiB of DMEM and the PIF RAM's seed |
//! | `n64_systemtest_boots_in_lockstep` (`#[ignore]`) | the fetched ROM's own boot code and then its tests, from `A400_0040`, on both, for as many clocks as it is given: no divergence, no patch that is not time (the run stops at the first), and no test the ROM reports failed on the RTL; prints how far it got and every patch with its two values |
//!
//! **What these would not catch.** Anything the programs do not do;
//! anything both machines get wrong, and for the processor that is a
//! real possibility, since the executor and the RTL were both written
//! from one Python model. What is independent here is the *console*:
//! the executor's memory map and this RTL's were written by different
//! authors on different branches from the same public documents, and
//! had never been compared before this file.
//!
//! **The two are the same machine as to caches.** The console's
//! processor has its two by default and so has the executor's
//! (`Machine::new` sets `cpu.cache`); the small program is also run on
//! the console built without them against the executor with them
//! switched off. What is compared of RDRAM is then memory as it is on
//! each: a store still in the data cache is in neither.

#![cfg(all(feature = "verilog", feature = "sim"))]

mod n64;
mod n64_asm;
mod n64_bench;
mod sdram_model;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::OnceLock;

use reticle::ir::Design;

use n64::cpu::Bus;
use n64::machine::Machine;
use n64_asm::{Image, assemble};
use n64_bench::{
    Console, ENTRY, PRELUDE, Setup, Step, boot_stub, core_design, core_design_with, rom_image,
    sdram_design,
};

fn design() -> &'static Design {
    static DESIGN: OnceLock<Design> = OnceLock::new();
    DESIGN.get_or_init(|| core_design(true))
}

/// The console whose processor has no caches.
fn design_uncached() -> &'static Design {
    static DESIGN: OnceLock<Design> = OnceLock::new();
    DESIGN.get_or_init(|| core_design_with(true, false))
}

fn sdram() -> &'static Design {
    static DESIGN: OnceLock<Design> = OnceLock::new();
    DESIGN.get_or_init(sdram_design)
}

fn example() -> bool {
    let here = n64_bench::root()
        .join("examples/n64/reticle.proj")
        .is_file();
    if !here {
        println!("skipping: examples/n64 is not in this copy of the crate");
    }
    here
}

/// A 32-bit address as the processor's 64-bit one.
fn sext(addr: u32) -> u64 {
    u64::from(addr)
        | if addr >> 31 == 1 {
            0xFFFF_FFFF_0000_0000
        } else {
            0
        }
}

/// An executor value given the RTL's: where, the instruction, and for a
/// load the address it read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Patch {
    pc: u64,
    insn: u32,
    /// The effective address of a load, zero for anything else.
    addr: u32,
}

/// How a comparison ended.
struct Outcome {
    /// Events that agreed, patched ones included.
    agreed: usize,
    /// Each distinct patch and how often it was applied.
    patches: BTreeMap<Patch, u64>,
    /// Each distinct patch's first values: the executor's, and the RTL's
    /// it was given. A patch that is not time shows here as a value of
    /// the machine's, not of the clock's.
    first: BTreeMap<Patch, (u64, u64)>,
    /// The first event that could not be reconciled, as text.
    divergence: Option<String>,
}

impl Outcome {
    fn new() -> Outcome {
        Outcome {
            agreed: 0,
            patches: BTreeMap::new(),
            first: BTreeMap::new(),
            divergence: None,
        }
    }

    /// The patches that are not time, with their first two values.
    fn untimely(&self) -> Vec<(Patch, u64, (u64, u64))> {
        self.patches
            .iter()
            .filter(|(p, _)| !p.is_time())
            .map(|(p, n)| (*p, *n, self.first[p]))
            .collect()
    }
}

/// Registers whose value is how long something took, by physical
/// address: a status bit polled while a transfer or a command runs, a
/// counter of lines or of words left. Two machines that agree on every
/// value of the program read different ones here only because their
/// clocks differ. Nothing else on the bus is such a register.
const TIMED: &[(u32, &str)] = &[
    (0x0404_0010, "SP_STATUS"),
    (0x0404_0014, "SP_DMA_FULL"),
    (0x0404_0018, "SP_DMA_BUSY"),
    (0x0410_0008, "DPC_CURRENT"),
    (0x0410_000C, "DPC_STATUS"),
    (0x0410_0010, "DPC_CLOCK"),
    (0x0410_0014, "DPC_BUFBUSY"),
    (0x0410_0018, "DPC_PIPEBUSY"),
    (0x0430_0008, "MI_INTR"),
    (0x0440_0010, "VI_V_CURRENT"),
    (0x0450_0004, "AI_LENGTH"),
    (0x0450_000C, "AI_STATUS"),
    (0x0460_0010, "PI_STATUS"),
    (0x0480_0018, "SI_STATUS"),
];

impl Patch {
    /// Whether this patch is a reading of time: `mfc0` of Count or
    /// Random, which count steps on the executor and clocks on the RTL,
    /// or a load from one of [`TIMED`] through an unmapped segment.
    /// Anything else given the RTL's value hides a difference of the
    /// machine's, and an instruction the check could not read is
    /// anything else.
    fn is_time(&self) -> bool {
        let op = self.insn >> 26;
        if op == 0x10 && self.insn >> 21 & 31 == 0 {
            return matches!(self.insn >> 11 & 31, 1 | 9);
        }
        let load = matches!(op, 0x20..=0x27 | 0x37);
        let unmapped = (0x8000_0000..0xC000_0000).contains(&self.addr);
        load && unmapped && TIMED.iter().any(|&(a, _)| a == self.addr & 0x1FFF_FFFF)
    }
}

/// Steps the executor once for each RTL event and compares. `rom` is
/// the cartridge both were given, which is where the instruction of a
/// patch is read when the program runs from it: reading it through the
/// executor's bus would disturb the PI's latch of a written word.
fn lockstep(m: &mut Machine, rom: &[u8], rtl: &[Step]) -> Outcome {
    let mut out = Outcome::new();
    for (i, want) in rtl.iter().enumerate() {
        let pc = m.cpu.pc;
        // The instruction about to run, for the record of a patch. Only
        // the unmapped segments are looked into: RDRAM and the RSP's
        // memory through the bus, where a read changes nothing, and the
        // cartridge in the image. Anywhere else it stays zero, which no
        // patch counts as time.
        let pa = (pc & 0x1FFF_FFFF) as u32;
        let direct = pc >> 30 & 3 == 2;
        let cart = pa.checked_sub(0x1000_0000).map(|o| o as usize);
        let insn = if !direct {
            0
        } else if pa < 0x0080_0000 || (0x0400_0000..0x0400_2000).contains(&pa) {
            m.bus.read(pa)
        } else if let Some(word) = cart.and_then(|o| rom.get(o..o + 4)) {
            u32::from_be_bytes(word.try_into().expect("4 bytes"))
        } else {
            0
        };
        let base = m.cpu.gpr[(insn >> 21 & 31) as usize];
        let got = m.step();
        let same_place = got.trap == want.trap && got.pc == want.pc && got.reg == want.reg;
        if same_place && got.value == want.value {
            out.agreed += 1;
            continue;
        }
        if same_place && !got.trap && got.reg != 0 {
            // Same instruction, same register, another value: time.
            m.cpu.gpr[usize::try_from(got.reg).expect("a register")] = want.value;
            let load = matches!(insn >> 26, 0x20..=0x27 | 0x37);
            let addr = if load {
                {
                    let offset = i64::from(i16::from_be_bytes([
                        (insn >> 8 & 0xFF) as u8,
                        (insn & 0xFF) as u8,
                    ]));
                    u32::try_from(base.wrapping_add(offset.cast_unsigned()) & 0xFFFF_FFFF)
                        .expect("32 bits")
                }
            } else {
                0
            };
            let patch = Patch { pc, insn, addr };
            *out.patches.entry(patch).or_insert(0) += 1;
            out.first.entry(patch).or_insert((got.value, want.value));
            out.agreed += 1;
            continue;
        }
        out.divergence = Some(format!(
            "event {i}: the RTL {} at {:#018x} writing r{} = {:#018x}; the executor {} at \
             {:#018x} writing r{} = {:#018x} (instruction {insn:#010x})",
            if want.trap { "trapped" } else { "retired" },
            want.pc,
            want.reg,
            want.value,
            if got.trap { "trapped" } else { "retired" },
            got.pc,
            got.reg,
            got.value
        ));
        break;
    }
    out
}

/// The RTL's events from the first one at `start`.
fn after_stub(trace: &[Step], start: u64) -> &[Step] {
    let at = trace
        .iter()
        .position(|s| s.pc == start && !s.trap)
        .unwrap_or_else(|| panic!("the RTL never reached {start:#x}"));
    &trace[at..]
}

// ---------------------------------------------------------------------------
// A program written here
// ---------------------------------------------------------------------------

const TEXT: &str = "lockstep ok\n";

fn small_program() -> Image {
    let body = format!(
        "
        .equ  ROM_PI, 0x10001000 - {ENTRY:#x}
        .equ  SCRATCH, 0x80200000

main:
# The exception vector: four instructions that step over what trapped.
        la    t0, handler
        li    t1, 0xA0000180
        lw    t2, 0(t0)
        sw    t2, 0(t1)
        lw    t2, 4(t0)
        sw    t2, 4(t1)
        lw    t2, 8(t0)
        sw    t2, 8(t1)
        lw    t2, 12(t0)
        sw    t2, 12(t1)

# Arithmetic.
        li    s0, 0x12345678
        li    s1, 0xFEDCBA98
        addu  t0, s0, s1
        subu  t1, s0, s1
        xor   t2, t0, t1
        nor   t3, s0, s1
        slt   t4, s1, s0
        sltu  t5, s1, s0
        sll   t6, s0, 7
        sra   t7, s1, 9
        srlv  t8, s1, t4
        mult  s0, s1
        mfhi  a0
        mflo  a1
        divu  s1, s0
        mfhi  a2
        mflo  a3
        daddu v0, a0, a1
        dsubu v1, a2, a3

# Memory, every size, through the cached segment.
        li    t0, SCRATCH
        sw    a0, 0(t0)
        sd    v0, 8(t0)
        sh    a1, 4(t0)
        sb    a2, 6(t0)
        sb    a3, 7(t0)
memld:  lw    t1, 4(t0)
        lh    t2, 0(t0)
        lhu   t3, 2(t0)
        lb    t4, 1(t0)
        lbu   t5, 3(t0)
        ld    t6, 8(t0)
        lwu   t7, 12(t0)

# MI's repeat mode, which makes of one store through the uncached
# segment a run of bytes. A word, with the mode read back armed before
# it and used up after; a byte at an odd address; a halfword; a
# doubleword whose 128 bytes run off the end of their 2 KiB and on from
# its start; a count that ends before the store begins; and a store to
# SP memory and one above the 8 MiB in between, neither of which is
# RDRAM and both of which leave the mode armed.
# Each is looked at where it began, where it ended and one byte past,
# so the 2 KiB and a little more are written first: memory nobody wrote
# is zero on the executor and the part's power-up pattern on the RTL.
        li    t0, 0xA0280000
        li    t1, 0x204
        li    t2, 0x13570000
rfill:  sw    t2, 0(t0)
        addiu t0, t0, 4
        addiu t2, t2, 0x0101
        addiu t1, t1, -1
        bnez  t1, rfill
        nop
        li    t3, MI_BASE
        li    t0, 0xA0280000
        li    t1, 0x100 + 23
        sw    t1, 0(t3)
        lw    t4, 0(t3)
        sw    s0, 4(t0)
        lw    t5, 0(t3)
        lw    t6, 0(t0)
        lw    t7, 4(t0)
        lw    t4, 20(t0)
        lw    t5, 24(t0)
        li    t1, 0x100 + 10
        sw    t1, 0(t3)
        sb    s1, 0x45(t0)
        lw    t4, 0x40(t0)
        lw    t5, 0x44(t0)
        lw    t6, 0x48(t0)
        li    t1, 0x100 + 6
        sw    t1, 0(t3)
        sh    s1, 0x102(t0)
        lw    t4, 0x100(t0)
        lw    t5, 0x104(t0)
        li    t1, 0x100 + 127
        sw    t1, 0(t3)
        sd    v0, 0x7F8(t0)
        lw    t4, 0x7F8(t0)
        lw    t5, 0x7FC(t0)
        lw    t6, 0x800(t0)
        lw    t7, 0x000(t0)
        lw    t4, 0x004(t0)
        lw    t5, 0x074(t0)
        lw    t6, 0x078(t0)
        li    t1, 0x100 + 2
        sw    t1, 0(t3)
        sw    s1, 0x204(t0)
        lw    t4, 0x204(t0)
        lw    t5, 0(t3)
        li    t1, 0x100 + 15
        sw    t1, 0(t3)
        li    t2, 0xA4000FD0
        sw    s0, 0(t2)
        li    t2, 0xA0800000
        sw    s1, 0(t2)
        lw    t4, 0(t3)
        sw    s1, 0x300(t0)
        lw    t5, 0(t3)
        lw    t6, 0x300(t0)
        lw    t7, 0x30C(t0)
        lw    t4, 0x310(t0)
        sw    s0, 0x400(t0)
        lw    t5, 0x400(t0)
        lw    t6, 0x404(t0)

# An exception and its return.
        syscall
        addiu s2, zero, 77

# The RSP's data memory, and its status.
        li    t0, 0xA4000FF0
        sw    s0, 0(t0)
        sw    s1, 4(t0)
        lw    t1, 0(t0)
        lw    t2, 4(t0)
        li    t0, 0xA4040010
        lw    t3, 0(t0)

# What the processor's bus says beside an address. The cartridge is read
# from the address as given, so a halfword or a byte in the second half
# of a word comes from two bytes further on; and SP memory takes only
# the first half of a doubleword.
        li    t0, 0xB0001008
        lhu   t1, 0(t0)
        lhu   t2, 2(t0)
        lh    t3, 6(t0)
        lbu   t4, 1(t0)
        lbu   t5, 2(t0)
        lb    t6, 3(t0)
        lw    t7, 4(t0)
        li    t0, 0xA4000FE0
        sw    s0, 0(t0)
        sw    s0, 4(t0)
        sd    s1, 0(t0)
        lw    t1, 0(t0)
        lw    t2, 4(t0)

# A byte and a halfword stored where the whole word is taken and the
# enables are not looked at: SP memory and PIF RAM get the register
# shifted into place, with zeros beside it.
        sw    s0, 8(t0)
        sb    s1, 9(t0)
        lw    t3, 8(t0)
        sw    s0, 12(t0)
        sh    s1, 14(t0)
        lw    t4, 12(t0)
        li    t0, 0xBFC007C8
        sw    s0, 0(t0)
        sb    s1, 2(t0)
        lw    t5, 0(t0)
        li    t0, 0xA4800000
        sw    zero, 0x18(t0)          # the SI interrupt those writes raise

# A PI DMA of the program's own first 64 bytes, and a look at them.
        li    t0, PI_BASE
        li    t1, 0x00300000
        sw    t1, 0x00(t0)
        li    t1, 0x10001000
        sw    t1, 0x04(t0)
        li    t1, 63
        sw    t1, 0x0C(t0)
dma:    lw    t1, 0x10(t0)
        andi  t1, t1, 1
        bnez  t1, dma
        nop
        li    t1, 2
        sw    t1, 0x10(t0)
        li    t0, 0x80300000
        lw    t4, 0(t0)
        lw    t5, 60(t0)

        la    a0, msg
        li    a1, {}
        jal   print
        nop
done:   b     done
        nop
handler:
        mfc0  k0, 14
        addiu k0, k0, 4
        mtc0  k0, 14
        eret
msg:    .ascii \"{}\"
",
        TEXT.len(),
        TEXT.replace('\n', "\\n")
    );
    assemble(&format!("{PRELUDE}\n{body}"), ENTRY, &[])
        .unwrap_or_else(|e| panic!("the lockstep program: {e}"))
}

#[test]
fn a_small_program_runs_the_same_on_both() {
    small_program_in_lockstep(true);
}

#[test]
fn a_small_program_runs_the_same_on_both_without_caches() {
    small_program_in_lockstep(false);
}

/// The small program on the RTL console and on the executor, both with
/// the processor's caches or both without.
fn small_program_in_lockstep(cached: bool) {
    if !example() {
        return;
    }
    let program = small_program();
    let rom = rom_image(ENTRY, &program);
    let stub = boot_stub(u32::try_from(program.words.len() * 4).expect("small"));
    let design = if cached { design() } else { design_uncached() };
    let mut console = Console::new(design, sdram(), &stub, &rom, Setup::default());
    console.trace = Some(Vec::new());
    console.run_until(400_000, "the program's text", |c| {
        c.text.len() >= TEXT.len()
    });
    for _ in 0..200 {
        console.clock();
    }
    console.check_sdram();
    assert_eq!(console.text(), TEXT);

    let trace = console.trace.take().expect("a trace");
    let rtl = after_stub(&trace, sext(ENTRY));
    // Up to the first step of the final loop: after it the two only
    // spin.
    let done = sext(program.symbol("done"));
    let end = rtl.iter().position(|s| s.pc == done).expect("it finished");
    let rtl = &rtl[..end];

    let mut m = Machine::new(&rom);
    m.cpu.cache = cached;
    m.boot_direct();
    let out = lockstep(&mut m, &rom, rtl);
    assert!(
        out.divergence.is_none(),
        "after {} of {} events: {}",
        out.agreed,
        rtl.len(),
        out.divergence.unwrap_or_default()
    );
    assert_eq!(out.agreed, rtl.len());
    // The exception was taken, on both.
    assert_eq!(rtl.iter().filter(|s| s.trap).count(), 1, "one syscall");

    // Every patch is a read of PI_STATUS at one of the program's three
    // polls: the DMA's, and the two in `print`.
    let polls: Vec<u64> = ["dma", "print2", "print3"]
        .iter()
        .map(|l| sext(program.symbol(l)))
        .collect();
    for (patch, times) in &out.patches {
        assert!(
            polls.contains(&patch.pc) && patch.addr == 0xA460_0010,
            "the executor was given the RTL's value {times} time(s) at {:#x}, instruction \
             {:#010x} reading {:#010x}: that is not a poll of PI_STATUS",
            patch.pc,
            patch.insn,
            patch.addr
        );
    }
    let patched: u64 = out.patches.values().sum();
    assert!(patched > 0, "the DMA took no time on the RTL");
    assert!(out.untimely().is_empty(), "{:?}", out.untimely());

    // The check can fail: the same trace with one load from RDRAM made
    // wrong by one bit is not taken for time. It is still patched — the
    // two machines run on — but as a patch that is not time, at that
    // load and nowhere else, with the two values it saw.
    let memld = sext(program.symbol("memld"));
    let mut wrong = rtl.to_vec();
    let at = wrong
        .iter()
        .position(|s| s.pc == memld)
        .expect("the load ran");
    wrong[at].value ^= 1;
    let mut fresh = Machine::new(&rom);
    fresh.cpu.cache = cached;
    fresh.boot_direct();
    let caught = lockstep(&mut fresh, &rom, &wrong);
    assert!(caught.divergence.is_none(), "{:?}", caught.divergence);
    let untimely = caught.untimely();
    assert_eq!(untimely.len(), 1, "{untimely:?}");
    let (patch, times, (ours, theirs)) = untimely[0];
    assert_eq!((patch.pc, patch.addr, times), (memld, 0x8020_0004, 1));
    assert_eq!(ours ^ theirs, 1);

    // RDRAM: every word the RTL's SDRAM was written is the executor's,
    // and every word the executor holds that is not zero is the RTL's.
    let mut compared = 0;
    for word in 0..(8 << 20) / 4u32 {
        let addr = 4 * word;
        let theirs = m.bus.rdram_word(addr);
        let written = console.sdram.mem.contains_key(&(addr / 2))
            || console.sdram.mem.contains_key(&(addr / 2 + 1));
        if !written {
            assert_eq!(
                theirs, 0,
                "the executor wrote RDRAM at {addr:#x} and the RTL did not"
            );
            continue;
        }
        // A word of which the RTL wrote only half holds the SDRAM
        // model's power-up pattern in the other; nothing here does that.
        assert_eq!(console.rdram_word(addr), theirs, "RDRAM at {addr:#x}");
        compared += 1;
    }
    assert_eq!(m.text(), TEXT);
    println!(
        "caches {cached}: {} events agreed in {} clocks of RTL, {patched} of them reads of \
         PI_STATUS given the RTL's value; {compared} words of RDRAM compared",
        out.agreed, console.cycle
    );
}

/// The general registers of the RTL's processor.
fn rtl_registers(console: &Console<'_>) -> Vec<u64> {
    let regs = console
        .sim
        .memory(&format!("{}.cpu.regs", console.sim.top_name()))
        .expect("the register file");
    (0..32)
        .map(|i| {
            if i == 0 {
                0
            } else {
                console
                    .sim
                    .get_mem(regs, i)
                    .and_then(|v| v.to_u64())
                    .unwrap_or_else(|| panic!("r{i} holds x"))
            }
        })
        .collect()
}

#[test]
fn the_boot_stub_leaves_what_the_executor_starts_from() {
    if !example() {
        return;
    }
    let program = small_program();
    // A cartridge whose first 4 KiB are not all zero: the header, then
    // a pattern where boot code would be, with a loop at offset 0x40
    // for the processor to arrive in.
    let mut rom = rom_image(ENTRY, &program);
    for (i, byte) in rom.iter_mut().enumerate().take(0x1000).skip(0x48) {
        *byte = (i * 11 + 5).to_le_bytes()[0];
    }
    rom[0x40..0x48].copy_from_slice(&[0x10, 0x00, 0xFF, 0xFF, 0, 0, 0, 0]); // b .; nop

    for ipl3 in [false, true] {
        let setup = Setup {
            boot_ipl3: ipl3,
            cic_seed: 0x3F,
            ..Setup::default()
        };
        let stub = boot_stub(u32::try_from(program.words.len() * 4).expect("small"));
        let mut console = Console::new(design(), sdram(), &stub, &rom, setup);
        let start = if ipl3 { 0xA400_0040 } else { ENTRY };
        console.run_until(400_000, "the stub's jump", |c| {
            c.last.is_some_and(|s| s.pc == sext(start))
        });
        console.check_sdram();
        let mut m = Machine::new(&rom);
        if ipl3 {
            m.boot_ipl3();
        } else {
            m.boot_direct();
        }
        // One step on the executor, as the RTL has retired one.
        m.step();
        let rtl = rtl_registers(&console);
        for (i, got) in rtl.iter().enumerate() {
            assert_eq!(
                *got,
                m.cpu.gpr[i],
                "r{i} after the {} boot",
                if ipl3 { "cartridge's" } else { "historical" }
            );
        }
        if !ipl3 {
            continue;
        }
        // The cartridge's first 4 KiB, read back out of the RSP's data
        // memory through the processor's own bus on the executor, and
        // out of the RTL's memory: sixteen memories of bytes there, one
        // for each address modulo sixteen (`n64_rsp.v`, "The memories").
        let top = console.sim.top_name().to_owned();
        let lanes: Vec<_> = (0..16)
            .map(|i| {
                let suffix = format!("rsp.g_dm[{i}].mem");
                let all = console.sim.memories();
                all.iter()
                    .find(|(name, _)| name.ends_with(&suffix))
                    .map(|(_, handle)| *handle)
                    .unwrap_or_else(|| {
                        let names: Vec<&String> = all.iter().map(|(n, _)| n).collect();
                        panic!("no memory ending `{suffix}` under {top}: {names:?}")
                    })
            })
            .collect();
        for word in 0..0x400u32 {
            let want = u32::from_be_bytes(rom[(4 * word) as usize..][..4].try_into().expect("4"));
            assert_eq!(
                m.bus.spmem_word(4 * word),
                want,
                "the executor's DMEM word {word}"
            );
            let mut got = 0u32;
            for at in 4 * word..4 * word + 4 {
                let byte = console
                    .sim
                    .get_mem(lanes[(at % 16) as usize], u64::from(at / 16))
                    .and_then(|v| v.to_u64())
                    .expect("a byte of DMEM");
                got = got << 8 | u32::try_from(byte).expect("a byte");
            }
            assert_eq!(got, want, "the RTL's DMEM word {word}");
        }
        println!(
            "the cartridge's boot: {} clocks to A400_0040",
            console.cycle
        );
    }
}

// ---------------------------------------------------------------------------
// The RSP, and the FPU, running in the console
// ---------------------------------------------------------------------------

/// Boots `program` on a console, runs it until it has printed `text` (and
/// nothing after), then compares every instruction it retired from
/// [`ENTRY`] to its `done` loop with the executor's, booted the
/// historical way. Returns the comparison and the clocks it took.
///
/// It is the body of [`small_program_in_lockstep`] without that program's
/// own extra checks: a divergence, a value given that is not time, or a
/// difference in the printed text fails here.
fn program_in_lockstep(program: &Image, text: &str, limit: u64) -> (Outcome, u64) {
    let rom = rom_image(ENTRY, program);
    let stub = boot_stub(u32::try_from(program.words.len() * 4).expect("small"));
    let mut console = Console::new(design(), sdram(), &stub, &rom, Setup::default());
    console.trace = Some(Vec::new());
    console.run_until(limit, "the program's text", |c| c.text.len() >= text.len());
    for _ in 0..200 {
        console.clock();
    }
    console.check_sdram();
    assert_eq!(console.text(), text);

    let trace = console.trace.take().expect("a trace");
    let rtl = after_stub(&trace, sext(ENTRY));
    let done = sext(program.symbol("done"));
    let end = rtl.iter().position(|s| s.pc == done).expect("it finished");
    let rtl = &rtl[..end];

    let mut m = Machine::new(&rom);
    m.boot_direct();
    let out = lockstep(&mut m, &rom, rtl);
    assert!(
        out.divergence.is_none(),
        "after {} of {} events: {}",
        out.agreed,
        rtl.len(),
        out.divergence.as_deref().unwrap_or_default()
    );
    assert_eq!(out.agreed, rtl.len());
    assert!(out.untimely().is_empty(), "{:?}", out.untimely());
    (out, console.cycle)
}

/// A program that starts the RSP, lets it run a scalar task, sees it halt
/// and reads back what it computed.
///
/// The microcode sums the eight words the program writes into DMEM — the
/// numbers 1 to 8 — and stores the total at DMEM `0x40`, then `BREAK`s.
/// The program copies the microcode into IMEM, fills DMEM, points SP_PC at
/// the start of IMEM and clears SP_STATUS's halt bit, which is the one
/// thing nothing here did before: it makes the RSP *run*.
///
/// **Why it waits before it polls.** The executor runs one RSP
/// instruction for each instruction the processor runs
/// (`Console::tick`), so the microcode is not finished until the
/// processor has stepped at least as many times as it is long. The RTL's
/// RSP runs at the clock and is done far sooner. The delay loop lets
/// enough processor steps pass that the executor's RSP has halted too
/// before SP_STATUS is read; without it the poll could exit — on the
/// executor it is given the RTL's halted value for a timed register —
/// while the executor's RSP still had instructions to run, and the read
/// of the sum would then differ. With the wait, both have halted and the
/// sum read agrees exactly.
fn rsp_program() -> Image {
    // The microcode, assembled on its own to start at IMEM address 0.
    // Its branch is PC-relative and stays inside the 4 KiB, so it needs
    // no fixed address. The registers are the RSP's own scalar ones.
    let microcode = assemble(
        "
        addiu t0, zero, 0           # the running sum
        addiu t1, zero, 0           # the DMEM pointer
        addiu t2, zero, 8           # how many words
loop:   lw    t3, 0(t1)
        addu  t0, t0, t3
        addiu t1, t1, 4
        addiu t2, t2, -1
        bnez  t2, loop
        nop
        sw    t0, 0x40(zero)        # the total, where the processor looks
        break
",
        0,
        &[],
    )
    .expect("the RSP microcode assembles");
    let words: Vec<String> = microcode
        .words
        .iter()
        .map(|w| format!("{w:#010x}"))
        .collect();

    // 1 + 2 + … + 8, worked out by hand: an independent check that the
    // RSP computed something and did not merely agree with the executor.
    const SUM: u64 = 36;

    let body = format!(
        "
main:
# Copy the microcode into the RSP's instruction memory.
        la    t0, ucode
        li    t1, 0xA4001000
        li    t2, {nwords}
uc:     lw    t3, 0(t0)
        sw    t3, 0(t1)
        addiu t0, t0, 4
        addiu t1, t1, 4
        addiu t2, t2, -1
        bnez  t2, uc
        nop

# Fill DMEM words 0..8 with the numbers 1 to 8.
        li    t0, 0xA4000000
        li    t1, 1
        li    t2, 8
fill:   sw    t1, 0(t0)
        addiu t0, t0, 4
        addiu t1, t1, 1
        addiu t2, t2, -1
        bnez  t2, fill
        nop

# Point the RSP at the start of IMEM, then clear its halt bit: run it.
        li    t0, 0xA4080000          # SP_PC
        sw    zero, 0(t0)
        li    t0, 0xA4040010          # SP_STATUS
        li    t1, 1                    # bit 0 set, bit 1 clear: clear HALT
        sw    t1, 0(t0)

# Let enough processor steps pass for the executor's RSP to finish.
        li    t2, 64
wait:   addiu t2, t2, -1
        bnez  t2, wait
        nop

# See it halted, and read the sum it left.
poll:   lw    t1, 0(t0)                # SP_STATUS
        andi  t1, t1, 1                # the HALT bit
        beqz  t1, poll
        nop
        li    t0, 0xA4000040
        lw    v0, 0(t0)                # the total the RSP stored
        li    t1, {SUM}
        bne   v0, t1, bad
        nop
        la    a0, ok
        b     show
        nop
bad:    la    a0, no
show:   li    a1, 7
        jal   print
        nop
done:   b     done
        nop
ok:     .ascii \"RSP ok\\n\"
no:     .ascii \"RSP no\\n\"
ucode:  .word {ucode}
",
        nwords = words.len(),
        ucode = words.join(", "),
    );
    assemble(&format!("{PRELUDE}\n{body}"), ENTRY, &[])
        .unwrap_or_else(|e| panic!("the RSP program: {e}"))
}

#[test]
fn a_program_starts_the_rsp_and_it_runs() {
    if !example() {
        return;
    }
    let program = rsp_program();
    let (out, clocks) = program_in_lockstep(&program, "RSP ok\n", 400_000);
    // The program only prints "RSP ok" if the sum the RSP left equalled
    // 36, so the agreement above is of a real computation and not of an
    // empty one. What it does not cover: the vector unit, the RSP's DMA
    // (the microcode is copied by the processor, not DMAed), single-step
    // mode, the RSP's interrupt, and any scalar opcode the microcode does
    // not use. And the RTL RSP and the executor's share one reading of
    // the RSP (the Python model), so a fault in both alike would show
    // here only where the hand-computed sum pins it.
    println!(
        "the RSP ran and halted: {} events agreed in {clocks} clocks",
        out.agreed
    );
}

/// A program that starts the RSP on a microcode that uses its **vector
/// unit**, and reads back three results the program checks against
/// vectors worked out by hand.
///
/// The microcode loads two vectors and a third of constant twos out of
/// DMEM with `LQV`, computes their lane-wise sum (`VADD`), difference
/// (`VSUB`) and product (`VMUDH`), stores the three with `SQV`, and
/// `BREAK`s. VCO is cleared with `CTC2` first, so `VADD`'s carry-in is a
/// known zero. The processor fills the operands into DMEM, copies the
/// microcode into IMEM, starts the RSP exactly as the scalar program
/// does, waits enough processor steps for the executor's RSP to finish
/// (see `rsp_program`), sees it halt, then reads the twelve result words
/// out of DMEM and checks every one against a table built here by hand:
///
/// * `A = [1,2,3,4,5,6,7,8]`, `B = [10,20,…,80]`, `C = [2,…,2]`;
/// * `A+B = [11,22,…,88]`, none of it clamping;
/// * `A−B = [−9,−18,…,−72]`, as the two's-complement halfwords it is;
/// * `A×C = [2,4,…,16]`, the plain products `VMUDH` leaves in the middle
///   of the accumulator and clamps back to a halfword.
///
/// So "VU ok" prints only if the vector unit computed those exact
/// numbers, not merely if the RTL and the executor agreed.
fn rsp_vector_program() -> Image {
    // The microcode, assembled on its own to start at IMEM address 0. It
    // is straight-line but for the final BREAK, so needs no fixed
    // address. The scalar registers hold DMEM pointers; the vectors live
    // in $v0..$v5.
    let microcode = assemble(
        "
        ctc2  zero, 0               # VCO = 0: VADD's carry-in is zero
        addiu t0, zero, 0x00        # &A in DMEM
        addiu t1, zero, 0x10        # &B
        addiu t2, zero, 0x20        # &C
        lqv   v0, 0(t0)
        lqv   v1, 0(t1)
        lqv   v2, 0(t2)
        vadd  v3, v0, v1            # lane-wise A + B
        vsub  v4, v0, v1            # lane-wise A - B
        vmudh v5, v0, v2            # lane-wise A * C
        addiu t3, zero, 0x30        # the three result slots
        addiu t4, zero, 0x40
        addiu t5, zero, 0x50
        sqv   v3, 0(t3)
        sqv   v4, 0(t4)
        sqv   v5, 0(t5)
        break
",
        0,
        &[],
    )
    .expect("the RSP vector microcode assembles");
    let words: Vec<String> = microcode
        .words
        .iter()
        .map(|w| format!("{w:#010x}"))
        .collect();

    let body = format!(
        "
main:
# Copy the microcode into the RSP's instruction memory.
        la    t0, ucode
        li    t1, 0xA4001000
        li    t2, {nwords}
uc:     lw    t3, 0(t0)
        sw    t3, 0(t1)
        addiu t0, t0, 4
        addiu t1, t1, 4
        addiu t2, t2, -1
        bnez  t2, uc
        nop

# Fill DMEM with the operand vectors: eight big-endian halfwords each,
# lane 0 in the high half of the first word.
        la    t0, operands
        li    t1, 0xA4000000
        li    t2, 12                 # A, B and C: twelve words
op:     lw    t3, 0(t0)
        sw    t3, 0(t1)
        addiu t0, t0, 4
        addiu t1, t1, 4
        addiu t2, t2, -1
        bnez  t2, op
        nop

# Point the RSP at IMEM and clear its halt bit: run it.
        li    t0, 0xA4080000         # SP_PC
        sw    zero, 0(t0)
        li    t0, 0xA4040010         # SP_STATUS
        li    t1, 1                   # bit 0 set, bit 1 clear: clear HALT
        sw    t1, 0(t0)

# Let enough processor steps pass for the executor's RSP to finish.
        li    t2, 64
wait:   addiu t2, t2, -1
        bnez  t2, wait
        nop

# See it halted, then check the twelve result words against the hand
# table.
poll:   lw    t1, 0(t0)              # SP_STATUS
        andi  t1, t1, 1               # the HALT bit
        beqz  t1, poll
        nop
        la    t4, expect
        li    t0, 0xA4000030          # the result region of DMEM
        li    t2, 12
chk:    lw    t5, 0(t0)
        lw    t6, 0(t4)
        bne   t5, t6, bad
        nop
        addiu t0, t0, 4
        addiu t4, t4, 4
        addiu t2, t2, -1
        bnez  t2, chk
        nop
        la    a0, ok
        b     show
        nop
bad:    la    a0, no
show:   li    a1, 6
        jal   print
        nop
done:   b     done
        nop
ok:     .ascii \"VU ok\\n\"
no:     .ascii \"VU no\\n\"
operands:
        .word 0x00010002, 0x00030004, 0x00050006, 0x00070008   # A = 1..8
        .word 0x000A0014, 0x001E0028, 0x0032003C, 0x00460050   # B = 10..80
        .word 0x00020002, 0x00020002, 0x00020002, 0x00020002   # C = 2
expect:
        .word 0x000B0016, 0x0021002C, 0x00370042, 0x004D0058   # A+B
        .word 0xFFF7FFEE, 0xFFE5FFDC, 0xFFD3FFCA, 0xFFC1FFB8   # A-B
        .word 0x00020004, 0x00060008, 0x000A000C, 0x000E0010   # A*C
ucode:  .word {ucode}
",
        nwords = words.len(),
        ucode = words.join(", "),
    );
    assemble(&format!("{PRELUDE}\n{body}"), ENTRY, &[])
        .unwrap_or_else(|e| panic!("the RSP vector program: {e}"))
}

#[test]
fn a_program_runs_the_rsp_vector_unit() {
    if !example() {
        return;
    }
    let program = rsp_vector_program();
    let (out, clocks) = program_in_lockstep(&program, "VU ok\n", 400_000);
    // "VU ok" prints only if VADD, VSUB and VMUDH produced the exact
    // vectors worked out by hand, so this is a real computation on the
    // vector unit held to those values and, step for step, to the
    // executor. What it does not cover: every other vector opcode (the
    // multiply-accumulates, the clamps that saturate, the compares,
    // clips and reciprocals), element broadcasts other than the whole
    // vector, the other eleven kinds of vector load and store, and the
    // RSP's DMA. And, as with the scalar RSP and the FPU, the RTL vector
    // unit and the executor's are one reading of the model; the
    // hand-computed vectors are what make the three ops it uses
    // independent of that reading.
    println!(
        "the RSP vector unit ran and halted: {} events agreed in {clocks} clocks",
        out.agreed
    );
}

/// A program that runs CP1 instructions through the console's memory.
///
/// It loads two single-precision constants from RDRAM with `LWC1`, does
/// the four arithmetic operations, stores a result back with `SWC1` and
/// reads it as an integer, compares and branches on the flag, and
/// converts a float to an integer. Every value it checks is an exact
/// single-precision number worked out by hand, so a wrong result — in the
/// RTL's FPU or in both it and the executor's shared model — shows as
/// "FPU no" and fails, not merely as a disagreement between the two.
fn fpu_program() -> Image {
    // Single-precision bit patterns (IEEE 754), all exact, no rounding:
    //   3.0 = 0x4040_0000   5.0 = 0x40A0_0000   8.0 = 0x4100_0000
    //  15.0 = 0x4170_0000   2.0 = 0x4000_0000   4.0 = 0x4080_0000
    let body = "
main:
# Two operands, loaded into CP1 through the console's memory.
        la    t0, consts
        lwc1  f0, 0(t0)                # 3.0
        lwc1  f1, 4(t0)                # 5.0

        add.s f2, f0, f1               # 8.0
        mul.s f4, f0, f1               # 15.0
        sub.s f6, f1, f0               # 2.0
        div.s f8, f2, f6               # 8.0 / 2.0 = 4.0

# Read the results out through general registers and check the bits.
        mfc1  t1, f2
        li    t2, 0x41000000           # 8.0
        bne   t1, t2, bad
        nop
        mfc1  t1, f4
        li    t2, 0x41700000           # 15.0
        bne   t1, t2, bad
        nop
        mfc1  t1, f6
        li    t2, 0x40000000           # 2.0
        bne   t1, t2, bad
        nop

# Store a result with SWC1 and read it back with an ordinary load.
        la    t0, out
        swc1  f8, 0(t0)
        lw    t1, 0(t0)
        li    t2, 0x40800000           # 4.0
        bne   t1, t2, bad
        nop

# A compare and a conditional branch each way: 3 < 5 holds, 5 < 3 does not.
        c.lt.s f0, f1
        bc1f  bad                      # must not be taken
        nop
        c.lt.s f1, f0
        bc1t  bad                      # must not be taken
        nop

# A float-to-integer conversion: 8.0 becomes 8.
        cvt.w.s f10, f2
        mfc1  t1, f10
        li    t2, 8
        bne   t1, t2, bad
        nop

        la    a0, ok
        b     show
        nop
bad:    la    a0, no
show:   li    a1, 7
        jal   print
        nop
done:   b     done
        nop
ok:     .ascii \"FPU ok\\n\"
no:     .ascii \"FPU no\\n\"
consts: .word 0x40400000, 0x40A00000   # 3.0, 5.0
out:    .word 0
";
    assemble(&format!("{PRELUDE}\n{body}"), ENTRY, &[])
        .unwrap_or_else(|e| panic!("the FPU program: {e}"))
}

#[test]
fn a_program_exercises_the_fpu() {
    if !example() {
        return;
    }
    let program = fpu_program();
    let (out, clocks) = program_in_lockstep(&program, "FPU ok\n", 400_000);
    // The arithmetic, the moves, the loads and stores, a compare with a
    // branch each way, and a conversion, all through the console's memory
    // path. What it does not cover: double precision, the rounding modes,
    // the exceptions (every operand is a plain finite number), denormals
    // and NaNs, and the long formats. And, as with the RSP, the RTL's FPU
    // and the executor's are one reading of the model; the hand-computed
    // bit patterns are what make the check independent of that reading.
    println!(
        "the FPU ran {} CP1-bearing events in {clocks} clocks",
        out.agreed
    );
}

/// A 64-bit load of an RCP register, which a memory never sees and which
/// the processor's bus could not express until it carried the access's
/// size: the doubleword is two word transfers, and the second is marked
/// only by `bus_size` 3 at an address with bit 2 set. MI's registers are
/// read as one doubleword — the high word is MI_MODE, the low word
/// MI_VERSION, the constant `0202_0102` both `n64_mi` and the executor
/// report. The low word is that second transfer answered by a non-memory
/// device, and the program checks it against the constant; a second read,
/// of MI_INTR and MI_MASK, is not checked for value but must return.
fn rcp_dword_program() -> Image {
    let body = "
main:
        li    t0, MI_BASE
        ld    t1, 0(t0)                # {MI_MODE, MI_VERSION}
        sll   t2, t1, 0                # the low word, sign-extended
        li    t3, 0x02020102           # MI_VERSION
        bne   t2, t3, bad
        nop
        ld    t4, 8(t0)                # {MI_INTR, MI_MASK}: must return
        la    a0, ok
        b     show
        nop
bad:    la    a0, no
show:   li    a1, 7
        jal   print
        nop
done:   b     done
        nop
ok:     .ascii \"RCP ok\\n\"
no:     .ascii \"RCP no\\n\"
";
    assemble(&format!("{PRELUDE}\n{body}"), ENTRY, &[])
        .unwrap_or_else(|e| panic!("the RCP doubleword program: {e}"))
}

/// A 64-bit read of an RCP register returns defined data on the RTL
/// console in step with the executor, and — the point — **does not hang
/// it**: reaching the `done` loop and printing its text at all means every
/// transfer was answered, where a console that could not complete the
/// doubleword's second transfer would stall and this harness would panic
/// that the core retired no step. The low word read is held to the
/// MI_VERSION constant inside the program, which makes that one half
/// independent of either reading of the console.
///
/// Catches: the RTL console stalling on, or disagreeing with the executor
/// about, a doubleword read of a 32-bit device register. Does not catch
/// the high word's value being wrong in a way both machines share (they
/// are compared to each other, not to a console), nor what real hardware
/// does, which is to freeze — this models the non-freezing answer on
/// purpose (`examples/n64/README.md`).
#[test]
fn a_doubleword_read_of_an_rcp_register_does_not_hang() {
    if !example() {
        return;
    }
    let program = rcp_dword_program();
    let (out, clocks) = program_in_lockstep(&program, "RCP ok\n", 200_000);
    println!(
        "a 64-bit RCP read ran {} events in {clocks} clocks without hanging",
        out.agreed
    );
}

// ---------------------------------------------------------------------------
// The processor's caches
// ---------------------------------------------------------------------------

/// A program that exercises the processor's data and instruction caches
/// with directed CACHE operations, holding each to a value worked out by
/// hand and, step for step, to the executor.
///
/// It runs four things, and prints "CACHE ok" only if every one of them
/// came out right:
///
/// 1. **An instruction-cache loop.** A loop that sums 1..100, which runs
///    from the cached segment (`ENTRY` is in kseg0): its body is fetched
///    into the instruction cache once and hit thereafter. The sum is
///    checked against 5050.
/// 2. **A data-cache fill and `Hit_Write_Back`.** A word stored through
///    the cached segment stays in the data cache — a read of the same
///    physical word through the *uncached* segment still sees what memory
///    held — until `CACHE Hit_Write_Back` puts the line in RDRAM, after
///    which the uncached read sees the stored word. Every read is pinned
///    to a constant.
/// 3. **`Index_Load_Tag`.** The written-back line is valid for physical
///    frame `0x200`; `Index_Load_Tag` into `TagLo` must read
///    `0x0002_00C0` — the frame in bits 19:8 and a valid data line's
///    state (3) in bits 7:6, the layout of figure 5-18.
/// 4. **`Hit_Invalidate` drops a dirty store.** A word stored through the
///    cached segment and then invalidated with `CACHE Hit_Invalidate` is
///    *lost*: the uncached word keeps what memory held, and a cached read
///    reloads that, not the invalidated store.
///
/// The cached and uncached views are two segments onto the same RDRAM, so
/// every "memory has it / memory does not" check is an independent fact
/// about what reached RDRAM, not a comparison of the two machines. The
/// two addresses used sit in different data-cache lines (`0x..000` is
/// line 0, `0x..100` line 16), so neither test evicts the other's line.
fn cache_program() -> Image {
    let body = "
        .equ  CU1, 0xA0200000         # uncached and cached views of one word
        .equ  CC1, 0x80200000
        .equ  CU2, 0xA0200100         # a second word, a different cache line
        .equ  CC2, 0x80200100

main:
# 1. An instruction-cache loop: sum 1..100 = 5050, run from kseg0.
        li    t0, 0                   # the running sum
        li    t1, 1                   # i
        li    t2, 100                 # the limit
iloop:  addu  t0, t0, t1
        addiu t1, t1, 1
        slt   t3, t2, t1              # stop once i passes 100
        beqz  t3, iloop
        nop
        li    t4, 5050
        bne   t0, t4, bad
        nop

# 2. A data-cache fill and Hit_Write_Back.
        li    t0, CU1
        li    t1, CC1
        li    s0, 0x11110000
        sw    s0, 0(t0)               # memory (uncached) = 0x11110000
        li    s1, 0x22220000
        sw    s1, 0(t1)               # into the data cache, dirty; fills the line
        lw    t4, 0(t0)               # uncached: still 0x11110000, not written back
        bne   t4, s0, bad
        nop
        lw    t4, 0(t1)               # cached: the store, 0x22220000
        bne   t4, s1, bad
        nop
        cache 0x19, 0(t1)             # Hit_Write_Back (data)
        lw    t4, 0(t0)               # uncached: memory now has 0x22220000
        bne   t4, s1, bad
        nop

# 3. Index_Load_Tag reads the documented tag of that valid line.
        cache 0x05, 0(t1)             # Index_Load_Tag (data) -> TagLo
        mfc0  t4, 28                  # TagLo
        li    t5, 0x000200C0          # frame 0x200, a valid data line
        bne   t4, t5, bad
        nop

# 4. Hit_Invalidate drops a dirty store.
        li    t0, CU2
        li    t1, CC2
        li    s2, 0x33330000
        sw    s2, 0(t0)               # memory (uncached) = 0x33330000
        li    s3, 0x44440000
        sw    s3, 0(t1)               # into the data cache, dirty
        cache 0x11, 0(t1)             # Hit_Invalidate (data): no write-back
        lw    t4, 0(t0)               # uncached: still 0x33330000, the store lost
        bne   t4, s2, bad
        nop
        lw    t4, 0(t1)               # cached: reloads 0x33330000 from memory
        bne   t4, s2, bad
        nop

        la    a0, ok
        b     show
        nop
bad:    la    a0, no
show:   li    a1, 9
        jal   print
        nop
done:   b     done
        nop
ok:     .ascii \"CACHE ok\\n\"
no:     .ascii \"CACHE no\\n\"
";
    assemble(&format!("{PRELUDE}\n{body}"), ENTRY, &[])
        .unwrap_or_else(|e| panic!("the cache program: {e}"))
}

#[test]
fn a_program_exercises_the_caches() {
    if !example() {
        return;
    }
    let program = cache_program();
    let (out, clocks) = program_in_lockstep(&program, "CACHE ok\n", 400_000);
    // "CACHE ok" prints only if the instruction-cache loop summed right,
    // a store survived in the data cache and reached RDRAM on
    // Hit_Write_Back, Index_Load_Tag read the documented tag, and
    // Hit_Invalidate threw a dirty store away — each pinned to a value
    // worked out by hand, and every retired instruction equal to the
    // executor's. What it does not cover: the CACHE forms it does not
    // issue (Index_Write_Back_Invalidate, Index_Store_Tag,
    // Create_Dirty_Exclusive, Hit_Write_Back_Invalidate, and the
    // instruction-cache Fill and Store_Tag), eviction by capacity across
    // many lines, self-modifying code and instruction/data cache
    // coherence, and the TagLo state bits beyond the valid data line's,
    // which rest on the shared reading of figure 5-18. The frame in that
    // tag (0x200) and every memory value are independent of either
    // machine.
    println!("the caches ran {} events in {clocks} clocks", out.agreed);
}

// ---------------------------------------------------------------------------
// The fetched ROM
// ---------------------------------------------------------------------------

const SYSTEMTEST_COMMIT: &str = "196f5421173220eb2f63a7a99c64795dc0ea0698";

/// n64-systemtest's ROM, as `tests/n64_executor.rs` finds it.
fn systemtest_rom() -> Option<Vec<u8>> {
    if let Ok(path) = std::env::var("RETICLE_N64_SYSTEMTEST_ROM") {
        return Some(std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}")));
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
    match std::fs::read(&path) {
        Ok(rom) => Some(rom),
        Err(_) => {
            println!(
                "skipping: {} is not there; tools/n64_systemtest_fetch.sh fetches and builds \
                 it, or RETICLE_N64_SYSTEMTEST_ROM names one",
                path.display()
            );
            None
        }
    }
}

/// The ROM's own boot code on both machines. `RETICLE_N64_LOCKSTEP_CLOCKS`
/// is how many clocks of RTL to give it after the stub; the default,
/// 300 000, is a minute or two.
///
/// The two are compared as the run goes, a million clocks at a time, and
/// each million says on standard error where it got to: a run of hours
/// that is stopped has still compared everything up to its last line,
/// and one that diverges stops there instead of simulating on.
#[test]
#[ignore = "needs the fetched ROM, and minutes of simulation"]
fn n64_systemtest_boots_in_lockstep() {
    if !example() {
        return;
    }
    let Some(rom) = systemtest_rom() else { return };
    let clocks: u64 = std::env::var("RETICLE_N64_LOCKSTEP_CLOCKS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(300_000);
    let setup = Setup {
        boot_ipl3: true,
        ..Setup::default()
    };
    let stub = boot_stub(0x10_0000);
    let mut console = Console::new(design(), sdram(), &stub, &rom, setup);
    console.trace = Some(Vec::new());
    let start = sext(0xA400_0040);
    console.run_until(400_000, "the stub's jump", |c| {
        c.last.is_some_and(|s| s.pc == start)
    });
    let stub_clocks = console.cycle;
    let mut m = Machine::new(&rom);
    m.boot_ipl3();
    let mut out = Outcome::new();
    let mut retired = 0;
    let mut ran = 0;
    let began = std::time::Instant::now();
    for done in 1..=clocks {
        console.clock();
        ran = done;
        if done % 1_000_000 != 0 && done != clocks {
            continue;
        }
        // The events since the last look; the first time, from the
        // stub's jump on.
        let trace = console.trace.replace(Vec::new()).expect("a trace");
        let rtl = if retired == 0 {
            after_stub(&trace, start)
        } else {
            &trace[..]
        };
        let part = lockstep(&mut m, &rom, rtl);
        out.agreed += part.agreed;
        for (patch, times) in part.patches {
            *out.patches.entry(patch).or_insert(0) += times;
        }
        for (patch, values) in part.first {
            out.first.entry(patch).or_insert(values);
        }
        eprintln!(
            "{done} clocks after the stub, {:.0} s: {} of {} events agree, {} value(s) given; {}",
            began.elapsed().as_secs_f64(),
            out.agreed,
            retired + rtl.len(),
            out.patches.values().sum::<u64>(),
            console.status()
        );
        if let Some(d) = part.divergence {
            out.divergence = Some(format!("{retired} events before this: {d}"));
            retired += rtl.len();
            break;
        }
        retired += rtl.len();
        // A value given that is not time is a difference of the
        // machine's, and everything after it computes the RTL's answer
        // on both: there is no point simulating on.
        if !out.untimely().is_empty() {
            break;
        }
    }
    let took = began.elapsed().as_secs_f64();
    console.check_sdram();
    println!(
        "{stub_clocks} clocks of stub, then {ran} clocks in {took:.0} s: the RTL retired \
         {retired} events of the ROM's boot code, of which {} agreed with the executor; the \
         executor has taken {} steps",
        out.agreed,
        m.steps()
    );
    println!("the RTL console: {}", console.status());
    if std::env::var_os("RETICLE_N64_LOCKSTEP_PROBE").is_some() {
        for name in std::env::var("RETICLE_N64_LOCKSTEP_PROBE")
            .unwrap_or_default()
            .split(',')
        {
            let found = console
                .sim
                .nets()
                .into_iter()
                .find(|(path, _)| path.ends_with(name));
            match found {
                Some((path, net)) => println!("  {path} = {:#x}", console.get(net)),
                None => println!("  no net ends `{name}`"),
            }
        }
    }
    println!(
        "the executor's text: {:?}; its next instruction is at {:#x}",
        m.text(),
        m.cpu.pc
    );
    println!("the RTL's text: {:?}", console.text());
    for (patch, times) in &out.patches {
        let (ours, theirs) = out.first[patch];
        println!(
            "  given the RTL's value {times} time(s): pc {:#x}, instruction {:#010x}, \
             reading {:#010x}; the first time the executor had {ours:#x} and the RTL {theirs:#x}",
            patch.pc, patch.insn, patch.addr
        );
    }
    if let Some(d) = &out.divergence {
        println!("DIVERGENCE: {d}");
    }
    assert!(out.divergence.is_none(), "the two diverged");
    // Every value given is time ...
    let untimely = out.untimely();
    for (patch, times, (ours, theirs)) in &untimely {
        println!(
            "NOT TIME: given the RTL's value {times} time(s) at pc {:#x}, instruction \
             {:#010x}, reading {:#010x}: the executor had {ours:#x} and the RTL {theirs:#x}",
            patch.pc, patch.insn, patch.addr
        );
    }
    assert!(
        untimely.is_empty(),
        "{} value(s) given to the executor are not time",
        untimely.len()
    );
    // ... and the ROM, which decides each of its tests itself against a
    // console, failed none on the RTL. Its failures print as "Test 'NAME'
    // failed…"; the executor alone fails none of them
    // (`tests/n64_executor.rs`). This is the witness the patches could
    // hide, and it holds whatever they were.
    let text = console.text();
    let failed: Vec<&str> = text.lines().filter(|l| l.starts_with("Test '")).collect();
    assert!(
        failed.is_empty(),
        "the ROM reported {} failure(s) on the RTL:\n  {}",
        failed.len(),
        failed.join("\n  ")
    );
}
