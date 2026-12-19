//! Check every beat on either side of the optional clock crossing.
#![cfg(all(feature = "verilog", feature = "sim"))]

mod n64_asm;
mod n64_bench;
mod sdram_model;

use n64_bench::{cast, elaborate_top, file};
use reticle::ir::Design;
use reticle::logic::Logic;
use reticle::sim::{SimOptions, Simulator};

struct Link<'d>(Simulator<'d>);

impl Link<'_> {
    fn set(&mut self, name: &str, value: u32) {
        let net = self
            .0
            .net(&format!("{}.{name}", self.0.top_name()))
            .unwrap();
        let width = self.0.get(net).width();
        self.0.set(net, Logic::from_u64(u64::from(value), width));
    }

    fn get(&self, name: &str) -> u32 {
        let net = self
            .0
            .net(&format!("{}.{name}", self.0.top_name()))
            .unwrap();
        cast(
            self.0
                .get(net)
                .to_u64()
                .unwrap_or_else(|| panic!("unknown {name}")),
        )
    }

    fn edge(&mut self, cpu: bool, bus: bool) {
        self.set("cpu_clk", u32::from(cpu));
        self.set("clk", u32::from(bus));
        self.0.run_for(20);
        self.set("cpu_clk", 0);
        self.set("clk", 0);
        self.0.run_for(20);
    }

    fn reset(&mut self) {
        self.set("cpu_req", 0);
        self.0.run_for(20);
        self.set("bus_ready", 0);
        self.set("cpu_rst_n", 0);
        self.set("rst_n", 0);
        self.0.run_for(20);
        self.edge(true, true);
        self.set("rst_n", 1);
        self.edge(false, true);
        self.set("cpu_rst_n", 1);
        self.0.run_for(20);
        assert_eq!(self.get("bus_req"), 0);
        assert_eq!(self.get("cpu_ready"), 0);
    }

    fn transfer(&mut self, tag: u32, words: u32, write: bool) {
        let fetch = u32::from(!write && words == 8);
        let addr = (tag * 0x10204) & !(words * 4 - 1);
        let size = if words > 1 { 2 } else { tag % 4 };
        let lo = if size == 0 { tag / 4 % 4 } else { 0 };
        let be = if size == 0 && write { 8 >> lo } else { 15 };
        let word = |i: u32| 0xa1b2_0000 + 256 * tag + i;
        self.set("cpu_req", 1);
        self.set("cpu_we", u32::from(write));
        self.set("cpu_fetch", fetch);
        self.set("cpu_size", size);
        self.set("cpu_lo", lo);
        self.set("cpu_be", be);
        let mut c = 0;
        let mut b = 0;
        for t in 0..1000 {
            // Let either end run ahead, including a whole read line
            // delivered without a processor clock.
            let cpu = t % 2 == 0 && !(tag & 2 == 0 && (4..60).contains(&t));
            let bus = t % 3 == 0 && !(tag & 4 != 0 && (0..27).contains(&t));
            let ready = (t + tag) % 7 >= 2;
            self.set("cpu_addr", addr + c * 4);
            self.set("cpu_wdata", word(c));
            self.set("cpu_len", words - c - 1);
            self.set("bus_rdata", !word(b));
            self.set("bus_ready", u32::from(ready));
            self.0.run_for(20);
            if self.get("bus_req") != 0 {
                assert!(b < words);
                assert_eq!(self.get("bus_addr"), addr + 4 * b);
                assert_eq!(self.get("bus_len"), words - b - 1);
                assert_eq!(self.get("bus_be"), be);
                assert_eq!(self.get("bus_size"), size);
                assert_eq!(self.get("bus_lo"), lo);
                assert_eq!(self.get("bus_fetch"), fetch);
                assert_eq!(self.get("bus_we"), u32::from(write));
                if write {
                    assert_eq!(self.get("bus_wdata"), word(b));
                }
                if bus && ready {
                    b += 1;
                }
            }
            if cpu && self.get("cpu_ready") != 0 {
                if !write {
                    assert!(c < b);
                    assert_eq!(self.get("cpu_rdata"), !word(c));
                }
                c += 1;
                if c == words {
                    assert_eq!(b, words);
                }
            }
            self.edge(cpu, bus);
            if c == words {
                self.set("cpu_req", 0);
                self.0.run_for(20);
                return;
            }
        }
        panic!("transfer {tag} stalled after {b} bus and {c} CPU beats");
    }
}

fn bridge() -> Design {
    elaborate_top(
        &[
            file("ip/util/cdc_sync/rtl/cdc_sync.v"),
            file("ip/memory/fifo_async/rtl/fifo_async.v"),
            file("examples/n64/rtl/n64_cpu_link.v"),
        ],
        "n64_cpu_link",
        &[],
    )
}

/// Once each port has seen a word, a FIFO write on the other clock
/// must not change the word it presents, even while the port is idle.
#[test]
fn each_port_changes_only_on_its_receiving_clock() {
    let design = bridge();
    let mut link = Link(Simulator::new(&design, SimOptions::default()).unwrap());
    link.reset();
    link.transfer(1, 1, false);
    let old_data = !0xa1b2_0100_u32;
    assert_eq!(link.get("cpu_rdata"), old_data);
    assert_eq!(link.get("bus_addr"), 0x1_0204);

    // Leave the console stopped while the next request enters the FIFO.
    link.set("cpu_addr", 0x2_1000);
    link.set("cpu_req", 1);
    link.set("bus_ready", 1);
    link.set("bus_rdata", 0x1234_5678);
    link.0.run_for(20);
    link.edge(true, false);
    assert_eq!(link.get("bus_req"), 0);
    assert_eq!(link.get("bus_addr"), 0x1_0204);

    // Stop the CPU long enough for the console to return the answer.
    let mut reads = 0;
    for _ in 0..10 {
        if link.get("bus_req") != 0 {
            assert_eq!(link.get("bus_addr"), 0x2_1000);
            reads += 1;
        }
        link.edge(false, true);
        assert_eq!(link.get("cpu_ready"), 0);
        assert_eq!(link.get("cpu_rdata"), old_data);
    }
    assert_eq!(reads, 1);
    for edge in 1..=10 {
        link.edge(true, false);
        if link.get("cpu_ready") != 0 {
            assert_eq!(edge, 3, "two synchroniser clocks and one head register");
            assert_eq!(link.get("cpu_rdata"), 0x1234_5678);
            return;
        }
    }
    panic!("queued response was lost");
}

#[test]
fn lines_and_io_cross_in_order() {
    let design = bridge();
    let mut link = Link(Simulator::new(&design, SimOptions::default()).unwrap());
    link.reset();
    for tag in 0..48 {
        link.transfer(
            tag,
            [1, 4, 8][cast::<usize>(u64::from(tag % 3))],
            tag & 1 == 0,
        );
        if tag == 13 {
            // Abandon an outstanding read with answers in flight.
            link.set("cpu_req", 1);
            link.set("cpu_we", 0);
            link.set("cpu_len", 7);
            link.set("bus_ready", 1);
            link.0.run_for(20);
            link.edge(true, false);
            for _ in 0..7 {
                link.edge(false, true);
            }
            assert_eq!(link.get("bus_req"), 1);
            link.reset();
        }
    }
    for _ in 0..16 {
        link.edge(true, true);
        assert_eq!(link.get("bus_req"), 0);
        assert_eq!(link.get("cpu_ready"), 0);
    }
}

fn console() -> Design {
    console_with_stream(false)
}

fn console_with_stream(stream: bool) -> Design {
    let enable = u8::from(stream).to_string();
    let mut sources = n64_bench::core_sources();
    sources.extend([
        file("ip/util/cdc_sync/rtl/cdc_sync.v"),
        file("ip/memory/fifo_async/rtl/fifo_async.v"),
        file("examples/n64/rtl/n64_cpu_link.v"),
    ]);
    elaborate_top(
        &sources,
        "n64_core",
        &[
            ("RSP", "0".to_owned()),
            ("RDP", "0".to_owned()),
            ("FPU", "1".to_owned()),
            ("CACHE", "1".to_owned()),
            ("CPU_ASYNC", "1".to_owned()),
            ("SS_ENABLE", enable.clone()),
            ("SS_SYNC", enable.clone()),
            ("SS_PREPARE", enable.clone()),
            ("SS_CPU_STREAM", enable),
            ("BUFFER_LINES", "1".to_owned()),
            ("L2", "1".to_owned()),
            ("COUNT_NUM", "1".to_owned()),
            ("COUNT_DEN", "2".to_owned()),
        ],
    )
}

fn boot<'d>(design: &'d Design, program: &str) -> Link<'d> {
    use reticle::ir::memfile::MemoryFiles;
    let mut files = MemoryFiles::new();
    files.insert("sw/boot.hex", program);
    let options = SimOptions {
        files: Some(Box::new(files)),
        ..SimOptions::default()
    };
    let mut link = Link(Simulator::new(design, options).unwrap());
    for name in [
        "clk",
        "cpu_clk",
        "rst_n",
        "hold",
        "ld_valid",
        "s_cmd_ready",
        "s_wr_ready",
        "s_rd_valid",
        "s_rd_last",
        "pad_present",
        "reset_btn",
        "pause",
        "boot_ipl3",
    ] {
        link.set(name, 0);
    }
    link.0.run_for(20);
    link.edge(true, true);
    link.edge(true, true);
    link.set("rst_n", 1);
    link.0.run_for(20);
    link
}

#[test]
fn a_faster_processor_reads_the_version_and_stores_it_across_the_link() {
    let design = console();
    // LUI t0,0xa430 / LW t1,4(t0) / SW t1,12(t0) / BEQ zero,zero,-1 / NOP
    let mut link = boot(
        &design,
        "3c08a430\n8d090004\nad09000c\n1000ffff\n00000000\n",
    );
    let mut transactions = Vec::new();
    let mut ticks = 0;
    let mut clocks = 0;
    for t in 0..800 {
        let cpu = t % 2 == 0;
        let bus = t % 3 == 0;
        if cpu && link.get("proc_rst_n") == 1 {
            clocks += 1;
            ticks += link.get("count_tick");
        }
        if bus && link.get("bus_req") == 1 && link.get("bus_ready") == 1 {
            let addr = link.get("bus_addr");
            transactions.push(addr);
            if link.get("bus_we") == 1 {
                assert_eq!(link.get("bus_wdata"), 0x0202_0102);
                assert_eq!(link.get("bus_be"), 15);
                break;
            }
        }
        link.edge(cpu, bus);
    }
    assert_eq!(
        transactions,
        [
            0x1fc0_0000,
            0x1fc0_0004,
            0x0430_0004,
            0x1fc0_0008,
            0x0430_000c
        ]
    );
    assert_eq!(ticks, clocks / 2);
}

/// Exercise the real cache line sequencer on both sides of an eviction.
/// The first load fills four words. Store its third word plus one in
/// the second slot, displace the dirty line and report the second load
/// through MI. Neither the CPU nor the bridge can fabricate write data
/// from the last beat alone.
#[test]
fn a_dirty_line_crosses_before_the_conflicting_refill() {
    let design = console();
    let mut link = boot(
        &design,
        concat!(
            "3c088000\n", // LUI t0,0x8000
            "bd090000\n", // CACHE Index_Store_Tag_D,0(t0) uses cleared TagLo
            "8d090008\n", // LW t1,8(t0)
            "25290001\n", // ADDIU t1,t1,1
            "ad090004\n", // SW t1,4(t0)
            "8d0a2000\n", // LW t2,8192(t0)
            "3c08a430\n", // LUI t0,0xa430
            "ad0a000c\n", // SW t2,12(t0)
            "1000ffff\n00000000\n",
        ),
    );
    let mut reads = 0;
    let mut sent = 0;
    let mut command = Vec::new();
    let mut written = Vec::new();
    let mut reported = None;
    // The refill cache clears 1,024 sets on the slower clock at startup.
    for t in 0..8000 {
        let bus = t % 3 == 0;
        if bus {
            link.set("s_cmd_ready", 1);
            link.set("s_wr_ready", u32::from(t % 5 != 0));
            link.set("s_rd_valid", u32::from(reads != 0));
            link.set("s_rd_last", u32::from(reads == 1));
            link.set("s_rd_data", 0x1200 + sent);
            link.0.run_for(20);
            if reads != 0 {
                reads -= 1;
                sent += 1;
            }
            if link.get("m_cmd_valid") != 0 {
                let write = link.get("m_cmd_we") != 0;
                command.push((write, link.get("m_cmd_addr"), link.get("m_cmd_len")));
                if !write {
                    assert_eq!(reads, 0);
                    reads = link.get("m_cmd_len") + 1;
                }
            }
            if link.get("m_wr_valid") != 0 && t % 5 != 0 {
                assert_eq!(link.get("m_wr_be"), 3);
                written.push(link.get("m_wr_data"));
            }
            if link.get("bus_req") == 1
                && link.get("bus_ready") == 1
                && link.get("bus_addr") == 0x0430_000c
            {
                assert_eq!(link.get("bus_we"), 1);
                reported = Some(link.get("bus_wdata"));
                break;
            }
        }
        link.edge(t % 2 == 0, bus);
    }
    assert_eq!(command, [(false, 0, 7), (true, 0, 7), (false, 0x1000, 7)]);
    assert_eq!(
        written,
        [
            0x1200, 0x1201, 0x1204, 0x1206, 0x1204, 0x1205, 0x1206, 0x1207
        ]
    );
    assert_eq!(reported, Some(0x1208_1209));
}

/// The RCP must be able to wake an idle processor. Configure a short VI
/// line, unmask VI in the MI and Int0 in the processor, then spin until
/// the first interrupt. A pulse or level lost at the crossing hangs here.
#[test]
fn a_video_interrupt_reaches_an_idle_processor() {
    let design = console();
    let mut link = boot(
        &design,
        concat!(
            "240a0401\n408a6000\n",           // Status = IE | IM2
            "3c08a430\n240a0080\nad0a000c\n", // MI_INTR_MASK set VI
            "3c08a440\n240a003f\nad0a001c\n", // VI_H_SYNC
            "240a0009\nad0a0018\n",           // VI_V_SYNC
            "240a0002\nad0a000c\n",           // VI_INTR
            "ad0a0000\n",                     // VI_CONTROL
            "1000ffff\n00000000\n",           // idle loop
        ),
    );
    let mut raised = None;
    for t in 0..2000 {
        if link.get("cpu_irq") != 0 && raised.is_none() {
            raised = Some(t);
        }
        if t % 2 == 0 && link.get("dbg_trap") == 1 {
            let start = raised.expect("VI should interrupt before any exception");
            assert!(t >= start + 2);
            assert_eq!(link.get("proc_irq"), 1);
            link.edge(true, t % 3 == 0);
            assert_eq!(link.get("cpu.cause_code"), 0);
            return;
        }
        link.edge(t % 2 == 0, t % 3 == 0);
    }
    panic!("no interrupt, MI raised at {raised:?}");
}

impl Link<'_> {
    fn snapshot_word(&mut self, bank: u32, addr: u32, write: Option<&Logic>) -> Logic {
        self.set("ss_mem_sel", bank);
        self.set("ss_mem_addr", addr);
        self.set("ss_mem_we", u32::from(write.is_some()));
        let data = self.0.net("n64_core.ss_mem_wd").unwrap();
        let reply = self.0.net("n64_core.ss_mem_rd").unwrap();
        if let Some(word) = write {
            self.0.set(data, word.clone());
        }
        self.set("ss_mem_req", 1);
        for t in 0..40 {
            self.edge(t % 2 == 0, t % 3 == 0);
            if self.get("ss_mem_ready") == 1 {
                let word = self.0.get(reply);
                // Stall the host. The request must shift just once.
                for _ in 0..3 {
                    self.edge(true, false);
                    assert_eq!(self.0.get(reply), word);
                }
                self.set("ss_mem_req", 0);
                for u in 0..40 {
                    self.edge(u % 2 == 0, u % 3 == 0);
                    if self.get("ss_mem_ready") == 0 {
                        return word;
                    }
                }
                panic!("acknowledgement stuck");
            }
        }
        panic!("snapshot request lost");
    }
}

/// Stop during a boot read, circulate the actual processor state and
/// overwrite it with a pattern before putting it back. This catches a
/// doubled shift and a stale read port. It does not test the RCP image,
/// analogue clock crossings or the latency of a physical memory.
#[test]
fn a_stopped_processor_streams_its_registers_on_independent_clocks() {
    let design = console_with_stream(true);
    let mut c = boot(&design, "24010000\n24210001\n1000fffe\n00000000\n");
    for pin in [
        "ss_mem_req",
        "ss_mem_we",
        "ss_we",
        "ss_prepare",
        "ss_ram_req",
    ] {
        c.set(pin, 0);
    }
    let mut requested = false;
    for t in 0..2000 {
        if t > 600 && c.get("bus_req") == 1 {
            c.set("ss_prepare", 1);
            requested = true;
        }
        c.edge(t % 2 == 0, t % 3 == 0);
        if requested && c.get("ss_idle") == 1 {
            break;
        }
    }
    assert!(requested);
    assert_eq!(c.get("ss_idle"), 1);
    c.set("pause", 1);
    c.edge(true, true);
    c.set("ss_prepare", 0);
    let r1 = c.snapshot_word(0, 1, None);
    let count = r1.slice(31, 0).to_u64().unwrap();
    assert!(count > 1);
    let saved: Vec<_> = (32..243).map(|i| c.snapshot_word(0, i, None)).collect();
    let pattern = |i: u32| Logic::from_u64(u64::from((i * 73 + 17) & 255), 128);
    for addr in 32..243 {
        c.snapshot_word(0, addr, Some(&pattern(addr)));
    }
    for addr in 32..243 {
        assert_eq!(c.snapshot_word(0, addr, None), pattern(addr), "byte {addr}");
    }
    for (addr, byte) in (32..243).zip(&saved) {
        c.snapshot_word(0, addr, Some(byte));
    }
    assert_eq!(c.snapshot_word(0, 1, None), r1);
    for (bank, addr) in [(0, 1), (1, 12), (13, 7), (14, 1200), (15, 800)] {
        let old = c.snapshot_word(bank, addr, None);
        let word = pattern(addr);
        c.snapshot_word(bank, addr, Some(&word));
        assert_eq!(c.snapshot_word(bank, addr, None), word, "bank {bank}");
        c.snapshot_word(bank, addr, Some(&old));
    }
    assert_eq!(c.get("bus_req"), 0);
    c.set("ss_mem_we", 0);
    c.set("pause", 0);
    for t in 0..400 {
        c.edge(t % 2 == 0, t % 3 == 0);
        if c.get("dbg_step") == 1 && c.get("dbg_reg") == 1 {
            assert_eq!(u64::from(c.get("dbg_data")), count + 1);
            return;
        }
    }
    panic!("restored loop made no progress");
}

/// The words of one stop that the tests below save, scramble and put back:
/// the registers and the scalar chain, the TLB, CP1 with the cache read
/// registers, the first quarter of bank 14 (both tag memories and the lines
/// a short program uses) and a few words of bank 15.
fn snapshot_words() -> Vec<(u32, u32)> {
    let mut words = Vec::new();
    for (bank, last) in [(0, 242), (1, 31), (13, 36), (14, 511), (15, 15)] {
        words.extend((0..=last).map(|addr| (bank, addr)));
    }
    words
}

/// A cached loop with a dirty data line that is never written back, a
/// single-precision divide (fifty-odd clocks in the unit), a multiply and a
/// store followed by a load of the same word. Stop it four times at
/// different points, save the words above, overwrite every one of them with
/// a pattern and put the image back in stream order. Every register write
/// after that must be the one an uninterrupted run makes.
///
/// It catches a cache word, tag or read register that is not carried, a
/// stop taken with a floating-point operation in flight, and a control
/// register or general register lost. It does not compare clocks, only the
/// order and values of register writes, and it leaves most of the cache
/// lines, which this program never touches, alone.
#[test]
fn a_cached_loop_resumes_from_a_scrambled_snapshot() {
    let source = "
        lui   $t0, 0x2000
        mtc0  $t0, $12
        lui   $t1, 0x9fc0
        cache 8, 0($t1)
        cache 8, 32($t1)
        cache 8, 64($t1)
        cache 8, 96($t1)
        cache 8, 128($t1)
        cache 8, 160($t1)
        cache 9, 128($t1)
        cache 9, 144($t1)
        cache 9, 160($t1)
        cache 9, 176($t1)
        la    $t0, cached
        jr    $t0
        nop
cached: la    $s0, data
        lui   $t1, 0x4040
        mtc1  $t1, $f0
        lui   $t1, 0x40e0
        mtc1  $t1, $f2
        addiu $a0, $zero, 1
loop:   lw    $t2, 0($s0)
        addu  $t2, $t2, $a0
        sw    $t2, 0($s0)
        lw    $t3, 0($s0)
        div.s $f4, $f0, $f2
        mfc1  $t4, $f4
        mult  $t3, $a0
        mflo  $t5
        addu  $t6, $t5, $t4
        sw    $t6, 4($s0)
        lw    $t7, 4($s0)
        addiu $a0, $a0, 1
        b     loop
        nop
data:   .word 0x1234, 0
";
    // Assembled where the cached segment maps the boot ROM; the first
    // instructions run uncached and are position independent. They
    // invalidate the lines the loop and its two words use: Index Store
    // Tag with the cleared TagLo, as a boot program does.
    let image = n64_asm::assemble(source, 0x9FC0_0000, &[]).unwrap();
    let design = console_with_stream(true);
    // Unknown until the processor leaves reset.
    let read = |c: &Link<'_>, name: &str| {
        let net = c.0.net(&format!("n64_core.{name}")).unwrap();
        c.0.get(net).to_u64()
    };
    let writes = |c: &mut Link<'_>, trace: &mut Vec<(u64, Option<u64>)>| {
        if read(c, "dbg_step") == Some(1) {
            match read(c, "dbg_reg") {
                Some(0) | None => {}
                Some(reg) => trace.push((reg, read(c, "dbg_data"))),
            }
        }
    };

    let mut reference = boot(&design, &image.hex());
    for pin in [
        "ss_mem_req",
        "ss_mem_we",
        "ss_we",
        "ss_prepare",
        "ss_ram_req",
    ] {
        reference.set(pin, 0);
    }
    let mut expected = Vec::new();
    for t in 0..24_000 {
        if t % 2 == 0 {
            writes(&mut reference, &mut expected);
        }
        reference.edge(t % 2 == 0, t % 3 == 0);
    }
    assert!(
        expected.len() > 300,
        "the loop ran {} writes",
        expected.len()
    );

    let mut c = boot(&design, &image.hex());
    for pin in [
        "ss_mem_req",
        "ss_mem_we",
        "ss_we",
        "ss_prepare",
        "ss_ram_req",
    ] {
        c.set(pin, 0);
    }
    let mut seen = Vec::new();
    let mut t = 0i32;
    let mut busy_at_request = 0;
    let words = snapshot_words();
    for stop in 0..4u32 {
        let run = 4_000 + 613 * stop;
        for _ in 0..run {
            if t % 2 == 0 {
                writes(&mut c, &mut seen);
            }
            c.edge(t % 2 == 0, t % 3 == 0);
            t += 1;
        }
        busy_at_request += u32::from(c.get("cpu_ss_quiet") == 0);
        c.set("ss_prepare", 1);
        let mut idle = false;
        for _ in 0..2_000 {
            if t % 2 == 0 {
                writes(&mut c, &mut seen);
            }
            c.edge(t % 2 == 0, t % 3 == 0);
            t += 1;
            if c.get("ss_idle") == 1 {
                idle = true;
                break;
            }
        }
        assert!(idle, "stop {stop} was never acknowledged");
        assert_eq!(c.get("cpu_ss_quiet"), 1, "stop {stop}");
        c.set("pause", 1);
        c.edge(true, true);
        c.set("ss_prepare", 0);
        let image: Vec<Logic> = words
            .iter()
            .map(|&(bank, addr)| c.snapshot_word(bank, addr, None))
            .collect();
        for &(bank, addr) in &words {
            let junk = Logic::from_u64(u64::from((addr * 73 + bank * 29 + stop + 17) & 255), 128);
            c.snapshot_word(bank, addr, Some(&junk));
        }
        // The cache read registers took the pattern: they are loaded by
        // a read, and a load that did not happen would restore unnoticed.
        let latch = c.snapshot_word(13, 36, None).slice(106, 0).to_u64();
        assert_eq!(
            latch,
            Some(u64::from((36 * 73 + 13 * 29 + stop + 17) & 255))
        );
        for (&(bank, addr), word) in words.iter().zip(&image) {
            c.snapshot_word(bank, addr, Some(word));
        }
        for (&(bank, addr), word) in words.iter().zip(&image) {
            assert_eq!(
                &c.snapshot_word(bank, addr, None),
                word,
                "bank {bank} word {addr}"
            );
        }
        c.set("ss_mem_we", 0);
        c.set("pause", 0);
    }
    for _ in 0..6_000 {
        if t % 2 == 0 {
            writes(&mut c, &mut seen);
        }
        c.edge(t % 2 == 0, t % 3 == 0);
        t += 1;
    }
    let n = seen.len().min(expected.len());
    assert!(n > 300, "only {n} writes to compare");
    assert_eq!(seen[..n], expected[..n]);
    // The divide occupies most of each pass of the loop, so some request
    // must have found it running and waited.
    assert!(busy_at_request > 0, "no stop was asked for during a divide");
}

/// The serial format stops the unit only between operations and carries
/// its registers and control word, nothing of the work registers. Run one
/// operation, save, and run a second. A second run reaches the same point
/// through a different operation on different operands, loads the image
/// and runs the same second operation. Every output on every clock and the
/// final image must agree, for each pair of seven operations.
///
/// It would catch a work register that an operation reads before writing
/// it, wherever the difference reaches an output or a result. It does not
/// cover the exceptional operands or the traps.
#[test]
fn a_serial_snapshot_between_operations_carries_only_the_control_register() {
    let design = elaborate_top(
        &[file("ip/cpu/vr4300/rtl/vr4300_fpu.v")],
        "vr4300_fpu",
        &[("SS_ENABLE", "1".to_owned()), ("SS_SERIAL", "1".to_owned())],
    );
    let mut unit = Link(Simulator::new(&design, SimOptions::default()).unwrap());
    let data = unit.0.net("vr4300_fpu.ss_wd").unwrap();
    let reply = unit.0.net("vr4300_fpu.ss_rd").unwrap();
    let gpr = unit.0.net("vr4300_fpu.gpr").unwrap();
    let tick = |unit: &mut Link<'_>| {
        unit.0.run_for(20);
        unit.set("clk", 1);
        unit.0.run_for(20);
        unit.set("clk", 0);
        unit.0.run_for(20);
    };
    let put = |unit: &mut Link<'_>, slot: u32, value: Logic| {
        unit.set("ss_addr", slot);
        unit.set("ss_we", 1);
        unit.0.set(data, value);
        tick(unit);
        unit.set("ss_we", 0);
    };
    let image = |unit: &mut Link<'_>| -> Vec<Logic> {
        (0..36)
            .map(|slot| {
                unit.set("ss_addr", slot);
                unit.0.run_for(20);
                unit.0.get(reply)
            })
            .collect()
    };
    // One operation from idle to idle, with every output on every clock.
    let run = |unit: &mut Link<'_>, ir: u32, value: u64| -> Vec<[u32; 4]> {
        unit.set("ir", ir);
        unit.0.set(gpr, Logic::from_u64(value, 64));
        unit.set("ce", 1);
        unit.set("start", 1);
        let mut trace = Vec::new();
        for clock in 0..90 {
            unit.0.run_for(20);
            trace.push([
                unit.get("done"),
                unit.get("fault"),
                unit.get("cond"),
                unit.get("idle"),
            ]);
            tick(unit);
            unit.set("start", 0);
            if clock > 0 && unit.get("idle") == 1 {
                unit.set("ce", 0);
                return trace;
            }
        }
        panic!("operation {ir:08x} did not finish");
    };
    let prime = |unit: &mut Link<'_>, a: f64, b: f64, control: u64| {
        for pin in ["clk", "rst_n", "ce", "ss_we", "ld_we", "start"] {
            unit.set(pin, 0);
        }
        tick(unit);
        unit.set("rst_n", 1);
        unit.set("fr", 1);
        put(unit, 0, Logic::from_u64(a.to_bits(), 128));
        put(unit, 2, Logic::from_u64(b.to_bits(), 128));
        put(unit, 4, Logic::zero(128));
        run(unit, 0x44C0_F800, control); // CTC1 to the control register
    };
    // ADD.D, MUL.D, DIV.D, SQRT.D, CVT.S.D, CVT.W.D and C.LT.D on f0 and
    // f2, the result in f4.
    let ops = [
        0x4622_0100u32,
        0x4622_0102,
        0x4622_0103,
        0x4620_0104,
        0x4620_0120,
        0x4620_0124,
        0x4622_003C,
    ];
    for (i, &first) in ops.iter().enumerate() {
        for (j, &second) in ops.iter().enumerate() {
            let other = ops[(i + j + 3) % ops.len()];
            prime(&mut unit, 1.234_567_890_123, 1.987_654_321_098, 0x0100_0001);
            run(&mut unit, first, 0);
            assert_eq!(unit.get("idle"), 1);
            let saved = image(&mut unit);
            for (slot, word) in saved.iter().enumerate() {
                let bits = |hi, lo| word.slice(hi, lo).to_u64().unwrap();
                match slot {
                    0..=31 => assert_eq!(bits(127, 64), 0, "word {slot}"),
                    32 => {
                        assert_eq!(bits(99, 64) | bits(63, 0), 0);
                        assert_eq!(bits(123, 120), 0, "not idle");
                    }
                    _ => assert_eq!(bits(127, 64) | bits(63, 0), 0, "word {slot}"),
                }
            }
            let expected = run(&mut unit, second, 0);
            let end = image(&mut unit);

            prime(&mut unit, 7.5, -0.031_25, 0x0000_0F82);
            run(&mut unit, other, 0);
            for (slot, word) in saved.iter().enumerate() {
                put(&mut unit, cast(slot as u64), word.clone());
            }
            assert_eq!(image(&mut unit), saved, "{first:08x} after {other:08x}");
            assert_eq!(
                run(&mut unit, second, 0),
                expected,
                "{second:08x} after {other:08x}"
            );
            assert_eq!(image(&mut unit), end, "{second:08x} after {other:08x}");
        }
    }
}
