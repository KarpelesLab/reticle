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

use std::time::Instant;

use reticle::logic::Logic;
use reticle::sim::compiled::{CompileOptions, CompiledSim};
use reticle::sim::{MemoryFiles, NetHandle, SimOptions, Simulator};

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

/// `rv64_soc_sim` on both engines side by side, as
/// `the_two_engines_agree_on_the_whole_system` runs `rv64_soc_sim_h264`
/// (that test has the method), with the program above.
#[test]
fn the_two_engines_agree_on_the_system_with_the_trng() {
    let Some(dir) = example() else { return };
    let design = design_of(&dir, Some(Top::Sim));
    let top = half(&design, Top::Sim.module());
    let files = || {
        let mut f = MemoryFiles::new();
        f.insert("sw/bootrom.hex", read(&dir, "sw/bootrom.hex"));
        f
    };
    let mut fast = CompiledSim::new(
        &design,
        CompileOptions {
            top: Some(top.clone()),
            zero_init: true,
            files: Some(Box::new(files())),
            ..CompileOptions::default()
        },
    )
    .unwrap_or_else(|p| panic!("rv64_soc_sim is not eligible for compiled mode: {p:?}"));
    let mut event = Simulator::new(
        &design,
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
    for (k, w) in trng_program().chunks(2).enumerate() {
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
    let start = Instant::now();
    let mut clocks: u32 = 0;
    let mut compared = 0u64;
    while clocks < 6_000 && ram[RESULTS / 8 + 9] != 1 {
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
    check_results(&|k| ram[RESULTS / 8 + k]);
}

/// OpenSBI and Linux with `sw/linux/trng`'s driver built in, on
/// `rv64_soc_sim` (whose TRNG is the stand-in: the kernel's command line
/// says `allow_standin=1`), to `/init` reading 64 bytes from `/dev/hwrng`.
/// Needs `tools/rv64_soc_build.sh linux-trng`; about an hour of a release
/// build. `RETICLE_RV64_SOC_CYCLES` caps it (default 60 million).
///
/// Would catch: the driver not binding to the node, refusing the device,
/// the framework not registering it, a read of `/dev/hwrng` that fails or
/// returns short, or zeros. Would not catch: anything about entropy (the
/// bytes are the stand-in's), or a quality the kernel credits wrongly.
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
    let start = Instant::now();
    let mut found = false;
    while soc.cycles < cap {
        if soc.run_until("trng init: done", 2_000_000.min(cap - soc.cycles)) {
            found = true;
            break;
        }
        println!("[pc {:#x}] {}", soc.pc(), soc.rate(start));
    }
    let text = soc.console_text();
    println!("{text}");
    println!("{}; {}", soc.rate(start), super::memory_use());
    assert!(found, "/init did not finish within {cap} clocks");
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
