//! `examples/rv32_mcu` — `rv32i_serial_mcu` and its core in a payload —
//! placed, routed and timed on every family that times it, and held to the
//! clock its board runs it at.
//!
//! | Test | Target | What it pins |
//! |------|--------|--------------|
//! | `the_basys_3_build_meets_100_mhz_with_margin` | Artix-7 `xc7a35t-cpg236`, speed grade 1 | built as `board/basys3.rcf` says, timing-driven: the MCU's whole domain is timed and its routed estimate is at most 9.0 ns of the 10 ns constraint |
//! | `the_ice40_builds_are_timed` | iCE40 UP5K and HX8K | the longest register-to-register path the analysis finds: at least 16 and 46.5 MHz |
//! | `the_cynthion_build_is_shallow_and_keeps_its_divider` | ECP5 `ecp5-12f-CABGA256` | the mapped depth, at most 9 levels, and that the example's default `SYS_DIV` is 2 whenever it is more than 12 |
//!
//! # What is measured and what is not
//!
//! The **Artix-7** figure is a static timing analysis of the routed design
//! with the delay model `docs/fpga-vivado-parity.md` fitted to Vivado
//! 2026.1's timer, at the part's grade (1 on the Basys 3's XC7A35T): an
//! estimate in nanoseconds, measured against Vivado's timer on other
//! designs, never against this design on a part. The **iCE40** figures are
//! `icestorm::timing::analyse` of the bitstream itself, with IceStorm's
//! slow-corner delays (`docs/fpga-icestorm.md`: within 3.6 % of nextpnr and
//! 2.8 % of icetime). The **ECP5** has no delay model in Reticle at all —
//! `docs/fpga-trellis.md`, "How many nanoseconds" — so all it gives is a
//! count of lookup-table levels, and whether 9 of them close 60 MHz on the
//! LFE5U-12F is not known; the board is what will say.
//!
//! All three are counts, not wall-clock times: the same design gives the
//! same figure on any machine.
//!
//! # What these would catch
//!
//! - The core or the MCU growing a longer path: the critical path today is
//!   the core's register store, from its read port through the operand
//!   selection, the ALU's adder and the result selection into its own
//!   write data (the iCE40 analysis names `ram/WDATA`; on the Artix-7, at
//!   a tighter constraint to make the analysis list it, a `RAMB18E1`'s
//!   `DOBDO` to the other copy's `DIN`), and a change that lengthens it,
//!   or adds a longer one, moves every figure here. Until 2026-12-10 it
//!   was from `state` through the immediate's chunk multiplexer, the
//!   adder, the branch condition and `late_trap` into `state`'s enable;
//!   the trap is now decided from flip-flops and the immediate is one.
//! - The Basys 3 build going back to a divided clock: with `SYS_DIV = 2`
//!   the MCU sits on a flip-flop's output, which no constraint names, and
//!   the 7-series analysis then times only the divider — a "1.13 ns of
//!   10 ns" that says nothing about the processor. The test asserts
//!   `SYS_DIV=1` in the board file, an estimate of at least 4 ns, and no
//!   clock pin on general interconnect; each of the three fails on that
//!   build (the second and third checked by building it, 2026-12-10).
//! - The Cynthion's divider being dropped to 1 while the depth is above
//!   the 12 levels the ECP5 was measured to run at 60 MHz. (At 9 levels
//!   the test allows either; why the default is still 2 is on that test.)
//!
//! # What they would not
//!
//! Anything on silicon. A path the analysis does not see — a clock domain
//! crossing, an input or output pin's timing (the 7-series flow times a pin
//! only when an input or output delay names it; the iCE40 analysis times no
//! pin), hold — is not in these figures, and nor is the ECP5's time at all.
//!
//! Each test skips, saying why, when its fabric database is not in the
//! cache: `reticle fetch prjxray-db`, `reticle fetch icestorm`,
//! `reticle fetch prjtrellis-db`. The builds run with `--offline`, so a
//! test never fetches one.

#![cfg(all(feature = "fpga", feature = "cli"))]

use std::path::{Path, PathBuf};
use std::process::Command;

#[path = "jobs/mod.rs"]
mod jobs;

fn example() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/rv32_mcu")
}

/// The example's sources, as its README's command names them, relative to
/// the example's directory (the firmware's path is relative to it too).
const SOURCES: [&str; 3] = [
    "rtl/rv32_mcu_top.v",
    "../../ip/cpu/rv32i_serial_mcu/rtl/rv32i_serial_mcu.v",
    "../../ip/cpu/rv32i_serial/rtl/rv32i_serial.v",
];

/// One `reticle fpga --bitstream` of the example: its stderr, or `None`
/// with the reason printed when the fabric database is not there.
fn build(name: &str, device: &str, args: &[&str]) -> Option<String> {
    // `/examples` and `/ip` are not in the published crate.
    if let Some(missing) = SOURCES.iter().find(|s| !example().join(s).is_file()) {
        eprintln!("skipping {name}: {missing} is not in this copy of the crate");
        return None;
    }
    let out_dir =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("rv32i_serial_timing_{name}"));
    std::fs::create_dir_all(&out_dir).expect("the output directory");
    let bit = out_dir.join("out.bit");
    let output = Command::new(env!("CARGO_BIN_EXE_reticle"))
        .current_dir(example())
        .args([
            "fpga",
            "--offline",
            "--report",
            "--device",
            device,
            "--top",
            "rv32_mcu_top",
        ])
        .arg("--output-dir")
        .arg(&out_dir)
        .arg("--bitstream")
        .arg(&bit)
        .args(args)
        .args(SOURCES)
        .output()
        .expect("the reticle binary runs");
    let text = String::from_utf8_lossy(&output.stderr).into_owned()
        + &String::from_utf8_lossy(&output.stdout);
    if !output.status.success() {
        if text.contains("fetching is off") {
            let why = text
                .lines()
                .find(|l| l.contains("fetching is off"))
                .unwrap_or_default();
            eprintln!("skipping {name}: {why}");
            return None;
        }
        panic!("{name}: the build failed:\n{text}");
    }
    // The two checks every bitstream of this project is held to, in the
    // words each family's flow says them: every set bit decodes, and the
    // arcs it selects are the router's.
    assert!(
        text.contains("with 0 unexplained") || text.contains("; 0 bit(s) unexplained"),
        "{name}: not every set bit decodes:\n{text}"
    );
    assert!(
        text.contains("exactly the"),
        "{name}: the decoded arcs are not the router's:\n{text}"
    );
    Some(text)
}

/// The `--param` arguments a board file's header names, from its lines
/// `#   --param N=V --param ...`, so this test builds exactly what the
/// board file tells a reader to build.
fn board_params(rcf: &str) -> Vec<String> {
    let text = std::fs::read_to_string(example().join("board").join(rcf)).expect("the board file");
    let mut params = Vec::new();
    for line in text.lines().take_while(|l| l.starts_with('#')) {
        let mut words = line.trim_start_matches('#').split_whitespace();
        while let Some(word) = words.next() {
            if word == "--param" {
                params.push("--param".to_owned());
                params.push(words.next().expect("a value after --param").to_owned());
            }
        }
    }
    params
}

/// The number after `key` in `text`, up to the next space.
fn number_after(text: &str, key: &str) -> Option<f64> {
    let at = text.find(key)? + key.len();
    text[at..]
        .split(|c: char| c.is_whitespace() || c == ',')
        .find(|w| !w.is_empty())?
        .parse()
        .ok()
}

/// **The Basys 3 build meets 100 MHz with a tenth to spare.** Built with
/// the parameters `board/basys3.rcf` names (`SYS_DIV = 1`: the MCU on the
/// board's 100 MHz) and `--timing-driven`, the routed estimate of the
/// constrained domain is at most 9.0 ns of 10 ns. Measured 2026-12-10:
/// **8.43 ns**, 119 MHz, 1.57 ns of slack. That is the default placement
/// seed, and on this part the seed moves the figure more than the last
/// change to the core did: over the default seed and seeds 1 to 3
/// (`--place-seed`), the core before it gave
/// 8.36, 9.20, 8.59 and 8.27 ns (mean 8.61), and after it 8.43, 7.97,
/// 8.38 and 8.06 (mean 8.21). The latest path is now the register
/// store's own read to write, through the operand selection, the ALU's
/// `CARRY4` and the result selection, and a block RAM's clock-to-out is
/// a quarter of it; the bound stays at 9.0 for that spread.
///
/// And that domain is the processor's: the estimate is at least 4 ns, and
/// no clock pin is on general interconnect. With `SYS_DIV = 2` the
/// estimate reads 1.13 ns, because it times only the divider's flip-flop
/// and the processor's clock is a net no constraint names, and both of
/// those assertions fail.
#[test]
fn the_basys_3_build_meets_100_mhz_with_margin() {
    if !example().join("board/basys3.rcf").is_file() {
        eprintln!("skipping: examples/rv32_mcu is not in this copy of the crate");
        return;
    }
    let params = board_params("basys3.rcf");
    assert!(
        params
            .windows(2)
            .any(|w| w[0] == "--param" && w[1] == "SYS_DIV=1"),
        "board/basys3.rcf names SYS_DIV=1: {params:?}"
    );
    let rcf = example().join("board/basys3.rcf");
    let mut args: Vec<&str> = vec![
        "--timing-driven",
        "--constraints",
        rcf.to_str().expect("utf-8"),
    ];
    args.extend(params.iter().map(String::as_str));
    let Some(log) = build("basys3", "xc7a35t-cpg236", &args) else {
        return;
    };
    let line = log
        .lines()
        .find(|l| l.starts_with("note: routed timing estimate:"))
        .unwrap_or_else(|| panic!("no routed timing estimate:\n{log}"));
    eprintln!("basys 3: {line}");
    let ns = number_after(line, "sys ").expect("the domain `sys` is timed");
    let period = number_after(line, "ns of ").expect("its period");
    assert!((period - 10.0).abs() < 1e-9, "{line}");
    assert!(
        ns <= 9.0,
        "the MCU's routed estimate is {ns:.2} ns of 10: {line}"
    );
    // The domain timed is the processor's: a path of a dozen levels and a
    // carry chain is several nanoseconds, and the divider's lone flip-flop
    // is one. And no clock pin is left on general interconnect, as the
    // divider's own is when it divides.
    assert!(
        ns >= 4.0,
        "{ns:.2} ns is not the processor's path; is the MCU's clock timed? {line}"
    );
    assert!(
        !log.contains("driven by a clock no global buffer drives"),
        "a clock pin is on general interconnect:\n{log}"
    );
}

/// **The iCE40 builds are timed, and hold their figures.** The example at
/// `SYS_DIV = 1` without its serial window (no iCE40 board file: it
/// measures the processor, not a board), placed and routed for an UP5K and
/// an HX8K, and the bitstream timed by `icestorm::timing::analyse`.
/// Measured 2026-12-10: **17.92 MHz** (55.81 ns) on the UP5K and
/// **51.98 MHz** (19.24 ns) on the HX8K, both ending at the register
/// store's write data (`ram/WDATA`). The bounds are a tenth under those.
/// Before the misaligned-branch trap moved to `EXEC2`'s prime and the
/// immediate became a shift register: 16.66 and 44.60 MHz, on the path
/// from `state` to `state`'s clock enable through the ALU's adder. With
/// `--place-seed` 1 to 4 the same core gives 19.90..21.00 and
/// 48.94..52.59 MHz: the default seed's UP5K figure is the lowest of the
/// five, and the bounds are against it.
#[test]
fn the_ice40_builds_are_timed() {
    let parts = [
        ("up5k", "ice40-up5k-sg48", 16.0),
        ("hx8k", "ice40-hx8k-ct256", 46.5),
    ];
    let results = jobs::map(&parts, |(name, device, _)| {
        build(
            &format!("ice40_{name}"),
            device,
            &["--param", "SYS_DIV=1", "--param", "WINDOW=0"],
        )
    });
    for ((name, _, floor), log) in parts.iter().zip(results) {
        let Some(log) = log else { continue };
        let Some(line) = log
            .lines()
            .find(|l| l.contains("longest register-to-register path"))
        else {
            eprintln!(
                "skipping {name}: the build was not timed (no timing figures beside the chip database)"
            );
            continue;
        };
        eprintln!("{name}: {line}");
        let mhz = number_after(line, "ns, ").expect("a frequency");
        assert!(
            mhz >= *floor,
            "{name}: {mhz:.2} MHz, under the {floor} MHz it is held to: {line}"
        );
    }
}

/// **The Cynthion build is 9 levels deep, and keeps its divider while
/// it is deeper than the ECP5 has been measured to run at 60 MHz.**
/// Reticle's ECP5 flow has no delay model, so the mapped depth is the
/// only figure: 9 lookup-table levels, measured 2026-12-10, carry cells
/// included, held here to at most 9 (it was 13, then 12, before the
/// misaligned-branch trap and the immediate came off the path).
/// `docs/fpga-trellis.md` measured 12 levels working at 60 MHz on this
/// part and 19 failing, so while the depth is above 12 the default
/// `SYS_DIV` must be 2 (30 MHz), and this test says so if it is lowered.
///
/// At 9 the rule allows `SYS_DIV = 1`, and the default is still 2, for
/// three reasons that are evidence rather than levels: (1) the latest
/// path now starts and ends at a block RAM (the register store's read and
/// write), and whether the 12-level design that ran at 60 MHz had a block
/// RAM's clock-to-out on its path was not checked; (2) the iCE40 HX8K,
/// a slower fabric than the ECP5's by Lattice's datasheets (quoted, not
/// measured), times this design at 52 MHz, under 60, so it no longer
/// argues for 60 by itself; (3) nothing of this example has run on a
/// board yet, and the first run should settle the block RAM contents at
/// 30 MHz before a failure at 60 could be confused with them. The 60 MHz
/// build (`--param SYS_DIV=1`) is the board experiment the example's
/// README describes.
///
/// What it would not catch: whether 9 levels close 60 MHz, or 30 — the
/// board's question.
#[test]
fn the_cynthion_build_is_shallow_and_keeps_its_divider() {
    let rcf = example().join("board/cynthion.rcf");
    let Some(log) = build(
        "cynthion",
        "ecp5-12f-CABGA256",
        &["--constraints", rcf.to_str().expect("utf-8")],
    ) else {
        return;
    };
    let depth = log
        .lines()
        .find_map(|l| l.trim().split_once(" LUTs, depth "))
        .map(|(_, d)| d.trim().parse::<u32>().expect("a depth"))
        .unwrap_or_else(|| panic!("no depth in the report:\n{log}"));
    eprintln!("cynthion: depth {depth}");
    assert!(depth <= 9, "the example maps to {depth} levels on the ECP5");
    let top = std::fs::read_to_string(example().join("rtl/rv32_mcu_top.v")).expect("the top");
    let div = top
        .lines()
        .find_map(|l| {
            let l = l.trim();
            l.strip_prefix("parameter integer SYS_DIV")
                .and_then(|r| r.trim().strip_prefix('='))
                .map(|r| r.trim().trim_end_matches(',').trim().to_owned())
        })
        .expect("a SYS_DIV parameter");
    if depth > 12 {
        assert_eq!(
            div, "2",
            "depth {depth} has not been shown to close 60 MHz on the ECP5, so SYS_DIV stays 2"
        );
    }
}
