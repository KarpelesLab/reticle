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

    /// Whether this patch is a load from the cartridge bus. The only
    /// difference the two machines have there is the open-bus latch of a
    /// written word, which the executor times in retired steps and the
    /// RTL in clocks (README.md, "Temp value decay"): no constant
    /// reconciles them across cache states, so a run measuring the rest
    /// of the console past that test lets such a read through. Cart reads
    /// of ROM data itself agree — `cart: Read32`/`16`/`8` pass — and this
    /// is never time; the strict run still stops at it.
    fn is_cart_openbus(&self) -> bool {
        let load = matches!(self.insn >> 26, 0x20..=0x27 | 0x37);
        load && (0x0500_0000..=0x1FBF_FFFF).contains(&(self.addr & 0x1FFF_FFFF))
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
            assert_eq!(console.rdram_word(0x308), m.bus.rdram_word(0x308));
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

/// A program that loads the RSP's microcode and its operands into IMEM and
/// DMEM with the **RSP's own DMA** rather than by the processor writing the
/// memories, starts it with its **BREAK interrupt** armed, and sees that
/// interrupt reach MI after it halts.
///
/// The microcode is the scalar one of `rsp_program` (it sums the numbers 1
/// to 8 and stores 36 at DMEM `0x40`, then `BREAK`s). The processor stages
/// the microcode and the operands into RDRAM through the uncached segment
/// — so they are in RDRAM, not a dirty cache line, when the DMA reads it —
/// then programs an SP DMA of the microcode into IMEM and a second of the
/// operands into DMEM, each polled to completion through SP_DMA_BUSY (a
/// timed register the lockstep lets differ). It arms the break interrupt
/// in the same SP_STATUS write that clears HALT, waits, polls HALT, reads
/// the sum back and checks it against 36, and reads MI_INTERRUPT and checks
/// the SP bit the BREAK raised.
fn rsp_dma_program() -> Image {
    let microcode = assemble(
        "
        addiu t0, zero, 0
        addiu t1, zero, 0
        addiu t2, zero, 8
loop:   lw    t3, 0(t1)
        addu  t0, t0, t3
        addiu t1, t1, 4
        addiu t2, t2, -1
        bnez  t2, loop
        nop
        sw    t0, 0x40(zero)
        break
",
        0,
        &[],
    )
    .expect("the RSP DMA microcode assembles");
    let ucode: Vec<String> = microcode
        .words
        .iter()
        .map(|w| format!("{w:#010x}"))
        .collect();

    const SUM: u64 = 36;

    let body = format!(
        "
main:
# Stage the microcode into RDRAM at phys 0x300000, through the uncached
# segment so it is in RDRAM when the DMA reads it.
        la    t0, ucode
        li    t1, 0xA0300000
        li    t2, {nwords}
stm:    lw    t3, 0(t0)
        sw    t3, 0(t1)
        addiu t0, t0, 4
        addiu t1, t1, 4
        addiu t2, t2, -1
        bnez  t2, stm
        nop

# Stage the eight operands (1..8) into RDRAM at phys 0x301000.
        li    t1, 0xA0301000
        li    t3, 1
        li    t2, 8
sto:    sw    t3, 0(t1)
        addiu t1, t1, 4
        addiu t3, t3, 1
        addiu t2, t2, -1
        bnez  t2, sto
        nop

# SP DMA the microcode from RDRAM 0x300000 into IMEM.
        li    t0, 0xA4040000           # SP_MEM_ADDR
        li    t1, 0x1000               # IMEM, offset 0
        sw    t1, 0(t0)
        li    t1, 0x00300000           # SP_DRAM_ADDR
        sw    t1, 4(t0)
        li    t1, {imem_len}           # SP_RD_LEN = bytes - 1
        sw    t1, 8(t0)
dma1:   lw    t1, 0x18(t0)             # SP_DMA_BUSY
        bnez  t1, dma1
        nop

# SP DMA the operands from RDRAM 0x301000 into DMEM.
        li    t1, 0x0000               # DMEM, offset 0
        sw    t1, 0(t0)
        li    t1, 0x00301000
        sw    t1, 4(t0)
        li    t1, 31                   # eight words
        sw    t1, 8(t0)
dma2:   lw    t1, 0x18(t0)
        bnez  t1, dma2
        nop

# Point the RSP at IMEM, then clear HALT and arm the break interrupt in one
# write.
        li    t0, 0xA4080000           # SP_PC
        sw    zero, 0(t0)
        li    t0, 0xA4040010           # SP_STATUS
        li    t1, 0x101                 # clear HALT (bit 0) and set INTR-on-BREAK (bit 8)
        sw    t1, 0(t0)

# Let enough processor steps pass for the executor's RSP to finish.
        li    t2, 64
wait:   addiu t2, t2, -1
        bnez  t2, wait
        nop

# See it halted.
poll:   lw    t1, 0(t0)                # SP_STATUS
        andi  t1, t1, 1                 # HALT
        beqz  t1, poll
        nop

# The sum it stored.
        li    t0, 0xA4000040
        lw    v0, 0(t0)
        li    t1, {SUM}
        bne   v0, t1, bad
        nop

# The BREAK interrupt reached MI.
        li    t0, MI_BASE
        lw    t1, 8(t0)                 # MI_INTERRUPT
        andi  t1, t1, 1                 # the SP bit
        beqz  t1, bad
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
ok:     .ascii \"DMA ok\\n\"
no:     .ascii \"DMA no\\n\"
ucode:  .word {ucode}
",
        nwords = ucode.len(),
        imem_len = ucode.len() * 4 - 1,
        ucode = ucode.join(", "),
    );
    assemble(&format!("{PRELUDE}\n{body}"), ENTRY, &[])
        .unwrap_or_else(|e| panic!("the RSP DMA program: {e}"))
}

#[test]
fn a_program_dmas_microcode_and_takes_the_rsp_interrupt() {
    if !example() {
        return;
    }
    let program = rsp_dma_program();
    let (out, clocks) = program_in_lockstep(&program, "DMA ok\n", 400_000);
    // "DMA ok" prints only if the RSP's DMA loaded IMEM and DMEM out of
    // RDRAM (the processor never wrote either memory), the microcode then
    // summed to the hand-computed 36, and the BREAK with its interrupt armed
    // raised the SP bit of MI_INTERRUPT — every retired processor
    // instruction held to the executor, with only the timed SP_DMA_BUSY,
    // SP_STATUS and MI_INTERRUPT polls let differ. What it does not cover:
    // the DMA's own byte-level corners (skip/wrap, misalignment), which
    // `tests/ip_n64_rsp.rs` holds the RSP to alone; the interrupt reaching
    // the processor's Cause through MI's mask (it is read from MI, not taken
    // as a CPU interrupt here); and single-step.
    println!(
        "the RSP DMA'd its microcode, ran it and interrupted on BREAK: {} events, {clocks} clocks",
        out.agreed
    );
}

/// A program that runs more of the RSP's vector unit than
/// `a_program_runs_the_rsp_vector_unit`: a **multiply-accumulate** chain
/// (`VMUDH` then `VMADH`), an **element broadcast** (`VADD` of a vector and
/// one lane of another), a logical op (`VXOR`), a compare that writes VCC
/// (`VLT`) and a merge that reads it (`VMRG`). Every result is worked out
/// by hand and stored with `SQV` for the processor to check.
///
/// With A = [1..8], B = [10,20,…,80], C = [1,…,1]:
/// * `VADD v0, B[0]` broadcasts B's lane 0 (10) to every lane: A + 10 =
///   [11,12,…,18];
/// * `VMUDH` leaves A·B = [10,40,90,160,250,360,490,640] in the middle of
///   the accumulator and the register; `VMADH` adds A·C = A, so the next
///   register is A·B + A = [11,42,93,164,255,366,497,648];
/// * `VXOR` of two bit patterns P and Q, lane by lane;
/// * `VLT` of A and B writes the smaller of each lane (all of A, since
///   A < B everywhere) and sets every VCC bit;
/// * `VMRG` with that VCC picks the first source in every lane: P;
/// * `LDV` reads A back eight bytes at a time into the low and high halves
///   of a register (the second with element 8), and `SDV` writes those two
///   halves out, so both round-trip to A.
fn rsp_vector2_program() -> Image {
    let microcode = assemble(
        "
        ctc2  zero, 0               # VCO = 0
        addiu t0, zero, 0x00        # &A
        addiu t1, zero, 0x10        # &B
        addiu t2, zero, 0x20        # &C
        addiu t3, zero, 0x30        # &P
        addiu t4, zero, 0x40        # &Q
        lqv   v0, 0(t0)
        lqv   v1, 0(t1)
        lqv   v2, 0(t2)
        lqv   v3, 0(t3)
        lqv   v4, 0(t4)
        vadd  v5, v0, v1[8]         # A + broadcast(B, lane 0) = A + 10
        vmudh v6, v0, v1            # A * B, into the accumulator and v6
        vmadh v7, v0, v2            # + A * C: v7 = A*B + A
        vxor  v8, v3, v4            # P ^ Q
        vlt   v9, v0, v1            # min lane-wise = A; VCC all ones
        vmrg  v10, v3, v4           # VCC picks P everywhere
        ldv   v11, 0(t0)            # A[0..3] into lanes 0..3
        ldv   v11[8], 1(t0)         # A[4..7] into lanes 4..7 (offset 1 << 3 = 8)
        addiu s0, zero, 0x50
        addiu s1, zero, 0x60
        addiu s2, zero, 0x70
        addiu s3, zero, 0x80
        addiu s4, zero, 0x90
        addiu s5, zero, 0xA0
        addiu s6, zero, 0xB0
        addiu s7, zero, 0xC0
        sqv   v5, 0(s0)
        sqv   v6, 0(s1)
        sqv   v7, 0(s2)
        sqv   v8, 0(s3)
        sqv   v9, 0(s4)
        sqv   v10, 0(s5)
        sqv   v11, 0(s6)            # the LDV round-trip = A
        sdv   v11, 0(s7)            # A[0..3] as a doubleword
        sdv   v11[8], 1(s7)         # A[4..7] as a doubleword (offset 1 << 3 = 8)
        break
",
        0,
        &[],
    )
    .expect("the RSP vector2 microcode assembles");
    let words: Vec<String> = microcode
        .words
        .iter()
        .map(|w| format!("{w:#010x}"))
        .collect();

    let body = format!(
        "
main:
# Copy the microcode into IMEM.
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

# Fill DMEM with the five operand vectors (twenty words).
        la    t0, operands
        li    t1, 0xA4000000
        li    t2, 20
op:     lw    t3, 0(t0)
        sw    t3, 0(t1)
        addiu t0, t0, 4
        addiu t1, t1, 4
        addiu t2, t2, -1
        bnez  t2, op
        nop

# Run the RSP.
        li    t0, 0xA4080000
        sw    zero, 0(t0)
        li    t0, 0xA4040010
        li    t1, 1
        sw    t1, 0(t0)

        li    t2, 80
wait:   addiu t2, t2, -1
        bnez  t2, wait
        nop

poll:   lw    t1, 0(t0)
        andi  t1, t1, 1
        beqz  t1, poll
        nop

# Check the thirty-two result words against the hand table.
        la    t4, expect
        li    t0, 0xA4000050
        li    t2, 32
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
show:   li    a1, 7
        jal   print
        nop
done:   b     done
        nop
ok:     .ascii \"VU2 ok\\n\"
no:     .ascii \"VU2 no\\n\"
operands:
        .word 0x00010002, 0x00030004, 0x00050006, 0x00070008   # A = 1..8
        .word 0x000A0014, 0x001E0028, 0x0032003C, 0x00460050   # B = 10..80
        .word 0x00010001, 0x00010001, 0x00010001, 0x00010001   # C = 1
        .word 0xF0F00FF0, 0xFFFF0000, 0x12345678, 0xAAAA5555   # P
        .word 0x0F0FF00F, 0x1234FFFF, 0x12341234, 0x5555AAAA   # Q
expect:
        .word 0x000B000C, 0x000D000E, 0x000F0010, 0x00110012   # A + 10
        .word 0x000A0028, 0x005A00A0, 0x00FA0168, 0x01EA0280   # A * B
        .word 0x000B002A, 0x005D00A4, 0x00FF016E, 0x01F10288   # A*B + A
        .word 0xFFFFFFFF, 0xEDCBFFFF, 0x0000444C, 0xFFFFFFFF   # P ^ Q
        .word 0x00010002, 0x00030004, 0x00050006, 0x00070008   # min = A
        .word 0xF0F00FF0, 0xFFFF0000, 0x12345678, 0xAAAA5555   # merge = P
        .word 0x00010002, 0x00030004, 0x00050006, 0x00070008   # LDV round-trip = A
        .word 0x00010002, 0x00030004, 0x00050006, 0x00070008   # SDV round-trip = A
ucode:  .word {ucode}
",
        nwords = words.len(),
        ucode = words.join(", "),
    );
    assemble(&format!("{PRELUDE}\n{body}"), ENTRY, &[])
        .unwrap_or_else(|e| panic!("the RSP vector2 program: {e}"))
}

#[test]
fn a_program_runs_more_of_the_rsp_vector_unit() {
    if !example() {
        return;
    }
    let program = rsp_vector2_program();
    let (out, clocks) = program_in_lockstep(&program, "VU2 ok\n", 400_000);
    // "VU2 ok" prints only if the multiply-accumulate chain, the element
    // broadcast, the logical op, the VCC-writing compare, the VCC-reading
    // merge and the LDV/SDV doubleword round-trips all produced the exact
    // halfwords worked out by hand, and the thirty-two result words read
    // back agree with the executor step for step (a divergence in any of
    // them is not a timed register and ends the run). What it does not
    // cover: the saturating clamps (these values do not overflow a
    // halfword), the reciprocals and VMOV, the clips (VCH/VCL/VCR) and VSAR,
    // the half- and quarter-broadcast elements (2..7), and the vector loads
    // and stores other than LQV/SQV/LDV/SDV — `tests/ip_n64_rsp.rs` sweeps
    // all of those against the executor. As with the other RSP tests, the
    // RTL and executor are one reading; the hand halfwords are what make
    // these ops independent of it.
    println!(
        "more of the RSP vector unit ran and halted: {} events agreed in {clocks} clocks",
        out.agreed
    );
}

/// A program that runs the RSP vector unit's **saturating clamps**, its
/// single-lane **`VMOV`**, **`VSAR`** reading the accumulator's three
/// parts, and the **half- and quarter-broadcast** element selectors — the
/// items `a_program_runs_more_of_the_rsp_vector_unit` left for
/// `tests/ip_n64_rsp.rs`, now driven through the console and each pinned
/// to a vector worked out by hand.
///
/// With VCO cleared first (so no carry-in):
/// * `VADD P, Q` and `VSUB P, Q`, where P and Q are chosen so each clamps
///   both ways: `0x7FFF + 0x7FFF` and `0x4000 + 0x4000` saturate to
///   `0x7FFF`, `0x8000 + 0x8000` and `0x8000 + 0xFFFF` to `0x8000`;
///   `0x7FFF − 0x8000` to `0x7FFF` and `0x8000 − 0x7FFF` to `0x8000`;
/// * `VMULF M, M` with `M = 0x8000` (−1 in Q0.15) everywhere, whose
///   `−1 × −1` rounds to `0x8000_8000` in the accumulator and clamps to
///   `0x7FFF` — the unit's signed-fraction saturation;
/// * `VMOV v6[3], v5[0]` copies one lane (lane 3 of B into a register
///   holding C) and leaves the other seven;
/// * `VMUDH X, Y` leaves `(X·Y) << 16` in the accumulator and `VSAR`
///   reads its high (`0x0001`), middle (`0x2340`) and low (`0x0000`)
///   thirds with elements 8, 9 and 10;
/// * `VADD Z, B[e]` with Z zero broadcasts B through the half selector
///   (`e = 2`) and two quarter selectors (`e = 4`, `e = 5`), so a lane
///   takes `B[(i&6)|0]`, `B[(i&4)|0]` and `B[(i&4)|1]`.
///
/// "VU3 ok" prints only if every one of those forty result words matched
/// the hand table, held step for step to the executor.
fn rsp_vector3_program() -> Image {
    let microcode = assemble(
        "
        ctc2  zero, 0               # VCO = 0
        addiu t0, zero, 0x00        # &P
        addiu t1, zero, 0x10        # &Q
        addiu t2, zero, 0x20        # &M = 0x8000 (−1 in Q0.15)
        addiu t3, zero, 0x30        # &X
        addiu t4, zero, 0x40        # &Y
        addiu t5, zero, 0x50        # &B (broadcast source)
        addiu t6, zero, 0x60        # &C (VMOV destination's other lanes)
        addiu t7, zero, 0x70        # &Z = 0
        lqv   v0, 0(t0)
        lqv   v1, 0(t1)
        lqv   v2, 0(t2)
        lqv   v3, 0(t3)
        lqv   v4, 0(t4)
        lqv   v5, 0(t5)
        lqv   v6, 0(t6)
        lqv   v7, 0(t7)
        vadd  v8, v0, v1            # clamps, both ways
        vsub  v9, v0, v1           # clamps, both ways
        vmulf v10, v2, v2          # −1 × −1 saturates to 0x7FFF
        vmov  v6[3], v5[0]         # lane 3 of C <- B[3]; the rest stay C
        vmudh v11, v3, v4          # accumulator = (X·Y) << 16
        vsar  v12, v0, v0[8]       # accumulator bits 47:32
        vsar  v13, v0, v0[9]       # accumulator bits 31:16
        vsar  v14, v0, v0[10]      # accumulator bits 15:0
        vadd  v15, v7, v5[2]       # half broadcast of B
        vadd  v16, v7, v5[4]       # quarter broadcast of B
        vadd  v17, v7, v5[5]       # quarter broadcast of B (odd)
        addiu s0, zero, 0x100
        sqv   v8, 0(s0)
        sqv   v9, 1(s0)
        sqv   v10, 2(s0)
        sqv   v6, 3(s0)
        sqv   v12, 4(s0)
        sqv   v13, 5(s0)
        sqv   v14, 6(s0)
        sqv   v15, 7(s0)
        sqv   v16, 8(s0)
        sqv   v17, 9(s0)
        break
",
        0,
        &[],
    )
    .expect("the RSP vector3 microcode assembles");
    let words: Vec<String> = microcode
        .words
        .iter()
        .map(|w| format!("{w:#010x}"))
        .collect();

    let body = format!(
        "
main:
# Copy the microcode into IMEM.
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

# Fill DMEM with the eight operand vectors (thirty-two words).
        la    t0, operands
        li    t1, 0xA4000000
        li    t2, 32
op:     lw    t3, 0(t0)
        sw    t3, 0(t1)
        addiu t0, t0, 4
        addiu t1, t1, 4
        addiu t2, t2, -1
        bnez  t2, op
        nop

# Run the RSP.
        li    t0, 0xA4080000
        sw    zero, 0(t0)
        li    t0, 0xA4040010
        li    t1, 1
        sw    t1, 0(t0)

        li    t2, 80
wait:   addiu t2, t2, -1
        bnez  t2, wait
        nop

poll:   lw    t1, 0(t0)
        andi  t1, t1, 1
        beqz  t1, poll
        nop

# Check the forty result words against the hand table.
        la    t4, expect
        li    t0, 0xA4000100
        li    t2, 40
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
show:   li    a1, 7
        jal   print
        nop
done:   b     done
        nop
ok:     .ascii \"VU3 ok\\n\"
no:     .ascii \"VU3 no\\n\"
operands:
        .word 0x7FFF7FFF, 0x80008000, 0x40007FFF, 0x80008000   # P
        .word 0x7FFF0001, 0x8000FFFF, 0x40008000, 0x7FFF8000   # Q
        .word 0x80008000, 0x80008000, 0x80008000, 0x80008000   # M = -1
        .word 0x12341234, 0x12341234, 0x12341234, 0x12341234   # X
        .word 0x00100010, 0x00100010, 0x00100010, 0x00100010   # Y
        .word 0x00B000B1, 0x00B200B3, 0x00B400B5, 0x00B600B7   # B
        .word 0x00C000C1, 0x00C200C3, 0x00C400C5, 0x00C600C7   # C
        .word 0x00000000, 0x00000000, 0x00000000, 0x00000000   # Z
expect:
        .word 0x7FFF7FFF, 0x80008000, 0x7FFFFFFF, 0xFFFF8000   # VADD
        .word 0x00007FFE, 0x00008001, 0x00007FFF, 0x80000000   # VSUB
        .word 0x7FFF7FFF, 0x7FFF7FFF, 0x7FFF7FFF, 0x7FFF7FFF   # VMULF
        .word 0x00C000C1, 0x00C200B3, 0x00C400C5, 0x00C600C7   # VMOV lane 3
        .word 0x00010001, 0x00010001, 0x00010001, 0x00010001   # VSAR high
        .word 0x23402340, 0x23402340, 0x23402340, 0x23402340   # VSAR mid
        .word 0x00000000, 0x00000000, 0x00000000, 0x00000000   # VSAR low
        .word 0x00B000B0, 0x00B200B2, 0x00B400B4, 0x00B600B6   # B[2] half
        .word 0x00B000B0, 0x00B000B0, 0x00B400B4, 0x00B400B4   # B[4] quarter
        .word 0x00B100B1, 0x00B100B1, 0x00B500B5, 0x00B500B5   # B[5] quarter
ucode:  .word {ucode}
",
        nwords = words.len(),
        ucode = words.join(", "),
    );
    assemble(&format!("{PRELUDE}\n{body}"), ENTRY, &[])
        .unwrap_or_else(|e| panic!("the RSP vector3 program: {e}"))
}

#[test]
fn a_program_runs_the_rsp_saturating_clamps_and_more() {
    if !example() {
        return;
    }
    let program = rsp_vector3_program();
    let (out, clocks) = program_in_lockstep(&program, "VU3 ok\n", 400_000);
    // "VU3 ok" prints only if the saturating VADD/VSUB (both clamp
    // directions), VMULF's −1×−1 saturation, the single-lane VMOV, VSAR's
    // three accumulator reads and the half- and quarter-broadcast
    // selectors all produced the exact halfwords worked out by hand, and
    // the forty result words agree with the executor step for step. What
    // it does not catch: VMULU/VMACU and the other accumulate clamps, the
    // clips and reciprocals (the next test), broadcast elements it does
    // not use, and a fault both the RTL and the executor share away from
    // the hand values — `tests/ip_n64_rsp.rs` sweeps the full arithmetic
    // corpus.
    println!(
        "the RSP clamps, VMOV, VSAR and broadcasts ran {} events in {clocks} clocks",
        out.agreed
    );
}

/// A program that runs the RSP vector unit's **clips**: `VCH` and `VCR`
/// each clamp a lane of `vs` to plus-and-minus the matching lane of `vt`,
/// and `VCL` completes a thirty-two-bit clip that `VCH` begins on the
/// high halves. Each result is worked out by hand from the unit's rules
/// (`tests/n64/rsp.rs`) and held, step for step, to the executor.
///
/// `VCH v0, v1` and `VCR v0, v1` run on the same operands, which span
/// every branch — `vs` and `vt` of the same sign and of opposite signs,
/// `vs` inside the range and past each bound — so their outputs differ
/// where the two clips differ (lanes 1 and 2, where `VCR` clamps to the
/// ones'-complement of `vt` and `VCH` to its negation). Then a genuine
/// thirty-two-bit clip: `VCH` on the high halves of four signed 32-bit
/// values against `±0x3000` sets the flags, and `VCL` on the low halves
/// produces the low sixteen bits of each clamped value —
/// `0x1_5000 → +0x3000`, `0x1000` kept, `-0x1_5000 → -0x3000` (low
/// `0xD000`), `-0x1000` kept (low `0xF000`) — so the `VCL` word depends on
/// the `VCH` that preceded it and is not merely a repeat of it.
fn rsp_clip_program() -> Image {
    let microcode = assemble(
        "
        ctc2  zero, 0               # VCO = 0 (VCH sets its own anyway)
        addiu t0, zero, 0x00        # &VS  (for VCH/VCR)
        addiu t1, zero, 0x10        # &VT
        addiu t2, zero, 0x20        # &VS_HI (32-bit clip, high halves)
        addiu t3, zero, 0x30        # &VS_LO (low halves)
        addiu t4, zero, 0x40        # &VT_HI
        addiu t5, zero, 0x50        # &VT_LO
        lqv   v0, 0(t0)
        lqv   v1, 0(t1)
        lqv   v2, 0(t2)
        lqv   v3, 0(t3)
        lqv   v4, 0(t4)
        lqv   v5, 0(t5)
        vch   v6, v0, v1           # clip vs to +/- vt (negation bound)
        vcr   v7, v0, v1           # clip vs to +/- vt (ones'-complement)
        vch   v8, v2, v4           # 32-bit clip, high halves: sets flags
        vcl   v9, v3, v5           # 32-bit clip, low halves: uses them
        addiu s0, zero, 0x100
        sqv   v6, 0(s0)
        sqv   v7, 1(s0)
        sqv   v8, 2(s0)
        sqv   v9, 3(s0)
        break
",
        0,
        &[],
    )
    .expect("the RSP clip microcode assembles");
    let words: Vec<String> = microcode
        .words
        .iter()
        .map(|w| format!("{w:#010x}"))
        .collect();

    let body = format!(
        "
main:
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

        la    t0, operands
        li    t1, 0xA4000000
        li    t2, 24
op:     lw    t3, 0(t0)
        sw    t3, 0(t1)
        addiu t0, t0, 4
        addiu t1, t1, 4
        addiu t2, t2, -1
        bnez  t2, op
        nop

        li    t0, 0xA4080000
        sw    zero, 0(t0)
        li    t0, 0xA4040010
        li    t1, 1
        sw    t1, 0(t0)

        li    t2, 80
wait:   addiu t2, t2, -1
        bnez  t2, wait
        nop

poll:   lw    t1, 0(t0)
        andi  t1, t1, 1
        beqz  t1, poll
        nop

        la    t4, expect
        li    t0, 0xA4000100
        li    t2, 16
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
show:   li    a1, 7
        jal   print
        nop
done:   b     done
        nop
ok:     .ascii \"VCP ok\\n\"
no:     .ascii \"VCP no\\n\"
operands:
        .word 0x00030002, 0xFFFB0003, 0x0005FFFB, 0x000A0003   # VS
        .word 0xFFFDFFFD, 0x00030003, 0xFFFDFFFD, 0x00030003   # VT
        .word 0x00010000, 0xFFFEFFFF, 0x00010000, 0xFFFEFFFF   # VS_HI
        .word 0x50001000, 0xB000F000, 0x50001000, 0xB000F000   # VS_LO
        .word 0x00000000, 0x00000000, 0x00000000, 0x00000000   # VT_HI
        .word 0x30003000, 0x30003000, 0x30003000, 0x30003000   # VT_LO
expect:
        .word 0x00030003, 0xFFFD0003, 0x0005FFFB, 0x00030003   # VCH
        .word 0x00030002, 0xFFFC0003, 0x0005FFFB, 0x00030003   # VCR
        .word 0x00000000, 0x00000000, 0x00000000, 0x00000000   # VCH high
        .word 0x30001000, 0xD000F000, 0x30001000, 0xD000F000   # VCL low
ucode:  .word {ucode}
",
        nwords = words.len(),
        ucode = words.join(", "),
    );
    assemble(&format!("{PRELUDE}\n{body}"), ENTRY, &[])
        .unwrap_or_else(|e| panic!("the RSP clip program: {e}"))
}

#[test]
fn a_program_runs_the_rsp_clips() {
    if !example() {
        return;
    }
    let program = rsp_clip_program();
    let (out, clocks) = program_in_lockstep(&program, "VCP ok\n", 400_000);
    // "VCP ok" prints only if VCH and VCR clipped to the exact halfwords
    // worked out by hand (and differed where the two clips differ), and
    // VCL completed a 32-bit clip whose low words depend on VCH's flags —
    // all held to the executor step for step. What it does not catch: the
    // VCE equal-to-ones' corner of VCL that these operands do not reach,
    // and a fault both machines share away from the hand values —
    // `tests/ip_n64_rsp.rs` sweeps the clips over the full corpus.
    println!("the RSP clips ran {} events in {clocks} clocks", out.agreed);
}

/// A program that runs the RSP vector unit's **reciprocals** — `VRCP`,
/// `VRCPL`, `VRCPH` and `VRSQ`, `VRSQL`, `VRSQH` — through the console,
/// pinned at the two inputs whose results the unit's algorithm fixes
/// without its lookup table: zero, where every reciprocal returns
/// `0x7FFF_FFFF`, and `-32768`, where it returns `0xFFFF_0000`
/// (`tests/n64/rsp.rs`, `Rsp::reciprocal`).
///
/// A single-precision reciprocal leaves its low sixteen bits in the
/// destination lane and its high sixteen in the divide-out latch, which
/// the paired `…H` form reads back; the double-precision `VRCPL`/`VRSQL`
/// take the high half from a preceding `…H` and the low half from their
/// own operand. So `VRCP 0` then `VRCPH` recover `0xFFFF` and `0x7FFF`,
/// `VRCP -32768` then `VRCPH` recover `0x0000` and `0xFFFF`, the two
/// square-root forms the same, and a `VRCPH`/`VRCPL` (and `VRSQH`/`VRSQL`)
/// pair over a zero doubleword leaves `0xFFFF` low. Every one of the
/// twelve result words is worked out by hand and held to the executor
/// step for step.
///
/// The table-driven results for other inputs are **not** pinned here —
/// they rest on the reciprocal tables, which `tests/ip_n64_rsp.rs` holds
/// to the executor over all 65 536 inputs of each; what this adds is that
/// the reciprocal instructions decode and run, and hit those two
/// algorithmic special cases, with the RSP embedded in the console.
fn rsp_reciprocal_program() -> Image {
    let microcode = assemble(
        "
        addiu t0, zero, 0x00        # &IN  (lane 0 = 0, lane 1 = -32768)
        addiu t7, zero, 0x10        # &Z   (zeros, to clear the result regs)
        lqv   v0, 0(t0)
        lqv   v2, 0(t7)             # v2 = 0: single-precision low halves
        lqv   v3, 0(t7)             # v3 = 0: the paired high halves
        lqv   v4, 0(t7)             # v4 = 0: double-precision results
        vrcp  v2[0], v0[0]          # 1 / 0  -> low  0xFFFF; latch 0x7FFF
        vrcph v3[0], v0[0]          #           high 0x7FFF
        vrcp  v2[1], v0[1]          # 1 / -32768 -> low 0x0000; latch 0xFFFF
        vrcph v3[1], v0[1]          #           high 0xFFFF
        vrsq  v2[2], v0[0]          # rsqrt 0 -> low 0xFFFF; latch 0x7FFF
        vrsqh v3[2], v0[0]          #           high 0x7FFF
        vrsq  v2[3], v0[1]          # rsqrt -32768 -> low 0x0000; latch 0xFFFF
        vrsqh v3[3], v0[1]          #           high 0xFFFF
        vrcph v4[0], v0[0]          # double VRCP: take high (0), read latch
        vrcpl v4[1], v0[0]          #   low half 0 -> 1 / 0 low 0xFFFF
        vrsqh v4[2], v0[0]          # double VRSQ: take high (0), read latch
        vrsql v4[3], v0[0]          #   low half 0 -> rsqrt 0 low 0xFFFF
        addiu s0, zero, 0x100
        sqv   v2, 0(s0)
        sqv   v3, 1(s0)
        sqv   v4, 2(s0)
        break
",
        0,
        &[],
    )
    .expect("the RSP reciprocal microcode assembles");
    let words: Vec<String> = microcode
        .words
        .iter()
        .map(|w| format!("{w:#010x}"))
        .collect();

    let body = format!(
        "
main:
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

        la    t0, operands
        li    t1, 0xA4000000
        li    t2, 8
op:     lw    t3, 0(t0)
        sw    t3, 0(t1)
        addiu t0, t0, 4
        addiu t1, t1, 4
        addiu t2, t2, -1
        bnez  t2, op
        nop

        li    t0, 0xA4080000
        sw    zero, 0(t0)
        li    t0, 0xA4040010
        li    t1, 1
        sw    t1, 0(t0)

        li    t2, 80
wait:   addiu t2, t2, -1
        bnez  t2, wait
        nop

poll:   lw    t1, 0(t0)
        andi  t1, t1, 1
        beqz  t1, poll
        nop

        la    t4, expect
        li    t0, 0xA4000100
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
show:   li    a1, 7
        jal   print
        nop
done:   b     done
        nop
ok:     .ascii \"RCP ok\\n\"
no:     .ascii \"RCP no\\n\"
operands:
        .word 0x00008000, 0x00000000, 0x00000000, 0x00000000   # IN
        .word 0x00000000, 0x00000000, 0x00000000, 0x00000000   # Z
expect:
        .word 0xFFFF0000, 0xFFFF0000, 0x00000000, 0x00000000   # lows
        .word 0x7FFFFFFF, 0x7FFFFFFF, 0x00000000, 0x00000000   # highs
        .word 0xFFFFFFFF, 0x7FFFFFFF, 0x00000000, 0x00000000   # double
ucode:  .word {ucode}
",
        nwords = words.len(),
        ucode = words.join(", "),
    );
    assemble(&format!("{PRELUDE}\n{body}"), ENTRY, &[])
        .unwrap_or_else(|e| panic!("the RSP reciprocal program: {e}"))
}

#[test]
fn a_program_runs_the_rsp_reciprocals() {
    if !example() {
        return;
    }
    let program = rsp_reciprocal_program();
    let (out, clocks) = program_in_lockstep(&program, "RCP ok\n", 400_000);
    // "RCP ok" prints only if VRCP/VRCPL/VRCPH and VRSQ/VRSQL/VRSQH
    // decoded and ran, and the two algorithmic special cases (input 0 and
    // -32768) left the exact 0x7FFF_FFFF and 0xFFFF_0000 worked out by
    // hand, with the single- and double-precision latch hand-off between
    // the low and high forms — all held to the executor step for step.
    // What it does not catch: the table-driven reciprocal of any other
    // input, which rests on the shared reading of the tables and is held
    // exhaustively only in `tests/ip_n64_rsp.rs`.
    println!(
        "the RSP reciprocals ran {} events in {clocks} clocks",
        out.agreed
    );
}

/// A program that runs the RSP's **vector loads and stores other than
/// `LQV`/`SQV`/`LDV`/`SDV`** — the byte-into-each-lane loads `LPV`, `LUV`
/// and `LHV`, the packed `LFV`, the load-right `LRV`, and the rotating
/// `SWV` and transposing `STV` stores — against a byte pattern worked out
/// by hand and held, step for step, to the executor.
///
/// DMEM holds the sixteen bytes `01 02 … 10`. From them:
/// * `LPV` puts each of the first eight bytes in a lane's high byte
///   (`<< 8`), `LUV` and `LHV` shift by seven, and `LHV` takes every
///   other byte;
/// * `LFV` packs four bytes into alternating lanes;
/// * `LRV` from an address twelve past the line loads those twelve bytes
///   into the register's tail, leaving the first four zero;
/// * `SWV` writes all sixteen bytes of the `LPV` result starting three
///   past an eight-byte boundary, so they wrap within it;
/// * `STV` writes lane *k* of register `v8+k` — eight registers each
///   holding a distinct constant — so the sixteen bytes are a transpose.
///
/// The RSP copies the `SWV` and `STV` results next to the loads, and the
/// processor checks all twenty-eight result words against the hand table.
fn rsp_loadstore_program() -> Image {
    let microcode = assemble(
        "
        addiu t0, zero, 0x00        # &pattern (01..10)
        addiu t1, zero, 0x0C        # LRV address: twelve into the line
        addiu t2, zero, 0x203       # SWV address: three past a boundary
        addiu t3, zero, 0x300       # STV address
        addiu t5, zero, 0x200       # the SWV result, to read back
        addiu t6, zero, 0x80        # the eight STV source registers
        addiu t7, zero, 0x10        # zeros, to clear the partial-load dests
        lqv   v6, 0(t7)
        lqv   v7, 0(t7)
        lpv   v1, 0(t0)
        luv   v2, 0(t0)
        lhv   v3, 0(t0)
        lfv   v6, 0(t0)
        lrv   v7, 0(t1)
        lqv   v8, 0(t6)
        lqv   v9, 1(t6)
        lqv   v10, 2(t6)
        lqv   v11, 3(t6)
        lqv   v12, 4(t6)
        lqv   v13, 5(t6)
        lqv   v14, 6(t6)
        lqv   v15, 7(t6)
        swv   v1, 0(t2)
        stv   v8, 0(t3)
        lqv   v20, 0(t5)
        lqv   v21, 0(t3)
        addiu s0, zero, 0x100
        sqv   v1, 0(s0)
        sqv   v2, 1(s0)
        sqv   v3, 2(s0)
        sqv   v6, 3(s0)
        sqv   v7, 4(s0)
        sqv   v20, 5(s0)
        sqv   v21, 6(s0)
        break
",
        0,
        &[],
    )
    .expect("the RSP load/store microcode assembles");
    let words: Vec<String> = microcode
        .words
        .iter()
        .map(|w| format!("{w:#010x}"))
        .collect();

    let body = format!(
        "
main:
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

        la    t0, operands
        li    t1, 0xA4000000
        li    t2, 64
op:     lw    t3, 0(t0)
        sw    t3, 0(t1)
        addiu t0, t0, 4
        addiu t1, t1, 4
        addiu t2, t2, -1
        bnez  t2, op
        nop

        li    t0, 0xA4080000
        sw    zero, 0(t0)
        li    t0, 0xA4040010
        li    t1, 1
        sw    t1, 0(t0)

        li    t2, 100
wait:   addiu t2, t2, -1
        bnez  t2, wait
        nop

poll:   lw    t1, 0(t0)
        andi  t1, t1, 1
        beqz  t1, poll
        nop

        la    t4, expect
        li    t0, 0xA4000100
        li    t2, 28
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
show:   li    a1, 7
        jal   print
        nop
done:   b     done
        nop
ok:     .ascii \"VLS ok\\n\"
no:     .ascii \"VLS no\\n\"
operands:
        .word 0x01020304, 0x05060708, 0x090A0B0C, 0x0D0E0F10   # 0x00: pattern
        .word 0x00000000, 0x00000000, 0x00000000, 0x00000000   # 0x10
        .word 0x00000000, 0x00000000, 0x00000000, 0x00000000   # 0x20
        .word 0x00000000, 0x00000000, 0x00000000, 0x00000000   # 0x30
        .word 0x00000000, 0x00000000, 0x00000000, 0x00000000   # 0x40
        .word 0x00000000, 0x00000000, 0x00000000, 0x00000000   # 0x50
        .word 0x00000000, 0x00000000, 0x00000000, 0x00000000   # 0x60
        .word 0x00000000, 0x00000000, 0x00000000, 0x00000000   # 0x70
        .word 0x00E000E0, 0x00E000E0, 0x00E000E0, 0x00E000E0   # 0x80: v8
        .word 0x00E100E1, 0x00E100E1, 0x00E100E1, 0x00E100E1   # 0x90: v9
        .word 0x00E200E2, 0x00E200E2, 0x00E200E2, 0x00E200E2   # 0xA0: v10
        .word 0x00E300E3, 0x00E300E3, 0x00E300E3, 0x00E300E3   # 0xB0: v11
        .word 0x00E400E4, 0x00E400E4, 0x00E400E4, 0x00E400E4   # 0xC0: v12
        .word 0x00E500E5, 0x00E500E5, 0x00E500E5, 0x00E500E5   # 0xD0: v13
        .word 0x00E600E6, 0x00E600E6, 0x00E600E6, 0x00E600E6   # 0xE0: v14
        .word 0x00E700E7, 0x00E700E7, 0x00E700E7, 0x00E700E7   # 0xF0: v15
expect:
        .word 0x01000200, 0x03000400, 0x05000600, 0x07000800   # LPV
        .word 0x00800100, 0x01800200, 0x02800300, 0x03800400   # LUV
        .word 0x00800180, 0x02800380, 0x04800580, 0x06800780   # LHV
        .word 0x00800280, 0x04800680, 0x00000000, 0x00000000   # LFV
        .word 0x00000000, 0x01020304, 0x05060708, 0x090A0B0C   # LRV
        .word 0x00080001, 0x00020003, 0x00040005, 0x00060007   # SWV
        .word 0x00E000E1, 0x00E200E3, 0x00E400E5, 0x00E600E7   # STV
ucode:  .word {ucode}
",
        nwords = words.len(),
        ucode = words.join(", "),
    );
    assemble(&format!("{PRELUDE}\n{body}"), ENTRY, &[])
        .unwrap_or_else(|e| panic!("the RSP load/store program: {e}"))
}

#[test]
fn a_program_runs_the_rsp_vector_loads_and_stores() {
    if !example() {
        return;
    }
    let program = rsp_loadstore_program();
    let (out, clocks) = program_in_lockstep(&program, "VLS ok\n", 400_000);
    // "VLS ok" prints only if LPV, LUV, LHV, LFV and LRV loaded, and SWV
    // and STV stored, the exact byte patterns worked out by hand, and the
    // twenty-eight result words agree with the executor step for step.
    // What it does not catch: these kinds at element offsets other than
    // zero and at every misalignment, and LTV (the load transpose), which
    // `tests/ip_n64_rsp.rs` sweeps; and a fault both machines share away
    // from the hand bytes.
    println!(
        "the RSP vector loads and stores ran {} events in {clocks} clocks",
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

/// A program that runs CP1 **double-precision** arithmetic and the two
/// **rounding modes** a division that does not divide evenly shows.
///
/// The doubles are loaded with `LDC1`, added, subtracted, multiplied and
/// divided, each result stored back with `SDC1` and read as two integers
/// so the whole 64-bit pattern is pinned to a number worked out by hand;
/// a single is widened to a double and a double narrowed to a single with
/// `CVT`. Then, with FCSR's rounding-mode field set to each of its four
/// values in turn, `1.0 / 3.0` and `-1.0 / 3.0` are computed in single
/// precision: the two results together name which mode was in force, and
/// all eight bit patterns are worked out by hand. "DP ok" prints only if
/// every one matched, so this is the double unit and the rounding modes
/// held to those exact numbers and, step for step, to the executor.
fn fpu_double_program() -> Image {
    // Double-precision bit patterns (IEEE 754), all exact:
    //   3.0 = 4008_0000_0000_0000   5.0 = 4014_0000_0000_0000
    //   8.0 = 4020_0000_0000_0000  15.0 = 402E_0000_0000_0000
    //   2.0 = 4000_0000_0000_0000   4.0 = 4010_0000_0000_0000
    // Single 1/3 rounds to 3EAAAAAB and truncates to 3EAAAAAA; -1/3 to
    // BEAAAAAB and BEAAAAAA. With RN both round to …AB; RZ both to …AA; RP
    // (toward +inf) the positive to …AB and the negative to …AA; RM
    // (toward -inf) the other way.
    let body = "
main:
# Double-precision arithmetic, through LDC1/SDC1.
        la    t0, dconsts
        ldc1  f0, 0(t0)                # 3.0
        ldc1  f2, 8(t0)                # 5.0
        add.d f4, f0, f2               # 8.0
        mul.d f6, f0, f2               # 15.0
        sub.d f8, f2, f0               # 2.0
        div.d f10, f4, f8              # 8.0 / 2.0 = 4.0
        la    t1, dout

        sdc1  f4, 0(t1)
        lw    t2, 0(t1)
        li    t3, 0x40200000           # 8.0, high word
        bne   t2, t3, bad
        nop
        lw    t2, 4(t1)
        bne   t2, zero, bad            # 8.0, low word is zero
        nop
        sdc1  f6, 0(t1)
        lw    t2, 0(t1)
        li    t3, 0x402E0000           # 15.0
        bne   t2, t3, bad
        nop
        lw    t2, 4(t1)
        bne   t2, zero, bad
        nop
        sdc1  f8, 0(t1)
        lw    t2, 0(t1)
        li    t3, 0x40000000           # 2.0
        bne   t2, t3, bad
        nop
        sdc1  f10, 0(t1)
        lw    t2, 0(t1)
        li    t3, 0x40100000           # 4.0
        bne   t2, t3, bad
        nop
        lw    t2, 4(t1)
        bne   t2, zero, bad
        nop

# CVT.D.S of single 3.0, and CVT.S.D of double 8.0.
        la    t0, sconsts
        lwc1  f12, 0(t0)               # single 3.0
        cvt.d.s f14, f12               # double 3.0
        sdc1  f14, 0(t1)
        lw    t2, 0(t1)
        li    t3, 0x40080000
        bne   t2, t3, bad
        nop
        lw    t2, 4(t1)
        bne   t2, zero, bad
        nop
        cvt.s.d f16, f4                # single 8.0 from double 8.0
        swc1  f16, 0(t1)
        lw    t2, 0(t1)
        li    t3, 0x41000000
        bne   t2, t3, bad
        nop

# The four rounding modes on a division that is inexact.
        la    t0, sconsts
        lwc1  f20, 4(t0)               # 1.0
        lwc1  f22, 0(t0)               # 3.0
        lwc1  f24, 8(t0)               # -1.0

        li    t4, 0                    # round to nearest
        ctc1  t4, 31
        div.s f26, f20, f22
        mfc1  t1, f26
        li    t2, 0x3EAAAAAB
        bne   t1, t2, bad
        nop
        div.s f28, f24, f22
        mfc1  t1, f28
        li    t2, 0xBEAAAAAB
        bne   t1, t2, bad
        nop

        li    t4, 1                    # round toward zero
        ctc1  t4, 31
        div.s f26, f20, f22
        mfc1  t1, f26
        li    t2, 0x3EAAAAAA
        bne   t1, t2, bad
        nop
        div.s f28, f24, f22
        mfc1  t1, f28
        li    t2, 0xBEAAAAAA
        bne   t1, t2, bad
        nop

        li    t4, 2                    # round toward +infinity
        ctc1  t4, 31
        div.s f26, f20, f22
        mfc1  t1, f26
        li    t2, 0x3EAAAAAB
        bne   t1, t2, bad
        nop
        div.s f28, f24, f22
        mfc1  t1, f28
        li    t2, 0xBEAAAAAA
        bne   t1, t2, bad
        nop

        li    t4, 3                    # round toward -infinity
        ctc1  t4, 31
        div.s f26, f20, f22
        mfc1  t1, f26
        li    t2, 0x3EAAAAAA
        bne   t1, t2, bad
        nop
        div.s f28, f24, f22
        mfc1  t1, f28
        li    t2, 0xBEAAAAAB
        bne   t1, t2, bad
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
ok:     .ascii \"DP ok\\n\"
no:     .ascii \"DP no\\n\"
sconsts:.word 0x40400000, 0x3F800000, 0xBF800000   # 3.0, 1.0, -1.0 (single)
dconsts:.word 0x40080000, 0x00000000               # 3.0 (double)
        .word 0x40140000, 0x00000000               # 5.0
dout:   .word 0, 0
";
    assemble(&format!("{PRELUDE}\n{body}"), ENTRY, &[])
        .unwrap_or_else(|e| panic!("the FPU double program: {e}"))
}

#[test]
fn a_program_exercises_double_precision_and_rounding() {
    if !example() {
        return;
    }
    let program = fpu_double_program();
    let (out, clocks) = program_in_lockstep(&program, "DP ok\n", 400_000);
    // "DP ok" prints only if double ADD/SUB/MUL/DIV produced the exact
    // 64-bit patterns worked out by hand (read back whole through SDC1 and
    // two integer loads), CVT widened and narrowed exactly, and the four
    // rounding-mode selections each rounded 1/3 and -1/3 the one way that
    // mode rounds — pinned to eight single-precision patterns and held, step
    // for step, to the executor. What it does not cover: the exceptions,
    // denormals and NaNs (`a_program_exercises_fpu_exceptions` does those),
    // the long (64-bit integer) formats, and operations other than the four
    // and the two conversions used. As with the single-precision test, the
    // RTL's FPU and the executor's are one reading of the model; the hand
    // patterns are what make the check independent of it.
    println!(
        "the FPU double unit and the rounding modes ran {} CP1-bearing events in {clocks} clocks",
        out.agreed
    );
}

/// A program that raises each of the floating-point **exceptions** the
/// VR4300 can take without trapping, reads FCSR's cause field back with
/// `CFC1` and checks it against the bits the operation should set, and
/// pins the result each leaves; then a quiet **NaN** operand, whose result
/// is the part's own NaN; then a **denormal** operand, which is the
/// *unimplemented operation* the part always traps on, caught by a handler
/// the program installs that steps over it so the cause can be read.
///
/// Every value is worked out by hand, so "FEX ok" prints only if the FPU
/// raised exactly those exceptions and left exactly those results, and the
/// whole run is held to the executor step for step — the trap included,
/// which both machines take at the same instruction.
fn fpu_exception_program() -> Image {
    // FCSR cause field is bits 17:12: Inexact 0x1000, Underflow 0x2000,
    // Overflow 0x4000, Division 0x8000, Invalid 0x10000, Unimplemented
    // 0x20000. The part's single NaN is 7FBFFFFF, +inf is 7F800000.
    let body = "
main:
# Install an exception handler at 8000_0180 (BEV=0), reached through its
# uncached alias, that steps over whatever trapped and returns.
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

        la    t0, fconsts
        li    t6, 0x3F000             # the cause field, bits 17:12

# Invalid: 0.0 / 0.0 is the part's NaN, with the Invalid cause.
        ctc1  zero, 31
        lwc1  f0, 0(t0)               # 0.0
        div.s f2, f0, f0
        cfc1  t1, 31
        and   t1, t1, t6
        li    t2, 0x10000
        bne   t1, t2, bad
        nop
        mfc1  t1, f2
        li    t2, 0x7FBFFFFF
        bne   t1, t2, bad
        nop

# Division by zero: 1.0 / 0.0 is +inf, with the Division cause.
        ctc1  zero, 31
        lwc1  f4, 4(t0)               # 1.0
        div.s f6, f4, f0
        cfc1  t1, 31
        and   t1, t1, t6
        li    t2, 0x8000
        bne   t1, t2, bad
        nop
        mfc1  t1, f6
        li    t2, 0x7F800000
        bne   t1, t2, bad
        nop

# Overflow: 2^64 * 2^64 is +inf, with Overflow and Inexact.
        ctc1  zero, 31
        lwc1  f8, 8(t0)               # 2^64
        mul.s f10, f8, f8
        cfc1  t1, 31
        and   t1, t1, t6
        li    t2, 0x5000              # Overflow | Inexact
        bne   t1, t2, bad
        nop
        mfc1  t1, f10
        li    t2, 0x7F800000
        bne   t1, t2, bad
        nop

# Inexact: 1.0 / 3.0 sets only the Inexact cause.
        ctc1  zero, 31
        lwc1  f12, 12(t0)             # 3.0
        div.s f14, f4, f12
        cfc1  t1, 31
        and   t1, t1, t6
        li    t2, 0x1000
        bne   t1, t2, bad
        nop

# A quiet NaN operand: Invalid, and the part's NaN out.
        ctc1  zero, 31
        lwc1  f16, 16(t0)             # 7FC00000, a quiet NaN
        add.s f18, f16, f4
        cfc1  t1, 31
        and   t1, t1, t6
        li    t2, 0x10000
        bne   t1, t2, bad
        nop
        mfc1  t1, f18
        li    t2, 0x7FBFFFFF
        bne   t1, t2, bad
        nop

# A denormal operand: the unimplemented operation, which always traps. The
# handler steps over the ADD; the CFC1 after it reads the cause it left,
# since nothing between clears it.
        ctc1  zero, 31
        lwc1  f20, 20(t0)             # 00000001, the smallest denormal
        add.s f22, f20, f4
        cfc1  t1, 31
        and   t1, t1, t6
        li    t2, 0x20000             # Unimplemented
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
handler:
        mfc0  k0, 14
        addiu k0, k0, 4
        mtc0  k0, 14
        eret
ok:     .ascii \"FEX ok\\n\"
no:     .ascii \"FEX no\\n\"
fconsts:.word 0x00000000, 0x3F800000, 0x5F800000, 0x40400000
        .word 0x7FC00000, 0x00000001
";
    assemble(&format!("{PRELUDE}\n{body}"), ENTRY, &[])
        .unwrap_or_else(|e| panic!("the FPU exception program: {e}"))
}

#[test]
fn a_program_exercises_fpu_exceptions() {
    if !example() {
        return;
    }
    let program = fpu_exception_program();
    let (out, clocks) = program_in_lockstep(&program, "FEX ok\n", 400_000);
    // "FEX ok" prints only if Invalid, Division-by-zero, Overflow and
    // Inexact each set exactly their cause bits and left exactly the result
    // worked out by hand, a quiet-NaN operand propagated the part's NaN, and
    // a denormal operand took the unimplemented-operation trap — the handler
    // the program installs stepping over it — with the Unimplemented cause.
    // Every retired instruction, and the trap, agree with the executor. What
    // it does not cover: the Underflow/flush-to-zero path (FS and a tiny
    // result), exceptions left enabled so the trap is taken rather than the
    // cause polled, the signalling-NaN compares, and the long formats.
    println!(
        "the FPU raised and reported its exceptions in {} events, {clocks} clocks",
        out.agreed
    );
}

/// A program that exercises the FPU's **long (W / L 64-bit integer)
/// formats** through the console: the conversions into and out of them
/// and the directed `ROUND`/`TRUNC`/`CEIL`/`FLOOR` to them.
///
/// It needs no floating-point bit pattern worked out by hand: every float
/// is built from an integer with `CVT.*.L`, and every result checked is
/// an integer read back whole. A long loaded with `LDC1` is widened to a
/// double (`CVT.D.L`) and narrowed back (`CVT.L.D`) to the same long; a
/// long is widened to a single (`CVT.S.L`), narrowed to a word
/// (`CVT.W.S`) and to a long (`CVT.L.S`); and `2.5` and `3.5`, built as
/// `5.0/2.0` and `7.0/2.0`, are rounded to a long each way —
/// `ROUND` to nearest-even (`2`, `4`), `TRUNC` toward zero (`2`), `CEIL`
/// toward `+∞` (`3`, and `−2` from `−2.5`), `FLOOR` toward `−∞` (`2`, and
/// `−3` from `−2.5`) — and `2.5`/`−2.5` are rounded to a word with
/// `ROUND.W.S` and `TRUNC.W.S`. Each integer is pinned by hand and the
/// run held to the executor step for step.
fn fpu_long_program() -> Image {
    let body = "
main:
        la    t0, lconsts
        la    t1, out

# CVT.D.L then CVT.L.D round-trips the long 1234567 (0x12D687).
        ldc1  f0, 24(t0)
        cvt.d.l f2, f0
        cvt.l.d f4, f2
        sdc1  f4, 0(t1)
        lw    t2, 0(t1)
        bne   t2, zero, bad
        nop
        lw    t2, 4(t1)
        li    t3, 0x0012D687
        bne   t2, t3, bad
        nop

# CVT.S.L, CVT.W.S and CVT.L.S on the long 12345 (0x3039).
        ldc1  f6, 32(t0)
        cvt.s.l f8, f6
        cvt.w.s f10, f8
        mfc1  t2, f10
        li    t3, 0x3039
        bne   t2, t3, bad
        nop
        cvt.l.s f12, f8
        sdc1  f12, 0(t1)
        lw    t2, 0(t1)
        bne   t2, zero, bad
        nop
        lw    t2, 4(t1)
        li    t3, 0x3039
        bne   t2, t3, bad
        nop

# Build 2.5 = 5.0 / 2.0 and 3.5 = 7.0 / 2.0, round to a long each way.
        ldc1  f14, 0(t0)
        cvt.d.l f14, f14               # 5.0
        ldc1  f16, 8(t0)
        cvt.d.l f16, f16               # 2.0
        ctc1  zero, 31                 # round to nearest
        div.d f18, f14, f16            # 2.5

        round.l.d f20, f18             # nearest even -> 2
        sdc1  f20, 0(t1)
        lw    t2, 0(t1)
        bne   t2, zero, bad
        nop
        lw    t2, 4(t1)
        li    t3, 2
        bne   t2, t3, bad
        nop

        trunc.l.d f20, f18             # toward zero -> 2
        sdc1  f20, 0(t1)
        lw    t2, 4(t1)
        li    t3, 2
        bne   t2, t3, bad
        nop

        ceil.l.d f20, f18              # toward +inf -> 3
        sdc1  f20, 0(t1)
        lw    t2, 4(t1)
        li    t3, 3
        bne   t2, t3, bad
        nop

        floor.l.d f20, f18             # toward -inf -> 2
        sdc1  f20, 0(t1)
        lw    t2, 4(t1)
        li    t3, 2
        bne   t2, t3, bad
        nop

        neg.d f22, f18                 # -2.5
        floor.l.d f20, f22             # toward -inf -> -3
        sdc1  f20, 0(t1)
        lw    t2, 0(t1)
        li    t3, 0xFFFFFFFF
        bne   t2, t3, bad
        nop
        lw    t2, 4(t1)
        li    t3, 0xFFFFFFFD
        bne   t2, t3, bad
        nop
        ceil.l.d f20, f22              # toward +inf -> -2
        sdc1  f20, 0(t1)
        lw    t2, 4(t1)
        li    t3, 0xFFFFFFFE
        bne   t2, t3, bad
        nop

        ldc1  f14, 16(t0)
        cvt.d.l f14, f14               # 7.0
        div.d f26, f14, f16            # 3.5
        round.l.d f20, f26             # nearest even -> 4
        sdc1  f20, 0(t1)
        lw    t2, 4(t1)
        li    t3, 4
        bne   t2, t3, bad
        nop

# ROUND.W.S and TRUNC.W.S on 2.5 and -2.5 (built as singles).
        cvt.s.d f24, f18               # single 2.5
        round.w.s f28, f24             # nearest even -> 2
        mfc1  t2, f28
        li    t3, 2
        bne   t2, t3, bad
        nop
        neg.s f25, f24                 # single -2.5
        trunc.w.s f28, f25             # toward zero -> -2
        mfc1  t2, f28
        li    t3, -2
        bne   t2, t3, bad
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
ok:     .ascii \"FL ok\\n\"
no:     .ascii \"FL no\\n\"
lconsts:
        .word 0x00000000, 0x00000005   # long 5
        .word 0x00000000, 0x00000002   # long 2
        .word 0x00000000, 0x00000007   # long 7
        .word 0x00000000, 0x0012D687   # long 1234567
        .word 0x00000000, 0x00003039   # long 12345
out:    .word 0, 0
";
    assemble(&format!("{PRELUDE}\n{body}"), ENTRY, &[])
        .unwrap_or_else(|e| panic!("the FPU long program: {e}"))
}

#[test]
fn a_program_exercises_the_long_fpu_formats() {
    if !example() {
        return;
    }
    let program = fpu_long_program();
    let (out, clocks) = program_in_lockstep(&program, "FL ok\n", 400_000);
    // "FL ok" prints only if CVT.D.L/CVT.L.D round-tripped a long, CVT.S.L
    // /CVT.W.S/CVT.L.S converted another, and ROUND/TRUNC/CEIL/FLOOR to a
    // long and to a word rounded 2.5, 3.5 and -2.5 the one way each mode
    // rounds — every integer pinned by hand and held to the executor step
    // for step. What it does not catch: the out-of-range operand that
    // makes CVT.L an unimplemented trap (held in the exceptions tests'
    // relatives and `tests/ip_vr4300.rs`), and a fault both the RTL and
    // the executor share away from the hand integers.
    println!(
        "the FPU long formats ran {} CP1-bearing events in {clocks} clocks",
        out.agreed
    );
}

/// A program that exercises the FPU's **flush-to-zero (FCSR.FS)** path and
/// the **enabled-exception trap-on-raise** path through the console.
///
/// A tiny result — `2^-126 × 0.5 = 2^-127`, below the smallest normal
/// single — is produced three ways: with `FS` set and round-to-nearest it
/// flushes to `+0`; with `FS` set and round-toward-`+∞` it becomes the
/// smallest normal number `0x0080_0000`; both leave the Underflow and
/// Inexact causes and neither traps. With `FS` clear the same tiny result
/// is the unimplemented operation, which always traps — caught by a
/// handler the program installs that steps over it so the cause can be
/// read. Then the enabled-trap path: with Invalid enabled, `0.0/0.0`
/// takes the trap and leaves its destination register untouched; with
/// Division enabled, `1.0/0.0` likewise. Every cause and every result is
/// worked out by hand, the traps included, and held to the executor step
/// for step.
fn fpu_flush_program() -> Image {
    let body = "
main:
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

        la    t0, fconsts
        li    t6, 0x3F000             # the cause field, bits 17:12

# 1. FS + round to nearest: the tiny result flushes to +0, no trap.
        li    t4, 0x01000000          # FS
        ctc1  t4, 31
        lwc1  f0, 0(t0)               # 2^-126, the smallest normal single
        lwc1  f1, 4(t0)               # 0.5
        mul.s f2, f0, f1              # 2^-127: tiny
        mfc1  t1, f2
        bne   t1, zero, bad
        nop
        cfc1  t1, 31
        and   t1, t1, t6
        li    t2, 0x3000              # Underflow | Inexact
        bne   t1, t2, bad
        nop

# 2. FS + round toward +inf: the tiny result becomes the smallest normal.
        li    t4, 0x01000002          # FS | RM = toward +inf
        ctc1  t4, 31
        mul.s f4, f0, f1
        mfc1  t1, f4
        li    t2, 0x00800000
        bne   t1, t2, bad
        nop
        cfc1  t1, 31
        and   t1, t1, t6
        li    t2, 0x3000
        bne   t1, t2, bad
        nop

# 3. FS clear: the tiny result is the unimplemented operation, which traps.
        ctc1  zero, 31
        mul.s f6, f0, f1              # traps; the handler steps over it
        cfc1  t1, 31
        and   t1, t1, t6
        li    t2, 0x20000             # Unimplemented
        bne   t1, t2, bad
        nop

# 4. Invalid enabled: 0.0 / 0.0 takes the trap and does not write fd.
        li    t4, 0x800               # enable Invalid
        ctc1  t4, 31
        lwc1  f8, 8(t0)               # 0.0
        lwc1  f10, 12(t0)             # a sentinel, 1.0, in the destination
        div.s f10, f8, f8            # 0/0, Invalid, enabled -> trap
        cfc1  t1, 31
        and   t1, t1, t6
        li    t2, 0x10000             # Invalid cause
        bne   t1, t2, bad
        nop
        mfc1  t1, f10                 # the destination kept its sentinel
        li    t2, 0x3F800000
        bne   t1, t2, bad
        nop

# 5. Division enabled: 1.0 / 0.0 takes the trap and does not write fd.
        li    t4, 0x400               # enable Division
        ctc1  t4, 31
        lwc1  f12, 12(t0)             # 1.0
        lwc1  f14, 12(t0)             # sentinel
        div.s f14, f12, f8           # 1/0, Division, enabled -> trap
        cfc1  t1, 31
        and   t1, t1, t6
        li    t2, 0x8000              # Division cause
        bne   t1, t2, bad
        nop
        mfc1  t1, f14
        li    t2, 0x3F800000
        bne   t1, t2, bad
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
handler:
        mfc0  k0, 14
        addiu k0, k0, 4
        mtc0  k0, 14
        eret
ok:     .ascii \"FU ok\\n\"
no:     .ascii \"FU no\\n\"
fconsts:.word 0x00800000, 0x3F000000, 0x00000000, 0x3F800000
";
    assemble(&format!("{PRELUDE}\n{body}"), ENTRY, &[])
        .unwrap_or_else(|e| panic!("the FPU flush program: {e}"))
}

#[test]
fn a_program_exercises_fpu_underflow_and_enabled_traps() {
    if !example() {
        return;
    }
    let program = fpu_flush_program();
    let (out, clocks) = program_in_lockstep(&program, "FU ok\n", 400_000);
    // "FU ok" prints only if a tiny result flushed to +0 under FS and
    // round-to-nearest, became the smallest normal under FS and round
    // toward +inf (both leaving Underflow|Inexact and neither trapping),
    // trapped as the unimplemented operation with FS clear, and the
    // enabled Invalid and Division exceptions each took the trap through
    // the installed handler and left their destination untouched — every
    // cause and result pinned by hand and held to the executor step for
    // step, the traps included. What it does not catch: the enabled
    // Overflow, Underflow and Inexact traps (only Invalid and Division are
    // taken here), and a fault both machines share away from the hand
    // values.
    println!(
        "the FPU flush-to-zero and enabled traps ran {} events in {clocks} clocks",
        out.agreed
    );
}

/// A program that exercises the FPU's **signalling-NaN compares** through
/// the console, where the VR4300 does not follow IEEE's quiet/signalling
/// convention: a NaN whose top fraction bit is **set** makes every
/// compare raise Invalid, and a predicate with its signalling bit set
/// (`c.seq`, `c.lt`, …) raises Invalid on any unordered compare whatever
/// the NaN (`tests/n64/fpu.rs`, measured against n64-systemtest).
///
/// So with a "quiet" NaN `0x7FC0_0000` (top fraction bit set) and a
/// "signalling" NaN `0x7FA0_0000` (top bit clear):
/// * `c.eq.s` (non-signalling) against the quiet NaN raises Invalid;
/// * `c.eq.s` against the signalling NaN does **not**;
/// * `c.seq.s` (signalling) against the signalling NaN raises Invalid;
/// * `c.lt.s` (signalling) against the quiet NaN raises Invalid;
/// * `c.lt.s` of two ordered numbers raises nothing and sets the flag.
///
/// Every cause bit and the condition flag each compare leaves is pinned
/// by hand and the run held to the executor step for step. Enabled
/// exceptions are left off, so the causes are read with `CFC1` and the
/// flag taken each way with `BC1T`/`BC1F`, no trap.
fn fpu_snan_program() -> Image {
    let body = "
main:
        la    t0, nconsts
        li    t6, 0x3F000             # the cause field, bits 17:12
        lwc1  f0, 0(t0)               # quiet NaN  0x7FC00000 (top frac set)
        lwc1  f1, 4(t0)               # signalling 0x7FA00000 (top frac clear)
        lwc1  f2, 8(t0)               # 1.0
        lwc1  f3, 12(t0)              # 2.0

# 1. A non-signalling compare against the quiet NaN raises Invalid.
        ctc1  zero, 31
        c.eq.s f0, f2
        bc1t  bad                     # unordered: the flag is false
        nop
        cfc1  t1, 31
        and   t1, t1, t6
        li    t2, 0x10000
        bne   t1, t2, bad
        nop

# 2. The same against the signalling NaN raises nothing.
        ctc1  zero, 31
        c.eq.s f1, f2
        bc1t  bad                     # flag false
        nop
        cfc1  t1, 31
        and   t1, t1, t6
        bne   t1, zero, bad
        nop

# 3. A signalling predicate against the signalling NaN raises Invalid.
        ctc1  zero, 31
        c.seq.s f1, f2
        bc1t  bad                     # flag false
        nop
        cfc1  t1, 31
        and   t1, t1, t6
        li    t2, 0x10000
        bne   t1, t2, bad
        nop

# 4. A signalling predicate against the quiet NaN raises Invalid.
        ctc1  zero, 31
        c.lt.s f0, f2
        bc1t  bad                     # flag false
        nop
        cfc1  t1, 31
        and   t1, t1, t6
        li    t2, 0x10000
        bne   t1, t2, bad
        nop

# 5. An ordered signalling compare raises nothing and sets the flag.
        ctc1  zero, 31
        c.lt.s f2, f3                 # 1.0 < 2.0
        bc1f  bad                     # flag true
        nop
        cfc1  t1, 31
        and   t1, t1, t6
        bne   t1, zero, bad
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
ok:     .ascii \"FN ok\\n\"
no:     .ascii \"FN no\\n\"
nconsts:.word 0x7FC00000, 0x7FA00000, 0x3F800000, 0x40000000
";
    assemble(&format!("{PRELUDE}\n{body}"), ENTRY, &[])
        .unwrap_or_else(|e| panic!("the FPU signalling-NaN program: {e}"))
}

#[test]
fn a_program_compares_signalling_nans() {
    if !example() {
        return;
    }
    let program = fpu_snan_program();
    let (out, clocks) = program_in_lockstep(&program, "FN ok\n", 400_000);
    // "FN ok" prints only if the VR4300's compare rules held: a top-bit
    // -set NaN made even a non-signalling c.eq raise Invalid, a
    // signalling predicate raised Invalid on any unordered compare, a
    // top-bit-clear NaN against a non-signalling predicate raised nothing,
    // and an ordered compare set the flag with no cause — each pinned by
    // hand (cause and flag) and held to the executor step for step. What
    // it does not catch: the compares taken as traps with Invalid enabled
    // (the flush/trap test takes Invalid as a trap for a different op),
    // the double-precision compares, and a fault both machines share away
    // from the hand values.
    println!(
        "the FPU signalling-NaN compares ran {} events in {clocks} clocks",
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
///
/// `RETICLE_N64_LOCKSTEP_LENIENT`, if set, measures the rest of the
/// console past the one test the strict run stops at. It lets through —
/// and only — the cartridge open-bus latch read (`Patch::is_cart_openbus`)
/// and the ROM's own `Temp value decay` failure line, the step-against-
/// clock boundary README.md records, so the run goes on to see whether
/// the RTL's RSP, RDP, VI and the rest diverge anywhere else. Every other
/// untimely value and every other reported failure still stops it. The
/// default run is strict and asserts neither through.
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
    let lenient = std::env::var_os("RETICLE_N64_LOCKSTEP_LENIENT").is_some();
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
        // on both: there is no point simulating on. In lenient mode the
        // cartridge open-bus latch read is the one exception that is let
        // through, so the run can measure the rest of the console.
        if out
            .untimely()
            .iter()
            .any(|(p, _, _)| !(lenient && p.is_cart_openbus()))
        {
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
    // In lenient mode the cartridge open-bus latch read is let through;
    // every other untimely value still fails.
    let unexplained: Vec<_> = untimely
        .iter()
        .filter(|(p, _, _)| !(lenient && p.is_cart_openbus()))
        .collect();
    if lenient && unexplained.len() < untimely.len() {
        println!(
            "lenient: {} cartridge open-bus latch read(s) let through",
            untimely.len() - unexplained.len()
        );
    }
    assert!(
        unexplained.is_empty(),
        "{} value(s) given to the executor are not time",
        unexplained.len()
    );
    // ... and the ROM, which decides each of its tests itself against a
    // console, failed none on the RTL. Its failures print as "Test 'NAME'
    // failed…"; the executor alone fails none of them
    // (`tests/n64_executor.rs`). This is the witness the patches could
    // hide, and it holds whatever they were. In lenient mode the one
    // `Temp value decay` test the open-bus latch makes the ROM report is
    // let through; every other reported failure still fails.
    let text = console.text();
    let failed: Vec<&str> = text
        .lines()
        .filter(|l| l.starts_with("Test '"))
        .filter(|l| !(lenient && l.contains("Temp value") && l.contains("decay")))
        .collect();
    assert!(
        failed.is_empty(),
        "the ROM reported {} failure(s) on the RTL:\n  {}",
        failed.len(),
        failed.join("\n  ")
    );
}
