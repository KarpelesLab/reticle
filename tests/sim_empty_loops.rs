//! A loop with an empty body, in the event simulator.
//!
//! `for (i = 0; i < 4; i = i + 1) begin end` must leave `i` at 4: the
//! step and the condition run whether or not the body has statements.
//! The event simulator used to drop any pushed frame whose block was
//! empty, which for a loop dropped the loop itself after its initialiser
//! (`i` stayed 0). The compiled engine got it right, so
//! `tests/rv64_soc.rs`'s two-engine comparison failed on a reset branch
//! that `h264_tokin` had emptied.
//!
//! Would catch an empty `for` body that skips its step, either form of
//! empty body (`begin end` and `;`), in an `always` and an `initial`.
//! Would not catch a `while` whose empty body is skipped when its
//! condition is true — that loop never ends, so it is not in the
//! testbench; nor anything about the compiled engine, which
//! `tests/sim_compiled.rs` holds to this one.

#![cfg(all(feature = "cli", feature = "verilog", feature = "sim"))]

use std::process::Command;

#[test]
fn a_loop_with_an_empty_body_still_steps() {
    let tb = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/testdata/sim/empty_loop_bodies.v"
    );
    if !std::path::Path::new(tb).is_file() {
        eprintln!("skipped: `testdata/` is not in the published crate");
        return;
    }
    let out = Command::new(env!("CARGO_BIN_EXE_reticle"))
        .args(["sim", "--quiet", "--top", "tb", tb])
        .output()
        .expect("the reticle binary runs");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert_eq!(stdout.trim(), "i=4 j=11 k=0 n=6", "{stderr}");
}
