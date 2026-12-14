//! Exercise the N64 CPU's L2 at both RDRAM command ports. A model grants
//! commands after a stall, answers reads with gaps and records writes at
//! grant. A read sees a snapshot taken at its own grant, even if another
//! client's write arrives before its last beat. The next read must see the
//! new data. These tests check command traffic as well as every CPU beat.
//! The arbiter, data path for stores and console wiring are outside this
//! bench.

#![cfg(all(feature = "verilog", feature = "sim"))]

mod n64_asm;
mod n64_bench;
mod sdram_model;

use std::collections::BTreeMap;
use std::sync::OnceLock;

use n64_bench::{cast, elaborate_top, file, root};
use reticle::ir::Design;
use reticle::logic::Logic;
use reticle::sim::compiled::{CompileOptions, CompiledSim};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Access {
    Hit,
    Miss,
    Bypass,
    Store,
}
use Access::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Conflict {
    None,
    Lookup,
    Stalled,
    AfterGrant,
    Beat(usize),
    Crossing,
    OtherWay,
}

struct Bench {
    sim: CompiledSim<'static>,
    // RDRAM port addresses count 16-bit words.
    words: BTreeMap<u32, u32>,
    write_busy: u32,
    hits: u32,
    misses: u32,
}

impl Bench {
    fn new() -> Option<Self> {
        Self::with_expansion(true)
    }

    fn with_expansion(expansion: bool) -> Option<Self> {
        if !root().join("examples/n64/reticle.proj").is_file() {
            println!("skipping: examples/n64 is not in this copy of the crate");
            return None;
        }
        static EXPANDED: OnceLock<Design> = OnceLock::new();
        static BASE: OnceLock<Design> = OnceLock::new();
        let build = |params: &[(&str, String)]| {
            elaborate_top(&[file("examples/n64/rtl/n64_l2.v")], "n64_l2", params)
        };
        let design = if expansion {
            EXPANDED.get_or_init(|| build(&[]))
        } else {
            BASE.get_or_init(|| build(&[("EXPANSION", "0".into())]))
        };
        let sim = CompiledSim::new(
            design,
            CompileOptions {
                zero_init: true,
                ..CompileOptions::default()
            },
        )
        .unwrap_or_else(|problems| panic!("{problems:?}"));
        let mut b = Self {
            sim,
            words: BTreeMap::new(),
            write_busy: 0,
            hits: 0,
            misses: 0,
        };
        b.reset();
        Some(b)
    }

    fn reset(&mut self) {
        self.set("rst_n", 0);
        self.sim.step();
        self.sim.step();
        self.set("rst_n", 1);
    }

    fn get(&mut self, name: &str) -> u32 {
        let net = self.sim.net(&format!("n64_l2.{name}")).unwrap();
        cast(
            self.sim
                .get(net)
                .to_u64()
                .unwrap_or_else(|| panic!("unknown {name}")),
        )
    }

    fn set(&mut self, name: &str, value: u32) {
        let net = self.sim.net(&format!("n64_l2.{name}")).unwrap();
        let width = self.sim.get(net).width();
        self.sim.set(net, Logic::from_u64(u64::from(value), width));
    }

    fn clock(&mut self) {
        self.hits += self.get("hit");
        self.misses += self.get("miss");
        self.sim.step();
        if self.get("snoop_valid") != 0 {
            self.set("snoop_valid", 0);
            self.set("snoop_addr", 0x3f_ffff);
            self.set("snoop_len", 0);
        }
        self.write_busy = self.write_busy.saturating_sub(1);
    }

    fn word(&self, addr: u32) -> u32 {
        self.words
            .get(&addr)
            .copied()
            .unwrap_or(addr.wrapping_mul(0x9e37_79b1) >> 16)
    }

    fn snoop(&mut self, addr: u32, n: u32) {
        // A write occupies at least its command and data clocks before
        // another registered grant can arrive.
        assert_eq!(addr >> 9, (addr + n - 1) >> 9, "write crosses a row");
        assert_eq!(self.write_busy, 0);
        self.write_busy = n + 2;
        self.set("snoop_valid", 1);
        self.set("snoop_addr", addr);
        self.set("snoop_len", n - 1);
        for a in addr..addr + n {
            self.words.insert(a, (self.word(a) + 0x125) & 0xffff);
        }
    }

    fn idle(&mut self, clocks: u32) {
        for _ in 0..clocks {
            for signal in ["rd_valid", "rd_pair", "m_cmd_valid", "hit", "miss"] {
                assert_eq!(self.get(signal), 0, "{signal} while idle");
            }
            self.clock();
        }
    }

    // The CPU can hand a cacheable request off before the memory grant.
    // Release the address immediately so a stalled miss must remember it.
    fn request(&mut self, addr: u32, n: u32, kind: Access, conflict: Conflict) {
        self.hits = 0;
        self.misses = 0;
        self.set("cmd_valid", 1);
        self.set("cmd_addr", addr);
        self.set("cmd_len", n - 1);
        self.set("cmd_we", u32::from(kind == Store));
        let mut pending = true;
        let mut stalled = 0;
        let delay = if conflict == Conflict::Stalled {
            6
        } else {
            1 + (addr ^ n) % 9
        };
        for age in 0..1200 {
            let grant = stalled >= delay && self.write_busy == 0;
            self.set("m_cmd_ready", u32::from(grant));
            if (conflict == Conflict::Lookup && age == 0)
                || (conflict == Conflict::Stalled && stalled == 2)
            {
                self.snoop(addr + n - 1, 1);
            } else if grant && kind == Store {
                // The CPU's writes are on the same snoop bus as DMA.
                self.snoop(addr, n);
            }
            if self.get("m_cmd_valid") != 0 {
                assert_ne!(kind, Hit, "hit went to memory at {addr:#x}/{n}");
                assert_eq!(self.get("m_cmd_addr"), addr);
                assert_eq!(self.get("m_cmd_len"), n - 1);
                assert_eq!(self.get("m_cmd_we"), u32::from(kind == Store));
                stalled += 1;
            } else {
                assert_eq!(stalled, 0, "dropped a stalled command");
            }
            assert_eq!(self.get("rd_valid"), 0, "CPU beat before grant");
            let ready = pending && self.get("cmd_ready") != 0;
            if matches!(kind, Store | Bypass) {
                assert_eq!(ready, grant, "{kind:?} grant at {addr:#x}/{n}");
            }
            self.clock();
            if ready {
                pending = false;
                self.set("cmd_valid", 0);
                self.set("cmd_addr", !addr & 0x3f_ffff);
                self.set("cmd_len", 0);
                self.set("cmd_we", 0);
            }
            if grant || (kind == Hit && ready) {
                assert!(!pending, "memory accepted before CPU hand-off");
                self.set("m_cmd_ready", 0);
                return;
            }
        }
        panic!("{kind:?} never granted at {addr:#x}/{n}");
    }

    // Write the first word on a selected beat of a fill or a local hit.
    fn response(&mut self, addr: u32, n: u32, kind: Access, conflict: Conflict) {
        let line: Vec<_> = (addr..addr + n).map(|a| self.word(a)).collect();
        let mut sent = 0;
        let mut got = 0;
        for cycle in 0..64 {
            // Groups of three leave gaps both within and between pairs.
            let valid = kind != Hit && sent < line.len() && cycle >= 3 && cycle % 4 != 2;
            if valid {
                self.set("m_rd_valid", 1);
                self.set("m_rd_data", line[sent]);
                self.set("m_rd_last", u32::from(sent + 1 == line.len()));
            }
            let cpu = self.get("rd_valid") != 0;
            if (cycle == 0 && conflict == Conflict::AfterGrant)
                || (kind == Hit && cpu && conflict == Conflict::Beat(got))
                || (valid && conflict == Conflict::Beat(sent))
            {
                self.snoop(addr, 1);
            } else if valid && sent + 1 == line.len() {
                match conflict {
                    // The new line is the last of three D lines touched.
                    Conflict::Crossing => self.snoop(addr - 9, 16),
                    Conflict::OtherWay => self.snoop(addr ^ 0x20_0000, 1),
                    _ => {}
                }
            }
            assert_eq!(self.get("rd_valid") != 0, cpu);
            // Clock zero after acceptance is the tag comparison. A hit
            // must then return one 32-bit word per clock. Memory reads
            // retain the original 16-bit beat timing, including stalls.
            assert_eq!(cpu, if kind == Hit { cycle > 0 } else { valid });
            assert_eq!(self.get("rd_pair"), u32::from(cpu && kind == Hit));
            assert_eq!(self.get("m_cmd_valid"), 0, "extra downstream command");
            sent += usize::from(valid);
            if cpu {
                assert!(kind == Hit || got < sent, "CPU beat before memory");
                assert_eq!(
                    self.get("rd_data"),
                    line[got],
                    "{kind:?} at {addr:#x}/{n}, beat {got}"
                );
                got += 1;
                if kind == Hit {
                    assert_eq!(
                        self.get("rd_lo"),
                        line[got],
                        "hit at {addr:#x}/{n}, beat {got}"
                    );
                    got += 1;
                }
                assert_eq!(self.get("rd_last"), u32::from(got == line.len()));
            }
            self.clock();
            self.set("m_rd_valid", 0);
            self.set("m_rd_last", 0);
            self.set("m_rd_data", 0xdead);
            if got == line.len() {
                return;
            }
        }
        panic!("{kind:?} stopped at word {got} of {n} from {addr:#x}");
    }

    fn transfer(&mut self, addr: u32, n: u32, kind: Access, conflict: Conflict) {
        assert_eq!(addr >> 9, (addr + n - 1) >> 9, "request crosses a row");
        self.request(addr, n, kind, conflict);
        if kind == Store {
            self.idle(n);
        } else {
            self.response(addr, n, kind, conflict);
        }
        assert_eq!(self.hits, u32::from(kind == Hit), "{kind:?} hits");
        assert_eq!(self.misses, u32::from(kind == Miss), "{kind:?} misses");
    }

    fn access(&mut self, addr: u32, n: u32, kind: Access) {
        self.transfer(addr, n, kind, Conflict::None);
    }
}

#[test]
fn both_ways_use_physical_tags_and_replace_the_least_recently_used_line() {
    let Some(mut b) = Bench::new() else { return };
    for n in [8, 16] {
        let a = 0x40_0000 - n; // last set, up to the last word of RDRAM
        let second = a ^ 0x20_0000;
        let third = a ^ (1024 * n);
        b.access(a, n, Miss);
        b.access(second, n, Miss);
        b.access(a, n, Hit);
        b.access(third, n, Miss);
        b.access(a, n, Hit);
        b.access(third, n, Hit);
        b.access(second, n, Miss);
        b.access(third, n, Hit);
        b.access(a, n, Miss);
    }
    // The two sizes overlap in memory and occupy independent banks.
    b.access(0x3f_fff8, 8, Hit);
    b.access(0x3f_fff0, 16, Hit);
    b.idle(8);
}

#[test]
fn a_warm_reset_clears_both_ways_before_the_next_read() {
    let Some(mut b) = Bench::new() else { return };
    for _ in 0..2 {
        for n in [8, 16] {
            for a in [0, 0x20_0000, 0x40_0000 - n, 0x20_0000 - n] {
                b.access(a, n, Miss);
                b.access(a, n, Hit);
            }
        }
        b.reset();
    }
}

#[test]
fn uncached_reads_and_all_stores_go_through_once_and_never_allocate() {
    let Some(mut b) = Bench::new() else { return };
    let a = 0x1e0;
    b.access(a, 2, Bypass);
    b.access(a + 2, 8, Bypass);
    b.access(a + 8, 16, Bypass);
    b.access(a, 8, Miss);
    b.access(a, 16, Miss);
    for n in 1..=16 {
        if n != 8 && n != 16 {
            b.access(a, n, Bypass);
        }
    }
    b.access(a, 8, Hit);
    b.access(a, 16, Hit);
    // A store to part of a line must evict that line on both sides.
    for (start, words) in [(a + 7, 1), (a + 2, 2), (a, 8), (a, 16)] {
        b.access(start, words, Store);
        b.access(a, 8, Miss);
        b.access(a, 16, Miss);
        b.access(a, 8, Hit);
        b.access(a, 16, Hit);
    }
    b.idle(8);
}

#[test]
fn an_unaligned_write_can_invalidate_three_data_and_two_instruction_lines() {
    let Some(mut b) = Bench::new() else { return };
    let a = 0x18_000;
    let lines = [(a, 8), (a + 8, 8), (a + 16, 8), (a, 16), (a + 16, 16)];
    for (start, n) in lines {
        b.access(start, n, Miss);
        b.access(start ^ 0x20_0000, n, Miss);
    }
    b.snoop(a + 7, 16);
    b.idle(1);
    for (start, n) in lines {
        b.access(start, n, Miss);
        b.access(start, n, Hit);
        b.access(start ^ 0x20_0000, n, Hit);
    }
}

#[test]
fn snoops_during_lookup_and_under_backpressure_return_the_new_words() {
    let Some(mut b) = Bench::new() else { return };
    for n in [8, 16] {
        let a = n * 123;
        b.transfer(a, n, Miss, Conflict::Stalled);
        b.access(a, n, Hit);
        b.transfer(a, n, Miss, Conflict::Lookup);
        b.access(a, n, Hit);
    }
}

#[test]
fn snoops_on_every_beat_retire_the_old_read_but_never_cache_stale_words() {
    let Some(mut b) = Bench::new() else { return };
    for n in [8, 16] {
        b.transfer(0x1000, n, Miss, Conflict::AfterGrant);
        b.access(0x1000, n, Miss);
        b.transfer(0x1000, n, Hit, Conflict::AfterGrant);
        b.access(0x1000, n, Miss);
        for beat in 0..n {
            let a = n * beat;
            let conflict = Conflict::Beat(cast(u64::from(beat)));
            b.transfer(a, n, Miss, conflict);
            b.access(a, n, Miss);
            // A local beat now returns two adjacent halfwords together.
            if beat % 2 == 0 {
                b.transfer(a, n, Hit, conflict);
                b.access(a, n, Miss);
            }
            b.access(a, n, Hit);
        }
    }
    b.idle(8);
}

#[test]
fn absent_memory_reaches_ri_on_every_line_read_without_the_expansion_pak() {
    let Some(mut b) = Bench::with_expansion(false) else {
        return;
    };
    for n in [8, 16] {
        b.access(0, n, Miss);
        b.access(0x20_0000 - n, n, Miss);
        for a in [0x20_0000, 0x40_0000 - n] {
            // The arbiter returns zeros and sets RI_ERROR.Ack. Software
            // can clear that bit between two identical reads.
            for word in a..a + n {
                b.words.insert(word, 0);
            }
            b.access(a, n, Bypass);
            b.access(a, n, Bypass);
        }
        b.access(0, n, Hit);
        b.access(0x20_0000 - n, n, Hit);
    }
}

#[test]
fn a_poisoned_replacement_cannot_leave_its_victim_valid() {
    let Some(mut b) = Bench::new() else { return };
    for n in [8, 16] {
        let victim = 32;
        let replacement = victim + n * 1024;
        let other = replacement ^ 0x20_0000;
        b.access(victim, n, Miss);
        b.access(other, n, Miss);
        // The data array receives the replacement, but a write to its
        // first words on the final beat prevents it from being installed.
        b.transfer(replacement, n, Miss, Conflict::Crossing);
        b.access(other, n, Hit);
        b.access(victim, n, Miss);
        b.access(other, n, Hit);
        // Repeat, this time checking the replacement before the old line
        // could evict it.
        b.transfer(replacement, n, Miss, Conflict::Crossing);
        b.access(replacement, n, Miss);
        b.access(other, n, Hit);
        b.access(victim, n, Miss);
        b.access(other, n, Hit);
        // Conversely, a write to the other way must invalidate just that
        // way and let the new line be installed.
        b.transfer(replacement, n, Miss, Conflict::OtherWay);
        b.access(replacement, n, Hit);
        b.access(other, n, Miss);
        b.access(replacement, n, Hit);
    }
}

#[test]
fn writes_on_install_and_at_minimum_grant_spacing_evict_both_ways() {
    let Some(mut b) = Bench::new() else { return };
    for n in [8, 16] {
        let a = n * 1023;
        let other = a ^ 0x20_0000;
        b.access(a, n, Miss);
        // First clock after the last beat, while installing the new tag.
        b.snoop(a, 1);
        b.idle(1);
        b.access(a, n, Miss);
        b.access(other, n, Miss);
        b.snoop(a + n - 1, 1);
        b.idle(3);
        b.snoop(other + n - 1, 1);
        b.idle(1);
        b.access(other, n, Miss);
        b.access(a, n, Miss);
        b.access(other, n, Hit);
        b.access(a, n, Hit);
    }
}
