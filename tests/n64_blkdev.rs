//! `examples/n64/rtl/n64_blkdev.v`, the cartridge-bus block device, driven
//! through its PI register/buffer interface, with a RAM-backed block device
//! modelled in Rust on the generic block port.
//!
//! # What is built
//!
//! A small top (`blkdev_tb`, below) instantiates `n64_blkdev` behind the
//! same cartridge-bus mux `n64_core` uses when `BLKDEV = 1`: the device
//! answers the `13FE_0000` window, and a one-cycle open-bus responder
//! stands in for the ROM cartridge on every other address (what `n64_cart`
//! does there). So the mux expressions this top carries are the ones
//! `n64_core` carries. The storage is a Rust model of a writable block
//! device: a byte array of blocks, served over `blk_*` with a configurable
//! request latency and data-stream stalls, so a host that dropped a word on
//! a slow backing would read or write the wrong bytes.
//!
//! # What these prove
//!
//! - `a_read_returns_the_backing_bytes`: a read transfer (device→buffer)
//!   across a two-block span puts the backing's bytes in the data buffer,
//!   word by word, big-endian (the byte at the lower address in bits 15:8),
//!   and STATUS goes BUSY then DONE with no ERR.
//! - `a_write_lands_in_the_backing_and_reads_back`: the N64 fills the
//!   buffer, a write transfer (buffer→device) lands those bytes in the
//!   backing, and a following read transfer of the same blocks returns them
//!   — both directions, round-tripped through the generic port.
//! - `a_slow_backing_drops_nothing`: the same round trip with a delayed
//!   `blk_ack` and stalled data streams moves every byte correctly, so the
//!   handshake tolerates storage as slow as a card.
//! - `the_registers_read_back`: LBA/COUNT/DIR read back as written (how
//!   software detects the device).
//! - `a_failed_block_sets_error`: a read whose block is past the backing
//!   raises ERR in STATUS and still completes (the bus is never hung).
//! - `outside_the_window_is_open_bus`: an address the device does not own
//!   is `cart_none` with a zero word, and one it owns is not.
//!
//! # What these would not catch
//!
//! The write path's backing is this model, not a real device: `sd_host` is
//! read-only (no CMD24/CMD25), so writing to an SD card is future work —
//! what makes writes possible today is the generic port and a board that
//! serves it. Nothing here runs on a part, uses a real block image, or
//! drives the processor: the device is exercised through its bus port, not
//! by a game moving the buffer with PI DMA (that path is `n64_pi`'s and is
//! only described in the module header). A misreading shared between the
//! device and this model would pass; the model is this file's, written from
//! the module's documented port.

#![cfg(all(feature = "verilog", feature = "sim"))]

use std::fs;
use std::path::{Path, PathBuf};

use reticle::diag::Diagnostics;
use reticle::ir::Design;
use reticle::logic::Logic;
use reticle::sim::{NetHandle, SimOptions, Simulator};
use reticle::source::SourceMap;
use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};

// ---------------------------------------------------------------------------
// Building the design
// ---------------------------------------------------------------------------

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf()
}

fn read(rel: &str) -> (String, String) {
    let path = root().join(rel);
    let text = fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        .replace("\r\n", "\n");
    (path.display().to_string(), text)
}

/// The test top: `n64_blkdev` behind the cartridge-bus mux `n64_core` uses
/// at `BLKDEV = 1`. The open-bus responder is the ROM cartridge's stand-in
/// — it answers every address outside the device window as open bus, in one
/// cycle, exactly as the real mux routes the fall-through to `n64_cart`.
const TOP: &str = r#"
module blkdev_tb #(
    parameter BLOCKS = 2
) (
    input  wire        clk,
    input  wire        rst_n,
    input  wire        cart_req,
    input  wire        cart_we,
    input  wire [31:1] cart_addr,
    input  wire [15:0] cart_wdata,
    output wire        cart_ready,
    output wire        cart_none,
    output wire [15:0] cart_rdata,
    output wire        blk_req,
    output wire [31:0] blk_lba,
    output wire [7:0]  blk_count,
    output wire        blk_write,
    input  wire        blk_ack,
    output wire [7:0]  blk_wdata,
    output wire        blk_wvalid,
    input  wire        blk_wready,
    input  wire [7:0]  blk_rdata,
    input  wire        blk_rvalid,
    output wire        blk_rready,
    input  wire        blk_done,
    input  wire        blk_err
);
    wire        in_blk = (cart_addr[31:16] == 16'h13FE);
    wire        blk_cready;
    wire [15:0] blk_crdata;

    // The ROM cartridge's stand-in: open bus on everything not the device's.
    reg other_ready;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) other_ready <= 1'b0;
        else        other_ready <= cart_req && !in_blk && !other_ready;
    end

    n64_blkdev #(.BLOCKS(BLOCKS)) dut (
        .clk(clk), .rst_n(rst_n),
        .cart_req(cart_req && in_blk), .cart_we(cart_we),
        .cart_addr(cart_addr), .cart_wdata(cart_wdata),
        .cart_ready(blk_cready), .cart_rdata(blk_crdata),
        .blk_req(blk_req), .blk_lba(blk_lba), .blk_count(blk_count),
        .blk_write(blk_write), .blk_ack(blk_ack),
        .blk_wdata(blk_wdata), .blk_wvalid(blk_wvalid), .blk_wready(blk_wready),
        .blk_rdata(blk_rdata), .blk_rvalid(blk_rvalid), .blk_rready(blk_rready),
        .blk_done(blk_done), .blk_err(blk_err)
    );

    assign cart_ready = in_blk ? blk_cready : other_ready;
    assign cart_none  = in_blk ? 1'b0       : other_ready;
    assign cart_rdata = in_blk ? blk_crdata : 16'd0;
endmodule
"#;

fn design() -> Design {
    let all = [
        read("examples/n64/rtl/n64_blkdev.v"),
        ("blkdev_tb.v".to_owned(), TOP.to_owned()),
    ];
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let mut files = Vec::new();
    for (path, text) in &all {
        let id = map.add(path.clone(), text).expect("source fits");
        files.push(parse_source(
            &mut map,
            id,
            Dialect::Verilog2005,
            &mut NoIncludes,
            &mut diags,
        ));
    }
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    let options = ElabOptions::new(Dialect::Verilog2005).with_top("blkdev_tb");
    let refs: Vec<_> = files.iter().collect();
    let design = elaborate(&refs, &options, &mut diags);
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    design.expect("a design")
}

fn cast<T: TryFrom<u64>>(v: u64) -> T
where
    T::Error: std::fmt::Debug,
{
    T::try_from(v).expect("the value fits")
}

// ---------------------------------------------------------------------------
// The block-device model on the generic port
// ---------------------------------------------------------------------------

/// The deterministic byte a fresh block holds: a hash of its block number
/// and offset, so a read from the wrong block is a wrong block.
fn fresh(block: u32, off: usize) -> u8 {
    let mut x = (u64::from(block) << 9 | off as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    x ^= x >> 29;
    (x & 0xFF) as u8
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Idle,
    Acking,
    Read,
    ReadDone,
    Write,
    WriteDone,
    ErrDone,
}

// The model samples the device's outputs before the clock edge (their value
// during the cycle) and drives its own inputs for the same cycle, so a
// valid/ready beat is judged on the signals present during that cycle, not
// on the post-edge values.

/// What the device drives onto the block port each cycle.
#[derive(Clone, Copy, Default)]
struct Drive {
    ack: bool,
    wready: bool,
    rvalid: bool,
    rdata: u8,
    done: bool,
    err: bool,
}

/// What the device sees from the block port each cycle.
struct Observe {
    req: bool,
    lba: u32,
    count: u32,
    write: bool,
    wvalid: bool,
    wdata: u8,
    rready: bool,
}

/// A RAM-backed block device: `blocks` blocks of 512 bytes, writable. A read
/// or write past `blocks` fails with `blk_err`. `ack_delay` holds `blk_ack`
/// off for a few cycles, and `slow` puts bubbles in the data streams, to
/// stand for storage slower than the console.
struct Dev {
    phase: Phase,
    data: Vec<u8>,
    blocks: u32,
    lba: u32,
    count: u32,
    write: bool,
    idx: usize,
    total: usize,
    bad: bool,
    ack_delay: u32,
    ack_wait: u32,
    slow: bool,
    ticks: u64,
    d: Drive,
}

impl Dev {
    fn new(blocks: u32, ack_delay: u32, slow: bool) -> Dev {
        let mut data = vec![0u8; blocks as usize * 512];
        for b in 0..blocks {
            for o in 0..512 {
                data[b as usize * 512 + o] = fresh(b, o);
            }
        }
        Dev {
            phase: Phase::Idle,
            data,
            blocks,
            lba: 0,
            count: 0,
            write: false,
            idx: 0,
            total: 0,
            bad: false,
            ack_delay,
            ack_wait: 0,
            slow,
            ticks: 0,
            d: Drive::default(),
        }
    }

    fn byte(&self, i: usize) -> u8 {
        self.data[self.lba as usize * 512 + i]
    }

    /// A request has been acknowledged: set up the transfer that follows.
    fn begin(&mut self) {
        self.idx = 0;
        self.total = self.count as usize * 512;
        self.bad = u64::from(self.lba) + u64::from(self.count) > u64::from(self.blocks);
        self.phase = if self.bad {
            Phase::ErrDone
        } else if self.write {
            Phase::Write
        } else {
            Phase::Read
        };
    }

    /// One cycle: `o` is the device's outputs this cycle (sampled before the
    /// edge); leave `self.d` as the model's inputs to drive this cycle, and
    /// advance for any beat that completes at the edge.
    fn tick(&mut self, o: &Observe) {
        // A free-running counter, so a stall is a transient bubble: keying
        // it on `idx` would stall forever, since `idx` does not advance while
        // stalled.
        self.ticks = self.ticks.wrapping_add(1);
        match self.phase {
            Phase::Idle => {
                self.d = Drive::default();
                if o.req {
                    self.lba = o.lba;
                    self.count = o.count;
                    self.write = o.write;
                    self.ack_wait = self.ack_delay;
                    self.phase = Phase::Acking;
                }
            }
            Phase::Acking => {
                if self.ack_wait > 0 {
                    self.ack_wait -= 1;
                    self.d = Drive::default();
                } else {
                    // Assert ack this cycle; the device takes it at the edge
                    // and drops blk_req, so the transfer begins next cycle.
                    self.d = Drive {
                        ack: true,
                        ..Drive::default()
                    };
                    if o.req {
                        self.begin();
                    }
                }
            }
            Phase::Read => {
                if self.idx >= self.total {
                    self.d = Drive {
                        done: true,
                        ..Drive::default()
                    };
                    self.phase = Phase::ReadDone;
                } else {
                    let stall = self.slow && self.ticks.is_multiple_of(3);
                    let valid = !stall;
                    self.d = Drive {
                        rvalid: valid,
                        rdata: self.byte(self.idx),
                        ..Drive::default()
                    };
                    if valid && o.rready {
                        self.idx += 1;
                    }
                }
            }
            Phase::Write => {
                if self.idx >= self.total {
                    self.d = Drive {
                        done: true,
                        ..Drive::default()
                    };
                    self.phase = Phase::WriteDone;
                } else {
                    let stall = self.slow && self.ticks.is_multiple_of(4);
                    let ready = !stall;
                    self.d = Drive {
                        wready: ready,
                        ..Drive::default()
                    };
                    if ready && o.wvalid {
                        let i = self.idx;
                        self.data[self.lba as usize * 512 + i] = o.wdata;
                        self.idx += 1;
                    }
                }
            }
            Phase::ReadDone | Phase::WriteDone => {
                self.d = Drive::default();
                self.phase = Phase::Idle;
            }
            Phase::ErrDone => {
                // One cycle of blk_done with blk_err, which the device's read
                // state latches as the error.
                self.d = Drive {
                    done: true,
                    err: true,
                    ..Drive::default()
                };
                self.phase = Phase::Idle;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// The simulation and the cartridge bench
// ---------------------------------------------------------------------------

const HALF: u64 = 5;

struct Bench<'d> {
    sim: Simulator<'d>,
    clk: NetHandle,
    rst_n: NetHandle,
    cart_req: NetHandle,
    cart_we: NetHandle,
    cart_addr: NetHandle,
    cart_wdata: NetHandle,
    cart_ready: NetHandle,
    cart_none: NetHandle,
    cart_rdata: NetHandle,
    blk_req: NetHandle,
    blk_lba: NetHandle,
    blk_count: NetHandle,
    blk_write: NetHandle,
    blk_ack: NetHandle,
    blk_wdata: NetHandle,
    blk_wvalid: NetHandle,
    blk_wready: NetHandle,
    blk_rdata: NetHandle,
    blk_rvalid: NetHandle,
    blk_rready: NetHandle,
    blk_done: NetHandle,
    blk_err: NetHandle,
    dev: Dev,
}

/// How a cartridge access came back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Word {
    data: u16,
    none: bool,
}

/// The status register's three flags.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Status {
    busy: bool,
    done: bool,
    err: bool,
}

impl<'d> Bench<'d> {
    fn new(design: &'d Design, dev: Dev) -> Bench<'d> {
        let mut sim = Simulator::new(design, SimOptions::default())
            .unwrap_or_else(|e| panic!("cannot simulate: {} problem(s)", e.len()));
        let net = |sim: &Simulator<'d>, name: &str| {
            let path = format!("{}.{name}", sim.top_name());
            sim.net(&path).unwrap_or_else(|| panic!("no net {path}"))
        };
        let clk = net(&sim, "clk");
        sim.set(clk, Logic::from_bool(false));
        let mut b = Bench {
            rst_n: net(&sim, "rst_n"),
            cart_req: net(&sim, "cart_req"),
            cart_we: net(&sim, "cart_we"),
            cart_addr: net(&sim, "cart_addr"),
            cart_wdata: net(&sim, "cart_wdata"),
            cart_ready: net(&sim, "cart_ready"),
            cart_none: net(&sim, "cart_none"),
            cart_rdata: net(&sim, "cart_rdata"),
            blk_req: net(&sim, "blk_req"),
            blk_lba: net(&sim, "blk_lba"),
            blk_count: net(&sim, "blk_count"),
            blk_write: net(&sim, "blk_write"),
            blk_ack: net(&sim, "blk_ack"),
            blk_wdata: net(&sim, "blk_wdata"),
            blk_wvalid: net(&sim, "blk_wvalid"),
            blk_wready: net(&sim, "blk_wready"),
            blk_rdata: net(&sim, "blk_rdata"),
            blk_rvalid: net(&sim, "blk_rvalid"),
            blk_rready: net(&sim, "blk_rready"),
            blk_done: net(&sim, "blk_done"),
            blk_err: net(&sim, "blk_err"),
            clk,
            sim,
            dev,
        };
        for (h, w) in [
            (b.rst_n, 1),
            (b.cart_req, 1),
            (b.cart_we, 1),
            (b.cart_addr, 31),
            (b.cart_wdata, 16),
        ] {
            b.sim.set(h, Logic::from_u64(0, w));
        }
        // Two cycles in reset, then release.
        b.step();
        b.step();
        b.sim.set(b.rst_n, Logic::from_bool(true));
        b
    }

    fn set(&mut self, h: NetHandle, width: u32, v: u64) {
        self.sim.set(h, Logic::from_u64(v, width));
    }

    fn get(&self, h: NetHandle) -> u64 {
        let v = self.sim.get(h);
        v.to_u64()
            .unwrap_or_else(|| panic!("{} holds x: {v}", self.sim.net_name(h)))
    }

    fn high(&self, h: NetHandle) -> bool {
        self.get(h) == 1
    }

    /// A read that tolerates `x`: `blk_wdata` is the unread buffer RAM while
    /// no write is in progress, which is a don't-care the device never acts
    /// on. It matters only when `blk_wvalid` is high, where it is defined.
    fn getx(&self, h: NetHandle) -> u64 {
        self.sim.get(h).to_u64().unwrap_or(0)
    }

    /// One cycle. The device's outputs are sampled before the edge, the
    /// model's inputs driven for the same cycle, then the edge is applied.
    fn step(&mut self) {
        let o = Observe {
            req: self.getx(self.blk_req) == 1,
            lba: cast(self.getx(self.blk_lba)),
            count: cast(self.getx(self.blk_count)),
            write: self.getx(self.blk_write) == 1,
            wvalid: self.getx(self.blk_wvalid) == 1,
            wdata: cast(self.getx(self.blk_wdata)),
            rready: self.getx(self.blk_rready) == 1,
        };
        self.dev.tick(&o);
        let d = self.dev.d;
        self.set(self.blk_ack, 1, u64::from(d.ack));
        self.set(self.blk_wready, 1, u64::from(d.wready));
        self.set(self.blk_rvalid, 1, u64::from(d.rvalid));
        self.set(self.blk_rdata, 8, u64::from(d.rdata));
        self.set(self.blk_done, 1, u64::from(d.done));
        self.set(self.blk_err, 1, u64::from(d.err));

        self.sim.run_for(HALF);
        self.sim.set(self.clk, Logic::from_bool(true));
        self.sim.run_for(HALF);
        self.sim.set(self.clk, Logic::from_bool(false));
    }

    fn until(&mut self, limit: u64, who: &str, f: impl Fn(&Bench<'d>) -> bool) {
        for _ in 0..limit {
            if f(self) {
                return;
            }
            self.step();
        }
        assert!(f(self), "{who}: nothing within {limit} cycles");
    }

    /// The cartridge address net for a byte address: the address with its
    /// low bit dropped, as the PI hands it over.
    fn net_of(byte: u64) -> u64 {
        byte >> 1
    }

    /// A register word address within the device window.
    fn reg(word: u64) -> u64 {
        Self::net_of(0x13FE_0000 + word * 2)
    }

    /// A data-buffer word address within the device window.
    fn buf(word: u64) -> u64 {
        Self::net_of(0x13FE_0000 + 0x1000 + word * 2)
    }

    /// One cartridge read: the address net, held until `cart_ready`.
    fn read(&mut self, net: u64) -> Word {
        self.set(self.cart_addr, 31, net);
        self.set(self.cart_we, 1, 0);
        self.set(self.cart_req, 1, 1);
        self.until(50_000, "a cart read completes", |c| c.high(c.cart_ready));
        let w = Word {
            data: cast(self.get(self.cart_rdata)),
            none: self.high(self.cart_none),
        };
        self.set(self.cart_req, 1, 0);
        self.step();
        w
    }

    /// One cartridge write.
    fn write(&mut self, net: u64, v: u16) {
        self.set(self.cart_addr, 31, net);
        self.set(self.cart_wdata, 16, u64::from(v));
        self.set(self.cart_we, 1, 1);
        self.set(self.cart_req, 1, 1);
        self.until(50_000, "a cart write completes", |c| c.high(c.cart_ready));
        self.set(self.cart_req, 1, 0);
        self.set(self.cart_we, 1, 0);
        self.step();
    }

    fn status(&mut self) -> Status {
        let s = self.read(Self::reg(5)).data;
        Status {
            busy: s & 1 != 0,
            done: s & 2 != 0,
            err: s & 4 != 0,
        }
    }

    /// Set up and start a transfer: LBA, block count, direction, then GO.
    fn start(&mut self, lba: u32, count: u16, write: bool) {
        self.write(Self::reg(0), cast(u64::from(lba) & 0xFFFF));
        self.write(Self::reg(1), cast(u64::from(lba) >> 16));
        self.write(Self::reg(2), count);
        self.write(Self::reg(3), u16::from(write));
        self.write(Self::reg(4), 1); // GO
    }

    /// Run a transfer to completion, watching that BUSY is seen and clears.
    /// Returns the final status.
    fn run(&mut self, lba: u32, count: u16, write: bool) -> Status {
        self.start(lba, count, write);
        // BUSY must be observable right after GO.
        let s = self.status();
        assert!(s.busy, "the device is BUSY after GO");
        assert!(!s.done, "DONE is clear while BUSY");
        // Poll STATUS until the transfer ends; each `status()` steps the bus
        // and the device, so the transfer runs underneath the polling.
        for _ in 0..50_000 {
            let s = self.status();
            if !s.busy {
                assert!(s.done, "DONE is set when the transfer ends");
                return s;
            }
        }
        panic!("the transfer did not finish within 50000 status polls");
    }
}

// ---------------------------------------------------------------------------
// Helpers for the expected buffer contents
// ---------------------------------------------------------------------------

/// The big-endian word the buffer should hold for buffer word `k` of a read
/// of `lba`: bytes `2k` and `2k+1` of the backing, the lower address high.
fn expect_word(dev: &Dev, lba: u32, k: usize) -> u16 {
    let base = lba as usize * 512;
    u16::from(dev.data[base + 2 * k]) << 8 | u16::from(dev.data[base + 2 * k + 1])
}

/// A distinct pattern the N64 writes into the buffer, nothing like the
/// backing's fresh bytes, so a write landing is unambiguous.
fn pattern(k: usize) -> u16 {
    let v = (k as u64).wrapping_mul(0x2545_F491_4F6C_DD1D) ^ 0xBEEF;
    (v & 0xFFFF) as u16
}

// ---------------------------------------------------------------------------
// The tests
// ---------------------------------------------------------------------------

const BLOCKS: u16 = 2;
const CAP: u32 = 64;

#[test]
fn a_read_returns_the_backing_bytes() {
    let d = design();
    let mut b = Bench::new(&d, Dev::new(CAP, 0, false));
    let lba = 10;
    let status = b.run(lba, BLOCKS, false);
    assert!(!status.err, "a good read has no error");

    // The buffer holds both blocks, big-endian, word by word.
    let words = BLOCKS as usize * 256;
    for k in 0..words {
        let w = b.read(Bench::buf(k as u64));
        assert!(!w.none, "the device owns its buffer at word {k}");
        assert_eq!(
            w.data,
            expect_word(&b.dev, lba, k),
            "buffer word {k} is the backing's two bytes"
        );
    }
}

#[test]
fn a_write_lands_in_the_backing_and_reads_back() {
    let d = design();
    let mut b = Bench::new(&d, Dev::new(CAP, 0, false));
    let lba = 20;
    let words = BLOCKS as usize * 256;

    // Fill the buffer with a pattern, write it to the device.
    for k in 0..words {
        b.write(Bench::buf(k as u64), pattern(k));
    }
    let status = b.run(lba, BLOCKS, true);
    assert!(!status.err, "a good write has no error");

    // It landed in the backing, big-endian.
    for k in 0..words {
        let base = lba as usize * 512;
        let hi = b.dev.data[base + 2 * k];
        let lo = b.dev.data[base + 2 * k + 1];
        assert_eq!(
            u16::from(hi) << 8 | u16::from(lo),
            pattern(k),
            "backing word {k} is what the N64 wrote"
        );
    }

    // And a read of the same blocks returns it: both directions round-trip
    // through the generic port. (The buffer is overwritten by the read.)
    let status = b.run(lba, BLOCKS, false);
    assert!(!status.err);
    for k in 0..words {
        let w = b.read(Bench::buf(k as u64));
        assert_eq!(w.data, pattern(k), "read-back word {k} is the pattern");
    }
}

#[test]
fn a_slow_backing_drops_nothing() {
    let d = design();
    // A delayed ack and stalled data streams: the slow path.
    let mut b = Bench::new(&d, Dev::new(CAP, 5, true));
    let lba = 30;
    let words = BLOCKS as usize * 256;

    for k in 0..words {
        b.write(Bench::buf(k as u64), pattern(k));
    }
    assert!(!b.run(lba, BLOCKS, true).err);
    for k in 0..words {
        let base = lba as usize * 512;
        let hi = b.dev.data[base + 2 * k];
        let lo = b.dev.data[base + 2 * k + 1];
        assert_eq!(
            u16::from(hi) << 8 | u16::from(lo),
            pattern(k),
            "slow write word {k}"
        );
    }

    assert!(!b.run(lba, BLOCKS, false).err);
    for k in 0..words {
        let w = b.read(Bench::buf(k as u64));
        assert_eq!(w.data, pattern(k), "slow read word {k}");
    }
}

#[test]
fn the_registers_read_back() {
    let d = design();
    let mut b = Bench::new(&d, Dev::new(CAP, 0, false));
    b.write(Bench::reg(0), 0x1234);
    b.write(Bench::reg(1), 0xABCD);
    b.write(Bench::reg(2), 2);
    b.write(Bench::reg(3), 1);
    assert_eq!(b.read(Bench::reg(0)).data, 0x1234, "LBA low reads back");
    assert_eq!(b.read(Bench::reg(1)).data, 0xABCD, "LBA high reads back");
    assert_eq!(b.read(Bench::reg(2)).data, 2, "COUNT reads back");
    assert_eq!(b.read(Bench::reg(3)).data, 1, "DIR reads back");
    // GO reads zero, and the device owns the register (not open bus).
    let w = b.read(Bench::reg(4));
    assert!(!w.none);
    assert_eq!(w.data, 0);
}

#[test]
fn a_failed_block_sets_error() {
    let d = design();
    let mut b = Bench::new(&d, Dev::new(CAP, 0, false));
    // A read whose span runs past the backing: CAP-1 plus two blocks.
    let status = b.run(CAP - 1, BLOCKS, false);
    assert!(status.err, "a read past the backing raises ERR");
    assert!(status.done, "and still completes, so the bus is not hung");
}

#[test]
fn outside_the_window_is_open_bus() {
    let d = design();
    let mut b = Bench::new(&d, Dev::new(CAP, 0, false));
    // The ROM region, the save region, and IS-Viewer's own page: none are
    // the device's, so each is open bus (the ROM cart's stand-in).
    for byte in [0x1000_0000u64, 0x0800_0000, 0x13FF_0000, 0x13FF_0020] {
        let w = b.read(Bench::net_of(byte));
        assert!(w.none, "address {byte:#x} is open bus");
        assert_eq!(w.data, 0, "open bus reads zero at {byte:#x}");
    }
    // A register inside the window is owned, not open bus.
    let w = b.read(Bench::reg(5));
    assert!(!w.none, "the status register is the device's");
}
