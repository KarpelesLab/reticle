//! angrylion-rdp-plus, run as a black box: a second reading of the RDP.
//!
//! `tools/n64_angrylion_fetch.sh` fetches the renderer into the per-user
//! cache and builds `tools/n64_angrylion_harness.c` against it; this
//! hands that program RDRAM and a list, and reads RDRAM back. Nothing of
//! the renderer is in this repository, and none of its implementation was
//! read for this: only its public header (`docs/n64.md` §8.3).
//!
//! It is **not a console**. Where it and the model agree, two readings
//! agree; where they differ, something else has to say which is right.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

/// The commit `tools/n64_angrylion_fetch.sh` fetches.
pub const COMMIT: &str = "9c8b9ed3e7d7f00dff8bc872ccdd3fba1a3673fc";

/// The built harness, or `None` with the reason printed:
/// `RETICLE_ANGRYLION` if it names one, else the cache's.
pub fn harness() -> Option<PathBuf> {
    let path = match std::env::var_os("RETICLE_ANGRYLION") {
        Some(p) => PathBuf::from(p),
        None => std::env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME")
                    .or_else(|| std::env::var_os("USERPROFILE"))
                    .map(|home| PathBuf::from(home).join(".cache"))
            })?
            .join("reticle/angrylion-rdp-plus")
            .join(COMMIT)
            .join("alp-harness"),
    };
    if path.is_file() {
        Some(path)
    } else {
        println!(
            "skipping: {} is not there; tools/n64_angrylion_fetch.sh builds it, \
             or RETICLE_ANGRYLION names one",
            path.display()
        );
        None
    }
}

/// Runs lists through the harness: RDRAM is zero but for `segments`,
/// each `(address, bytes)`; each run writes DP_START and DP_END; the
/// bytes of `out` (address, length) are returned.
///
/// The renderer's combiner has no inputs selected until a
/// SET_COMBINE_MODE arrives, and reads through a null pointer if asked to
/// draw before one; the model starts from a combine word of zero. So the
/// caller's first run should set one, as every list here that draws does
/// before it draws — or the caller sends one.
pub fn run(
    harness: &Path,
    segments: &[(u32, &[u8])],
    runs: &[(u32, u32)],
    out: (u32, u32),
) -> Vec<u8> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mut input = b"RDPW".to_vec();
    input.extend((segments.len() as u32).to_be_bytes());
    for (addr, bytes) in segments {
        input.extend(addr.to_be_bytes());
        input.extend((bytes.len() as u32).to_be_bytes());
        input.extend(*bytes);
    }
    input.extend((runs.len() as u32).to_be_bytes());
    for (start, end) in runs {
        input.extend(start.to_be_bytes());
        input.extend(end.to_be_bytes());
    }
    input.extend(out.0.to_be_bytes());
    input.extend(out.1.to_be_bytes());
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir();
    let tag = format!("reticle-alp-{}-{n}", std::process::id());
    let inp = dir.join(format!("{tag}.in"));
    let outp = dir.join(format!("{tag}.out"));
    std::fs::write(&inp, &input).expect("the harness's input");
    let status = Command::new(harness)
        .arg(&inp)
        .arg(&outp)
        .status()
        .expect("the harness runs");
    let got = std::fs::read(&outp);
    let _ = std::fs::remove_file(&inp);
    let _ = std::fs::remove_file(&outp);
    assert!(status.success(), "the harness ended {status}");
    got.expect("the harness's output")
}

/// A list as big-endian bytes.
pub fn bytes(list: &[u64]) -> Vec<u8> {
    list.iter().flat_map(|w| w.to_be_bytes()).collect()
}
