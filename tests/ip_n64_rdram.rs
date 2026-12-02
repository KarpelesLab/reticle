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
//! | `the_ri_registers_hold_what_software_writes` | reset values, widths, what RI_CURRENT_LOAD reads, the mirror |
//! | `the_ninth_bits_are_not_stored` | what the README says is not built: a ninth bit written reads back zero |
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

mod n64_asm;
mod n64_bench;
mod sdram_model;

use std::collections::{HashMap, VecDeque};
use std::sync::OnceLock;

use reticle::ir::Design;
use reticle::logic::Logic;
use reticle::sim::{NetHandle, SimOptions, Simulator};

use n64_bench::{cast, n32};
use sdram_model::{Pins, Sdram, Timing};

/// The sixteen stored bits of an 18-bit word of the port.
fn w16(word: u32) -> u16 {
    u16::try_from(word & 0xFFFF).expect("sixteen bits")
}

/// `n64_rdram` with three raw clients, the processor's bridge on the
/// fourth port, and the controller under it.
const BENCH: &str = "
module n64_rdram_tb #(
    parameter EXPANSION = 1
) (
    input  wire        clk,
    input  wire        rst_n,
    input  wire [2:0]  cmd_valid,
    output wire [2:0]  cmd_ready,
    input  wire [2:0]  cmd_we,
    input  wire [65:0] cmd_addr,
    input  wire [11:0] cmd_len,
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

    n64_rdram #(.NPORTS(4), .EXPANSION(EXPANSION)) dut (
        .clk(clk), .rst_n(rst_n),
        .cmd_valid({c_cmd_valid, cmd_valid}), .cmd_ready(a_cmd_ready),
        .cmd_we({c_cmd_we, cmd_we}), .cmd_addr({c_cmd_addr, cmd_addr}),
        .cmd_len({c_cmd_len, cmd_len}),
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

    n64_rdram_cpu cpu (
        .clk(clk), .rst_n(rst_n),
        .req(req), .we(we), .addr(addr), .len(len), .be(be), .wdata(wdata),
        .ready(ready), .rdata(rdata), .over(over),
        .cmd_valid(c_cmd_valid), .cmd_ready(a_cmd_ready[3]), .cmd_we(c_cmd_we),
        .cmd_addr(c_cmd_addr), .cmd_len(c_cmd_len),
        .wr_valid(c_wr_valid), .wr_ready(a_wr_ready[3]),
        .wr_data(c_wr_data), .wr_be(c_wr_be),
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

fn bench_design(expansion: bool) -> Design {
    let mut sources = n64_bench::package("ip/memory/n64_rdram");
    sources.push(n64_bench::file("ip/memory/sdram_burst/rtl/sdram_burst.v"));
    sources.push(("n64_rdram_tb.v".to_owned(), BENCH.to_owned()));
    n64_bench::elaborate_top(
        &sources,
        "n64_rdram_tb",
        &[("EXPANSION", u32::from(expansion).to_string())],
    )
}

fn design8() -> &'static Design {
    static DESIGN: OnceLock<Design> = OnceLock::new();
    DESIGN.get_or_init(|| bench_design(true))
}

fn design4() -> &'static Design {
    static DESIGN: OnceLock<Design> = OnceLock::new();
    DESIGN.get_or_init(|| bench_design(false))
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
                }
                self.clients[p].beats.push_back((d, be));
            }
        } else {
            for i in 0..r.words {
                let a = r.addr + i;
                let v = u32::from(self.held(a));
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
        for _ in 0..400 {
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
            let d = (rng.next() & 0xFFFF) as u32;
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
    let mut b = Bench::new(design8(), true, 0xC0FF_EE11);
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
    println!("{} words written in {} clocks", b.shadow.len(), b.cycle);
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
    assert_eq!(
        b.model.mem.len(),
        written + 16,
        "only the lower burst was stored"
    );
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

#[test]
fn the_ninth_bits_are_not_stored() {
    // This pins what the README says is NOT built. When the ninth bits
    // are stored, this test is rewritten to read back what it wrote.
    let mut b = Bench::new(design8(), true, 25);
    let req = Req {
        we: true,
        addr: 0x4000,
        data: vec![(0x3_1234, 3), (0x1_5678, 3)],
        words: 2,
    };
    b.clients[0].pending.push_back(req);
    // The bench expects the shadow's sixteen bits and zeros above them.
    b.clients[0].pending.push_back(read_req(0x4000, 2));
    b.drain(5_000);
    b.check();
    assert_eq!(b.stored(0x4000), Some(0x1234));
    assert_eq!(b.stored(0x4001), Some(0x5678));
}
