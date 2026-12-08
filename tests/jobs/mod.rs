//! How many of its own jobs a test runs at once.
//!
//! Several tests build dozens of designs, each `reticle fpga` loading a
//! fabric database, or run a simulator per design. They used to start one
//! thread (and so one child process) per design, or one per core: under
//! `cargo test`'s own threads that is hundreds of processes on a large
//! machine, and the machine these run on is shared. Every such test goes
//! through [`map`] instead, which runs at most [`limit`] at a time.

// Each test binary uses what it needs of this.
#![allow(dead_code)]
#![allow(unreachable_pub)]

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

/// The most jobs one test runs at once: `RETICLE_TEST_JOBS` if it is set
/// to a positive number, else four, and never more than the machine's
/// cores.
pub fn limit() -> usize {
    let cores = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
    let asked = std::env::var("RETICLE_TEST_JOBS")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(4);
    asked.min(cores)
}

/// `f` over every item, at most [`limit`] at a time, the results in the
/// items' order. A panic in `f` is a panic here, as a joined thread's was.
pub fn map<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let done: Mutex<Vec<Option<R>>> = Mutex::new(items.iter().map(|_| None).collect());
    let workers = limit().min(items.len());
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(item) = items.get(i) else { break };
                    let r = f(item);
                    done.lock().unwrap()[i] = Some(r);
                }
            });
        }
    });
    done.into_inner()
        .unwrap()
        .into_iter()
        .map(|r| r.expect("every item was run"))
        .collect()
}
