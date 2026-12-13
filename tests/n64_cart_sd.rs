//! `examples/n64/rtl/n64_cart_sd.v`, the SD-card cartridge backend, driven
//! through its PI bus with a real `sd_host` and a pin-level model of an SD
//! card behind it.
//!
//! # What is built
//!
//! A small top (`cart_sd_tb`, below) wires `n64_cart_sd` to an `sd_host`
//! exactly as `n64_core` does under `ROM_SOURCE = 1`, and brings out the
//! PI cartridge bus and the four SD pins. The card is the model from
//! `tests/ip_sd_host.rs` — written from the SD Physical Layer Simplified
//! Specification and from nothing else — reduced here to the read path
//! these tests use; its identification, its CRC7/CRC16 checking, its
//! clock-speed and timing rules and its block reads are unchanged, so a
//! host that got any of them wrong would not get through identification or
//! would read the wrong bytes. The ROM is a file on the card: a small
//! explicit image placed at a base block, and beyond it the card's own
//! deterministic per-block hash, so a read from the wrong block is a wrong
//! block.
//!
//! # What these prove
//!
//! - `a_rom_word_is_the_two_bytes_of_the_extent`: the PI address maps to a
//!   byte offset into the file and a word is its two bytes big-endian, the
//!   order a `.z64` has; checked word by word across a 512-byte block
//!   boundary, where a cache miss reads a fresh block.
//! - `a_multi_megabyte_offset_reads_from_the_card`: a read at 24 MiB — past
//!   the ~21 MiB a ROM-in-SDRAM cartridge can hold, so one that only the SD
//!   path can serve — returns the card's bytes for the block that offset
//!   lands in, proving the 32 MiB (byte-addressed) address path.
//! - `past_the_cap_the_bus_is_open`: at and beyond `ROM_BYTES` the cart is
//!   open bus (`cart_none`, zero), as a real cartridge is, and a write to
//!   the ROM is accepted and changes nothing.
//! - `the_base_block_is_the_callers`: moving `rom_base_lba` moves the whole
//!   ROM on the card, which is the run-time interface the board drives.
//!
//! # The SDRAM cache
//!
//! The second half of this file is the same cartridge with `SDRAM_CACHE`
//! (`n64_core`'s `ROM_SOURCE = 2`): `n64_sd_cache` on an `sdram_burst`
//! and the SDRAM model of `tests/sdram_model`, behind a host that ignores
//! `rd_ready` (`fake_sd_host`, below) and once behind `sd_host` and the
//! card. `examples/n64/README.md`, "The card cached in the SDRAM", lists
//! what each test would fail on. All but the last were seen to fail
//! against that fault, put into the RTL by hand; the one behind the real
//! host was not tried that way.
//!
//! # What these would not catch
//!
//! Nothing analogue — the sample point is a cycle here, not a setup/hold
//! time — nor a misreading the card model shares with `sd_host` (they have
//! one author; `tests/ip_sd_host.rs` says so), nor — without the SDRAM
//! cache — the card's error path (a failed read returning a zero word),
//! which is `sd_host`'s own tests' to drive; the cache's tests do drive
//! it. They do not run the
//! processor: the ROM is read through the cart's bus port, not by a game.

#![cfg(all(feature = "ip", feature = "sim", feature = "verilog"))]

use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};

use reticle::diag::Diagnostics;
use reticle::ir::Design;
use reticle::logic::Logic;
use reticle::sim::{NetHandle, SimOptions, Simulator};
use reticle::source::SourceMap;
use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};

mod sdram_model;
use sdram_model::{Pins as SdramPins, Sdram, Timing};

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

/// The test top: `n64_cart_sd` and an `sd_host`, wired as `n64_core` wires
/// them, with the PI bus and the SD pins brought out. The `sd_host`
/// parameters are `tests/ip_sd_host.rs`'s sim ones: a 3.2 MHz system clock,
/// so identification is eight cycles a card clock and the waits are short.
const TOP: &str = r#"
module cart_sd_tb #(
    parameter [31:0] ROM_BYTES = 32'h0200_0000
) (
    input  wire        clk,
    input  wire        rst_n,
    input  wire [31:0] rom_base_lba,
    input  wire        cart_req,
    input  wire        cart_we,
    input  wire [31:1] cart_addr,
    input  wire [15:0] cart_wdata,
    output wire        cart_ready,
    output wire        cart_none,
    output wire [15:0] cart_rdata,
    output wire        text_valid,
    output wire [7:0]  text_data,
    input  wire        text_ready,
    output wire        sd_ready,
    output wire        sd_clk,
    output wire        sd_cmd_o,
    output wire        sd_cmd_oe,
    input  wire        sd_cmd_i,
    input  wire [3:0]  sd_dat_i
);
    localparam CNT_W = 24;
    wire                hc_valid, hc_ready, hh_ready, hh_valid, hh_done, hh_failed;
    wire [31:0]         hc_lba;
    wire [CNT_W-1:0]    hc_count;
    wire [7:0]          hh_data;
    wire [3:0]          hh_err;

    n64_cart_sd #(.ROM_BYTES(ROM_BYTES), .CNT_W(CNT_W), .CACHE_BITS(4)) cart (
        .clk(clk), .rst_n(rst_n),
        .rom_base_lba(rom_base_lba),
        .cart_req(cart_req), .cart_we(cart_we), .cart_addr(cart_addr),
        .cart_wdata(cart_wdata), .cart_ready(cart_ready),
        .cart_none(cart_none), .cart_rdata(cart_rdata),
        .h_cmd_valid(hc_valid), .h_cmd_ready(hc_ready),
        .h_cmd_lba(hc_lba), .h_cmd_count(hc_count),
        .h_data(hh_data), .h_valid(hh_valid), .h_ready(hh_ready),
        .h_done(hh_done), .h_err_code(hh_err), .h_failed(hh_failed),
        .text_valid(text_valid), .text_data(text_data), .text_ready(text_ready)
    );

    sd_host #(
        .CLK_HZ(3200000), .INIT_HZ(400000), .DS_HZ(800000), .HS_HZ(1600000),
        .HIGH_SPEED(0), .SAMPLE_DS(1), .SAMPLE_HS(0),
        .PWRUP_US(100), .ACMD41_MS(20), .READ_MS(2), .BUSY_MS(2), .CNT_W(CNT_W)
    ) host (
        .clk(clk), .rst_n(rst_n), .restart(1'b0),
        .ready(sd_ready), .failed(hh_failed), .card_hc(), .card_hs(),
        .cmd_valid(hc_valid), .cmd_ready(hc_ready),
        .cmd_lba(hc_lba), .cmd_count(hc_count),
        .rd_data(hh_data), .rd_valid(hh_valid), .rd_last(), .rd_ready(hh_ready),
        .done(hh_done), .err_code(hh_err), .err_cmd(), .err_resp(),
        .sd_clk(sd_clk), .sd_cmd_o(sd_cmd_o), .sd_cmd_oe(sd_cmd_oe),
        .sd_cmd_i(sd_cmd_i), .sd_dat_i(sd_dat_i)
    );
endmodule
"#;

fn design() -> Design {
    let all = [
        read("examples/n64/rtl/n64_cart_sd.v"),
        read("ip/memory/sd_host/rtl/sd_host.v"),
        read("ip/memory/sd_host/rtl/sd_extent_reader.v"),
        ("cart_sd_tb.v".to_owned(), TOP.to_owned()),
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
    let options = ElabOptions::new(Dialect::Verilog2005).with_top("cart_sd_tb");
    let refs: Vec<_> = files.iter().collect();
    let design = elaborate(&refs, &options, &mut diags);
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    design.expect("a design")
}

/// A value narrowed to the type it is known to fit.
fn cast<T: TryFrom<u64>>(v: u64) -> T
where
    T::Error: std::fmt::Debug,
{
    T::try_from(v).expect("the value fits")
}

// ---------------------------------------------------------------------------
// The two CRCs, and what a card holds (from `tests/ip_sd_host.rs`)
// ---------------------------------------------------------------------------

/// x^7 + x^3 + 1 over bits in the order they are sent (section 4.5).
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

/// x^16 + x^12 + x^5 + 1, likewise.
fn crc16(bits: &[bool]) -> u16 {
    let mut c = 0u16;
    for &b in bits {
        let top = c & 0x8000 != 0;
        c <<= 1;
        if top != b {
            c ^= 0x1021;
        }
    }
    c
}

/// The low `n` bits of `v`, most significant first.
fn bits_of(v: u64, n: u32) -> Vec<bool> {
    (0..n).rev().map(|i| v >> i & 1 == 1).collect()
}

fn num(bits: &[bool]) -> u64 {
    bits.iter().fold(0, |a, &b| a << 1 | u64::from(b))
}

/// A 48-bit frame: a command (`host`) or a response with an index and a
/// CRC7.
fn frame(host: bool, idx: u8, payload: u32) -> Vec<bool> {
    let mut f = vec![false, host];
    f.extend(bits_of(u64::from(idx), 6));
    f.extend(bits_of(u64::from(payload), 32));
    let c = crc7(&f);
    f.extend(bits_of(u64::from(c), 7));
    f.push(true);
    f
}

/// Byte `i` of block `block` of every card here: a hash of both, so a
/// block read from the wrong place is a wrong block.
fn content(block: u32, i: usize) -> u8 {
    let mut x = (u64::from(block) << 9 | i as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    x ^= x >> 29;
    (x & 0xFF) as u8
}

fn blocks_of(lba: u32, count: u32) -> Vec<u8> {
    (lba..lba + count)
        .flat_map(|b| (0..512).map(move |i| content(b, i)))
        .collect()
}

/// Bytes as they go over four data lines: a start nibble, two nibbles a
/// byte high one first, sixteen nibbles that are the CRC16 of each line,
/// an end nibble.
fn data_nibbles(bytes: &[u8]) -> Vec<u8> {
    let mut nibs = vec![0u8];
    for b in bytes {
        nibs.push(b >> 4);
        nibs.push(b & 0xF);
    }
    let crcs: Vec<u16> = (0..4)
        .map(|l| {
            let line: Vec<bool> = nibs[1..].iter().map(|n| n >> l & 1 == 1).collect();
            crc16(&line)
        })
        .collect();
    for k in (0..16).rev() {
        let mut n = 0u8;
        for (l, c) in crcs.iter().enumerate() {
            n |= u8::from(c >> k & 1 == 1) << l;
        }
        nibs.push(n);
    }
    nibs.push(0xF);
    nibs
}

// ---------------------------------------------------------------------------
// The card (from `tests/ip_sd_host.rs`, the read path only)
// ---------------------------------------------------------------------------

/// The states of section 4.8, with the numbers the card status gives them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum State {
    Idle = 0,
    Ready = 1,
    Ident = 2,
    Stby = 3,
    Tran = 4,
    Data = 5,
}

/// Which arrival of which command: `app` for one that follows CMD55.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct At {
    app: bool,
    idx: u8,
    nth: u32,
}

/// Something a card does wrong, on purpose. None is injected here; the
/// fault path is `tests/ip_sd_host.rs`'s to exercise, and is kept so the
/// model stays the one that was written and checked there.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fault {
    Silent(At),
    BadCrc(At),
    WrongIndex(At),
    EndLow(At),
    Status(At, u32),
    Stuck(At),
    Data { block: u32, at: usize, mask: u8 },
    NoData { block: u32 },
}

const OCR_33V: u32 = 0x00FF_8000;

struct Card {
    v2: bool,
    hc: bool,
    blocks: u32,
    ocr: u32,
    rca: u16,
    cmd6: bool,
    grants_hs: bool,
    rounds: u32,
    ncr: u32,
    nac: u32,
    gap: u32,
    busy: u32,
    hs_after: u32,
    quirk_last: bool,
    ocr_shown: Option<u32>,
    /// A file on the card: its first block and its bytes.
    image: Option<(u32, Vec<u8>)>,
    faults: Vec<Fault>,
    min_period: [u64; 3],

    present: bool,
    state: State,
    app: bool,
    cmd8: bool,
    wide: bool,
    hs: bool,
    hs_in: Option<u32>,
    switching: bool,
    stuck: bool,
    illegal: bool,
    crc_err: bool,
    past_end: bool,
    reading: Option<(u32, bool)>,
    rx: Vec<bool>,
    cmd_q: VecDeque<bool>,
    cmd_wait: u32,
    dat_q: VecDeque<u8>,
    dat_wait: u32,
    cmd_out: Option<bool>,
    dat_out: Option<u8>,
    clocks: u64,
    last_rise: Option<u64>,
    quiet_at: u64,
    first: bool,
    seen: std::collections::HashMap<(bool, u8), u32>,
    blocks_sent: u32,
    log: Vec<(bool, u8, u32)>,
    violations: Vec<String>,
    illegals: Vec<String>,
}

impl Card {
    fn sdhc() -> Card {
        Card {
            v2: true,
            hc: true,
            blocks: 1 << 20,
            ocr: OCR_33V,
            rca: 0xB368,
            cmd6: true,
            grants_hs: true,
            rounds: 2,
            ncr: 4,
            nac: 20,
            gap: 12,
            busy: 6,
            hs_after: 3,
            quirk_last: false,
            ocr_shown: None,
            image: None,
            faults: Vec::new(),
            min_period: [8, 4, 2],
            present: true,
            state: State::Idle,
            app: false,
            cmd8: false,
            wide: false,
            hs: false,
            hs_in: None,
            switching: false,
            stuck: false,
            illegal: false,
            crc_err: false,
            past_end: false,
            reading: None,
            rx: Vec::new(),
            cmd_q: VecDeque::new(),
            cmd_wait: 0,
            dat_q: VecDeque::new(),
            dat_wait: 0,
            cmd_out: None,
            dat_out: None,
            clocks: 0,
            last_rise: None,
            quiet_at: 0,
            first: true,
            seen: std::collections::HashMap::new(),
            blocks_sent: 0,
            log: Vec::new(),
            violations: Vec::new(),
            illegals: Vec::new(),
        }
    }

    /// What block `n` holds: the per-block hash, with the image overlaid
    /// where it reaches.
    fn block(&self, n: u32) -> Vec<u8> {
        let mut bytes = blocks_of(n, 1);
        if let Some((base, image)) = &self.image
            && n >= *base
        {
            let from = (n - base) as usize * 512;
            for (i, b) in image.iter().skip(from).take(512).enumerate() {
                bytes[i] = *b;
            }
        }
        bytes
    }

    fn has(&self, f: Fault) -> bool {
        self.faults.contains(&f)
    }

    fn violation(&mut self, what: &str) {
        self.violations
            .push(format!("clock {}: {what}", self.clocks));
    }

    /// The card clock rises: `line` is the command line, `host` whether the
    /// host drives it, `cycle` the system cycle for the frequency.
    fn rise(&mut self, cycle: u64, line: bool, host: bool) {
        if !self.present {
            return;
        }
        self.clocks += 1;
        let min = if self.hs {
            self.min_period[2]
        } else if self.state >= State::Stby {
            self.min_period[1]
        } else {
            self.min_period[0]
        };
        if let Some(prev) = self.last_rise
            && cycle - prev < min
        {
            self.violation(&format!(
                "a clock period of {} cycles in {:?}{}, where {min} is the shortest allowed",
                cycle - prev,
                self.state,
                if self.hs { " at high speed" } else { "" }
            ));
        }
        self.last_rise = Some(cycle);
        if host && self.cmd_out.is_some() {
            self.violation("the host drives the command line while the card does");
        }
        if self.cmd_out.is_none() && self.cmd_q.is_empty() {
            if !self.rx.is_empty() {
                self.rx.push(line);
                if self.rx.len() == 48 {
                    self.command();
                }
            } else if !line {
                if self.first && self.clocks <= 74 {
                    self.violation(&format!(
                        "a command after {} clocks, before the 74 a card is owed",
                        self.clocks - 1
                    ));
                } else if !self.first && self.clocks - self.quiet_at - 1 < 8 {
                    self.violation(&format!(
                        "a command {} clocks after the last frame, where 8 are owed",
                        self.clocks - self.quiet_at - 1
                    ));
                }
                self.first = false;
                self.rx.push(false);
            }
        }
        if self.hs {
            self.launch();
        }
    }

    /// The card clock falls.
    fn fall(&mut self) {
        if self.present && !self.hs {
            self.launch();
        }
    }

    /// The card puts its next bits on the lines: on the falling edge at
    /// default speed, on the rising one at high speed (section 6.6).
    fn launch(&mut self) {
        if self.cmd_wait > 0 {
            self.cmd_wait -= 1;
            self.cmd_out = None;
        } else {
            self.cmd_out = self.cmd_q.pop_front();
            if self.cmd_out.is_some() && self.cmd_q.is_empty() {
                self.quiet_at = self.clocks + 1;
            }
        }
        if self.stuck {
            self.dat_out = Some(0xE);
        } else if self.dat_wait > 0 {
            self.dat_wait -= 1;
            self.dat_out = None;
        } else {
            self.dat_out = self.dat_q.pop_front();
            if self.dat_out.is_some() && self.dat_q.is_empty() {
                self.block_sent();
            }
        }
        if let Some(n) = self.hs_in {
            if n == 0 {
                self.hs = true;
                self.hs_in = None;
            } else {
                self.hs_in = Some(n - 1);
            }
        }
    }

    /// The last nibble of whatever was on the data lines has gone.
    fn block_sent(&mut self) {
        if self.switching {
            self.switching = false;
            self.hs_in = Some(self.hs_after);
        }
        match self.reading {
            Some((next, true)) => {
                let next = next + 1;
                self.reading = Some((next, true));
                if next >= self.blocks {
                    self.past_end = true;
                } else {
                    self.send_block(&self.block(next), self.gap);
                }
            }
            Some((_, false)) => {
                self.reading = None;
                self.state = State::Tran;
            }
            None => {}
        }
    }

    fn send_block(&mut self, bytes: &[u8], wait: u32) {
        let n = self.blocks_sent;
        self.blocks_sent += 1;
        if self.has(Fault::NoData { block: n }) {
            return;
        }
        if !self.wide {
            self.violation("data asked for before ACMD6 set four lines");
            return;
        }
        let mut nibs = data_nibbles(bytes);
        for f in &self.faults {
            if let Fault::Data { block, at, mask } = *f
                && block == n
            {
                nibs[at] ^= mask;
            }
        }
        self.dat_q = nibs.into();
        self.dat_wait = wait;
    }

    /// The card status (section 4.10.1), for a response at `at`. The two
    /// error bits it reports are cleared by being reported.
    fn status(&mut self, at: At) -> u32 {
        let mut s = (self.state as u32) << 9 | 1 << 8;
        s |= u32::from(self.app) << 5;
        s |= u32::from(std::mem::take(&mut self.illegal)) << 22;
        s |= u32::from(std::mem::take(&mut self.crc_err)) << 23;
        for f in &self.faults {
            if let Fault::Status(a, bits) = *f
                && a == at
            {
                s |= bits;
            }
        }
        s
    }

    /// Queues a response, with whatever is to be wrong with it.
    fn answer(&mut self, at: At, mut bits: Vec<bool>) {
        let n = bits.len();
        if self.has(Fault::WrongIndex(at)) {
            bits[7] = !bits[7];
            let c = crc7(&bits[..40]);
            bits.splice(40..47, bits_of(u64::from(c), 7));
        }
        if self.has(Fault::BadCrc(at)) {
            bits[n - 3] = !bits[n - 3];
        }
        if self.has(Fault::EndLow(at)) {
            bits[n - 1] = false;
        }
        self.cmd_q = bits.into();
        self.cmd_wait = self.ncr;
    }

    fn r1(&mut self, at: At, extra: u32) {
        let s = self.status(at) | extra;
        self.answer(at, frame(false, at.idx, s));
    }

    fn busy_after(&mut self, at: At) {
        if self.has(Fault::Stuck(at)) {
            self.stuck = true;
        } else {
            self.dat_q = vec![0xE; self.busy as usize].into();
            self.dat_wait = 2;
        }
    }

    fn refuse(&mut self, at: At) {
        self.illegal = true;
        self.illegals.push(format!(
            "{}CMD{} in {:?}",
            if at.app { "A" } else { "" },
            at.idx,
            self.state
        ));
    }

    /// Forty-eight bits have come.
    fn command(&mut self) {
        let bits = std::mem::take(&mut self.rx);
        self.quiet_at = self.clocks;
        let idx: u8 = cast(num(&bits[2..8]));
        let arg: u32 = cast(num(&bits[8..40]));
        if !bits[1] {
            self.violation("a command whose direction bit is 0");
        }
        if !bits[47] {
            self.violation("a command whose end bit is 0");
        }
        if u64::from(crc7(&bits[..40])) != num(&bits[40..47]) {
            self.violation(&format!("CMD{idx} with a wrong CRC7"));
            self.crc_err = true;
            return;
        }
        let app = std::mem::take(&mut self.app);
        let nth = self.seen.entry((app, idx)).or_insert(0);
        let at = At {
            app,
            idx,
            nth: *nth,
        };
        *nth += 1;
        self.log.push((app, idx, arg));
        if self.has(Fault::Silent(at)) {
            return;
        }
        let addressed = (arg >> 16) as u16 == self.rca;
        match (app, idx, self.state) {
            (_, 0, _) => {
                self.state = State::Idle;
                self.cmd8 = false;
                self.wide = false;
                self.hs = false;
                self.hs_in = None;
                self.stuck = false;
                self.reading = None;
                self.dat_q.clear();
            }
            (false, 8, State::Idle) if self.v2 => {
                if arg >> 8 & 0xF == 1 {
                    self.cmd8 = true;
                    let echo = (arg & 0xFFF) ^ (self.status(at) & 0xFFF & !0x300);
                    self.answer(at, frame(false, 8, echo));
                } else {
                    self.violation("CMD8 without the 2.7-3.6 V supply range");
                }
            }
            (_, 55, _) => {
                let want = if self.state <= State::Ident {
                    0
                } else {
                    self.rca
                };
                if (arg >> 16) as u16 == want {
                    self.app = true;
                    self.r1(at, 0);
                } else {
                    self.violation("CMD55 to an address that is not the card's");
                }
            }
            (true, 41, State::Idle) => {
                if arg & 0x00FF_FFFF & self.ocr == 0 {
                    self.violation("ACMD41 with a voltage window the card does not share");
                    return;
                }
                let able = !self.hc || (self.cmd8 && arg >> 30 & 1 == 1);
                let mut ocr = self.ocr;
                if able && self.rounds == 0 {
                    ocr = self.ocr_shown.unwrap_or(ocr);
                    ocr |= 1 << 31 | u32::from(self.hc) << 30;
                    self.state = State::Ready;
                } else if able {
                    self.rounds -= 1;
                }
                let mut f = vec![false, false];
                f.extend(bits_of(0x3F, 6));
                f.extend(bits_of(u64::from(ocr), 32));
                f.extend(bits_of(0xFF, 8));
                self.answer(at, f);
            }
            (false, 2, State::Ready) => {
                let cid: Vec<bool> = (0..120).map(|i| i * 7 % 5 < 2).collect();
                let mut f = vec![false, false];
                f.extend(bits_of(0x3F, 6));
                f.extend(&cid);
                f.extend(bits_of(u64::from(crc7(&cid)), 7));
                f.push(true);
                self.state = State::Ident;
                self.answer(at, f);
            }
            (false, 3, State::Ident | State::Stby) => {
                let s = self.status(at);
                let short = (s >> 8 & 0xC000) | (s >> 6 & 0x2000) | (s & 0x1FFF);
                self.state = State::Stby;
                self.answer(at, frame(false, 3, u32::from(self.rca) << 16 | short));
            }
            (false, 7, State::Stby) if addressed => {
                self.r1(at, 0);
                self.state = State::Tran;
                self.busy_after(at);
            }
            (false, 13, State::Stby | State::Tran | State::Data) if addressed => self.r1(at, 0),
            (true, 6, State::Tran) => {
                self.wide = arg & 3 == 2;
                self.r1(at, 0);
            }
            (false, 16, State::Tran) => {
                if arg != 512 {
                    self.violation(&format!("CMD16 with a block length of {arg}"));
                }
                self.r1(at, 0);
            }
            (false, 6, State::Tran) if self.cmd6 => {
                self.r1(at, 0);
                let set = arg >> 31 == 1;
                let took = match arg & 0xF {
                    1 if self.grants_hs => 1,
                    0xF => u8::from(self.hs),
                    0 => 0,
                    _ => 0xF,
                };
                let mut status = [0u8; 64];
                status[1] = 100;
                status[13] = if self.grants_hs { 3 } else { 1 };
                status[12] = 0x80;
                status[16] = took;
                self.switching = set && took == 1;
                self.send_block(&status, self.nac);
            }
            (false, 17 | 18, State::Tran) => {
                let mut flags = 0u32;
                let block = if self.hc {
                    arg
                } else {
                    if !arg.is_multiple_of(512) {
                        self.violation(&format!(
                            "a read at byte {arg} of a standard-capacity card"
                        ));
                        flags |= 1 << 30;
                    }
                    arg / 512
                };
                if block >= self.blocks {
                    flags |= 1 << 31;
                }
                self.r1(at, flags);
                if flags == 0 {
                    self.state = State::Data;
                    self.reading = Some((block, idx == 18));
                    self.past_end = false;
                    self.send_block(&self.block(block), self.nac);
                }
            }
            (false, 12, State::Data) => {
                let past = self.quirk_last
                    && (self.past_end || self.reading.is_some_and(|(n, _)| n + 1 >= self.blocks));
                self.r1(at, u32::from(past) << 31);
                self.reading = None;
                self.dat_q.clear();
                self.state = State::Tran;
                self.busy_after(at);
            }
            _ => self.refuse(at),
        }
    }
}

// ---------------------------------------------------------------------------
// The simulation and the card's pins (from `tests/ip_sd_host.rs`)
// ---------------------------------------------------------------------------

const HALF: u64 = 5;

struct Sim<'d> {
    sim: Simulator<'d>,
    clk: NetHandle,
}

impl<'d> Sim<'d> {
    fn new(design: &'d Design) -> Sim<'d> {
        let mut sim = Simulator::new(design, SimOptions::default())
            .unwrap_or_else(|d| panic!("cannot simulate: {} problem(s)", d.len()));
        let clk = sim
            .net(&format!("{}.clk", sim.top_name()))
            .expect("a clock");
        sim.set(clk, Logic::from_bool(false));
        Sim { sim, clk }
    }

    fn net(&self, name: &str) -> NetHandle {
        let path = format!("{}.{name}", self.sim.top_name());
        self.sim
            .net(&path)
            .unwrap_or_else(|| panic!("no net {path}"))
    }

    fn set(&mut self, h: NetHandle, width: u32, v: u64) {
        self.sim.set(h, Logic::from_u64(v, width));
    }

    fn get(&self, h: NetHandle) -> u64 {
        let value = self.sim.get(h);
        value
            .to_u64()
            .unwrap_or_else(|| panic!("{} holds x: {value}", self.sim.net_name(h)))
    }

    fn high(&self, h: NetHandle) -> bool {
        self.get(h) == 1
    }

    fn step(&mut self) {
        self.sim.run_for(HALF);
        self.sim.set(self.clk, Logic::from_bool(true));
        self.sim.run_for(HALF);
        self.sim.set(self.clk, Logic::from_bool(false));
    }
}

struct Pins {
    sd_clk: NetHandle,
    cmd_o: NetHandle,
    cmd_oe: NetHandle,
    cmd_i: NetHandle,
    dat_i: NetHandle,
    card: Card,
    trip: usize,
    pipe: VecDeque<(Option<bool>, Option<u8>)>,
    clk_was: bool,
    oe: bool,
    o: bool,
    cycle: u64,
}

impl Pins {
    fn new(s: &Sim<'_>, card: Card, trip: usize) -> Pins {
        Pins {
            sd_clk: s.net("sd_clk"),
            cmd_o: s.net("sd_cmd_o"),
            cmd_oe: s.net("sd_cmd_oe"),
            cmd_i: s.net("sd_cmd_i"),
            dat_i: s.net("sd_dat_i"),
            card,
            trip,
            pipe: VecDeque::new(),
            clk_was: false,
            oe: false,
            o: true,
            cycle: 0,
        }
    }

    fn drive(&mut self, s: &mut Sim<'_>) {
        let now = if self.card.present {
            (self.card.cmd_out, self.card.dat_out)
        } else {
            (None, None)
        };
        self.pipe.push_back(now);
        let (cmd, dat) = if self.pipe.len() > self.trip {
            self.pipe.pop_front().expect("one")
        } else {
            (None, None)
        };
        let line = if self.oe { self.o } else { cmd.unwrap_or(true) };
        s.set(self.cmd_i, 1, u64::from(line));
        s.set(self.dat_i, 4, u64::from(dat.unwrap_or(0xF)));
    }

    fn watch(&mut self, s: &Sim<'_>) -> bool {
        self.cycle += 1;
        let clk = s.high(self.sd_clk);
        self.oe = s.high(self.cmd_oe);
        self.o = s.high(self.cmd_o);
        let rose = clk && !self.clk_was;
        if rose {
            self.card.rise(self.cycle, !self.oe || self.o, self.oe);
        } else if !clk && self.clk_was {
            self.card.fall();
        }
        self.clk_was = clk;
        rose
    }
}

// ---------------------------------------------------------------------------
// The cartridge bench
// ---------------------------------------------------------------------------

/// The byte at offset `o` of the ROM file on `card`, as the card would
/// return it: the explicit image where it reaches, the per-block hash
/// beyond. `base` is where the file's first block sits.
fn rom_byte(image: &[u8], base: u32, o: u64) -> u8 {
    let i = usize::try_from(o).expect("an offset in range");
    if i < image.len() {
        image[i]
    } else {
        let block = base + u32::try_from(o / 512).expect("a block number");
        content(block, i % 512)
    }
}

struct Cart<'d> {
    s: Sim<'d>,
    pins: Pins,
    rst_n: NetHandle,
    rom_base_lba: NetHandle,
    cart_req: NetHandle,
    cart_we: NetHandle,
    cart_addr: NetHandle,
    cart_wdata: NetHandle,
    cart_ready: NetHandle,
    cart_none: NetHandle,
    cart_rdata: NetHandle,
    sd_ready: NetHandle,
    text_ready: NetHandle,
}

/// How a cartridge read came back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Word {
    data: u16,
    none: bool,
}

impl<'d> Cart<'d> {
    fn new(design: &'d Design, card: Card, base_lba: u32) -> Cart<'d> {
        let s = Sim::new(design);
        let pins = Pins::new(&s, card, 0);
        let mut c = Cart {
            rst_n: s.net("rst_n"),
            rom_base_lba: s.net("rom_base_lba"),
            cart_req: s.net("cart_req"),
            cart_we: s.net("cart_we"),
            cart_addr: s.net("cart_addr"),
            cart_wdata: s.net("cart_wdata"),
            cart_ready: s.net("cart_ready"),
            cart_none: s.net("cart_none"),
            cart_rdata: s.net("cart_rdata"),
            sd_ready: s.net("sd_ready"),
            text_ready: s.net("text_ready"),
            pins,
            s,
        };
        for (h, w) in [
            (c.rst_n, 1),
            (c.cart_req, 1),
            (c.cart_we, 1),
            (c.cart_addr, 31),
            (c.cart_wdata, 16),
            (c.text_ready, 1),
        ] {
            c.s.set(h, w, 0);
        }
        c.s.set(c.rom_base_lba, 32, u64::from(base_lba));
        c.s.step();
        c.s.step();
        c.s.set(c.rst_n, 1, 1);
        c
    }

    /// One cycle: the card's side, the edge, the card's view of it.
    fn step(&mut self) {
        self.pins.drive(&mut self.s);
        self.s.step();
        self.pins.watch(&self.s);
    }

    /// Steps until `f` holds; panics after `limit` cycles.
    fn until(&mut self, limit: u64, who: &str, f: impl Fn(&Cart<'d>) -> bool) {
        for _ in 0..limit {
            if f(self) {
                return;
            }
            self.step();
        }
        assert!(f(self), "{who}: nothing within {limit} cycles");
    }

    /// Identification, to the host's `ready`.
    fn bring_up(&mut self) {
        self.until(400_000, "the card is identified", |c| c.s.high(c.sd_ready));
    }

    /// The cartridge address net for a PI byte address: the address with
    /// its low bit dropped, as the PI hands it over.
    fn addr_net(pi_addr: u64) -> u64 {
        pi_addr >> 1
    }

    /// One cartridge read of the ROM at byte offset `off` from 1000_0000.
    fn read(&mut self, off: u64) -> Word {
        let net = Self::addr_net(0x1000_0000 + off);
        self.s.set(self.cart_addr, 31, net);
        self.s.set(self.cart_we, 1, 0);
        self.s.set(self.cart_req, 1, 1);
        // A cache miss is a whole 512-byte block off the card; give it room.
        let mut word = None;
        self.until(80_000, "a cart read completes", |c| c.s.high(c.cart_ready));
        if self.s.high(self.cart_ready) {
            word = Some(Word {
                data: cast(self.s.get(self.cart_rdata)),
                none: self.s.high(self.cart_none),
            });
        }
        self.s.set(self.cart_req, 1, 0);
        self.step();
        word.expect("a word")
    }

    /// A write of `v` to the ROM at byte offset `off`: accepted, does
    /// nothing. Returns whether the cart said open bus.
    fn write(&mut self, off: u64, v: u16) -> bool {
        let net = Self::addr_net(0x1000_0000 + off);
        self.s.set(self.cart_addr, 31, net);
        self.s.set(self.cart_wdata, 16, u64::from(v));
        self.s.set(self.cart_we, 1, 1);
        self.s.set(self.cart_req, 1, 1);
        self.until(1_000, "a cart write completes", |c| c.s.high(c.cart_ready));
        let none = self.s.high(self.cart_none);
        self.s.set(self.cart_req, 1, 0);
        self.s.set(self.cart_we, 1, 0);
        self.step();
        none
    }

    fn clean(&self) {
        assert_eq!(self.pins.card.violations, Vec::<String>::new());
        assert_eq!(self.pins.card.illegals, Vec::<String>::new());
    }
}

/// A small synthetic ROM, distinct from the card's per-block hash so a
/// byte served from the wrong place is caught. It spans a block boundary.
fn synth_rom(len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| {
            let v = (i as u64).wrapping_mul(2_654_435_761) ^ (i as u64 >> 3);
            (v & 0xFF) as u8 ^ 0x5A
        })
        .collect()
}

// ---------------------------------------------------------------------------
// The tests
// ---------------------------------------------------------------------------

const BASE_LBA: u32 = 7;

#[test]
fn a_rom_word_is_the_two_bytes_of_the_extent() {
    let d = design();
    // A ROM that spans several blocks, placed at a non-zero base block.
    let rom = synth_rom(2050);
    let mut card = Card::sdhc();
    card.image = Some((BASE_LBA, rom.clone()));
    let mut c = Cart::new(&d, card, BASE_LBA);
    c.bring_up();

    // Word by word across the 512-byte block boundary: the first word of
    // block 1 (offset 512) is a cache miss, the rest hits. Each word's
    // high byte is the lower address, as a `.z64` has.
    for off in (500u64..528).step_by(2) {
        let w = c.read(off);
        assert!(!w.none, "the ROM answers at offset {off}");
        let k = usize::try_from(off).expect("an offset in range");
        let hi = rom[k];
        let lo = rom[k + 1];
        assert_eq!(
            w.data,
            u16::from(hi) << 8 | u16::from(lo),
            "word at offset {off}: high byte is the lower address"
        );
    }
    c.clean();
}

#[test]
fn a_multi_megabyte_offset_reads_from_the_card() {
    let d = design();
    let rom = synth_rom(2050);
    let mut card = Card::sdhc();
    card.image = Some((BASE_LBA, rom.clone()));
    let mut c = Cart::new(&d, card, BASE_LBA);
    c.bring_up();

    // 24 MiB: past the ~21 MiB a ROM-in-SDRAM cartridge can hold, so an
    // offset only the SD path can serve. It falls beyond the explicit
    // image, so the expected bytes are the card's per-block hash — proof
    // the byte-addressed path reaches a 32 MiB-range block.
    let megabyte = 1024 * 1024;
    for off in [
        24 * megabyte,
        24 * megabyte + 2,
        24 * megabyte + 510,
        31 * megabyte,
    ] {
        let w = c.read(off);
        assert!(!w.none, "the ROM answers at offset {off}");
        let hi = rom_byte(&rom, BASE_LBA, off);
        let lo = rom_byte(&rom, BASE_LBA, off + 1);
        assert_eq!(
            w.data,
            u16::from(hi) << 8 | u16::from(lo),
            "word at offset {off} (block {})",
            BASE_LBA as u64 + off / 512
        );
    }
    c.clean();
}

#[test]
fn past_the_cap_the_bus_is_open() {
    let d = design();
    let rom = synth_rom(2050);
    let mut card = Card::sdhc();
    card.image = Some((BASE_LBA, rom.clone()));
    let mut c = Cart::new(&d, card, BASE_LBA);
    c.bring_up();

    // One good read, so the path is known to work before the cap.
    let w = c.read(0);
    assert!(!w.none);
    assert_eq!(w.data, u16::from(rom[0]) << 8 | u16::from(rom[1]));

    // At 32 MiB (the default ROM_BYTES) and beyond, nothing answers: open
    // bus, a zero word, as a real cartridge past its ROM.
    let cap = 32 * 1024 * 1024;
    for off in [cap, cap + 2, cap + 0x10_0000] {
        let w = c.read(off);
        assert!(w.none, "offset {off} is open bus");
        assert_eq!(w.data, 0, "open bus reads zero at {off}");
    }

    // A write to the ROM is accepted and changes nothing: the word still
    // reads as the image had it.
    assert!(!c.write(4, 0xDEAD), "a ROM write is not open bus");
    let w = c.read(4);
    assert_eq!(
        w.data,
        u16::from(rom[4]) << 8 | u16::from(rom[5]),
        "the write did nothing"
    );
    c.clean();
}

#[test]
fn the_base_block_is_the_callers() {
    let d = design();
    // No explicit image: every byte is the card's per-block hash, so the
    // base block the caller gives decides which bytes the ROM shows.
    let rom: Vec<u8> = Vec::new();
    for base in [3u32, 1000, 50_000] {
        let mut card = Card::sdhc();
        card.image = Some((base, rom.clone()));
        let mut c = Cart::new(&d, card, base);
        c.bring_up();
        for off in [0u64, 2, 1024] {
            let w = c.read(off);
            let hi = rom_byte(&rom, base, off);
            let lo = rom_byte(&rom, base, off + 1);
            assert_eq!(
                w.data,
                u16::from(hi) << 8 | u16::from(lo),
                "base {base}, offset {off}: the word is block {}'s bytes",
                base as u64 + off / 512
            );
        }
        c.clean();
    }
}

// ---------------------------------------------------------------------------
// The SDRAM cache (`SDRAM_CACHE = 1`, `n64_core`'s `ROM_SOURCE = 2`)
// ---------------------------------------------------------------------------

/// A host with `sd_host`'s request and byte ports that is not `sd_host`: it
/// hands over a byte every `period` cycles **whatever `rd_ready` says** —
/// it has no such input — as a host that reads a card in SPI mode does,
/// and it counts what it was asked for. Block `b`'s byte `i` is
/// [`fake_byte`]. A request taken while `fail` is high has its bytes
/// spoiled and ends with `err_code` 9, as a block with a bad CRC16 does.
///
/// The second top is `cart_sd_tb` with the cache: `n64_cart_sd` with
/// `SDRAM_CACHE`, its `s_*` port on an `sdram_burst`, the console's reset
/// made from `hold` by a register as `n64_core` makes it, and behind it
/// either that host (`FAKE`) or the real one. `sdram_stall` keeps the
/// cache's commands from the controller, as other ports' traffic would.
const CACHED_TOP: &str = r#"
module fake_sd_host #(
    parameter CNT_W = 24
) (
    input  wire             clk,
    input  wire             rst_n,
    input  wire             cmd_valid,
    output wire             cmd_ready,
    input  wire [31:0]      cmd_lba,
    input  wire [CNT_W-1:0] cmd_count,
    output reg  [7:0]       rd_data,
    output reg              rd_valid,
    output reg              done,
    output reg  [3:0]       err_code,
    input  wire [7:0]       period,
    input  wire             fail,
    output reg  [31:0]      cmds,
    output reg  [31:0]      blocks
);
    reg              busy, failing;
    reg  [31:0]      lba;
    reg  [CNT_W+8:0] left;
    reg  [8:0]       idx;
    reg  [7:0]       pause;
    wire [31:0]      x = {lba[22:0], idx};
    wire [31:0]      h = x * 32'h9E3779B1;
    assign cmd_ready = !busy;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            busy <= 1'b0; failing <= 1'b0; lba <= 32'd0; left <= 0;
            idx <= 9'd0; pause <= 8'd0; rd_data <= 8'd0; rd_valid <= 1'b0;
            done <= 1'b0; err_code <= 4'd0; cmds <= 32'd0; blocks <= 32'd0;
        end else begin
            rd_valid <= 1'b0;
            done     <= 1'b0;
            if (!busy) begin
                if (cmd_valid) begin
                    busy    <= 1'b1;
                    failing <= fail;
                    lba     <= cmd_lba;
                    left    <= {cmd_count, 9'd0};
                    idx     <= 9'd0;
                    pause   <= period;
                    cmds    <= cmds + 32'd1;
                    blocks  <= blocks + cmd_count;
                end
            end else if (left == 0) begin
                done     <= 1'b1;
                err_code <= failing ? 4'd9 : 4'd0;
                busy     <= 1'b0;
            end else if (pause > 8'd1) begin
                pause <= pause - 8'd1;
            end else begin
                rd_valid <= 1'b1;
                rd_data  <= h[31:24] ^ x[7:0] ^ {8{failing}};
                left     <= left - 1'b1;
                idx      <= idx + 9'd1;
                if (idx == 9'd511)
                    lba <= lba + 32'd1;
                pause <= period;
            end
        end
    end
endmodule

module cart_sdc_tb #(
    parameter [31:0] ROM_BYTES   = 32'h0200_0000,
    parameter [23:0] SDRAM_BASE  = 24'h600000,
    parameter [23:0] SDRAM_WORDS = 24'h9FFE00,
    parameter        RUN         = 8,
    parameter        PREFETCH    = 1,
    parameter        LIMIT_BLOCKS = 0,
    parameter        FAKE        = 1
) (
    input  wire        clk,
    input  wire        rst_n,
    input  wire        hold,
    input  wire [31:0] rom_base_lba,
    input  wire [19:0] rom_blocks,
    input  wire        cart_req,
    input  wire        cart_we,
    input  wire [31:1] cart_addr,
    input  wire [15:0] cart_wdata,
    output wire        cart_ready,
    output wire        cart_none,
    output wire [15:0] cart_rdata,
    output wire        text_valid,
    output wire [7:0]  text_data,
    input  wire        text_ready,
    input  wire [7:0]  fk_period,
    input  wire        fk_fail,
    input  wire        sdram_stall,
    output wire [31:0] fk_cmds,
    output wire [31:0] fk_blocks,
    output wire        host_idle,
    output wire        sd_ready,
    output wire        sd_clk,
    output wire        sd_cmd_o,
    output wire        sd_cmd_oe,
    input  wire        sd_cmd_i,
    input  wire [3:0]  sd_dat_i,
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
    localparam CNT_W = 24;
    wire                hc_valid, hc_ready, hh_ready, hh_valid, hh_done, hh_failed;
    wire [31:0]         hc_lba;
    wire [CNT_W-1:0]    hc_count;
    wire [7:0]          hh_data;
    wire [3:0]          hh_err;
    wire                k_cmd_valid, k_cmd_ready, k_cmd_we, k_wr_valid, k_wr_ready;
    wire                k_rd_valid, k_rd_last;
    wire [23:0]         k_cmd_addr;
    wire [3:0]          k_cmd_len;
    wire [15:0]         k_wr_data, k_rd_data;

    assign host_idle = hc_ready;

    reg core_rst_n;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) core_rst_n <= 1'b0;
        else        core_rst_n <= !hold;
    end

    n64_cart_sd #(
        .ROM_BYTES(ROM_BYTES), .CNT_W(CNT_W), .SDRAM_CACHE(1),
        .SDRAM_BASE(SDRAM_BASE), .SDRAM_WORDS(SDRAM_WORDS),
        .SDRAM_RUN(RUN), .SDRAM_PREFETCH(PREFETCH), .LIMIT_BLOCKS(LIMIT_BLOCKS)
    ) cart (
        .clk(clk), .rst_n(core_rst_n), .s_rst_n(rst_n),
        .rom_base_lba(rom_base_lba), .rom_blocks(rom_blocks),
        .cart_req(cart_req), .cart_we(cart_we), .cart_addr(cart_addr),
        .cart_wdata(cart_wdata), .cart_ready(cart_ready),
        .cart_none(cart_none), .cart_rdata(cart_rdata),
        .h_cmd_valid(hc_valid), .h_cmd_ready(hc_ready),
        .h_cmd_lba(hc_lba), .h_cmd_count(hc_count),
        .h_data(hh_data), .h_valid(hh_valid), .h_ready(hh_ready),
        .h_done(hh_done), .h_err_code(hh_err), .h_failed(hh_failed),
        .s_cmd_valid(k_cmd_valid), .s_cmd_ready(k_cmd_ready && !sdram_stall),
        .s_cmd_we(k_cmd_we), .s_cmd_addr(k_cmd_addr), .s_cmd_len(k_cmd_len),
        .s_wr_valid(k_wr_valid), .s_wr_ready(k_wr_ready), .s_wr_data(k_wr_data),
        .s_rd_valid(k_rd_valid), .s_rd_data(k_rd_data), .s_rd_last(k_rd_last),
        .text_valid(text_valid), .text_data(text_data), .text_ready(text_ready)
    );

    generate
    if (FAKE != 0) begin : g_fake
        fake_sd_host #(.CNT_W(CNT_W)) host (
            .clk(clk), .rst_n(rst_n),
            .cmd_valid(hc_valid), .cmd_ready(hc_ready),
            .cmd_lba(hc_lba), .cmd_count(hc_count),
            .rd_data(hh_data), .rd_valid(hh_valid),
            .done(hh_done), .err_code(hh_err),
            .period(fk_period), .fail(fk_fail),
            .cmds(fk_cmds), .blocks(fk_blocks)
        );
        assign hh_failed = 1'b0;
        assign sd_ready  = 1'b1;
        assign sd_clk    = 1'b0;
        assign sd_cmd_o  = 1'b1;
        assign sd_cmd_oe = 1'b0;
    end else begin : g_real
        sd_host #(
            .CLK_HZ(3200000), .INIT_HZ(400000), .DS_HZ(800000), .HS_HZ(1600000),
            .HIGH_SPEED(0), .SAMPLE_DS(1), .SAMPLE_HS(0),
            .PWRUP_US(100), .ACMD41_MS(20), .READ_MS(2), .BUSY_MS(2), .CNT_W(CNT_W)
        ) host (
            .clk(clk), .rst_n(rst_n), .restart(1'b0),
            .ready(sd_ready), .failed(hh_failed), .card_hc(), .card_hs(),
            .cmd_valid(hc_valid), .cmd_ready(hc_ready),
            .cmd_lba(hc_lba), .cmd_count(hc_count),
            .rd_data(hh_data), .rd_valid(hh_valid), .rd_last(), .rd_ready(hh_ready),
            .done(hh_done), .err_code(hh_err), .err_cmd(), .err_resp(),
            .sd_clk(sd_clk), .sd_cmd_o(sd_cmd_o), .sd_cmd_oe(sd_cmd_oe),
            .sd_cmd_i(sd_cmd_i), .sd_dat_i(sd_dat_i)
        );
        assign fk_cmds   = 32'd0;
        assign fk_blocks = 32'd0;
    end
    endgenerate

    sdram_burst #(
        .NPORTS(1), .PRIO(32'd0), .CLK_PS(16000), .CAS_LATENCY(2),
        .T_INIT_US(2), .CAL_EN(0), .PHY_RD_LAT(4)
    ) sdram (
        .clk(clk), .rst_n(rst_n),
        .cmd_valid(k_cmd_valid && !sdram_stall), .cmd_ready(k_cmd_ready),
        .cmd_we(k_cmd_we), .cmd_addr(k_cmd_addr), .cmd_len(k_cmd_len),
        .wr_valid(k_wr_valid), .wr_ready(k_wr_ready),
        .wr_data(k_wr_data), .wr_be(2'b11),
        .rd_valid(k_rd_valid), .rd_data(k_rd_data), .rd_last(k_rd_last),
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
"#;

/// Byte `i` of block `block` of the card `fake_sd_host` is.
fn fake_byte(block: u32, i: u32) -> u8 {
    let x = block << 9 | i;
    x.wrapping_mul(0x9E37_79B1).to_be_bytes()[0] ^ x.to_le_bytes()[0]
}

/// What the cached top is built with.
#[derive(Clone, Copy)]
struct Shape {
    /// 512-byte blocks the ROM has, and slots the cache has.
    blocks: u32,
    slots: u32,
    run: u32,
    prefetch: bool,
    fake: bool,
}

fn cached_design(shape: Shape) -> Design {
    cached_design_with_limit(shape, false)
}

fn cached_design_with_limit(shape: Shape, limit: bool) -> Design {
    let all = [
        read("examples/n64/rtl/n64_cart_sd.v"),
        read("examples/n64/rtl/n64_sd_cache.v"),
        read("ip/memory/sd_host/rtl/sd_host.v"),
        read("ip/memory/sd_host/rtl/sd_extent_reader.v"),
        read("ip/memory/sdram_burst/rtl/sdram_burst.v"),
        ("cart_sdc_tb.v".to_owned(), CACHED_TOP.to_owned()),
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
    let options = ElabOptions::new(Dialect::Verilog2005)
        .with_top("cart_sdc_tb")
        .with_param("LIMIT_BLOCKS", if limit { "1" } else { "0" })
        .with_param("ROM_BYTES", (shape.blocks * 512).to_string().as_str())
        .with_param("SDRAM_WORDS", (shape.slots * 256).to_string().as_str())
        .with_param("RUN", shape.run.to_string().as_str())
        .with_param("PREFETCH", u32::from(shape.prefetch).to_string().as_str())
        .with_param("FAKE", u32::from(shape.fake).to_string().as_str());
    let refs: Vec<_> = files.iter().collect();
    let design = elaborate(&refs, &options, &mut diags);
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    design.expect("a design")
}

/// Where the cache's area begins in the SDRAM, the top's `SDRAM_BASE`.
const CACHE_AT: u32 = 0x60_0000;
/// The row the controller would calibrate in: never the cache's.
const SDRAM_WORDS: u32 = 0x100_0000;

struct Cached<'d> {
    s: Sim<'d>,
    /// The card, behind a real host.
    pins: Option<Pins>,
    model: Sdram,
    cycle: u64,
    base: u32,
    slots: u32,
    rst_n: NetHandle,
    hold: NetHandle,
    rom_base_lba: NetHandle,
    cart_req: NetHandle,
    cart_we: NetHandle,
    cart_addr: NetHandle,
    cart_wdata: NetHandle,
    cart_ready: NetHandle,
    cart_none: NetHandle,
    cart_rdata: NetHandle,
    fk_period: NetHandle,
    fk_fail: NetHandle,
    fk_cmds: NetHandle,
    fk_blocks: NetHandle,
    host_idle: NetHandle,
    sd_ready: NetHandle,
    init_done: NetHandle,
    dq_rise: NetHandle,
    sdram: [NetHandle; 10],
}

impl<'d> Cached<'d> {
    /// The top out of reset, the SDRAM initialised and the card
    /// identified. `card` is for a real host; without one the host is the
    /// fake one.
    fn new(design: &'d Design, shape: Shape, card: Option<Card>, base_lba: u32) -> Cached<'d> {
        assert_eq!(shape.fake, card.is_none());
        let s = Sim::new(design);
        let pins = card.map(|card| Pins::new(&s, card, 0));
        let mut timing = Timing::w9825g6kh6(62, 2);
        timing.tck_ps = 16_000;
        timing.init_ps = 2_000_000;
        let mut c = Cached {
            pins,
            model: Sdram::new(timing),
            cycle: 0,
            base: base_lba,
            slots: shape.slots,
            rst_n: s.net("rst_n"),
            hold: s.net("hold"),
            rom_base_lba: s.net("rom_base_lba"),
            cart_req: s.net("cart_req"),
            cart_we: s.net("cart_we"),
            cart_addr: s.net("cart_addr"),
            cart_wdata: s.net("cart_wdata"),
            cart_ready: s.net("cart_ready"),
            cart_none: s.net("cart_none"),
            cart_rdata: s.net("cart_rdata"),
            fk_period: s.net("fk_period"),
            fk_fail: s.net("fk_fail"),
            fk_cmds: s.net("fk_cmds"),
            fk_blocks: s.net("fk_blocks"),
            host_idle: s.net("host_idle"),
            sd_ready: s.net("sd_ready"),
            init_done: s.net("init_done"),
            dq_rise: s.net("dq_rise"),
            sdram: [
                s.net("sdram_cke"),
                s.net("sdram_cs_n"),
                s.net("sdram_ras_n"),
                s.net("sdram_cas_n"),
                s.net("sdram_we_n"),
                s.net("sdram_ba"),
                s.net("sdram_a"),
                s.net("sdram_dqm"),
                s.net("sdram_dq_o"),
                s.net("sdram_dq_oe"),
            ],
            s,
        };
        for (h, w) in [
            (c.rst_n, 1),
            (c.hold, 1),
            (c.cart_req, 1),
            (c.cart_we, 1),
            (c.cart_addr, 31),
            (c.cart_wdata, 16),
            (c.fk_fail, 1),
            (c.s.net("sdram_stall"), 1),
            (c.dq_rise, 16),
            (c.s.net("text_ready"), 1),
            (c.s.net("sd_cmd_i"), 1),
        ] {
            c.s.set(h, w, 0);
        }
        c.s.set(c.s.net("sd_dat_i"), 4, 0xF);
        // A byte every four cycles, the fastest an `sd_host` in high speed
        // gives them at the console's clock.
        c.s.set(c.fk_period, 8, 4);
        c.s.set(c.rom_base_lba, 32, u64::from(base_lba));
        c.s.step();
        c.s.step();
        c.s.set(c.rst_n, 1, 1);
        c.until(400_000, "the SDRAM and the card are ready", |c| {
            c.s.high(c.init_done) && c.s.high(c.sd_ready)
        });
        c
    }

    /// One cycle of the top, the card and the SDRAM.
    fn step(&mut self) {
        let m = self.cycle;
        let dq = match self.model.output(m) {
            Some(o) if o.masked == 0 => u64::from(o.value),
            _ => 0xDEAD,
        };
        self.s.set(self.dq_rise, 16, dq);
        if let Some(p) = &mut self.pins {
            p.drive(&mut self.s);
        }
        self.s.step();
        if let Some(p) = &mut self.pins {
            p.watch(&self.s);
        }
        let g = |i: usize| self.s.get(self.sdram[i]);
        let pins = SdramPins {
            cke: g(0) == 1,
            cs_n: g(1) == 1,
            ras_n: g(2) == 1,
            cas_n: g(3) == 1,
            we_n: g(4) == 1,
            ba: cast(g(5)),
            a: cast(g(6)),
            dqm: cast(g(7)),
            dq: cast(g(8)),
            oe: g(9) == 1,
        };
        self.model.step(m + 1, pins);
        self.model.settle_output(m + 1);
        self.cycle += 1;
    }

    fn until(&mut self, limit: u64, who: &str, f: impl Fn(&Cached<'d>) -> bool) {
        for _ in 0..limit {
            if f(self) {
                return;
            }
            self.step();
        }
        assert!(f(self), "{who}: nothing within {limit} cycles");
    }

    /// One cartridge read at byte offset `off` of the ROM, and the cycles
    /// it took.
    fn read(&mut self, off: u64) -> (Word, u64) {
        self.s.set(self.cart_addr, 31, (0x1000_0000 + off) >> 1);
        self.s.set(self.cart_we, 1, 0);
        self.s.set(self.cart_req, 1, 1);
        let from = self.cycle;
        self.until(400_000, "a cart read completes", |c| c.s.high(c.cart_ready));
        let word = Word {
            data: cast(self.s.get(self.cart_rdata)),
            none: self.s.high(self.cart_none),
        };
        let took = self.cycle - from;
        self.s.set(self.cart_req, 1, 0);
        self.step();
        (word, took)
    }

    /// The word the fake host's card has at byte offset `off` of the ROM.
    fn want(&self, off: u64) -> u16 {
        let block = self.base + u32::try_from(off / 512).expect("a block");
        let i = u32::try_from(off % 512).expect("an offset");
        u16::from(fake_byte(block, i)) << 8 | u16::from(fake_byte(block, i + 1))
    }

    /// Reads `off` and holds the word to the fake host's card.
    fn check(&mut self, off: u64) -> u64 {
        let (w, took) = self.read(off);
        assert!(!w.none, "the ROM answers at offset {off:#x}");
        assert_eq!(w.data, self.want(off), "the word at offset {off:#x}");
        took
    }

    /// Requests the fake host has taken, and the blocks they asked for.
    fn asked(&self) -> (u64, u64) {
        (self.s.get(self.fk_cmds), self.s.get(self.fk_blocks))
    }

    /// Steps until the fake host has been left alone for a while: the
    /// read-ahead has nothing more to do.
    fn settle(&mut self) {
        let mut last = self.asked();
        let mut quiet = 0;
        for _ in 0..4_000_000u64 {
            self.step();
            let now = self.asked();
            if now == last && self.s.high(self.host_idle) {
                quiet += 1;
                if quiet == 20_000 {
                    return;
                }
            } else {
                quiet = 0;
                last = now;
            }
        }
        panic!("the read-ahead never stopped");
    }

    /// The console's reset, for `cycles`.
    fn hold_for(&mut self, cycles: u64) {
        self.s.set(self.cart_req, 1, 0);
        self.s.set(self.hold, 1, 1);
        for _ in 0..cycles {
            self.step();
        }
        self.s.set(self.hold, 1, 0);
        self.step();
        self.step();
    }

    /// The SDRAM model found nothing wrong with what the controller did,
    /// and nothing was written outside the cache's area.
    fn clean(&self) {
        assert_eq!(self.model.errors, Vec::<String>::new());
        let area = CACHE_AT..CACHE_AT + self.slots * 256;
        assert!(area.end <= SDRAM_WORDS - 512);
        let stray: Vec<u32> = self
            .model
            .mem
            .keys()
            .copied()
            .filter(|a| !area.contains(a))
            .collect();
        assert_eq!(stray, Vec::<u32>::new(), "words written outside the area");
        assert!(!self.model.mem.is_empty(), "the cache wrote the SDRAM");
        if let Some(p) = &self.pins {
            assert_eq!(p.card.violations, Vec::<String>::new());
            assert_eq!(p.card.illegals, Vec::<String>::new());
        }
    }
}

/// A xorshift generator: the tests' reads are the same every run.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

#[test]
fn the_cache_returns_the_cards_words_when_blocks_share_slots() {
    // 64 blocks of ROM over 23 slots: three blocks to a slot but the
    // last, and a number of slots that is no power of two.
    let shape = Shape {
        blocks: 64,
        slots: 23,
        run: 4,
        prefetch: true,
        fake: true,
    };
    let d = cached_design(shape);
    let mut c = Cached::new(&d, shape, None, 1000);
    let mut rng = Rng(0x1234_5678_9ABC_DEF1);
    let bytes = u64::from(shape.blocks) * 512;
    // Runs of sequential words from anywhere, as a DMA reads, which cross
    // blocks, the last slot (blocks 22 to 23 and 45 to 46) and lines of
    // the line buffer; and single words anywhere.
    c.s.set(c.fk_period, 8, 2);
    for round in 0..60 {
        let at = (rng.next() % bytes) & !1;
        let len = if round % 3 == 0 { 1 } else { rng.next() % 300 };
        for k in 0..len {
            let off = at + 2 * k;
            if off < bytes {
                c.check(off);
            }
        }
    }
    for off in [
        22 * 512 + 510,
        23 * 512,
        45 * 512 + 510,
        46 * 512,
        bytes - 2,
    ] {
        c.check(off);
    }
    // Past the cap nothing answers, as without the cache.
    let (w, _) = c.read(bytes);
    assert!(w.none && w.data == 0, "the cap is open bus");
    c.clean();
}

/// A single build serves files of different lengths. Count the blocks
/// actually requested, including idle read-ahead, and check the first word
/// of every block so an omitted block cannot hide an extra one.
#[test]
fn the_extent_bounds_demand_reads_and_read_ahead() {
    let shape = Shape {
        blocks: 32,
        slots: 37,
        run: 8,
        prefetch: true,
        fake: true,
    };
    let d = cached_design_with_limit(shape, true);
    let mut c = Cached::new(&d, shape, None, 77);
    let limit = c.s.net("rom_blocks");
    for supplied in [13u64, 0, 1, 33] {
        c.s.set(c.hold, 1, 1);
        c.step();
        c.s.set(limit, 20, supplied);
        c.hold_for(4);
        let blocks = supplied.min(u64::from(shape.blocks));
        let before = c.asked().1;
        if blocks > 0 {
            // The first miss must stop at the very next block.
            c.check(blocks * 512 - 2);
            assert_eq!(c.asked().1 - before, 1);
        }
        c.settle();
        assert_eq!(c.asked().1 - before, blocks);
        for block in 0..blocks {
            c.check(block * 512);
        }
        assert!(c.read(blocks * 512).0.none);
        assert_eq!(c.asked().1 - before, blocks);
        c.clean();
    }
}

#[test]
fn the_cached_extent_can_cross_32_mib() {
    // Size the tags for 64 MiB, then supply a file just over 32 MiB.
    // Its final block must be distinct from block zero.
    let shape = Shape {
        blocks: 1 << 17,
        slots: 40958,
        run: 8,
        prefetch: false,
        fake: true,
    };
    let d = cached_design_with_limit(shape, true);
    let mut c = Cached::new(&d, shape, None, 77);
    c.s.set(c.hold, 1, 1);
    c.step();
    c.s.set(c.s.net("rom_blocks"), 20, (1 << 16) + 1);
    c.hold_for(4);
    c.check(0);
    c.check(32 << 20);
    c.check((32 << 20) + 510);
    assert!(c.read((32 << 20) + 512).0.none);
    assert_eq!(c.asked(), (2, 9));
    c.clean();
}

#[test]
fn a_rom_that_fits_is_read_from_the_card_once() {
    // 40 blocks of ROM and 41 slots: nothing shares a slot.
    let shape = Shape {
        blocks: 40,
        slots: 41,
        run: 4,
        prefetch: true,
        fake: true,
    };
    let d = cached_design(shape);
    let mut c = Cached::new(&d, shape, None, 77);
    // A read in the middle, then the read-ahead is left to finish.
    c.check(17 * 512 + 6);
    c.settle();
    let (cmds, blocks) = c.asked();
    assert_eq!(
        blocks, 40,
        "every block was read once and none twice ({cmds} requests)"
    );
    // Everything is in the SDRAM now: no read asks the card anything,
    // and none waits as long as a block off the card takes (2048 cycles).
    let mut rng = Rng(0xDEAD_BEEF_0BAD_F00D);
    let mut slowest = 0;
    for _ in 0..300 {
        let off = (rng.next() % (40 * 512)) & !1;
        slowest = slowest.max(c.check(off));
    }
    for off in (0..3 * 512u64).step_by(2) {
        slowest = slowest.max(c.check(off));
    }
    assert_eq!(
        c.asked(),
        (cmds, blocks),
        "a second read asks the card nothing"
    );
    assert!(slowest < 100, "a hit took {slowest} cycles");
    c.clean();
}

#[test]
fn a_stream_of_reads_does_not_wait_for_read_ahead() {
    let shape = Shape {
        blocks: 64,
        slots: 64,
        run: 4,
        prefetch: true,
        fake: true,
    };
    let d = cached_design(shape);
    let mut c = Cached::new(&d, shape, None, 9);
    // Sixteen blocks word after word, as a DMA asks for them, from a
    // place the read-ahead has not reached. A run of four blocks is 8192
    // cycles here; four of them are the card's own time for these
    // blocks, and a run of read-ahead may be in flight when the first
    // word is asked for.
    let from = c.cycle;
    for off in (32 * 512..48 * 512u64).step_by(2) {
        c.check(off);
    }
    let took = c.cycle - from;
    assert!(
        took < 5 * 8192 + 4096 * 30,
        "4096 words took {took} cycles: reads waited for read-ahead"
    );
    let (_, blocks) = c.asked();
    assert!(
        blocks <= 16 + 8,
        "{blocks} blocks were read while the words were being asked for"
    );
    // Left alone, the read-ahead fills the rest, and reads nothing twice.
    c.settle();
    assert_eq!(c.asked().1, 64);
    c.clean();
}

#[test]
fn a_miss_reads_a_run_that_stops_at_what_is_held() {
    let shape = Shape {
        blocks: 64,
        slots: 64,
        run: 4,
        prefetch: false,
        fake: true,
    };
    let d = cached_design(shape);
    let mut c = Cached::new(&d, shape, None, 5);
    c.check(5 * 512);
    assert_eq!(
        c.asked(),
        (1, 4),
        "a miss reads the block and three behind it"
    );
    for b in 6..9u64 {
        c.check(b * 512 + 100);
    }
    assert_eq!(c.asked(), (1, 4), "which are then held");
    c.check(9 * 512);
    assert_eq!(c.asked(), (2, 8));
    // Blocks 20 to 23, then 18: the run from 18 stops before 20.
    c.check(20 * 512);
    c.check(18 * 512 + 2);
    assert_eq!(c.asked(), (4, 14), "a run stops at a block that is held");
    // The last block of the ROM: a run of one.
    c.check(63 * 512 + 510);
    assert_eq!(c.asked(), (5, 15), "a run stops at the end of the ROM");
    c.clean();
}

#[test]
fn a_new_base_block_or_a_reset_empties_the_cache() {
    let shape = Shape {
        blocks: 32,
        slots: 32,
        run: 4,
        prefetch: false,
        fake: true,
    };
    let d = cached_design(shape);
    let mut c = Cached::new(&d, shape, None, 300);
    c.check(0);
    c.check(4 * 512);
    assert_eq!(c.asked().0, 2);
    // Another file: the same offsets are other blocks of the card.
    c.base = 9000;
    c.s.set(c.rom_base_lba, 32, 9000);
    c.check(0);
    c.check(4 * 512);
    c.check(2);
    assert_eq!(c.asked().0, 4, "a new base block empties the cache");
    // The console's reset, as `hold` makes it.
    c.hold_for(5);
    c.check(0);
    assert_eq!(c.asked().0, 5, "a reset empties the cache");
    // The same with the base changed under the reset, as a board does
    // between two games.
    c.s.set(c.hold, 1, 1);
    c.step();
    c.base = 300;
    c.s.set(c.rom_base_lba, 32, 300);
    c.hold_for(3);
    c.check(0);
    c.check(512 + 8);
    assert_eq!(c.asked().0, 6);
    c.clean();
}

#[test]
fn a_reset_in_the_middle_of_a_read_leaves_the_sdram_port_whole() {
    let shape = Shape {
        blocks: 32,
        slots: 32,
        run: 4,
        prefetch: true,
        fake: true,
    };
    let d = cached_design(shape);
    let mut c = Cached::new(&d, shape, None, 40);
    // The reset falls at many phases of a run and of the bursts it
    // writes — a burst is some forty cycles, a run 4096 — and of the
    // line read that follows; each time the next reads must be right and
    // the SDRAM must have seen nothing illegal. Each round asks for a
    // block the round before did not read, so a run is in flight when the
    // reset comes.
    c.s.set(c.fk_period, 8, 2);
    // The cache's write engine, to know where the resets fell: 2 is a
    // burst whose words are still owed to the controller.
    let ws =
        c.s.sim
            .nets()
            .into_iter()
            .find(|(name, _)| name.ends_with(".cache.ws"))
            .expect("the cache's write engine")
            .1;
    let mut owed = 0;
    for round in 0..24u64 {
        let off = (round * 7 % 30) * 512 + 2 * round;
        c.s.set(c.cart_addr, 31, (0x1000_0000 + off) >> 1);
        c.s.set(c.cart_we, 1, 0);
        c.s.set(c.cart_req, 1, 1);
        for _ in 0..(round * 173 + 40) {
            c.step();
        }
        c.s.set(c.cart_req, 1, 0);
        c.s.set(c.hold, 1, 1);
        // `hold` reaches the cache through a register: its second cycle.
        c.step();
        owed += u32::from(c.s.get(ws) == 2);
        c.hold_for(1 + round % 4);
        c.check(off);
        c.check(off + 2);
    }
    assert!(
        owed >= 5,
        "only {owed} of 24 resets fell inside a burst: the test is not testing"
    );
    c.clean();
}

#[test]
fn a_read_the_card_fails_is_not_kept() {
    let shape = Shape {
        blocks: 32,
        slots: 32,
        run: 4,
        prefetch: false,
        fake: true,
    };
    let d = cached_design(shape);
    let mut c = Cached::new(&d, shape, None, 12);
    c.s.set(c.fk_fail, 1, 1);
    let (w, _) = c.read(3 * 512 + 4);
    assert_eq!(
        w,
        Word {
            data: 0,
            none: false
        },
        "a failed read is a zero word and not open bus"
    );
    assert_eq!(c.asked(), (1, 4));
    // The spoiled bytes went into the SDRAM; none of the run's four
    // blocks may be served from there.
    c.s.set(c.fk_fail, 1, 0);
    c.check(3 * 512 + 4);
    assert_eq!(c.asked(), (2, 8), "the card is asked again");
    for b in 3..7u64 {
        c.check(b * 512);
    }
    assert_eq!(c.asked(), (2, 8));
    // A failure again, of a run whose blocks were good before: they are
    // not, after.
    c.hold_for(2);
    c.check(4 * 512);
    c.s.set(c.fk_fail, 1, 1);
    let (w, _) = c.read(2 * 512);
    assert_eq!(w.data, 0);
    c.s.set(c.fk_fail, 1, 0);
    c.check(2 * 512);
    c.check(3 * 512);
    c.check(4 * 512);
    c.clean();
}

#[test]
fn a_failed_read_does_not_spoil_the_block_it_evicted() {
    // Blocks 3 and 26 share a slot of 23. The failed read of 26 wrote its
    // spoiled bytes over block 3's; block 3 must not be served from them.
    let shape = Shape {
        blocks: 64,
        slots: 23,
        run: 4,
        prefetch: false,
        fake: true,
    };
    let d = cached_design(shape);
    let mut c = Cached::new(&d, shape, None, 12);
    c.check(3 * 512);
    c.s.set(c.fk_fail, 1, 1);
    let (w, _) = c.read(26 * 512);
    assert_eq!(w.data, 0);
    c.s.set(c.fk_fail, 1, 0);
    assert_eq!(c.asked(), (2, 8));
    for b in 3..7u64 {
        c.check(b * 512 + 18);
    }
    assert_eq!(c.asked(), (3, 12), "the evicted blocks are read again");
    c.clean();
}

#[test]
fn a_host_that_outruns_the_sdram_loses_nothing() {
    // A byte every cycle, from a host with no `rd_ready`, while the SDRAM
    // is kept from the cache: the FIFO of 512 words fills inside a run of
    // eight blocks and bytes are lost. The run is read again as one
    // block, which the FIFO holds whole — the SDRAM is still kept away
    // while it arrives.
    let shape = Shape {
        blocks: 64,
        slots: 64,
        run: 8,
        prefetch: false,
        fake: true,
    };
    let d = cached_design(shape);
    let mut c = Cached::new(&d, shape, None, 2);
    c.s.set(c.fk_period, 8, 1);
    let stall = c.s.net("sdram_stall");
    c.s.set(stall, 1, 1);
    c.s.set(c.cart_addr, 31, 0x1000_0000 >> 1);
    c.s.set(c.cart_req, 1, 1);
    for _ in 0..6_000 {
        c.step();
    }
    assert!(
        !c.s.high(c.cart_ready),
        "nothing is served that is not in the SDRAM"
    );
    c.s.set(stall, 1, 0);
    c.check(0);
    assert_eq!(
        c.asked(),
        (2, 9),
        "the run that lost bytes was read again as one block"
    );
    for off in (0..10 * 512u64).step_by(34) {
        c.check(off);
    }
    c.clean();
}

#[test]
fn the_cache_behind_a_real_host_and_card() {
    let shape = Shape {
        blocks: 64,
        slots: 23,
        run: 4,
        prefetch: false,
        fake: false,
    };
    let d = cached_design(shape);
    let rom = synth_rom(2050);
    let mut card = Card::sdhc();
    card.image = Some((BASE_LBA, rom.clone()));
    // The sixth block the card sends has a bit wrong: the second block of
    // the second run.
    card.faults.push(Fault::Data {
        block: 5,
        at: 40,
        mask: 1,
    });
    let mut c = Cached::new(&d, shape, Some(card), BASE_LBA);
    let want = |off: u64| {
        u16::from(rom_byte(&rom, BASE_LBA, off)) << 8 | u16::from(rom_byte(&rom, BASE_LBA, off + 1))
    };
    let reads = |c: &Cached<'_>| {
        let log = &c.pins.as_ref().expect("a card").card.log;
        log.iter()
            .filter(|(_, idx, _)| *idx == 17 || *idx == 18)
            .map(|&(_, idx, arg)| (idx, arg))
            .collect::<Vec<_>>()
    };
    // Across the first block boundary: one run of four blocks.
    for off in (500u64..528).step_by(2).chain([2046]) {
        let (w, _) = c.read(off);
        assert_eq!(w.data, want(off), "the word at offset {off}");
    }
    assert_eq!(reads(&c), vec![(18, BASE_LBA)], "one CMD18 for the run");
    // The next block begins the run with the bad block in it. The host
    // says only that the request failed, so the block asked for is a zero
    // word although its own bytes were good.
    let (w, _) = c.read(2048);
    assert_eq!(
        w,
        Word {
            data: 0,
            none: false
        },
        "a run with a bad CRC is a failed read"
    );
    // Nothing of that run was kept: the card is asked again, and what it
    // gives this time is served — the image's last bytes and the card's
    // own beyond them.
    for off in [2048u64, 2050, 5 * 512, 7 * 512 + 510] {
        let (w, _) = c.read(off);
        assert_eq!(w.data, want(off), "the word at offset {off}");
    }
    let asked = vec![(18, BASE_LBA), (18, BASE_LBA + 4), (18, BASE_LBA + 4)];
    assert_eq!(reads(&c), asked);
    // And everything read so far is read again without the card.
    for off in (0u64..8 * 512).step_by(62) {
        let (w, took) = c.read(off);
        assert_eq!(w.data, want(off), "the word at offset {off}");
        assert!(took < 100, "a hit took {took} cycles");
    }
    assert_eq!(reads(&c), asked, "a second read asks the card nothing");
    // IS-Viewer's buffer and the ROM's deafness to writes are the
    // cartridge's own and unchanged by the cache.
    c.s.set(c.cart_addr, 31, (0x1000_0000u64 + 4) >> 1);
    c.s.set(c.cart_wdata, 16, 0xDEAD);
    c.s.set(c.cart_we, 1, 1);
    c.s.set(c.cart_req, 1, 1);
    c.until(1_000, "a ROM write completes", |c| c.s.high(c.cart_ready));
    c.s.set(c.cart_req, 1, 0);
    c.s.set(c.cart_we, 1, 0);
    c.step();
    let (w, _) = c.read(4);
    assert_eq!(w.data, want(4), "the write did nothing");
    c.clean();
}

/// Prints what a read costs in cycles, from `cart_req` to `cart_ready`,
/// with nothing else on the SDRAM and a PHY of four cycles: asserted
/// nowhere, for the README's figures.
#[test]
#[ignore = "prints figures"]
fn what_a_cached_read_costs() {
    let shape = Shape {
        blocks: 64,
        slots: 64,
        run: 8,
        prefetch: false,
        fake: true,
    };
    let d = cached_design(shape);
    let mut c = Cached::new(&d, shape, None, 9);
    let miss = c.check(0);
    let line = c.check(2);
    let other_line = c.check(64);
    let other_block = c.check(512 + 6);
    let from = c.cycle;
    for off in (1024..1024 + 512u64).step_by(2) {
        c.check(off);
    }
    println!(
        "miss (8 blocks at 4 cycles a byte) {miss}, same line {line}, another line {other_line}, \
         another block {other_block}, 256 sequential words {} cycles with the bench's one idle \
         cycle a word",
        c.cycle - from
    );
}
