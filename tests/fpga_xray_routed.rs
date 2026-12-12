//! The design a 7-series bitstream is made from computes what its RTL does.
//!
//! After routing, the flow pairs lookup tables and rewrites the truth table
//! of every table the router reached on other inputs than the mapper named
//! (`xray::lutswap`): on a small design most of them. The bitstream is
//! generated from that rewritten design, and every check the flow makes of
//! it — every bit decodes, every arc is one the router chose — is about
//! wires, not about what the tables compute. `--routed-netlist` writes that
//! design as Verilog; this test simulates it against the RTL, cycle by
//! cycle, with `examples/husky/sim`'s cell models.
//!
//! Would catch a table's inputs permuted one way and its truth table the
//! other, a pair's halves swapped or its `I5` misused, or a flip-flop or
//! carry configured as something else in the written netlist; would not
//! catch a bitstream that encodes that netlist wrongly, which the decode
//! checks are for, nor anything about timing. Skips without a Project
//! X-Ray database.

#![cfg(all(feature = "fpga", feature = "sim", feature = "cli"))]

use std::path::Path;
use std::process::Command;

/// The database root, or `None` (and why) when there is none.
fn chipdb() -> Option<String> {
    let probe = "artix7/xc7a35tcpg236-1/package_pins.csv";
    if let Ok(root) = std::env::var("RETICLE_CHIPDB") {
        if Path::new(&format!("{root}/{probe}")).exists() {
            return Some(root);
        }
        eprintln!("skipped: RETICLE_CHIPDB is `{root}` but has no `{probe}`");
        return None;
    }
    let var = |v| std::env::var(v).ok().filter(|s: &String| !s.is_empty());
    let cache = var("XDG_CACHE_HOME")
        .or_else(|| var("LOCALAPPDATA").filter(|_| cfg!(windows)))
        .map(|d| format!("{d}/reticle"))
        .or_else(|| var("HOME").map(|h| format!("{h}/.cache/reticle")));
    let dir = cache.map(|c| format!("{c}/prjxray-db/0a0addedd73e7e4139d52a6d8db4258763e0f1f3"));
    match dir {
        Some(dir) if Path::new(&format!("{dir}/{probe}")).is_file() => Some(dir),
        _ => {
            eprintln!(
                "skipped: needs a Project X-Ray database with the CPG236 package; run \
                 `reticle fetch prjxray-db` or set RETICLE_CHIPDB to a prjxray-db checkout"
            );
            None
        }
    }
}

/// Builds `testdata/fpga/<name>/dut.v` for a Basys 3, under `seed` when
/// there is one and the flow's own otherwise, writes
/// the routed netlist, and simulates it beside the RTL with that folder's
/// `tb.v`, which prints `PASS:` when every cycle agreed. Returns the
/// build's messages, or `None` when it skipped.
fn routed_agrees_with_rtl(name: &str, seed: Option<&str>) -> Option<String> {
    let root = chipdb()?;
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let dir = here.join("testdata/fpga").join(name);
    if !dir.join("dut.v").is_file() {
        eprintln!("skipped: `testdata/` is not in the published crate");
        return None;
    }
    let seed_name = seed.unwrap_or("default");
    let out =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("routed-netlist-{name}-{seed_name}"));
    let _ = std::fs::remove_dir_all(&out);
    std::fs::create_dir_all(&out).unwrap();
    let routed = out.join("routed.v");
    let run = Command::new(env!("CARGO_BIN_EXE_reticle"))
        .args([
            "fpga",
            // Untimed, as written: docs/fpga.md, "Timing-driven by default".
            "--no-timing-driven",
            "--device",
            "xc7a35t-cpg236",
            "--chipdb",
            &root,
            "--top",
            "dut",
        ])
        // A seed asks for the seeded placement it named before the 7 series'
        // stopped reading one, so that each seed is still a placement of its
        // own: see `a_placement_seed_chooses_the_placement`.
        .args(seed.iter().flat_map(|s| {
            [
                "--place-seed",
                *s,
                "--place-global",
                "auto",
                "--place-refine",
                "anneal",
            ]
        }))
        .arg("--constraints")
        .arg(dir.join("dut.rcf"))
        .arg("--output-dir")
        .arg(&out)
        .arg("--bitstream")
        .arg(out.join("dut.bit"))
        .arg("--routed-netlist")
        .arg(&routed)
        .arg(dir.join("dut.v"))
        .output()
        .expect("the reticle binary runs");
    let built = String::from_utf8_lossy(&run.stderr).into_owned();
    assert!(run.status.success(), "{built}");
    // The test is only worth its time if tables were moved.
    assert!(
        built.contains("take their inputs on other pins than mapped"),
        "{built}"
    );

    let text = std::fs::read_to_string(&routed).unwrap();
    let renamed = text.replacen("module dut ", "module dut_routed ", 1);
    assert_ne!(renamed, text, "the routed netlist's top is `dut`");
    let netlist = out.join("routed_renamed.v");
    std::fs::write(&netlist, renamed).unwrap();
    let sim = here.join("examples/husky/sim");
    let run = Command::new(env!("CARGO_BIN_EXE_reticle"))
        .args(["sim", "--quiet", "--top", "tb"])
        .arg(dir.join("tb.v"))
        .arg(dir.join("dut.v"))
        .arg(&netlist)
        .arg(sim.join("xilinx_cells.v"))
        .arg(sim.join("xilinx_primitives.v"))
        .output()
        .expect("the reticle binary runs");
    let stdout = String::from_utf8_lossy(&run.stdout);
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(run.status.success(), "{stderr}");
    assert!(
        stdout.contains("PASS:"),
        "{name}, seed {seed_name}:\n{stdout}\n{stderr}"
    );
    Some(built)
}

#[test]
fn a_routed_netlist_computes_what_its_rtl_does() {
    routed_agrees_with_rtl("routed", None);
}

/// **A pair of tables with one function on both outputs keeps `A6` for
/// choosing the half.** `testdata/fpga/negate` is `x[15] ? ~x + 1 : x`:
/// each lane of the negation's carry chain has `~x[i]` as its propagate and
/// as its generate, paired into one `LUT6_2` whose two halves are equal.
/// Such a table does not read `I5` by its truth table, the router was
/// offered `A6` for `x[i]`, and where it took it `O5` — the generate, which
/// cannot see `A6` — became a constant one: the routed netlist of this
/// design differed from its RTL on a quarter to a half of the cycles under
/// each of these seeds, and an XC7A100T built so converted negative
/// integers to floats wrongly while every simulation before routing was
/// right. Three seeds, since which lanes the router moves is its choice.
/// Would catch `A6` offered for a table that drives `O5`; would not catch a
/// bitstream that encodes the netlist wrongly.
#[test]
fn a_negation_on_the_carry_chain_survives_routing() {
    for seed in ["1", "2", "3"] {
        let Some(built) = routed_agrees_with_rtl("negate", Some(seed)) else {
            return;
        };
        assert!(
            built.contains("of the pairs are a carry lane's propagate and generate"),
            "the lanes are no longer paired, so this no longer tests them:\n{built}"
        );
    }
}

/// **`--place-seed` chooses the anneal's placement, the same seed the same
/// one, and the 7 series' default and `--place-refine descend` read no
/// seed.** `dut.v` annealed twice under one seed gives one bitstream, and
/// under another a different one; by default, and under the descent, seeds 1
/// and 7 give one bitstream each. Would catch the option ignored (every seed
/// the same bitstream), the placement depending on anything but the seed
/// (two runs of one seed differing), or a seed leaking into the default's
/// walks or the descent; would not catch a seed whose placement is worse,
/// which is what the option is for finding out. The seedless halves are
/// `place`'s `the_descent_gives_one_placement_whatever_the_seed` through the
/// whole flow, whose global placement, legalisation, walk (two of them until
/// the evening of 2026-12-12), displacing macros and timing
/// rounds that test does not reach.
///
/// Until 2026-12-12 the default was the seeded anneal followed by the
/// descent (`both`), and this test pinned the default reading the seed; it
/// now names the anneal for that half, and pins the default not reading it.
#[test]
fn a_placement_seed_chooses_the_placement() {
    let Some(root) = chipdb() else { return };
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let dir = here.join("testdata/fpga/routed");
    if !dir.join("dut.v").is_file() {
        eprintln!("skipped: `testdata/` is not in the published crate");
        return;
    }
    let build = |seed: &str, run: &str, refine: &[&str]| -> Vec<u8> {
        let out = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("place-seed-{seed}-{run}-{}", refine.join("-")));
        let _ = std::fs::remove_dir_all(&out);
        std::fs::create_dir_all(&out).unwrap();
        let bit = out.join("dut.bit");
        let done = Command::new(env!("CARGO_BIN_EXE_reticle"))
            .args([
                "fpga",
                // Untimed, as written: docs/fpga.md, "Timing-driven by default".
                "--no-timing-driven",
                "--device",
                "xc7a35t-cpg236",
                "--chipdb",
                &root,
                "--top",
                "dut",
            ])
            .args(["--place-seed", seed])
            .args(refine)
            .arg("--constraints")
            .arg(dir.join("dut.rcf"))
            .arg("--output-dir")
            .arg(&out)
            .arg("--bitstream")
            .arg(&bit)
            .arg(dir.join("dut.v"))
            .output()
            .expect("the reticle binary runs");
        assert!(
            done.status.success(),
            "{}",
            String::from_utf8_lossy(&done.stderr)
        );
        std::fs::read(&bit).unwrap()
    };
    let anneal = ["--place-refine", "anneal"];
    let (one, again, other) = (
        build("1", "a", &anneal),
        build("1", "b", &anneal),
        build("7", "a", &anneal),
    );
    assert!(one == again, "one seed, two bitstreams");
    assert!(one != other, "two seeds, one bitstream");
    let (one, other) = (build("1", "a", &[]), build("7", "a", &[]));
    assert!(one == other, "the default read the seed");
    let descend = ["--place-refine", "descend"];
    let (one, other) = (build("1", "a", &descend), build("7", "a", &descend));
    assert!(one == other, "the descent read the seed");
}

/// **A route that does not converge is placed again with the next seed.**
/// Held to one pass, which ignores congestion, `dut.v` cannot converge;
/// with three attempts from seed 5 the build places it at 5, 6 and 7,
/// says so between attempts, and gives up after the third as before. On
/// the ChipWhisperer-Husky Plus about one placement in six could not be
/// routed in 100 passes, where the next seed's could. Would catch the
/// retry not made, made with the same seed, or made more often than asked;
/// would not catch a retry that routes worse than the first try, which
/// one pass cannot show.
///
/// **And a build that gives up fails.** This test asserted that the build
/// exited 0 after giving up, which is what it did: the "NOT FULLY ROUTED"
/// was a warning, and four builds of the language corpus that exited 0
/// that way were taken for built. It now pins an exit status of failure,
/// with the error saying so. It also pinned the bitstream still being
/// written, for `--decode` to read; 338f80c4 changed that on purpose,
/// after an unrouted `.bit` loaded on an XC7A100T configured, raised
/// DONE and did nothing, which read as a hardware fault. The flow now
/// writes no `.bit` or `.bin` unless every signal with a reader is
/// routed (the decode report reads the frames held in memory), and this
/// test pins that instead. Would catch a failure that exits 0 again, or
/// an unrouted build that leaves a bitstream on the user's path.
#[test]
fn a_route_that_does_not_converge_is_placed_again() {
    let Some(root) = chipdb() else { return };
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let dir = here.join("testdata/fpga/routed");
    if !dir.join("dut.v").is_file() {
        eprintln!("skipped: `testdata/` is not in the published crate");
        return;
    }
    let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join("route-attempts");
    let _ = std::fs::remove_dir_all(&out);
    std::fs::create_dir_all(&out).unwrap();
    let done = Command::new(env!("CARGO_BIN_EXE_reticle"))
        .args([
            "fpga",
            // Untimed, as written: docs/fpga.md, "Timing-driven by default".
            "--no-timing-driven",
            "--device",
            "xc7a35t-cpg236",
            "--chipdb",
            &root,
            "--top",
            "dut",
        ])
        .args([
            "--place-seed",
            "5",
            "--route-passes",
            "1",
            "--route-attempts",
            "3",
        ])
        .arg("--constraints")
        .arg(dir.join("dut.rcf"))
        .arg("--output-dir")
        .arg(&out)
        .arg("--bitstream")
        .arg(out.join("dut.bit"))
        .arg(dir.join("dut.v"))
        .output()
        .expect("the reticle binary runs");
    let stderr = String::from_utf8_lossy(&done.stderr);
    assert!(!done.status.success(), "{stderr}");
    assert!(
        stderr.contains("error: the design is NOT FULLY ROUTED"),
        "{stderr}"
    );
    assert!(!out.join("dut.bit").exists(), "{stderr}");
    assert!(!out.join("dut.bin").exists(), "{stderr}");
    let again: Vec<&str> = stderr
        .lines()
        .filter(|line| line.contains("placing again with seed"))
        .collect();
    assert_eq!(again.len(), 2, "{stderr}");
    assert!(
        again[0].contains("seed 6") && again[1].contains("seed 7"),
        "{stderr}"
    );
    assert!(stderr.contains("the router gave up"), "{stderr}");
}
