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
//! - `a_dir1_transfer_writes_through_sd_host_and_reads_back`: the generic
//!   port backed by `ip/memory/sd_host`'s `sd_block` adapter on a real
//!   `sd_host` (`WRITE = 1`) on a model of an SD card at the four-bit bus.
//!   A DIR=1 transfer writes the buffer to the card the whole way through
//!   (CMD24/CMD25 and the DAT transmit path), and a DIR=0 read brings it
//!   back. The SD card model here is independent of `ip_sd_host`'s.
//!
//! # What these would not catch
//!
//! Most tests back the port with a simple RAM model; the SD round trip
//! backs it with `sd_host` and a card model, so writing to a card is now
//! exercised end to end in simulation. Nothing here runs on a part, uses a
//! real block image, or drives the processor: the device is exercised
//! through its bus port, not by a game moving the buffer with PI DMA (that
//! path is `n64_pi`'s and is only described in the module header). A
//! misreading shared between the device and a model would pass; the models
//! are this file's, written from the documented ports.

#![cfg(all(feature = "verilog", feature = "sim"))]

use std::collections::{HashMap, VecDeque};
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

// ---------------------------------------------------------------------------
// The block device backed by `sd_host`, through the `sd_block` adapter
// ---------------------------------------------------------------------------
//
// `n64_blkdev`'s generic `blk_*` port, on `sd_block`, on `sd_host`, on a
// model of an SD card at the four-bit bus. A DIR=1 transfer therefore goes
// the whole way: the N64 fills the buffer, the device streams it out the
// block port, `sd_host` issues CMD24/CMD25 and drives the bytes onto DAT,
// and the card stores them -- then a DIR=0 read brings them back. The card
// model here is this file's, written from the SD Physical Layer Simplified
// Specification and independent of `ip_sd_host`'s, so the two agreeing is a
// second reading, not the same one twice.

/// The test top: `n64_blkdev` on `sd_block` on `sd_host`, with the same
/// cartridge-bus mux `n64_core` carries and an open-bus stand-in for the
/// ROM cartridge. The SD pins come out for the card model.
const SD_TOP: &str = r#"
module blk_sd_tb #(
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
    output wire        sd_ready,
    output wire        sd_clk,
    output wire        sd_cmd_o,
    output wire        sd_cmd_oe,
    input  wire        sd_cmd_i,
    input  wire [3:0]  sd_dat_i,
    output wire [3:0]  sd_dat_o,
    output wire        sd_dat_oe
);
    wire        in_blk = (cart_addr[31:16] == 16'h13FE);
    wire        blk_cready;
    wire [15:0] blk_crdata;

    reg other_ready;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) other_ready <= 1'b0;
        else        other_ready <= cart_req && !in_blk && !other_ready;
    end

    wire        blk_req, blk_write, blk_ack, blk_wvalid, blk_wready;
    wire        blk_rvalid, blk_rready, blk_done, blk_err;
    wire [31:0] blk_lba;
    wire [7:0]  blk_count, blk_wdata, blk_rdata;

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

    // A fast sim clock: identification is eight cycles a card clock and the
    // limits are short enough to wait out, as in `ip_sd_host`.
    sd_block #(
        .CLK_HZ(3200000), .INIT_HZ(400000), .DS_HZ(800000), .HS_HZ(1600000),
        .HIGH_SPEED(0), .SAMPLE_DS(1), .SAMPLE_HS(0),
        .PWRUP_US(100), .ACMD41_MS(20), .READ_MS(2), .BUSY_MS(2)
    ) back (
        .clk(clk), .rst_n(rst_n), .ready(sd_ready), .failed(),
        .blk_req(blk_req), .blk_lba(blk_lba), .blk_count(blk_count),
        .blk_write(blk_write), .blk_ack(blk_ack),
        .blk_wdata(blk_wdata), .blk_wvalid(blk_wvalid), .blk_wready(blk_wready),
        .blk_rdata(blk_rdata), .blk_rvalid(blk_rvalid), .blk_rready(blk_rready),
        .blk_done(blk_done), .blk_err(blk_err),
        .sd_clk(sd_clk), .sd_cmd_o(sd_cmd_o), .sd_cmd_oe(sd_cmd_oe),
        .sd_cmd_i(sd_cmd_i), .sd_dat_i(sd_dat_i),
        .sd_dat_o(sd_dat_o), .sd_dat_oe(sd_dat_oe)
    );

    assign cart_ready = in_blk ? blk_cready : other_ready;
    assign cart_none  = in_blk ? 1'b0       : other_ready;
    assign cart_rdata = in_blk ? blk_crdata : 16'd0;
endmodule
"#;

fn sd_design() -> Design {
    let sd = |rel: &str| read(&format!("ip/memory/sd_host/rtl/{rel}"));
    let all = [
        read("examples/n64/rtl/n64_blkdev.v"),
        sd("sd_host.v"),
        sd("sd_block.v"),
        ("blk_sd_tb.v".to_owned(), SD_TOP.to_owned()),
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
    let options = ElabOptions::new(Dialect::Verilog2005).with_top("blk_sd_tb");
    let refs: Vec<_> = files.iter().collect();
    let design = elaborate(&refs, &options, &mut diags);
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    design.expect("a design")
}

// --- the SD card's two CRCs and its frames (section 4.5) -------------------

fn crc7(bits: &[bool]) -> u8 {
    let mut c = 0u8;
    for &b in bits {
        let top = c & 0x40 != 0;
        c = (c << 1) & 0x7F;
        if top != b {
            c ^= 0x09;
        }
    }
    c
}

fn crc16_step(c: u16, b: bool) -> u16 {
    let top = c & 0x8000 != 0;
    let c = c << 1;
    if top != b { c ^ 0x1021 } else { c }
}

fn bits_of(v: u64, n: u32) -> Vec<bool> {
    (0..n).rev().map(|i| v >> i & 1 == 1).collect()
}

fn num(bits: &[bool]) -> u64 {
    bits.iter().fold(0, |a, &b| a << 1 | u64::from(b))
}

fn sd_frame(idx: u8, payload: u32) -> Vec<bool> {
    let mut f = vec![false, false];
    f.extend(bits_of(u64::from(idx), 6));
    f.extend(bits_of(u64::from(payload), 32));
    let c = crc7(&f);
    f.extend(bits_of(u64::from(c), 7));
    f.push(true);
    f
}

/// A block's 1042 nibbles for sending: a start nibble, two nibbles a byte
/// (high first, DAT3 the high bit), the 16-nibble CRC of each line, an end.
fn sd_nibbles(bytes: &[u8]) -> Vec<u8> {
    let mut nibs = vec![0u8];
    for b in bytes {
        nibs.push(b >> 4);
        nibs.push(b & 0xF);
    }
    let mut crc = [0u16; 4];
    for &n in &nibs[1..] {
        for (l, c) in crc.iter_mut().enumerate() {
            *c = crc16_step(*c, n >> l & 1 == 1);
        }
    }
    for k in (0..16).rev() {
        let mut n = 0u8;
        for (l, c) in crc.iter().enumerate() {
            n |= u8::from(c >> k & 1 == 1) << l;
        }
        nibs.push(n);
    }
    nibs.push(0xF);
    nibs
}

/// A fresh block's byte, for a block never written.
fn sd_fresh(block: u32, i: usize) -> u8 {
    let mut x = (u64::from(block) << 9 | i as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    x ^= x >> 29;
    (x & 0xFF) as u8
}

/// A block being written in: its phase, bytes and per-line CRC.
struct WrRecv {
    block: u32,
    multi: bool,
    phase: u8,
    nib: u32,
    hi: Option<u8>,
    bytes: Vec<u8>,
    crc: [u16; 4],
}

const IDLE: u8 = 0;
const READY: u8 = 1;
const IDENT: u8 = 2;
const STBY: u8 = 3;
const TRAN: u8 = 4;
const DATA: u8 = 5;

/// A high-capacity SD card at the four-bit bus: enough of the specification
/// to be identified, read and written. It is independent of the model in
/// `ip_sd_host`.
struct SdCard {
    blocks: u32,
    rca: u16,
    state: u8,
    app: bool,
    wide: bool,
    store: HashMap<u32, Vec<u8>>,
    reading: Option<(u32, bool)>,
    wr: Option<WrRecv>,
    ncr: u32,
    nac: u32,
    gap: u32,
    wbusy: u32,
    rx: Vec<bool>,
    cmd_q: VecDeque<bool>,
    cmd_wait: u32,
    dat_q: VecDeque<u8>,
    dat_wait: u32,
    cmd_out: Option<bool>,
    dat_out: Option<u8>,
    violations: Vec<String>,
}

impl SdCard {
    fn new() -> SdCard {
        SdCard {
            blocks: 1 << 20,
            rca: 0xC3A5,
            state: IDLE,
            app: false,
            wide: false,
            store: HashMap::new(),
            reading: None,
            wr: None,
            ncr: 4,
            nac: 20,
            gap: 12,
            wbusy: 6,
            rx: Vec::new(),
            cmd_q: VecDeque::new(),
            cmd_wait: 0,
            dat_q: VecDeque::new(),
            dat_wait: 0,
            cmd_out: None,
            dat_out: None,
            violations: Vec::new(),
        }
    }

    fn block(&self, n: u32) -> Vec<u8> {
        self.store
            .get(&n)
            .cloned()
            .unwrap_or_else(|| (0..512).map(|i| sd_fresh(n, i)).collect())
    }

    /// A rising card-clock edge: the host's command line, whether it drives
    /// it, and the nibble it drives on the data lines for a write.
    fn rise(&mut self, line: bool, host: bool, dat_host: Option<u8>) {
        if host && self.cmd_out.is_some() {
            self.violations.push("host drives CMD over the card".into());
        }
        if dat_host.is_some() && self.dat_out.is_some() {
            self.violations.push("host drives DAT over the card".into());
        }
        if let Some(nib) = dat_host
            && self.wr.is_some()
        {
            self.recv_dat(nib);
        }
        if self.cmd_out.is_none() && self.cmd_q.is_empty() {
            if !self.rx.is_empty() {
                self.rx.push(line);
                if self.rx.len() == 48 {
                    self.command();
                }
            } else if !line {
                self.rx.push(false);
            }
        }
    }

    fn fall(&mut self) {
        self.launch();
    }

    fn launch(&mut self) {
        self.cmd_out = if self.cmd_wait > 0 {
            self.cmd_wait -= 1;
            None
        } else {
            self.cmd_q.pop_front()
        };
        if self.dat_wait > 0 {
            self.dat_wait -= 1;
            self.dat_out = None;
        } else {
            self.dat_out = self.dat_q.pop_front();
            if self.dat_out.is_some() && self.dat_q.is_empty() {
                self.block_sent();
            }
        }
    }

    /// A read block has just gone out: send the next of a CMD18, or end.
    fn block_sent(&mut self) {
        match self.reading {
            Some((next, true)) => {
                let next = next + 1;
                self.reading = Some((next, true));
                if next < self.blocks {
                    let b = self.block(next);
                    self.send_block(&b, self.gap);
                }
            }
            Some((_, false)) => {
                self.reading = None;
                self.state = TRAN;
            }
            None => {}
        }
    }

    fn send_block(&mut self, bytes: &[u8], wait: u32) {
        self.dat_q = sd_nibbles(bytes).into();
        self.dat_wait = wait;
    }

    fn answer(&mut self, bits: Vec<bool>) {
        self.cmd_q = bits.into();
        self.cmd_wait = self.ncr;
    }

    fn status(&self) -> u32 {
        (u32::from(self.state) << 9) | (1 << 8) | (u32::from(self.app) << 5)
    }

    fn r1(&mut self, idx: u8) {
        let s = self.status();
        self.answer(sd_frame(idx, s));
    }

    fn command(&mut self) {
        let bits = std::mem::take(&mut self.rx);
        let idx: u8 = cast(num(&bits[2..8]));
        let arg: u32 = cast(num(&bits[8..40]));
        if u64::from(crc7(&bits[..40])) != num(&bits[40..47]) {
            self.violations.push(format!("CMD{idx} with a wrong CRC7"));
            return;
        }
        let app = std::mem::take(&mut self.app);
        match (app, idx, self.state) {
            (_, 0, _) => {
                self.state = IDLE;
                self.wide = false;
                self.reading = None;
                self.wr = None;
                self.dat_q.clear();
            }
            (false, 8, IDLE) => self.answer(sd_frame(8, 0x1AA)),
            (_, 55, _) => {
                self.app = true;
                self.r1(55);
            }
            (true, 41, IDLE) => {
                // Ready at once, high capacity.
                let ocr = 0x00FF_8000u32 | (1 << 31) | (1 << 30);
                self.state = READY;
                let mut f = vec![false, false];
                f.extend(bits_of(0x3F, 6));
                f.extend(bits_of(u64::from(ocr), 32));
                f.extend(bits_of(0xFF, 8));
                self.answer(f);
            }
            (false, 2, READY) => {
                let cid: Vec<bool> = (0..120).map(|i| i * 7 % 5 < 2).collect();
                let mut f = vec![false, false];
                f.extend(bits_of(0x3F, 6));
                f.extend(&cid);
                f.extend(bits_of(u64::from(crc7(&cid)), 7));
                f.push(true);
                self.state = IDENT;
                self.answer(f);
            }
            (false, 3, IDENT) | (false, 3, STBY) => {
                self.state = STBY;
                self.answer(sd_frame(3, u32::from(self.rca) << 16));
            }
            (false, 7, STBY) => {
                self.r1(7);
                self.state = TRAN;
            }
            (false, 13, _) => self.r1(13),
            (true, 6, TRAN) => {
                self.wide = arg & 3 == 2;
                self.r1(6);
            }
            (false, 17, TRAN) | (false, 18, TRAN) => {
                self.r1(idx);
                self.state = DATA;
                self.reading = Some((arg, idx == 18));
                let b = self.block(arg);
                self.send_block(&b, self.nac);
            }
            (false, 24, TRAN) | (false, 25, TRAN) => {
                if !self.wide {
                    self.violations
                        .push("a write before ACMD6 set four lines".into());
                }
                self.r1(idx);
                self.state = DATA;
                self.wr = Some(WrRecv {
                    block: arg,
                    multi: idx == 25,
                    phase: 0,
                    nib: 0,
                    hi: None,
                    bytes: Vec::new(),
                    crc: [0; 4],
                });
            }
            (false, 12, DATA) => {
                self.r1(12);
                self.reading = None;
                self.wr = None;
                self.dat_q.clear();
                self.state = TRAN;
            }
            _ => {} // an illegal command: no answer
        }
    }

    fn recv_dat(&mut self, nib: u8) {
        let phase = self.wr.as_ref().expect("a write").phase;
        if phase == 3 {
            self.finish_write();
            return;
        }
        let w = self.wr.as_mut().expect("a write");
        match phase {
            0 => {
                if nib & 1 == 0 {
                    w.phase = 1;
                    w.nib = 0;
                    w.hi = None;
                    w.bytes.clear();
                    w.crc = [0; 4];
                }
            }
            1 => {
                for (l, c) in w.crc.iter_mut().enumerate() {
                    *c = crc16_step(*c, nib >> l & 1 == 1);
                }
                match w.hi {
                    None => w.hi = Some(nib),
                    Some(h) => {
                        w.bytes.push(h << 4 | nib);
                        w.hi = None;
                    }
                }
                w.nib += 1;
                if w.nib == 1024 {
                    w.phase = 2;
                    w.nib = 0;
                }
            }
            _ => {
                for (l, c) in w.crc.iter_mut().enumerate() {
                    *c = crc16_step(*c, nib >> l & 1 == 1);
                }
                w.nib += 1;
                if w.nib == 16 {
                    w.phase = 3;
                }
            }
        }
    }

    fn finish_write(&mut self) {
        let w = self.wr.take().expect("a write");
        let crc_ok = w.crc.iter().all(|&c| c == 0) && w.bytes.len() == 512;
        let token = if crc_ok { [0u8, 1, 0] } else { [1, 0, 1] };
        if crc_ok {
            self.store.insert(w.block, w.bytes);
        }
        let mut nibs = vec![0xEu8];
        for b in token {
            nibs.push(if b == 1 { 0xF } else { 0xE });
        }
        nibs.push(0xF);
        nibs.resize(nibs.len() + self.wbusy as usize, 0xE);
        self.dat_q = nibs.into();
        self.dat_wait = 2;
        if w.multi {
            self.wr = Some(WrRecv {
                block: w.block + 1,
                multi: true,
                phase: 0,
                nib: 0,
                hi: None,
                bytes: Vec::new(),
                crc: [0; 4],
            });
        } else {
            self.state = TRAN;
        }
    }
}

/// The cartridge bench with the card at the SD pins.
struct SdBench<'d> {
    sim: Simulator<'d>,
    clk: NetHandle,
    cart_req: NetHandle,
    cart_we: NetHandle,
    cart_addr: NetHandle,
    cart_wdata: NetHandle,
    cart_ready: NetHandle,
    cart_rdata: NetHandle,
    sd_ready: NetHandle,
    sd_clk: NetHandle,
    cmd_o: NetHandle,
    cmd_oe: NetHandle,
    cmd_i: NetHandle,
    dat_i: NetHandle,
    dat_o: NetHandle,
    dat_oe: NetHandle,
    card: SdCard,
    clk_was: bool,
    oe: bool,
    o: bool,
}

impl<'d> SdBench<'d> {
    fn new(design: &'d Design) -> SdBench<'d> {
        let mut sim = Simulator::new(design, SimOptions::default())
            .unwrap_or_else(|e| panic!("cannot simulate: {} problem(s)", e.len()));
        let net = |sim: &Simulator<'d>, name: &str| {
            let path = format!("{}.{name}", sim.top_name());
            sim.net(&path).unwrap_or_else(|| panic!("no net {path}"))
        };
        let clk = net(&sim, "clk");
        sim.set(clk, Logic::from_bool(false));
        let mut b = SdBench {
            cart_req: net(&sim, "cart_req"),
            cart_we: net(&sim, "cart_we"),
            cart_addr: net(&sim, "cart_addr"),
            cart_wdata: net(&sim, "cart_wdata"),
            cart_ready: net(&sim, "cart_ready"),
            cart_rdata: net(&sim, "cart_rdata"),
            sd_ready: net(&sim, "sd_ready"),
            sd_clk: net(&sim, "sd_clk"),
            cmd_o: net(&sim, "sd_cmd_o"),
            cmd_oe: net(&sim, "sd_cmd_oe"),
            cmd_i: net(&sim, "sd_cmd_i"),
            dat_i: net(&sim, "sd_dat_i"),
            dat_o: net(&sim, "sd_dat_o"),
            dat_oe: net(&sim, "sd_dat_oe"),
            card: SdCard::new(),
            clk_was: false,
            oe: false,
            o: true,
            clk,
            sim,
        };
        let rst_n = net(&b.sim, "rst_n");
        for (h, w) in [
            (rst_n, 1),
            (b.cart_req, 1),
            (b.cart_we, 1),
            (b.cart_addr, 31),
            (b.cart_wdata, 16),
        ] {
            b.sim.set(h, Logic::from_u64(0, w));
        }
        b.sim.set(b.cmd_i, Logic::from_bool(true));
        b.sim.set(b.dat_i, Logic::from_u64(0xF, 4));
        b.step();
        b.step();
        b.sim.set(rst_n, Logic::from_bool(true));
        b
    }

    fn set(&mut self, h: NetHandle, width: u32, v: u64) {
        self.sim.set(h, Logic::from_u64(v, width));
    }

    fn getx(&self, h: NetHandle) -> u64 {
        self.sim.get(h).to_u64().unwrap_or(0)
    }

    fn high(&self, h: NetHandle) -> bool {
        self.sim.get(h).to_u64() == Some(1)
    }

    /// One cycle: present the card's drive to the design, apply the edge,
    /// then let the card see the card-clock edge.
    fn step(&mut self) {
        let line = if self.oe {
            self.o
        } else {
            self.card.cmd_out.unwrap_or(true)
        };
        self.set(self.cmd_i, 1, u64::from(line));
        self.set(self.dat_i, 4, u64::from(self.card.dat_out.unwrap_or(0xF)));
        self.sim.run_for(HALF);
        self.sim.set(self.clk, Logic::from_bool(true));
        self.sim.run_for(HALF);
        self.sim.set(self.clk, Logic::from_bool(false));

        let clk = self.high(self.sd_clk);
        self.oe = self.high(self.cmd_oe);
        self.o = self.high(self.cmd_o);
        if clk && !self.clk_was {
            let dat_host = if self.high(self.dat_oe) {
                Some(cast::<u8>(self.getx(self.dat_o)))
            } else {
                None
            };
            self.card.rise(!self.oe || self.o, self.oe, dat_host);
        } else if !clk && self.clk_was {
            self.card.fall();
        }
        self.clk_was = clk;
    }

    fn until(&mut self, limit: u64, who: &str, f: impl Fn(&SdBench<'d>) -> bool) {
        for _ in 0..limit {
            if f(self) {
                return;
            }
            self.step();
        }
        assert!(f(self), "{who}: nothing within {limit} cycles");
    }

    fn net_of(byte: u64) -> u64 {
        byte >> 1
    }
    fn reg(word: u64) -> u64 {
        Self::net_of(0x13FE_0000 + word * 2)
    }
    fn buf(word: u64) -> u64 {
        Self::net_of(0x13FE_0000 + 0x1000 + word * 2)
    }

    fn read(&mut self, net: u64) -> u16 {
        self.set(self.cart_addr, 31, net);
        self.set(self.cart_we, 1, 0);
        self.set(self.cart_req, 1, 1);
        self.until(200_000, "a cart read completes", |c| c.high(c.cart_ready));
        let w = cast(self.getx(self.cart_rdata));
        self.set(self.cart_req, 1, 0);
        self.step();
        w
    }

    fn write(&mut self, net: u64, v: u16) {
        self.set(self.cart_addr, 31, net);
        self.set(self.cart_wdata, 16, u64::from(v));
        self.set(self.cart_we, 1, 1);
        self.set(self.cart_req, 1, 1);
        self.until(200_000, "a cart write completes", |c| c.high(c.cart_ready));
        self.set(self.cart_req, 1, 0);
        self.set(self.cart_we, 1, 0);
        self.step();
    }

    fn status(&mut self) -> Status {
        let s = self.read(Self::reg(5));
        Status {
            busy: s & 1 != 0,
            done: s & 2 != 0,
            err: s & 4 != 0,
        }
    }

    fn run(&mut self, lba: u32, count: u16, write: bool) -> Status {
        self.write(Self::reg(0), cast(u64::from(lba) & 0xFFFF));
        self.write(Self::reg(1), cast(u64::from(lba) >> 16));
        self.write(Self::reg(2), count);
        self.write(Self::reg(3), u16::from(write));
        self.write(Self::reg(4), 1); // GO
        let s = self.status();
        assert!(s.busy, "BUSY right after GO");
        for _ in 0..200_000 {
            let s = self.status();
            if !s.busy {
                assert!(s.done, "DONE when the transfer ends");
                return s;
            }
        }
        panic!("the transfer did not finish");
    }
}

/// The pattern the N64 writes into the buffer, nothing like a fresh card.
fn sd_wpattern(k: usize) -> u16 {
    let v = (k as u64).wrapping_mul(0x2545_F491_4F6C_DD1D) ^ 0x1234;
    (v & 0xFFFF) as u16
}

#[test]
fn a_dir1_transfer_writes_through_sd_host_and_reads_back() {
    let d = sd_design();
    let mut b = SdBench::new(&d);
    // Identification, which `sd_host` does by itself after reset.
    b.until(400_000, "the card comes up", |c| c.high(c.sd_ready));

    let lba = 0x20u32;
    let words = BLOCKS as usize * 256;

    // The N64 fills the data buffer, then a DIR=1 transfer streams it out
    // the block port and `sd_host` writes it to the card.
    for k in 0..words {
        b.write(SdBench::buf(k as u64), sd_wpattern(k));
    }
    let st = b.run(lba, BLOCKS, true);
    assert!(!st.err, "a good write has no error");

    // It landed on the card, big-endian, the byte at the lower address high.
    for k in 0..words {
        let blk = lba + cast::<u32>((k / 256) as u64);
        let off = (k % 256) * 2;
        let stored = b.card.store.get(&blk).expect("the block was written");
        assert_eq!(
            u16::from(stored[off]) << 8 | u16::from(stored[off + 1]),
            sd_wpattern(k),
            "card block {blk} word {}",
            k % 256
        );
    }

    // A DIR=0 read of the same blocks brings it back through `sd_host`.
    let st = b.run(lba, BLOCKS, false);
    assert!(!st.err, "a good read has no error");
    for k in 0..words {
        assert_eq!(
            b.read(SdBench::buf(k as u64)),
            sd_wpattern(k),
            "read-back word {k}"
        );
    }

    assert!(
        b.card.violations.is_empty(),
        "the card objected: {:?}",
        b.card.violations
    );
}
