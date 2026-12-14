//! `examples/n64`, whole-console save-state: stop the console, read the
//! whole machine out, write it back and prove it runs on byte-for-byte.
//!
//! `n64_core` (under `n64_console`) gains a save-state port, built only
//! when it is instantiated with `SS_ENABLE = 1`; the default 0 compiles it
//! out, which `tests/n64_console.rs` holds (the console is byte-for-byte
//! unchanged, the DSP count stays 40, and every memory stays block RAM).
//! This test builds it with the port on and drives the round-trip on the
//! hardware model — the processor, the RSP, the RDP,
//! RDRAM's arbiter, the MI, PI, RI, VI, AI and SI, and the console's own
//! timing and handshake glue — a system clock at a time. The second test
//! includes both caches and CP1, including a divide in progress.
//!
//! The port has two halves, exactly as the SNES and NES consoles'. The
//! wire vector `ss_o`/`ss_i` carries the base scalar state, each core's own `ss_o`, in the fixed order of `n64_core`'s
//! `SS_*` localparams, then the console's timing accumulators, reset and
//! handshake flops. Reading `ss_o` is combinational, so a host paused with
//! `pause` high samples the whole vector in one instant. The thirteen
//! writable on-chip memories share one addressed stream (`ss_mem_sel`
//! picks the memory), each borrowing the one read/write port its array
//! already has so the default build keeps block RAM. Regions 13..15 hold
//! the CP1 registers and working state, cache read latches and cache RAMs.
//!
//! ## The pause, and why the replay is quiescent
//!
//! `pause` is the save/restore boundary: a clock-enable that freezes the
//! processor (through its `ce`), every other core (by holding its own
//! `ss_we` so it reloads its state into itself) and the console's glue
//! flops, all without a reset, so lowering `pause` resumes bit-identically.
//!
//! The console's RDRAM lives in the SDRAM model on its pins, reached
//! through `sdram_burst`, which runs in a second simulator this bench does
//! not capture. So the save point is chosen where the SDRAM bus is idle,
//! and the replay is driven by a program that touches no SDRAM: it runs a
//! short loop out of the RSP's on-chip IMEM (the processor's uncached SP
//! window answers both the fetches and, during setup, the stores without
//! the bus). With no SDRAM command issued, `sdram_burst`'s own churn never
//! reaches the console, so the controller's state between the two replays
//! does not matter and the run is a function of the captured console state
//! alone — the replay steps the core alone, its SDRAM inputs frozen idle.
//! The first test uses the base integer core. The second fills both caches
//! and takes the snapshot during a divide, after all cache misses finish.
//!
//! | Test | What it proves |
//! |------|----------------|
//! | `the_first_uncached_load_after_restore_reads_the_streamed_word` | The program and a data word travel between consoles through the snapshot port. |
//! | `the_paused_console_streams_main_memory_and_coverage_without_touching_the_rom` | The snapshot port reads and writes both ends of each physical region through the SDRAM controller. |
//! | `a_snapshot_keeps_the_card_quiet_and_preserves_its_cache` | The packed layout with a card, including blocking read-ahead until the host releases the console. |
//! | `a_cached_loop_resumes_mid_divide_on_a_fresh_console` | A cold second console restores the FPU and caches and retires a loop with no backing RAM available. |
//! | `the_whole_console_saves_runs_restores_and_replays` | a rich mid-flight state saved through the port, run on, then restored from the saved image and run the same clocks, is bit-for-bit identical on every watched output each clock; and restoring a corrupted IMEM image makes the replay differ |
//!
//! ## What this would and would not catch
//!
//! The replay records the processor's retirement (`dbg_*`) and the video
//! and audio strobes every clock. A flip-flop that `ss_o` captures but a
//! restore branch drops — or packs at the wrong offset — leaves the
//! restored machine differing within the clocks where that bit reaches a
//! watched output: the loop's own program counter and the retired
//! increments exercise the processor's pipeline and CP0 directly. The
//! memory round-trip is held by the break at the end: the processor fetches
//! the loop out of RSP IMEM, so restoring a corrupted IMEM image runs
//! different code and the replay diverges — the IMEM stream is load-bearing,
//! not decorative.
//!
//! It would NOT catch a flip-flop left out of `ss_o` whose value the
//! quiescent loop never moves (its state inventory rests on `n64_core`'s
//! RTL and the per-core round-trip tests), nor anything about RAM inference
//! on a part (that rests on `SS_ENABLE` gating the save-port writes, which
//! `tests/n64_console.rs` reads by the DSP/size/RAM count of the default
//! build). The external RDRAM is captured here from the SDRAM model (which
//! *is* the external memory) by word address, so the mechanism addresses
//! the whole 4-8 MiB space; a board streams it over the SDRAM bus while
//! paused. Because the quiescent replay reads no RDRAM, the RDRAM image is
//! exercised (saved and written back) but is not the break's divergence
//! source — the on-chip IMEM is. It also would not catch a save-boundary
//! landing mid-transaction in a core's own functional read of its block RAM
//! (the read-data register is not on `ss_o`); the save point is chosen in a
//! quiescent loop to avoid that, which the per-core round-trip tests cover
//! for each core's own execution.

#![cfg(all(feature = "verilog", feature = "sim"))]

mod n64_asm;
mod n64_bench;
mod sdram_model;

use reticle::ir::Design;
use reticle::logic::Logic;
use reticle::sim::NetHandle;

use n64_asm::{Image, assemble};
use n64_bench::{
    Console, ENTRY, PRELUDE, Setup, boot_stub, core_sources, elaborate_top, rom_image,
};

/// Whether `examples/n64` is in this copy of the crate.
fn example() -> bool {
    let here = n64_bench::root()
        .join("examples/n64/reticle.proj")
        .is_file();
    if !here {
        println!("skipping: examples/n64 is not in this copy of the crate");
    }
    here
}

/// The console (built as `n64_core`, which the bench clocks against the
/// SDRAM model) with its save-state port on and the bench's fast video
/// clock and 8 MiB of RDRAM. This loop needs neither caches nor CP1.
fn design_ss() -> Design {
    elaborate_top(
        &core_sources(),
        "n64_core",
        &[
            ("EXPANSION", "1".to_owned()),
            ("CACHE", "0".to_owned()),
            ("FPU", "0".to_owned()),
            ("VCLK_NUM", "2".to_owned()),
            ("VCLK_DEN", "2".to_owned()),
            ("SS_ENABLE", "1".to_owned()),
            ("SS_SYNC", "1".to_owned()),
        ],
    )
}

/// The width of `n64_core`'s save vector (`SS_W`).
const SS_W: u32 = 10103;

/// The sixteen regions behind the addressed stream, as
/// `(ss_mem_sel, depth)`. The order and depths are `n64_core`'s header.
const MEMS: &[(u64, u64)] = &[
    (0, 32),    // vr4300 general registers
    (1, 32),    // vr4300 TLB entries
    (2, 1024),  // RSP IMEM
    (3, 1024),  // RSP DMEM
    (4, 32),    // RSP scalar registers
    (5, 32),    // RSP vector registers
    (6, 1024),  // RDP TMEM
    (7, 8),     // RDP tile descriptors
    (8, 16),    // RDP per-piece buffers
    (9, 2048),  // VI line buffer
    (10, 64),   // PI DMA buffer
    (11, 64),   // SI PIF RAM
    (12, 64),   // RDP texture results
    (13, 37),   // CP1 state and registered cache outputs
    (14, 2048), // I-cache low half, data and both tag arrays
    (15, 2048), // I-cache high half
];

/// The index in [`MEMS`] of RSP IMEM, which holds the spin loop the
/// processor executes — so corrupting it is what the break perturbs.
const IMEM_MEM: usize = 2;

/// The processor's uncached view of the RSP's two memories (KSEG1).
const SP_DMEM: u32 = 0xA400_0000;
const SP_IMEM: u32 = 0xA400_1000;
const LOOP_PC: u64 = 0xFFFF_FFFF_A400_1000;

/// The spin loop the mid-flight program runs, assembled for SP IMEM: it
/// counts in two registers and jumps to itself. Its fetches are answered by
/// the RSP (the processor's uncached SP window) and it reads no data memory,
/// so once it is running the console touches the SDRAM bus not at all — the
/// save point is quiescent and the uncaptured controller never matters.
/// Because the processor fetches this loop out of IMEM every pass, the IMEM
/// image is load-bearing: corrupt it and the replay runs different code. The
/// RSP is halted at boot, so the processor may use its memories this way.
fn imem_loop() -> Image {
    let body = "
iloop:  addiu t4, t4, 1
        addiu t5, t5, 3
        j     iloop
        nop
";
    assemble(body, SP_IMEM, &[]).expect("the IMEM loop assembles")
}

/// The mid-flight program: it fills a handful of RSP DMEM words (so the
/// DMEM image is a non-trivial thing to round-trip) and copies [`imem_loop`]
/// into SP IMEM, both through the processor's uncached SP window, then jumps
/// into the loop. From there the console is quiescent on the SDRAM bus — the
/// perfect save boundary.
fn program() -> Image {
    let words = imem_loop().words;
    let mut copy = String::new();
    for (i, w) in words.iter().enumerate() {
        copy.push_str(&format!(
            "        li    t1, {w:#010x}\n        sw    t1, {}(a0)\n",
            i * 4
        ));
    }
    let body = format!(
        "
main:   li    t0, {SP_DMEM:#x}            # DMEM base, to seed its image
        li    t1, 0xCAFEF00D
        sw    t1, 0(t0)
        li    t1, 0x12345678
        sw    t1, 4(t0)
        li    t1, 0x0BADF00D
        sw    t1, 8(t0)
        li    t1, 0xFEEDF00D
        sw    t1, 12(t0)
        li    a0, {SP_IMEM:#x}            # IMEM base, where the loop goes
{copy}
        li    a0, {SP_IMEM:#x}
        jr    a0                           # enter the loop in IMEM
        nop
"
    );
    let source = format!("{PRELUDE}\n{body}");
    assemble(&source, ENTRY, &[]).unwrap_or_else(|e| panic!("the test program: {e}"))
}

/// The save-state control and data nets, and the watched outputs.
struct Ports {
    pause: NetHandle,
    ss_we: NetHandle,
    ss_i: NetHandle,
    ss_o: NetHandle,
    mem_sel: NetHandle,
    mem_addr: NetHandle,
    mem_we: NetHandle,
    mem_wd: NetHandle,
    mem_rd: NetHandle,
    sdram_cmd: NetHandle,
    watched: Vec<NetHandle>,
}

impl Ports {
    fn of(console: &Console<'_>) -> Ports {
        let n = |s: &str| console.core_net(s);
        Ports {
            pause: n("pause"),
            ss_we: n("ss_we"),
            ss_i: n("ss_i"),
            ss_o: n("ss_o"),
            mem_sel: n("ss_mem_sel"),
            mem_addr: n("ss_mem_addr"),
            mem_we: n("ss_mem_we"),
            mem_wd: n("ss_mem_wd"),
            mem_rd: n("ss_mem_rd"),
            sdram_cmd: n("s_cmd_valid"),
            watched: [
                "dbg_step",
                "dbg_pc",
                "dbg_reg",
                "dbg_data",
                "vid_valid",
                "vid_r",
                "aud_valid",
                "aud_l",
            ]
            .iter()
            .map(|s| n(s))
            .collect(),
        }
    }
}

/// One clock's worth of watched outputs.
type Sample = Vec<Logic>;

/// Reads the whole writable state: the scalar vector and every memory,
/// with `pause` high. The cache arrays have clocked read ports.
fn save(console: &mut Console<'_>, p: &Ports) -> (Logic, Vec<Vec<Logic>>) {
    let vector = console.sim.get(p.ss_o);
    let mut images = Vec::new();
    for &(sel, depth) in MEMS {
        console.sim.set(p.mem_sel, Logic::from_u64(sel, 4));
        let image = (0..depth)
            .map(|a| {
                console.sim.set(p.mem_addr, Logic::from_u64(a, 11));
                if matches!(sel, 2 | 3 | 6 | 9 | 14 | 15) {
                    // Clocked read when the RAM ports are shared.
                    console.sim.step();
                }
                console.sim.get(p.mem_rd)
            })
            .collect();
        images.push(image);
    }
    (vector, images)
}

/// Writes the whole state back, the console paused: hold `ss_we` so every
/// core stands frozen at `ss_i`, stream each memory under it through its
/// region of the addressed port, then let go. Steps the core alone — the
/// cores issue nothing while frozen, so the controller is left untouched.
fn restore(console: &mut Console<'_>, p: &Ports, vector: &Logic, images: &[Vec<Logic>]) {
    console.sim.set(p.pause, Logic::from_u64(1, 1));
    console.sim.set(p.ss_we, Logic::from_u64(1, 1));
    console.sim.set(p.ss_i, vector.clone());
    console.sim.set(p.mem_we, Logic::from_u64(1, 1));
    for (image, &(sel, depth)) in images.iter().zip(MEMS) {
        assert_eq!(image.len() as u64, depth, "image size for sel {sel}");
        console.sim.set(p.mem_sel, Logic::from_u64(sel, 4));
        for (a, word) in image.iter().enumerate() {
            console.sim.set(p.mem_addr, Logic::from_u64(a as u64, 11));
            console.sim.set(p.mem_wd, word.clone());
            console.sim.step();
        }
    }
    console.sim.set(p.mem_we, Logic::from_u64(0, 1));
    console.sim.set(p.ss_we, Logic::from_u64(0, 1));
    console.sim.set(p.pause, Logic::from_u64(0, 1));
}

/// Records `n` running clocks, the watched outputs before each edge. When
/// `strict`, it also holds that the SDRAM bus stays idle every clock — true
/// of the real loop, so the uncaptured controller never bears on the run,
/// but not of the broken run, whose corrupted code may run wild.
fn record(console: &mut Console<'_>, p: &Ports, n: u64, strict: bool) -> Vec<Sample> {
    (0..n)
        .map(|_| {
            if strict {
                assert_eq!(
                    console.sim.get(p.sdram_cmd).to_u64(),
                    Some(0),
                    "the console issued an SDRAM command during the quiescent replay"
                );
            }
            let sample = p.watched.iter().map(|h| console.sim.get(*h)).collect();
            // Step the core alone, its SDRAM inputs held at the idle values
            // the save point left them. The console issues no command, so
            // the external controller — which this save-state does not carry
            // — never reaches the run, and both replays see identical
            // inputs. (Using `console.clock()` here would couple the run to
            // the uncaptured controller's advancing state.)
            console.sim.step();
            sample
        })
        .collect()
}

/// A snapshot of the RDRAM region `words`, read out of the SDRAM model —
/// which holds the console's external RDRAM. Addressed by SDRAM word, so
/// the same walk covers the whole 4-8 MiB space.
fn rdram_region(console: &Console<'_>, words: std::ops::Range<u32>) -> Vec<(u32, u16)> {
    words
        .filter_map(|w| console.sdram.mem.get(&w).map(|v| (w, *v)))
        .collect()
}

fn rdram_restore(console: &mut Console<'_>, region: &[(u32, u16)]) {
    for &(w, v) in region {
        console.sdram.mem.insert(w, v);
    }
}

/// How many clocks to record and replay. Enough for the loop to retire many
/// times, Count to tick and the pipeline to turn over.
const REPLAY: u64 = 3000;

#[test]
fn the_whole_console_saves_runs_restores_and_replays() {
    if !example() {
        return;
    }
    let design = design_ss();
    let program = program();
    let rom = rom_image(ENTRY, &program);
    let stub = boot_stub(u32::try_from(program.words.len() * 4).expect("small"));
    let sdram = n64_bench::sdram_design();
    let mut console = Console::new(&design, &sdram, &stub, &rom, Setup::default());
    let p = Ports::of(&console);

    // Boot and reach the spin loop in SP IMEM; from there the SDRAM bus is
    // idle and every save boundary is clean.
    let loop_pc = u64::from(SP_IMEM) | 0xFFFF_FFFF_0000_0000;
    console.run_until(200_000, "the spin loop in SP IMEM", |c| {
        c.last
            .is_some_and(|s| (loop_pc..loop_pc + 20).contains(&s.pc))
    });
    for _ in 0..200 {
        console.clock();
    }
    assert_eq!(console.traps, 0, "an exception was taken before the save");

    // --- save: pause, read the vector and every memory, snapshot RDRAM ---
    console.sim.set(p.pause, Logic::from_u64(1, 1));
    let reset_vector = {
        let mut fresh = Console::new(&design, &sdram, &stub, &rom, Setup::default());
        fresh.sim.get(p.ss_o)
    };
    let (vector, images) = save(&mut console, &p);
    assert_ne!(
        vector, reset_vector,
        "the warm-up left the console at reset; the round-trip would be vacuous"
    );
    assert!(
        images.iter().flatten().any(|w| w.to_u64() != Some(0)),
        "the saved memory image is all zero; nothing was captured"
    );
    // A small RDRAM footprint around the loaded program: the mechanism is
    // by word address, so it reaches the whole space.
    let rdram = rdram_region(&console, 0x100..0x400);
    assert!(!rdram.is_empty(), "no RDRAM was captured");

    // --- run on from the save, recording every watched output ----------
    //     `record` holds that the bus stays idle every clock, so the
    //     uncaptured SDRAM controller never bears on the run.
    console.sim.set(p.pause, Logic::from_u64(0, 1));
    let expected = record(&mut console, &p, REPLAY, true);

    // --- restore the save over the console as it now is, and replay -----
    restore(&mut console, &p, &vector, &images);
    rdram_restore(&mut console, &rdram);
    // The restore must reproduce the saved vector and every memory exactly,
    // read back the same way it was saved, the console still paused.
    console.sim.set(p.pause, Logic::from_u64(1, 1));
    let (back_vec, back_imgs) = save(&mut console, &p);
    assert_eq!(
        back_vec, vector,
        "restore did not reproduce the saved scalar vector"
    );
    for (i, (img, back)) in images.iter().zip(&back_imgs).enumerate() {
        assert_eq!(
            img, back,
            "restore did not reproduce memory region {}",
            MEMS[i].0
        );
    }
    console.sim.set(p.pause, Logic::from_u64(0, 1));
    let actual = record(&mut console, &p, REPLAY, true);
    assert_eq!(
        expected.len(),
        actual.len(),
        "the two runs differ in length"
    );
    assert!(
        (0..expected.len()).all(|i| expected[i] == actual[i]),
        "the restored console diverged from the one that ran on: a flip-flop or memory word was \
         not carried across the save."
    );

    // --- the break: restore a corrupted IMEM, and the replay must differ.
    //     The processor fetches the spin loop out of RSP IMEM every pass,
    //     so flipping IMEM feeds it different instructions — the IMEM
    //     round-trip is load-bearing, not decorative.
    let mut corrupt = images.clone();
    corrupt[IMEM_MEM] = corrupt[IMEM_MEM]
        .iter()
        .map(|w| {
            let bits = w.to_u64().unwrap_or(0) ^ 0xFFFF_FFFF;
            Logic::from_u64(bits, 128)
        })
        .collect();
    restore(&mut console, &p, &vector, &corrupt);
    rdram_restore(&mut console, &rdram);
    let broken = record(&mut console, &p, REPLAY, false);
    assert!(
        expected != broken,
        "a corrupted IMEM restore changed nothing; the memory round-trip is not tested"
    );

    println!(
        "saved {SS_W}-bit vector + {} on-chip memory words + {} RDRAM words, replayed {REPLAY} \
         clocks each way",
        MEMS.iter().map(|(_, d)| d).sum::<u64>(),
        rdram.len()
    );
}

/// A second console starts with cold caches, an empty register file and
/// an idle divider. Neither the loop nor its dirty data is copied to the
/// second console's RDRAM. Everything it retires must come from the image.
#[test]
fn a_cached_loop_resumes_mid_divide_on_a_fresh_console() {
    if !example() {
        return;
    }
    let design = elaborate_top(
        &core_sources(),
        "n64_core",
        &[
            ("SS_ENABLE", "1".to_owned()),
            ("SS_SYNC", "1".to_owned()),
            ("CACHE", "1".to_owned()),
            ("FPU", "1".to_owned()),
            ("CPU_BYPASS", "2".to_owned()),
            ("L2", "1".to_owned()),
            ("BUFFER_LINES", "1".to_owned()),
            ("VI_READ_AHEAD", "1".to_owned()),
        ],
    );
    let body = "
main:   li    t0, 0x80001FFC
        li    t1, 0x12345678
        li    t2, 0x3F800000
        mtc1  t2, f2
        li    t2, 0x40400000
        mtc1  t2, f4
        li    t2, 1
        ctc1  t2, 31
again:  sw    t1, 0(t0)
        div.s f6, f2, f4
        mfc1  t3, f6
        lw    t1, 0(t0)
        cfc1  t4, 31
        b     again
        addiu t1, t1, 1
";
    let program = assemble(&format!("{PRELUDE}\n{body}"), ENTRY, &[]).expect("cached loop");
    let rom = rom_image(ENTRY, &program);
    let stub = boot_stub(u32::try_from(program.words.len() * 4).expect("small"));
    let sdram = n64_bench::sdram_design();
    let mut source = Console::new(&design, &sdram, &stub, &rom, Setup::default());
    let p = Ports::of(&source);
    let store = u64::from(program.symbol("again")) | 0xFFFF_FFFF_0000_0000;
    let mut stores = 0;
    let mut at_store = false;
    source.run_until(200_000, "third store", |c| {
        let now = c.last.is_some_and(|s| s.pc == store);
        if now && !at_store {
            stores += 1;
        }
        at_store = now;
        stores == 3
    });
    for _ in 0..21 {
        source.clock();
    }
    assert_eq!(source.traps, 0);
    assert_ne!(source.rdram_word(0x1ffc), 0x1234_567a);
    let idle = source.core_net("ss_idle");
    assert_eq!(source.get(idle), 1);
    source.input("pause", 1);
    let (vector, images) = save(&mut source, &p);
    assert_eq!(vector.width(), 11174);
    assert_eq!(images[13][32].slice(123, 120).to_u64(), Some(4), "F_DIV");
    assert_eq!(
        images[14][511].slice(106, 105).to_u64(),
        Some(3),
        "valid dirty line"
    );
    assert_eq!(images[14][2047].slice(63, 32).to_u64(), Some(0x1234_567a));
    assert_eq!(images[13][2].to_u64(), Some(0x3f80_0000));
    // A narrow host shifts a byte at a time through the real registers
    // while keeping the reset and loader fields out of the chain. The
    // intermediate values must never start memory traffic or mutate RAM.
    let glue = vector.slice(11173, 11128);
    source.input("ss_we", 1);
    let commands = source.core_net("s_cmd_valid");
    let writes = source.core_net("s_wr_valid");
    for i in 0..1391 {
        let current = source.sim.get(p.ss_o);
        let byte = current.slice(7, 0);
        assert_eq!(byte, vector.slice(i * 8 + 7, i * 8), "shifted byte {i}");
        let rotated = glue.concat(&byte).concat(&current.slice(11127, 8));
        source.sim.set(p.ss_i, rotated);
        source.sim.step();
        assert_eq!(source.get(commands), 0);
        assert_eq!(source.get(writes), 0);
    }
    source.input("ss_we", 0);
    let (after, ram) = save(&mut source, &p);
    assert_eq!(after, vector);
    for (sel, (a, b)) in ram.iter().zip(&images).enumerate() {
        for (addr, (actual, want)) in a.iter().zip(b).enumerate() {
            assert_eq!(actual, want, "shift changed bank {sel} word {addr}");
        }
    }
    source.input("pause", 0);
    let expected = record(&mut source, &p, 600, true);
    let wrote = |reg: u64, data: u64| {
        expected.iter().any(|s| {
            s[0].to_u64() == Some(1) && s[2].to_u64() == Some(reg) && s[3].to_u64() == Some(data)
        })
    };
    assert!(wrote(9, 0x1234_567a), "the dirty data word was loaded");
    assert!(wrote(11, 0x3eaa_aaaa), "1/3 rounded toward zero");
    assert!(wrote(12, 0x1005), "inexact cause and flag, rounding mode 1");

    let mut dest = Console::new(&design, &sdram, &stub, &[], Setup::default());
    let q = Ports::of(&dest);
    restore(&mut dest, &q, &vector, &images);
    dest.input("pause", 1);
    let (back, memories) = save(&mut dest, &q);
    assert_eq!(back, vector);
    for (bank, (a, b)) in memories.iter().zip(&images).enumerate() {
        for (addr, (actual, want)) in a.iter().zip(b).enumerate() {
            assert_eq!(actual, want, "bank {bank}, word {addr}");
        }
    }
    dest.input("pause", 0);
    let actual = record(&mut dest, &q, 600, true);
    for (cycle, (a, b)) in actual.iter().zip(&expected).enumerate() {
        assert_eq!(a, b, "clock {cycle} after restore");
    }
}

/// One host transfer through the paused console, its real arbiter and
/// sdram_burst. Keep the request stable until the acknowledge edge.
fn ram_word(c: &mut Console<'_>, word: u32, write: Option<u16>) -> Option<u16> {
    c.input("ss_ram_addr", u64::from(word));
    c.input("ss_ram_req", 1);
    c.input("ss_ram_we", u64::from(write.is_some()));
    c.input("ss_ram_wd", u64::from(write.unwrap_or_default()));
    let ready = c.core_net("ss_ram_ready");
    let error = c.core_net("ss_ram_error");
    let data = c.core_net("ss_ram_rd");
    for _ in 0..512 {
        if c.get(ready) != 0 {
            let ok = c.get(error) == 0;
            let value = u16::try_from(c.get(data)).expect("one word");
            c.clock();
            c.input("ss_ram_req", 0);
            return ok.then_some(value);
        }
        c.clock();
    }
    panic!("snapshot word {word:#x} not acknowledged");
}

#[test]
fn the_paused_console_streams_main_memory_and_coverage_without_touching_the_rom() {
    if !example() {
        return;
    }
    let sdram = n64_bench::sdram_design();
    let program = program();
    let rom = rom_image(ENTRY, &program);
    let stub = boot_stub(u32::try_from(program.words.len() * 4).expect("small"));
    for expansion in [false, true] {
        let design = elaborate_top(
            &core_sources(),
            "n64_core",
            &[
                ("SS_ENABLE", "1".to_owned()),
                ("SS_SYNC", "1".to_owned()),
                ("EXPANSION", u32::from(expansion).to_string()),
            ],
        );
        let mut c = Console::new(&design, &sdram, &stub, &rom, Setup::default());
        let idle = c.core_net("ss_idle");
        c.run_until(200_000, "idle boundary in the SP loop", |c| {
            c.last.is_some_and(|s| s.pc == LOOP_PC) && c.get(idle) == 1
        });
        c.input("pause", 1);
        let scalar = c.core_net("ss_o");
        let state = c.sim.get(scalar);
        let size = if expansion { 0x40_0000 } else { 0x20_0000 };
        let end = size + size / 2;
        let rom_head = c.sdram.mem.get(&0x60_0000).copied();
        assert!(rom_head.is_some());
        for (index, physical, value) in [
            (0, 0, 0x1122),
            (size - 1, size - 1, 0x3344),
            (size, 0x40_0000, 0x0102),
            (end - 1, 0x40_0000 + size / 2 - 1, 0x0301),
        ] {
            assert!(ram_word(&mut c, index, Some(value)).is_some());
            assert_eq!(ram_word(&mut c, index, None), Some(value));
            assert_eq!(c.sdram.mem.get(&physical), Some(&value));
        }
        assert_eq!(ram_word(&mut c, end, Some(0xdead)), None);
        assert_eq!(ram_word(&mut c, 0x7f_ffff, None), None);
        assert_eq!(c.sdram.mem.get(&0x60_0000).copied(), rom_head);
        assert_eq!(c.sim.get(scalar), state, "the console advanced");
        c.input("pause", 0);
        c.check_sdram();
    }
}

#[test]
fn a_snapshot_keeps_the_card_quiet_and_preserves_its_cache() {
    if !example() {
        return;
    }
    let design = n64_bench::sd_cached_with_snapshot(false, true);
    let sdram = n64_bench::sdram_design();
    let program = program();
    let rom = rom_image(ENTRY, &program);
    let stub = boot_stub(u32::try_from(program.words.len() * 4).expect("small"));
    let mut c = Console::with_card(&design, &sdram, &stub, &[], Setup::default(), Some(&rom));
    c.input("rom_base_lba", u64::from(n64_bench::SD_LBA));
    let idle = c.core_net("ss_idle");
    let asked = c
        .sim
        .nets()
        .into_iter()
        .find(|(name, _)| name.ends_with(".sdhost.blocks"))
        .expect("host count")
        .1;
    c.run_until(
        250_000,
        "a clean boundary after the first card reads",
        |c| {
            c.last
                .is_some_and(|s| (LOOP_PC..LOOP_PC + 16).contains(&s.pc))
                && c.get(idle) != 0
        },
    );
    let blocks = c.get(asked);
    assert!(blocks > 0);
    // The host requests a clean boundary. Stay armed long enough
    // for the cache to have started another read in its absence.
    c.input("ss_prepare", 1);
    for _ in 0..12_000 {
        c.clock();
    }
    assert_eq!(c.get(asked), blocks, "a prefetch raced the pause");
    c.run_until(10_000, "registered pause boundary", |c| c.get(idle) == 1);
    c.clock(); // sample high now, freeze at the following edge
    let cart = c.sdram.mem.get(&0x30_0000).copied();
    assert!(cart.is_some());
    c.input("pause", 1);
    c.clock();
    c.input("ss_prepare", 0);
    // With the SD cache the 4 MiB layout packs the ninth bits directly
    // after the data, leaving the rest of SDRAM to the cartridge.
    assert!(ram_word(&mut c, 0x2f_ffff, Some(0x0302)).is_some());
    assert_eq!(ram_word(&mut c, 0x2f_ffff, None), Some(0x0302));
    assert_eq!(c.sdram.mem.get(&0x2f_ffff), Some(&0x0302));
    assert_eq!(ram_word(&mut c, 0x30_0000, Some(42)), None);
    for _ in 0..12_000 {
        c.clock();
    }
    assert_eq!(c.get(asked), blocks, "a prefetch began while paused");
    assert_eq!(c.sdram.mem.get(&0x30_0000).copied(), cart);
    c.input("pause", 0);
    c.run_until(40_000, "background card reads resume", |c| {
        c.get(asked) > blocks
    });
    c.check_sdram();
}

/// Unlike the cached replay, the guest has to read the restored word
/// from external RDRAM. This runs the controller and checks retirements,
/// since refresh phase can differ between the two consoles.
#[test]
fn the_first_uncached_load_after_restore_reads_the_streamed_word() {
    if !example() {
        return;
    }
    let design = design_ss();
    let body = "
main:   li    t0, 0xA0100000
        li    t1, 0x19C42AF0
        sw    t1, 0(t0)
        li    t2, 100
wait:   addiu t2, t2, -1
        bnez  t2, wait
        nop
read:   lw    t3, 0(t0)
done:   b     done
        nop
";
    let prog = assemble(&format!("{PRELUDE}\n{body}"), ENTRY, &[]).expect("load program");
    let rom = rom_image(ENTRY, &prog);
    let stub = boot_stub(u32::try_from(prog.words.len() * 4).expect("small"));
    let sdram = n64_bench::sdram_design();
    let mut src = Console::new(&design, &sdram, &stub, &rom, Setup::default());
    let spin = u64::from(prog.symbol("wait")) | 0xFFFF_FFFF_0000_0000;
    let load = u64::from(prog.symbol("read")) | 0xFFFF_FFFF_0000_0000;
    let idle = src.core_net("ss_idle");
    src.run_until(200_000, "gap between uncached instructions", |c| {
        c.last.is_some_and(|s| (spin..spin + 12).contains(&s.pc)) && c.get(idle) == 1
    });
    let p = Ports::of(&src);
    src.input("pause", 1);
    let (vector, images) = save(&mut src, &p);
    // Copy just the guest footprint. A board walks the complete image.
    let start = (ENTRY & 0x00ff_ffff) / 2;
    let count = u32::try_from(prog.words.len()).expect("small") * 2;
    let mut dst = Console::new(&design, &sdram, &stub, &[], Setup::default());
    let q = Ports::of(&dst);
    dst.input("pause", 1);
    for addr in (start..start + count).chain([0x8_0000, 0x8_0001]) {
        let word = ram_word(&mut src, addr, None).expect("source read");
        assert!(ram_word(&mut dst, addr, Some(word)).is_some());
    }
    // A read on the same port fences prior writes before the CPU runs.
    assert_eq!(ram_word(&mut dst, 0x8_0001, None), Some(0x2af0));
    restore(&mut dst, &q, &vector, &images);
    dst.run_until(60_000, "first load in restored program", |c| {
        c.last.is_some_and(|s| s.pc == load)
    });
    assert_eq!(dst.last.expect("retired load").value, 0x19c4_2af0);
    assert_eq!(dst.traps, 0);
    dst.check_sdram();
    src.check_sdram();
}
