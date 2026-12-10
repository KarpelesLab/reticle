//! The SoC's random number generator (`ip/crypto/trng`, `rv64_soc`'s
//! EN_TRNG) seen from the core: a program assembled here, run on
//! `rv64_soc_sim`, which builds the TRNG with its simulation stand-in.
//!
//! **No test here is about entropy.** The simulation tops build the TRNG
//! with `TRNG_STANDIN_NOT_ENTROPY`, a deterministic generator in place of
//! the ring oscillators, because no simulator can run a ring. What these
//! show is that the device is where the device tree says, that the core
//! reaches its registers and its interrupt, and that both engines run it
//! alike. The block's own behaviour is `tests/ip_trng.rs`'s; whether a
//! part's rings give entropy is `ip/crypto/trng/README.md`'s measurement.
//!
//! | Test | What it shows | What it would not catch |
//! |------|---------------|-------------------------|
//! | `the_core_reads_words_from_the_trng` | on the compiled engine, the core reads the TRNG's ID and VERSION (the stand-in flagged) at 0x1003_0000, enables its data interrupt, which reaches `mip.MEIP` as PLIC source 13, and reads four words from DATA through its 32-bit loads' byte lanes | a TRNG whose words are wrong (the block's tests hold them to SHA-256 of its samples) |
//! | `the_two_engines_agree_on_the_system_with_the_trng` | the same program on the event-driven and the compiled engine side by side, every net and memory element compared every clock | anything both engines get wrong alike |
//! | `the_core_reads_the_trng_through_its_seed_csr` | on the compiled engine, the core's Zkr `seed` CSR (0x015) read with `csrrw` from reset until it has eight ES16 values: BIST first (the start-up test), then WAIT, then ES16, never DEAD; every value 32 bits zero-extended, bit 23 (the stand-in) set and the reserved bits zero; and the eight entropy halves exactly the ones the TRNG gave up on its seed port, in order, as the low and then the high half of each word its pool loaded into the port: none skipped, none given twice | the wrong words in the pool (the block's own tests hold them to SHA-256 of its samples); the access control below M, the read-only form's trap, and an access flushed before it retires (the core's own tests, against the model) |
//! | `the_two_engines_agree_on_the_seed_csr` | that program on both engines side by side, every net and memory element compared every clock, and the same checks | anything both engines get wrong alike |

use std::time::Instant;

use reticle::logic::Logic;
use reticle::sim::compiled::{CompileOptions, CompiledSim};
use reticle::sim::{MemoryFiles, NetHandle, SimOptions, Simulator};

use super::Design;
use super::rv;
use super::{
    Pace, RESULTS, Soc, Top, design_of, example, half, is_loop_index, lanes, read, two_state,
};

/// "TRNG" in memory order.
const TRNG_ID: u64 = 0x474E_5254;
/// 0.1.0, and bit 31: the stand-in, which is what the simulation tops
/// build.
const TRNG_VERSION_STANDIN: u64 = 0x8000_0100;

/// The program: at `RESULTS` it stores the TRNG's ID and VERSION; puts
/// PLIC source 13 at priority 1 for context 0 and sets CTRL = EN | IE;
/// spins until `mip.MEIP`; stores the ID context 0 claims and STATUS;
/// reads four words from DATA, each after waiting for STATUS.READY;
/// completes the claim; stores SAMPLES; and stores a 1 at 72 when done.
fn trng_program() -> Vec<u32> {
    use rv::*;
    let mut p = vec![
        auipc(T1, 1),     // t1 = RAM + 0x1000
        lui(T0, 0x10030), // t0 = the TRNG
        lw(T2, T0, 0),    // ID
        sd(T2, T1, 0),
        lw(T2, T0, 4), // VERSION
        sd(T2, T1, 8),
        lui(T3, 0xC000), // the PLIC: source 13 at priority 1, for context 0
        addi(T4, 0, 1),
        sw(T4, T3, 52),
        lui(T5, 0x2),
        add(T5, T3, T5),
        slli(T4, T4, 13),
        sw(T4, T5, 0),
        addi(T4, 0, 5), // CTRL = EN | IE
        sw(T4, T0, 0x10),
        csrr(T4, MIP), // spin until MEIP
        srli(T4, T4, 11),
        andi(T4, T4, 1),
        beq(T4, 0, -12),
        lui(T5, 0xC200), // context 0's claim
        lw(T6, T5, 4),
        sd(T6, T1, 16),
        lw(T2, T0, 0x14), // STATUS
        sd(T2, T1, 24),
    ];
    for k in 0..4 {
        p.extend([
            lw(T2, T0, 0x14), // wait for READY
            andi(T2, T2, 1),
            beq(T2, 0, -8),
            lw(T2, T0, 0x1C), // DATA
            sd(T2, T1, 32 + 8 * k),
        ]);
    }
    p.extend([
        sw(T6, T5, 4),    // complete
        lw(T2, T0, 0x30), // SAMPLES
        sd(T2, T1, 64),
        addi(T4, 0, 1),
        sd(T4, T1, 72),
        SPIN,
    ]);
    p
}

/// The program's results; its 32-bit loads sign-extend, so each is
/// looked at as the 32 bits it is.
fn check_results(result: &dyn Fn(usize) -> u64) {
    let word = |k: usize| result(k) & 0xFFFF_FFFF;
    assert_eq!(result(9), 1, "the program did not finish");
    assert_eq!(word(0), TRNG_ID, "the TRNG's ID at 0x1003_0000");
    assert_eq!(
        word(1),
        TRNG_VERSION_STANDIN,
        "0.1.0, built with the stand-in"
    );
    assert_eq!(result(2), 13, "context 0 claims the TRNG's source");
    assert_eq!(
        word(3) & 0x81,
        0x81,
        "READY and RUNNING when it interrupted"
    );
    let words: Vec<u64> = (4..8).map(word).collect();
    let mut distinct = words.clone();
    distinct.sort_unstable();
    distinct.dedup();
    assert_eq!(distinct.len(), 4, "four different words: {words:x?}");
    assert!(words.iter().all(|&w| w != 0), "{words:x?}");
    assert!(
        word(8) >= 1024,
        "the start-up test's 1024 samples first: {}",
        word(8)
    );
}

#[test]
fn the_core_reads_words_from_the_trng() {
    let Some(dir) = example() else { return };
    let design = design_of(&dir, Some(Top::Sim));
    let mut soc = Soc::with(&design, &dir, Top::Sim, Pace::Now);
    let bytes: Vec<u8> = trng_program()
        .iter()
        .flat_map(|w| w.to_le_bytes())
        .collect();
    soc.load(0, &bytes);
    let start = Instant::now();
    while soc.ram[RESULTS / 8 + 9] != 1 && soc.cycles < 20_000 {
        soc.step();
    }
    println!("{}", soc.rate(start));
    let ram = soc.ram.clone();
    check_results(&|k| ram[RESULTS / 8 + k]);
}

/// Zkr's `seed` CSR.
const SEED: u32 = 0x015;
/// The seed program's results, in doublewords from `RESULTS`: the first
/// value read, the reads in BIST, WAIT, ES16 and DEAD, the eight ES16
/// values, and 1 when it is done.
const SEED_FIRST: usize = 0;
const SEED_COUNTS: usize = 1;
const SEED_VALUES: usize = 6;
const SEED_DONE: usize = 14;

/// The seed program: from reset, `pad` no-ops, then `csrrw t2, seed, x0`
/// over and over, counting the reads in each OPST and keeping the first
/// value and every ES16 value, until it has eight ES16 values (128 bits);
/// then 1 at `SEED_DONE`. The offsets below are with no padding; the
/// no-ops go before the loop, which the branches stay inside.
fn seed_program(pad: usize) -> Vec<u32> {
    use rv::*;
    let mut p = vec![
        auipc(T1, 1),   //  0: t1 = RAM + 0x1000
        addi(A0, 0, 0), //  4: ES16 values so far
        addi(A1, 0, 0), //  8: reads so far
        addi(T0, 0, 8), // 12: ES16 values wanted
    ];
    p.extend(std::iter::repeat_n(addi(0, 0, 0), pad));
    p.extend([
        csrrw(T2, SEED, 0), // 16: read seed
        bne(A1, 0, 8),      // 20: keep the first value read
        sd(T2, T1, 0),      // 24
        addi(A1, A1, 1),    // 28
        srli(T3, T2, 30),   // 32: OPST
        slli(T4, T3, 3),    // 36: its counter, one more
        add(T4, T4, T1),    // 40
        ld(T5, T4, 8),      // 44
        addi(T5, T5, 1),    // 48
        sd(T5, T4, 8),      // 52
        addi(T4, T3, -2),   // 56: ES16?
        bne(T4, 0, 20),     // 60: no: on to 80
        slli(T4, A0, 3),    // 64: keep it
        add(T4, T4, T1),    // 68
        sd(T2, T4, 48),     // 72
        addi(A0, A0, 1),    // 76
        bne(A0, T0, -64),   // 80: again, from 16
        addi(T4, 0, 1),     // 84
        sd(T4, T1, 112),    // 88: done
        SPIN,
    ]);
    p
}

/// What the TRNG gave up on its seed port, seen from inside it: for every
/// clock `seed_rd` reaches it while its port shows ES16, the 16 bits taken
/// and the word in the port when they were.
#[derive(Default)]
struct SeedTakes {
    halves: Vec<(u64, u64)>,
}

/// The one net whose path ends in `suffix`: the TRNG is inside a generate
/// block, whose name the test need not spell.
fn net_ending(nets: &[(String, NetHandle)], suffix: &str) -> NetHandle {
    let found: Vec<&(String, NetHandle)> = nets
        .iter()
        .filter(|(n, _)| n.ends_with(&format!(".{suffix}")))
        .collect();
    assert_eq!(
        found.len(),
        1,
        "one net ending in {suffix}: {:?}",
        found.iter().map(|f| &f.0).collect::<Vec<_>>()
    );
    found[0].1
}

/// The seed program's results, against the TRNG's own record of what it
/// gave up.
fn check_seed_results(result: &dyn Fn(usize) -> u64, takes: &SeedTakes) {
    assert_eq!(result(SEED_DONE), 1, "the seed program did not finish");
    let counts: Vec<u64> = (0..4).map(|k| result(SEED_COUNTS + k)).collect();
    println!(
        "seed reads: {} BIST, {} WAIT, {} ES16, {} DEAD",
        counts[0], counts[1], counts[2], counts[3]
    );
    assert_eq!(result(SEED_FIRST) >> 30, 0, "BIST first: the start-up test");
    assert!(
        counts[0] >= 1 && counts[1] >= 1,
        "BIST, then WAIT: {counts:?}"
    );
    assert_eq!(counts[2], 8, "eight ES16 values");
    assert_eq!(counts[3], 0, "never DEAD");
    let values: Vec<u64> = (0..8).map(|k| result(SEED_VALUES + k)).collect();
    for &v in &values {
        assert_eq!(v >> 32, 0, "seed is 32 bits, zero-extended: {v:#x}");
        assert_eq!(v >> 30, 2, "ES16: {v:#x}");
        assert_eq!(
            v >> 16 & 0x3FFF,
            0x80,
            "bit 23 (the stand-in) alone between OPST and the entropy: {v:#x}"
        );
    }
    let got: Vec<u64> = values.iter().map(|v| v & 0xFFFF).collect();
    let taken: Vec<u64> = takes.halves.iter().map(|h| h.0).collect();
    println!("the core's eight ES16 halves: {got:04x?}");
    assert_eq!(
        got, taken,
        "the halves the core read are the halves the TRNG gave up, in order"
    );
    // Each pair is one word of the pool, low half first.
    for pair in takes.halves.chunks(2) {
        let [(lo, word), (hi, rest)] = [pair[0], pair[1]];
        assert_eq!(word, hi << 16 | lo, "a word given up as its two halves");
        assert_eq!(rest, hi, "the high half alone, once the low one went");
    }
}

/// The seed program with `pad` no-ops on the compiled engine: its results
/// and what the TRNG gave up, and whether a read returned WAIT in the clock
/// `trng` turned ES16 — the case `rv64_soc`'s `seed_seen` is for.
fn run_seed_program(
    design: &Design,
    dir: &std::path::Path,
    pad: usize,
) -> (Vec<u64>, SeedTakes, bool) {
    let mut soc = Soc::with(design, dir, Top::Sim, Pace::Now);
    let bytes: Vec<u8> = seed_program(pad)
        .iter()
        .flat_map(|w| w.to_le_bytes())
        .collect();
    soc.load(0, &bytes);
    let nets = soc.sim.nets();
    let [rd, seed, seed_q, core_rd] =
        ["rng.seed_rd", "rng.seed", "rng.seed_q", "base.trng_seed_rd"]
            .map(|n| net_ending(&nets, n));
    let mut takes = SeedTakes::default();
    let mut raced = false;
    let mut before = 0;
    while soc.ram[RESULTS / 8 + SEED_DONE] != 1 && soc.cycles < 20_000 {
        let value = soc.get(seed);
        if soc.get(core_rd) != 0 && before >> 30 == 1 && value >> 30 == 2 {
            raced = true;
        }
        if soc.get(rd) != 0 && value >> 30 == 2 {
            takes.halves.push((value & 0xFFFF, soc.get(seed_q)));
        }
        before = value;
        soc.step();
    }
    (soc.ram.clone(), takes, raced)
}

#[test]
fn the_core_reads_the_trng_through_its_seed_csr() {
    let Some(dir) = example() else { return };
    let design = design_of(&dir, Some(Top::Sim));
    // The read that meets the TRNG's first word lands at every phase of
    // the polling loop as the padding grows; one of them reads WAIT in the
    // very clock the word arrives.
    let mut races = 0;
    for pad in 0..24 {
        let (ram, takes, raced) = run_seed_program(&design, &dir, pad);
        check_seed_results(&|k| ram[RESULTS / 8 + k], &takes);
        races += usize::from(raced);
    }
    println!("{races} of 24 runs read WAIT in the clock the TRNG turned ES16");
    assert!(races >= 1, "no run reached the WAIT-to-ES16 race");
}

/// `rv64_soc_sim` on both engines side by side, as
/// `the_two_engines_agree_on_the_whole_system` runs `rv64_soc_sim_h264`
/// (that test has the method), with the program above.
#[test]
fn the_two_engines_agree_on_the_system_with_the_trng() {
    let Some(dir) = example() else { return };
    let design = design_of(&dir, Some(Top::Sim));
    let (ram, _) = two_engines(&dir, &design, &trng_program(), 9, 6_000);
    check_results(&|k| ram[RESULTS / 8 + k]);
}

/// The seed program on both engines side by side, the same way.
#[test]
fn the_two_engines_agree_on_the_seed_csr() {
    let Some(dir) = example() else { return };
    let design = design_of(&dir, Some(Top::Sim));
    let (ram, takes) = two_engines(&dir, &design, &seed_program(0), SEED_DONE, 8_000);
    check_seed_results(&|k| ram[RESULTS / 8 + k], &takes);
}

/// Runs `program` on `rv64_soc_sim` on the event-driven and the compiled
/// engine at once, until it stores 1 at doubleword `done` of `RESULTS` or
/// `cap` clocks pass, comparing every net and memory element every clock.
/// Returns the RAM, and what the TRNG's seed port gave up.
fn two_engines(
    dir: &std::path::Path,
    design: &Design,
    program: &[u32],
    done: usize,
    cap: u32,
) -> (Vec<u64>, SeedTakes) {
    let top = half(design, Top::Sim.module());
    let files = || {
        let mut f = MemoryFiles::new();
        f.insert("sw/bootrom.hex", read(dir, "sw/bootrom.hex"));
        f
    };
    let mut fast = CompiledSim::new(
        design,
        CompileOptions {
            top: Some(top.clone()),
            zero_init: true,
            files: Some(Box::new(files())),
            ..CompileOptions::default()
        },
    )
    .unwrap_or_else(|p| panic!("rv64_soc_sim is not eligible for compiled mode: {p:?}"));
    let mut event = Simulator::new(
        design,
        SimOptions {
            top: Some(top),
            files: Some(Box::new(files())),
            ..SimOptions::default()
        },
    )
    .unwrap_or_else(|d| panic!("rv64_soc_sim does not simulate: {d:?}"));
    event.run_until(0);
    let nets = event.nets();
    for (_, h) in &nets {
        let v = two_state(&event.get(*h));
        event.set(*h, v);
    }
    let mems: Vec<_> = event
        .memories()
        .into_iter()
        .zip(fast.memories())
        .map(|((name, e), (_, f))| (name, e, f))
        .collect();
    for (_, e, _) in &mems {
        for k in 0..event.mem_len(*e) as u64 {
            if let Some(v) = event.get_mem(*e, k) {
                event.set_mem(*e, k, two_state(&v));
            }
        }
    }
    event.run_for(1);
    for (_, h) in &nets {
        if fast.is_settable(*h) {
            fast.set(*h, event.get(*h));
        }
    }
    for (_, e, f) in &mems {
        for k in 0..event.mem_len(*e) as u64 {
            if let Some(v) = event.get_mem(*e, k) {
                fast.set_mem(*f, k, v);
            }
        }
    }
    let net = |name: &str| {
        let path = format!("{}.{name}", fast.top_name());
        fast.net(&path).unwrap_or_else(|| panic!("no net {path}"))
    };
    let clk = net("clk");
    let [rst_n, uart_rx, i_req, i_addr, i_ready, i_rdata] = [
        "rst_n",
        "uart_rx",
        "ram_i_req",
        "ram_i_addr",
        "ram_i_ready",
        "ram_i_rdata",
    ]
    .map(net);
    let [d_req, d_we, d_addr, d_be, d_wdata, d_ready, d_rdata] = [
        "ram_d_req",
        "ram_d_we",
        "ram_d_addr",
        "ram_d_be",
        "ram_d_wdata",
        "ram_d_ready",
        "ram_d_rdata",
    ]
    .map(net);
    let mut ram = vec![0u64; 0x2000 / 8];
    for (k, w) in program.chunks(2).enumerate() {
        ram[k] = u64::from(w[0]) | u64::from(*w.get(1).unwrap_or(&0)) << 32;
    }
    let both = |event: &mut Simulator<'_>, fast: &mut CompiledSim<'_>, n: NetHandle, v: Logic| {
        event.set(n, v.clone());
        fast.set(n, v);
    };
    let one = |v: u64| Logic::from_u64(v, 1);
    for n in [i_ready, d_ready, uart_rx] {
        both(&mut event, &mut fast, n, one(1));
    }
    event.set(clk, one(0));
    let edge = |event: &mut Simulator<'_>, fast: &mut CompiledSim<'_>| {
        event.run_for(4);
        event.set(clk, one(1));
        event.run_for(5);
        event.set(clk, one(0));
        fast.step();
    };
    both(&mut event, &mut fast, rst_n, one(0));
    edge(&mut event, &mut fast);
    edge(&mut event, &mut fast);
    both(&mut event, &mut fast, rst_n, one(1));
    let get = |fast: &mut CompiledSim<'_>, n: NetHandle| fast.get(n).to_u64().expect("two-state");
    let all = fast.nets();
    let [seed_rd, seed, seed_q] =
        ["rng.seed_rd", "rng.seed", "rng.seed_q"].map(|n| net_ending(&all, n));
    let mut takes = SeedTakes::default();
    let start = Instant::now();
    let mut clocks: u32 = 0;
    let mut compared = 0u64;
    while clocks < cap && ram[RESULTS / 8 + done] != 1 {
        if get(&mut fast, seed_rd) != 0 {
            let value = get(&mut fast, seed);
            if value >> 30 == 2 {
                takes.halves.push((value & 0xFFFF, get(&mut fast, seed_q)));
            }
        }
        if get(&mut fast, i_req) != 0 {
            let at = get(&mut fast, i_addr) as usize / 8;
            let v = Logic::from_u64(*ram.get(at).unwrap_or(&0), 64);
            both(&mut event, &mut fast, i_rdata, v);
        }
        if get(&mut fast, d_req) != 0 {
            let at = get(&mut fast, d_addr) as usize / 8;
            assert!(at < ram.len(), "a data access at RAM + {:#x}", at * 8);
            if get(&mut fast, d_we) != 0 {
                let mask = lanes(get(&mut fast, d_be));
                ram[at] = (ram[at] & !mask) | (get(&mut fast, d_wdata) & mask);
            } else {
                both(&mut event, &mut fast, d_rdata, Logic::from_u64(ram[at], 64));
            }
        }
        event.run_for(1);
        for (name, h) in &nets {
            let want = event.get(*h);
            if want.width() == 0 || *h == clk || is_loop_index(name, want.width()) {
                continue;
            }
            let got = fast.get(*h);
            assert!(
                !want.has_unknown() && want.value_words() == got.value_words(),
                "clock {clocks}: {name} is {want} on the event-driven engine, {got} compiled"
            );
            compared += 1;
        }
        for (name, e, f) in &mems {
            for k in 0..event.mem_len(*e) as u64 {
                let want = event.get_mem(*e, k).expect("in range");
                let got = fast.get_mem(*f, k).expect("in range");
                assert!(
                    !want.has_unknown() && want.value_words() == got.value_words(),
                    "clock {clocks}: {name}[{k}] is {want} on the event-driven engine, {got} \
                     compiled"
                );
                compared += 1;
            }
        }
        edge(&mut event, &mut fast);
        clocks += 1;
    }
    let secs = start.elapsed().as_secs_f64();
    println!(
        "{clocks} clocks of rv64_soc_sim with the TRNG on both engines, {} nets and {} \
         memories, {compared} values compared, in {secs:.1} s",
        nets.len(),
        mems.len()
    );
    (ram, takes)
}

/// OpenSBI and Linux with `sw/linux/trng`'s driver built in, on
/// `rv64_soc_sim` (whose TRNG is the stand-in: the kernel's command line
/// says `allow_standin=1`), to `/init` reading 64 bytes from `/dev/hwrng`
/// and then reading Zkr's `seed` CSR from user mode in a child, which
/// must die of SIGILL. Needs `tools/rv64_soc_build.sh linux-trng`; about
/// an hour of a release build. `RETICLE_RV64_SOC_CYCLES` caps it (default
/// 60 million).
///
/// Every access to `seed` that retires is counted at the core's
/// `seed_rd`, by the mode it ran in and the OPST it returned: the
/// kernel's must be there (S, some ES16), none may return DEAD, none may
/// retire in U, and at the end `mseccfg` must have SSEED set and USEED
/// clear, as OpenSBI v1.9 leaves it on a hart that says `zkr`. The
/// command line must say `random.trust_cpu=off` (the device tree's
/// `bootargs`), so that the stand-in is never credited as entropy.
///
/// Would catch: the driver not binding to the node, refusing the device,
/// the framework not registering it, a read of `/dev/hwrng` that fails or
/// returns short, or zeros; the kernel not reading `seed` (Zkr not taken
/// from the tree, or SSEED never set: the read would trap and the boot
/// die); `seed` readable from U; the tree's `trust_cpu=off` lost. Would
/// not catch: anything about entropy (the bytes are the stand-in's), a
/// quality the kernel credits wrongly, or whether the kernel credited
/// what it read (`trust_cpu` is read from the command line, not traced
/// into `random.c`).
#[test]
#[ignore = "runs for about an hour: Linux to /init reading /dev/hwrng"]
fn linux_reads_the_trng_through_dev_hwrng() {
    let Some(dir) = example() else { return };
    let Some(firmware) = super::image(
        "opensbi_linux_trng.bin",
        "tools/rv64_soc_build.sh linux-trng",
    ) else {
        return;
    };
    let design = design_of(&dir, Some(Top::Sim));
    let mut soc = Soc::with(&design, &dir, Top::Sim, Pace::Now);
    soc.load(0, &firmware);
    let cap = super::limit("RETICLE_RV64_SOC_CYCLES", 60_000_000);
    let (seed_rd, seed_r, privilege) = (
        soc.net("soc.base.cpu.seed_rd"),
        soc.net("soc.base.cpu.seed_r"),
        soc.net("soc.base.cpu.priv"),
    );
    // reads[mode][OPST]: BIST, WAIT, ES16, DEAD.
    let mut reads = [[0u64; 4]; 4];
    let mut first_s_es16: Option<u64> = None;
    let start = Instant::now();
    let mut found = false;
    let needle = b"trng init: done";
    let mut seen = 0;
    while soc.cycles < cap && !found {
        soc.step();
        if soc.get(seed_rd) != 0 {
            let (mode, opst) = (
                soc.get(privilege) as usize,
                (soc.get(seed_r) >> 30) as usize,
            );
            reads[mode][opst] += 1;
            if mode == 1 && opst == 2 && first_s_es16.is_none() {
                first_s_es16 = Some(soc.cycles);
            }
        }
        if soc.console.len() != seen {
            seen = soc.console.len();
            found = soc.console.ends_with(needle);
        }
        if soc.cycles.is_multiple_of(2_000_000) {
            println!("[pc {:#x}] {}", soc.pc(), soc.rate(start));
        }
    }
    let text = soc.console_text();
    println!("{text}");
    println!("{}; {}", soc.rate(start), super::memory_use());
    for (mode, name) in [(3, "M"), (1, "S"), (0, "U")] {
        let [bist, wait, es16, dead] = reads[mode];
        println!(
            "seed reads retired in {name}: {bist} BIST, {wait} WAIT, {es16} ES16, {dead} DEAD"
        );
    }
    println!("the kernel's first ES16: clock {first_s_es16:?}");
    let (sseed, useed) = (
        soc.get(soc.net("soc.base.cpu.mseccfg_sseed")),
        soc.get(soc.net("soc.base.cpu.mseccfg_useed")),
    );
    println!("mseccfg at the end: SSEED {sseed}, USEED {useed}");
    assert!(found, "/init did not finish within {cap} clocks");
    assert!(
        text.lines()
            .any(|l| l.starts_with("Kernel command line:") && l.contains("random.trust_cpu=off")),
        "the command line does not say random.trust_cpu=off:\n{text}"
    );
    assert!(
        reads[1][2] > 0,
        "the kernel read no ES16 from seed: {reads:?}"
    );
    assert!(
        reads.iter().all(|m| m[3] == 0),
        "a seed read returned DEAD: {reads:?}"
    );
    assert_eq!(reads[0], [0; 4], "seed reads retired in U");
    assert_eq!((sseed, useed), (1, 0), "mseccfg's SSEED and USEED");
    assert!(
        text.contains("trng init: seed from user mode: SIGILL"),
        "seed from user mode did not trap:\n{text}"
    );
    assert!(
        !text.contains("Oops") && !text.contains("Kernel panic") && !text.contains("WARNING:"),
        "a kernel fault:\n{text}"
    );
    assert!(
        text.contains("SIMULATION STAND-IN: NOT ENTROPY"),
        "the driver did not say what it registered:\n{text}"
    );
    let line = text
        .lines()
        .find_map(|l| l.trim_end().strip_prefix("trng init: /dev/hwrng "))
        .unwrap_or_else(|| panic!("no bytes from /dev/hwrng:\n{text}"));
    assert_eq!(line.len(), 128, "64 bytes in hex: {line}");
    assert!(
        line.chars().any(|c| c != '0'),
        "/dev/hwrng gave zeros: {line}"
    );
}
