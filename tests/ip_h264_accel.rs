//! `ip/video/h264_accel`: the H.264 decoder as a memory-mapped device,
//! driven as a CPU would drive it.
//!
//! The device sits between two things this file models: a CPU on its
//! register port, which is a short Rust "driver" doing nothing but
//! register reads and writes and waiting for the interrupt line, and a
//! system RAM on its master port, a byte array answering each request
//! after a random number of wait states. The driver puts a stream from
//! `testdata/ip/h264` into RAM, points the device at it, pops each
//! picture from the display queue, reads the frame out of RAM using only
//! what the registers and `ip/video/h264_accel/README.md` say (the
//! layout from `LAYOUT`, the region from `FRAME_BASE`, the slot from
//! `DISP`; the picture's size from the stream's SPS, which the program
//! parses, as the README says it must), and compares the md5 of each
//! cropped I420 frame with ffmpeg's, the same `.md5` files
//! `tests/ip_h264_dec.rs` compares against. ffmpeg is not run here; the
//! corpus and its digests are committed.
//!
//! | Test | What it shows |
//! |------|---------------|
//! | `accel_registers_say_what_the_parameters_are` | ID, PARAMS, LAYOUT and REGION, at the defaults and at another layout |
//! | `accel_decodes_small_streams_under_a_driver` | two CAVLC streams, I and P, every frame, interrupt-driven, random wait states on the bus |
//! | `accel_decodes_every_baseline_stream` (ignored: minutes) | all 29 CAVLC I/P streams of `tests/ip_h264_dec.rs`'s `BASELINE` |
//! | `accel_decodes_cabac_and_b_streams` (ignored: minutes) | streams with CABAC, the 8x8 transform and B slices, out of order |
//! | `accel_display_queue_paces_the_decoder` | a CPU slow to pop and slow to release stops the decoder, and it resumes |
//! | `accel_done_waits_for_slots_given_back_late` | DONE does not rise while the decoder may be waiting for a slot the CPU holds |
//! | `accel_disp_read_in_the_offer_s_first_clock` | a DISP read in the clock a picture is offered does not pop it before its last write is on the bus |
//! | `accel_interrupts_follow_pending_and_enable` | polling with interrupts off, then the line against PEND and EN |
//! | `accel_reports_an_error_and_recovers_by_reset` | a refused stream raises `status[0]` and DSTAT; reset clears it and the next stream decodes |
//! | `accel_reset_mid_stream_then_decodes` | reset while bursts are on the bus, then a whole stream |
//! | `accel_decodes_under_a_slow_bus` | the same two streams with every request waiting 40 cycles or more |
//! | `fault_*` | the comparison fails when the bridge is wrong: three one-line faults, each caught |
//!
//! The bus model checks the master port's rules on every cycle: a
//! request is held, unchanged, until the edge that sees `ready`;
//! addresses are doubleword aligned; nothing is read that was never
//! written (which is what a reference read before its write, or a frame
//! read before it is in RAM, looks like); nothing is written outside the
//! frame region.

#![cfg(all(feature = "verilog", feature = "sim"))]

mod jobs;

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use reticle::diag::Diagnostics;
use reticle::ir::Design;
use reticle::logic::Logic;
use reticle::sim::{NetHandle, SimOptions, Simulator};
use reticle::source::SourceMap;
use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};

// ---------------------------------------------------------------------------
// The design
// ---------------------------------------------------------------------------

const PACKAGES: [&str; 5] = [
    "ip/video/h264_parse",
    "ip/video/h264_inter",
    "ip/video/h264_recon",
    "ip/video/h264_dec",
    "ip/video/h264_accel",
];

fn read_repo(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()))
        .replace("\r\n", "\n")
}

fn sources() -> Vec<String> {
    let mut out = vec!["ip/memory/sdram_burst/rtl/frame_addr.v".to_owned()];
    for pkg in PACKAGES {
        let manifest = read_repo(&format!("{pkg}/reticle.ip"));
        out.extend(
            manifest
                .lines()
                .filter_map(|l| l.strip_prefix("source "))
                .map(|p| format!("{pkg}/{}", p.trim())),
        );
    }
    out
}

/// (file name's end, text to find, text to put there): a change made to
/// a copy of one source before it is elaborated. The text must occur once.
type Patch<'a> = (&'a str, &'a str, &'a str);

fn design(patches: &[Patch<'_>], params: &[(&str, &str)]) -> Design {
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let mut files = Vec::new();
    let mut applied = vec![false; patches.len()];
    for path in sources() {
        let mut text = read_repo(&path);
        for (k, (file, from, to)) in patches.iter().enumerate() {
            if path.ends_with(file) {
                assert_eq!(
                    text.matches(from).count(),
                    1,
                    "{path}: `{from}` must occur exactly once to be patched"
                );
                text = text.replace(from, to);
                applied[k] = true;
            }
        }
        let id = map.add(path.clone(), &text).expect("source fits");
        files.push(parse_source(
            &mut map,
            id,
            Dialect::Verilog2005,
            &mut NoIncludes,
            &mut diags,
        ));
    }
    assert!(applied.iter().all(|a| *a), "a patch named no source file");
    assert!(
        !diags.has_errors(),
        "h264_accel does not parse:\n{}",
        diags.render(&map)
    );
    let mut options = ElabOptions::new(Dialect::Verilog2005).with_top("h264_accel");
    for (n, v) in params {
        options = options.with_param(*n, *v);
    }
    let refs: Vec<_> = files.iter().collect();
    let design = elaborate(&refs, &options, &mut diags);
    assert!(
        !diags.has_errors(),
        "h264_accel does not elaborate:\n{}",
        diags.render(&map)
    );
    design.expect("h264_accel produced no design")
}

fn net(sim: &Simulator<'_>, name: &str) -> NetHandle {
    let path = format!("{}.{name}", sim.top_name());
    sim.net(&path).unwrap_or_else(|| panic!("no net {path}"))
}

/// A small, reproducible generator: no crate, and a failure repeats.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn chance(&mut self, percent: u64) -> bool {
        self.next() % 100 < percent
    }
}

// ---------------------------------------------------------------------------
// MD5 (RFC 1321), as in tests/ip_h264_dec.rs
// ---------------------------------------------------------------------------

fn md5(data: &[u8]) -> String {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5,
        9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10,
        15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    let k: Vec<u32> = (1..=64u32)
        .map(|i| {
            let v = (f64::from(i).sin().abs() * 4_294_967_296.0).floor();
            // Below 2^32 by construction.
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let t = v as u32;
            t
        })
        .collect();
    let mut msg = data.to_vec();
    let bits = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bits.to_le_bytes());
    let mut h: [u32; 4] = [0x6745_2301, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476];
    for block in msg.chunks(64) {
        let m: Vec<u32> = block
            .chunks(4)
            .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect();
        let [mut a, mut b, mut c, mut d] = h;
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let t = a.wrapping_add(f).wrapping_add(k[i]).wrapping_add(m[g]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(t.rotate_left(S[i]));
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
    }
    h.iter()
        .flat_map(|w| w.to_le_bytes())
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[test]
fn md5_is_rfc_1321s() {
    assert_eq!(md5(b""), "d41d8cd98f00b204e9800998ecf8427e");
    assert_eq!(md5(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
    assert_eq!(
        md5(b"12345678901234567890123456789012345678901234567890123456789012345678901234567890"),
        "57edf4a22be3c955ac49da2e2107b67a"
    );
}

// ---------------------------------------------------------------------------
// The register map, as README.md gives it
// ---------------------------------------------------------------------------

const ID: u32 = 0x00;
const CTRL: u32 = 0x08;
const STATUS: u32 = 0x10;
const PEND: u32 = 0x18;
const EN: u32 = 0x20;
const BS_ADDR: u32 = 0x28;
const BS_LEN: u32 = 0x30;
const FRAME_BASE: u32 = 0x38;
const DISP: u32 = 0x40;
const DISP_POC: u32 = 0x48;
const RELEASE: u32 = 0x50;
const PARAMS: u32 = 0x58;
const LAYOUT: u32 = 0x60;
const REGION: u32 = 0x68;

const CTRL_START: u64 = 1;
const CTRL_RESET: u64 = 2;
const CTRL_LAST: u64 = 4;

const IRQ_PIC: u64 = 1;
const IRQ_FETCHED: u64 = 2;
const IRQ_DONE: u64 = 4;
const IRQ_DSTAT: u64 = 8;

// ---------------------------------------------------------------------------
// The system: RAM on the master port, a CPU on the register port
// ---------------------------------------------------------------------------

const RAM_BASE: u64 = 0x8000_0000;
const RAM_SIZE: usize = 32 << 20;
/// Where the driver puts the frame region and the bitstream.
const FRAMES_AT: u64 = RAM_BASE + 0x0010_0000;
const STREAM_AT: u64 = RAM_BASE + 0x01F0_0003;

/// How the bus answers.
#[derive(Clone, Copy)]
struct Bus {
    /// Percent chance, each cycle, that a request is not answered yet.
    stall: u64,
    /// Wait states every request has at least.
    min_wait: u64,
    seed: u64,
}

const RANDOM: Bus = Bus {
    stall: 30,
    min_wait: 0,
    seed: 7,
};

struct Pins {
    s_req: NetHandle,
    s_we: NetHandle,
    s_addr: NetHandle,
    s_wdata: NetHandle,
    s_be: NetHandle,
    s_rdata: NetHandle,
    s_ready: NetHandle,
    m_req: NetHandle,
    m_we: NetHandle,
    m_addr: NetHandle,
    m_wdata: NetHandle,
    m_be: NetHandle,
    m_rdata: NetHandle,
    m_ready: NetHandle,
    irq: NetHandle,
    clk: NetHandle,
    rst_n: NetHandle,
}

struct System<'d> {
    sim: Simulator<'d>,
    p: Pins,
    rng: Rng,
    bus: Bus,
    ram: Vec<u8>,
    /// One bit a byte: written since reset, by the driver or the device.
    written: Vec<u64>,
    /// The frame region, for checking the device's writes.
    region: (u64, u64),
    /// The request being waited on: (address, we, wdata, be), and its
    /// wait states so far.
    pending: Option<(u64, bool, u64, u64)>,
    waited: u64,
    /// The access the CPU is making: (offset, we, wdata, be).
    access: Option<(u32, bool, u64, u64)>,
    now: u64,
    /// The last cycle a master transfer happened.
    last_transfer: u64,
    transfers: u64,
    writes: u64,
}

impl<'d> System<'d> {
    fn new(design: &'d Design, bus: Bus) -> System<'d> {
        let sim = Simulator::new(design, SimOptions::default()).expect("simulates");
        let p = Pins {
            s_req: net(&sim, "s_req"),
            s_we: net(&sim, "s_we"),
            s_addr: net(&sim, "s_addr"),
            s_wdata: net(&sim, "s_wdata"),
            s_be: net(&sim, "s_be"),
            s_rdata: net(&sim, "s_rdata"),
            s_ready: net(&sim, "s_ready"),
            m_req: net(&sim, "m_req"),
            m_we: net(&sim, "m_we"),
            m_addr: net(&sim, "m_addr"),
            m_wdata: net(&sim, "m_wdata"),
            m_be: net(&sim, "m_be"),
            m_rdata: net(&sim, "m_rdata"),
            m_ready: net(&sim, "m_ready"),
            irq: net(&sim, "irq"),
            clk: net(&sim, "clk"),
            rst_n: net(&sim, "rst_n"),
        };
        let mut sys = System {
            sim,
            p,
            rng: Rng(bus.seed | 1),
            bus,
            ram: vec![0; RAM_SIZE],
            written: vec![0; RAM_SIZE / 64],
            region: (0, 0),
            pending: None,
            waited: 0,
            access: None,
            now: 0,
            last_transfer: 0,
            transfers: 0,
            writes: 0,
        };
        for (n, w) in [
            (sys.p.s_req, 1),
            (sys.p.s_we, 1),
            (sys.p.s_addr, 12),
            (sys.p.s_wdata, 64),
            (sys.p.s_be, 8),
            (sys.p.m_rdata, 64),
            (sys.p.m_ready, 1),
            (sys.p.clk, 1),
            (sys.p.rst_n, 1),
        ] {
            sys.set(n, w, 0);
        }
        sys.edge();
        sys.edge();
        let rst = sys.p.rst_n;
        sys.set(rst, 1, 1);
        sys
    }

    fn set(&mut self, n: NetHandle, width: u32, value: u64) {
        self.sim.set(n, Logic::from_u64(value, width));
    }

    fn get(&self, n: NetHandle) -> u64 {
        self.sim
            .get(n)
            .to_u64()
            .unwrap_or_else(|| panic!("a net holds x or z at cycle {}", self.now))
    }

    fn settle(&mut self) {
        self.sim.run_for(1);
    }

    fn edge(&mut self) {
        self.sim.run_for(4);
        self.sim.set(self.p.clk, Logic::from_u64(1, 1));
        self.sim.run_for(5);
        self.sim.set(self.p.clk, Logic::from_u64(0, 1));
    }

    fn is_written(&self, a: usize) -> bool {
        self.written[a / 64] >> (a % 64) & 1 != 0
    }

    fn mark(&mut self, a: usize) {
        self.written[a / 64] |= 1 << (a % 64);
    }

    /// The driver's own store into RAM.
    fn poke(&mut self, addr: u64, bytes: &[u8]) {
        let at = usize::try_from(addr - RAM_BASE).expect("in RAM");
        self.ram[at..at + bytes.len()].copy_from_slice(bytes);
        for a in at..at + bytes.len() {
            self.mark(a);
        }
    }

    fn ram_byte(&self, addr: u64) -> Option<u8> {
        let a = usize::try_from(addr.checked_sub(RAM_BASE)?).ok()?;
        (a < RAM_SIZE && self.is_written(a)).then(|| self.ram[a])
    }

    fn irq(&self) -> bool {
        self.get(self.p.irq) != 0
    }

    /// One clock: the CPU's access and the RAM's answer for this cycle,
    /// then the edge. `Err` is a broken bus rule.
    fn cycle(&mut self) -> Result<Option<u64>, String> {
        // The register port.
        let (sreq, swe, soff, swd, sbe) = match self.access {
            Some((o, we, wd, be)) => (1, u64::from(we), u64::from(o), wd, be),
            None => (0, 0, 0, 0, 0),
        };
        self.set(self.p.s_req, 1, sreq);
        self.set(self.p.s_we, 1, swe);
        self.set(self.p.s_addr, 12, soff);
        self.set(self.p.s_wdata, 64, swd);
        self.set(self.p.s_be, 8, sbe);
        self.set(self.p.m_ready, 1, 0);
        self.settle();

        // The memory port.
        let mut answered = false;
        if self.get(self.p.m_req) != 0 {
            let req = (
                self.get(self.p.m_addr),
                self.get(self.p.m_we) != 0,
                self.get(self.p.m_wdata),
                self.get(self.p.m_be),
            );
            match self.pending {
                Some(p) if p != req => {
                    return Err(format!(
                        "cycle {}: a request changed before ready: {p:x?} became {req:x?}",
                        self.now
                    ));
                }
                Some(_) => self.waited += 1,
                None => {
                    self.pending = Some(req);
                    self.waited = 0;
                }
            }
            let (addr, we, wdata, be) = req;
            if addr % 8 != 0 {
                return Err(format!("cycle {}: address {addr:#x} not aligned", self.now));
            }
            if self.waited >= self.bus.min_wait && !self.rng.chance(self.bus.stall) {
                answered = true;
                let base = addr
                    .checked_sub(RAM_BASE)
                    .filter(|o| *o + 8 <= RAM_SIZE as u64)
                    .ok_or_else(|| format!("cycle {}: {addr:#x} is not RAM", self.now))?;
                let base = usize::try_from(base).expect("in RAM");
                if we {
                    if addr < self.region.0 || addr + 8 > self.region.1 {
                        return Err(format!(
                            "cycle {}: a write to {addr:#x}, outside the frame region",
                            self.now
                        ));
                    }
                    for lane in 0..8 {
                        if be >> lane & 1 != 0 {
                            self.ram[base + lane] = wdata.to_le_bytes()[lane];
                            self.mark(base + lane);
                        }
                    }
                    self.writes += 1;
                } else {
                    let mut v = 0u64;
                    for lane in 0..8 {
                        if be >> lane & 1 != 0 {
                            if !self.is_written(base + lane) {
                                return Err(format!(
                                    "cycle {}: a read of {:#x}, which was never written",
                                    self.now,
                                    addr + lane as u64
                                ));
                            }
                            v |= u64::from(self.ram[base + lane]) << (8 * lane);
                        }
                    }
                    self.set(self.p.m_rdata, 64, v);
                }
                self.set(self.p.m_ready, 1, 1);
                self.settle();
            }
        } else if self.pending.is_some() {
            return Err(format!(
                "cycle {}: a request was withdrawn before ready",
                self.now
            ));
        }

        // The register port's transfer is this edge if ready is up.
        let mut done = None;
        if self.access.is_some() && self.get(self.p.s_ready) != 0 {
            done = Some(self.get(self.p.s_rdata));
        }
        self.edge();
        self.now += 1;
        if answered {
            self.pending = None;
            self.transfers += 1;
            self.last_transfer = self.now;
        }
        if done.is_some() {
            self.access = None;
        }
        Ok(done)
    }

    /// One register access, start to finish.
    fn access(&mut self, off: u32, we: bool, wdata: u64, be: u64) -> Result<u64, String> {
        self.access = Some((off, we, wdata, be));
        loop {
            if let Some(v) = self.cycle()? {
                return Ok(v);
            }
        }
    }

    fn rd(&mut self, off: u32) -> Result<u64, String> {
        self.access(off, false, 0, 0xFF)
    }

    fn wr(&mut self, off: u32, v: u64) -> Result<(), String> {
        self.access(off, true, v, 0xFF).map(|_| ())
    }

    fn idle(&mut self, cycles: u64) -> Result<(), String> {
        for _ in 0..cycles {
            self.cycle()?;
        }
        Ok(())
    }

    /// Waits for the interrupt line. `QUIET` cycles of waiting here with
    /// no bus transfer is a stall: the count starts at the call, because
    /// the decoder legitimately moves nothing on the bus while the CPU
    /// sits on a picture, or while it flushes its last pictures.
    fn wait_irq(&mut self) -> Result<(), String> {
        let from = self.now;
        while !self.irq() {
            self.cycle()?;
            if self.now - from > QUIET && self.now - self.last_transfer > QUIET {
                let at = self.now;
                let status = self.rd(STATUS)?;
                let pend = self.rd(PEND)?;
                return Err(format!(
                    "cycle {at}: no interrupt and no bus transfer for {QUIET} cycles \
                     (STATUS {status:#x}, PEND {pend:#x})"
                ));
            }
        }
        Ok(())
    }
}

/// The longest the device may go with no transfer on its master port
/// before the driver calls it stalled. The decoder's own longest silence
/// is its end-of-stream wait (`EOS_WAIT`, 4 096) and `h264_inter`'s
/// cache flush (3 072); DONE comes `EOS_WAIT` + 4 096 quiet cycles after
/// the last byte.
const QUIET: u64 = 50_000;

// ---------------------------------------------------------------------------
// What the program learns from the stream: the SPS
// ---------------------------------------------------------------------------

/// The picture's size in macroblocks and its cropping, in the crop
/// units of 7.4.2.1.1 (two samples each way for 4:2:0 frames).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Picture {
    w_mbs: u32,
    h_mbs: u32,
    crop: [u32; 4],
}

struct Bits<'a> {
    b: &'a [u8],
    pos: usize,
}

impl Bits<'_> {
    fn u(&mut self, n: u32) -> u32 {
        let mut v = 0;
        for _ in 0..n {
            let byte = self.b.get(self.pos / 8).copied().unwrap_or(0);
            v = (v << 1) | u32::from(byte >> (7 - self.pos % 8) & 1);
            self.pos += 1;
        }
        v
    }
    fn ue(&mut self) -> u32 {
        let mut zeros = 0;
        while self.u(1) == 0 {
            zeros += 1;
            assert!(zeros < 32, "an Exp-Golomb code longer than 32 bits");
        }
        (1u32 << zeros) - 1 + self.u(zeros)
    }
    fn se(&mut self) -> i32 {
        let k = self.ue();
        let m = i32::try_from(k.div_ceil(2)).expect("small");
        if k % 2 == 1 { m } else { -m }
    }
}

/// NAL units of an Annex B stream, emulation prevention removed: (type,
/// RBSP after the header byte).
fn nal_units(s: &[u8]) -> Vec<(u8, Vec<u8>)> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= s.len() {
        if s[i] == 0 && s[i + 1] == 0 && s[i + 2] == 1 {
            starts.push(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut out = Vec::new();
    for (k, &st) in starts.iter().enumerate() {
        let mut end = starts.get(k + 1).map_or(s.len(), |n| n - 3);
        while end > st && s[end - 1] == 0 {
            end -= 1;
        }
        if st >= end {
            continue;
        }
        let mut rbsp = Vec::new();
        let mut zeros = 0;
        for &b in &s[st + 1..end] {
            if zeros >= 2 && b == 3 {
                zeros = 0;
                continue;
            }
            zeros = if b == 0 { zeros + 1 } else { 0 };
            rbsp.push(b);
        }
        out.push((s[st] & 0x1F, rbsp));
    }
    out
}

/// The SPS of 7.3.2.1.1, as far as the size and cropping.
fn parse_sps(r: &[u8]) -> (u32, Picture) {
    let mut b = Bits { b: r, pos: 0 };
    let profile = b.u(8);
    b.u(16);
    let id = b.ue();
    if [100, 110, 122, 244, 44, 83, 86, 118, 128, 138, 139, 134, 135].contains(&profile) {
        let chroma = b.ue();
        if chroma == 3 {
            b.u(1);
        }
        b.ue();
        b.ue();
        b.u(1);
        if b.u(1) == 1 {
            for i in 0..if chroma == 3 { 12 } else { 8 } {
                if b.u(1) == 1 {
                    let size = if i < 6 { 16 } else { 64 };
                    let (mut last, mut next) = (8i32, 8i32);
                    for _ in 0..size {
                        if next != 0 {
                            next = (last + b.se() + 256) % 256;
                        }
                        if next != 0 {
                            last = next;
                        }
                    }
                }
            }
        }
    }
    b.ue();
    match b.ue() {
        0 => {
            b.ue();
        }
        1 => {
            b.u(1);
            b.se();
            b.se();
            for _ in 0..b.ue() {
                b.se();
            }
        }
        _ => {}
    }
    b.ue();
    b.u(1);
    let w = b.ue() + 1;
    let h_units = b.ue() + 1;
    let frame_mbs_only = b.u(1);
    if frame_mbs_only == 0 {
        b.u(1);
    }
    b.u(1);
    let mut crop = [0; 4];
    if b.u(1) == 1 {
        for c in &mut crop {
            *c = b.ue();
        }
    }
    (
        id,
        Picture {
            w_mbs: w,
            h_mbs: h_units * (2 - frame_mbs_only),
            crop,
        },
    )
}

/// The picture the stream's first slice activates.
fn picture_of(stream: &[u8]) -> Picture {
    let mut sps = HashMap::new();
    let mut pps = HashMap::new();
    for (t, r) in nal_units(stream) {
        match t {
            7 => {
                let (id, p) = parse_sps(&r);
                sps.insert(id, p);
            }
            8 => {
                let mut b = Bits { b: &r, pos: 0 };
                let id = b.ue();
                pps.insert(id, b.ue());
            }
            1 | 5 => {
                let mut b = Bits { b: &r, pos: 0 };
                b.ue();
                b.ue();
                let p = b.ue();
                return sps[&pps[&p]];
            }
            _ => {}
        }
    }
    panic!("a stream with no slice")
}

// ---------------------------------------------------------------------------
// The driver
// ---------------------------------------------------------------------------

/// What the program reads once: the layout, from LAYOUT and PARAMS.
#[derive(Clone, Copy, Debug)]
struct Layout {
    luma_rows: u64,
    chroma_rows: u64,
    frame_rows: u64,
    twq: u64,
    ctwq: u64,
    nslot: u64,
    region: u64,
}

impl Layout {
    fn read(sys: &mut System<'_>) -> Result<Layout, String> {
        let l = sys.rd(LAYOUT)?;
        let p = sys.rd(PARAMS)?;
        Ok(Layout {
            luma_rows: l & 0x1FFF,
            chroma_rows: l >> 16 & 0x1FFF,
            frame_rows: l >> 32 & 0x1FFF,
            twq: l >> 48 & 0x1F,
            ctwq: l >> 56 & 0xF,
            nslot: p >> 24 & 0x1F,
            region: sys.rd(REGION)?,
        })
    }

    /// README.md, "Finding a sample": the byte of sample (x, y) of a plane
    /// of the picture in `slot`.
    fn byte(&self, base: u64, slot: u64, plane: usize, x: u64, y: u64) -> u64 {
        let (tx, ty) = (x >> 5, y >> 5);
        let (pbase, across) = match plane {
            0 => (0, self.twq),
            1 => (self.luma_rows, self.ctwq),
            _ => (self.luma_rows + self.chroma_rows, self.ctwq),
        };
        let row = slot * self.frame_rows + pbase + ty * across + (tx >> 2);
        let bank = (tx + 2 * ty) & 3;
        let word = (row << 11) | (bank << 9) | ((y & 31) << 4) | ((x & 31) >> 1);
        base + 2 * word + (x & 1)
    }
}

/// The cropped I420 frame in `slot`, read out of RAM.
fn read_frame(
    sys: &System<'_>,
    lay: &Layout,
    base: u64,
    slot: u64,
    pic: Picture,
) -> Result<Vec<u8>, String> {
    let (w, h) = (u64::from(pic.w_mbs) * 16, u64::from(pic.h_mbs) * 16);
    let [l, r, t, b] = pic.crop.map(u64::from);
    let mut out = Vec::new();
    for plane in 0..3 {
        let (x0, x1, y0, y1) = if plane == 0 {
            (2 * l, w - 2 * r, 2 * t, h - 2 * b)
        } else {
            (l, w / 2 - r, t, h / 2 - b)
        };
        for y in y0..y1 {
            for x in x0..x1 {
                let a = lay.byte(base, slot, plane, x, y);
                out.push(sys.ram_byte(a).ok_or_else(|| {
                    format!("slot {slot} plane {plane} ({x}, {y}) at {a:#x} never written")
                })?);
            }
        }
    }
    Ok(out)
}

/// How the driver behaves.
#[derive(Clone, Copy)]
struct Policy {
    /// Interrupts or polling.
    use_irq: bool,
    /// Cycles the CPU waits after seeing a picture before it pops it.
    pop_delay: u64,
    /// Frames the CPU keeps before it gives the oldest back.
    keep: usize,
    /// Cycles between popping a picture and giving the oldest back, in
    /// which the CPU services nothing: the time a program takes to read
    /// the new frame before it lets go of the one on screen.
    release_delay: u64,
}

const DRIVER: Policy = Policy {
    use_irq: true,
    pop_delay: 0,
    keep: 1,
    release_delay: 0,
};

/// What a run produced.
#[derive(Debug, Default)]
struct Run {
    frames: Vec<String>,
    shown: Vec<(u64, i64)>,
    status: u64,
    cycles: u64,
    transfers: u64,
    writes: u64,
    samples: u64,
    fetched: u32,
    done: u32,
    dstat: u32,
}

/// Sets the device up, as a program does once after reset.
fn bring_up(sys: &mut System<'_>) -> Result<Layout, String> {
    let id = sys.rd(ID)?;
    if id & 0xFFFF_FFFF != 0x4832_3634 {
        return Err(format!("ID reads {id:#x}"));
    }
    let lay = Layout::read(sys)?;
    sys.wr(FRAME_BASE, FRAMES_AT)?;
    sys.region = (FRAMES_AT, FRAMES_AT + lay.region);
    if FRAMES_AT + lay.region > STREAM_AT {
        return Err("the frame region runs into the stream".to_owned());
    }
    Ok(lay)
}

/// Decodes `stream` as a program would, expecting `expect` frames.
fn drive(
    sys: &mut System<'_>,
    lay: &Layout,
    stream: &[u8],
    expect: usize,
    pol: Policy,
) -> Result<Run, String> {
    let pic = picture_of(stream);
    sys.poke(STREAM_AT, stream);
    let start = sys.now;
    let mut run = Run::default();
    sys.wr(
        EN,
        if pol.use_irq {
            IRQ_PIC | IRQ_DONE | IRQ_DSTAT | IRQ_FETCHED
        } else {
            0
        },
    )?;
    sys.wr(BS_ADDR, STREAM_AT)?;
    sys.wr(BS_LEN, stream.len() as u64)?;
    sys.wr(CTRL, CTRL_START | CTRL_LAST)?;
    let mut held: Vec<u64> = Vec::new();
    loop {
        if pol.use_irq {
            sys.wait_irq()?;
        } else {
            if sys.irq() {
                return Err("the line rose with every interrupt disabled".to_owned());
            }
            sys.idle(50)?;
            if sys.now - sys.last_transfer > QUIET {
                return Err(format!("cycle {}: stalled while polling", sys.now));
            }
        }
        let pend = sys.rd(PEND)?;
        if pend & IRQ_PIC != 0 {
            sys.idle(pol.pop_delay)?;
            let d = sys.rd(DISP)?;
            if d & 0x10 == 0 {
                return Err("PEND said a picture, DISP said none".to_owned());
            }
            let slot = d & 0xF;
            let poc = i64::from(i32::from_le_bytes(
                d.to_le_bytes()[4..8].try_into().expect("four bytes"),
            ));
            if sys.rd(DISP_POC)? != d >> 32 {
                return Err("DISP_POC is not DISP's order count".to_owned());
            }
            let frame = read_frame(sys, lay, FRAMES_AT, slot, pic)
                .map_err(|e| format!("frame {}: {e}", run.frames.len()))?;
            run.samples += frame.len() as u64;
            run.frames.push(md5(&frame));
            run.shown.push((slot, poc));
            held.push(slot);
            if held.len() > pol.keep {
                sys.idle(pol.release_delay)?;
                let old = held.remove(0);
                sys.wr(RELEASE, old)?;
            }
        }
        if pend & IRQ_FETCHED != 0 {
            run.fetched += 1;
            sys.wr(PEND, IRQ_FETCHED)?;
        }
        if pend & IRQ_DSTAT != 0 {
            run.dstat += 1;
            sys.wr(PEND, IRQ_DSTAT)?;
        }
        if pend & IRQ_DONE != 0 {
            run.done += 1;
            sys.wr(PEND, IRQ_DONE)?;
            break;
        }
        if run.frames.len() > expect + 1 {
            break;
        }
    }
    // Nothing more may come after DONE.
    if sys.rd(PEND)? & IRQ_PIC != 0 {
        return Err("a picture offered after DONE".to_owned());
    }
    for slot in held {
        sys.wr(RELEASE, slot)?;
    }
    run.status = sys.rd(STATUS)? & 0xFF;
    run.cycles = sys.now - start;
    run.transfers = sys.transfers;
    run.writes = sys.writes;
    Ok(run)
}

// ---------------------------------------------------------------------------
// The corpus
// ---------------------------------------------------------------------------

fn corpus() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/ip/h264")
}

/// The stream and ffmpeg's digests, or `None` (and why) if absent.
fn stream(name: &str) -> Option<(Vec<u8>, Vec<String>)> {
    let s = corpus().join(format!("{name}.264"));
    let m = corpus().join(format!("{name}.md5"));
    let (Ok(bytes), Ok(md5s)) = (fs::read(&s), fs::read_to_string(&m)) else {
        println!("{name}: {} or its .md5 is absent; skipped", s.display());
        return None;
    };
    let want = md5s
        .lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .map(|l| l.split_whitespace().nth(1).expect("a digest").to_owned())
        .collect();
    Some((bytes, want))
}

/// Decodes `name` on a fresh system and compares every frame.
fn check(design: &Design, name: &str, bus: Bus, pol: Policy) -> Result<Option<Run>, String> {
    let Some((bytes, want)) = stream(name) else {
        return Ok(None);
    };
    let mut sys = System::new(design, bus);
    let lay = bring_up(&mut sys).map_err(|e| format!("{name}: {e}"))?;
    let run = drive(&mut sys, &lay, &bytes, want.len(), pol).map_err(|e| format!("{name}: {e}"))?;
    compare(name, &run, &want)?;
    Ok(Some(run))
}

fn compare(name: &str, run: &Run, want: &[String]) -> Result<(), String> {
    for (k, (g, w)) in run.frames.iter().zip(want).enumerate() {
        if g != w {
            return Err(format!(
                "{name}: frame {k} of {} differs from ffmpeg's (slot {}, order count {}, status {:#04x})",
                want.len(),
                run.shown[k].0,
                run.shown[k].1,
                run.status
            ));
        }
    }
    if run.frames.len() != want.len() {
        return Err(format!(
            "{name}: {} frames shown, ffmpeg wrote {}",
            run.frames.len(),
            want.len()
        ));
    }
    Ok(())
}

fn report(name: &str, r: &Run) {
    println!(
        "{name}: {} frames match ffmpeg's ({} samples), {} cycles, {} bus transfers ({} writes), \
         status {:#04x}, FETCHED {} DONE {} DSTAT {}",
        r.frames.len(),
        r.samples,
        r.cycles,
        r.transfers,
        r.writes,
        r.status,
        r.fetched,
        r.done,
        r.dstat
    );
}

/// `tests/ip_h264_dec.rs`'s `BASELINE`: the CAVLC I and P streams.
const BASELINE: [&str; 29] = [
    "craft_dbk2_crop",
    "craft_dup_list",
    "craft_mmco_poc0",
    "craft_mmco_poc1",
    "craft_mmco_poc2",
    "craft_pcm",
    "craft_reorder",
    "crop_30x18",
    "crop_50x38",
    "idr_32x32_gop3",
    "intra_32x32_qp26",
    "intra_48x32_qp1",
    "intra_48x32_qp12",
    "intra_64x48_aq",
    "intra_64x48_qp38",
    "intra_64x48_qp51",
    "intra_80x48_i16",
    "p_32x32_dump",
    "p_48x32_dbk_m3p3",
    "p_48x32_dbk_p6m6",
    "p_48x32_nodeblock",
    "p_48x32_parts",
    "p_64x48_aq",
    "p_64x48_cip",
    "p_64x48_parts",
    "p_64x48_ref4",
    "p_64x48_slices",
    "p_80x48_pan",
    "p_80x48_skip",
];

/// Streams beyond Baseline: CABAC, the 8x8 transform, weighted
/// prediction, B slices shown out of decoding order.
const BEYOND: [&str; 6] = [
    "cabac_i_qp1",
    "high8_cabac_64x48",
    "weightp_64x48",
    "b_cavlc_64x48",
    "b_pyramid_64x48",
    "craft_b_direct",
];

fn run_all(design: &Design, names: &[&str], bus: Bus, pol: Policy) {
    let results = jobs::map(names, |name| check(design, name, bus, pol));
    let mut failed = Vec::new();
    for (name, r) in names.iter().zip(results) {
        match r {
            Ok(Some(run)) => report(name, &run),
            Ok(None) => {}
            Err(e) => {
                println!("{e}");
                failed.push(e);
            }
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}

// ---------------------------------------------------------------------------
// The tests
// ---------------------------------------------------------------------------

/// The read-only registers against the parameters: at the defaults, and
/// with every parameter moved.
///
/// Would catch: a field in the wrong place or too narrow, LAYOUT's rows
/// not `frame_addr`'s formula (computed here again from
/// `ip/memory/sdram_burst/README.md`), a parameter not passed through.
/// Would not catch: a parameter passed through to the register but not
/// to `h264_dec` — the decoding tests at `NSLOT` 4 and the defaults are
/// what show those.
#[test]
fn accel_registers_say_what_the_parameters_are() {
    for params in [
        vec![],
        vec![
            ("MAX_W_MBS", "45"),
            ("TW", "23"),
            ("TH", "40"),
            ("NSLOT", "5"),
            ("REORDER", "2"),
            ("EOS_WAIT", "1000"),
            ("AW", "40"),
        ],
    ] {
        let get = |n: &str, d: u64| {
            params
                .iter()
                .find(|(k, _)| *k == n)
                .map_or(d, |(_, v)| v.parse().expect("a number"))
        };
        let (mw, tw, th, ns, ro, ew, aw) = (
            get("MAX_W_MBS", 80),
            get("TW", 40),
            get("TH", 23),
            get("NSLOT", 16),
            get("REORDER", 16),
            get("EOS_WAIT", 4096),
            get("AW", 32),
        );
        let d = design(&[], &params);
        let mut sys = System::new(&d, RANDOM);
        let id = sys.rd(ID).expect("reads");
        assert_eq!(id, 0x0001_4832_3634, "ID");
        let p = sys.rd(PARAMS).expect("reads");
        assert_eq!(p & 0xFF, mw, "MAX_W_MBS");
        assert_eq!(p >> 8 & 0x7F, tw, "TW");
        assert_eq!(p >> 16 & 0x7F, th, "TH");
        assert_eq!(p >> 24 & 0x1F, ns, "NSLOT");
        assert_eq!(p >> 32 & 0x1F, ro, "REORDER");
        assert_eq!(p >> 40 & 0x7F, aw, "AW");
        assert_eq!(p >> 48, ew, "EOS_WAIT");
        let lay = Layout::read(&mut sys).expect("reads");
        let twq = tw.div_ceil(4);
        let ctwq = tw.div_ceil(2).div_ceil(4);
        let luma = th * twq;
        let chroma = th.div_ceil(2) * ctwq;
        assert_eq!(
            (lay.twq, lay.ctwq, lay.luma_rows, lay.chroma_rows),
            (twq, ctwq, luma, chroma)
        );
        assert_eq!(lay.frame_rows, luma + 2 * chroma);
        assert_eq!(lay.nslot, ns);
        assert_eq!(lay.region, ns * (luma + 2 * chroma) * 4096, "REGION");
        // FRAME_BASE keeps bits AW-1:3 and nothing else; BS_ADDR AW bits.
        sys.wr(FRAME_BASE, u64::MAX).expect("writes");
        assert_eq!(sys.rd(FRAME_BASE).expect("reads"), (1 << aw) - 8);
        sys.wr(BS_ADDR, u64::MAX).expect("writes");
        assert_eq!(sys.rd(BS_ADDR).expect("reads"), (1 << aw) - 1);
        // A 32-bit store writes one half.
        sys.access(BS_ADDR, true, 0x1234_5678, 0x0F)
            .expect("writes");
        assert_eq!(
            sys.rd(BS_ADDR).expect("reads"),
            ((1 << aw) - 1) & !0xFFFF_FFFF | 0x1234_5678
        );
        // Nothing is offered and nothing is pending out of reset.
        assert_eq!(sys.rd(DISP).expect("reads"), 0);
        assert_eq!(sys.rd(PEND).expect("reads"), 0);
        assert_eq!(sys.rd(STATUS).expect("reads"), 0);
        assert!(!sys.irq());
        println!("{params:?}: PARAMS {p:#018x}, {lay:?}");
    }
}

/// The streams the default run decodes: an I picture alone, and I and P
/// over two references. (`craft_reorder`, P pictures shown out of
/// decoding order, is decoded whole by `accel_display_queue_paces_the_decoder`.)
const QUICK: [&str; 2] = ["intra_32x32_qp26", "p_32x32_dump"];

/// Annex B bytes in RAM, every sample of every picture out of RAM,
/// compared with ffmpeg's, with the CPU driven by the interrupt and the
/// bus stalling three requests in ten.
///
/// Would catch: a lane or doubleword of the bridge misplaced in either
/// direction (a write lands where the program does not look, a reference
/// comes back from the wrong place), the bitstream DMA dropping, doubling
/// or reordering a byte, a picture shown before all of it is in RAM, a
/// slot given back that is still the CPU's, DISP and PEND disagreeing,
/// a request withdrawn or changed while it waits, and the README's
/// address formula being wrong. Would not catch: anything about a real
/// interconnect's arbitration with the core, since the RAM here has one
/// master; nor a lost write the stream never reads back nor shows.
#[test]
fn accel_decodes_small_streams_under_a_driver() {
    let d = design(&[], &[]);
    run_all(&d, &QUICK, RANDOM, DRIVER);
}

/// All 29 CAVLC I and P streams `tests/ip_h264_dec.rs` decodes.
#[test]
#[ignore = "minutes of simulation"]
fn accel_decodes_every_baseline_stream() {
    let d = design(&[], &[]);
    run_all(&d, &BASELINE, RANDOM, DRIVER);
}

/// Streams beyond Baseline through the device: CABAC, the 8x8
/// transform, weighted prediction, and B slices whose display order is
/// not their decoding order (`REORDER` 2, which `b_cavlc_64x48` needs).
#[test]
#[ignore = "minutes of simulation"]
fn accel_decodes_cabac_and_b_streams() {
    let d = design(&[], &[("REORDER", "2")]);
    run_all(&d, &BEYOND, RANDOM, DRIVER);
}

/// A CPU slow to take pictures and slow to give slots back, with
/// `NSLOT` 5 on `craft_reorder` (P pictures shown out of decoding order
/// over three references: 3 + the picture being decoded + the one on
/// display is five, the fewest it decodes in).
///
/// First a whole stream with the CPU waiting 5 000 cycles before each
/// pop and giving each slot back only when it has the next: every frame
/// must still match. Then the pause, measured: with a picture offered
/// and not popped the bus must fall silent and stay so, the interrupt
/// stay up, and one read of DISP take exactly one picture. Last, the
/// release: a CPU that keeps every picture leaves the decoder nowhere to
/// decode (three references, and five slots), so it must stop with
/// nothing offered, and resume when the slots come back.
///
/// Would catch: the decoder overwriting a slot the CPU holds (a frame
/// would differ), a pop that does not reach `disp_ready` or reaches it
/// twice, a release that does not reach `rel_valid`, the `NSLOT`
/// parameter not reaching `h264_dec` (at 16 the decoder would not stop
/// within five pictures held).
/// Would not catch: a release of the wrong slot that happens to be free
/// anyway.
#[test]
fn accel_display_queue_paces_the_decoder() {
    let d = design(&[], &[("NSLOT", "5")]);
    let name = "craft_reorder";
    let Some((bytes, want)) = stream(name) else {
        return;
    };
    let mut sys = System::new(&d, RANDOM);
    let lay = bring_up(&mut sys).expect("brings up");
    assert_eq!(lay.nslot, 5);
    let pol = Policy {
        use_irq: true,
        pop_delay: 5_000,
        keep: 1,
        release_delay: 0,
    };
    let run = drive(&mut sys, &lay, &bytes, want.len(), pol).unwrap_or_else(|e| panic!("{e}"));
    compare(name, &run, &want).unwrap_or_else(|e| panic!("{e}"));
    report(name, &run);

    let mut sys = System::new(&d, RANDOM);
    bring_up(&mut sys).expect("brings up");
    sys.poke(STREAM_AT, &bytes);
    sys.wr(EN, IRQ_PIC).expect("writes");
    sys.wr(BS_ADDR, STREAM_AT).expect("writes");
    sys.wr(BS_LEN, bytes.len() as u64).expect("writes");
    sys.wr(CTRL, CTRL_START | CTRL_LAST).expect("writes");
    let mut held = Vec::new();
    for k in 0..2 {
        sys.wait_irq().expect("a picture");
        settle_silent(&mut sys).unwrap_or_else(|e| panic!("picture {k}: {e}"));
        let before = sys.transfers;
        sys.idle(10_000).expect("runs");
        assert_eq!(
            sys.transfers, before,
            "picture {k}: a transfer with a picture waiting to be popped"
        );
        assert!(
            sys.irq(),
            "picture {k}: the interrupt fell with nothing popped"
        );
        let disp = sys.rd(DISP).expect("reads");
        assert_eq!(disp & 0x10, 0x10, "picture {k}: DISP not valid");
        let again = sys.rd(DISP).expect("reads");
        assert_eq!(
            again & 0x10,
            0,
            "picture {k}: a second picture straight after a pop"
        );
        println!(
            "picture {k}: slot {}, the bus silent until it was popped",
            disp & 0xF
        );
        held.push(disp & 0xF);
    }
    // From here on the CPU keeps every picture it is given: the decoder
    // runs out of slots and must stop with nothing offered.
    loop {
        settle_silent(&mut sys).expect("the decoder stops");
        sys.idle(10_000).expect("runs");
        if !sys.irq() {
            break;
        }
        let disp = sys.rd(DISP).expect("reads");
        assert_eq!(disp & 0x10, 0x10, "PIC without a picture");
        held.push(disp & 0xF);
        assert!(
            held.len() < 5,
            "five slots held and a picture still offered"
        );
    }
    // Give back all but the frame on screen, as a display does. (Giving
    // back one is not enough when it is a slot the decoder still holds as
    // a reference: the first picture's slot is.)
    let n = held.len();
    let on_screen = held.pop().expect("a picture was held");
    let before = sys.transfers;
    for s in held {
        sys.wr(RELEASE, s).expect("writes");
    }
    sys.wait_irq()
        .expect("decoding resumes once the slots come back");
    println!(
        "{n} slots held: stopped, nothing offered; all but slot {on_screen} given back: \
         the next picture after {} transfers",
        sys.transfers - before
    );
}

/// DONE waits for slots given back late.
///
/// `craft_reorder` keeps three reference frames and shows P pictures out
/// of decoding order; at `NSLOT` 6, as `examples/rv64_soc` builds the
/// device, the decoder needs the slot the CPU had on screen to go on.
/// The CPU here gives that slot back 40 000 cycles after popping the
/// next picture, as the first version of that example's bare-metal
/// program did while it read the new frame. The decoder is then quiet,
/// every byte of the stream has gone in, and DONE used to count its
/// 8 192 quiet cycles and rise with pictures still to come: that program
/// stopped at DONE with 10 of the 13. It must now see all 13, every one
/// equal to ffmpeg's, and DONE after the last.
///
/// With the count no longer held while the CPU holds two slots (the
/// fix, put back out), it fails: that is the second run here. What it
/// would not catch: a decoder waiting for a slot while the CPU holds
/// only one, which the `NSLOT >= max_num_ref_frames + 2` rule rules out
/// (README, "Slots").
#[test]
fn accel_done_waits_for_slots_given_back_late() {
    let name = "craft_reorder";
    let Some((bytes, want)) = stream(name) else {
        return;
    };
    let late = Policy {
        release_delay: 40_000,
        ..DRIVER
    };
    let run_on = |patches: &[Patch<'_>]| {
        let d = design(patches, &[("NSLOT", "6")]);
        let mut sys = System::new(&d, RANDOM);
        let lay = bring_up(&mut sys).expect("brings up");
        assert_eq!(lay.nslot, 6);
        drive(&mut sys, &lay, &bytes, want.len(), late)
            .and_then(|run| compare(name, &run, &want).map(|()| run))
    };
    let run = run_on(&[]).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(run.done, 1, "one DONE");
    report(name, &run);
    let old = run_on(&[(
        "h264_accel.v",
        "|| cmd_valid != 2'b00 || disp_valid || held_many)",
        "|| cmd_valid != 2'b00 || disp_valid)",
    )]);
    match old {
        Ok(run) => panic!(
            "without the fix, {} frames and DONE {}: the test does not load it",
            run.frames.len(),
            run.done
        ),
        Err(e) => println!("without the fix: {e}"),
    }
}

/// Runs until the master port has been idle 5 000 cycles, or says it
/// never was within `QUIET`.
fn settle_silent(sys: &mut System<'_>) -> Result<(), String> {
    let mut waited = 0;
    while sys.now - sys.last_transfer < 5_000 {
        sys.cycle()?;
        waited += 1;
        if waited > QUIET {
            return Err("the bus never fell silent".to_owned());
        }
    }
    Ok(())
}

/// With every interrupt disabled the line never rises and a program can
/// poll PEND; then each source against EN: DONE and FETCHED are sticky
/// until written with a one, the line follows `PEND & EN` a clock later.
///
/// Would catch: a source wired to the wrong bit, the line unmasked, a
/// sticky bit that clears itself or will not clear, DONE before the last
/// picture, FETCHED more than once a chunk. Would not catch: a PLIC's
/// view of the line (level, as the README says) — that is the SoC's test.
#[test]
fn accel_interrupts_follow_pending_and_enable() {
    let d = design(&[], &[]);
    let name = "p_32x32_dump";
    let Some((bytes, want)) = stream(name) else {
        return;
    };
    let mut sys = System::new(&d, RANDOM);
    let lay = bring_up(&mut sys).expect("brings up");
    let pol = Policy {
        use_irq: false,
        ..DRIVER
    };
    let run = drive(&mut sys, &lay, &bytes, want.len(), pol).unwrap_or_else(|e| panic!("{e}"));
    compare(name, &run, &want).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!((run.fetched, run.done), (1, 1), "one FETCHED, one DONE");
    report(name, &run);

    // DONE and FETCHED again, by a second stream, and then the line.
    sys.wr(BS_ADDR, STREAM_AT).expect("writes");
    sys.wr(BS_LEN, bytes.len() as u64).expect("writes");
    sys.wr(CTRL, CTRL_START | CTRL_LAST).expect("writes");
    let mut slots = Vec::new();
    loop {
        sys.idle(100).expect("runs");
        assert!(!sys.irq(), "the line rose with EN 0");
        let pend = sys.rd(PEND).expect("reads");
        if pend & IRQ_PIC != 0 {
            slots.push(sys.rd(DISP).expect("reads") & 0xF);
            if slots.len() > 1 {
                sys.wr(RELEASE, slots.remove(0)).expect("writes");
            }
        }
        if pend & IRQ_DONE != 0 {
            assert_eq!(pend & IRQ_FETCHED, IRQ_FETCHED, "DONE before FETCHED");
            break;
        }
        assert!(sys.now - sys.last_transfer < QUIET, "stalled");
    }
    for (bit, name) in [(IRQ_FETCHED, "FETCHED"), (IRQ_DONE, "DONE")] {
        sys.wr(EN, bit).expect("writes");
        sys.idle(2).expect("runs");
        assert!(sys.irq(), "{name} enabled and pending: no interrupt");
        sys.wr(EN, 0).expect("writes");
        sys.idle(2).expect("runs");
        assert!(!sys.irq(), "{name} disabled: the line stayed up");
        sys.wr(EN, bit).expect("writes");
        sys.wr(PEND, bit).expect("writes");
        sys.idle(2).expect("runs");
        assert!(!sys.irq(), "{name} cleared: the line stayed up");
        assert_eq!(
            sys.rd(PEND).expect("reads") & bit,
            0,
            "{name} did not clear"
        );
    }
    // Writing ones to PIC does nothing: it is the offer itself.
    sys.wr(PEND, IRQ_PIC | IRQ_DSTAT).expect("writes");
    assert_eq!(sys.rd(PEND).expect("reads"), 0);
}

/// `craft_scl_far` carries scaling lists in an SPS the parser keeps none
/// for: `h264_dec` refuses it with `status[0]` and stops, which is what
/// "one refused slice stops the decoder until reset" means. The program
/// sees DSTAT, reads STATUS, resets, and the next stream decodes on the
/// same device.
///
/// Would catch: DSTAT not raised for a new status bit, the status not
/// visible in STATUS, a reset that does not reach the decoder (its status
/// is sticky until reset, so it would still read 1), a reset that leaves
/// the bridge or the DMA in a state the next stream trips on. Would not
/// catch: a damaged stream the parser does not notice (its README: a
/// damaged CABAC slice may not be reported at all).
#[test]
fn accel_reports_an_error_and_recovers_by_reset() {
    let d = design(&[], &[]);
    let (Some((bad, _)), Some((good, want))) = (stream("craft_scl_far"), stream("p_32x32_dump"))
    else {
        return;
    };
    let mut sys = System::new(&d, RANDOM);
    let lay = bring_up(&mut sys).expect("brings up");
    sys.poke(STREAM_AT, &bad);
    sys.wr(EN, IRQ_PIC | IRQ_DSTAT | IRQ_DONE).expect("writes");
    sys.wr(BS_ADDR, STREAM_AT).expect("writes");
    sys.wr(BS_LEN, bad.len() as u64).expect("writes");
    sys.wr(CTRL, CTRL_START | CTRL_LAST).expect("writes");
    sys.wait_irq().expect("an interrupt");
    let pend = sys.rd(PEND).expect("reads");
    assert_eq!(pend, IRQ_DSTAT, "DSTAT alone: no picture, not done");
    let status = sys.rd(STATUS).expect("reads");
    assert_eq!(status & 1, 1, "status[0]: STATUS {status:#x}");
    println!(
        "craft_scl_far: PEND {pend:#x}, STATUS {status:#x} at cycle {}",
        sys.now
    );
    // No picture comes out of it, however long one waits. Its slices are
    // refused when they activate the SPS, so no picture is ever begun,
    // and the decoder is idle: DONE comes (a stream refused inside a
    // picture would not reach DONE, its README says why).
    sys.wr(PEND, IRQ_DSTAT).expect("writes");
    sys.idle(20_000).expect("runs");
    assert_eq!(sys.rd(PEND).expect("reads") & IRQ_PIC, 0, "a picture");

    sys.wr(CTRL, CTRL_RESET).expect("writes");
    let mut polls = 0;
    while sys.rd(CTRL).expect("reads") & CTRL_RESET != 0 {
        polls += 1;
        assert!(polls < 100, "the reset never finished");
    }
    assert_eq!(sys.rd(STATUS).expect("reads"), 0, "STATUS after reset");
    assert_eq!(sys.rd(PEND).expect("reads"), 0, "PEND after reset");
    let run = drive(&mut sys, &lay, &good, want.len(), DRIVER).unwrap_or_else(|e| panic!("{e}"));
    compare("p_32x32_dump after the reset", &run, &want).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(run.status, 0);
    report("p_32x32_dump after the reset", &run);
}

/// A reset written while the decoder is in the middle of a stream, with
/// requests on the bus, at several points; then a whole stream.
///
/// Would catch: a request withdrawn by the reset (the bus model refuses
/// it), an access after the reset before the next START, a collector or
/// read burst left half done, a fetch buffer still holding the old
/// stream's bytes, a slot the old stream's display held never coming
/// back. Would not catch: a reset during an access that this bus model
/// happens never to stall in.
#[test]
fn accel_reset_mid_stream_then_decodes() {
    let d = design(&[], &[]);
    let (Some((first, _)), Some((good, want))) = (stream("craft_reorder"), stream("p_32x32_dump"))
    else {
        return;
    };
    let mut sys = System::new(&d, RANDOM);
    let lay = bring_up(&mut sys).expect("brings up");
    for at in [3_000u64, 17_000, 41_000] {
        sys.poke(STREAM_AT, &first);
        sys.wr(EN, 0).expect("writes");
        sys.wr(BS_ADDR, STREAM_AT).expect("writes");
        sys.wr(BS_LEN, first.len() as u64).expect("writes");
        sys.wr(CTRL, CTRL_START | CTRL_LAST).expect("writes");
        sys.idle(at).expect("runs");
        // Pop one picture if there is one, and keep it: a slot held by the
        // display across the reset.
        let _ = sys.rd(DISP).expect("reads");
        // Write the reset in a cycle with a request on the bus.
        let mut waited = 0;
        while sys.get(sys.p.m_req) == 0 {
            sys.cycle().expect("runs");
            waited += 1;
            assert!(waited < QUIET, "no request to reset under");
        }
        sys.wr(CTRL, CTRL_RESET).expect("writes");
        while sys.rd(CTRL).expect("reads") & CTRL_RESET != 0 {}
        let quiet_from = sys.transfers;
        sys.idle(5_000).expect("runs");
        assert_eq!(
            sys.transfers, quiet_from,
            "reset at {at}: a bus transfer after the reset, before START"
        );
        let st = sys.rd(STATUS).expect("reads");
        assert_eq!(st, 0, "reset at {at}: STATUS {st:#x}");
        println!("reset at cycle {at} of craft_reorder: clean");
    }
    let run = drive(&mut sys, &lay, &good, want.len(), DRIVER).unwrap_or_else(|e| panic!("{e}"));
    compare("p_32x32_dump after three resets", &run, &want).unwrap_or_else(|e| panic!("{e}"));
    report("p_32x32_dump after three resets", &run);
}

// ---------------------------------------------------------------------------
// Faults: each a one-line change to a copy of h264_accel.v
// ---------------------------------------------------------------------------

/// Runs `name` on the faulted design; the run must fail.
fn must_fail(patch: Patch<'_>, name: &str, bus: Bus) -> String {
    let d = design(&[patch], &[]);
    match check(&d, name, bus, DRIVER) {
        Ok(Some(run)) => panic!(
            "{name} still matches ffmpeg with the fault `{}` in ({} frames)",
            patch.2,
            run.frames.len()
        ),
        Ok(None) => "skipped".to_owned(),
        Err(e) => {
            println!("caught: {e}");
            e
        }
    }
}

/// Port 1 hands over the word in the next lane: every reference read is
/// one sample pair out. `p_32x32_dump`'s I picture still matches (it
/// reads nothing); its first P picture must not.
#[test]
fn fault_read_lane_off_by_one() {
    let e = must_fail(
        (
            "h264_accel.v",
            "rbuf[{r_lane, 4'b0000} +: 16]",
            "rbuf[{r_lane + 2'd1, 4'b0000} +: 16]",
        ),
        "p_32x32_dump",
        RANDOM,
    );
    assert!(e.contains("frame") || e == "skipped", "{e}");
}

/// DISP shows a picture as soon as `h264_dec` offers it, without waiting
/// for the last write burst to leave the collector. Under a bus that
/// takes 40 cycles a request, the CPU then reads a frame whose last
/// burst is not in RAM. The design without the fault passes under the
/// same bus (`accel_decodes_under_a_slow_bus`).
#[test]
fn fault_picture_shown_before_its_last_write() {
    let e = must_fail(
        (
            "h264_accel.v",
            "vis = disp_valid && !pop_q && !disp_wait && !disp_rise_busy && dec_run",
            "vis = disp_valid && !pop_q && dec_run",
        ),
        "intra_32x32_qp26",
        SLOW,
    );
    assert!(
        e.contains("never written") || e.contains("differs") || e == "skipped",
        "{e}"
    );
}

/// The bitstream's bytes taken from the wrong end of each doubleword.
#[test]
fn fault_bitstream_bytes_reversed() {
    must_fail(
        (
            "h264_accel.v",
            "fbuf[{fb_ptr, 3'b000} +: 8]",
            "fbuf[{~fb_ptr, 3'b000} +: 8]",
        ),
        "intra_32x32_qp26",
        RANDOM,
    );
}

/// A CPU that reads DISP back to back, popping a picture the moment
/// DISP shows one, and reads the frame out of RAM at once; `shift`
/// cycles of idle first set which clocks its reads sample.
fn poll_disp(design: &Design, name: &str, shift: u64) -> Result<Option<usize>, String> {
    let Some((bytes, want)) = stream(name) else {
        return Ok(None);
    };
    let mut sys = System::new(design, SLOW);
    let lay = bring_up(&mut sys)?;
    let pic = picture_of(&bytes);
    sys.poke(STREAM_AT, &bytes);
    sys.idle(shift)?;
    sys.wr(BS_ADDR, STREAM_AT)?;
    sys.wr(BS_LEN, bytes.len() as u64)?;
    sys.wr(CTRL, CTRL_START | CTRL_LAST)?;
    let mut frames = Vec::new();
    let mut held: Option<u64> = None;
    let mut reads = 0u64;
    while frames.len() < want.len() {
        let d = sys.rd(DISP)?;
        reads += 1;
        if d & 0x10 != 0 {
            let slot = d & 0xF;
            let frame = read_frame(&sys, &lay, FRAMES_AT, slot, pic)
                .map_err(|e| format!("{name}: frame {}: {e}", frames.len()))?;
            frames.push(md5(&frame));
            if let Some(old) = held.replace(slot) {
                sys.wr(RELEASE, old)?;
            }
        }
        if reads > 400_000 {
            return Err(format!(
                "{name}: {} frames after {reads} reads",
                frames.len()
            ));
        }
    }
    for (k, (g, w)) in frames.iter().zip(&want).enumerate() {
        if g != w {
            return Err(format!("{name}: frame {k} differs from ffmpeg's"));
        }
    }
    Ok(Some(frames.len()))
}

/// A DISP read in the very clock the decoder offers a picture.
///
/// DISP hides an offer until every write accepted before it is on the
/// bus (`disp_wait`), but `disp_wait` is a register, set at the edge
/// *after* the offer rises: in the clock it rises, DISP showed the
/// picture even with its last burst still in the collector, and a read
/// in that clock popped it. Found by reading the RTL, after the same
/// one-clock window was found in `gpu2d_dec`. Here a CPU reads DISP back
/// to back under a bus that takes 40 cycles a request, so the collector
/// is busy when the offer rises, and reads the frame out of RAM at the
/// pop. A read samples every other clock, so each stream is run twice,
/// shifted by one clock, which puts the first offer's rise under a read
/// in one of the two runs at least (both, as it turned out).
///
/// Both must match ffmpeg. With the check of the collector in the offer's
/// first clock taken out (the second half), a run must fail: that is what
/// shows the test reaches the window. Would not catch: a window of more
/// than one clock, which `fault_picture_shown_before_its_last_write`
/// covers.
#[test]
fn accel_disp_read_in_the_offer_s_first_clock() {
    let d = design(&[], &[]);
    for name in ["intra_32x32_qp26", "p_32x32_dump"] {
        for shift in [0, 1] {
            match poll_disp(&d, name, shift) {
                Ok(Some(n)) => println!("{name}, shift {shift}: {n} frames match ffmpeg's"),
                Ok(None) => return,
                Err(e) => panic!("{e}"),
            }
        }
    }
    let old = design(
        &[(
            "h264_accel.v",
            "!disp_wait && !disp_rise_busy && dec_run",
            "!disp_wait && dec_run",
        )],
        &[],
    );
    let mut caught = Vec::new();
    for name in ["intra_32x32_qp26", "p_32x32_dump"] {
        for shift in [0, 1] {
            if let Err(e) = poll_disp(&old, name, shift) {
                caught.push(format!("shift {shift}: {e}"));
            }
        }
    }
    println!("without the fix: {caught:?}");
    assert!(
        !caught.is_empty(),
        "the old RTL passes: the test misses the window"
    );
}

/// A bus that takes at least 40 cycles over every request.
const SLOW: Bus = Bus {
    stall: 10,
    min_wait: 40,
    seed: 3,
};

/// The control for `fault_picture_shown_before_its_last_write`: the same
/// stream, the same slow bus, the design as it is.
#[test]
fn accel_decodes_under_a_slow_bus() {
    let d = design(&[], &[]);
    run_all(&d, &["intra_32x32_qp26", "p_32x32_dump"], SLOW, DRIVER);
}
