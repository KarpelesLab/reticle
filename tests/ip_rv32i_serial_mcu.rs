//! `ip/cpu/rv32i_serial_mcu`: the drop-in microcontroller, running C.
//!
//! The MCU is resolved the way a project resolves it — by name, from the
//! library under `ip/` — so these tests run on whichever core its
//! `reticle.ip` depends on and its RTL instantiates, and say which.
//!
//! | Test | What it shows |
//! |------|---------------|
//! | `the_selftest_runs_and_says_so_on_every_pin` | `selftest.c`, compiled, runs on the MCU in simulation: the exact lines come off the serial pin's waveform, GPIO_OUT carries GPIO_IN + 1 and then the end marker, and the payload bus carries exactly the transfers the program makes, byte enables included |
//! | `the_selftest_hex_is_its_source_built` | rebuilding `selftest.c` with `tools/rv32_firmware.sh` gives the committed image (same clang), or an image that runs to the same output (another clang); skips without clang, ld.lld, llvm-objcopy and python3 |
//! | `the_example_firmware_hex_is_its_source_built` | the same for `examples/rv32_mcu/fw` |
//! | `the_example_prints_its_banner_and_echoes_the_buttons` | `examples/rv32_mcu` as a project — library, MCU, payload — simulated with its timings shortened: the banner on the serial pin, the LED that echoes a button, and the T14 drive window opening and shutting |
//! | `the_example_maps_onto_the_cynthion_part` | the ECP5 flow maps the example for `ecp5-12f-CABGA256` with the RAM in block RAM holding the firmware, and prints the utilisation |
//!
//! What they would catch: a core, arbiter or peripheral that executes the
//! program wrongly enough to change any byte printed, any GPIO value or
//! any payload transfer; a RAM that `$readmemh` does not load (no
//! `.data`, no program); a timer whose interrupt never comes or will not
//! acknowledge; a payload handshake that completes without `pbus_ready`;
//! a firmware flow whose output no longer runs. What they would not
//! catch: anything on silicon — the block RAM contents' ordering on an
//! ECP5 is still a reading (`docs/fpga-trellis.md`), and nothing here
//! programs a board — and timing, since the simulation is zero-delay.

#![cfg(all(
    feature = "ip",
    feature = "verilog",
    feature = "sim",
    feature = "synth",
    feature = "fpga"
))]

use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;

use reticle::diag::{Diagnostics, Severity};
use reticle::fpga::{self, Constraints, FpgaOptions};
use reticle::ip::{self, PathProvider, Project, SourceEntry};
use reticle::ir::{AttrValue, Bit, CellKind, Delay, Design, TimeUnit};
use reticle::sim::{MemoryFiles, SimOptions, Simulator};
use reticle::source::SourceMap;

#[path = "library_walk/mod.rs"]
mod library_walk;

#[path = "serial/mod.rs"]
mod serial;

use serial::{Waveform, decode_uart};

/// What `selftest.c` prints, line by line.
const EXPECTED: &str = "rv32 mcu selftest\n\
                        id 5254434c\n\
                        bus ok\n\
                        gpio 5a\n\
                        mul 8369910\n\
                        div 8369 910 -3 -1\n\
                        data 3 5 8 13 0\n\
                        ticks 3\n\
                        ext 1\n\
                        done\n";

/// Every payload-bus transfer `selftest.c` makes, as `mcu_tb.v` prints
/// them: the ID read, the two word writes, the byte store (one lane), the
/// two reads back, raising the interrupt and the handler dropping it.
const TRANSFERS: [&str; 8] = [
    "pbus r 0 5254434c",
    "pbus w 1 1111 adabbcb3",
    "pbus w 2 1111 11223344",
    "pbus w 2 0001 000000ee",
    "pbus r 1 adabbcb3",
    "pbus r 2 112233ee",
    "pbus w 3 1111 00000001",
    "pbus w 4 1111 00000001",
];

/// The testbench's clock: 10 ns a period.
const PERIOD_NS: u64 = 10;

/// `mcu_tb.v`'s CLK_DIV.
const TB_CLK_DIV: u64 = 8;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn testdata() -> PathBuf {
    root().join("testdata/ip/rv32i_serial_mcu")
}

fn read(path: &Path) -> String {
    fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        .replace("\r\n", "\n")
}

/// Resolves a project manifest given as text, as if it sat in `dir`, and
/// elaborates it. The library its `library` line names is walked the way
/// `reticle build` walks it, so the MCU comes in by name with whatever
/// core its own manifest depends on.
///
/// `adjust` may change the project before it is resolved: the example's
/// tests add its testbench and make that the top.
fn elaborate_project(
    dir: &Path,
    manifest: &str,
    adjust: impl FnOnce(&mut Project),
) -> (Design, Vec<(String, String)>) {
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let mut project =
        ip::load_project(&mut map, "reticle.proj", manifest, &mut diags).expect("the manifest");
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    adjust(&mut project);
    let index = library_walk::index(dir, &project);
    let base = dir.to_path_buf();
    let mut provider = PathProvider::new(".", move |path: &str| {
        fs::read_to_string(base.join(path)).ok()
    })
    .with_library(index);
    let mut resolved = ip::resolve(map, &project, &mut provider, &mut diags);
    assert!(
        resolved.is_complete(),
        "the project does not resolve:\n{}",
        diags.render(resolved.source_map())
    );
    let elaboration = ip::elaborate(&project, &mut resolved, &mut diags);
    assert!(
        !diags.has_errors(),
        "the project does not build:\n{}",
        diags.render(resolved.source_map())
    );
    let sources = elaboration
        .sources
        .iter()
        .map(|(owner, path, _)| (owner.to_string(), path.to_string()))
        .collect();
    (elaboration.design.expect("a design"), sources)
}

/// The testbench and the MCU, from the library.
fn testbench() -> Design {
    let manifest = "name mcu_tb\n\
                    top mcu_tb\n\
                    source testdata/ip/rv32i_serial_mcu/mcu_tb.v\n\
                    library ip\n\
                    depends rv32i_serial_mcu ^1.0.0\n";
    let (design, sources) = elaborate_project(&root(), manifest, |_| {});
    let cores: Vec<&str> = sources
        .iter()
        .map(|(owner, _)| owner.as_str())
        .filter(|owner| owner.starts_with("rv32i") && *owner != "rv32i_serial_mcu")
        .collect();
    println!("the MCU runs on: {cores:?}");
    design
}

/// A net's changes as `(time, value)`, `None` for a value with an `x`
/// or `z` bit in it.
type Changes = Vec<(u64, Option<u64>)>;

/// What one run of a testbench left behind.
struct Run {
    /// Bytes decoded from the serial pin.
    serial: String,
    /// Every change of the GPIO (or LED) pins, with its time, `None`
    /// for a value with an `x` or `z` bit in it.
    gpio: Changes,
    /// The serial pin's changes, as recorded.
    wave: Waveform,
    /// What the testbench printed.
    output: String,
    /// Simulator ticks in a nanosecond, for reading the times above.
    ns: u64,
}

/// Simulates `design`, giving `$readmemh` the files in `files`, and
/// records `tx` and `gpio` (hierarchical net names).
fn simulate(design: &Design, files: MemoryFiles, tx: &str, gpio: &str, bit_ns: u64) -> Run {
    let options = SimOptions {
        files: Some(Box::new(files)),
        ..SimOptions::default()
    };
    let mut sim = Simulator::new(design, options).expect("the testbench simulates");
    let tx = sim.net(tx).unwrap_or_else(|| panic!("no net {tx}"));
    let gpio = sim.net(gpio).unwrap_or_else(|| panic!("no net {gpio}"));
    let wave: Rc<RefCell<Waveform>> = Rc::default();
    let sink = Rc::clone(&wave);
    sim.on_change(tx, move |time, value| {
        let level = value.to_u64().map(|v| v == 1);
        sink.borrow_mut().push((time, level));
    });
    let values: Rc<RefCell<Changes>> = Rc::default();
    let sink = Rc::clone(&values);
    sim.on_change(gpio, move |time, value| {
        sink.borrow_mut().push((time, value.to_u64()));
    });
    sim.run();
    assert!(sim.finished(), "the testbench did not reach $finish");
    let messages: Vec<String> = sim.messages().iter().map(|d| d.message.clone()).collect();
    assert!(messages.is_empty(), "simulator messages: {messages:?}");
    let bit = sim.ticks(Delay::new(bit_ns, TimeUnit::Ns));
    let bytes = decode_uart(&wave.borrow(), bit).unwrap_or_else(|e| panic!("{e}"));
    let gpio = values.borrow().clone();
    let wave = wave.borrow().clone();
    Run {
        serial: String::from_utf8_lossy(&bytes).into_owned(),
        gpio,
        wave,
        output: sim.output().to_owned(),
        ns: sim.ticks(Delay::new(1, TimeUnit::Ns)),
    }
}

/// Runs `mcu_tb.v` on a firmware image and checks everything the
/// selftest says, on every pin.
fn check_selftest(hex: &str) {
    let design = testbench();
    let mut files = MemoryFiles::new();
    files.insert("selftest.hex", hex);
    let run = simulate(
        &design,
        files,
        "mcu_tb.uart_tx",
        "mcu_tb.gpio_out",
        PERIOD_NS * TB_CLK_DIV,
    );
    println!("{}", run.output);
    assert!(
        !run.output.contains("timed out"),
        "the testbench timed out; the serial line said {:?}",
        run.serial
    );
    assert_eq!(run.serial, EXPECTED, "the serial line");

    // GPIO_IN + 1, then the end marker, and nothing else.
    let changes: Vec<u64> = run
        .gpio
        .iter()
        .filter_map(|&(_, v)| v)
        .filter(|&v| v != 0)
        .collect();
    assert_eq!(changes, [0x5b, 0xa5], "the GPIO pins took {:x?}", run.gpio);

    let transfers: Vec<&str> = run
        .output
        .lines()
        .filter(|line| line.starts_with("pbus "))
        .collect();
    assert_eq!(transfers, TRANSFERS, "the payload bus");
}

#[test]
fn the_selftest_runs_and_says_so_on_every_pin() {
    check_selftest(&read(&testdata().join("selftest.hex")));
}

// ---------------------------------------------------------------------------
// The firmware flow
// ---------------------------------------------------------------------------

/// The first line of `--version` from a tool, or `None` if it does not
/// run.
fn version(tool: &str) -> Option<String> {
    let out = Command::new(tool).arg("--version").output().ok()?;
    out.status.success().then(|| {
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .next()
            .unwrap_or("")
            .to_owned()
    })
}

/// Whether `tools/rv32_firmware.sh` can run here: bash, python3 and an
/// LLVM it can find. It looks in the same places the script does, so a
/// skip here is a script that would have failed.
fn firmware_tools() -> bool {
    if cfg!(windows) {
        println!("skipping: tools/rv32_firmware.sh is a bash script");
        return false;
    }
    let python = std::env::var("PYTHON").unwrap_or_else(|_| "python3".into());
    if version("bash").is_none() || version(&python).is_none() {
        println!("skipping: no bash or {python} to run tools/rv32_firmware.sh");
        return false;
    }
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(bin) = std::env::var_os("RETICLE_LLVM_BIN") {
        dirs.push(bin.into());
    }
    if let Some(path) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path));
    }
    if let Ok(entries) = fs::read_dir("/usr/lib/llvm") {
        dirs.extend(entries.flatten().map(|e| e.path().join("bin")));
    }
    for (var, tool) in [
        ("CLANG", "clang"),
        ("LD_LLD", "ld.lld"),
        ("LLVM_OBJCOPY", "llvm-objcopy"),
    ] {
        let found = std::env::var_os(var).is_some() || dirs.iter().any(|d| d.join(tool).is_file());
        if !found {
            println!(
                "skipping: no {tool} for tools/rv32_firmware.sh (set {var} or RETICLE_LLVM_BIN)"
            );
            return false;
        }
    }
    true
}

/// Builds `sources` with `tools/rv32_firmware.sh` for a RAM of `words`,
/// returning the hex, or `None` (with the reason printed) when clang
/// here cannot target RV32.
fn build_firmware(name: &str, words: u32, sources: &[PathBuf]) -> Option<String> {
    let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("rv32_mcu_{name}.hex"));
    let _ = fs::remove_file(&out);
    let mut command = Command::new("bash");
    command
        .arg(root().join("tools/rv32_firmware.sh"))
        .args(["-w", &words.to_string(), "-o"])
        .arg(&out)
        .args(sources);
    let result = command.output().expect("bash runs");
    if !result.status.success() {
        let err = String::from_utf8_lossy(&result.stderr);
        if err.contains("No available targets are compatible")
            || err.contains("unknown target")
            || err.contains("no clang")
        {
            println!("skipping: clang here cannot build RV32:\n{err}");
            return None;
        }
        panic!("tools/rv32_firmware.sh failed:\n{err}");
    }
    Some(read(&out))
}

/// The `// built by ...` line of an image.
fn built_by(hex: &str) -> Option<&str> {
    hex.lines().find_map(|l| l.strip_prefix("// built by "))
}

/// The words of an image, comments dropped.
fn words(hex: &str) -> Vec<&str> {
    hex.lines()
        .map(|l| l.split("//").next().unwrap_or("").trim())
        .filter(|l| !l.is_empty())
        .collect()
}

/// Rebuilds a committed image. With the clang that built it, the words
/// must be identical; with another, `run` is handed the rebuilt image and
/// must pass on it, because two compilers may differ in code and agree
/// in behaviour.
fn check_rebuild(name: &str, committed: &Path, words_n: u32, sources: &[PathBuf], run: fn(&str)) {
    if !firmware_tools() {
        return;
    }
    let Some(rebuilt) = build_firmware(name, words_n, sources) else {
        return;
    };
    let committed_hex = read(committed);
    let same_compiler =
        built_by(&rebuilt).is_some() && built_by(&rebuilt) == built_by(&committed_hex);
    if words(&rebuilt) == words(&committed_hex) {
        println!("{name}: the rebuilt image is identical");
        return;
    }
    assert!(
        !same_compiler,
        "{} is not its source built by {}; rebuild it with tools/rv32_firmware.sh",
        committed.display(),
        built_by(&rebuilt).unwrap_or("?")
    );
    println!(
        "{name}: rebuilt by {:?}, committed by {:?}: the words differ, so the rebuilt image is run",
        built_by(&rebuilt),
        built_by(&committed_hex)
    );
    run(&rebuilt);
}

#[test]
fn the_selftest_hex_is_its_source_built() {
    check_rebuild(
        "selftest",
        &testdata().join("selftest.hex"),
        1024,
        &[testdata().join("selftest.c")],
        check_selftest,
    );
}

#[test]
fn the_example_firmware_hex_is_its_source_built() {
    let Some(dir) = example() else { return };
    check_rebuild(
        "example",
        &dir.join("fw/firmware.hex"),
        1024,
        &[dir.join("fw/main.c")],
        check_example,
    );
}

// ---------------------------------------------------------------------------
// The example
// ---------------------------------------------------------------------------

/// `examples/rv32_mcu`, when this copy of the crate has it.
fn example() -> Option<PathBuf> {
    let dir = root().join("examples/rv32_mcu");
    if dir.join("reticle.proj").is_file() {
        Some(dir)
    } else {
        println!("skipping: examples/rv32_mcu is not in this copy of the crate");
        None
    }
}

/// The example project, elaborated as `reticle build` would, with its
/// testbench added as the top when `bench` is set.
fn example_design(dir: &Path, bench: bool) -> Design {
    let manifest = read(&dir.join("reticle.proj"));
    let (design, _) = elaborate_project(dir, &manifest, |project| {
        if bench {
            let tb = project
                .testbenches
                .first()
                .expect("a testbench line")
                .clone();
            project.sources.push(SourceEntry {
                path: tb,
                language: None,
                encrypted: false,
                span: project.span,
            });
            project.top = Some("rv32_mcu_tb".to_owned());
        }
    });
    design
}

/// The example bench's SYS_DIV: board clocks to an MCU clock.
const EXAMPLE_DIV: u64 = 4;

/// The banner and the button line the example's firmware prints.
const EXAMPLE_LINES: &str =
    "\r\nrv32i_serial_mcu: hello from the payload's CPU, id 5254434c\r\nbutton 01\r\n";

/// The value a recorded net had at `time`.
fn value_at(changes: &[(u64, Option<u64>)], time: u64) -> Option<u64> {
    changes
        .iter()
        .take_while(|(when, _)| *when <= time)
        .last()
        .and_then(|(_, v)| *v)
}

/// Runs the example's testbench on a firmware image and checks it.
fn check_example(hex: &str) {
    let Some(dir) = example() else { return };
    let design = example_design(&dir, true);
    let mut files = MemoryFiles::new();
    files.insert("fw/firmware.hex", hex);
    let bench = read(&dir.join("tb/rv32_mcu_tb.v"));
    assert!(bench.contains(&format!("localparam DIV = {EXAMPLE_DIV};")));
    // The bench builds the top with CLK_DIV = 8: MCU clocks a bit.
    let run = simulate(
        &design,
        files,
        "rv32_mcu_tb.uart_tx",
        "rv32_mcu_tb.led",
        PERIOD_NS * EXAMPLE_DIV * 8,
    );
    assert_eq!(run.serial, EXAMPLE_LINES, "the serial line");

    // Times in board clocks, and in MCU clocks.
    let clock = |n: u64| n * PERIOD_NS * run.ns;
    let sys = |n: u64| clock(n * EXAMPLE_DIV);
    // The pad is released (z, which reads as neither level) until the
    // window opens at board clock 2^10 and after it shuts at 2^19, and
    // drives only in between.
    let first = run.wave.first().expect("uart_tx was recorded");
    assert_eq!(first.1, None, "uart_tx drove before its window opened");
    let opened = run
        .wave
        .iter()
        .find(|(_, level)| level.is_some())
        .expect("the window opened")
        .0;
    assert!(
        opened >= clock(1024) && opened <= clock(1030),
        "the window opened at {opened}"
    );
    let last = run.wave.last().expect("a change");
    assert_eq!(last.1, None, "uart_tx still drives after its window");
    assert!(
        last.0 >= clock(524_288) && last.0 <= clock(524_296),
        "the window shut at {}",
        last.0
    );

    // The LEDs are active low. LED 1 echoes the button, held from MCU
    // clock 30000 to 40000; LED 3 is lit by the main loop; LED 0 and the
    // payload's LED 4 step with the timer.
    let lit = |time: u64, led: u32| value_at(&run.gpio, time).map(|v| v >> led & 1 == 0);
    assert_eq!(lit(sys(29_000), 1), Some(false), "LED 1 before the press");
    assert_eq!(lit(sys(35_000), 1), Some(true), "LED 1 while held");
    assert_eq!(lit(sys(45_000), 1), Some(false), "LED 1 after the release");
    assert_eq!(lit(sys(100_000), 3), Some(true), "LED 3, the main loop");
    let toggles = |led: u32| {
        run.gpio
            .windows(2)
            .filter(|w| match (w[0].1, w[1].1) {
                (Some(a), Some(b)) => (a ^ b) >> led & 1 == 1,
                _ => false,
            })
            .count()
    };
    // A step every 2000 clocks for most of 140000: about 65.
    for led in [0, 4] {
        assert!(
            (50..=80).contains(&toggles(led)),
            "LED {led} changed {} times",
            toggles(led)
        );
    }
}

#[test]
fn the_example_prints_its_banner_and_echoes_the_buttons() {
    let Some(dir) = example() else { return };
    check_example(&read(&dir.join("fw/firmware.hex")));
}

/// The ECP5 flow, short of placement: the netlist `reticle fpga` places
/// and routes. Placement and the bitstream need the Trellis database and
/// run in the binary (README.md); this is the part every machine can
/// check.
#[test]
fn the_example_maps_onto_the_cynthion_part() {
    let Some(dir) = example() else { return };
    let mut design = example_design(&dir, false);
    let top = design.top.expect("a top");
    let device = fpga::target("ecp5-12f-CABGA256").expect("a built-in device");

    let rcf = read(&dir.join("board/cynthion.rcf"));
    let mut map = SourceMap::new();
    let file = map.add("board/cynthion.rcf", rcf.clone()).expect("fits");
    let mut diags = Diagnostics::new();
    let mut constraints = Constraints::parse(&rcf, file, &mut diags);
    constraints.merge_attrs(&design, top, &mut diags);
    constraints.check(&design, device, &mut diags);
    assert!(!diags.has_errors(), "{}", diags.render(&map));

    let mut files = MemoryFiles::new();
    files.insert("fw/firmware.hex", read(&dir.join("fw/firmware.hex")));
    let options = FpgaOptions {
        synth: reticle::synth::SynthOptions {
            files: Some(Rc::new(files)),
            ..reticle::synth::SynthOptions::default()
        },
        ..FpgaOptions::default()
    };
    let mut diags = Diagnostics::new();
    let flow = fpga::synthesize_for(&mut design, top, device, &constraints, &options, &mut diags)
        .unwrap_or_else(|e| panic!("the ECP5 flow failed: {e:?}"));
    let complaints: Vec<String> = diags
        .iter()
        .filter(|d| d.severity >= Severity::Warning)
        .map(|d| format!("{}: {}", d.code.unwrap_or("-"), d.message))
        .collect();
    println!("ecp5-12f-CABGA256:");
    for (cell, count) in &flow.netlist {
        println!("  {count:>5} x {cell}");
    }
    println!("  {} LUTs, depth {}", flow.luts, flow.lut_depth);
    assert!(
        complaints.is_empty(),
        "the flow said:\n  {}",
        complaints.join("\n  ")
    );
    assert!(
        flow.netlist.iter().all(|(cell, _)| !cell.starts_with('$')),
        "a generic cell survived: {:?}",
        flow.netlist
    );
    assert!(flow.count("DP16KD") >= 1, "nothing went into block RAM");

    // The firmware is in the RAM's blocks: one block per byte lane, in
    // the 9-bit mode, and byte `w` of lane `l` is byte `l` of firmware
    // word `w`. Read back in the layout `src/fpga/devices/ecp5.dev`
    // states — rows of two 9-bit words in 20-bit slots, sixteen rows to an
    // `INITVAL_nn` — which is the layout the backend writes, so this
    // catches a lost or misplaced image in the netlist and not a layout
    // that is wrong on silicon (`docs/fpga-trellis.md`: still a reading).
    let image: Vec<u32> = words(&read(&dir.join("fw/firmware.hex")))
        .iter()
        .map(|w| u32::from_str_radix(w, 16).expect("a hex word"))
        .collect();
    for lane in 0..4u32 {
        let name = format!("u_mcu.mem$lane{lane}");
        let blocks: Vec<&reticle::ir::Cell> = design.modules[top]
            .cells
            .iter()
            .map(|(_, c)| c)
            .filter(|c| matches!(&c.kind, CellKind::Blackbox(p) if p.as_str() == "DP16KD"))
            .filter(|c| c.attrs.get("memory").and_then(|v| v.as_str()) == Some(name.as_str()))
            .collect();
        assert_eq!(blocks.len(), 1, "lane {lane} is one block");
        for (w, word) in image.iter().enumerate() {
            let w = u32::try_from(w).expect("a small image");
            let row = w / 2;
            let param = format!("INITVAL_{:02X}", row / 16);
            let init = match blocks[0].params.get(&param) {
                Some(AttrValue::Const(value)) => value.clone(),
                other => panic!("lane {lane} has no constant {param}: {other:?}"),
            };
            let base = 20 * (row % 16) + 9 * (w % 2);
            let byte: u32 = (0..8)
                .filter(|bit| init.bit(base + bit) == Bit::One)
                .map(|bit| 1 << bit)
                .sum();
            assert_eq!(byte, word >> (8 * lane) & 0xff, "lane {lane}, word {w}");
        }
    }
}
