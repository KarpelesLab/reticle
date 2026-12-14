//! `ip/memory/n64_rdram`, the Nintendo 64's RDRAM on SDRAM, in
//! simulation.
//!
//! The bench is `n64_rdram` with three raw clients and `n64_rdram_cpu`
//! on its fourth and lowest port, on a real `sdram_burst` at the
//! console's clock (62.5 MHz, CAS latency 2), against the datasheet
//! model of the W9825G6KH that `tests/ip_sdram_burst.rs` holds to
//! hand-made sequences. So every access here is checked twice: the
//! clients' data against what they wrote, and the controller's commands
//! against the part's timings at a clock that file does not run it at.
//!
//! | Test | What it proves |
//! |------|----------------|
//! | `clients_read_back_what_was_written` | random bursts of 1 to 16 words with random byte enables from three clients at once, with stalls: every word read is the word written, in the port's order with `rd_last` right; and the SDRAM holds each word big end first |
//! | `the_lowest_numbered_port_is_served_first` | with all three asking at once, the grants come in port order, whatever order they asked in |
//! | `the_processors_word_goes_in_big_end_first` | `n64_rdram_cpu`: a word, each byte enable alone, and where each byte lands in the SDRAM |
//! | `a_cache_line_is_one_transaction` | `n64_rdram_cpu` with `len`: lines of four and of eight words written and read back as the processor runs them, each one command of the right length, every word in its place in the SDRAM, a line read back a word at a time the same, and a line beyond the port answered a word at a time |
//! | `above_eight_megabytes_nothing_answers` | the processor's range beyond the port: zero, nothing written, RI_ERROR's Over bit |
//! | `without_the_expansion_pak_the_upper_half_is_not_there` | 4 MiB: reads of the upper half are zeros of the right length, writes reach no SDRAM word, RI_ERROR's Ack bit, and its clearing |
//! | `a_repeated_write_is_the_run_the_executor_writes` | MI's repeat mode, `n64_mi` beside `n64_rdram_cpu`: byte, halfword, word and doubleword stores at every offset in a doubleword pair, at eleven counts, in the middle of 2 KiB and across its end, each leaving the three 2 KiB around it exactly as the executor's `Console::mi_repeat` leaves them; the mode read back armed before and disarmed after; a store beyond the port not using it up |
//! | `the_ri_registers_hold_what_software_writes` | reset values, widths, what RI_CURRENT_LOAD reads, the mirror |
//! | `the_ninth_bits_are_stored_for_the_ports_that_have_them` | a port that writes the ninth bits reads them back, and a port that only reads them sees them; a port with neither reads zeros and its writes — the processor's too — leave them as they were; a write of one byte stores that byte's bit and a zero for the other; a burst of sixteen from an odd word; and where each pair is in the SDRAM. (It was `the_ninth_bits_are_not_stored`, and pinned that they read as zero) |
//!
//! **What these would and would not catch.** A word stored in the wrong
//! place or order, a byte enable on the wrong byte, a port answered
//! with another's data, a starved or misordered port, and any command
//! sequence that breaks the datasheet at this clock. They would not
//! catch a fault in the model's reading of the datasheet that the
//! controller shares (that file's README says which parts are quoted
//! and not measured), and they say nothing about a board: the PHY here
//! is the ideal one of the controller's core-only tests.

#![cfg(all(feature = "verilog", feature = "sim"))]

mod n64;
mod n64_asm;
mod n64_bench;
mod sdram_model;

use std::collections::{HashMap, VecDeque};
use std::sync::OnceLock;

use reticle::ir::Design;
use reticle::logic::Logic;
use reticle::sim::compiled::{CompileOptions, CompiledSim};
use reticle::sim::{NetHandle, SimOptions, Simulator};

use n64::cpu::Bus;
use n64::machine::Machine;
use n64_bench::{cast, n32};
use sdram_model::{Pins, Sdram, Timing};

/// Where the ninth bits' region begins in the SDRAM: `n64_rdram`'s
/// default, and the console's.
const NINTH_BASE: u32 = 0x40_0000;

/// The sixteen stored bits of an 18-bit word of the port.
fn w16(word: u32) -> u16 {
    u16::try_from(word & 0xFFFF).expect("sixteen bits")
}

/// `n64_rdram` with three raw clients, the processor's bridge on the
/// fourth port, and the controller under it.
const BENCH: &str = "
module n64_rdram_tb #(
    parameter EXPANSION = 1,
    parameter CPU_BYPASS = 0
) (
    input  wire        clk,
    input  wire        rst_n,
    input  wire [2:0]  cmd_valid,
    output wire [2:0]  cmd_ready,
    input  wire [2:0]  cmd_we,
    input  wire [65:0] cmd_addr,
    input  wire [11:0] cmd_len,
    input  wire [2:0]  cmd_nine,
    input  wire [2:0]  wr_valid,
    output wire [2:0]  wr_ready,
    input  wire [53:0] wr_data,
    input  wire [5:0]  wr_be,
    output wire [2:0]  rd_valid,
    output wire [53:0] rd_data,
    output wire [2:0]  rd_last,
    input  wire        req,
    input  wire        we,
    input  wire [25:2] addr,
    input  wire [2:0]  len,
    input  wire [3:0]  be,
    input  wire [31:0] wdata,
    output wire        ready,
    output wire [31:0] rdata,
    input  wire        dword,
    input  wire        mi_req,
    input  wire        mi_we,
    input  wire [31:0] mi_wdata,
    output wire        mi_ready,
    output wire [31:0] mi_rdata,
    input  wire        reg_req,
    input  wire        reg_we,
    input  wire [19:2] reg_addr,
    input  wire [31:0] reg_wdata,
    output wire        reg_ready,
    output wire [31:0] reg_rdata,
    output wire        init_done,
    output wire        sdram_cke,
    output wire        sdram_cs_n,
    output wire        sdram_ras_n,
    output wire        sdram_cas_n,
    output wire        sdram_we_n,
    output wire [1:0]  sdram_ba,
    output wire [12:0] sdram_a,
    output wire [1:0]  sdram_dqm,
    output wire [15:0] sdram_dq_o,
    output wire        sdram_dq_oe,
    input  wire [15:0] dq_rise
);
    wire        c_cmd_valid, c_cmd_we, c_wr_valid, over;
    wire [21:0] c_cmd_addr;
    wire [3:0]  c_cmd_len;
    wire [17:0] c_wr_data;
    wire [1:0]  c_wr_be;
    wire [3:0]  a_cmd_ready, a_wr_ready, a_rd_valid, a_rd_last;
    wire [71:0] a_rd_data;
    wire        m_cmd_valid, m_cmd_ready, m_cmd_we, m_wr_valid, m_wr_ready;
    wire        m_rd_valid, m_rd_last;
    wire [23:0] m_cmd_addr;
    wire [3:0]  m_cmd_len;
    wire [15:0] m_wr_data, m_rd_data;
    wire [1:0]  m_wr_be;

    assign cmd_ready = a_cmd_ready[2:0];
    assign wr_ready  = a_wr_ready[2:0];
    assign rd_valid  = a_rd_valid[2:0];
    assign rd_last   = a_rd_last[2:0];
    assign rd_data   = a_rd_data[53:0];

    // Port 0 writes and reads the ninth bits, as the RDP does; port 1
    // only reads them, as the VI does; port 2 and the processor have
    // neither.
    n64_rdram #(
        .NPORTS(4), .EXPANSION(EXPANSION), .NINTH_WR(1), .NINTH_RD(3),
        .CPU_BYPASS(CPU_BYPASS)
    ) dut (
        .clk(clk), .rst_n(rst_n),
        .cmd_valid({c_cmd_valid, cmd_valid}), .cmd_ready(a_cmd_ready),
        .cmd_we({c_cmd_we, cmd_we}), .cmd_addr({c_cmd_addr, cmd_addr}),
        .cmd_len({c_cmd_len, cmd_len}), .cmd_nine({1'b1, cmd_nine}),
        .wr_valid({c_wr_valid, wr_valid}), .wr_ready(a_wr_ready),
        .wr_data({c_wr_data, wr_data}), .wr_be({c_wr_be, wr_be}),
        .rd_valid(a_rd_valid), .rd_data(a_rd_data), .rd_last(a_rd_last),
        .m_cmd_valid(m_cmd_valid), .m_cmd_ready(m_cmd_ready), .m_cmd_we(m_cmd_we),
        .m_cmd_addr(m_cmd_addr), .m_cmd_len(m_cmd_len),
        .m_wr_valid(m_wr_valid), .m_wr_ready(m_wr_ready),
        .m_wr_data(m_wr_data), .m_wr_be(m_wr_be),
        .m_rd_valid(m_rd_valid), .m_rd_data(m_rd_data), .m_rd_last(m_rd_last),
        .reg_req(reg_req), .reg_we(reg_we), .reg_addr(reg_addr),
        .reg_wdata(reg_wdata), .reg_ready(reg_ready), .reg_rdata(reg_rdata),
        .over_range(over)
    );

    // MI_MODE, for its repeat mode, which the bridge carries out.
    wire       rep, rep_used;
    wire [6:0] rep_count;
    n64_mi mi (
        .clk(clk), .rst_n(rst_n),
        .reg_req(mi_req), .reg_we(mi_we), .reg_addr(18'd0), .reg_wdata(mi_wdata),
        .reg_ready(mi_ready), .reg_rdata(mi_rdata),
        .irq_in(6'd0), .cpu_irq(), .dp_clear(),
        .rep(rep), .rep_count(rep_count), .rep_used(rep_used)
    );

    n64_rdram_cpu cpu (
        .clk(clk), .rst_n(rst_n),
        .req(req), .we(we), .addr(addr), .len(len), .be(be), .wdata(wdata),
        .ready(ready), .rdata(rdata), .over(over),
        .dword(dword), .rep(rep), .rep_count(rep_count), .rep_used(rep_used),
        .cmd_valid(c_cmd_valid), .cmd_ready(a_cmd_ready[3]), .cmd_we(c_cmd_we),
        .cmd_addr(c_cmd_addr), .cmd_len(c_cmd_len),
        .wr_valid(c_wr_valid), .wr_ready(a_wr_ready[3]),
        .wr_data(c_wr_data), .wr_be(c_wr_be),
        .rd_pair(1'b0), .rd_lo(16'd0),
        .rd_valid(a_rd_valid[3]), .rd_data(a_rd_data[71:54]), .rd_last(a_rd_last[3])
    );

    sdram_burst #(
        .NPORTS(1), .PRIO(32'd0), .CLK_PS(16000), .CAS_LATENCY(2),
        .T_INIT_US(2), .CAL_EN(0), .PHY_RD_LAT(4)
    ) sdram (
        .clk(clk), .rst_n(rst_n),
        .cmd_valid(m_cmd_valid), .cmd_ready(m_cmd_ready), .cmd_we(m_cmd_we),
        .cmd_addr(m_cmd_addr), .cmd_len(m_cmd_len),
        .wr_valid(m_wr_valid), .wr_ready(m_wr_ready),
        .wr_data(m_wr_data), .wr_be(m_wr_be),
        .rd_valid(m_rd_valid), .rd_data(m_rd_data), .rd_last(m_rd_last),
        .init_done(init_done), .cal_req(1'b0), .cal_busy(), .cal_ok(),
        .cal_tap(), .cal_edge(), .cal_lat(),
        .sdram_cke(sdram_cke), .sdram_cs_n(sdram_cs_n),
        .sdram_ras_n(sdram_ras_n), .sdram_cas_n(sdram_cas_n),
        .sdram_we_n(sdram_we_n), .sdram_ba(sdram_ba), .sdram_a(sdram_a),
        .sdram_dqm(sdram_dqm), .sdram_dq_o(sdram_dq_o),
        .sdram_dq_oe(sdram_dq_oe),
        .dq_rise(dq_rise), .dq_fall(16'd0), .dly_tap(), .dly_ld(),
        .ref_hold(1'b0)
    );
endmodule
";

fn bench_design(expansion: bool, cpu_bypass: u32) -> Design {
    let mut sources = n64_bench::package("ip/memory/n64_rdram");
    sources.extend(n64_bench::package("ip/bus/n64_mi"));
    sources.push(n64_bench::file("ip/memory/sdram_burst/rtl/sdram_burst.v"));
    sources.push(("n64_rdram_tb.v".to_owned(), BENCH.to_owned()));
    n64_bench::elaborate_top(
        &sources,
        "n64_rdram_tb",
        &[
            ("EXPANSION", u32::from(expansion).to_string()),
            ("CPU_BYPASS", cpu_bypass.to_string()),
        ],
    )
}

fn design8() -> &'static Design {
    static DESIGN: OnceLock<Design> = OnceLock::new();
    DESIGN.get_or_init(|| bench_design(true, 0))
}

fn design4() -> &'static Design {
    static DESIGN: OnceLock<Design> = OnceLock::new();
    DESIGN.get_or_init(|| bench_design(false, 0))
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// A request of a raw client: 18-bit words with their byte enables.
#[derive(Clone)]
struct Req {
    we: bool,
    addr: u32,
    data: Vec<(u32, u8)>,
    words: u32,
}

#[derive(Default)]
struct Client {
    pending: VecDeque<Req>,
    beats: VecDeque<(u32, u8)>,
    /// (value, last, word address) of each read word owed.
    expect: VecDeque<(u32, bool, u32)>,
    stall: u64,
    v_cmd: bool,
    v_wr: bool,
}

struct Nets {
    clk: NetHandle,
    rst_n: NetHandle,
    cmd_valid: NetHandle,
    cmd_ready: NetHandle,
    cmd_we: NetHandle,
    cmd_addr: NetHandle,
    cmd_len: NetHandle,
    cmd_nine: NetHandle,
    wr_valid: NetHandle,
    wr_ready: NetHandle,
    wr_data: NetHandle,
    wr_be: NetHandle,
    rd_valid: NetHandle,
    rd_data: NetHandle,
    rd_last: NetHandle,
    req: NetHandle,
    we: NetHandle,
    addr: NetHandle,
    len: NetHandle,
    c_cmd_valid: NetHandle,
    c_cmd_len: NetHandle,
    a_cmd_ready: NetHandle,
    be: NetHandle,
    wdata: NetHandle,
    dword: NetHandle,
    mi_req: NetHandle,
    mi_we: NetHandle,
    mi_wdata: NetHandle,
    mi_ready: NetHandle,
    mi_rdata: NetHandle,
    ready: NetHandle,
    rdata: NetHandle,
    reg_req: NetHandle,
    reg_we: NetHandle,
    reg_addr: NetHandle,
    reg_wdata: NetHandle,
    reg_ready: NetHandle,
    reg_rdata: NetHandle,
    init_done: NetHandle,
    cke: NetHandle,
    cs_n: NetHandle,
    ras_n: NetHandle,
    cas_n: NetHandle,
    we_n: NetHandle,
    ba: NetHandle,
    a: NetHandle,
    dqm: NetHandle,
    dq_o: NetHandle,
    dq_oe: NetHandle,
    dq_rise: NetHandle,
}

const HALF: u64 = 500;

struct Bench<'d> {
    sim: Simulator<'d>,
    n: Nets,
    model: Sdram,
    clients: [Client; 3],
    /// The console's memory as the clients should see it, by word.
    shadow: HashMap<u32, u16>,
    /// The two ninth bits of each word, where a port that may has
    /// written them.
    ninth: HashMap<u32, u8>,
    /// Every word a raw client read, with its port, in order.
    log: Vec<(usize, u32)>,
    /// Whether the upper 4 MiB exist.
    expansion: bool,
    rng: Rng,
    cycle: u64,
    ready: u64,
    wready: u64,
    errors: Vec<String>,
    /// The ports commands were taken from, in order.
    grants: Vec<usize>,
}

fn field(v: &Logic, lo: u32, width: u32) -> u64 {
    v.slice(lo + width - 1, lo)
        .to_u64()
        .unwrap_or_else(|| panic!("x in bits {lo}+{width} of {v}"))
}

impl<'d> Bench<'d> {
    fn new(design: &'d Design, expansion: bool, seed: u64) -> Bench<'d> {
        let sim = Simulator::new(design, SimOptions::default())
            .unwrap_or_else(|d| panic!("cannot simulate: {} problem(s)", d.len()));
        let top = sim.top_name().to_owned();
        let h = |name: &str| {
            sim.net(&format!("{top}.{name}"))
                .unwrap_or_else(|| panic!("no net {name}"))
        };
        let n = Nets {
            clk: h("clk"),
            rst_n: h("rst_n"),
            cmd_valid: h("cmd_valid"),
            cmd_ready: h("cmd_ready"),
            cmd_we: h("cmd_we"),
            cmd_addr: h("cmd_addr"),
            cmd_len: h("cmd_len"),
            cmd_nine: h("cmd_nine"),
            wr_valid: h("wr_valid"),
            wr_ready: h("wr_ready"),
            wr_data: h("wr_data"),
            wr_be: h("wr_be"),
            rd_valid: h("rd_valid"),
            rd_data: h("rd_data"),
            rd_last: h("rd_last"),
            req: h("req"),
            we: h("we"),
            addr: h("addr"),
            len: h("len"),
            c_cmd_valid: h("c_cmd_valid"),
            c_cmd_len: h("c_cmd_len"),
            a_cmd_ready: h("a_cmd_ready"),
            be: h("be"),
            wdata: h("wdata"),
            dword: h("dword"),
            mi_req: h("mi_req"),
            mi_we: h("mi_we"),
            mi_wdata: h("mi_wdata"),
            mi_ready: h("mi_ready"),
            mi_rdata: h("mi_rdata"),
            ready: h("ready"),
            rdata: h("rdata"),
            reg_req: h("reg_req"),
            reg_we: h("reg_we"),
            reg_addr: h("reg_addr"),
            reg_wdata: h("reg_wdata"),
            reg_ready: h("reg_ready"),
            reg_rdata: h("reg_rdata"),
            init_done: h("init_done"),
            cke: h("sdram_cke"),
            cs_n: h("sdram_cs_n"),
            ras_n: h("sdram_ras_n"),
            cas_n: h("sdram_cas_n"),
            we_n: h("sdram_we_n"),
            ba: h("sdram_ba"),
            a: h("sdram_a"),
            dqm: h("sdram_dqm"),
            dq_o: h("sdram_dq_o"),
            dq_oe: h("sdram_dq_oe"),
            dq_rise: h("dq_rise"),
        };
        let mut timing = Timing::w9825g6kh6(62, 2);
        timing.tck_ps = 16_000;
        timing.init_ps = 2_000_000;
        let mut b = Bench {
            sim,
            n,
            model: Sdram::new(timing),
            clients: [Client::default(), Client::default(), Client::default()],
            shadow: HashMap::new(),
            ninth: HashMap::new(),
            log: Vec::new(),
            expansion,
            rng: Rng(seed | 1),
            cycle: 0,
            ready: 0,
            wready: 0,
            errors: Vec::new(),
            grants: Vec::new(),
        };
        let zero = |w: u32| Logic::zero(w);
        let s = &mut b.sim;
        for (net, width) in [
            (b.n.clk, 1),
            (b.n.rst_n, 1),
            (b.n.cmd_valid, 3),
            (b.n.cmd_we, 3),
            (b.n.cmd_addr, 66),
            (b.n.cmd_len, 12),
            (b.n.wr_valid, 3),
            (b.n.wr_data, 54),
            (b.n.wr_be, 6),
            (b.n.req, 1),
            (b.n.we, 1),
            (b.n.addr, 24),
            (b.n.len, 3),
            (b.n.be, 4),
            (b.n.wdata, 32),
            (b.n.dword, 1),
            (b.n.mi_req, 1),
            (b.n.mi_we, 1),
            (b.n.mi_wdata, 32),
            (b.n.reg_req, 1),
            (b.n.reg_we, 1),
            (b.n.reg_addr, 18),
            (b.n.reg_wdata, 32),
            (b.n.dq_rise, 16),
        ] {
            s.set(net, zero(width));
        }
        s.run_for(HALF);
        for _ in 0..2 {
            s.run_for(HALF);
            s.set(b.n.clk, Logic::from_u64(1, 1));
            s.run_for(HALF);
            s.set(b.n.clk, Logic::from_u64(0, 1));
        }
        s.set(b.n.rst_n, Logic::from_u64(1, 1));
        // Every port wants the ninth bits with every command, until a
        // test says otherwise.
        s.set(b.n.cmd_nine, Logic::from_u64(7, 3));
        while b.get(b.n.init_done) == 0 {
            b.step();
            assert!(b.cycle < 5_000, "init_done never rose");
        }
        b
    }

    fn get(&self, net: NetHandle) -> u64 {
        let v = self.sim.get(net);
        v.to_u64()
            .unwrap_or_else(|| panic!("{} holds x: {v}", self.sim.net_name(net)))
    }

    fn set(&mut self, net: NetHandle, width: u32, value: u64) {
        self.sim.set(net, Logic::from_u64(value, width));
    }

    /// What a word of the console's memory holds, as a client reads it.
    fn held(&self, addr: u32) -> u16 {
        if !self.expansion && addr >= 0x20_0000 {
            return 0;
        }
        *self
            .shadow
            .get(&addr)
            .unwrap_or(&sdram_model::initial(addr))
    }

    /// A word's two ninth bits, as a port that reads them finds them:
    /// what was written, or what the part powered up with in the byte
    /// of the ninth region that is the word's.
    fn held9(&self, addr: u32) -> u8 {
        if !self.expansion && addr >= 0x20_0000 {
            return 0;
        }
        self.ninth.get(&addr).copied().unwrap_or_else(|| {
            let word = sdram_model::initial(NINTH_BASE + addr / 2);
            let byte = if addr & 1 == 0 { word >> 8 } else { word };
            u8::try_from(byte & 3).expect("two bits")
        })
    }

    /// One clock of the three raw clients, the controller and the part.
    fn step(&mut self) {
        let m = self.cycle;
        let mut valid = 0u64;
        let mut we = 0u64;
        let mut addr = Logic::zero(66);
        let mut len = 0u64;
        let mut wvalid = 0u64;
        let mut wdata = Logic::zero(54);
        let mut wbe = 0u64;
        for p in 0..3 {
            let stall = self.clients[p].stall;
            let hold_cmd = stall != 0 && self.rng.below(100) < stall;
            let hold_wr = stall != 0 && self.rng.below(100) < stall;
            let c = &mut self.clients[p];
            c.v_cmd = false;
            if let Some(r) = c.pending.front()
                && !hold_cmd
            {
                c.v_cmd = true;
                valid |= 1 << p;
                we |= u64::from(r.we) << p;
                let a = Logic::from_u64(u64::from(r.addr), 22);
                for bit in 0..22 {
                    addr.set_bit(n32(p) * 22 + bit, a.bit(bit));
                }
                len |= u64::from(r.words - 1) << (4 * p);
            }
            c.v_wr = false;
            if let Some(&(d, be)) = c.beats.front()
                && !hold_wr
            {
                c.v_wr = true;
                wvalid |= 1 << p;
                let v = Logic::from_u64(u64::from(d), 18);
                for bit in 0..18 {
                    wdata.set_bit(n32(p) * 18 + bit, v.bit(bit));
                }
                wbe |= u64::from(be) << (2 * p);
            }
        }
        let dq = match self.model.output(m) {
            Some(o) if o.masked == 0 => u64::from(o.value),
            _ => 0xDEAD,
        };
        self.set(self.n.cmd_valid, 3, valid);
        self.set(self.n.cmd_we, 3, we);
        self.sim.set(self.n.cmd_addr, addr);
        self.set(self.n.cmd_len, 12, len);
        self.set(self.n.wr_valid, 3, wvalid);
        self.sim.set(self.n.wr_data, wdata);
        self.set(self.n.wr_be, 6, wbe);
        self.set(self.n.dq_rise, 16, dq);
        self.sim.run_for(HALF);
        self.set(self.n.clk, 1, 1);
        self.sim.run_for(HALF);
        self.set(self.n.clk, 1, 0);

        // The handshakes that edge completed.
        for p in 0..3 {
            if self.clients[p].v_cmd && self.ready >> p & 1 == 1 {
                let r = self.clients[p].pending.pop_front().expect("a request");
                self.accept(p, &r);
            }
            if self.clients[p].v_wr && self.wready >> p & 1 == 1 {
                self.clients[p].beats.pop_front();
            }
        }
        self.ready = self.get(self.n.cmd_ready);
        self.wready = self.get(self.n.wr_ready);

        let rv = self.get(self.n.rd_valid);
        if rv != 0 {
            let rl = self.get(self.n.rd_last);
            let data = self.sim.get(self.n.rd_data);
            for p in 0..3 {
                if rv >> p & 1 == 0 {
                    continue;
                }
                let got: u32 = cast(field(&data, 18 * n32(p), 18));
                let last = rl >> p & 1 == 1;
                self.log.push((p, got));
                match self.clients[p].expect.pop_front() {
                    None => self
                        .errors
                        .push(format!("cycle {m}: port {p} got a word it never asked for")),
                    Some((want, want_last, at)) => {
                        if got != want || last != want_last {
                            self.errors.push(format!(
                                "cycle {m}: port {p} read {got:#07x} (last {last}) at word \
                                 {at:#x}, wanted {want:#07x} (last {want_last})"
                            ));
                        }
                    }
                }
            }
        }

        let pins = Pins {
            cke: self.get(self.n.cke) == 1,
            cs_n: self.get(self.n.cs_n) == 1,
            ras_n: self.get(self.n.ras_n) == 1,
            cas_n: self.get(self.n.cas_n) == 1,
            we_n: self.get(self.n.we_n) == 1,
            ba: cast(self.get(self.n.ba)),
            a: cast(self.get(self.n.a)),
            dqm: cast(self.get(self.n.dqm)),
            dq: cast(self.get(self.n.dq_o)),
            oe: self.get(self.n.dq_oe) == 1,
        };
        self.model.step(m + 1, pins);
        self.model.settle_output(m + 1);
        self.cycle += 1;
    }

    /// A command taken: a write's beats become owed and the shadow
    /// learns them; a read's words become expected, as the memory
    /// stands now — which is right because one transaction is in
    /// flight at a time.
    fn accept(&mut self, p: usize, r: &Req) {
        self.grants.push(p);
        if r.we {
            for (i, &(d, be)) in r.data.iter().enumerate() {
                let a = r.addr + n32(i);
                let mut v = self.held(a);
                if be & 2 != 0 {
                    v = (v & 0x00FF) | (w16(d) & 0xFF00);
                }
                if be & 1 != 0 {
                    v = (v & 0xFF00) | (w16(d) & 0x00FF);
                }
                if self.expansion || a < 0x20_0000 {
                    self.shadow.insert(a, v);
                    // Port 0 alone writes the ninth bits: a word it
                    // writes any byte of gets both, the bit of a byte
                    // it does not write as zero.
                    if p == 0 && be != 0 {
                        let hi = u8::from(d >> 17 & 1 != 0 && be & 2 != 0);
                        let lo = u8::from(d >> 16 & 1 != 0 && be & 1 != 0);
                        self.ninth.insert(a, hi << 1 | lo);
                    }
                }
                self.clients[p].beats.push_back((d, be));
            }
        } else {
            for i in 0..r.words {
                let a = r.addr + i;
                // Ports 0 and 1 read the ninth bits; port 2 reads
                // zeros there.
                let nine = if p < 2 { self.held9(a) } else { 0 };
                let v = u32::from(nine) << 16 | u32::from(self.held(a));
                self.clients[p].expect.push_back((v, i == r.words - 1, a));
            }
        }
    }

    fn busy(&self) -> bool {
        self.clients
            .iter()
            .any(|c| !c.pending.is_empty() || !c.beats.is_empty() || !c.expect.is_empty())
    }

    fn drain(&mut self, limit: u64) {
        let start = self.cycle;
        while self.busy() {
            self.step();
            assert!(
                self.cycle - start < limit,
                "the clients were not served in {limit} cycles"
            );
        }
        // A few idle cycles, so the last write reaches the part.
        for _ in 0..40 {
            self.step();
        }
    }

    fn check(&self) {
        assert!(
            self.model.errors.is_empty(),
            "the SDRAM model saw {} violation(s):\n  {}",
            self.model.errors.len(),
            self.model.errors.join("\n  ")
        );
        assert!(
            self.errors.is_empty(),
            "{} wrong read(s):\n  {}",
            self.errors.len(),
            self.errors.join("\n  ")
        );
    }

    /// A run of the processor's bus through `n64_rdram_cpu`, as
    /// `vr4300` makes one (its README, "The caches"): the request never
    /// dropped, and on the cycle after each word is taken the address
    /// four higher, `len` one less and, for a write, the next word.
    /// Returns what was read and the length of each command the
    /// adapter was granted meanwhile.
    fn cpu_line(&mut self, we: bool, addr: u32, data: &[u32]) -> (Vec<u32>, Vec<u64>) {
        let mut read = Vec::new();
        let mut commands = Vec::new();
        let words = data.len();
        let mut i = 0;
        self.set(self.n.req, 1, 1);
        self.set(self.n.we, 1, u64::from(we));
        self.set(self.n.be, 4, 0xF);
        while i < words {
            let at = addr + 4 * u32::try_from(i).expect("a few words");
            self.set(self.n.addr, 24, u64::from(at >> 2));
            self.set(self.n.len, 3, (words - 1 - i) as u64);
            self.set(self.n.wdata, 32, u64::from(data[i]));
            let mut waited = 0;
            loop {
                self.step();
                if self.get(self.n.c_cmd_valid) == 1 && self.get(self.n.a_cmd_ready) >> 3 & 1 == 1 {
                    commands.push(self.get(self.n.c_cmd_len));
                }
                if self.get(self.n.ready) == 1 {
                    read.push(cast(self.get(self.n.rdata)));
                    // The edge that sees `ready` is the transfer; the
                    // next word is shown after it.
                    self.step();
                    break;
                }
                waited += 1;
                assert!(
                    waited < 400,
                    "word {i} of the line at {addr:#x} was never answered"
                );
            }
            i += 1;
        }
        self.set(self.n.req, 1, 0);
        self.set(self.n.len, 3, 0);
        (read, commands)
    }

    /// One word of the processor's bus through `n64_rdram_cpu`.
    fn cpu(&mut self, we: bool, addr: u32, be: u64, wdata: u32) -> u32 {
        self.set(self.n.req, 1, 1);
        self.set(self.n.we, 1, u64::from(we));
        self.set(self.n.addr, 24, u64::from(addr >> 2));
        self.set(self.n.be, 4, be);
        self.set(self.n.wdata, 32, u64::from(wdata));
        // A write repeated by MI's mode is up to 64 transactions.
        for _ in 0..2_000 {
            self.step();
            if self.get(self.n.ready) == 1 {
                let value: u32 = cast(self.get(self.n.rdata));
                // The edge that sees `ready` is the transfer.
                self.step();
                self.set(self.n.req, 1, 0);
                return value;
            }
        }
        panic!("the processor's access at {addr:#x} was never answered");
    }

    /// One access to MI_MODE.
    fn mi_mode(&mut self, write: Option<u32>) -> u32 {
        self.set(self.n.mi_req, 1, 1);
        self.set(self.n.mi_we, 1, u64::from(write.is_some()));
        self.set(self.n.mi_wdata, 32, u64::from(write.unwrap_or(0)));
        for _ in 0..20 {
            self.step();
            if self.get(self.n.mi_ready) == 1 {
                let value: u32 = cast(self.get(self.n.mi_rdata));
                self.step();
                self.set(self.n.mi_req, 1, 0);
                return value;
            }
        }
        panic!("MI_MODE was never answered");
    }

    /// One access to the RI's registers.
    fn reg(&mut self, we: bool, offset: u32, wdata: u32) -> u32 {
        self.set(self.n.reg_req, 1, 1);
        self.set(self.n.reg_we, 1, u64::from(we));
        self.set(self.n.reg_addr, 18, u64::from(offset >> 2));
        self.set(self.n.reg_wdata, 32, u64::from(wdata));
        for _ in 0..20 {
            self.step();
            if self.get(self.n.reg_ready) == 1 {
                let value: u32 = cast(self.get(self.n.reg_rdata));
                self.step();
                self.set(self.n.reg_req, 1, 0);
                return value;
            }
        }
        panic!("the register access at {offset:#x} was never answered");
    }

    /// A word of the SDRAM, if anything wrote it.
    fn stored(&self, word: u32) -> Option<u16> {
        self.model.mem.get(&word).copied()
    }
}

fn write_req(rng: &mut Rng, addr: u32, words: u32, partial: bool) -> Req {
    let data = (0..words)
        .map(|_| {
            // All eighteen bits, whoever writes: a port that may not
            // write the ninth bits has them ignored.
            let d = (rng.next() & 0x3_FFFF) as u32;
            let be = if partial {
                1 + cast::<u8>(rng.below(3))
            } else {
                3
            };
            (d, be)
        })
        .collect();
    Req {
        we: true,
        addr,
        data,
        words,
    }
}

fn read_req(addr: u32, words: u32) -> Req {
    Req {
        we: false,
        addr,
        data: Vec::new(),
        words,
    }
}

#[test]
fn clients_read_back_what_was_written() {
    check_random_bursts(design8());
    check_random_bursts(&bench_design(true, 2));
}

fn check_random_bursts(design: &Design) {
    let mut b = Bench::new(design, true, 0xC0FF_EE11);
    // A few rows, in several SDRAM banks and at both ends of the
    // console's memory, so that rows are opened and closed.
    let rows: [u32; 6] = [
        0x00_0000, 0x00_0200, 0x00_0600, 0x12_3400, 0x20_0000, 0x3F_FE00,
    ];
    for client in &mut b.clients {
        client.stall = 30;
    }
    for _ in 0..360 {
        let p: usize = cast(b.rng.below(3));
        let words = 1 + cast::<u32>(b.rng.below(16));
        let row = rows[cast::<usize>(b.rng.below(6))];
        // Never across a 512-word row: the port's rule.
        let addr = row + cast::<u32>(b.rng.below(u64::from(512 - words + 1)));
        let req = if b.rng.below(2) == 0 {
            let partial = b.rng.below(3) == 0;
            write_req(&mut b.rng, addr, words, partial)
        } else {
            read_req(addr, words)
        };
        b.clients[p].pending.push_back(req);
    }
    b.drain(200_000);
    b.check();
    // Every word the clients believe they wrote is in the SDRAM at the
    // console's own address, the lower address in bits 15:8 — the
    // shadow was built with `wr_be[1]` as the upper byte, so equality
    // says so.
    assert!(
        b.shadow.len() > 500,
        "only {} words written",
        b.shadow.len()
    );
    for (&addr, &want) in &b.shadow {
        // A word written only in part has the part's power-up contents
        // in its other byte, which the model and the shadow both take
        // from the same hash.
        let got = b.stored(addr).unwrap_or_else(|| sdram_model::initial(addr));
        assert_eq!(got, want, "SDRAM word {addr:#x}");
    }
    // And the ninth bits port 0 wrote are in the ninth region, a byte a
    // word: the even word of a pair in bits 9:8, the odd one in 1:0.
    assert!(
        b.ninth.len() > 150,
        "only {} words' ninth bits written",
        b.ninth.len()
    );
    for (&addr, &want) in &b.ninth {
        let at = NINTH_BASE + addr / 2;
        let word = b.stored(at).unwrap_or_else(|| sdram_model::initial(at));
        let got = if addr & 1 == 0 { word >> 8 } else { word } & 3;
        assert_eq!(got, u16::from(want), "the ninth bits of word {addr:#x}");
    }
    println!(
        "{} words written and {} words' ninth bits, in {} clocks",
        b.shadow.len(),
        b.ninth.len(),
        b.cycle
    );
}

#[test]
fn the_lowest_numbered_port_is_served_first() {
    let mut b = Bench::new(design8(), true, 5);
    // Port 2 asks first and has asked for some cycles when 1 and then 0
    // join: it is served, since it was alone, and after that the order
    // is 0, 1, 2 however the requests arrived.
    for i in 0..4 {
        b.clients[2].pending.push_back(read_req(0x100 + 16 * i, 4));
    }
    b.step();
    for i in 0..4 {
        b.clients[1].pending.push_back(read_req(0x300 + 16 * i, 4));
        b.clients[0].pending.push_back(read_req(0x500 + 16 * i, 4));
    }
    b.drain(20_000);
    b.check();
    assert_eq!(b.grants, vec![2, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2]);

    // And the processor's port is below all three.
    b.grants.clear();
    for i in 0..3 {
        b.clients[2].pending.push_back(read_req(0x700 + 16 * i, 8));
    }
    let before = b.cycle;
    b.cpu(false, 0x1000, 0, 0);
    let waited = b.cycle - before;
    assert_eq!(b.grants, vec![2, 2, 2], "the clients went first");
    assert!(
        b.clients[2].expect.is_empty(),
        "the processor overtook a client"
    );
    println!("the processor waited {waited} clocks behind three bursts of eight");
    b.check();
}

/// A processor word and a steady stream of sixteen-word bursts compete
/// on the same SDRAM bank. Check both the CPU latency and all the data.
#[test]
fn a_stream_of_bursts_leaves_room_for_the_processor() {
    let aged = bench_design(true, 2);
    let run = |design| {
        let mut b = Bench::new(design, true, 5);
        for i in 0..12 {
            b.clients[2].pending.push_back(read_req(0x100 + 16 * i, 16));
        }
        let start = b.cycle;
        let word = b.cpu(false, 0x200, 0, 0);
        let waited = b.cycle - start;
        assert_eq!(
            word,
            (u32::from(b.held(0x100)) << 16) | u32::from(b.held(0x101))
        );
        b.drain(20_000);
        assert_eq!(b.grants, vec![2; 12]);
        b.check();
        waited
    };
    let fixed_wait = run(design8());
    let aged_wait = run(&aged);
    println!(
        "CPU read amid twelve bursts of sixteen words took {fixed_wait} clocks with fixed priority and {aged_wait} with CPU_BYPASS=2"
    );
    assert!(aged_wait * 2 < fixed_wait);
}

#[test]
fn the_processors_word_goes_in_big_end_first() {
    let mut b = Bench::new(design8(), true, 9);
    let at = 0x0001_2340;
    b.cpu(true, at, 0xF, 0x1122_3344);
    assert_eq!(b.cpu(false, at, 0, 0), 0x1122_3344);
    // The byte at the lowest address is bits 31:24 of the word and
    // bits 15:8 of the first SDRAM word.
    for _ in 0..40 {
        b.step();
    }
    assert_eq!(b.stored(at / 2), Some(0x1122));
    assert_eq!(b.stored(at / 2 + 1), Some(0x3344));
    // Each byte enable alone: `be[3]` is the lowest address.
    for (be, want) in [
        (0x8u64, 0xAA22_3344u32),
        (0x4, 0xAABB_3344),
        (0x2, 0xAABB_CC44),
        (0x1, 0xAABB_CCDD),
    ] {
        b.cpu(true, at, be, 0xAABB_CCDD);
        assert_eq!(b.cpu(false, at, 0, 0), want, "after byte enable {be:#x}");
    }
    // The neighbours are untouched.
    assert_eq!(b.stored(at / 2 - 1), None);
    assert_eq!(b.stored(at / 2 + 2), None);
    b.check();
}

#[test]
fn a_cache_line_is_one_transaction() {
    let mut b = Bench::new(design8(), true, 21);
    let mut rng = Rng(0x51CE);
    // A data line of sixteen bytes, an instruction line of thirty-two,
    // and one that ends on the last word of a 512-word row.
    for (at, words) in [(0x0004_5670u32, 4usize), (0x0012_3460, 8), (0x0000_03E0, 8)] {
        let line: Vec<u32> = (0..words).map(|_| cast(rng.next() & 0xFFFF_FFFF)).collect();
        let (_, commands) = b.cpu_line(true, at, &line);
        assert_eq!(
            commands,
            vec![2 * words as u64 - 1],
            "the write of {words} words at {at:#x} was not one command of all of them"
        );
        let (read, commands) = b.cpu_line(false, at, &vec![0; words]);
        assert_eq!(read, line, "the line at {at:#x} read back");
        assert_eq!(commands, vec![2 * words as u64 - 1], "the read at {at:#x}");
        // A word at a time it is the same memory.
        for (i, want) in line.iter().enumerate() {
            let a = at + 4 * u32::try_from(i).expect("a few");
            assert_eq!(b.cpu(false, a, 0, 0), *want, "word {i} alone");
        }
        for _ in 0..40 {
            b.step();
        }
        for (i, want) in line.iter().enumerate() {
            let w = at / 2 + 2 * u32::try_from(i).expect("a few");
            assert_eq!(
                b.stored(w),
                Some(w16(*want >> 16)),
                "the SDRAM's word {w:#x}"
            );
            assert_eq!(
                b.stored(w + 1),
                Some(w16(*want)),
                "the SDRAM's word {:#x}",
                w + 1
            );
        }
        assert_eq!(b.stored(at / 2 - 1), None, "the word before the line");
        assert_eq!(
            b.stored(at / 2 + 2 * u32::try_from(words).expect("a few")),
            None,
            "the word after it"
        );
    }
    // Beyond the port a line is still answered, a word at a time, with
    // no command at all.
    let (read, commands) = b.cpu_line(false, 0x0080_0000, &[0; 4]);
    assert_eq!(read, vec![0; 4]);
    assert!(
        commands.is_empty(),
        "a command for memory that is not there"
    );
    b.check();
}

#[test]
fn above_eight_megabytes_nothing_answers() {
    let mut b = Bench::new(design8(), true, 13);
    assert_eq!(b.reg(false, 0x18, 0), 0, "RI_ERROR at reset");
    let words = b.model.mem.len();
    b.cpu(true, 0x0080_0000, 0xF, 0xDEAD_BEEF);
    assert_eq!(b.cpu(false, 0x0080_0000, 0, 0), 0);
    assert_eq!(b.cpu(false, 0x03EF_FFFC, 0, 0), 0);
    for _ in 0..40 {
        b.step();
    }
    assert_eq!(b.model.mem.len(), words, "something was written");
    // "Over ... Set when reading/writing any addresses in the range
    // 0x0080 0000 to 0x03EF FFFF".
    assert_eq!(b.reg(false, 0x18, 0), 4);
    // The last word below it is ordinary memory.
    b.cpu(true, 0x007F_FFFC, 0xF, 0x0BAD_CAFE);
    assert_eq!(b.cpu(false, 0x007F_FFFC, 0, 0), 0x0BAD_CAFE);
    // "Writing any value this register will clear any errors."
    b.reg(true, 0x18, 0);
    assert_eq!(b.reg(false, 0x18, 0), 0);
    b.check();
}

#[test]
fn without_the_expansion_pak_the_upper_half_is_not_there() {
    let mut b = Bench::new(design4(), false, 17);
    let written = b.model.mem.len();
    // Below 4 MiB it is memory; from 4 MiB it is not.
    let w0 = write_req(&mut b.rng, 0x1F_FFF0, 16, false);
    let w1 = write_req(&mut b.rng, 0x20_0000, 16, false);
    let w2 = write_req(&mut b.rng, 0x3F_FE00, 5, true);
    b.clients[0].pending.push_back(w0);
    b.clients[0].pending.push_back(w1);
    b.clients[1].pending.push_back(w2);
    b.clients[0].pending.push_back(read_req(0x1F_FFF0, 16));
    // "reads will return zero, and writes will be ignored": sixteen
    // zeros with `rd_last` on the sixteenth, which the bench expects
    // of an address `held` says is not there.
    b.clients[0].pending.push_back(read_req(0x20_0000, 16));
    b.clients[2].pending.push_back(read_req(0x3F_FE00, 1));
    b.drain(20_000);
    b.check();
    // Port 0 writes the ninth bits too: the lower burst is its sixteen
    // words and the eight of the ninth region that hold their pairs,
    // and the upper one is neither.
    assert_eq!(
        b.model.mem.len(),
        written + 16 + 8,
        "only the lower burst was stored"
    );
    assert!(b.stored(NINTH_BASE + 0x0F_FFF8).is_some());
    assert!(b.stored(NINTH_BASE + 0x10_0000).is_none());
    assert!(b.stored(0x20_0000).is_none());
    // "MissingAck. Set when RI doesn't see an Ack (like when no RDRAM
    // device was mapped to that address)."
    assert_eq!(b.reg(false, 0x18, 0), 1);
    b.reg(true, 0x18, 0xFFFF_FFFF);
    assert_eq!(b.reg(false, 0x18, 0), 0);
    // The processor sees the same.
    b.cpu(true, 0x0040_0000, 0xF, 0x1234_5678);
    assert_eq!(b.cpu(false, 0x0040_0000, 0, 0), 0);
    assert_eq!(b.reg(false, 0x18, 0), 1);
    b.check();
}

#[test]
fn the_ri_registers_hold_what_software_writes() {
    let mut b = Bench::new(design8(), true, 21);
    // At reset: everything zero but RI_LATENCY ("Defaults to 0xf") and
    // RI_CURRENT_LOAD's two bits that read one.
    let reset = [0, 0, 6, 0, 0, 0xF, 0, 0];
    for (i, want) in reset.iter().enumerate() {
        assert_eq!(b.reg(false, 4 * n32(i), 0), *want, "register {i} at reset");
    }
    // Widths: MODE 4 bits, CONFIG 7, SELECT 8, REFRESH 23, LATENCY 4.
    for (offset, mask) in [
        (0x00u32, 0xFu32),
        (0x04, 0x7F),
        (0x0C, 0xFF),
        (0x10, 0x007F_FFFF),
        (0x14, 0xF),
    ] {
        b.reg(true, offset, 0xFFFF_FFFF);
        assert_eq!(b.reg(false, offset, 0), mask, "register {offset:#x}");
        b.reg(true, offset, 0);
        assert_eq!(b.reg(false, offset, 0), 0, "register {offset:#x}");
    }
    // What the boot stub leaves, and the mirror every 0x20 bytes.
    b.reg(true, 0x0C, 0x14);
    b.reg(true, 0x00, 0x0E);
    b.reg(true, 0x10, 0x0006_3634);
    assert_eq!(b.reg(false, 0x0C, 0), 0x14);
    assert_eq!(b.reg(false, 0x2C, 0), 0x14);
    assert_eq!(b.reg(false, 0xF_FFE0 + 0x10, 0), 0x0006_3634);
    // RI_CURRENT_LOAD "returns a collection of bits from other
    // registers": RI_ERROR's Ack, two ones, RI_MODE's STOP_R,
    // RI_SELECT's TSEL[0].
    assert_eq!(b.reg(false, 0x08, 0), 0b11110);
    b.reg(true, 0x00, 0x06);
    assert_eq!(b.reg(false, 0x08, 0), 0b10110);
    // A write to it is taken and changes nothing.
    b.reg(true, 0x08, 0xFFFF_FFFF);
    assert_eq!(b.reg(false, 0x08, 0), 0b10110);
    // RI_BANK_STATUS reads zero: no banks are tracked.
    b.reg(true, 0x1C, 0xFFFF_FFFF);
    assert_eq!(b.reg(false, 0x1C, 0), 0);
    b.check();
}

/// MI's repeat mode on the path it acts on: `n64_mi` holds the armed bit
/// and the count, `n64_rdram_cpu` writes the run. The reference is the
/// executor (`tests/n64/machine.rs`, `Console::mi_repeat`), on which
/// n64-systemtest's five tests of the mode pass: each case is made on
/// both and the three 2 KiB around the store compared, every word.
///
/// Catches: a run begun or ended at the wrong byte, a byte enable wrong
/// at either end, the wrong half of the bus in a word, a run that does
/// not wrap inside its 2 KiB or wraps somewhere else, the second half
/// of a doubleword not written or written over the first, the mode not
/// used up by the write or used up by one that is not to RDRAM, a count
/// that ends before the store begins writing anything.
///
/// Does not catch: what the executor has wrong — it is held to the ROM,
/// whose tests are SB, SH, SW and SD at sixteen starts and every length,
/// and one wrap; a cache line written back while armed, which this
/// drives only as the first word of a run and which nothing measured; a
/// read while armed, which the wiki says can hang a console and which
/// here is an ordinary read.
#[test]
fn a_repeated_write_is_the_run_the_executor_writes() {
    const BLOCK: u32 = 0x0012_3000;
    let mut b = Bench::new(design8(), true, 77);
    let mut m = Machine::new(&[0; 0x1000]);
    // Three 2 KiB, the one written in and its neighbours, filled alike
    // on both: on the RTL through a port, sixteen words at a time.
    for word in 0..3 * 0x400u32 {
        let at = BLOCK - 0x800 + 2 * word;
        let pattern = |w: u32| u32::from(w16(w.wrapping_mul(0x9E37) ^ 0x5A5A));
        if word % 2 == 0 {
            m.bus
                .set_rdram_word(at, pattern(word) << 16 | pattern(word + 1));
        }
        if word % 16 == 0 {
            let data = (word..word + 16).map(|w| (pattern(w), 3)).collect();
            b.clients[2].pending.push_back(Req {
                we: true,
                addr: at / 2,
                data,
                words: 16,
            });
        }
    }
    b.drain(40_000);
    let compare = |b: &Bench, m: &Machine, what: &str| {
        for word in 0..3 * 0x400u32 {
            let at = BLOCK - 0x800 + 2 * word;
            let theirs = u16::from(m.bus.rdram_byte(at)) << 8 | u16::from(m.bus.rdram_byte(at + 1));
            assert_eq!(
                b.stored(at / 2),
                Some(theirs),
                "{what}: RDRAM at {at:#x} is not the executor's"
            );
        }
    };
    compare(&b, &m, "before anything");

    let mut cases = 0;
    let mut written = 0u32;
    // (bytes stored, how many of them fit a doubleword pair)
    for (size, starts) in [(1u32, 16u32), (2, 8), (4, 4), (8, 2)] {
        for count in [0u32, 1, 2, 5, 7, 8, 15, 16, 63, 100, 127] {
            for at_end in [false, true] {
                for k in 0..starts {
                    // In the middle of the 2 KiB, or with its end in
                    // the second doubleword of the pair.
                    let pa = BLOCK + if at_end { 0x7F0 } else { 0x230 } + k * size;
                    let value = b.rng.next();
                    let (hi, lo): (u32, u32) = (cast(value >> 32), cast(value & 0xFFFF_FFFF));
                    let mode = 0x100 | count;
                    m.bus.write(0x0430_0000, mode, 0xF);
                    b.mi_mode(Some(mode));
                    assert_eq!(b.mi_mode(None), 0x80 | count, "armed");
                    let before: u32 = (0..0x800)
                        .map(|i| u32::from(m.bus.rdram_byte(BLOCK + i)))
                        .sum();
                    // The enables of a store of `size` bytes at `pa`,
                    // `be[3]` the lowest address.
                    let be: u32 = match size {
                        1 => 8 >> (pa & 3),
                        2 => 0xC >> (pa & 2),
                        _ => 0xF,
                    };
                    b.set(b.n.dword, 1, u64::from(size == 8));
                    m.bus
                        .write(pa & !3, hi, u8::try_from(be).expect("four bits"));
                    b.cpu(true, pa & !3, u64::from(be), hi);
                    if size == 8 {
                        m.bus.write_second(pa + 4, lo, 0xF);
                        b.cpu(true, pa + 4, 0xF, lo);
                    }
                    b.set(b.n.dword, 1, 0);
                    for _ in 0..40 {
                        b.step();
                    }
                    assert_eq!(b.mi_mode(None), count, "used up");
                    assert_eq!(m.bus.read(0x0430_0000), count, "and on the executor");
                    let what = format!("{size} byte(s) at {pa:#x}, count {count}");
                    compare(&b, &m, &what);
                    let after: u32 = (0..0x800)
                        .map(|i| u32::from(m.bus.rdram_byte(BLOCK + i)))
                        .sum();
                    written += u32::from(before != after);
                    cases += 1;
                }
            }
        }
    }
    // A store that is not to RDRAM does not use the mode up: beyond the
    // port it is dropped, and the next one to RDRAM is the run.
    m.bus.write(0x0430_0000, 0x100 | 11, 0xF);
    b.mi_mode(Some(0x100 | 11));
    m.bus.write(0x0080_0000, 0x1111_2222, 0xF);
    b.cpu(true, 0x0080_0000, 0xF, 0x1111_2222);
    assert_eq!(b.mi_mode(None), 0x80 | 11, "still armed");
    assert_eq!(m.bus.read(0x0430_0000), 0x80 | 11);
    // Nor does a read, here: it is an ordinary read.
    assert_eq!(
        b.cpu(false, BLOCK + 0x100, 0, 0),
        m.bus.read(BLOCK + 0x100),
        "a read while armed"
    );
    assert_eq!(b.mi_mode(None), 0x80 | 11, "still armed after a read");
    m.bus.write(BLOCK + 0x104, 0xCAFE_F00D, 0xF);
    b.cpu(true, BLOCK + 0x104, 0xF, 0xCAFE_F00D);
    for _ in 0..40 {
        b.step();
    }
    assert_eq!(b.mi_mode(None), 11);
    compare(&b, &m, "after a store beyond the port and a read");
    // An ordinary store afterwards is one word again.
    m.bus.write(BLOCK + 0x300, 0x0123_4567, 0xF);
    b.cpu(true, BLOCK + 0x300, 0xF, 0x0123_4567);
    for _ in 0..40 {
        b.step();
    }
    compare(&b, &m, "an ordinary store afterwards");
    b.check();
    assert!(
        written > cases / 2,
        "only {written} of {cases} runs wrote anything"
    );
    println!(
        "{cases} repeated stores, {written} of which changed memory, in {} clocks",
        b.cycle
    );
}

/// The ninth bits: stored for the ports the parameters name, in the
/// region the README gives. This test was `the_ninth_bits_are_not_stored`
/// and pinned that a ninth bit written read back as zero; it now pins
/// the opposite, value by value.
///
/// Catches: the bits lost or stored for the wrong word or the wrong
/// byte of a word; a port that should not see them seeing them, or one
/// that should not write them writing them; a write by such a port, or
/// by the processor, disturbing them; the pair of a word of which one
/// byte is written; a burst that begins at an odd word, whose pairs sit
/// across the SDRAM's words, read back from an even one and from the odd
/// one; the place of each pair in the SDRAM.
///
/// Does not catch: whether a console keeps a word's ninth bits when the
/// processor writes the word — that they are kept here is this
/// package's choice and its README says so; anything about what the RDP
/// puts in them.
#[test]
fn the_ninth_bits_are_stored_for_the_ports_that_have_them() {
    let mut b = Bench::new(design8(), true, 25);
    let write = |b: &mut Bench, p: usize, addr: u32, data: Vec<(u32, u8)>| {
        let words = n32(data.len());
        b.clients[p].pending.push_back(Req {
            we: true,
            addr,
            data,
            words,
        });
        b.drain(5_000);
    };
    // What port `p` reads of `words` words from `addr`.
    let read = |b: &mut Bench, p: usize, addr: u32, words: u32| -> Vec<u32> {
        b.log.clear();
        b.clients[p].pending.push_back(read_req(addr, words));
        b.drain(5_000);
        assert!(b.log.iter().all(|&(port, _)| port == p));
        b.log.iter().map(|&(_, word)| word).collect()
    };

    // Port 0 writes them, and they are read back; port 1 sees them and
    // port 2 does not.
    write(&mut b, 0, 0x4000, vec![(0x3_1234, 3), (0x1_5678, 3)]);
    assert_eq!(read(&mut b, 0, 0x4000, 2), [0x3_1234, 0x1_5678]);
    assert_eq!(read(&mut b, 1, 0x4000, 2), [0x3_1234, 0x1_5678]);
    assert_eq!(read(&mut b, 2, 0x4000, 2), [0x0_1234, 0x0_5678]);
    // In the SDRAM: the data where it always was, and the two pairs in
    // one word of the ninth region, the even word's in the upper byte.
    assert_eq!(b.stored(0x4000), Some(0x1234));
    assert_eq!(b.stored(0x4001), Some(0x5678));
    assert_eq!(b.stored(NINTH_BASE + 0x2000), Some(0x0301));

    // A port with neither parameter writes the words and leaves their
    // ninth bits; so does the processor; so does a port that only reads
    // them, whatever it puts on bits 17:16.
    write(&mut b, 2, 0x4000, vec![(0x3_AAAA, 3), (0x3_BBBB, 3)]);
    assert_eq!(read(&mut b, 0, 0x4000, 2), [0x3_AAAA, 0x1_BBBB]);
    b.cpu(true, 0x8000, 0xF, 0xCCCC_DDDD);
    // (The bench's own account of memory does not follow the processor.)
    b.shadow.insert(0x4000, 0xCCCC);
    b.shadow.insert(0x4001, 0xDDDD);
    assert_eq!(read(&mut b, 1, 0x4000, 2), [0x3_CCCC, 0x1_DDDD]);
    write(&mut b, 1, 0x4000, vec![(0x0_1111, 3), (0x2_2222, 3)]);
    assert_eq!(read(&mut b, 0, 0x4000, 2), [0x3_1111, 0x1_2222]);
    assert_eq!(b.stored(NINTH_BASE + 0x2000), Some(0x0301));

    // One byte of a word: its bit as given, the other byte's as zero.
    write(&mut b, 0, 0x4000, vec![(0x3_00EE, 1)]);
    write(&mut b, 0, 0x4001, vec![(0x3_7700, 2)]);
    assert_eq!(read(&mut b, 0, 0x4000, 2), [0x1_11EE, 0x2_7722]);
    // And a beat with no byte enabled leaves the pair alone.
    write(&mut b, 0, 0x4000, vec![(0x2_0000, 0), (0x1_0000, 0)]);
    assert_eq!(read(&mut b, 1, 0x4000, 2), [0x1_11EE, 0x2_7722]);

    // A command without `cmd_nine` is an ordinary one, on a port that
    // has the ninth bits too: its write leaves them and its read gets
    // zeros. (The bench's own account knows nothing of that wire, so
    // these go round it: `log` is what was read.)
    b.set(b.n.cmd_nine, 3, 0);
    b.clients[0].pending.push_back(Req {
        we: true,
        addr: 0x4000,
        data: vec![(0x2_3333, 3), (0x1_4444, 3)],
        words: 2,
    });
    b.drain(5_000);
    b.log.clear();
    b.errors.clear();
    b.clients[1].pending.push_back(read_req(0x4000, 2));
    b.drain(5_000);
    assert_eq!(b.log, [(1, 0x0_3333), (1, 0x0_4444)]);
    b.errors.clear();
    b.ninth.insert(0x4000, 1);
    b.ninth.insert(0x4001, 2);
    b.set(b.n.cmd_nine, 3, 7);
    assert_eq!(read(&mut b, 0, 0x4000, 2), [0x1_3333, 0x2_4444]);

    // Sixteen words from an odd one: nine words of the ninth region,
    // the first and the last written in one byte only.
    let burst: Vec<(u32, u8)> = (0..16u32)
        .map(|i| (((i * 7 + 1) % 4) << 16 | i, 3))
        .collect();
    let want: Vec<u32> = burst.iter().map(|&(d, _)| d).collect();
    write(&mut b, 0, 0x4202, vec![(0x3_FFFF, 3)]);
    write(&mut b, 0, 0x4213, vec![(0x3_FFFF, 3)]);
    write(&mut b, 0, 0x4203, burst);
    assert_eq!(read(&mut b, 1, 0x4203, 16), want);
    // From the even word below, which the burst must not have touched,
    // and from an odd word up to the word above it, likewise.
    let around = read(&mut b, 0, 0x4202, 16);
    assert_eq!(around[0], 0x3_FFFF);
    assert_eq!(around[1..], want[..15]);
    assert_eq!(read(&mut b, 0, 0x4211, 3), [want[14], want[15], 0x3_FFFF]);
    b.check();
}

// ---------------------------------------------------------------------------
// Save-state round-trip
// ---------------------------------------------------------------------------

/// `n64_rdram` alone with the save-state port built. Two ports; port 0
/// reads the ninth bits, so a read on it is a ninth-region burst followed
/// by the data burst, which fills the ninth-bit buffer richly.
fn ss_design() -> &'static Design {
    static DESIGN: OnceLock<Design> = OnceLock::new();
    DESIGN.get_or_init(|| {
        n64_bench::elaborate_top(
            &n64_bench::package("ip/memory/n64_rdram"),
            "n64_rdram",
            &[
                ("SS_ENABLE", "1".to_owned()),
                ("NPORTS", "2".to_owned()),
                ("NINTH_RD", "1".to_owned()),
                ("NINTH_WR", "0".to_owned()),
                ("EXPANSION", "1".to_owned()),
            ],
        )
    })
}

/// What the downstream `sdram_burst` client port is in the middle of.
/// Nothing but reads here: a grant after a short wait, then words.
#[derive(Clone, Copy)]
enum M {
    Idle,
    Granting(u64),
    Reading { left: u32, wait: u32 },
}

/// `n64_rdram` on the compiled simulator with a small, deterministic
/// model of its one downstream SDRAM port, which the test can snapshot so
/// a replay sees the same answers.
struct Rd<'d> {
    sim: CompiledSim<'d>,
    m: M,
    rng: u64,
    /// A running read-data counter, so each word is its own value.
    rdc: u64,
    nets: RdNets,
}

struct RdNets {
    m_cmd_valid: NetHandle,
    m_cmd_len: NetHandle,
    state: NetHandle,
    ss_o: NetHandle,
    ss_i: NetHandle,
    ss_we: NetHandle,
}

impl<'d> Rd<'d> {
    fn reset(design: &'d Design) -> Rd<'d> {
        let options = CompileOptions {
            zero_init: true,
            ..CompileOptions::default()
        };
        let sim = CompiledSim::new(design, options).unwrap_or_else(|problems| {
            let why: Vec<String> = problems.iter().map(ToString::to_string).collect();
            panic!("n64_rdram does not qualify:\n  {}", why.join("\n  "))
        });
        let net = |name: &str| {
            let path = format!("{}.{name}", sim.top_name());
            sim.net(&path).unwrap_or_else(|| panic!("no net `{path}`"))
        };
        let nets = RdNets {
            m_cmd_valid: net("m_cmd_valid"),
            m_cmd_len: net("m_cmd_len"),
            state: net("state"),
            ss_o: net("ss_o"),
            ss_i: net("ss_i"),
            ss_we: net("ss_we"),
        };
        let mut rd = Rd {
            sim,
            m: M::Idle,
            rng: 0x1234_5678_9ABC_DEF1,
            rdc: 0,
            nets,
        };
        // Zero the inputs and release reset after two edges.
        let names: Vec<String> = rd
            .sim
            .nets()
            .into_iter()
            .map(|(name, _)| name)
            .filter(|name| name.matches('.').count() == 1)
            .collect();
        for name in names {
            if let Some(h) = rd.sim.net(&name)
                && rd.sim.is_settable(h)
            {
                let width = rd.sim.get(h).width();
                rd.sim.set(h, Logic::zero(width));
            }
        }
        rd.sim.step();
        rd.sim.step();
        rd.set("rst_n", 1, 1);
        rd
    }

    fn new(design: &'d Design) -> Rd<'d> {
        let mut rd = Self::reset(design);
        // Port 0: a read of eight words at word 0x100, with the ninth
        // bits (cmd_nine bit 0). Held for the whole run, so when one read
        // ends the arbiter grants it again.
        rd.set("cmd_valid", 2, 0b01);
        rd.set("cmd_we", 2, 0b00);
        rd.set("cmd_addr", 44, 0x100);
        rd.set("cmd_len", 8, 7);
        rd.set("cmd_nine", 2, 0b01);
        rd
    }

    fn set(&mut self, name: &str, width: u32, value: u64) {
        let path = format!("{}.{name}", self.sim.top_name());
        let net = self
            .sim
            .net(&path)
            .unwrap_or_else(|| panic!("no net `{path}`"));
        self.sim.set(net, Logic::from_u64(value, width));
    }

    fn u(&mut self, net: NetHandle) -> u64 {
        self.sim.get(net).to_u64().expect("no x")
    }

    /// The model's side of one cycle, then the edge. The model reads the
    /// DUT's `m_*` outputs this cycle and drives the answers it samples at
    /// the edge.
    fn clock(&mut self) {
        let cmd_valid = self.u(self.nets.m_cmd_valid) == 1;
        let mut d_cmd_ready = false;
        let mut d_rd: Option<(u16, bool)> = None;
        self.m = match self.m {
            M::Idle => {
                if cmd_valid {
                    M::Granting(self.rng % 3)
                } else {
                    M::Idle
                }
            }
            M::Granting(0) => {
                d_cmd_ready = true;
                let len = u32::try_from(self.u(self.nets.m_cmd_len)).expect("4 bits") + 1;
                M::Reading { left: len, wait: 2 }
            }
            M::Granting(n) => M::Granting(n - 1),
            M::Reading { left, wait } => {
                if wait > 0 {
                    M::Reading {
                        left,
                        wait: wait - 1,
                    }
                } else {
                    let word = u16::try_from((self.rdc.wrapping_mul(0x1111) + 0x1234) & 0xFFFF)
                        .expect("sixteen bits");
                    self.rdc += 1;
                    d_rd = Some((word, left == 1));
                    self.rng ^= self.rng << 13;
                    self.rng ^= self.rng >> 7;
                    self.rng ^= self.rng << 17;
                    if left == 1 {
                        M::Idle
                    } else {
                        M::Reading {
                            left: left - 1,
                            wait: u32::try_from(self.rng % 2).expect("bit"),
                        }
                    }
                }
            }
        };
        self.set("m_cmd_ready", 1, u64::from(d_cmd_ready));
        self.set("m_wr_ready", 1, 0);
        let (valid, data, last) = match d_rd {
            Some((w, l)) => (1, u64::from(w), u64::from(l)),
            None => (0, 0, 0),
        };
        self.set("m_rd_valid", 1, valid);
        self.set("m_rd_data", 16, data);
        self.set("m_rd_last", 1, last);
        self.sim.step();
    }

    fn state(&mut self) -> u64 {
        self.sim.get(self.nets.state).to_u64().expect("no x")
    }

    fn ss_o(&mut self) -> Logic {
        self.sim.get(self.nets.ss_o)
    }
}

fn aged_design(bypass: u32) -> Design {
    n64_bench::elaborate_top(
        &n64_bench::package("ip/memory/n64_rdram"),
        "n64_rdram",
        &[
            ("SS_ENABLE", "1".to_owned()),
            ("NPORTS", "7".to_owned()),
            ("NINTH_WR", "4".to_owned()),
            ("CPU_BYPASS", bypass.to_string()),
        ],
    )
}

/// The CPU and RDP request continuously. Each accepted one-word read
/// returns while the next grant is visible. VI and AI join precisely
/// when the CPU reaches the limit, then the CPU starts over.
#[test]
fn cpu_aging_preserves_video_and_audio_priority() {
    const CPU: u64 = 1 << 6;
    const RDP: u64 = 1 << 2;
    for limit in 1..=3 {
        let design = aged_design(limit);
        let mut r = Rd::reset(&design);
        let net = |name: &str| r.sim.net(&format!("{}.{name}", r.sim.top_name())).unwrap();
        let grant = net("cmd_ready");
        let returning = net("rd_valid");
        let mut previous = 0;
        r.set("m_cmd_ready", 1, 1);
        r.set("m_rd_last", 1, 1);
        for expected in (0..limit)
            .map(|_| RDP)
            .chain([1, 2, CPU])
            .chain((0..limit).map(|_| RDP))
            .chain([CPU])
        {
            let deadlines = if expected == 1 { 3 } else { expected & 2 };
            r.set("cmd_valid", 7, CPU | RDP | deadlines);
            r.sim.step();
            assert_eq!(r.u(grant), expected, "limit {limit}");
            r.set("m_rd_valid", 1, u64::from(previous != 0));
            r.sim.settle();
            assert_eq!(r.u(returning), previous);
            r.sim.step();
            r.set("m_rd_valid", 1, 0);
            assert_eq!(r.u(grant), 0);
            assert_eq!(r.u(r.nets.m_cmd_valid), 1);
            previous = expected;
        }
    }
}

/// Save a half-used allowance with an SDRAM command stalled. Restoring
/// it must give the same next two grants. Withdrawing the CPU request
/// must instead start a fresh allowance. A declined grant uses none.
#[test]
fn cpu_aging_counts_accepted_commands_and_survives_restore() {
    const CPU: u64 = 1 << 6;
    const DMA: u64 = 1 << 4;
    let design = aged_design(2);
    let mut r = Rd::reset(&design);
    let grant = r
        .sim
        .net(&format!("{}.cmd_ready", r.sim.top_name()))
        .unwrap();
    r.set("cmd_valid", 7, CPU | DMA);
    r.sim.step();
    assert_eq!(r.u(grant), DMA);
    r.set("cmd_valid", 7, CPU);
    r.sim.step();
    assert_eq!(r.u(r.nets.m_cmd_valid), 0);
    r.set("cmd_valid", 7, CPU | DMA);
    r.sim.step();
    assert_eq!(r.u(grant), DMA);
    r.sim.step();
    for _ in 0..8 {
        assert_eq!(r.u(r.nets.m_cmd_valid), 1);
        assert_eq!(r.u(grant), 0);
        r.sim.step();
    }
    let saved = r.ss_o();
    assert_eq!(saved.width(), 256);
    assert_eq!(field(&saved, 254, 2), 1);
    // First run from the live state, then replay from the snapshot.
    for _ in 0..2 {
        r.set("m_cmd_ready", 1, 1);
        for expected in [DMA, CPU] {
            r.sim.step();
            assert_eq!(r.u(grant), expected);
            r.sim.step();
        }
        assert_eq!(field(&r.ss_o(), 254, 2), 0);
        r.set("m_cmd_ready", 1, 0);
        r.sim.set(r.nets.ss_i, saved.clone());
        r.set("ss_we", 1, 1);
        r.sim.step();
        r.set("ss_we", 1, 0);
        assert_eq!(r.ss_o(), saved);
    }

    // Withdraw the waiting request for one clock after restoring.
    r.set("cmd_valid", 7, DMA);
    r.sim.step();
    r.set("cmd_valid", 7, CPU | DMA);
    r.set("m_cmd_ready", 1, 1);
    for expected in [DMA, DMA, CPU] {
        r.sim.step();
        assert_eq!(r.u(grant), expected);
        r.sim.step();
    }
}

/// With or without a coverage burst, an accepted write has exclusive
/// use of the bus through its final beat. The CPU gets the next clock.
#[test]
fn the_last_write_beat_can_select_the_next_owner() {
    const CPU: u64 = 1 << 6;
    const RDP: u64 = 1 << 2;
    let design = aged_design(1);
    for coverage in [false, true] {
        let mut r = Rd::reset(&design);
        let net = |name: &str| r.sim.net(&format!("{}.{name}", r.sim.top_name())).unwrap();
        let grant = net("cmd_ready");
        let wr_valid = net("m_wr_valid");
        let addr = net("m_cmd_addr");
        r.set("cmd_valid", 7, CPU | RDP);
        r.set("cmd_we", 7, RDP);
        r.set("cmd_len", 28, 1 << 8);
        r.set("cmd_nine", 7, if coverage { RDP } else { 0 });
        r.set("m_cmd_ready", 1, 1);
        r.sim.step();
        assert_eq!(r.u(grant), RDP);
        r.sim.step();
        assert_eq!(r.u(r.nets.m_cmd_valid), 1);
        r.sim.step();
        r.set("wr_valid", 7, RDP);
        r.set("m_wr_ready", 1, 1);
        r.sim.step(); // first of two data words
        assert_eq!(r.u(grant), 0);
        r.set("wr_valid", 7, 0);
        r.sim.step(); // producer stalls on the last word
        assert_eq!(r.u(grant), 0);
        r.set("wr_valid", 7, RDP);
        r.set("m_wr_ready", 1, 0);
        r.sim.step(); // consumer stalls on the last word
        assert_eq!(r.u(grant), 0);
        r.set("m_wr_ready", 1, 1);
        r.sim.step();
        if coverage {
            assert_eq!(r.u(grant), 0);
            assert_eq!(r.u(r.nets.m_cmd_valid), 1);
            assert_eq!(r.u(addr), u64::from(NINTH_BASE));
            r.set("wr_valid", 7, 0);
            r.set("m_wr_ready", 1, 0);
            r.sim.step();
            assert_eq!(r.u(wr_valid), 1);
            r.sim.step(); // stalled coverage beat
            assert_eq!(r.u(grant), 0);
            r.set("m_wr_ready", 1, 1);
            r.sim.step();
        }
        assert_eq!(r.u(grant), CPU);
    }
}

/// The same SDRAM port may take both commands before answering the first.
/// It may also withhold ready through the first burst. Test the boundary
/// cycle too, with no bubble between the two replies.
#[test]
fn ninth_bits_and_data_can_be_queued_together() {
    for accept in [0, 3, 5] {
        let mut rd = Rd::new(ss_design());
        let net = |name: &str| {
            rd.sim
                .net(&format!("{}.{name}", rd.sim.top_name()))
                .unwrap()
        };
        let addr = net("m_cmd_addr");
        let valid = net("rd_valid");
        let last = net("rd_last");
        let data = net("rd_data");
        rd.set("m_cmd_ready", 1, 1);
        for _ in 0..8 {
            if rd.u(rd.nets.m_cmd_valid) != 0 {
                break;
            }
            rd.sim.step();
        }
        assert_eq!(rd.u(rd.nets.m_cmd_valid), 1);
        assert_eq!(rd.u(addr), u64::from(NINTH_BASE) + 0x80);
        assert_eq!(rd.u(rd.nets.m_cmd_len), 3);
        rd.sim.step();
        rd.set("cmd_valid", 2, 0);
        let first = 4.max(accept + 1);
        for t in 0..first + 8 {
            let ninth = t < 4;
            let payload = t >= first;
            rd.set("m_cmd_ready", 1, u64::from(t >= accept));
            rd.set("m_rd_valid", 1, u64::from(ninth || payload));
            rd.set("m_rd_last", 1, u64::from(t == 3 || t == first + 7));
            let word = if ninth {
                (t << 8) | (3 - t)
            } else {
                0x1200 + t
            };
            rd.set("m_rd_data", 16, word);
            rd.sim.settle();
            assert_eq!(rd.u(rd.nets.m_cmd_valid), u64::from(t <= accept));
            if t <= accept {
                assert_eq!(rd.u(addr), 0x100);
                assert_eq!(rd.u(rd.nets.m_cmd_len), 7);
            }
            assert_eq!(rd.u(valid), u64::from(payload));
            assert_eq!(rd.u(last), u64::from(t == first + 7));
            if payload {
                let k = t - first;
                let pair = if k % 2 == 0 { k / 2 } else { 3 - k / 2 };
                assert_eq!(rd.u(data) & 0x3ffff, (pair << 16) | word);
            }
            rd.sim.step();
        }
    }
}

/// Start a plain read on port 1. Port 0 must be able to put a command
/// on the SDRAM bus before port 1 gets its last word. Cover the grant,
/// offer and acceptance boundaries with no gap between the responses.
#[test]
fn a_plain_read_can_return_while_the_next_command_is_issued() {
    for with_nine in [false, true] {
        for (length, accept) in [(1, 2), (2, 2), (3, 2), (6, 2), (6, 5), (6, 8)] {
            let mut r = Rd::new(ss_design());
            let net = |name: &str| r.sim.net(&format!("{}.{name}", r.sim.top_name())).unwrap();
            let grant = net("cmd_ready");
            let addr = net("m_cmd_addr");
            let valid = net("rd_valid");
            let last = net("rd_last");
            let data = net("rd_data");
            r.set("cmd_valid", 2, 2);
            r.set("cmd_addr", 44, (0x400 << 22) | 0x100);
            r.set("cmd_len", 8, ((length - 1) << 4) | 1);
            r.set("cmd_nine", 2, u64::from(with_nine));
            r.set("m_cmd_ready", 1, 1);
            r.sim.step();
            assert_eq!(r.u(grant), 2);
            r.sim.step();
            assert_eq!(r.u(r.nets.m_cmd_valid), 1);
            assert_eq!(r.u(addr), 0x400);
            r.set("cmd_valid", 2, 1);
            r.sim.step();
            let second = length.max(accept + 1);
            let payload = second + u64::from(with_nine);
            for t in 0..payload + 2 {
                let initial = t < length;
                let hidden = with_nine && t == second;
                let word = if initial {
                    0x2100 + t
                } else if hidden {
                    0x0102
                } else {
                    0x3100 + t
                };
                r.set("m_rd_data", 16, word);
                r.set("m_rd_valid", 1, u64::from(initial || t >= second));
                r.set(
                    "m_rd_last",
                    1,
                    u64::from(t == length - 1 || hidden || t == payload + 1),
                );
                r.set("m_cmd_ready", 1, u64::from(t >= accept));
                if t == 2 {
                    r.set("cmd_valid", 2, 0);
                }
                r.sim.settle();
                assert_eq!(r.u(grant), u64::from(t == 1));
                assert_eq!(
                    r.u(valid),
                    if initial { 2 } else { u64::from(t >= payload) }
                );
                assert_eq!(
                    r.u(last),
                    if t == length - 1 {
                        2
                    } else {
                        u64::from(t == payload + 1)
                    }
                );
                if initial {
                    assert_eq!(r.u(data) >> 18, word);
                }
                if t >= payload {
                    let pair = if with_nine { t - payload + 1 } else { 0 };
                    assert_eq!(r.u(data) & 0x3ffff, (pair << 16) | word);
                }
                if (2..=accept).contains(&t) {
                    assert_eq!(r.u(r.nets.m_cmd_valid), 1);
                    assert_eq!(
                        r.u(addr),
                        if with_nine {
                            u64::from(NINTH_BASE) + 0x80
                        } else {
                            0x100
                        }
                    );
                    assert_eq!(r.u(r.nets.m_cmd_len), u64::from(!with_nine));
                } else if with_nine && t == accept + 1 {
                    assert_eq!(r.u(r.nets.m_cmd_valid), 1);
                    assert_eq!(r.u(addr), 0x100);
                } else {
                    assert_eq!(r.u(r.nets.m_cmd_valid), 0);
                }
                r.sim.step();
            }
        }
    }
}

/// Keep all three read slots busy until a stalled fourth request can
/// start. The third reply is for another port.
/// The fourth arrives immediately after the third.
#[test]
fn a_full_read_queue_limits_commands_and_routes_back_to_back_results() {
    let mut r = Rd::new(ss_design());
    let net = |name: &str| r.sim.net(&format!("{}.{name}", r.sim.top_name())).unwrap();
    let addr = net("m_cmd_addr");
    let valid = net("rd_valid");
    let grant = net("cmd_ready");
    let data = net("rd_data");
    r.set("m_cmd_ready", 1, 1);
    r.set("cmd_addr", 44, (0x410 << 22) | 0x100);
    r.set("cmd_len", 8, 1);
    r.set("cmd_valid", 2, 1);
    for (port, expected) in [(1, 0x100), (2, 0x410), (1, 0x110)] {
        r.set("cmd_valid", 2, port);
        r.sim.step();
        assert_eq!(r.u(grant), port);
        r.sim.step();
        r.set("cmd_valid", 2, 0);
        if expected == 0x100 {
            assert_eq!(r.u(addr), u64::from(NINTH_BASE) + 0x80);
            r.sim.step();
        }
        assert_eq!(r.u(addr), expected);
        assert_eq!(r.u(r.nets.m_cmd_valid), u64::from(expected != 0x110));
        if expected != 0x110 {
            r.sim.step();
        }
        r.set("cmd_addr", 44, (0x410 << 22) | 0x110);
        r.set("cmd_nine", 2, 0);
        r.set("cmd_len", 8, 0);
    }
    for _ in 0..4 {
        assert_eq!(r.u(r.nets.m_cmd_valid), 0);
        r.sim.step();
    }
    for (i, (word, port, last, expected)) in [
        (0x0102, 0, 1, 0),
        (0x2001, 1, 0, 0x1_2001),
        (0x2002, 1, 1, 0x2_2002),
        (0x2003, 2, 1, 0x2003),
        (0x2004, 1, 1, 0x2004),
    ]
    .into_iter()
    .enumerate()
    {
        r.set("m_rd_valid", 1, 1);
        r.set("m_rd_data", 16, word);
        r.set("m_rd_last", 1, last);
        r.sim.settle();
        assert_eq!(r.u(r.nets.m_cmd_valid), u64::from(i == 1));
        assert_eq!(r.u(valid), port);
        if port == 1 {
            assert_eq!(r.u(data) & 0x3ffff, expected);
        } else if port == 2 {
            assert_eq!(r.u(data) >> 18, expected);
        }
        r.sim.step();
    }
}

/// A read in flight — its ninth-bit buffer filled, the data words coming
/// up — is saved off `ss_o`, the block free-run with the model answering
/// for a run of clocks and its `ss_o` traced, then that state restored and
/// the identical clocks replayed with the model put back to its save-point
/// state. The two traces must match bit for bit.
///
/// Why it is sharp. The read moves the arbiter state, the beat counters
/// and the ninth-bit read pointer every clock, and when it ends the held
/// command is granted again, so the state at the end of the run differs
/// from the save point in many fields. The restore is held to
/// `ss_o == snapshot` right after it, which catches any flop left out of
/// the two restore branches, and the replay trace catches a field whose
/// continuation would diverge. There is no RAM in this block — the
/// console's memory is the external SDRAM — so the whole state rides
/// `ss_o`; the default build (SS_ENABLE 0) leaves the port dead, read by
/// eye in the RTL.
///
/// What it does not catch: RAM inference on a part, this being pure
/// simulation; and the RI registers, which this read leaves unmoved and
/// so are carried and restored but not told from a drop here (the known
/// limit of a trace-equality save-state test) — set to non-reset values
/// at the save point so the restore is at least checked for correctness.
#[test]
fn a_saved_state_restores_and_the_block_retraces_itself() {
    const SS_W: u32 = 2 + 247;
    const TRACE: usize = 48;

    let mut rd = Rd::new(ss_design());

    // Rich RI state at the save point: non-reset mode, config and
    // refresh, written through the register port before the read starts.
    // `reg_addr` carries address bits [19:2], so register `num` (at
    // [4:2]) is simply `num` in the net's low bits.
    let reg_ready = {
        let path = format!("{}.reg_ready", rd.sim.top_name());
        rd.sim.net(&path).expect("reg_ready")
    };
    for (num, value) in [(0u64, 0xA), (1, 0x55), (4, 0x1234)] {
        rd.set("cmd_valid", 2, 0); // no burst during the register writes
        rd.set("reg_req", 1, 1);
        rd.set("reg_we", 1, 1);
        rd.set("reg_addr", 18, num);
        rd.set("reg_wdata", 32, value);
        let mut guard = 0;
        loop {
            if rd.u(reg_ready) == 1 {
                rd.clock();
                rd.set("reg_req", 1, 0);
                break;
            }
            rd.clock();
            guard += 1;
            assert!(guard < 50, "the RI write was never answered");
        }
    }
    // Resume the held read command.
    rd.set("reg_req", 1, 0);
    rd.set("reg_we", 1, 0);
    rd.set("cmd_valid", 2, 0b01);

    // Into the data phase of the read (S_RD = 4), by which point the
    // ninth-bit buffer has been filled by the ninth-region burst.
    let mut guard = 0;
    while rd.state() != 4 {
        rd.clock();
        guard += 1;
        assert!(guard < 500, "the read never reached its data phase");
    }

    let snapshot = rd.ss_o();
    let reset = Rd::new(ss_design()).ss_o();
    assert_ne!(
        snapshot, reset,
        "the setup left the block at reset; the round-trip would be vacuous"
    );

    // Snapshot the model, free-run tracing `ss_o`.
    let saved_model = (rd.m, rd.rng, rd.rdc);
    let mut ground = Vec::new();
    for _ in 0..TRACE {
        rd.clock();
        ground.push(rd.ss_o());
    }
    assert_ne!(
        rd.ss_o(),
        snapshot,
        "the read did not move the state; the trace would be vacuous"
    );

    // Restore: hold `ss_we`, drive `ss_i`, one edge loads the state. No
    // RAM to stream.
    rd.set("m_cmd_ready", 1, 0);
    rd.set("m_rd_valid", 1, 0);
    rd.sim.set(rd.nets.ss_we, Logic::from_u64(1, 1));
    rd.sim.set(rd.nets.ss_i, snapshot.clone());
    rd.sim.step();
    rd.sim.set(rd.nets.ss_we, Logic::from_u64(0, 1));
    (rd.m, rd.rng, rd.rdc) = saved_model;
    assert_eq!(
        rd.ss_o(),
        snapshot,
        "restore did not reproduce the saved state"
    );

    // Replay the identical clocks.
    let mut replay = Vec::new();
    for _ in 0..TRACE {
        rd.clock();
        replay.push(rd.ss_o());
    }
    assert_eq!(ground, replay, "the restored block did not retrace itself");
    println!("saved {SS_W} scalar bits, traced {TRACE} clocks, restored and retraced them exactly");
}
