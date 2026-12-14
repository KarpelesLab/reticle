//! Drive the CPU bridge one clock at a time. A granted line write can
//! retire before the data port drains. Exercise both sides independently.

#![cfg(all(feature = "verilog", feature = "sim"))]

mod n64_asm;
mod n64_bench;
mod sdram_model;

use n64_bench::{cast, elaborate_top, file};
use reticle::logic::Logic;
use reticle::sim::compiled::{CompileOptions, CompiledSim};

struct Bridge<'d>(CompiledSim<'d>);

impl Bridge<'_> {
    fn set(&mut self, name: &str, value: u32) {
        let n = self.0.net(&format!("n64_rdram_cpu.{name}")).unwrap();
        let width = self.0.get(n).width();
        self.0.set(n, Logic::from_u64(u64::from(value), width));
    }

    fn get(&mut self, name: &str) -> u32 {
        self.0.settle();
        let n = self.0.net(&format!("n64_rdram_cpu.{name}")).unwrap();
        cast(self.0.get(n).to_u64().unwrap())
    }

    fn grant(&mut self, words: u32) {
        self.set("req", 1);
        self.set("we", 1);
        self.set("addr", 0x420);
        self.set("len", words - 1);
        self.set("be", 15);
        self.set("wdata", 0x1200_3400);
        self.0.step();
        for _ in 0..4 {
            assert_eq!(self.get("cmd_valid"), 1);
            assert_eq!(self.get("cmd_we"), 1);
            assert_eq!(self.get("cmd_addr"), 0x840);
            assert_eq!(self.get("cmd_len"), words * 2 - 1);
            assert_eq!(self.get("ready"), 0);
            assert_eq!(self.get("wr_valid"), 0);
            self.0.step();
        }
        self.set("cmd_ready", 1);
        self.0.step();
        self.set("cmd_ready", 0);
    }

    fn line(&mut self, words: u32, delay: u32) {
        self.grant(words);
        let mut beat = 0;
        for clock in 0..100 {
            if clock < words {
                self.set("addr", 0x420 + clock);
                self.set("len", words - 1 - clock);
                self.set("be", 15 - clock);
                self.set("wdata", 0x1200_3400 + clock * 0x0001_0001);
            } else {
                // Keep a read pending while changing the live data bus.
                self.set("addr", 0x420);
                self.set("we", 0);
                self.set("wdata", !clock);
                self.set("be", 0);
            }
            let take = clock >= delay && clock % 3 != 2;
            self.set("wr_ready", u32::from(take));
            assert_eq!(self.get("ready"), u32::from(clock < words));
            assert_eq!(self.get("cmd_valid"), 0);
            assert_eq!(self.get("wr_valid"), u32::from(clock > 0));
            if clock > 0 {
                let i = beat / 2;
                let (half, shift) = if beat % 2 == 0 {
                    (0x1200, 2)
                } else {
                    (0x3400, 0)
                };
                assert_eq!(self.get("wr_data"), half + i);
                assert_eq!(self.get("wr_be"), ((15 - i) >> shift) & 3);
                beat += u32::from(take);
            }
            self.0.step();
            if beat == words * 2 {
                break;
            }
        }
        assert_eq!(beat, words * 2);
        self.set("wr_ready", 0);
        assert_eq!(self.get("ready"), 0);
        assert_eq!(self.get("wr_valid"), 0);
        self.0.step();
        assert_eq!(self.get("cmd_valid"), 1);
        assert_eq!(self.get("cmd_we"), 0);
        assert_eq!(self.get("cmd_addr"), 0x840);
        assert_eq!(self.get("cmd_len"), 1);
    }
}

#[test]
fn a_granted_writeback_accepts_a_word_per_clock_and_drains_in_order() {
    let design = elaborate_top(
        &[file("ip/memory/n64_rdram/rtl/n64_rdram_cpu.v")],
        "n64_rdram_cpu",
        &[("BUFFER_LINES", "1".to_owned())],
    );
    let mut b = Bridge(
        CompiledSim::new(
            &design,
            CompileOptions {
                zero_init: true,
                ..CompileOptions::default()
            },
        )
        .unwrap(),
    );
    for words in [4, 8] {
        for delay in [0, 2, 19] {
            b.set("rst_n", 0);
            b.0.step();
            b.set("rst_n", 1);
            b.line(words, delay);
        }
    }
    // A single store still waits for both beats.
    b.set("rst_n", 0);
    b.0.step();
    b.set("rst_n", 1);
    b.grant(1);
    for expected in [0x1200, 0x3400] {
        for ready in [0, 0, 1] {
            b.set("wr_ready", ready);
            assert_eq!(b.get("ready"), 0);
            assert_eq!(b.get("wr_valid"), 1);
            assert_eq!(b.get("wr_data"), expected);
            b.0.step();
        }
    }
    assert_eq!(b.get("ready"), 1);
    assert_eq!(b.get("wr_valid"), 0);
}

#[test]
fn local_hits_return_a_whole_word_per_clock_between_ordinary_reads() {
    let design = elaborate_top(
        &[file("ip/memory/n64_rdram/rtl/n64_rdram_cpu.v")],
        "n64_rdram_cpu",
        &[("PAIR_READS", "1".to_owned())],
    );
    let mut b = Bridge(
        CompiledSim::new(
            &design,
            CompileOptions {
                zero_init: true,
                ..CompileOptions::default()
            },
        )
        .unwrap(),
    );
    b.set("rst_n", 0);
    b.0.step();
    b.set("rst_n", 1);
    b.set("req", 1);
    b.set("cmd_ready", 1);
    for (words, paired) in [(1, false), (8, true), (4, false), (4, true), (1, false)] {
        b.set("len", words - 1);
        assert_eq!(b.get("ready"), 0);
        b.0.step();
        assert_eq!(b.get("cmd_valid"), 1);
        assert_eq!(b.get("cmd_len"), 2 * words - 1);
        b.0.step();
        assert_eq!(b.get("ready"), 0);
        b.set("rd_valid", 1);
        b.set("rd_pair", u32::from(paired));
        for i in 0..words {
            b.set("rd_data", 0x7100 + i);
            if !paired {
                b.0.step();
                assert_eq!(b.get("ready"), 0);
                b.set("rd_data", 0x1800 + i);
            }
            b.set("rd_lo", 0x1800 + i);
            b.set("rd_last", u32::from(i + 1 == words));
            b.0.step();
            assert_eq!(b.get("ready"), 1);
            assert_eq!(b.get("rdata"), 0x7100_1800 + i * 0x1_0001);
        }
        b.set("rd_last", 0);
        b.set("rd_valid", 0);
        b.0.step();
    }
}
