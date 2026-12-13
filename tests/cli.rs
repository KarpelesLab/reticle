//! End-to-end tests of the `reticle` binary.
//!
//! These run the real executable over the checked-in corpus, so they cover
//! the argument parsing, the file I/O and the exit codes that the library
//! tests cannot reach. Everything is driven through a temporary directory
//! under the target directory, so the tests leave no trace elsewhere.

#![cfg(feature = "cli")]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// Runs the binary with the given arguments.
fn reticle(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_reticle"))
        .args(args)
        .output()
        .expect("failed to run the reticle binary")
}

/// The exit code, stdout and stderr of a run.
fn run(args: &[&str]) -> (i32, String, String) {
    let out = reticle(args);
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// A scratch directory unique to one test.
fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("cannot create the scratch directory");
    dir
}

#[test]
fn version_and_help() {
    let (code, stdout, _) = run(&["version"]);
    assert_eq!(code, 0);
    assert!(stdout.starts_with("reticle "), "{stdout}");

    let (code, stdout, _) = run(&["help"]);
    assert_eq!(code, 0);
    for command in ["check", "synth", "emit", "sim", "verify"] {
        assert!(stdout.contains(command), "`{command}` missing from help");
    }

    // Per-command help is reachable and specific.
    let (code, stdout, _) = run(&["help", "verify"]);
    assert_eq!(code, 0);
    assert!(stdout.contains("--depth"), "{stdout}");
}

#[test]
fn usage_errors_exit_two() {
    assert_eq!(run(&[]).0, 2);
    assert_eq!(run(&["frobnicate"]).0, 2);
    assert_eq!(run(&["check"]).0, 2);

    let (code, _, stderr) = run(&["synth", "--dpeth", "3", "x.rtl"]);
    assert_eq!(code, 2);
    assert!(stderr.contains("unknown option `--dpeth`"), "{stderr}");

    let (code, _, stderr) = run(&["emit", "--format", "nope", "x.rtl"]);
    assert_eq!(code, 2);
    assert!(stderr.contains("is not one of verilog"), "{stderr}");
}

#[test]
fn missing_file_is_an_error() {
    let (code, _, stderr) = run(&["check", "no/such/file.rtl"]);
    assert_eq!(code, 1);
    assert!(stderr.contains("cannot read"), "{stderr}");
}

/// `reticle build` resolves a project's dependencies and elaborates the
/// whole graph. The corpus projects use relative `path` dependencies, so
/// the test copies one into a scratch directory and builds it there.
#[test]
fn build_resolves_and_elaborates_a_project() {
    let dir = scratch("build_project");
    copy_dir(Path::new("testdata/ip"), &dir);
    let project = dir.join("projects/two_deps");

    let out = project.join("design.rtl");
    let (code, _, stderr) = run(&[
        "build",
        "--report",
        "--output",
        out.to_str().unwrap(),
        project.join("reticle.proj").to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "{stderr}");
    // The diamond resolved: the top plus all three dependencies.
    assert!(stderr.contains("4 module(s)"), "{stderr}");

    let rtl = std::fs::read_to_string(&out).unwrap();
    for module in ["top", "uart_lite", "fifo_sync", "cdc_sync"] {
        assert!(
            rtl.contains(&format!("module {module}")),
            "{module} missing"
        );
    }
    // A lock file is written next to the manifest by default.
    assert!(project.join("reticle.lock").exists(), "no lock file");
}

/// `reticle build` places a dependency that names no `path` by walking
/// the project's `library` roots, and records where it found each.
///
/// What this would catch: a walk that did not recurse into category
/// folders, a walk whose paths were not relative to the manifest, an
/// index that never reached the provider, and a lock file that did not
/// say the library answered. What it would not catch: anything about the
/// order two roots are searched in, which only an ambiguous name could
/// show, and that is an error rather than an order.
#[test]
fn build_places_dependencies_from_the_library() {
    let dir = scratch("build_library");
    copy_dir(Path::new("testdata/ip"), &dir);
    let project = dir.join("projects/library");

    let out = project.join("design.rtl");
    let (code, _, stderr) = run(&[
        "build",
        "--report",
        "--output",
        out.to_str().unwrap(),
        project.join("reticle.proj").to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stderr.contains("3 module(s)"), "{stderr}");
    assert!(
        stderr.contains("the IP library holds 2 package(s) under `../../library`"),
        "{stderr}"
    );

    let rtl = std::fs::read_to_string(&out).unwrap();
    for module in ["top", "clock_div", "pulse_edge"] {
        assert!(
            rtl.contains(&format!("module {module}")),
            "{module} missing"
        );
    }

    let lock = std::fs::read_to_string(project.join("reticle.lock")).expect("no lock file");
    assert!(
        lock.contains("package clock_div 1.0.0 library ../../library/timing/divider"),
        "{lock}"
    );
    assert!(
        lock.contains("package pulse_edge 1.0.0 library ../../library/glue/edge"),
        "{lock}"
    );

    // --locked against the lock file that was just written is silence.
    let (code, _, stderr) = run(&[
        "build",
        "--locked",
        "--quiet",
        project.join("reticle.proj").to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "{stderr}");
}

/// A lock file that no longer describes the resolution is an error under
/// `--locked`, naming what moved, and the file is not rewritten.
///
/// This is the answer to "what makes a stale lock file an error rather
/// than a wrong build": nothing resolves *from* the lock file, so the
/// only way it can be wrong is to disagree, and `--locked` is the build
/// that refuses to disagree quietly.
#[test]
fn build_refuses_a_stale_lock_file() {
    let dir = scratch("build_locked");
    copy_dir(Path::new("testdata/ip"), &dir);
    let project = dir.join("projects/library");
    let manifest = project.join("reticle.proj");
    let lock_path = project.join("reticle.lock");

    let (code, _, stderr) = run(&["build", "--quiet", manifest.to_str().unwrap()]);
    assert_eq!(code, 0, "{stderr}");

    // The library moved under the lock file's feet.
    let lock = std::fs::read_to_string(&lock_path).unwrap();
    let stale = lock.replace(
        "library ../../library/timing/divider",
        "library ../../library/divider",
    );
    assert_ne!(stale, lock, "the lock file did not record a directory");
    std::fs::write(&lock_path, &stale).unwrap();

    let (code, _, stderr) = run(&["build", "--locked", manifest.to_str().unwrap()]);
    assert_eq!(code, 1, "{stderr}");
    assert!(stderr.contains("error[P0302]"), "{stderr}");
    assert!(
        stderr.contains("the lock file does not describe this resolution"),
        "{stderr}"
    );
    assert!(stderr.contains("`clock_div` moves from"), "{stderr}");
    // And it was left as it was, rather than quietly corrected.
    assert_eq!(std::fs::read_to_string(&lock_path).unwrap(), stale);
}

/// A `library` root that is not a directory is reported, rather than
/// becoming an empty index and a pile of missing packages.
#[test]
fn build_reports_a_library_root_that_is_not_there() {
    let dir = scratch("build_bad_library");
    copy_dir(Path::new("testdata/ip"), &dir);
    let manifest = dir.join("projects/two_deps/reticle.proj");
    let (code, _, stderr) = run(&[
        "build",
        "--library",
        "../../nowhere",
        manifest.to_str().unwrap(),
    ]);
    assert_eq!(code, 1, "{stderr}");
    assert!(
        stderr.contains("the IP library root `../../nowhere` is not a directory"),
        "{stderr}"
    );
}

#[test]
fn build_reports_a_version_conflict() {
    let dir = scratch("build_conflict");
    copy_dir(Path::new("testdata/ip"), &dir);
    let manifest = dir.join("projects/conflict/reticle.proj");
    let (code, _, stderr) = run(&["build", manifest.to_str().unwrap()]);
    assert_eq!(code, 1, "{stderr}");
    assert!(stderr.contains("satisfies every requirement"), "{stderr}");
}

/// Copies a directory tree, which the build tests need because a project
/// writes its lock file next to its manifest.
fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).unwrap();
        }
    }
}

#[test]
fn search_finds_packages_in_an_index() {
    let (code, stdout, stderr) = run(&["search", "--index", "testdata/ip/registry/index", "fifo"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("fifo_sync"), "{stdout}");
}

#[test]
fn add_writes_a_dependency_into_the_manifest() {
    let dir = scratch("add_dep");
    copy_dir(Path::new("testdata/ip"), &dir);
    let manifest = dir.join("projects/mixed/reticle.proj");
    let index = dir.join("registry/index");

    // --dry-run prints the result and leaves the file alone.
    let before = std::fs::read_to_string(&manifest).unwrap();
    let (code, stdout, stderr) = run(&[
        "add",
        "--dry-run",
        "--index",
        index.to_str().unwrap(),
        "--project",
        manifest.to_str().unwrap(),
        "uart_lite",
        "^1.2.0",
    ]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("depends uart_lite ^1.2.0"), "{stdout}");
    assert_eq!(std::fs::read_to_string(&manifest).unwrap(), before);

    // Without it the manifest is rewritten, keeping its comments.
    let (code, _, stderr) = run(&[
        "add",
        "--index",
        index.to_str().unwrap(),
        "--project",
        manifest.to_str().unwrap(),
        "uart_lite",
    ]);
    assert_eq!(code, 0, "{stderr}");
    let after = std::fs::read_to_string(&manifest).unwrap();
    assert!(after.contains("depends uart_lite"), "{after}");
    assert!(
        after.contains("# A project whose top is Verilog"),
        "comments lost"
    );
}

#[test]
fn asic_maps_onto_a_liberty_library() {
    let (code, stdout, stderr) = run(&[
        "asic",
        "--liberty",
        "testdata/asic/reticle_sc.lib",
        "testdata/verilog/parse/counter.v",
    ]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("mapped onto"), "{stdout}");
    assert!(stdout.contains("DFF"), "{stdout}");
}

/// A library of only an inverter and a two-input NAND is functionally
/// complete. It used to panic the mapper, which had no way to invert a
/// gate's output and so could not build a plain AND.
#[test]
fn asic_maps_onto_a_minimal_library_without_panicking() {
    let (code, stdout, stderr) = run(&[
        "asic",
        "--liberty",
        "testdata/asic/cells.lib",
        "testdata/verilog/parse/counter.v",
    ]);
    assert_eq!(code, 0, "{stderr}");
    assert!(!stderr.contains("panicked"), "{stderr}");
    assert!(stdout.contains("nand2"), "{stdout}");
}

#[test]
fn sim_runs_an_interactive_script() {
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_reticle"))
        .args(["sim", "--interactive", "testdata/sim/counter.rtl"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn reticle");
    {
        use std::io::Write;
        let stdin = child.stdin.as_mut().unwrap();
        stdin.write_all(b"run 20000\nprint q\nquit\n").unwrap();
    }
    let out = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{stdout}");
    assert!(stdout.contains("ran to time 20000"), "{stdout}");
    assert!(stdout.contains("counter_tb.q"), "{stdout}");
    // No prompt is printed when standard input is not a terminal, so a
    // scripted transcript stays clean.
    assert!(!stdout.contains("reticle>"), "{stdout}");
}

#[test]
fn lsp_answers_the_initialize_handshake() {
    let body = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{}}}"#;
    let message = format!("Content-Length: {}\r\n\r\n{body}", body.len());
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_reticle"))
        .arg("lsp")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("spawn reticle");
    {
        use std::io::Write;
        child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(message.as_bytes())
            .unwrap();
    }
    // Closing standard input ends the session, so the server exits.
    drop(child.stdin.take());
    let out = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.starts_with("Content-Length:"), "{stdout}");
    assert!(stdout.contains("\"capabilities\""), "{stdout}");
}

#[test]
fn check_accepts_every_frontend() {
    let (code, _, stderr) = run(&[
        "check",
        "testdata/ir/counter.rtl",
        "testdata/verilog/parse/counter.v",
        "testdata/vhdl/parse/counter.vhd",
    ]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stderr.contains("checked 3 file(s)"), "{stderr}");
}

#[test]
fn check_reports_a_broken_design() {
    let dir = scratch("check_broken");
    let path = dir.join("broken.rtl");
    std::fs::write(
        &path,
        "module m\n  net %a u8 wire\n  assign %a = frob(%a)\nend\n",
    )
    .unwrap();
    let (code, _, stderr) = run(&["check", path.to_str().unwrap()]);
    assert_eq!(code, 1);
    assert!(stderr.contains("frob"), "{stderr}");
}

#[test]
fn synth_lowers_a_process_to_a_flip_flop() {
    let dir = scratch("synth_counter");
    let out = dir.join("counter.synth.rtl");
    let (code, _, stderr) = run(&[
        "synth",
        "--report",
        "--output",
        out.to_str().unwrap(),
        "testdata/ir/counter.rtl",
    ]);
    assert_eq!(code, 0, "{stderr}");

    let netlist = std::fs::read_to_string(&out).unwrap();
    assert!(netlist.contains("dff"), "{netlist}");
    // The process form is gone: everything is cells now.
    assert!(!netlist.contains("process"), "{netlist}");
    // The report names the inferred storage.
    assert!(stderr.contains("flip-flop"), "{stderr}");
}

#[test]
fn synth_reads_verilog_directly() {
    let (code, stdout, stderr) = run(&["synth", "--quiet", "testdata/verilog/parse/counter.v"]);
    assert_eq!(code, 0, "{stderr}");
    // The always block became a flip-flop, so the process form is gone.
    assert!(stdout.contains("dff"), "{stdout}");
    assert!(!stdout.contains("process"), "{stdout}");
}

#[test]
fn sim_elaborates_several_verilog_files_together() {
    let (code, stdout, stderr) = run(&[
        "sim",
        "testdata/verilog/elab/testbench.v",
        "testdata/verilog/elab/counter.v",
    ]);
    assert_eq!(code, 0, "{stderr}");
    // $monitor output from the testbench, with the DUT actually counting.
    assert!(stdout.contains("t=0 q=0"), "{stdout}");
    assert!(stdout.contains("q=4"), "{stdout}");
}

#[test]
fn design_inputs_must_be_one_kind() {
    let (code, _, stderr) = run(&[
        "synth",
        "testdata/ir/counter.rtl",
        "testdata/verilog/parse/counter.v",
    ]);
    assert_eq!(code, 2);
    assert!(stderr.contains("same kind"), "{stderr}");

    let (code, _, stderr) = run(&[
        "synth",
        "testdata/ir/counter.rtl",
        "testdata/vhdl/elab/counter_sync.vhd",
    ]);
    assert_eq!(code, 2);
    assert!(stderr.contains("same kind"), "{stderr}");
}

#[test]
fn synth_reads_vhdl_directly() {
    let (code, stdout, stderr) = run(&["synth", "--quiet", "testdata/vhdl/elab/counter_sync.vhd"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("dff"), "{stdout}");

    // An `if rst = '1' ... elsif rising_edge(clk)` process is an
    // asynchronous reset, and must not be demoted to a synchronous one.
    let (code, stdout, stderr) = run(&["synth", "--quiet", "testdata/vhdl/elab/counter_async.vhd"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(
        stdout.contains("arst"),
        "expected an async reset:\n{stdout}"
    );
    assert!(
        !stderr.contains("no asynchronous reset inferred"),
        "{stderr}"
    );
}

#[test]
fn fmt_formats_checks_and_writes() {
    let source = "testdata/verilog/parse/counter.v";

    // Default: formatted text on stdout, file untouched.
    let before = std::fs::read_to_string(source).unwrap();
    let (code, stdout, stderr) = run(&["fmt", source]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("module counter"), "{stdout}");
    assert_eq!(std::fs::read_to_string(source).unwrap(), before);

    // A deliberately misformatted copy: --check reports it and fails.
    let dir = scratch("fmt_write");
    let ugly = dir.join("ugly.v");
    std::fs::write(
        &ugly,
        "module m(input a,output y);assign y=a;endmodule
",
    )
    .unwrap();
    let (code, _, stderr) = run(&["fmt", "--check", ugly.to_str().unwrap()]);
    assert_eq!(code, 1, "{stderr}");
    assert!(stderr.contains("would reformat"), "{stderr}");

    // --write fixes it, and a second --check then passes.
    let (code, _, stderr) = run(&["fmt", "--write", ugly.to_str().unwrap()]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stderr.contains("reformatted 1 file"), "{stderr}");
    let (code, _, _) = run(&["fmt", "--check", ugly.to_str().unwrap()]);
    assert_eq!(code, 0);

    // --write and --check contradict each other.
    let (code, _, stderr) = run(&["fmt", "--write", "--check", source]);
    assert_eq!(code, 2);
    assert!(stderr.contains("pick one"), "{stderr}");
}

#[test]
fn fmt_refuses_an_unparseable_file() {
    let dir = scratch("fmt_broken");
    let broken = dir.join("broken.v");
    std::fs::write(
        &broken,
        "module m(;;; endmodule
",
    )
    .unwrap();
    let (code, stdout, _) = run(&["fmt", broken.to_str().unwrap()]);
    assert_eq!(code, 1);
    // Nothing was emitted, so a bad file can never be truncated by a
    // careless shell redirect.
    assert!(stdout.is_empty(), "{stdout}");
    assert_eq!(
        std::fs::read_to_string(&broken).unwrap(),
        "module m(;;; endmodule\n"
    );
}

#[test]
fn synth_maps_to_luts_and_gates() {
    let (code, stdout, stderr) = run(&[
        "synth",
        "--lut",
        "4",
        "--quiet",
        "testdata/verilog/parse/counter.v",
    ]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("lut 4"), "{stdout}");

    let (code, stdout, stderr) = run(&[
        "synth",
        "--gates",
        "--quiet",
        "testdata/verilog/parse/counter.v",
    ]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("blackbox"), "{stdout}");

    // Option validation happens before any file is opened, so a bad flag is
    // a usage error even when the design does not exist.
    let (code, _, stderr) = run(&["synth", "--lut", "9", "nowhere.rtl"]);
    assert_eq!(code, 2);
    assert!(stderr.contains("out of range"), "{stderr}");

    let (code, _, stderr) = run(&["synth", "--lut", "4", "--gates", "nowhere.rtl"]);
    assert_eq!(code, 2);
    assert!(stderr.contains("pick one"), "{stderr}");
}

#[test]
fn synth_output_defaults_to_stdout() {
    let (code, stdout, stderr) = run(&["synth", "--quiet", "testdata/ir/counter.rtl"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("dff"), "{stdout}");
}

#[test]
fn emit_writes_verilog_and_vhdl() {
    let dir = scratch("emit_formats");
    let netlist = dir.join("counter.synth.rtl");
    let (code, _, stderr) = run(&[
        "synth",
        "--quiet",
        "--output",
        netlist.to_str().unwrap(),
        "testdata/ir/counter.rtl",
    ]);
    assert_eq!(code, 0, "{stderr}");

    let (code, stdout, stderr) = run(&["emit", "--format", "verilog", netlist.to_str().unwrap()]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("module counter"), "{stdout}");
    assert!(stdout.contains("always @(posedge clk)"), "{stdout}");

    let (code, stdout, stderr) = run(&["emit", "--format", "vhdl", netlist.to_str().unwrap()]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("entity counter is"), "{stdout}");

    // `--output` puts it in a file instead.
    let v = dir.join("counter.v");
    let (code, stdout, stderr) = run(&[
        "emit",
        "--output",
        v.to_str().unwrap(),
        netlist.to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.is_empty());
    assert!(std::fs::read_to_string(&v).unwrap().contains("endmodule"));
}

#[test]
fn sim_runs_a_testbench_and_dumps_a_waveform() {
    let dir = scratch("sim_counter");
    let vcd = dir.join("counter.vcd");
    let (code, stdout, stderr) = run(&[
        "sim",
        "--vcd",
        vcd.to_str().unwrap(),
        "testdata/sim/counter.rtl",
    ]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("q=10"), "{stdout}");
    assert!(stderr.contains("finished at time"), "{stderr}");

    let waves = std::fs::read_to_string(&vcd).unwrap();
    assert!(waves.starts_with("$timescale"), "{waves}");
    assert!(waves.contains("$scope module counter_tb $end"), "{waves}");
}

#[test]
fn fpga_lists_devices() {
    let (code, stdout, stderr) = run(&["fpga", "--list-devices"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("ice40-hx1k-tq144"), "{stdout}");
    assert!(stdout.contains("ecp5-45f-CABGA381"), "{stdout}");
}

#[test]
fn fpga_runs_the_whole_flow() {
    let dir = scratch("fpga_flow");
    let (code, _, stderr) = run(&[
        "fpga",
        "--device",
        "ice40-hx1k-tq144",
        "--constraints",
        "testdata/fpga/blinky_ice40.rcf",
        "--output-dir",
        dir.to_str().unwrap(),
        "--report",
        "testdata/fpga/blinky_ice40.rtl",
    ]);
    assert_eq!(code, 0, "{stderr}");
    // The report names the device primitives the design mapped onto.
    assert!(stderr.contains("SB_LUT4"), "{stderr}");
    assert!(stderr.contains("nextpnr-ice40"), "{stderr}");

    let json = std::fs::read_to_string(dir.join("blinky.json")).unwrap();
    // Every cell must be a device primitive: a generic `$` cell would be
    // rejected by nextpnr.
    assert!(
        !json.contains("\"type\": \"$"),
        "generic cell in the netlist"
    );
    assert!(json.contains("SB_LUT4"), "{json}");

    let pcf = std::fs::read_to_string(dir.join("blinky.pcf")).unwrap();
    assert!(pcf.contains("set_io clk"), "{pcf}");
}

/// **Several constraint files are read, the first winning where two
/// disagree.** The iCEstick blinky's pins, and a second file that moves
/// the LED to pin 98: given in that order the LED stays on 99 and a note
/// says the second file's pin was overridden; given the other way round it
/// is on 98. Would catch a second `--constraints` ignored (98 never used),
/// only the last one read (99 never used), or the merge reversed; would
/// not catch two files' clocks or regions merged wrongly, which
/// `Constraints::merge`'s own tests are for.
#[test]
fn fpga_reads_several_constraint_files_the_first_winning() {
    let dir = scratch("fpga_two_constraint_files");
    std::fs::create_dir_all(&dir).unwrap();
    let led = dir.join("led98.rcf");
    std::fs::write(&led, "set_io -io_standard LVCMOS33 led 98\n").unwrap();
    let build = |first: &str, second: &str| {
        let (code, _, stderr) = run(&[
            "fpga",
            "--device",
            "ice40-hx1k-tq144",
            "--constraints",
            first,
            "--constraints",
            second,
            "--output-dir",
            dir.to_str().unwrap(),
            "testdata/fpga/blinky_ice40.rtl",
        ]);
        assert_eq!(code, 0, "{stderr}");
        let pcf = std::fs::read_to_string(dir.join("blinky.pcf")).unwrap();
        (pcf, stderr)
    };
    let (pcf, stderr) = build("testdata/fpga/blinky_ice40.rcf", led.to_str().unwrap());
    assert!(pcf.contains("led 99\n"), "{pcf}");
    assert!(stderr.contains("overriding pin 98"), "{stderr}");
    let (pcf, _) = build(led.to_str().unwrap(), "testdata/fpga/blinky_ice40.rcf");
    assert!(pcf.contains("led 98\n"), "{pcf}");
    assert!(pcf.contains("set_io clk 21"), "{pcf}");
}

/// **`--speed-grade` names the part's grade in place of the device's, and is
/// refused where Vivado has no such part.** The Basys 3's blink on the
/// `xc7a35t-cpg236`, whose device declares grade 1: its Vivado script names
/// `xc7a35tcpg236-1` without the option and `xc7a35tcpg236-2L` with `2L`;
/// `1L`, which Vivado has only for an industrial die of another name, is a
/// usage error, as is any grade on a family that is not the 7 series. Would
/// catch the option ignored, the device's grade not replaced where the part is
/// named, or a grade accepted that no part has; would not catch the delay
/// model timing at another grade than the one named, which
/// `docs/fpga-vivado-parity.md` ("Speed grades") measured on Vivado's timer
/// and `xray::timing`'s tests hold.
#[test]
fn fpga_takes_the_speed_grade_it_is_given() {
    let dir = scratch("fpga_speed_grade");
    let build = |grade: Option<&str>| {
        let mut args = vec![
            "fpga",
            "--device",
            "xc7a35t-cpg236",
            "--constraints",
            "examples/basys3/blink.rcf",
            "--output-dir",
            dir.to_str().unwrap(),
        ];
        if let Some(grade) = grade {
            args.extend(["--speed-grade", grade]);
        }
        args.push("examples/basys3/blink.v");
        let (code, _, stderr) = run(&args);
        let script = std::fs::read_to_string(dir.join("blink.tcl")).unwrap_or_default();
        (code, stderr, script)
    };
    let (code, stderr, script) = build(None);
    assert_eq!(code, 0, "{stderr}");
    assert!(script.contains("-part {xc7a35tcpg236-1}"), "{script}");
    let (code, stderr, script) = build(Some("2L"));
    assert_eq!(code, 0, "{stderr}");
    assert!(script.contains("-part {xc7a35tcpg236-2L}"), "{script}");
    let (code, stderr, _) = build(Some("1L"));
    assert_eq!(code, 2);
    assert!(stderr.contains("--speed-grade 1L"), "{stderr}");
    let (code, _, stderr) = run(&[
        "fpga",
        "--device",
        "ice40-hx1k-tq144",
        "--speed-grade",
        "2",
        "testdata/fpga/blinky_ice40.rtl",
    ]);
    assert_eq!(code, 2);
    assert!(stderr.contains("on a 7-series device"), "{stderr}");
}

#[test]
fn fpga_needs_a_known_device() {
    let (code, _, stderr) = run(&["fpga", "testdata/fpga/blinky_ice40.rtl"]);
    assert_eq!(code, 2);
    assert!(stderr.contains("no device given"), "{stderr}");

    let (code, _, stderr) = run(&[
        "fpga",
        "--device",
        "nosuchpart",
        "testdata/fpga/blinky_ice40.rtl",
    ]);
    assert_eq!(code, 2);
    assert!(stderr.contains("unknown device"), "{stderr}");
}

#[test]
fn fpga_checks_constraints_against_the_device() {
    let dir = scratch("fpga_wrong_pins");
    // ECP5 pin names on an iCE40 part: the checker must catch it before
    // anything is written.
    let (code, _, stderr) = run(&[
        "fpga",
        "--device",
        "ice40-hx1k-tq144",
        "--constraints",
        "testdata/fpga/blinky_ecp5.rcf",
        "--output-dir",
        dir.to_str().unwrap(),
        "testdata/fpga/blinky_ice40.rtl",
    ]);
    assert_eq!(code, 1, "{stderr}");
    assert!(stderr.contains("has no pin named"), "{stderr}");
    assert!(!dir.join("blinky.json").exists(), "wrote a netlist anyway");
}

/// The case that found the defect: the Cynthion ULPI device built without
/// the IP sources it instantiates. It used to print a wall of errors about
/// the *top level*, one per reader of an output of the missing instance,
/// and never say that `usb_device_ulpi` was nowhere to be found. Now the
/// missing module is the only error, and it points at the instantiation.
#[test]
fn fpga_names_the_module_it_cannot_find() {
    let dir = scratch("fpga_missing_module");
    let (code, _, stderr) = run(&[
        "fpga",
        "--device",
        "ecp5-12f-CABGA256",
        "--constraints",
        "testdata/fpga/cynthion/usb_ulpi_device.rcf",
        "--output-dir",
        dir.to_str().unwrap(),
        "testdata/fpga/cynthion/usb_ulpi_device.v",
    ]);
    assert_eq!(code, 1, "{stderr}");
    assert!(
        stderr.contains("error[I0034]: no module named `usb_device_ulpi` is defined"),
        "{stderr}"
    );
    assert!(stderr.contains("`u_dev` instantiates it"), "{stderr}");
    assert!(
        stderr.contains("add the file that defines it to this build"),
        "{stderr}"
    );

    // And the misdirection is gone: nothing about the top level's own
    // signals, which are driven right there in that file.
    assert!(!stderr.contains("which nothing drives"), "{stderr}");
    assert!(!stderr.contains("an instance is left"), "{stderr}");
    // One error, not a hundred.
    assert_eq!(
        stderr.matches("error[I0034]").count(),
        1,
        "the cause should be reported once: {stderr}"
    );
    assert!(
        !dir.join("usb_ulpi_device.json").exists(),
        "wrote a netlist"
    );
}

/// `--netlist` on UltraScale+ writes the mapped design before place and
/// route, as every other family does: it was silently ignored there. The
/// netlist is written before the fabric database is needed, so this runs
/// without one, and the run then stops for want of `--bitstream`.
///
/// It would catch the option being ignored again, or written after a
/// step that fails without a database; it does not check that the
/// netlist simulates like the design, which is the mapper's tests'
/// business.
#[test]
fn fpga_writes_the_ultrascale_netlist() {
    let dir = scratch("fpga_uray_netlist");
    let netlist = dir.join("counter.rtl");
    let (code, _, stderr) = run(&[
        "fpga",
        "--device",
        "xczu7ev-ffvc1156",
        "--constraints",
        "examples/zcu104/counter.rcf",
        "--output-dir",
        dir.to_str().unwrap(),
        "--netlist",
        netlist.to_str().unwrap(),
        "examples/zcu104/counter.v",
    ]);
    assert_eq!(code, 1, "{stderr}");
    assert!(stderr.contains("pass --bitstream"), "{stderr}");
    let text = std::fs::read_to_string(&netlist).expect("the netlist was written");
    assert_eq!(text.matches(" FDRE ").count(), 32, "{text}");
}

/// **A fractional delay is rounded to the precision, not to the unit**
/// (IEEE 1364-2005 §19.8), and a unit of ten nanoseconds is ten of them.
/// The answers are `xsim`'s for the same file. Every delay here used to be
/// rounded to a whole unit, so `#2.95` waited 30 ns and printed `a` in the
/// same slot `c` rose in, and `#0.04` and `#0.02` waited nothing; would
/// catch either back. It would not catch a rounding that is wrong only below
/// the precision, which `d`'s 40 ps (rounding to nothing) only touches.
#[test]
fn sim_rounds_a_fractional_delay_to_the_precision() {
    let dir = scratch("sim_fractional_delay");
    let file = dir.join("frac.v");
    std::fs::write(
        &file,
        "`timescale 10ns / 100ps\n\
         module tb;\n\
         \x20 reg c = 1'b0;\n\
         \x20 initial #3 c = 1'b1;\n\
         \x20 initial begin\n\
         \x20   #2.95 $display(\"a %b %0d\", c, $time);\n\
         \x20   #0.04 $display(\"b %b\", c);\n\
         \x20   #0.02 $display(\"c %b\", c);\n\
         \x20   #0.004 $display(\"d %b\", c);\n\
         \x20   $finish;\n\
         \x20 end\n\
         endmodule\n",
    )
    .unwrap();
    let (code, stdout, stderr) = run(&["sim", "--quiet", file.to_str().unwrap()]);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(stdout, "a 0 3\nb 0\nc 1\nd 1\n", "{stderr}");
}

/// **`m[i][j]` is bit `j` of element `i`** (IEEE 1364-2005 §5.2.2), and a
/// part-select of an element is that element's bits. The answers are
/// `xsim`'s for the same loop. Name resolution sees through `m[i]` to `m`,
/// so this used to read *element* `j`, one bit of it, with a width warning;
/// and `m[i][j +: 2]` was refused as a part-select of a whole array. Would
/// catch either back.
#[test]
fn sim_reads_a_bit_of_an_array_element() {
    let dir = scratch("sim_array_element_bit");
    let file = dir.join("bits.v");
    std::fs::write(
        &file,
        "module tb;\n\
         \x20 reg [3:0] m [0:3];\n\
         \x20 reg r;\n\
         \x20 reg [1:0] two;\n\
         \x20 integer i, j;\n\
         \x20 initial begin\n\
         \x20   m[0] = 4'b0001; m[1] = 4'b0010; m[2] = 4'b0100; m[3] = 4'b1000;\n\
         \x20   for (i = 0; i < 4; i = i + 1)\n\
         \x20     for (j = 0; j < 4; j = j + 1) begin\n\
         \x20       r = m[i][j];\n\
         \x20       two = m[i][j +: 2];\n\
         \x20       $display(\"%0d %0d %b %b %b\", i, j, r, m[i][j], two);\n\
         \x20     end\n\
         \x20 end\n\
         endmodule\n",
    )
    .unwrap();
    let (code, stdout, stderr) = run(&["sim", "--quiet", file.to_str().unwrap()]);
    assert_eq!(code, 0, "{stderr}");
    assert!(!stderr.contains("warning"), "{stderr}");
    let xsim = "0 0 1 1 01\n0 1 0 0 00\n0 2 0 0 00\n0 3 0 0 x0\n\
                1 0 0 0 10\n1 1 1 1 01\n1 2 0 0 00\n1 3 0 0 x0\n\
                2 0 0 0 00\n2 1 0 0 10\n2 2 1 1 01\n2 3 0 0 x0\n\
                3 0 0 0 00\n3 1 0 0 00\n3 2 0 0 10\n3 3 1 1 x1\n";
    assert_eq!(stdout, xsim);
}

/// **A bit- or part-select of one element of an unpacked array is that
/// element's bits** (IEEE 1364-2005 §4.9.3), once the element is fully
/// addressed, at a constant or a run-time element index. This is the exact
/// case of issue #13: `cfg[0][39:32]` of a `reg [39:0] cfg [0:3]`, which was
/// refused as "a part-select of a whole array" because name resolution saw
/// through `cfg[0]` to the array. A genuine select of a range of the array
/// itself (`cfg[39:32]`, no element index) is still refused, since the IR has
/// no such value. Would catch the element select refused again, reading the
/// wrong bits, or the whole-array select quietly producing a value; it would
/// not catch a part-select that crosses from one element into the next (not a
/// construct the frontend forms), nor a write target, which the assignment
/// tests above pin.
#[test]
fn sim_selects_bits_of_an_array_element_issue_13() {
    let dir = scratch("sim_array_element_part_select");

    // (a) the issue's own repro, and (b) the same at a run-time index.
    let read = dir.join("psel.v");
    std::fs::write(
        &read,
        "module psel;\n\
         \x20   reg [39:0] cfg [0:3];\n\
         \x20   integer n;\n\
         \x20   initial begin\n\
         \x20       cfg[0] = 40'h0112345678;\n\
         \x20       cfg[1] = 40'hAABBCCDDEE;\n\
         \x20       $display(\"%h %h\", cfg[0][39:32], cfg[0][31:0]);\n\
         \x20       for (n = 0; n < 2; n = n + 1)\n\
         \x20           $display(\"%h %h\", cfg[n][39:32], cfg[n][31:0]);\n\
         \x20       $finish;\n\
         \x20   end\n\
         endmodule\n",
    )
    .unwrap();
    let (code, stdout, stderr) = run(&["sim", "--quiet", "--top", "psel", read.to_str().unwrap()]);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(
        stdout, "01 12345678\n01 12345678\naa bbccddee\n",
        "{stderr}"
    );

    // (c) a part-select of the whole array (no element index) is still refused.
    let whole = dir.join("whole.v");
    std::fs::write(
        &whole,
        "module whole;\n\
         \x20   reg [39:0] cfg [0:3];\n\
         \x20   reg [7:0] x;\n\
         \x20   initial x = cfg[39:32];\n\
         endmodule\n",
    )
    .unwrap();
    let (code, _, stderr) = run(&["sim", "--quiet", "--top", "whole", whole.to_str().unwrap()]);
    assert_eq!(code, 1, "{stderr}");
    assert!(
        stderr.contains("a part-select of a whole array"),
        "{stderr}"
    );
}

/// **An integer operator inside a real expression is still an integer's**
/// (IEEE 1364-2005 §5.5.1): in `(s / 2) * r` the division truncates and only
/// its quotient becomes real. The answers are `xsim`'s for the same loop. The
/// whole expression used to be lowered as real arithmetic, so `(1 / 2) * 4.0`
/// was 2.0, which put every other edge of a clock model's output half a
/// period out; would catch that back. The constant case was always right,
/// and is here so that it stays so.
#[test]
fn sim_divides_integers_inside_a_real_expression() {
    let dir = scratch("sim_integer_division_in_real");
    let file = dir.join("intdiv.v");
    std::fs::write(
        &file,
        "module tb;\n\
         \x20 parameter real P = (3 / 2) * 2.0;\n\
         \x20 real r, q;\n\
         \x20 integer s;\n\
         \x20 initial begin\n\
         \x20   r = 4.0;\n\
         \x20   for (s = 0; s < 4; s = s + 1) begin\n\
         \x20     q = (s / 2) * r + (s % 2 == 1 ? 0.5 : 0.0) - s / 3;\n\
         \x20     $display(\"%0d %0d\", s, $rtoi(q * 10.0));\n\
         \x20   end\n\
         \x20   q = (3 / 2) * 2.0;\n\
         \x20   $display(\"%0d %0d\", $rtoi(q * 10.0), $rtoi(P * 10.0));\n\
         \x20 end\n\
         endmodule\n",
    )
    .unwrap();
    let (code, stdout, stderr) = run(&["sim", "--quiet", file.to_str().unwrap()]);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(stdout, "0 0\n1 5\n2 40\n3 35\n20 20\n", "{stderr}");
}

/// **A function's `real` argument arrives as a real.** The answer is
/// `xsim`'s. It used to be made one bit wide, and the lowered design failed
/// its own validation with an internal error; would catch that back.
#[test]
fn sim_passes_a_real_to_a_function() {
    let dir = scratch("sim_real_argument");
    let file = dir.join("realarg.v");
    std::fs::write(
        &file,
        "module tb;\n\
         \x20 real a, b;\n\
         \x20 function integer ps(input real t);\n\
         \x20   ps = t < 0.0 ? -1 : $rtoi(t * 1000.0 + 0.5);\n\
         \x20 endfunction\n\
         \x20 initial begin\n\
         \x20   a = -1.0;\n\
         \x20   b = 2.5;\n\
         \x20   $display(\"%0d %0d\", ps(a), ps(b));\n\
         \x20 end\n\
         endmodule\n",
    )
    .unwrap();
    let (code, stdout, stderr) = run(&["sim", "--quiet", file.to_str().unwrap()]);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(stdout, "-1 2500\n", "{stderr}");
}

/// **What the lowering has no form for is refused, not run wrongly; an array
/// of reals is run.** An intra-assignment delay that is not a constant (`q <=
/// #(d) v`) used to be dropped, so the assignment happened at once, where
/// `xsim` waits `d`. An array of `real` failed the IR's validation on its
/// first assignment, or rounded what it held, and then was refused; now each
/// element keeps its double, and an element never written is 0.0, as under
/// xsim. Would catch the delay dropped again, or an element of a real array
/// rounded, refused or starting at anything but 0.0.
#[test]
fn sim_refuses_a_variable_assignment_delay_and_runs_an_array_of_reals() {
    let dir = scratch("sim_unsupported_real_and_delay");
    let delay = dir.join("delay.v");
    std::fs::write(
        &delay,
        "module tb;\n\
         \x20 reg a = 0;\n\
         \x20 integer d = 3;\n\
         \x20 initial #1 a <= #(d) 1'b1;\n\
         endmodule\n",
    )
    .unwrap();
    let (code, _, stderr) = run(&["sim", "--quiet", delay.to_str().unwrap()]);
    assert_eq!(code, 1, "{stderr}");
    assert!(
        stderr.contains("an intra-assignment delay that is not a constant expression"),
        "{stderr}"
    );
    let reals = dir.join("reals.v");
    std::fs::write(
        &reals,
        "module tb;\n\
         \x20 real a [0:3];\n\
         \x20 initial begin a[1] = 1.75; $display(\"%f %f\", a[1], a[0]); end\n\
         endmodule\n",
    )
    .unwrap();
    let (code, stdout, stderr) = run(&["sim", "--quiet", reals.to_str().unwrap()]);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(stdout, "1.750000 0.000000\n", "{stderr}");
}

/// **An assignment to a bit or a part of an array element writes those bits
/// of that element** (IEEE 1364-2005 §5.2.1), and leaves the rest. The
/// answers are xsim 2026.1's for the same program. It used to become a write
/// of element `j` (`m[i][j] = ..`) or of nothing (`m[i][3:0] = ..`), both
/// silently, and then a refusal, since the IR had no target for it; this
/// test held that refusal and now holds the writes. Would catch the refusal
/// back, a write of the whole element, a part written at the wrong offset
/// (`m[i + 1][i -: 2]` is bits 1 and 0 of element 2), or the other bits
/// lost; `testdata/sim/mem_part_tb.v` covers the rest of the cases.
#[test]
fn sim_writes_a_bit_of_an_array_element() {
    let dir = scratch("sim_array_element_bit_write");
    let file = dir.join("write.v");
    std::fs::write(
        &file,
        "module tb;\n\
         \x20 reg [3:0] m [0:3];\n\
         \x20 integer i;\n\
         \x20 initial begin\n\
         \x20   i = 1;\n\
         \x20   m[i][2] = 1'b1;\n\
         \x20   $display(\"%b\", m[1]);\n\
         \x20   m[i][3:2] = 2'b10;\n\
         \x20   $display(\"%b\", m[1]);\n\
         \x20   m[i + 1][i -: 2] = 2'b01;\n\
         \x20   $display(\"%b %b\", m[1], m[2]);\n\
         \x20 end\n\
         endmodule\n",
    )
    .unwrap();
    let (code, stdout, stderr) = run(&["sim", "--quiet", file.to_str().unwrap()]);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(stdout, "x1xx\n10xx\n10xx xx01\n", "{stderr}");
}

/// **A write of part of a memory element simulates as xsim simulates it**,
/// line for line against what xsim 2026.1 printed for the same testbench
/// (`testdata/sim/mem_part_tb.xsim`, `mem_part_sv_tb.xsim`): constant,
/// variable and indexed selects, blocking and not, partly and wholly outside
/// the element, an `x` in the address, the index or an enable, elements
/// declared descending, ascending, signed and as packed arrays of bytes, a
/// memory not counted from zero, and the byte-write loop on a clock, with
/// two writes of one word in one step. Would catch any of those written to
/// the wrong bits, a part partly outside dropped whole or wrapped round, an
/// unknown offset or enable writing something, and the bits a write leaves
/// lost; would not catch a read partly outside an element, which the
/// testbench leaves out (here it reads all `x`, as of any vector, where
/// xsim reads the bits inside).
#[cfg(feature = "sim")]
#[test]
fn sim_writes_part_of_a_memory_element_as_xsim_does() {
    for (tb, xsim) in [
        (
            "testdata/sim/mem_part_tb.v",
            "testdata/sim/mem_part_tb.xsim",
        ),
        (
            "testdata/sim/mem_part_sv_tb.sv",
            "testdata/sim/mem_part_sv_tb.xsim",
        ),
    ] {
        let (code, stdout, stderr) = run(&["sim", "--quiet", tb]);
        assert_eq!(code, 0, "{tb}: {stderr}");
        let want = std::fs::read_to_string(xsim).unwrap();
        assert_eq!(stdout, want, "{tb}: {stderr}");
    }
}

/// **The same in VHDL**: `mem(a)(15 downto 8) <= d` and `mem(a)(i) <= '1'`
/// on a signal, on a clock, byte by byte under enables, an element of an
/// ascending type, and on a variable at a constant and a run-time index.
/// The testbench holds each value to what xsim 2026.1 printed for it
/// (`mem_part_tb_vhd.xsim`) and says `PASS` when all agree; these targets
/// were refused (`V0701`, a nested slice target). Would catch any of them
/// written to the wrong bits or the rest of the element lost; would not
/// catch a slice whose bounds move with a loop's index, which is not in
/// it (`tests/vhdl_xsim.rs` holds that one, `loop_slices_tb.vhd`).
#[cfg(feature = "sim")]
#[test]
fn sim_writes_part_of_a_vhdl_array_element_as_xsim_does() {
    let (code, stdout, stderr) = run(&["sim", "--quiet", "testdata/sim/mem_part_tb.vhd"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("PASS"), "{stdout}\n{stderr}");
    assert!(
        !stdout.contains("FAIL") && !stderr.contains("FAIL"),
        "{stdout}\n{stderr}"
    );
    let want = std::fs::read_to_string("testdata/sim/mem_part_tb_vhd.xsim").unwrap();
    assert!(want.contains("Note: PASS"), "the fixture's own run passed");
}

/// **What still has no target is refused, not misdirected**: a select of a
/// bit-select of a vector (`n[1][0] = ..`), and a continuous assignment to
/// part of an array element, whose word would be a wire built of pieces.
/// Would catch either becoming a silent write of something else; it would
/// not catch a later change that supports one, which should replace the
/// line for it.
#[test]
fn sim_refuses_a_select_it_has_no_target_for() {
    let dir = scratch("sim_array_element_refused");
    let file = dir.join("refused.v");
    std::fs::write(
        &file,
        "module tb;\n\
         \x20 reg [3:0] n;\n\
         \x20 wire [3:0] w [0:1];\n\
         \x20 assign w[0][1:0] = 2'b11;\n\
         \x20 initial n[1][0] = 1'b1;\n\
         endmodule\n",
    )
    .unwrap();
    let (code, _, stderr) = run(&["sim", "--quiet", file.to_str().unwrap()]);
    assert_eq!(code, 1, "{stderr}");
    assert!(
        stderr.contains("a continuous assignment to part of an array element"),
        "{stderr}"
    );
    assert!(stderr.contains("a select of a bit-select"), "{stderr}");
}

#[test]
fn sim_writes_an_fst_waveform() {
    let dir = scratch("sim_fst");
    let fst = dir.join("counter.fst");
    let (code, _, stderr) = run(&[
        "sim",
        "--fst",
        fst.to_str().unwrap(),
        "testdata/sim/counter.rtl",
    ]);
    assert_eq!(code, 0, "{stderr}");

    // Compared through the crate's own FST reader rather than byte for
    // byte: the writer stamps `Reticle <version>` into the header, so a
    // byte comparison against a golden breaks on every release. What must
    // match is what a waveform viewer would show, so compare the decoded
    // variables and value changes. The golden itself is the one the FST
    // tests check against GTKWave's reference reader, so the command's
    // output is covered by that validation too.
    let written =
        reticle::sim::fst::read(&std::fs::read(&fst).unwrap()).expect("the command's FST decodes");
    let golden = reticle::sim::fst::read(&std::fs::read("testdata/sim/fst/counter.fst").unwrap())
        .expect("the golden decodes");
    assert_eq!(
        written.vars, golden.vars,
        "the command's FST declares different variables"
    );
    assert_eq!(
        written.changes, golden.changes,
        "the command's FST holds different value changes"
    );
    assert_eq!(written.end_time, golden.end_time);
}

#[test]
fn sim_checks_assertions() {
    // A property the counter satisfies.
    let (code, _, stderr) = run(&[
        "sim",
        "--quiet",
        "--assert",
        "assert property (@(posedge clk) rst |=> q == 0);",
        "testdata/sim/counter.rtl",
    ]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stderr.contains("held over"), "{stderr}");

    // One it does not: the counter passes 8, and a failing assertion
    // must make the run fail so it can gate a build.
    let (code, _, stderr) = run(&[
        "sim",
        "--quiet",
        "--assert",
        "assert property (@(posedge clk) q < 8);",
        "testdata/sim/counter.rtl",
    ]);
    assert_eq!(code, 1, "{stderr}");
    assert!(stderr.contains("FAILED"), "{stderr}");
    // The report says what the values were, not just that it broke.
    assert!(stderr.contains("sampled values"), "{stderr}");
}

#[test]
fn sim_writes_coverage() {
    let dir = scratch("sim_coverage");

    let text = dir.join("cov.txt");
    let (code, _, stderr) = run(&[
        "sim",
        "--quiet",
        "--coverage",
        text.to_str().unwrap(),
        "testdata/sim/counter.rtl",
    ]);
    assert_eq!(code, 0, "{stderr}");
    let report = std::fs::read_to_string(&text).unwrap();
    assert!(report.contains("line coverage"), "{report}");

    // A `.info` name selects LCOV, so existing viewers can read it.
    let lcov = dir.join("cov.info");
    let (code, _, stderr) = run(&[
        "sim",
        "--quiet",
        "--coverage",
        lcov.to_str().unwrap(),
        "testdata/sim/counter.rtl",
    ]);
    assert_eq!(code, 0, "{stderr}");
    let report = std::fs::read_to_string(&lcov).unwrap();
    assert!(report.starts_with("TN:"), "{report}");
    assert!(report.contains("SF:"), "{report}");
}

/// `$readmemh` reads its file through a provider the library is handed,
/// since the library performs no I/O. The command must hand it one that
/// resolves a relative name against the design's own directory, or every
/// `$readmemh` in a design run from the command line fails.
#[test]
fn sim_loads_readmemh_files_next_to_the_design() {
    let dir = scratch("sim_readmem");
    std::fs::copy("testdata/sim/memory.rtl", dir.join("memory.rtl")).unwrap();
    let expect = std::fs::read_to_string("testdata/sim/memory.expect").unwrap();
    let hex: String = expect
        .split("file data.hex\n")
        .nth(1)
        .and_then(|rest| rest.split("end-file").next())
        .expect("the golden carries data.hex")
        .to_string();
    std::fs::write(dir.join("data.hex"), &hex).unwrap();

    let design = dir.join("memory.rtl");
    let (code, stdout, stderr) = run(&["sim", "--quiet", design.to_str().unwrap()]);
    assert_eq!(code, 0, "{stderr}");
    // `hex1` is the second byte of the file, so it only comes out right if
    // the file was actually read.
    assert!(stdout.contains("hex1=cd"), "{stdout}");

    // Without the file the run says which one it could not read.
    std::fs::remove_file(dir.join("data.hex")).unwrap();
    let (_, _, stderr) = run(&["sim", "--quiet", design.to_str().unwrap()]);
    assert!(stderr.contains("data.hex"), "{stderr}");
}

/// **Reals simulate, and `--sv` reads a `.v` file as SystemVerilog.** The
/// testbench declares an `int` and rounds, divides, compares and calls
/// `$ceil`, `$floor` and `$atan2` on reals, checking each result itself;
/// it passes with `--sv`, and without it `int` is not a type. Reals used
/// to lower as one-bit vectors, and `r = 7.5;` stopped at an internal
/// error. Would catch any of those results wrong, the flag ignored, or
/// `.v` read as SystemVerilog without it; would not catch the rest of
/// 17.11's functions wrong, which share one table with the constant
/// evaluator.
#[cfg(feature = "sim")]
#[test]
fn reals_simulate_and_sv_reads_a_v_file_as_systemverilog() {
    let bench = "testdata/sim/real_arithmetic_tb.v";
    let (code, stdout, stderr) = run(&["sim", "--quiet", "--sv", bench]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("PASS:"), "{stdout}\n{stderr}");
    assert!(!stderr.contains("warning"), "{stderr}");
    let (code, _, stderr) = run(&["sim", "--quiet", bench]);
    assert_ne!(code, 0, "Verilog-2005 has no `int`");
    assert!(stderr.contains("`int`"), "{stderr}");
}

/// **A wire driven from an `inout` and an `assign` is a bus, resolved.**
/// The testbench drives the wire while the pad lets it float, then the
/// reverse, then both at once, which must read `x`. NewAE's Husky
/// testbench drives `target_io4` beside the `inout` it is joined to, and
/// the frontend refused that as two drivers although the simulator and the
/// IR validator both treat an `inout` as a bus. Would catch the refusal
/// back, or either driver lost; would not catch a strength other than
/// strong resolved wrongly, which nothing here models.
#[cfg(feature = "sim")]
#[test]
fn a_wire_driven_from_an_inout_and_an_assign_is_resolved() {
    let (code, stdout, stderr) = run(&["sim", "--quiet", "testdata/sim/inout_bus_tb.v"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("PASS:"), "{stdout}\n{stderr}");
    assert!(!stdout.contains("FAIL"), "{stdout}");
}

/// **A bus joined to `inout` ports bit by bit resolves both ways.** Each
/// buffer's `IO` is one bit of the bus, `.IO(bus[k])`, which is how a
/// mapped netlist connects a bidirectional bus. The simulator carried the
/// buffers' drive out and nothing back in, so NewAE's Husky testbench, run
/// on Reticle's own netlist, read every register back as `x`. Would catch
/// the outside drive not reaching the buffers, their drive not reaching the
/// bus, a released bus holding its last value (two plain copies of each
/// side do that, and fail here), or contention not resolving to `x`; would
/// not catch a join through a concatenation of parts, which keeps the
/// one-way driver.
#[cfg(feature = "sim")]
#[test]
fn a_bus_joined_to_inout_ports_bit_by_bit_resolves_both_ways() {
    let (code, stdout, stderr) = run(&["sim", "--quiet", "testdata/sim/inout_part_tb.v"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("PASS:"), "{stdout}\n{stderr}");
    assert!(!stdout.contains("FAIL"), "{stdout}");
}

/// **A testbench reaches into the design by hierarchical name.** Reads in
/// an expression, an event control on a net two instances down, a net's
/// initialiser, and `force` and `release` of a net below, one of the
/// instances declared after the lines that name it, as NewAE's Husky
/// testbench declares `U_dut`. The frontend resolved names only within a
/// module and its generate blocks, and refused each of these. Would catch
/// any of them refused again or resolved to a net of its own rather than
/// the target's (the force would not reach `y`, the count would not move),
/// or synthesis taking one for an undriven net; would not catch a
/// reference into an instance array, which is still refused.
#[cfg(feature = "sim")]
#[test]
fn a_testbench_reaches_into_the_design_by_hierarchical_name() {
    let (code, stdout, stderr) = run(&["sim", "--quiet", "testdata/sim/hier_ref_tb.v"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("PASS:"), "{stdout}\n{stderr}");
    // Synthesis has no such thing, and says so rather than leaving the
    // reference an undriven net.
    let (code, _, stderr) = run(&[
        "synth",
        "testdata/sim/hier_ref_tb.v",
        "--top",
        "hier_ref_tb",
    ]);
    assert_ne!(code, 0);
    assert!(stderr.contains("S0044"), "{stderr}");
}

/// **A `reg signed` memory's element is signed.** Read into an `integer`,
/// compared with zero, shifted by `>>>`, multiplied and printed with `%d`,
/// `m[0]` of `-5` was 251 to the event simulator, which kept the stored bits'
/// own unsigned flag and not the memory's. The testbench checks each result
/// itself, and xsim 2026.1 prints the same line and `PASS`. Would catch the
/// flag lost again, or an unsigned memory read as signed; would not catch it
/// lost in the compiled engine, which takes the flag from the type already.
#[cfg(feature = "sim")]
#[test]
fn a_signed_memorys_element_is_signed() {
    let (code, stdout, stderr) = run(&["sim", "--quiet", "testdata/sim/signed_memory_tb.v"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("  -5   -2   -5"), "{stdout}");
    assert!(stdout.contains("PASS:"), "{stdout}\n{stderr}");
    assert!(!stdout.contains("FAIL"), "{stdout}");
}

/// **An edge of a bit-select is an edge of that bit** (IEEE 1364-2005
/// §9.7.2). `always @(posedge x[i])` was an internal error (`V0024`): the
/// edge was put on the whole vector. The testbench counts the edges of `x[1]`,
/// `x[0]`, of a vector (its least significant bit) and of a part-select, and
/// waits on one in an `initial`; xsim 2026.1 counts the same. Would catch the
/// internal error back, an edge on any bit of the vector rather than the one
/// named, or a select's edge taken from its top bit; would not catch an
/// `@(x[1])` with no edge, which still waits on any change of `x`.
#[cfg(feature = "sim")]
#[test]
fn an_edge_of_a_bit_select_is_an_edge_of_that_bit() {
    let (code, stdout, stderr) = run(&["sim", "--quiet", "testdata/sim/edge_bit_select_tb.v"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(!stderr.contains("V0024"), "{stderr}");
    assert!(stdout.contains("PASS:"), "{stdout}\n{stderr}");
}

/// **`force` and `release` follow IEEE 1364-2005 9.3.2.** A forced variable
/// ignores an assignment and, released, keeps the forced value until it is
/// next assigned; a released wire returns to its driver; and the same
/// through a hierarchical name. They were refused as unsupported. Would
/// catch either release rule swapped, or a force an assignment overrides;
/// would not catch a forced expression that changes afterwards, which is
/// sampled once and warned about rather than tracked.
#[cfg(feature = "sim")]
#[test]
fn force_and_release_follow_the_standard() {
    let (code, stdout, stderr) = run(&["sim", "--quiet", "testdata/sim/force_release_tb.v"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("PASS:"), "{stdout}\n{stderr}");
    assert!(!stdout.contains("FAIL"), "{stdout}");
}

/// **`--top` finds the top under `--param`.** The top's variant was named
/// after its overrides, `pt$P_2`, and `--top pt --param P=2` reported no
/// module `pt`; NewAE's testbench is run that way, every parameter given.
/// Would catch the rename back; would not catch two variants of one
/// module colliding, which the elaborator's own naming guards.
#[cfg(feature = "sim")]
#[test]
fn top_is_found_when_its_parameters_are_overridden() {
    let dir = scratch("top_param");
    let file = dir.join("pt.v");
    std::fs::write(
        &file,
        "module pt #(parameter P = 1);\n  initial $display(\"P=%0d\", P);\nendmodule\n",
    )
    .unwrap();
    let path = file.to_str().unwrap();
    let (code, stdout, stderr) = run(&["sim", "--quiet", "--top", "pt", "--param", "P=2", path]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("P=2"), "{stdout}\n{stderr}");
}

/// **The Xilinx primitive models do what the guides say**, by their own
/// testbench: an MMCM's frequencies and phase, its relock at a divide a
/// DRP write sets, a PLL, BUFGMUX, ODDR, IDDR and the XADC's DRP. They are
/// what lets NewAE's Husky testbench run in this simulator. The testbench's
/// header says what it would and would not catch.
#[cfg(feature = "sim")]
#[test]
fn the_xilinx_primitive_models_pass_their_testbench() {
    let (code, stdout, stderr) = run(&[
        "sim",
        "--quiet",
        "examples/husky/sim/xilinx_primitives_tb.v",
        "examples/husky/sim/xilinx_primitives.v",
    ]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("PASS:"), "{stdout}\n{stderr}");
}

/// **The Xilinx cell models do what UG953 says**, by their own testbench:
/// the flip-flops' power-up values and controls, LUT6, CARRY4, RAM64X1D,
/// RAMB18E1 and IOBUF. They are what lets NewAE's Husky testbench run on
/// the netlist Reticle maps it to, which is how a flip-flop powering up at
/// the wrong value was found. The testbench's header says what it would
/// and would not catch.
#[cfg(feature = "sim")]
#[test]
fn the_xilinx_cell_models_pass_their_testbench() {
    let (code, stdout, stderr) = run(&[
        "sim",
        "--quiet",
        "examples/husky/sim/xilinx_cells_tb.v",
        "examples/husky/sim/xilinx_cells.v",
    ]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("PASS:"), "{stdout}\n{stderr}");
    assert!(!stdout.contains("FAIL"), "{stdout}");
}

#[test]
fn sim_honours_the_time_limit() {
    let (code, stdout, stderr) = run(&["sim", "--until", "50", "testdata/sim/counter.rtl"]);
    assert_eq!(code, 0, "{stderr}");
    // $finish happens well after time 50, so the testbench never prints.
    assert!(!stdout.contains("q="), "{stdout}");
    assert!(stderr.contains("time limit"), "{stderr}");
}

#[test]
fn timing_reports_slack_with_a_path() {
    let (code, stdout, stderr) = run(&["timing", "--paths", "1", "testdata/timing/reg2reg.rtl"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("timing summary"), "{stdout}");
    assert!(stdout.contains("slack"), "{stdout}");
    // The report walks the path pin by pin, not just a number.
    assert!(stdout.contains("startpoint:"), "{stdout}");
    assert!(stdout.contains("data required time"), "{stdout}");

    let (code, stdout, stderr) = run(&["timing", "--summary", "testdata/timing/reg2reg.rtl"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(!stdout.contains("startpoint:"), "--summary printed a path");
}

#[test]
fn timing_synthesises_source_first() {
    // A .v file still holds processes, which have no timing arcs; the
    // command must synthesise before analysing rather than report nothing.
    let (code, stdout, stderr) = run(&["timing", "testdata/verilog/parse/counter.v"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("timing summary"), "{stdout}");
    assert!(stdout.contains("q$ff/d"), "{stdout}");
}

#[test]
fn cdc_separates_a_bug_from_a_synchroniser() {
    // An unsynchronised crossing is the bug everyone is looking for, so it
    // is an error and the exit code says so.
    let (code, stdout, stderr) = run(&["timing", "--cdc", "testdata/timing/cdc_unsync.rtl"]);
    assert_eq!(code, 1, "{stderr}");
    assert!(stdout.contains("unsynchronised"), "{stdout}");

    // A proper two-flop synchroniser is not.
    let (code, stdout, stderr) = run(&["timing", "--cdc", "testdata/timing/cdc_sync2.rtl"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("synchroniser"), "{stdout}");
}

#[test]
fn timing_survives_a_combinational_loop() {
    // Reported, not hung: the whole point of detecting the loop.
    let (code, stdout, stderr) = run(&["timing", "testdata/timing/comb_loop.rtl"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("combinational loop"), "{stdout}");
}

#[test]
fn verify_checks_clock_dependencies_across_the_whole_assertion_hierarchy() {
    let dir = scratch("verify_domains");
    let source = dir.join("domains.sv");
    let file = source.to_str().unwrap();
    let cache = dir.join("cache");
    let store = cache.to_str().unwrap();
    let netlist = dir.join("domains.rtl");
    let saved = netlist.to_str().unwrap();
    let source_text = "module monitor(input clk, input a);
      always @(posedge clk) assert (a == a);
    endmodule
    module wrapper(input clk, input a);
      monitor check_a(clk, a);
    endmodule
    module top(input clk, input other, input a);
      wrapper first(clk, a);
      wrapper second(clk, a);
      always @(posedge clk) assert (!a || a);
    endmodule";
    let commands = [
        vec!["verify", "--expect-asserts", "3"],
        vec!["synth", "--verify", "--report", "--output", saved],
        vec!["cache", "--dir", store, "--synth", "--output", saved],
    ];
    let independent = source_text.replace("second(clk", "second(other");
    for (text, separate) in [(source_text, false), (&independent, true)] {
        std::fs::write(&source, text).unwrap();
        for mut command in commands.clone() {
            command.extend(["--top", "top", "--lower-assertions", file]);
            let (code, stdout, stderr) = run(&command);
            assert_eq!(code, 0, "{command:?}: {stdout}{stderr}");
            assert_eq!(stderr.contains("S0057"), separate, "{command:?}: {stderr}");
            if command[0] == "synth" {
                assert!(
                    stderr.contains("EQUIVALENT") && !stderr.contains("S0032"),
                    "{stderr}"
                );
            }
            let (code, stdout, stderr) = if command[0] == "verify" {
                (code, stdout, stderr)
            } else {
                run(&["verify", "--expect-asserts", "3", saved])
            };
            assert_eq!(code, 0, "{stdout}{stderr}");
            assert!(stdout.contains("PROVED"), "{stdout}");
        }
    }
    for text in [
        // The second monitor now samples a register of the first domain.
        independent
            .replace(
                "wrapper first",
                "reg q; always @(posedge clk) q <= a; wrapper first",
            )
            .replace("second(other, a)", "second(other, q)")
            .replace("assert (a == a)", "assert (a)"),
        // A clocked property hidden behind a boundary must not vanish.
        source_text.replace("wrapper second", "(* keep_hierarchy = 1 *) wrapper second"),
    ] {
        std::fs::write(&source, text).unwrap();
        for mut command in commands.clone() {
            command.extend(["--top", "top", "--lower-assertions", file]);
            let (code, stdout, stderr) = run(&command);
            assert_eq!(code, 1, "{command:?}: {stdout}{stderr}");
            assert!(
                stderr.contains("S0055") && !stderr.contains("S0032"),
                "{command:?}: {stdout}{stderr}"
            );
        }
    }
}

#[test]
fn verify_samples_explicit_init_before_a_guarded_constant_update() {
    let dir = scratch("verify_first_sample");
    let source = dir.join("sampled.sv");
    std::fs::write(
        &source,
        "module sampled(input clk, input en, output reg q);
           initial q = 1'b0;
           always @(posedge clk) begin
             if (en) begin
               q <= 1'b1;
               assert (!q) else $error(\"expected zero\");
             end
           end
         endmodule",
    )
    .unwrap();
    let file = source.to_str().unwrap();
    let netlist = dir.join("sampled.rtl");
    let saved = netlist.to_str().unwrap();
    let (code, _, stderr) = run(&[
        "synth",
        "--lower-assertions",
        "--verify",
        "--output",
        saved,
        file,
    ]);
    assert_eq!(code, 0, "{stderr}");
    for (init, frame) in [("reset", 1), ("zero", 1), ("free", 0)] {
        for command in [
            vec!["verify", "--init", init, "--lower-assertions", file],
            vec!["verify", "--init", init, saved],
        ] {
            let (code, stdout, stderr) = run(&command);
            assert_eq!(code, 1, "{command:?}: {stdout}{stderr}");
            assert!(
                stdout.contains(&format!("violated at frame {frame}")),
                "{command:?}: {stdout}{stderr}"
            );
        }
    }
}

#[test]
fn fixed_delay_property_keeps_its_first_due_frame_on_cache_hits() {
    let dir = scratch("verify_temporal");
    let source = dir.join("late.sv");
    std::fs::write(
        &source,
        "module late(input clk, input a);
           assert property (@(posedge clk) a |=> ##1 1'b0);
         endmodule",
    )
    .unwrap();
    let file = source.to_str().unwrap();
    let check = |args: &[&str]| {
        let (code, stdout, stderr) = run(args);
        assert_eq!(code, 1, "{args:?}: {stdout}{stderr}");
        assert!(
            stdout.contains("violated at frame 2"),
            "{args:?}: {stdout}{stderr}"
        );
    };
    check(&[
        "verify",
        "--lower-assertions",
        "--expect-asserts",
        "1",
        file,
    ]);
    let store = dir.join("cache");
    for result in ["miss", "hit"] {
        let out = dir.join(format!("{result}.rtl"));
        let saved = out.to_str().unwrap();
        let (code, stdout, stderr) = run(&[
            "cache",
            "--dir",
            store.to_str().unwrap(),
            "--stats",
            "--synth",
            "--lower-assertions",
            "--output",
            saved,
            file,
        ]);
        assert_eq!(code, 0, "{stdout}{stderr}");
        assert!(
            stdout.contains(&format!("late: synthesise, {result}")),
            "{stdout}{stderr}"
        );
        check(&["verify", "--expect-asserts", "1", saved]);
    }
}

#[test]
fn vhdl_clocked_checks_sample_before_signal_updates_on_cache_hits_too() {
    let dir = scratch("verify_vhdl_edges");
    let source = dir.join("sampled.vhd");
    let store = dir.join("cache");
    let check = |args: &[&str]| {
        let (code, stdout, stderr) = run(args);
        assert_eq!(code, 1, "{args:?}: {stdout}{stderr}");
        assert!(
            stdout.contains("violated at frame 1"),
            "{args:?}: {stdout}{stderr}"
        );
    };
    for edge in ["rising_edge", "falling_edge"] {
        std::fs::write(
            &source,
            format!(
                r#"library ieee; use ieee.std_logic_1164.all;
               entity sampled is port(clk, en : in std_logic; o : out std_logic); end entity;
               architecture rtl of sampled is
                 signal q : std_logic := '0';
               begin
                 o <= q;
                 process(clk) begin
                   if {edge}(clk) then
                     if en = '1' then
                       q <= not q;
                       assert q = '0' report "expected zero";
                     end if;
                   end if;
                 end process;
               end architecture;"#
            ),
        )
        .unwrap();
        let file = source.to_str().unwrap();
        check(&[
            "verify",
            "--lower-assertions",
            "--expect-asserts",
            "1",
            file,
        ]);
        for result in ["miss", "hit"] {
            let out = dir.join(format!("{edge}-{result}.rtl"));
            let saved = out.to_str().unwrap();
            let (code, stdout, stderr) = run(&[
                "cache",
                "--dir",
                store.to_str().unwrap(),
                "--stats",
                "--synth",
                "--lower-assertions",
                "--output",
                saved,
                file,
            ]);
            assert_eq!(code, 0, "{stdout}{stderr}");
            assert!(
                stdout.contains(&format!("sampled: synthesise, {result}")),
                "{stdout}{stderr}"
            );
            check(&["verify", "--expect-asserts", "1", saved]);
        }
    }
}

#[test]
fn vhdl_reports_do_not_turn_into_false_assertions_in_the_cli_or_cache() {
    let dir = scratch("verify_report");
    let source = dir.join("status.vhd");
    std::fs::write(
        &source,
        "entity e is port (a : in bit); end entity;
         architecture rtl of e is begin
           process(all) begin
             report \"status\" severity error;
             assert a = a report \"real assertion\";
           end process;
         end architecture;",
    )
    .unwrap();
    let file = source.to_str().unwrap();
    let (code, stdout, stderr) = run(&[
        "verify",
        "--lower-assertions",
        "--expect-asserts",
        "1",
        file,
    ]);
    assert_eq!(code, 0, "{stdout}{stderr}");
    assert!(
        stdout.contains("PROVED") && stderr.contains("V0715"),
        "{stdout}{stderr}"
    );

    let output = dir.join("status.rtl");
    let output = output.to_str().unwrap();
    let store = dir.join("cache");
    let store = store.to_str().unwrap();
    // Warm the ordinary elaboration first. Reusing it would translate
    // the standalone report to a second, always-failing property.
    let (code, _, stderr) = run(&["cache", "--dir", store, file]);
    assert_eq!(code, 0, "{stderr}");
    for command in [
        vec!["synth", "--lower-assertions", "--output", output, file],
        vec![
            "cache",
            "--dir",
            store,
            "--synth",
            "--lower-assertions",
            "--output",
            output,
            file,
        ],
    ] {
        let (code, _, stderr) = run(&command);
        assert_eq!(code, 0, "{stderr}");
        assert!(stderr.contains("V0715"), "{stderr}");
        let (code, stdout, stderr) = run(&["verify", "--expect-asserts", "1", output]);
        assert_eq!(code, 0, "{stdout}{stderr}");
        assert!(stdout.contains("PROVED"), "{stdout}");
    }
}

#[test]
fn synth_compares_the_same_unknown_initial_bits_unless_asked_for_independent_choices() {
    let dir = scratch("verify_unknown_init");
    let file = dir.join("partial.v");
    std::fs::write(
        &file,
        "module partial(input clk, output y);
             reg [1:0] q;
             initial q = 2'b1x;
             always @(posedge clk) q <= 2'b00;
             assign y = q[1];
         endmodule",
    )
    .unwrap();
    let path = file.to_str().unwrap();
    let (code, _, stderr) = run(&["synth", "--verify", "--report", path]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stderr.contains("EQUIVALENT"), "{stderr}");

    let (code, _, stderr) = run(&["synth", "--verify", "--independent-init-x", path]);
    assert_eq!(code, 1, "{stderr}");
    assert!(
        stderr.contains("S0031") && stderr.contains("state q"),
        "{stderr}"
    );
    assert_eq!(run(&["synth", "--independent-init-x", path]).0, 2);
}

#[test]
fn verify_can_lower_immediate_assertions_in_the_inlined_source() {
    let dir = scratch("verify_source");
    let file = dir.join("check.sv");
    std::fs::write(
        &file,
        "module child(input a); always_comb assert (a); endmodule
         module parent(input a); child u(a); child v(a); endmodule",
    )
    .unwrap();
    let path = file.to_str().unwrap();
    let (code, stdout, stderr) = run(&[
        "verify",
        "--top",
        "parent",
        "--lower-assertions",
        "--expect-asserts",
        "2",
        path,
    ]);
    assert_eq!(code, 1, "{stdout}{stderr}");
    assert!(
        stdout.contains("FAIL") && !stderr.contains("expected exactly"),
        "{stdout}{stderr}"
    );
    assert!(
        stdout.contains("assert$1") && stdout.contains("assert$2"),
        "{stdout}"
    );

    // Timing information is lost during ordinary elaboration. The
    // verifier must request the same frontend checks as synthesis.
    std::fs::write(
        &file,
        "module m(input a); always_comb assert #0 (a); endmodule",
    )
    .unwrap();
    let (code, stdout, stderr) = run(&["verify", "--lower-assertions", path]);
    assert_eq!(code, 1, "{stdout}{stderr}");
    assert!(
        stderr.contains("V0013") && !stdout.contains("PROVED"),
        "{stdout}{stderr}"
    );
}

#[test]
fn verify_checks_an_immediate_assertion_after_opt_in_synthesis() {
    let dir = scratch("verify_immediate");
    let source = dir.join("imm.sv");
    let rtl = dir.join("imm.rtl");
    std::fs::write(
        &source,
        "module imm(input a); always_comb assert (a); endmodule\n",
    )
    .unwrap();
    let rtl = rtl.to_str().unwrap();
    let (code, _, stderr) = run(&[
        "synth",
        "--lower-assertions",
        "--output",
        rtl,
        source.to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "{stderr}");
    let (code, stdout, stderr) = run(&["verify", "--expect-asserts", "1", rtl]);
    assert_eq!(code, 1, "{stdout}{stderr}");
    assert!(
        stdout.contains("FAIL") && stdout.contains("assert$1"),
        "{stdout}{stderr}"
    );
}

#[test]
fn verify_can_require_assertions_or_an_exact_count() {
    let dir = scratch("verify_count");
    let file = dir.join("plain.v");
    std::fs::write(
        &file,
        "module plain(input a, output y); assign y=a; endmodule\n",
    )
    .unwrap();
    let plain = file.to_str().unwrap();
    let (code, stdout, stderr) = run(&["verify", plain]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("NO ASSERTS"), "{stdout}");
    let (code, _, stderr) = run(&["verify", "--require-asserts", plain]);
    assert_eq!(code, 1, "{stderr}");
    assert!(stderr.contains("found 0"), "{stderr}");
    assert_eq!(run(&["verify", "--expect-asserts", "0", plain]).0, 0);
    assert_eq!(run(&["verify", "--expect-asserts", "bad", plain]).0, 2);
    assert_eq!(
        run(&[
            "verify",
            "--expect-asserts",
            "0",
            "--require-asserts",
            plain
        ])
        .0,
        2
    );

    // A passing property can mask a missing one. The cover is a
    // separate check and must not make up the missing assertion.
    let design = "testdata/formal/cover3.rtl";
    let (code, stdout, stderr) = run(&["verify", "--expect-asserts", "2", design]);
    assert_eq!(code, 1, "{stderr}");
    assert!(!stdout.contains("PROVED"), "{stdout}");
    assert!(stderr.contains("found 1"), "{stderr}");
    assert_eq!(run(&["verify", "--expect-asserts", "1", design]).0, 0);
    assert_eq!(run(&["verify", "--require-asserts", design]).0, 0);
}

#[test]
fn verify_proves_a_good_design() {
    let (code, stdout, stderr) = run(&["verify", "--depth", "12", "testdata/formal/fifo_good.rtl"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("PROVED"), "{stdout}");
}

/// **A module with instances is checked inlined.** A miter of two 4-bit
/// counters, one gating its increment through `?:` and one adding the
/// enable, each an instance, asserting they agree:
///
/// ```verilog
/// count_mux u_mux (.clk(clk), .rst(rst), .en(en), .q(a));
/// count_add u_add (.clk(clk), .rst(rst), .en(en), .q(b));
/// (* keep, formal_assert *) wire same = a == b;
/// ```
///
/// The checker reads one module, and refused the instances (`F0006`,
/// "flatten the design first") with nothing on the command line to do it;
/// a miter of two versions of NewAE's FIFO stand-in needed it. Would catch
/// the instances refused again; would not catch the flattening itself
/// being wrong, which `ir::hier`'s own tests are for.
#[cfg(feature = "formal")]
#[test]
fn verify_inlines_a_module_with_instances() {
    let (code, stdout, stderr) = run(&["verify", "testdata/formal/cli/miter_instances.rtl"]);
    assert_eq!(code, 0, "{stdout}{stderr}");
    assert!(stdout.contains("PROVED"), "{stdout}");
}

#[test]
fn verify_refutes_a_bad_design_and_writes_a_trace() {
    let dir = scratch("verify_bad");
    let trace = dir.join("cex.vcd");
    let (code, stdout, stderr) = run(&[
        "verify",
        "--depth",
        "8",
        "--trace",
        trace.to_str().unwrap(),
        "testdata/formal/fifo_bad.rtl",
    ]);
    assert_eq!(code, 1, "{stderr}");
    assert!(stdout.contains("FAIL"), "{stdout}");

    let waves = std::fs::read_to_string(&trace).unwrap();
    assert!(waves.contains("$scope module fifo $end"), "{waves}");
}

/// `--place-*` must reach the placer for a 7-series bitstream, not only for
/// an ECP5 one. Until this test, the 7-series writer placed with the
/// defaults whatever it was given and said nothing, so a table of "nine
/// placement settings" in `docs/fpga-xray.md` was one placement built nine
/// times.
///
/// It catches a writer that ignores `--place-effort`: with the defaults
/// forced, both builds are byte-identical. It would not catch one that
/// honours that flag and drops another, since it changes only one.
///
/// Since 2026-12-12 it also pins that `--place-refine` reaches the placer:
/// the 7 series' default (`xray::PLACE_REFINE`) builds a different
/// bitstream from the anneal alone; and that `--place-displace` does: the
/// default, whose macros displace single cells (`xray::PLACE_DISPLACE`),
/// builds a different one from `--place-displace off`. That half would not
/// catch a displacement that is made and is worse; the placer's own
/// `a_macro_displaces_the_single_cells_in_its_way` pins the move.
#[test]
fn place_effort_changes_a_seven_series_placement() {
    let dir = scratch("place_effort_xc7");
    let build = |name: &str, extra: &[&str]| {
        let bit = dir.join(name);
        let mut args = vec![
            "fpga",
            // Untimed, as written: docs/fpga.md, "Timing-driven by default".
            "--no-timing-driven",
            "examples/basys3/blink.v",
            "--device",
            "xc7a35t-cpg236",
            "--constraints",
            "examples/basys3/blink.rcf",
            "--output-dir",
            dir.to_str().unwrap(),
            "--bitstream",
            bit.to_str().unwrap(),
        ];
        args.extend_from_slice(extra);
        let out = Command::new(env!("CARGO_BIN_EXE_reticle"))
            .args(&args)
            .env("RETICLE_OFFLINE", "1")
            .output()
            .expect("failed to run the reticle binary");
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        (out.status.code(), stderr, bit)
    };

    let (code, stderr, default_bit) = build("default.bit", &[]);
    if stderr.contains("needs a chip database") {
        eprintln!("skipped: needs a Project X-Ray database; run `reticle fetch prjxray-db`");
        return;
    }
    assert_eq!(code, Some(0), "{stderr}");
    let (code, stderr, anneal_bit) = build("anneal.bit", &["--place-refine", "anneal"]);
    assert_eq!(code, Some(0), "{stderr}");
    let (code, stderr, quick_bit) = build("effort1.bit", &["--place-effort", "1"]);
    assert_eq!(code, Some(0), "{stderr}");
    let (code, stderr, kept_bit) = build("kept.bit", &["--place-displace", "off"]);
    assert_eq!(code, Some(0), "{stderr}");

    let default_bytes = std::fs::read(default_bit).unwrap();
    let anneal_bytes = std::fs::read(anneal_bit).unwrap();
    let quick_bytes = std::fs::read(quick_bit).unwrap();
    assert_ne!(
        default_bytes, quick_bytes,
        "`--place-effort 1` built the same bitstream as the default effort"
    );
    assert_ne!(
        default_bytes, anneal_bytes,
        "`--place-refine anneal` built the same bitstream as the default refinement"
    );
    assert_ne!(
        default_bytes,
        std::fs::read(kept_bit).unwrap(),
        "`--place-displace off` built the same bitstream as the default"
    );
}

/// Every clock pin of `examples/basys3/ssd1306_console.v` arrives on the
/// global clock network, at the placement that once put fifteen of them on
/// general interconnect.
///
/// That design, at `--place-effort 3`, is where a clock routed through
/// `FAN_BOUNCE` chains of 80 to 103 hops gave a hold violation on a Basys 3:
/// the status line's shift register captured its neighbour's new value and
/// every character read some bits from the next nibble. With the router's
/// steering removed the build is refused, naming 15 clock pins; this
/// requires it to build and to report every pin on the network.
///
/// What it would catch: the steering lost (the build is refused) or the
/// refusal lost along with it (the count stops being "N of N"). What it
/// would not catch: skew *on* the network, which this flow does not model
/// — only a part shows that.
///
/// Ignored because it places and routes an 1800-cell design: about 80 s
/// from a release build and 450 s from a debug one. Run it with
/// `cargo test --release --all-features --test cli -- --include-ignored
/// ssd1306_console_is_clocked`.
#[test]
#[ignore = "places and routes an 1800-cell design; run with --release --include-ignored"]
fn ssd1306_console_is_clocked_entirely_on_the_global_network() {
    let dir = scratch("ssd1306_console_clocks");
    let bit = dir.join("ssd1306_console.bit");
    let out = Command::new(env!("CARGO_BIN_EXE_reticle"))
        .args([
            "fpga",
            "examples/basys3/ssd1306_console_pad.v",
            "examples/basys3/ssd1306_console.v",
            "ip/bus/spi_display_rx/rtl/spi_display_rx.v",
            "ip/util/cdc_sync/rtl/cdc_sync.v",
            "ip/video/ssd1306_slave/rtl/ssd1306_slave.v",
            "ip/bus/uart/rtl/uart.v",
            "ip/bus/uart/rtl/uart_baud_div.v",
            "ip/bus/uart/rtl/uart_rx.v",
            "ip/bus/uart/rtl/uart_tx.v",
            "--top",
            "ssd1306_console_pad",
            "--device",
            "xc7a35t-cpg236",
            "--constraints",
            "examples/basys3/ssd1306_console.rcf",
            "--place-effort",
            "3",
            // The anneal's placement this was found at.
            "--place-global",
            "auto",
            "--place-refine",
            "anneal",
            "--output-dir",
            dir.to_str().unwrap(),
            "--bitstream",
            bit.to_str().unwrap(),
        ])
        .env("RETICLE_OFFLINE", "1")
        .output()
        .expect("failed to run the reticle binary");
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    if stderr.contains("needs a chip database") {
        eprintln!("skipped: needs a Project X-Ray database; run `reticle fetch prjxray-db`");
        return;
    }
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    let line = stderr
        .lines()
        .find(|line| line.contains("clock pin(s) a global buffer drives arrived"))
        .unwrap_or_else(|| panic!("no clock-network line in:\n{stderr}"));
    let numbers: Vec<usize> = line
        .split_whitespace()
        .filter_map(|word| word.parse().ok())
        .collect();
    assert!(
        numbers.len() >= 2 && numbers[0] == numbers[1] && numbers[0] > 0,
        "not every clock pin was on the network: {line}"
    );
}

/// Runs one of `examples/basys3/`'s testbenches through `reticle sim` and
/// requires its PASS line.
#[cfg(feature = "sim")]
fn basys3_testbench(bench: &str, sources: &[&str]) {
    let mut args = vec!["sim", "--quiet", bench];
    args.extend_from_slice(sources);
    let (code, out, err) = run(&args);
    assert_eq!(code, 0, "{err}");
    assert!(
        out.lines().any(|line| line.starts_with("PASS:")),
        "`{bench}` did not pass:\n{out}\n{err}"
    );
}

#[cfg(feature = "sim")]
const UART: [&str; 4] = [
    "ip/bus/uart/rtl/uart.v",
    "ip/bus/uart/rtl/uart_baud_div.v",
    "ip/bus/uart/rtl/uart_rx.v",
    "ip/bus/uart/rtl/uart_tx.v",
];

/// The display console answers every request a host sends without waiting,
/// among the rest of what its testbench checks. Its burst of `?`, `?`, `g`,
/// `?` got 3 lines of 5 before the request queue, because the status flag
/// was cleared on every cycle the port was sending; that was found on a
/// Basys 3 at 2 Mbaud. About 6 s from a debug build.
///
/// It would not catch a queue that is too shallow for a longer burst — the
/// burst is four — nor anything about the part: the board found this, and
/// the board is where the sixteen-deep limit was measured.
#[cfg(feature = "sim")]
#[test]
fn the_ssd1306_console_testbench_passes() {
    let mut sources = vec![
        "examples/basys3/ssd1306_console.v",
        "ip/bus/spi_display_rx/rtl/spi_display_rx.v",
        "ip/util/cdc_sync/rtl/cdc_sync.v",
        "ip/video/ssd1306_slave/rtl/ssd1306_slave.v",
    ];
    sources.extend(UART);
    basys3_testbench("examples/basys3/ssd1306_console_tb.v", &sources);
}

/// A driver wired with no `dc`, all the way to the frame buffer: the pin is
/// left at `z`, and a command read as data or data read as a command would
/// change the pixels, the frame count or the unknown-command count. It says
/// nothing about whether a real driver's runs have the shape it declares.
#[cfg(feature = "sim")]
#[test]
fn the_ssd1306_console_works_with_no_dc_wire() {
    basys3_testbench(
        "examples/basys3/ssd1306_nodc_tb.v",
        &[
            "examples/basys3/ssd1306_console.v",
            "ip/bus/spi_display_rx/rtl/spi_display_rx.v",
            "ip/util/cdc_sync/rtl/cdc_sync.v",
            "ip/video/ssd1306_slave/rtl/ssd1306_slave.v",
        ],
    );
}

/// The device's own traffic, pins to frame buffer, with `dc` undriven and the
/// tag read from the commands. The prefix changes between frames, and pixels
/// and arguments include bytes that mean something as commands, so a misread
/// moves the dump or the counts. It would not catch a device whose traffic
/// differs from what the user reported.
#[cfg(feature = "sim")]
#[test]
fn the_ssd1306_console_decodes_the_device_with_no_dc_wire() {
    basys3_testbench(
        "examples/basys3/ssd1306_decode_tb.v",
        &[
            "examples/basys3/ssd1306_console.v",
            "ip/bus/spi_display_rx/rtl/spi_display_rx.v",
            "ip/util/cdc_sync/rtl/cdc_sync.v",
            "ip/video/ssd1306_dc_decode/rtl/ssd1306_dc_decode.v",
            "ip/video/ssd1306_slave/rtl/ssd1306_slave.v",
        ],
    );
}

/// The card terminal answers `k`, `s`, `k` sent back to back, in order,
/// and `W` sends a whole SESSION_START and a ticker after the card's status.
/// Before the request queue only the first came back, because both request
/// flags were cleared at the end of either one's line. About 30 s from a
/// debug build. Same limits as the display console's test.
#[cfg(feature = "sim")]
#[test]
fn the_iso7816_terminal_testbench_passes() {
    let mut sources = vec![
        "examples/basys3/iso7816_terminal.v",
        "ip/bus/iso7816_uart/rtl/iso7816_uart.v",
        "ip/bus/seph_mcu/rtl/seph_mcu.v",
        "ip/util/cdc_sync/rtl/cdc_sync.v",
    ];
    sources.extend(UART);
    basys3_testbench("examples/basys3/iso7816_terminal_tb.v", &sources);
}

/// Both halves on one port, as the board runs them: among the rest, a burst
/// of `k s ? k s ? g` sent without waiting must come back as eight whole
/// lines. It got four before the request queue. About 60 s from a debug
/// build.
#[cfg(feature = "sim")]
#[test]
fn the_iso_display_testbench_passes() {
    let mut sources = vec![
        "examples/basys3/iso_display.v",
        "examples/basys3/iso7816_terminal.v",
        "examples/basys3/ssd1306_console.v",
        "ip/bus/iso7816_uart/rtl/iso7816_uart.v",
        "ip/bus/seph_mcu/rtl/seph_mcu.v",
        "ip/bus/spi_display_rx/rtl/spi_display_rx.v",
        "ip/video/ssd1306_slave/rtl/ssd1306_slave.v",
        "ip/util/cdc_sync/rtl/cdc_sync.v",
    ];
    sources.extend(UART);
    basys3_testbench("examples/basys3/iso_display_tb.v", &sources);
}

/// A project's defines, its include directories and a macro one file
/// defines for the files after it: the three things a Vivado project
/// gives its Verilog that a bare file list does not. NewAE's
/// ChipWhisperer-Husky gateware needs all three — `userio.v` uses
/// `USERIO_CONFIG` from `registers.v` without including it.
///
/// Would catch: `--define` not reaching every file, an include directory
/// not searched, and macros reset between files (each file then reports
/// `undefined macro`). Would not catch: a define reaching only the
/// parser of `check` and not the elaboration of `synth`, which is why
/// the second half runs `synth` too.
#[test]
fn defines_include_dirs_and_macros_carry_across_files() {
    let dir = scratch("defines_carry");
    let inc = dir.join("inc");
    std::fs::create_dir_all(&inc).unwrap();
    std::fs::write(inc.join("width.vh"), "`define WIDTH 4\n").unwrap();
    std::fs::write(dir.join("regs.v"), "`define REG_ARM 4'd9\n").unwrap();
    std::fs::write(
        dir.join("top.v"),
        "`include \"width.vh\"\n\
         module top(output [`WIDTH-1:0] y);\n\
         `ifdef ARMED\n  assign y = `REG_ARM;\n`else\n  assign y = 0;\n`endif\n\
         endmodule\n",
    )
    .unwrap();
    let regs = dir.join("regs.v");
    let top = dir.join("top.v");
    let (regs, top, inc) = (
        regs.to_str().unwrap(),
        top.to_str().unwrap(),
        inc.to_str().unwrap(),
    );

    // Without the include directory the header is not found.
    let (code, _, stderr) = run(&["check", regs, top]);
    assert_eq!(code, 1, "{stderr}");
    assert!(stderr.contains("width.vh"), "{stderr}");

    let (code, _, stderr) = run(&["check", "--include-dir", inc, regs, top]);
    assert_eq!(code, 0, "{stderr}");

    // In the other order, `REG_ARM` is used before any file defines it.
    let (code, _, stderr) = run(&[
        "check",
        "--include-dir",
        inc,
        "--define",
        "ARMED",
        top,
        regs,
    ]);
    assert_eq!(code, 1, "{stderr}");
    assert!(stderr.contains("undefined macro `REG_ARM`"), "{stderr}");

    // A malformed define is a usage error, not a silently empty macro.
    let (code, _, _) = run(&["check", "--define", "=1", regs]);
    assert_eq!(code, 2);

    // And through elaboration: the constant the define selects is the
    // one that comes out.
    let out = dir.join("top.rtl");
    let (code, _, stderr) = run(&[
        "synth",
        "--include-dir",
        inc,
        "--define",
        "ARMED",
        "--output",
        out.to_str().unwrap(),
        regs,
        top,
    ]);
    assert_eq!(code, 0, "{stderr}");
    let netlist = std::fs::read_to_string(&out).unwrap();
    assert!(netlist.contains("assign %y = 4'd9"), "{netlist}");
}

/// `net[base +: width] = value` with `base` known only at run time — 78
/// such writes in NewAE's ChipWhisperer-Husky gateware were refused as
/// unsupported. Each line below is what IEEE 1364-2005 §5.2.1 says the
/// write leaves, worked out by hand: a descending vector, an ascending
/// one (where `a[8 +: 8]` is `a[8:15]`, the second byte from the top), a
/// range that does not start at zero, and three selections that are
/// partly out of range, whose in-range bits are written and the rest
/// dropped.
///
/// Would catch: the bits written in the wrong order on either kind of
/// range, `-:` taken as `+:`, an offset range ignored, and a partly
/// out-of-range write dropped whole or wrapped back into range.
///
/// The second half only checks that synthesis accepts the form in a
/// clocked process. It does not check the logic synthesis makes of it:
/// each bit is the variable bit-select write `q[i] <= ..` already used,
/// and `synth --verify` is inconclusive on the shifts that write
/// becomes, so it is not asked for here.
#[test]
fn a_part_select_with_a_variable_base_is_written_bit_by_bit() {
    let dir = scratch("indexed_part_lvalue");
    let tb = dir.join("tb.v");
    std::fs::write(
        &tb,
        "module tb;\n\
         reg [31:0] d; reg [0:31] a; reg [19:4] o; integer i;\n\
         initial begin\n\
         d = 0; a = 0; o = 0;\n\
         i = 8;  d[i +: 8] = 8'hA5;  $display(\"d1 %h\", d);\n\
         i = 15; d[i -: 4] = 4'hF;   $display(\"d2 %h\", d);\n\
         i = 28; d[i +: 8] = 8'hFF;  $display(\"d3 %h\", d);\n\
         i = 8;  a[i +: 8] = 8'hA5;  $display(\"a1 %h\", a);\n\
         i = 15; a[i -: 4] = 4'h9;   $display(\"a2 %h\", a);\n\
         i = 4;  o[i +: 4] = 4'hC;   $display(\"o1 %h\", o);\n\
         i = 2;  o[i +: 4] = 4'hF;   $display(\"o2 %h\", o);\n\
         i = -1; d[i +: 4] = 4'hF;   $display(\"d4 %h\", d);\n\
         end\n\
         endmodule\n",
    )
    .unwrap();
    let (code, stdout, stderr) = run(&["sim", tb.to_str().unwrap()]);
    assert_eq!(code, 0, "{stderr}");
    let want = [
        "d1 0000a500",
        "d2 0000f500",
        "d3 f000f500",
        "a1 00a50000",
        "a2 00a90000",
        "o1 000c",
        "o2 000f",
        "d4 f000f507",
    ];
    let got: Vec<&str> = stdout.lines().filter(|l| !l.starts_with("note")).collect();
    assert_eq!(got, want, "{stdout}");

    let reg = dir.join("reg.v");
    std::fs::write(
        &reg,
        "module r(input clk, input [2:0] sel, input [7:0] v, output reg [31:0] q);\n\
         always @(posedge clk) q[sel*4 +: 8] <= v;\n\
         endmodule\n",
    )
    .unwrap();
    let (code, _, stderr) = run(&["synth", reg.to_str().unwrap()]);
    assert_eq!(code, 0, "{stderr}");
}

/// A differential pair's ball may be one bit of a vector port, as the
/// ChipWhisperer-Husky's ADC lanes are (`ADC_DP[i]` from a `generate`
/// loop), but the second ball gets no buffer of its own and that is
/// decided per port: a vector only some of whose bits are second balls is
/// refused, naming it, rather than leaving its other bits unbuffered.
///
/// It would catch the check lost — the build would then succeed with
/// `n[1]` silently cut off from its pad. `tests/fpga_xray_io.rs` is what
/// checks that the pairs on vector bits build, against Vivado's bits.
#[cfg(feature = "fpga")]
#[test]
fn a_vector_only_partly_second_balls_is_refused() {
    let dir = scratch("partial_pair");
    let v = dir.join("pair.v");
    std::fs::write(
        &v,
        "module pair(input wire [1:0] p, input wire [1:0] n, output wire y);\n\
         \x20 wire d;\n\
         \x20 IBUFDS u (.I(p[0]), .IB(n[0]), .O(d));\n\
         \x20 assign y = d ^ p[1] ^ n[1];\n\
         endmodule\n",
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_reticle"))
        .args(["fpga", v.to_str().unwrap(), "--device", "xc7a35t-ftg256"])
        .arg("--output-dir")
        .arg(&dir)
        .output()
        .expect("failed to run the reticle binary");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_ne!(out.status.code(), Some(0), "{stderr}");
    assert!(
        stderr.contains("only 1 of the 2 bit(s) of `n` are the second ball"),
        "{stderr}"
    );
}

/// **`reticle fpga` writes nothing over a file it read.** With no
/// `--output-dir` the 7-series export is `<top>.v`, `.xdc` and `.tcl` in
/// the working directory, and a design whose source is `<top>.v` there
/// used to have it replaced by the flow's netlist. The run is refused,
/// naming the file, and the source is byte for byte what it was — named
/// as `top.v`, as `./top.v` and by its absolute path, since all three are
/// one file. A constraints file the nextpnr export would write over
/// (`<top>.pcf` on an iCE40) is refused the same way, and so is an option's
/// output naming an input (`--netlist top.v`), which is checked before
/// synthesis. The same design with `--output-dir` elsewhere still builds.
///
/// Would catch the check lost, or comparing names as written rather than
/// the files they resolve to (the absolute path would slip through). Would
/// not catch a hard link or a second mount of one file, which
/// canonicalising does not see, nor an output written by a code path that
/// bypasses the check: the export files and the option-named outputs are
/// what it covers, and a new writer has to be listed in
/// `fpga_named_outputs` to be.
#[cfg(feature = "fpga")]
#[test]
fn fpga_refuses_to_write_over_its_own_input() {
    let dir = scratch("fpga_clobber");
    let source = "module top(input wire a, input wire b, output wire y);\n\
                  \x20 assign y = a & b;\n\
                  endmodule\n";
    let v = dir.join("top.v");
    std::fs::write(&v, source).unwrap();
    let absolute = std::fs::canonicalize(&v).unwrap();
    let run_in = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_reticle"))
            .args(args)
            .current_dir(&dir)
            .output()
            .expect("failed to run the reticle binary");
        (
            out.status.code(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    };
    for name in ["top.v", "./top.v", absolute.to_str().unwrap()] {
        let (code, stderr) = run_in(&["fpga", name, "--top", "top", "--device", "xc7a35t-ftg256"]);
        assert_ne!(code, Some(0), "{name}: {stderr}");
        // The output is `.` joined to the export's name, so Windows
        // spells it `.\top.v`.
        let written = std::path::Path::new(".").join("top.v");
        assert!(
            stderr.contains(&format!("will not write `{}`", written.display())),
            "{name}: {stderr}"
        );
        assert!(stderr.contains("which this run read"), "{name}: {stderr}");
        assert!(stderr.contains("--output-dir"), "{name}: {stderr}");
        assert_eq!(std::fs::read_to_string(&v).unwrap(), source, "{name}");
        assert!(!dir.join("top.xdc").exists(), "{name}: wrote the rest");
    }

    // An option's own output, refused before synthesis.
    let (code, stderr) = run_in(&[
        "fpga",
        "top.v",
        "--device",
        "xc7a35t-ftg256",
        "--output-dir",
        "out",
        "--netlist",
        absolute.to_str().unwrap(),
    ]);
    assert_ne!(code, Some(0), "{stderr}");
    assert!(stderr.contains("which this run read"), "{stderr}");
    assert_eq!(std::fs::read_to_string(&v).unwrap(), source);

    // The nextpnr export's constraints file, given as an input.
    let pcf = "set_io a 1\nset_io b 2\nset_io y 3\n";
    std::fs::write(dir.join("top.pcf"), pcf).unwrap();
    let (code, stderr) = run_in(&[
        "fpga",
        "top.v",
        "--device",
        "ice40-hx1k-tq144",
        "--constraints",
        "top.pcf",
        "--output-dir",
        ".",
    ]);
    assert_ne!(code, Some(0), "{stderr}");
    let written = std::path::Path::new(".").join("top.pcf");
    assert!(
        stderr.contains(&format!("will not write `{}`", written.display())),
        "{stderr}"
    );
    assert_eq!(std::fs::read_to_string(dir.join("top.pcf")).unwrap(), pcf);
    assert!(!dir.join("top.json").exists(), "wrote the netlist anyway");

    // And with somewhere else to write, the run goes ahead.
    std::fs::create_dir_all(dir.join("out")).unwrap();
    let (code, stderr) = run_in(&[
        "fpga",
        "top.v",
        "--device",
        "xc7a35t-ftg256",
        "--output-dir",
        "out",
    ]);
    assert_eq!(code, Some(0), "{stderr}");
    assert!(dir.join("out/top.v").exists(), "{stderr}");
    assert_eq!(std::fs::read_to_string(&v).unwrap(), source);
}

/// The ChipWhisperer-Husky's FIFO Generator stand-ins do what their
/// header promises: order, `empty` and `full`, standard and fall-through
/// reads, the programmable thresholds, `overflow` and `underflow`, and a
/// crossing between two clocks. The testbench's own header says what it
/// would not catch. Its `prog_full` check found the stand-in a word late
/// in fall-through mode, which is why the word waiting on `dout` counts.
#[cfg(feature = "sim")]
#[test]
fn the_husky_fifo_stand_ins_pass_their_testbench() {
    basys3_testbench(
        "examples/husky/fifo_generator_tb.v",
        &["examples/husky/fifo_generator.v"],
    );
}

/// And with `PLUS` defined, the Husky Plus's depths, where three FIFOs
/// hold more than their depth so that a `prog_full` set past it can rise:
/// `usb_slow_fifo2`'s at 32782 never did, and on the part every capture of
/// more than its 32,769 words overflowed it. Checks each of the three is
/// `full` at exactly what it now holds and gives every word back in order
/// through the queue that holds the extra words; with a queue one word
/// shorter, or taking the memory's word ahead of a queued one, it fails.
/// And that they give a word every cycle, as NewAE's `slow_fifo_wrapper`
/// takes them, while every word taken stood two cycles in its bank's
/// register, which is what `husky.rcf`'s two-period paths into
/// `bank_stage` rely on; with the memory read every other cycle, every
/// bank loaded on each fetch, or `stage` taking a bank's word a cycle
/// sooner, it fails. The analyser's two-clock FIFO computes `full` from
/// registers and writes its memory a cycle late; with `full` a word early,
/// without the write's own choice of pointer, or the memory written at the
/// live pointer, it fails. It would not catch those paths being late,
/// which lost a word on the part, nor a two-clock `prog_full` a cycle off.
/// It would not catch a capacity that
/// differs from the core's, which is read from its thresholds, not
/// measured, nor a path into `bank_stage` later than two periods, which only
/// the build's timing and the part show.
#[cfg(feature = "sim")]
#[test]
fn the_husky_plus_fifo_stand_ins_pass_their_testbench() {
    let (code, out, err) = run(&[
        "sim",
        "--quiet",
        "--define",
        "PLUS",
        "examples/husky/fifo_generator_tb.v",
        "examples/husky/fifo_generator.v",
    ]);
    assert_eq!(code, 0, "{err}");
    assert!(
        out.lines().any(|line| line.starts_with("PASS:")),
        "the Husky Plus FIFO testbench did not pass:\n{out}\n{err}"
    );
}

/// **The two-clock stand-in's pointers cross from registers.** Reticle's
/// own crossing check on `fast_slower_fifo`, the one stand-in with two
/// clocks: no crossing it calls unsynchronised. The gray pointers used to
/// be exclusive-ors of the binary ones, sampled straight off the other
/// clock, which glitch; the check called that an error from the start, and
/// on the Husky Plus the fast FIFO overflowed and underflowed while every
/// simulation passed. Would catch combinational logic between the clocks
/// again; would not catch a gray code that is not one, which the check
/// says it cannot prove and warns about.
#[cfg(feature = "timing")]
#[test]
fn the_husky_fifo_stand_ins_pointers_cross_from_registers() {
    let (code, stdout, stderr) = run(&[
        "timing",
        "--cdc",
        "--top",
        "fast_slower_fifo",
        "examples/husky/fifo_generator.v",
    ]);
    let all = format!("{stdout}{stderr}");
    assert_eq!(code, 0, "{all}");
    assert!(all.contains("2-flop synchroniser"), "{all}");
    assert!(!all.contains("unsynchronised"), "{all}");
}

/// The largest of them, 72 x 16384, is 64 `RAMB18E1` in the 18-bit mode
/// whose top two bits are parity, with `--memories legacy`, which the Husky's
/// build passes: its FIFOs fit the part only that way. It is two banks of
/// 8192, each with its own registers (see `husky_fifo`'s `banked`), and each
/// bank eight segments of 1024 words, four blocks wide and one deep, so that
/// no multiplexer of the mapping's own chooses between blocks. Mapped as
/// Vivado maps, the default, each segment is two `RAMB36E1` in the 36-bit
/// mode instead, the same tiles. Would catch the parity modes lost, a
/// tie-break that put a segment in a data-only mode, the segments merged
/// back into one memory deeper than a block, or either mapping taking the
/// other's blocks; would not catch a segment's select register merged with
/// another's, which the mapped netlist's names show.
#[cfg(feature = "fpga")]
#[test]
fn the_husky_fifo_stand_in_fills_block_ram_through_the_parity_bits() {
    for (memories, blocks) in [
        ("legacy", "4 x RAMB18E1 in 18x1024 mode (4 wide, 1 deep)"),
        ("vivado", "2 x RAMB36E1 in 36x1024 mode (2 wide, 1 deep)"),
    ] {
        let dir = scratch(&format!("husky_fifo_bram_{memories}"));
        let out = Command::new(env!("CARGO_BIN_EXE_reticle"))
            .args([
                "fpga",
                "examples/husky/fifo_generator.v",
                "--top",
                "usb_slow_fifo2",
                "--device",
                "xc7a35t-ftg256",
                "--memories",
                memories,
                "--report",
                "--output-dir",
            ])
            .arg(&dir)
            .output()
            .expect("failed to run the reticle binary");
        let stderr = String::from_utf8_lossy(&out.stderr);
        for bank in 0..2 {
            for segment in 0..8 {
                let line = format!(
                    "u_fifo.banked.bank[{bank}].segment[{segment}].mem (1024x72) -> {blocks}"
                );
                assert!(stderr.contains(&line), "{memories}: {stderr}");
            }
        }
    }
}

/// `(a - b) + c` places, routes and decodes. Its difference stays in
/// lookup tables, so every lane `c` does not reach has a generate equal to
/// its propagate, and that propagate is a lookup table's output: the same
/// signal would have to be the slice's own table and arrive on its bypass
/// input at once. The placer refused every site for the chain — NewAE's
/// Husky FIFO's `rused` is this shape — until `legalise_carries` tied such
/// a generate to the zero it amounts to.
///
/// What it would not catch: that the sum is right on a part. The
/// identity is simulated exhaustively in `tests/fpga_carry.rs`
/// (`SubtractThenCarryIn`).
#[cfg(feature = "fpga")]
#[test]
fn a_carry_in_added_to_a_difference_places_and_routes() {
    let dir = scratch("carry_after_difference");
    let v = dir.join("v_source.v");
    std::fs::write(
        &v,
        "module v(input wire clk, input wire d, input wire c, output wire q);\n\
         \x20 reg [12:0] a, b; reg [12:0] y;\n\
         \x20 always @(posedge clk) begin a <= {a[11:0], d}; b <= {b[11:0], a[12]}; \
         y <= (a - b) + c; end\n\
         \x20 assign q = ^y;\n\
         endmodule\n",
    )
    .unwrap();
    let rcf = dir.join("v.rcf");
    std::fs::write(
        &rcf,
        "set_io -io_standard LVCMOS33 clk D4\nset_io -io_standard LVCMOS33 d L2\n\
         set_io -io_standard LVCMOS33 c B6\nset_io -io_standard LVCMOS33 q G1\n",
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_reticle"))
        .args(["fpga", v.to_str().unwrap(), "--device", "xc7a35t-ftg256"])
        .arg("--constraints")
        .arg(&rcf)
        .arg("--output-dir")
        .arg(&dir)
        .arg("--bitstream")
        .arg(dir.join("v.bit"))
        .env("RETICLE_OFFLINE", "1")
        .output()
        .expect("failed to run the reticle binary");
    let stderr = String::from_utf8_lossy(&out.stderr);
    if stderr.contains("needs a chip database") || stderr.contains("not in the cache") {
        eprintln!("skipped: needs a Project X-Ray database; run `reticle fetch prjxray-db`");
        return;
    }
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert!(stderr.contains(" 0 bit(s) unexplained"), "{stderr}");
}

/// A multiply becomes a bitstream on the ECP5, in lookup tables.
///
/// **It did not.** `--bitstream` turned DSP inference off only when the
/// family was `xc7`, and the ECP5 is the family with no DSP site at all:
/// `trellis/sites.rs` names no such bel and holds no table of its pins.
/// So a multiply narrow enough to fit the raw widths — `18 x 18` written
/// into eighteen bits — mapped to a `MULT18X18D`, the placer ignored it,
/// and the flow stopped at the driverless check with
///
/// ```text
/// error: nothing drives 18 signal(s) that something reads ... `p$ff$mul[0]`
/// is read by p$ff$ff0.DI[0] and nothing drives it
/// ```
///
/// which reads as a routing fault on a family whose unrouted inputs read
/// as a one, and is nothing of the kind: the multiplier was never built.
/// The guard is about the backend now and not about the family, because
/// no backend here placed a hard multiplier. The 7-series now does, so the guard is
/// "every family but that one", which still has the ECP5 in it.
///
/// What this would catch: that guard narrowing back to one family, and
/// the ECP5 flow growing a DSP site without the placer to go with it.
/// What it would not: anything about the netlist path, where the hard
/// block is still used on purpose for nextpnr — `18 x 18 -> MULT18X18D`
/// is what `--report` prints without `--bitstream`, and that is correct.
#[test]
fn a_multiply_becomes_an_ecp5_bitstream_in_lookup_tables() {
    let dir = scratch("ecp5_multiply_bitstream");
    let v = dir.join("m.v");
    // The operands come out of shift registers rather than off pins, so
    // the design needs three balls instead of thirty-seven and the test
    // is about the multiply and not about a pinout. `a * b` written into
    // eighteen bits is the one shape whose raw widths fit an 18x18
    // block, which is what made this reachable at all.
    std::fs::write(
        &v,
        "module m(input wire clk, input wire d, output wire q);\n\
         \x20 reg [17:0] a, b, p;\n\
         \x20 always @(posedge clk) begin\n\
         \x20   a <= {a[16:0], d}; b <= {b[16:0], a[17]}; p <= a * b;\n\
         \x20 end\n\
         \x20 assign q = ^p;\n\
         endmodule\n",
    )
    .unwrap();
    let rcf = dir.join("m.rcf");
    std::fs::write(
        &rcf,
        "set_io -io_standard LVCMOS33 clk A8\n\
         set_io -io_standard LVCMOS33 d L2\n\
         set_io -io_standard LVCMOS33 q G1\n",
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_reticle"))
        .args(["fpga", v.to_str().unwrap(), "--device", "ecp5-12f-CABGA256"])
        .arg("--constraints")
        .arg(&rcf)
        .arg("--output-dir")
        .arg(&dir)
        .arg("--bitstream")
        .arg(dir.join("m.bit"))
        .env("RETICLE_OFFLINE", "1")
        .output()
        .expect("failed to run the reticle binary");
    let stderr = String::from_utf8_lossy(&out.stderr);
    if stderr.contains("needs a chip database")
        || stderr.contains("not in the cache")
        || stderr.contains("no Project Trellis")
    {
        eprintln!("skipped: needs a Project Trellis database; run `reticle fetch prjtrellis-db`");
        return;
    }
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert!(stderr.contains(" 0 unexplained"), "{stderr}");
    // And it says what it did, so the lookup tables are a choice on the
    // record rather than a surprise.
    assert!(
        stderr.contains("keeps multiplies in lookup tables"),
        "the note about the hard multiplier is missing:\n{stderr}"
    );
}

/// A 72 x 4096 FIFO between two clocks — the ChipWhisperer-Husky's
/// `fast_slower_fifo` stand-in, sixteen block RAMs — builds to a bitstream.
/// It did not: the tie that holds a block RAM's reset at zero, made after
/// routing, found both of the interconnect tile's ground fans spent by the
/// router as hops, and a reset arrives on a `CTRL` wire, which has no
/// default of one to fall back on. The fans those ties need are now closed
/// to the router (`XrayFabric::block_ram_ground_fans`).
///
/// It would catch the reservation lost or naming the wrong fans, in this
/// placement; a placement that happens to leave the fans free would pass
/// either way, which is why this is a design that failed three runs out of
/// three before.
///
/// Ignored because it places and routes sixteen block RAMs and their
/// FIFO, and then eight: about ten seconds each from a release build. Run
/// it with `cargo test --release --all-features --test cli --
/// --include-ignored a_block_ram_fifo`.
#[cfg(feature = "fpga")]
#[test]
#[ignore = "places and routes sixteen block RAMs; run with --release --include-ignored"]
fn a_block_ram_fifo_ties_its_resets_with_the_router_kept_off_the_ground_fans() {
    let dir = scratch("bram_ground_fans");
    let v = dir.join("w.v");
    std::fs::write(
        &v,
        "module w(input wire clk, input wire clk2, input wire rst, input wire d, input wire wr, \
         input wire rd, output wire q, output wire e, output wire pe);\n\
         \x20 reg [71:0] sh;\n\
         \x20 always @(posedge clk) sh <= {sh[70:0], d};\n\
         \x20 wire [71:0] dout;\n\
         \x20 wire full, ov, un;\n\
         \x20 fast_slower_fifo u (.rst(rst), .wr_clk(clk), .rd_clk(clk2), .din(sh), .wr_en(wr), \
         .rd_en(rd), .dout(dout), .full(full), .empty(e), .prog_empty(pe), .overflow(ov), \
         .underflow(un));\n\
         \x20 assign q = ^dout ^ full ^ ov ^ un;\n\
         endmodule\n",
    )
    .unwrap();
    let rcf = dir.join("w.rcf");
    let pins = [
        ("clk", "D4"),
        ("clk2", "N12"),
        ("rst", "L3"),
        ("d", "L2"),
        ("wr", "B6"),
        ("rd", "G2"),
        ("q", "G1"),
        ("e", "E2"),
        ("pe", "A7"),
    ];
    let text: String = pins
        .iter()
        .map(|(port, pin)| format!("set_io -io_standard LVCMOS33 {port} {pin}\n"))
        .collect();
    std::fs::write(&rcf, text).unwrap();
    // With `--memories legacy` the FIFO is the sixteen `RAMB18E1` this was
    // written for; with the default, which maps memories as Vivado does,
    // eight `RAMB36E1`, whose ties close more wires (`TieWires::held`). This
    // asked for sixteen alone until the default changed, and then failed
    // for the count while the build was sound.
    for (mode, flags, blocks) in [
        ("legacy", &["--memories", "legacy"][..], 16),
        ("default", &[][..], 8),
    ] {
        let out_dir = dir.join(mode);
        std::fs::create_dir_all(&out_dir).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_reticle"))
            .args(["fpga"])
            .arg(&v)
            .arg("examples/husky/fifo_generator.v")
            .args(["--top", "w", "--device", "xc7a35t-ftg256", "--constraints"])
            .arg(&rcf)
            .args(flags)
            .arg("--output-dir")
            .arg(&out_dir)
            .arg("--bitstream")
            .arg(out_dir.join("w.bit"))
            .env("RETICLE_OFFLINE", "1")
            .output()
            .expect("failed to run the reticle binary");
        let stderr = String::from_utf8_lossy(&out.stderr);
        if stderr.contains("needs a chip database") || stderr.contains("not in the cache") {
            eprintln!("skipped: needs a Project X-Ray database; run `reticle fetch prjxray-db`");
            return;
        }
        assert_eq!(out.status.code(), Some(0), "{mode}: {stderr}");
        assert!(
            stderr.contains(&format!("{blocks} block RAM(s) configured")),
            "{mode}: {stderr}"
        );
        assert!(stderr.contains(" 0 bit(s) unexplained"), "{mode}: {stderr}");
    }
}

/// Small functions of shared inputs share lookup tables in a 7-series
/// bitstream: eight one- to three-input functions of a shift register go
/// into four `LUT6_2`s, every signal routes through their `O5` and `O6`,
/// and every set bit decodes. The packing is
/// `xray::pack_lut_pairs`; its truth tables are checked exhaustively
/// in its own unit test. Asked for with `--pair-tables all`: by default
/// only tables sharing two inputs or more pair, and these share one at most.
///
/// Would catch the second output having no way out of the slice (the
/// route fails) or its mux bit missing from the database (a bit left
/// unexplained). Would not catch `O5` reading the lower half on silicon,
/// which nothing here has measured.
#[cfg(feature = "fpga")]
#[test]
fn small_functions_share_lookup_tables_and_still_route() {
    let dir = scratch("lut_pairs");
    let v = dir.join("p_source.v");
    std::fs::write(
        &v,
        "module p(input wire clk, input wire d, output wire q);\n\
         \x20 reg [15:0] s;\n\
         \x20 always @(posedge clk) s <= {s[14:0], d};\n\
         \x20 wire [7:0] f = {s[0]^s[1], s[2]&s[3], s[4]|s[5], ~s[6], s[7]^s[8]^s[9], \
         s[10]&s[11]&s[12], s[13]|s[14], s[15]^s[0]};\n\
         \x20 reg [7:0] r;\n\
         \x20 always @(posedge clk) r <= f;\n\
         \x20 assign q = ^r;\n\
         endmodule\n",
    )
    .unwrap();
    let rcf = dir.join("p.rcf");
    std::fs::write(
        &rcf,
        "set_io -io_standard LVCMOS33 clk D4\nset_io -io_standard LVCMOS33 d L2\n\
         set_io -io_standard LVCMOS33 q G1\n",
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_reticle"))
        .args(["fpga", v.to_str().unwrap(), "--device", "xc7a35t-ftg256"])
        .args(["--pair-tables", "all"])
        .arg("--constraints")
        .arg(&rcf)
        .arg("--output-dir")
        .arg(&dir)
        .arg("--bitstream")
        .arg(dir.join("p.bit"))
        .env("RETICLE_OFFLINE", "1")
        .output()
        .expect("failed to run the reticle binary");
    let stderr = String::from_utf8_lossy(&out.stderr);
    if stderr.contains("needs a chip database") || stderr.contains("not in the cache") {
        eprintln!("skipped: needs a Project X-Ray database; run `reticle fetch prjxray-db`");
        return;
    }
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert!(
        stderr.contains("share a site with another (`LUT6_2`)"),
        "{stderr}"
    );
    assert!(!stderr.contains("saving 0 site(s)"), "{stderr}");
    assert!(stderr.contains(" 0 bit(s) unexplained"), "{stderr}");
}

/// **Under the fitted delay model a design with room to spare pairs no
/// lookup tables but a carry lane's own two; under the legacy model it
/// pairs as before.** Given two halves of a pair as two cells, Vivado puts
/// each beside the flip-flop it feeds, and a pair whose flip-flops cannot
/// share its slice sends one output out of it: `sad`'s ADC clock was 0.6 ns
/// of wire and setup slower on its latest path for it
/// (`docs/fpga-vivado-parity.md`, "The ADC clocks, placed"). Here eight
/// functions of two registers each, which share both their inputs in twos,
/// under a chain of tables long enough that the longest-chain rule
/// (`xray::SPARE_DEEP_PERCENT`) leaves them to pair.
///
/// Would catch the fitted model pairing them (the budget not applied) and the
/// legacy model losing its pairs, which the ChipWhisperer-Husky's bitstreams
/// are built with; would not catch a dense design left unpaired past its
/// sites, which no design here is big enough to be.
#[cfg(feature = "fpga")]
#[test]
fn the_fitted_model_pairs_tables_only_when_the_design_needs_it() {
    let dir = scratch("lut_pairs_needed");
    // Not `p.v`: the export writes that into `dir`, and until the flow
    // refused to write over its input, the second model's run here read
    // the netlist the first one had left in place of this source.
    let v = dir.join("p_source.v");
    let deep = (1..31).fold("s[0]".to_owned(), |acc, i| {
        let op = ["&", "^", "|"][i % 3];
        format!("({acc} {op} s[{i}])")
    });
    std::fs::write(
        &v,
        format!(
            "module p(input wire clk, input wire d, output wire q, output wire z);\n\
             \x20 reg [31:0] s;\n\
             \x20 always @(posedge clk) s <= {{s[30:0], d}};\n\
             \x20 wire [7:0] f = {{s[0]&s[1], s[0]^s[1], s[2]|s[3], s[2]&s[3], \
             s[4]^s[5], s[4]|s[5], s[6]&s[7], s[6]^s[7]}};\n\
             \x20 reg [7:0] r;\n\
             \x20 reg y;\n\
             \x20 always @(posedge clk) begin r <= f; y <= {deep}; end\n\
             \x20 assign q = ^r;\n\
             \x20 assign z = y;\n\
             endmodule\n"
        ),
    )
    .unwrap();
    let rcf = dir.join("p.rcf");
    std::fs::write(
        &rcf,
        "create_clock -name clk -period 4.0 clk\n\
         set_io -io_standard LVCMOS33 clk D4\nset_io -io_standard LVCMOS33 d L2\n\
         set_io -io_standard LVCMOS33 q G1\nset_io -io_standard LVCMOS33 z G2\n",
    )
    .unwrap();
    let saved = |model: &str| -> Option<String> {
        let out = Command::new(env!("CARGO_BIN_EXE_reticle"))
            .args(["fpga", v.to_str().unwrap(), "--device", "xc7a35t-ftg256"])
            .args(["--delay-model", model, "--timing-driven"])
            .arg("--constraints")
            .arg(&rcf)
            .arg("--output-dir")
            .arg(&dir)
            .arg("--bitstream")
            .arg(dir.join(format!("p_{model}.bit")))
            .env("RETICLE_OFFLINE", "1")
            .output()
            .expect("failed to run the reticle binary");
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        if stderr.contains("needs a chip database") || stderr.contains("not in the cache") {
            eprintln!("skipped: needs a Project X-Ray database; run `reticle fetch prjxray-db`");
            return None;
        }
        assert_eq!(out.status.code(), Some(0), "{model}: {stderr}");
        assert!(
            stderr.contains(" 0 bit(s) unexplained"),
            "{model}: {stderr}"
        );
        let line = stderr
            .lines()
            .find(|l| l.contains("share a site with another"))
            .unwrap_or_else(|| panic!("{model}: no pairing line in\n{stderr}"))
            .to_owned();
        Some(line)
    };
    let Some(fitted) = saved("vivado") else {
        return;
    };
    let Some(legacy) = saved("legacy") else {
        return;
    };
    assert!(fitted.contains("saving 0 site(s)"), "{fitted}");
    assert!(!legacy.contains("saving 0 site(s)"), "{legacy}");
}

/// `--top` names a module before `--param` specialises it: elaboration
/// names the result after the values (`inv$W_4`), and the commands that
/// looked `--top` up again afterwards by its own name found nothing and
/// said `no module named `inv``. Every command that takes `--top` went
/// through one lookup that missed; `synth` and `verify` stand for them.
#[test]
fn top_names_a_module_that_a_parameter_specialises() {
    let dir = scratch("top_with_param");
    let v = dir.join("inv.v");
    std::fs::write(
        &v,
        "module inv #(parameter W = 2) (input [W-1:0] a, output [W-1:0] y);\n\
         assign y = ~a;\nendmodule\n",
    )
    .unwrap();
    let v = v.to_str().unwrap();
    let (code, stdout, stderr) = run(&["synth", "--top", "inv", "--param", "W=4", v]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("net %a u4 wire"), "{stdout}");
    let (code, _, stderr) = run(&["verify", "--top", "inv", "--param", "W=4", v]);
    assert!(!stderr.contains("no module named"), "{stderr}");
    assert_ne!(code, 2, "{stderr}");
    // A name that is only a prefix of the top is still not the top.
    let (code, _, stderr) = run(&["synth", "--top", "in", "--param", "W=4", v]);
    assert_ne!(code, 0, "{stderr}");
    assert!(stderr.contains("no module named `in`"), "{stderr}");
}
