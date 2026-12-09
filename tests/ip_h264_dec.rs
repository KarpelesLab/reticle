//! `ip/video/h264_dec`: the H.264 decoder joined, simulated end to end.
//!
//! Annex B bytes go into `h264_dec`; every sample of every picture comes
//! back out of a memory behind its two `sdram_burst` client ports, in the
//! order `h264_dpb` hands pictures to a display, and is compared with
//! what ffmpeg decoded: the `.md5` beside each stream in
//! `testdata/ip/h264/` is the md5 of each cropped I420 frame ffmpeg wrote,
//! in output order, and `tools/h264_model.py` — this project's own
//! decoder — is held to the same files by `tests/h264_model.rs`. So a
//! frame that matches here matches both.
//!
//! Nothing is taken from a dump: the tokens are `h264_parse`'s, the
//! vectors `h264_mvpred`'s, the reference lists, frame slots and output
//! order `h264_dpb`'s, the prediction `h264_inter`'s from what
//! `h264_recon` wrote earlier through the same memory.
//!
//! | Test | What it proves |
//! |------|----------------|
//! | `md5_is_rfc_1321s` | the digest the comparison rests on |
//! | `dec_decodes_streams_end_to_end` | a handful of small streams, every frame, in output order |
//! | `dec_decodes_every_baseline_stream` (ignored: minutes) | every CAVLC I and P stream of the corpus, 29 |
//! | `dec_decodes_the_full_height_and_the_full_width` | 80 macroblock rows and 45 macroblock columns, one at a time, in the 720x1280 frame layout |
//! | `dec_decodes_720x1280`, `dec_decodes_1280x720` (ignored: an hour each, and the streams are not committed) | full-size pictures, portrait with `frame_addr` laid out for it |
//! | `dec_tries_the_streams_named` (ignored) | nothing: it prints what the decoder makes of any stream |
//! | `dec_keeps_output_order_with_*` | the bumping at two bounds, with every port and the display stalling |
//! | `dec_shows_pictures_out_of_order_when_told_there_is_no_reordering` | that the bound is used, and that order is compared |
//! | `fault_*` | that the comparison fails when the design is wrong: fourteen deliberate faults, each caught |
//! | `dec_applies_scaling_matrices` | scaling lists from the SPS, the PPS and both, every fall-back, and none after some, every frame |
//! | `dec_decodes_cabac_and_the_8x8_transform` | CABAC and the High-profile 8x8 tools, every frame |
//! | `dec_applies_explicit_weighted_prediction` | libx264's weighted P prediction, every frame; `dec_decodes_every_weighted_stream` (ignored: minutes) is all eight such streams of the corpus |
//! | `dec_reports_a_stream_it_cannot_decode` | scaling lists in a parameter set there is no room for are refused with `status[0]`, not decoded wrongly |
//!
//! The memory is a behavioural model of the port (`ip/memory/sdram_burst`,
//! "The port"), not the controller: a write is in memory when its beat is
//! taken, and a read returns what is there when each word is delivered,
//! some cycles after its command. It checks the port's rules — port 0
//! only writes, port 1 only reads, no burst crosses a 512-word row — and
//! that no word is read before it was written, which is what a reference
//! fetched from the wrong slot or too early looks like.

#![cfg(all(feature = "verilog", feature = "sim"))]

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::Path;

use reticle::diag::Diagnostics;
use reticle::ir::Design;
use reticle::logic::Logic;
use reticle::sim::{NetHandle, SimOptions, Simulator};
use reticle::source::SourceMap;
use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};

mod jobs;

// ---------------------------------------------------------------------------
// The design
// ---------------------------------------------------------------------------

/// The packages the decoder is made of, in dependency order.
const PACKAGES: [&str; 4] = [
    "ip/video/h264_parse",
    "ip/video/h264_inter",
    "ip/video/h264_recon",
    "ip/video/h264_dec",
];

fn read_repo(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()))
        .replace("\r\n", "\n")
}

/// Every source the four manifests list, and `frame_addr`.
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

/// A change to one source file before it is elaborated: (file name's
/// end, text to find, text to put there). The text must occur once.
type Patch<'a> = (&'a str, &'a str, &'a str);

/// Elaborates `h264_dec`, with `patches` applied to its sources and
/// `params` overriding its parameters.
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
        "h264_dec does not parse:\n{}",
        diags.render(&map)
    );
    let mut options = ElabOptions::new(Dialect::Verilog2005).with_top("h264_dec");
    for (n, v) in params {
        options = options.with_param(*n, *v);
    }
    let refs: Vec<_> = files.iter().collect();
    let design = elaborate(&refs, &options, &mut diags);
    assert!(
        !diags.has_errors(),
        "h264_dec does not elaborate:\n{}",
        diags.render(&map)
    );
    design.expect("h264_dec produced no design")
}

/// The event-driven simulator behind a clock. `h264_recon` is not
/// eligible for the compiled one, so the whole decoder is not either.
struct Sim<'d> {
    sim: Simulator<'d>,
    clk: NetHandle,
}

impl<'d> Sim<'d> {
    fn new(design: &'d Design) -> Sim<'d> {
        let sim = Simulator::new(design, SimOptions::default()).expect("simulates");
        let clk = net(&sim, "clk");
        Sim { sim, clk }
    }

    /// Lets this cycle's inputs reach the outputs that depend on them.
    fn settle(&mut self) {
        self.sim.run_for(1);
    }

    /// The rest of the cycle: a rising edge, and the clock back down.
    fn step(&mut self) {
        self.sim.run_for(4);
        self.sim.set(self.clk, Logic::from_u64(1, 1));
        self.sim.run_for(5);
        self.sim.set(self.clk, Logic::from_u64(0, 1));
    }
}

fn net(sim: &Simulator<'_>, name: &str) -> NetHandle {
    let path = format!("{}.{name}", sim.top_name());
    sim.net(&path).unwrap_or_else(|| panic!("no net {path}"))
}

fn get(sim: &mut Sim<'_>, n: NetHandle) -> u64 {
    sim.sim
        .get(n)
        .to_u64()
        .unwrap_or_else(|| panic!("a net holds x or z"))
}

fn set(sim: &mut Sim<'_>, n: NetHandle, width: u32, value: u64) {
    sim.sim.set(n, Logic::from_u64(value, width));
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
// MD5 (RFC 1321), for comparing with ffmpeg's frames
// ---------------------------------------------------------------------------

fn md5(data: &[u8]) -> String {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5,
        9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10,
        15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    // RFC 1321, 3.4: T[i] is the integer part of 4294967296 * abs(sin(i)),
    // i in radians from 1. An f64's sine is exact to far more than the 32
    // bits kept, and `md5_is_rfc_1321s` holds the result to the RFC's
    // own test suite.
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

/// The digests RFC 1321 gives in its appendix A.5.
#[test]
fn md5_is_rfc_1321s() {
    for (text, want) in [
        ("", "d41d8cd98f00b204e9800998ecf8427e"),
        ("a", "0cc175b9c0f1b6a831c399e269772661"),
        ("abc", "900150983cd24fb0d6963f7d28e17f72"),
        ("message digest", "f96b697d7cb7938d525a2f31aaf161d0"),
        (
            "abcdefghijklmnopqrstuvwxyz",
            "c3fcd3d76192e4007dfb496cca67e13b",
        ),
        (
            "12345678901234567890123456789012345678901234567890123456789012345678901234567890",
            "57edf4a22be3c955ac49da2e2107b67a",
        ),
    ] {
        assert_eq!(md5(text.as_bytes()), want, "md5 of {text:?}");
    }
}

// ---------------------------------------------------------------------------
// The memory behind the two ports
// ---------------------------------------------------------------------------

/// `frame_addr`'s parameters: the luma tiles across and down.
#[derive(Clone, Copy)]
struct Layout {
    tw: u32,
    th: u32,
}

/// 1280 x 720, `frame_addr`'s default.
const LANDSCAPE: Layout = Layout { tw: 40, th: 23 };
/// 720 x 1280.
const PORTRAIT: Layout = Layout { tw: 23, th: 40 };

impl Layout {
    /// (rows of luma, rows of one chroma plane, luma tiles across over
    /// four, chroma tiles across over four), each rounded up as
    /// `ip/memory/sdram_burst/README.md`, "The frame layout", says.
    fn rows(self) -> (u32, u32, u32, u32) {
        let twq = self.tw.div_ceil(4);
        let ctwq = self.tw.div_ceil(2).div_ceil(4);
        (self.th * twq, self.th.div_ceil(2) * ctwq, twq, ctwq)
    }

    /// `frame_addr`, written again from that section: tile (tx, ty) in
    /// bank (tx + 2 ty) mod 4, row frame * FRAME_ROWS + plane base + ty *
    /// tiles-across/4 + tx / 4, the word inside the tile (y % 32) * 16 +
    /// (x % 32) / 2.
    fn word(self, frame: u32, plane: usize, x: u32, y: u32) -> u32 {
        let (tx, ty) = (x >> 5, y >> 5);
        let (luma_rows, chroma_rows, twq, ctwq) = self.rows();
        let (base, across) = match plane {
            0 => (0, twq),
            1 => (luma_rows, ctwq),
            _ => (luma_rows + chroma_rows, ctwq),
        };
        let row = frame * (luma_rows + 2 * chroma_rows) + base + ty * across + (tx >> 2);
        let bank = (tx + 2 * ty) & 3;
        (row << 11) | (bank << 9) | ((y & 31) << 4) | ((x & 31) >> 1)
    }

    /// The frame slot a word address is in.
    fn slot_of(self, addr: u32) -> u32 {
        let (luma_rows, chroma_rows, _, _) = self.rows();
        (addr >> 11) / (luma_rows + 2 * chroma_rows)
    }
}

#[derive(Default)]
struct Memory {
    words: HashMap<u32, u16>,
    /// The write burst in progress: (address, words minus one, beats so far).
    writing: Option<(u32, u32, u32)>,
    /// Reads waiting: (the cycle the first word may come, address, words left).
    reads: VecDeque<(u64, u32, u32)>,
    write_bursts: u64,
    read_bursts: u64,
    read_words: u64,
}

// ---------------------------------------------------------------------------
// One stream through the decoder
// ---------------------------------------------------------------------------

/// How a run is driven.
#[derive(Clone, Copy)]
struct Drive {
    /// Percent of cycles each of the input, the memory and the display
    /// holds back, at random; 0 is "always ready".
    stall: u64,
    /// Cycles from a read command to its first word.
    latency: u64,
    seed: u64,
    /// The `TW` and `TH` the design was elaborated with.
    layout: Layout,
    /// Print each frame's digest as it is displayed: a full-size run is
    /// an hour, and what it has done so far is worth seeing.
    progress: bool,
    /// A run that goes quiet before every frame expected is out ends
    /// there, with what it has, instead of failing: for a stream the
    /// decoder refuses, after which nothing more comes.
    quiet_ends: bool,
}

const STEADY: Drive = Drive {
    stall: 0,
    latency: 12,
    seed: 1,
    layout: LANDSCAPE,
    progress: false,
    quiet_ends: false,
};

/// The longest the decoder may show nothing at any of its ports before a
/// run is called stalled. The longest it does on its own is the wait for
/// the end of the stream, `EOS_WAIT` (4 096), and `h264_inter`'s cache
/// flush at each picture (3 072).
const QUIET: u64 = 50_000;

/// What a run produced.
struct Decoded {
    /// md5 of each cropped I420 frame, in the order they were displayed.
    frames: Vec<String>,
    /// The slot each was displayed from, and its picture order count.
    shown: Vec<(u32, i32)>,
    status: u64,
    cycles: u64,
    macroblocks: u64,
    read_words: u64,
    /// The `ERROR` tokens `h264_parse` sent: {code, detail}, 24 bits.
    errors: Vec<u32>,
}

/// The nets a run drives and reads.
struct Pins {
    in_byte: NetHandle,
    in_valid: NetHandle,
    in_last: NetHandle,
    in_ready: NetHandle,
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
    disp_valid: NetHandle,
    disp_ready: NetHandle,
    disp_frame: NetHandle,
    disp_poc: NetHandle,
    rel_valid: NetHandle,
    rel_frame: NetHandle,
    status: NetHandle,
    // The picture's size as `h264_dec` reports it.
    pic_w_mbs: NetHandle,
    pic_h_mbs: NetHandle,
    pic_crop: NetHandle,
    // Inside: the parser's tokens, for the picture's size and cropping.
    p_tok: NetHandle,
    p_valid: NetHandle,
    p_ready: NetHandle,
}

impl Pins {
    fn new(sim: &Simulator<'_>) -> Pins {
        Pins {
            in_byte: net(sim, "in_byte"),
            in_valid: net(sim, "in_valid"),
            in_last: net(sim, "in_last"),
            in_ready: net(sim, "in_ready"),
            cmd_valid: net(sim, "cmd_valid"),
            cmd_ready: net(sim, "cmd_ready"),
            cmd_we: net(sim, "cmd_we"),
            cmd_addr: net(sim, "cmd_addr"),
            cmd_len: net(sim, "cmd_len"),
            wr_valid: net(sim, "wr_valid"),
            wr_ready: net(sim, "wr_ready"),
            wr_data: net(sim, "wr_data"),
            wr_be: net(sim, "wr_be"),
            rd_valid: net(sim, "rd_valid"),
            rd_data: net(sim, "rd_data"),
            rd_last: net(sim, "rd_last"),
            disp_valid: net(sim, "disp_valid"),
            disp_ready: net(sim, "disp_ready"),
            disp_frame: net(sim, "disp_frame"),
            disp_poc: net(sim, "disp_poc"),
            rel_valid: net(sim, "rel_valid"),
            rel_frame: net(sim, "rel_frame"),
            status: net(sim, "status"),
            pic_w_mbs: net(sim, "pic_w_mbs"),
            pic_h_mbs: net(sim, "pic_h_mbs"),
            pic_crop: net(sim, "pic_crop"),
            p_tok: net(sim, "p_tok"),
            p_valid: net(sim, "p_valid"),
            p_ready: net(sim, "p_ready"),
        }
    }
}

/// The picture as a display would read it: the cropped I420 frame in
/// `slot`, or what is wrong with it.
fn read_frame(
    mem: &Memory,
    layout: Layout,
    slot: u32,
    dims: (u32, u32),
    crop: [u32; 4],
) -> Result<Vec<u8>, String> {
    let (w, h) = (dims.0 * 16, dims.1 * 16);
    let [left, right, top, bottom] = crop;
    let mut out = Vec::new();
    for plane in 0..3 {
        // Crop units are two luma samples, one chroma sample (7.4.2.1.1).
        let (x0, x1, y0, y1) = if plane == 0 {
            (2 * left, w - 2 * right, 2 * top, h - 2 * bottom)
        } else {
            (left, w / 2 - right, top, h / 2 - bottom)
        };
        for y in y0..y1 {
            for x in x0..x1 {
                let word = mem
                    .words
                    .get(&layout.word(slot, plane, x, y))
                    .ok_or_else(|| format!("slot {slot} plane {plane} ({x}, {y}) never written"))?;
                out.push(if x % 2 == 0 {
                    word.to_le_bytes()[0]
                } else {
                    word.to_le_bytes()[1]
                });
            }
        }
    }
    Ok(out)
}

/// Feeds `stream` to the decoder and collects the frames it displays,
/// until `expect` are out and the decoder has had time to show one too
/// many. An `Err` is a broken port rule or a stall: `QUIET` cycles in
/// which no byte went in, no token left the parser, no word moved on
/// either memory port and no frame was displayed — a count of cycles,
/// never a time.
fn decode(design: &Design, stream: &[u8], expect: usize, drive: Drive) -> Result<Decoded, String> {
    let mut sim = Sim::new(design);
    let p = Pins::new(&sim.sim);
    let mut rng = Rng(drive.seed | 1);
    for (n, w) in [
        (p.in_byte, 8),
        (p.in_valid, 1),
        (p.in_last, 1),
        (p.cmd_ready, 2),
        (p.wr_ready, 2),
        (p.rd_valid, 2),
        (p.rd_data, 32),
        (p.rd_last, 2),
        (p.disp_ready, 1),
        (p.rel_valid, 1),
        (p.rel_frame, 4),
    ] {
        set(&mut sim, n, w, 0);
    }
    let rst = net(&sim.sim, "rst_n");
    set(&mut sim, rst, 1, 0);
    let clk = sim.clk;
    set(&mut sim, clk, 1, 0);
    sim.step();
    sim.step();
    set(&mut sim, rst, 1, 1);

    let mut mem = Memory::default();
    let mut out = Decoded {
        frames: Vec::new(),
        shown: Vec::new(),
        status: 0,
        cycles: 0,
        macroblocks: 0,
        read_words: 0,
        errors: Vec::new(),
    };
    let mut dims = (0u32, 0u32);
    let mut crop = [0u32; 4];
    let mut fed = 0usize;
    // The frame the display is showing, and the one it gives back next
    // cycle: it keeps a frame until it has the next.
    let mut on_screen: Option<u32> = None;
    let mut give_back: Option<u32> = None;
    let mut after_last = 0u64;
    let mut now = 0u64;
    let mut last_moved = 0u64;
    loop {
        // Inputs for this cycle.
        let iv = fed < stream.len() && !rng.chance(drive.stall);
        set(&mut sim, p.in_valid, 1, u64::from(iv));
        set(
            &mut sim,
            p.in_byte,
            8,
            u64::from(stream[fed.min(stream.len() - 1)]),
        );
        set(&mut sim, p.in_last, 1, u64::from(fed + 1 == stream.len()));
        let cr0 = !rng.chance(drive.stall);
        let cr1 = !rng.chance(drive.stall);
        set(
            &mut sim,
            p.cmd_ready,
            2,
            u64::from(cr0) | (u64::from(cr1) << 1),
        );
        let wr = !rng.chance(drive.stall);
        set(&mut sim, p.wr_ready, 2, u64::from(wr));
        let dr = !rng.chance(drive.stall);
        set(&mut sim, p.disp_ready, 1, u64::from(dr));
        set(&mut sim, p.rel_valid, 1, u64::from(give_back.is_some()));
        set(&mut sim, p.rel_frame, 4, u64::from(give_back.unwrap_or(0)));
        give_back = None;
        // Read data: the oldest read's next word, once its latency is over.
        let mut rv = false;
        let mut rlast = false;
        let mut rdata = 0u64;
        if let Some(&(at, addr, left)) = mem.reads.front()
            && now >= at
            && !rng.chance(drive.stall)
        {
            let word = mem.words.get(&addr).copied().ok_or_else(|| {
                format!(
                    "cycle {now}: a read of {addr:#x} (slot {}), which was never written",
                    drive.layout.slot_of(addr)
                )
            })?;
            rv = true;
            last_moved = now;
            rlast = left == 1;
            rdata = u64::from(word);
            mem.read_words += 1;
            if left == 1 {
                mem.reads.pop_front();
            } else {
                mem.reads[0] = (at, addr + 1, left - 1);
            }
        }
        set(&mut sim, p.rd_valid, 2, u64::from(rv) << 1);
        set(&mut sim, p.rd_last, 2, u64::from(rlast) << 1);
        set(&mut sim, p.rd_data, 32, rdata << 16);

        // What the decoder does with them.
        sim.settle();
        let took_byte = iv && get(&mut sim, p.in_ready) != 0;
        let cmd_valid = get(&mut sim, p.cmd_valid);
        if cmd_valid & 1 != 0 && cr0 {
            if mem.writing.is_some() {
                return Err(format!("cycle {now}: a write command inside a burst"));
            }
            if get(&mut sim, p.cmd_we) & 1 == 0 {
                return Err(format!("cycle {now}: port 0 read"));
            }
            let addr = u32::try_from(get(&mut sim, p.cmd_addr) & 0xFF_FFFF).expect("24 bits");
            let len = u32::try_from(get(&mut sim, p.cmd_len) & 15).expect("4 bits");
            if addr % 512 + len >= 512 {
                return Err(format!("cycle {now}: a write at {addr:#x} crosses a row"));
            }
            mem.writing = Some((addr, len, 0));
            mem.write_bursts += 1;
        }
        if cmd_valid & 2 != 0 && cr1 {
            if get(&mut sim, p.cmd_we) & 2 != 0 {
                return Err(format!("cycle {now}: port 1 wrote"));
            }
            let addr = u32::try_from(get(&mut sim, p.cmd_addr) >> 24).expect("24 bits");
            let len = u32::try_from(get(&mut sim, p.cmd_len) >> 4).expect("4 bits");
            if addr % 512 + len >= 512 {
                return Err(format!("cycle {now}: a read at {addr:#x} crosses a row"));
            }
            mem.reads.push_back((now + drive.latency, addr, len + 1));
            mem.read_bursts += 1;
        }
        if get(&mut sim, p.wr_valid) & 1 != 0 && wr {
            let Some((addr, len, k)) = mem.writing else {
                return Err(format!("cycle {now}: a write beat outside a burst"));
            };
            if get(&mut sim, p.wr_be) & 3 != 3 {
                return Err(format!("cycle {now}: a partial write"));
            }
            let word = u16::try_from(get(&mut sim, p.wr_data) & 0xFFFF).expect("16 bits");
            mem.words.insert(addr + k, word);
            last_moved = now;
            mem.writing = (k != len).then_some((addr, len, k + 1));
        }
        if get(&mut sim, p.p_valid) != 0 && get(&mut sim, p.p_ready) != 0 {
            let t = u32::try_from(get(&mut sim, p.p_tok)).expect("32 bits");
            last_moved = now;
            match t >> 24 {
                0x01 => dims = ((t >> 12) & 0xFFF, t & 0xFFF),
                0x09 => crop = [(t >> 18) & 63, (t >> 12) & 63, (t >> 6) & 63, t & 63],
                0x10 => out.macroblocks += 1,
                0x7F => out.errors.push(t & 0xFF_FFFF),
                _ => {}
            }
        }
        if dr && get(&mut sim, p.disp_valid) != 0 {
            // The size ports say what the parser's tokens said.
            let ports = (
                get(&mut sim, p.pic_w_mbs),
                get(&mut sim, p.pic_h_mbs),
                get(&mut sim, p.pic_crop),
            );
            let tokens = (
                u64::from(dims.0),
                u64::from(dims.1),
                u64::from((crop[0] << 18) | (crop[1] << 12) | (crop[2] << 6) | crop[3]),
            );
            if ports != tokens {
                return Err(format!(
                    "cycle {now}: pic_w_mbs, pic_h_mbs, pic_crop {ports:?}, the tokens {tokens:?}"
                ));
            }
            let slot = u32::try_from(get(&mut sim, p.disp_frame)).expect("4 bits");
            let poc = u32::try_from(get(&mut sim, p.disp_poc)).expect("32 bits");
            let frame = read_frame(&mem, drive.layout, slot, dims, crop)
                .map_err(|e| format!("frame {}: {e}", out.frames.len()))?;
            out.frames.push(md5(&frame));
            if drive.progress {
                println!(
                    "  frame {} displayed at cycle {now} from slot {slot}: {}, {} macroblocks parsed",
                    out.frames.len() - 1,
                    out.frames[out.frames.len() - 1],
                    out.macroblocks
                );
            }
            out.shown
                .push((slot, i32::from_ne_bytes(poc.to_ne_bytes())));
            give_back = on_screen.replace(slot);
            last_moved = now;
        }
        sim.step();
        now += 1;
        if took_byte {
            fed += 1;
            last_moved = now;
        }
        // Done once every frame expected is out; a little longer, so that
        // one frame too many shows.
        if fed == stream.len() && out.frames.len() >= expect {
            after_last += 1;
            if after_last > 6_000 {
                break;
            }
        }
        if now - last_moved > QUIET && out.frames.len() < expect {
            if drive.quiet_ends {
                break;
            }
            let status = get(&mut sim, p.status);
            return Err(format!(
                "nothing has moved for {QUIET} cycles at cycle {now}: {fed} of {} bytes in, \
                 {} of {expect} frames out, status {status:#04x}",
                stream.len(),
                out.frames.len()
            ));
        }
    }
    out.status = get(&mut sim, p.status);
    out.cycles = now;
    out.read_words = mem.read_words;
    Ok(out)
}

// ---------------------------------------------------------------------------
// The corpus
// ---------------------------------------------------------------------------

/// The committed corpus.
fn corpus() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/ip/h264")
}

fn stream_bytes(name: &str) -> Vec<u8> {
    let path = corpus().join(format!("{name}.264"));
    fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// ffmpeg's frames: the md5 of each, in output order.
fn reference(name: &str) -> Vec<String> {
    digests(&corpus(), name)
}

fn digests(dir: &Path, name: &str) -> Vec<String> {
    let path = dir.join(format!("{name}.md5"));
    fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        .lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .map(|l| {
            l.split_whitespace()
                .nth(1)
                .expect("an index and a digest")
                .to_owned()
        })
        .collect()
}

/// Decodes `name` and compares every frame with ffmpeg's. `Err` says
/// which frame differs first, or what else went wrong.
fn check_stream(design: &Design, name: &str, drive: Drive) -> Result<Decoded, String> {
    check_bytes(design, name, &stream_bytes(name), &reference(name), drive)
}

fn check_bytes(
    design: &Design,
    name: &str,
    stream: &[u8],
    want: &[String],
    drive: Drive,
) -> Result<Decoded, String> {
    let got = decode(design, stream, want.len(), drive).map_err(|e| format!("{name}: {e}"))?;
    for (k, (g, w)) in got.frames.iter().zip(want).enumerate() {
        if g != w {
            return Err(format!(
                "{name}: frame {k} of {} differs from ffmpeg's (slot {}, picture order count {}, \
                 status {:#04x})",
                want.len(),
                got.shown[k].0,
                got.shown[k].1,
                got.status
            ));
        }
    }
    if got.frames.len() != want.len() {
        return Err(format!(
            "{name}: {} frames displayed, ffmpeg wrote {}",
            got.frames.len(),
            want.len()
        ));
    }
    Ok(got)
}

fn report(name: &str, d: &Decoded) {
    println!(
        "{name}: {} frames match ffmpeg's, {} macroblocks, {} cycles ({} a macroblock), \
         {} reference words read, status {:#04x}",
        d.frames.len(),
        d.macroblocks,
        d.cycles,
        d.cycles / d.macroblocks.max(1),
        d.read_words,
        d.status
    );
}

/// The streams of `testdata/ip/h264` inside what the hardware decodes:
/// the CAVLC, 4x4-transform ones without weighted prediction. CABAC and
/// the 8x8 transform have `dec_decodes_cabac_and_the_8x8_transform`, and
/// weighted prediction `dec_applies_explicit_weighted_prediction`.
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

/// The smallest streams that between them use every part of the join.
const QUICK: [&str; 5] = [
    "intra_32x32_qp26",
    "p_32x32_dump",
    "craft_mmco_poc0",
    "craft_dup_list",
    "craft_reorder",
];

/// Annex B bytes in, every sample of every picture out, in output order,
/// compared with ffmpeg's decode.
///
/// `intra_32x32_qp26` is the parser into reconstruction alone;
/// `p_32x32_dump` adds `h264_mvpred` and `h264_inter` reading back what
/// `h264_recon` wrote, over two references; `craft_mmco_poc0` every
/// memory_management_control_operation, long-term references, list
/// modification of all three kinds, frame_num wrapping, a non-reference
/// picture and picture order count type 0 with its 22 pictures in three
/// output periods; `craft_dup_list` a list that names one picture twice;
/// `craft_reorder` P pictures whose output order is not their decoding
/// order.
///
/// Would catch: anything any stage gets wrong that reaches a sample of a
/// displayed frame, a picture written to a slot that still holds a
/// reference or a frame not yet shown, a ref_idx mapped to the wrong
/// slot, marking that keeps or drops the wrong picture (the next picture
/// that predicts from it differs), a reference read before the picture
/// it belongs to was written, and frames displayed in the wrong order,
/// twice, or never. Would not catch: a marking mistake no later picture
/// predicts from — the `fault_*` tests say which were tried — nor anything about the real controller's timing,
/// since the memory here answers as the port's contract says and no more.
#[test]
fn dec_decodes_streams_end_to_end() {
    let design = design(&[], &[]);
    for name in QUICK {
        match check_stream(&design, name, STEADY) {
            Ok(d) => {
                report(name, &d);
                assert_eq!(d.status & 0xDF, 0, "{name}: status {:#04x}", d.status);
            }
            Err(e) => panic!("{e}"),
        }
    }
}

/// Every stream of the corpus the hardware's scope covers: 29 streams.
/// Ignored because it is minutes of simulation, not because it fails.
#[test]
#[ignore = "minutes of simulation"]
fn dec_decodes_every_baseline_stream() {
    let design = design(&[], &[]);
    let mut failed = Vec::new();
    for name in BASELINE {
        match check_stream(&design, name, STEADY) {
            Ok(d) => report(name, &d),
            Err(e) => {
                println!("{e}");
                failed.push(e);
            }
        }
    }
    assert!(
        failed.is_empty(),
        "{} streams differ:\n{}",
        failed.len(),
        failed.join("\n")
    );
}

/// Any streams of `testdata/ip/h264`, named in `RETICLE_H264_STREAMS`
/// (comma-separated, without the extension): what the decoder makes of
/// each is printed, and nothing is asserted. For seeing what a stream
/// outside the scope does — refused, stalled, or decoded wrongly.
#[test]
#[ignore = "needs RETICLE_H264_STREAMS"]
fn dec_tries_the_streams_named() {
    let Some(names) = std::env::var_os("RETICLE_H264_STREAMS") else {
        println!("RETICLE_H264_STREAMS is not set: nothing to try");
        return;
    };
    let design = design(&[], &[]);
    for name in names.to_string_lossy().split(',') {
        match check_stream(&design, name, STEADY) {
            Ok(d) => report(name, &d),
            Err(e) => println!("{e}"),
        }
    }
}

/// The decoder's full-size dimensions one at a time, with `frame_addr`
/// laid out for 720 x 1280 (`TW` 23, `TH` 40) in both of its users:
/// `tall_32x1280` is 80 macroblock rows two macroblocks wide, an I and a
/// P picture, and `wide_720x32` 45 macroblocks across, two rows high, an
/// I and two P pictures over two references.
///
/// Would catch: a macroblock row, a sample row or a column counted in too
/// few bits anywhere from the parser to the frame writer; `h264_recon`
/// and `h264_inter` disagreeing about the layout (the P pictures read
/// what the I picture wrote, at tile rows 1 to 39 and tile columns 1 to
/// 22, in all four banks); and a plane's tiles running into the next
/// plane's, which the default layout does to a picture taller than 736.
/// Would not catch what needs both at once — 3 600 macroblocks, a
/// macroblock address past 255 — which is `dec_decodes_720x1280`'s.
#[test]
fn dec_decodes_the_full_height_and_the_full_width() {
    let design = design(&[], &[("TW", "23"), ("TH", "40")]);
    let drive = Drive {
        layout: PORTRAIT,
        ..STEADY
    };
    for name in ["tall_32x1280", "wide_720x32"] {
        match check_stream(&design, name, drive) {
            Ok(d) => {
                report(name, &d);
                assert_eq!(d.status, 0, "{name}: status");
            }
            Err(e) => panic!("{e}"),
        }
    }
}

/// The tall stream with `frame_addr` left at its default layout, which
/// is for a picture 736 lines tall at most: it must fail, or the test
/// above would say nothing about the layout reaching both users.
#[test]
fn fault_tall_picture_in_the_landscape_layout() {
    let design = design(&[], &[]);
    match check_stream(&design, "tall_32x1280", STEADY) {
        Ok(_) => panic!("tall_32x1280 decodes in a layout 736 lines tall"),
        Err(e) => println!("the default layout: {e}"),
    }
}

/// One of the streams `tools/h264_streams.sh --hd DIR` makes, which are
/// too large to commit, from the directory `RETICLE_H264_HD` names.
fn hd(name: &str, layout: Layout) {
    let Some(dir) = std::env::var_os("RETICLE_H264_HD") else {
        println!(
            "RETICLE_H264_HD is not set: make the streams with tools/h264_streams.sh --hd DIR"
        );
        return;
    };
    let dir = std::path::PathBuf::from(dir);
    let path = dir.join(format!("{name}.264"));
    let stream = fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let (tw, th) = (layout.tw.to_string(), layout.th.to_string());
    let design = design(&[], &[("TW", &tw), ("TH", &th)]);
    let drive = Drive {
        layout,
        progress: true,
        ..STEADY
    };
    for (k, d) in digests(&dir, name).iter().enumerate() {
        println!("  ffmpeg's frame {k}: {d}");
    }
    match check_bytes(&design, name, &stream, &digests(&dir, name), drive) {
        Ok(d) => report(name, &d),
        Err(e) => panic!("{e}"),
    }
}

/// 720 x 1280, the board's panel in portrait: 45 x 80 macroblocks, an I
/// and two P pictures over two references, Constrained Baseline at Level
/// 3.1, with `frame_addr` laid out for it (`TW` 23, `TH` 40) in both
/// `h264_recon` and `h264_inter`.
///
/// Would catch, beyond what the small streams do: anything that counts
/// macroblock rows, sample rows or macroblock addresses in too few bits
/// (80 rows, 1280 lines, 3600 macroblocks), the two users of the frame
/// layout disagreeing about it, a frame's tiles running into the next
/// plane or the next frame, and the reference cache's tags at rows past
/// 1023. Hours of simulation: ignored.
#[test]
#[ignore = "needs RETICLE_H264_HD, and about an hour"]
fn dec_decodes_720x1280() {
    hd("hd_720x1280", PORTRAIT);
}

/// The same content in landscape, 80 x 45 macroblocks, with the default
/// layout.
#[test]
#[ignore = "needs RETICLE_H264_HD, and about an hour"]
fn dec_decodes_1280x720() {
    hd("hd_1280x720", LANDSCAPE);
}

/// A display that stalls, a slower memory, and every port holding back
/// at random three cycles in ten.
const STALLING: Drive = Drive {
    stall: 30,
    latency: 40,
    seed: 7,
    layout: LANDSCAPE,
    progress: false,
    quiet_ends: false,
};

/// `craft_reorder` and `craft_mmco_poc0` with `REORDER` as given, driven
/// by `STALLING`.
fn reordered(reorder: &str) {
    let design = design(&[], &[("REORDER", reorder)]);
    for name in ["craft_reorder", "craft_mmco_poc0"] {
        match check_stream(&design, name, STALLING) {
            Ok(d) => report(&format!("{name} (REORDER {reorder})"), &d),
            Err(e) => panic!("REORDER {reorder}: {e}"),
        }
    }
}

/// The same frames in the same order when the display may assume the
/// least `craft_reorder` allows — two pictures out of order, which is
/// what its VUI says and `h264_parse` does not read — with the input,
/// both memory ports and the display stalling at random.
///
/// Would catch: a picture bumped too early or held back for ever, a slot
/// reused while the display still has it (the stalling display holds
/// frames for longer), and any handshake that only works when the other
/// side is always ready.
#[test]
fn dec_keeps_output_order_with_the_least_reordering() {
    reordered("2");
}

/// And when nothing is known (`REORDER` 16, the default): the buffer's
/// fullness alone decides, C.4.5.3 as written.
#[test]
fn dec_keeps_output_order_with_reordering_unknown() {
    reordered("16");
}

/// `craft_reorder`'s output order is not its decoding order, so with
/// `REORDER` 0 — "every picture is output as soon as it is decoded" — it
/// must come out in the *wrong* order. That is what shows the bound is
/// used at all, and that the comparison sees order and not only content.
#[test]
fn dec_shows_pictures_out_of_order_when_told_there_is_no_reordering() {
    let design = design(&[], &[("REORDER", "0")]);
    let e = check_stream(&design, "craft_reorder", STEADY)
        .err()
        .expect("craft_reorder came out in output order with no reordering allowed");
    assert!(e.contains("differs"), "REORDER 0: {e}");
}

/// The comparison against a decoder that is wrong on purpose: one edit
/// to one source file, which must make `name` fail. A fault that passes
/// is a hole in the test.
fn fault(what: &str, name: &str, patch: Patch<'_>) {
    let design = design(&[patch], &[]);
    match check_stream(&design, name, STEADY) {
        Ok(_) => panic!("{name} still decodes with {what}"),
        Err(e) => println!("{what}: {e}"),
    }
}

#[test]
fn fault_marking_operations_ignored() {
    fault(
        "the memory_management_control_operations ignored",
        "craft_mmco_poc0",
        (
            "h264_dpb.v",
            "else if (adaptive)       st <= S_MM_NEXT;",
            "else if (adaptive)       st <= S_STORE;",
        ),
    );
}

#[test]
fn fault_sliding_window_never_drops() {
    fault(
        "the sliding window never dropping a picture",
        "craft_mmco_poc0",
        (
            "h264_dpb.v",
            "(is_short != 16'd0)) ? S_SW_SCAN : S_STORE;",
            "(is_short != 16'd0)) ? S_STORE : S_STORE;",
        ),
    );
}

#[test]
fn fault_two_references_swapped() {
    fault(
        "ref_idx 0 and 1 mapped to each other's slots",
        "p_32x32_dump",
        (
            "h264_dec.v",
            ".map_frames(map_frames), .map1_frames(map1_frames),",
            ".map_frames({map_frames[63:8], map_frames[3:0], map_frames[7:4]}), \
             .map1_frames(map1_frames),",
        ),
    );
}

#[test]
fn fault_a_reference_overwritten() {
    fault(
        "a picture written over a short-term reference",
        "craft_mmco_poc0",
        (
            "h264_dpb.v",
            "wire [15:0] free     = ~(used | held) & SLOTS;",
            "wire [15:0] free     = ~(is_long | held) & SLOTS;",
        ),
    );
}

#[test]
fn fault_list_modification_left_out() {
    fault(
        "list modification left out",
        "craft_mmco_poc0",
        (
            "h264_dpb.v",
            "st    <= (ridx < nact_r) ? S_RP_SCAN : S_IDLE;",
            "st    <= S_IDLE;",
        ),
    );
}

#[test]
fn fault_boundary_strength_from_ref_idx() {
    fault(
        "boundary strengths from ref_idx, not from the picture",
        "craft_dup_list",
        (
            "h264_dec.v",
            ".tok_ready(r_ready), .tok(d_tok_pic),",
            ".tok_ready(r_ready), .tok(d_tok),",
        ),
    );
}

#[test]
fn fault_next_picture_started_early() {
    fault(
        "the next picture started before this one is in memory",
        "p_32x32_dump",
        (
            "h264_dpb.v",
            "S_PE_WAIT: if (done_seen) begin",
            "S_PE_WAIT: begin",
        ),
    );
}

#[test]
fn fault_long_term_pictures_sorted_first() {
    fault(
        "the initial list starting with its long-term pictures",
        "craft_mmco_poc0",
        (
            "h264_dpb.v",
            "li <= 5'd0; lmode <= M_WRAP; lsecond <= 1'b0; l_list <= 1'b0; lfirst <= 1'b1;",
            "li <= 5'd0; lmode <= M_LONG; lsecond <= 1'b0; l_list <= 1'b0; lfirst <= 1'b1;",
        ),
    );
}

#[test]
fn fault_frame_num_wrap_ignored() {
    fault(
        "FrameNumWrap taken as FrameNum",
        "craft_mmco_poc0",
        (
            "h264_dpb.v",
            "wire signed [17:0] wrap_si = (fn_si > cur_fn) ?",
            "wire signed [17:0] wrap_si = (1'b0) ?",
        ),
    );
}

/// CABAC and the High-profile 8x8 tools through the whole decoder, which
/// each stage's own tests cannot see: `cabac_i_qp1` is CABAC intra with
/// levels to the escape, `high8_cabac_64x48` CABAC with the 8x8 transform
/// in P pictures (one category-7 block a transform, where CAVLC sends
/// four), `i8_cavlc_128x96` Intra_8x8 from CAVLC's four interleaved
/// blocks, `high8_cip_48x32` the 8x8 transform in inter macroblocks under
/// constrained intra prediction.
///
/// This test used to assert that `cabac_i_qp1` was refused with
/// `status[0]` and no frame, which was true while `h264_parse` had no
/// CABAC. Would catch: the parser's CABAC tokens and `h264_recon`'s
/// reading of them disagreeing, in either block form, and either tool
/// breaking the picture buffer's bookkeeping. Would not catch: anything
/// with weighted prediction, which every libx264 Main or High stream at
/// its defaults has (the next tests), nor B slices.
#[test]
fn dec_decodes_cabac_and_the_8x8_transform() {
    let design = design(&[], &[]);
    for name in [
        "cabac_i_qp1",
        "high8_cabac_64x48",
        "i8_cavlc_128x96",
        "high8_cip_48x32",
    ] {
        match check_stream(&design, name, STEADY) {
            Ok(d) => {
                report(name, &d);
                assert_eq!(d.status, 0, "{name}: status {:#04x}", d.status);
            }
            Err(e) => panic!("{e}"),
        }
    }
}

/// The streams of the corpus whose P slices carry a `pred_weight_table`:
/// what libx264 writes from Main profile up unless told `weightp=0`.
/// `cabac_wide_272x32` is not among them: its PPS sets weighted_pred_flag
/// and its one P slice sends no weight, so it decoded before there were
/// any.
const WEIGHTED: [&str; 8] = [
    "weightp_64x48",
    "cabac_p_64x48",
    "cabac_aq_64x48",
    "cabac_idc1_64x48",
    "cabac_idc2_64x48",
    "cabac_slices_64x48",
    "high_cavlc_64x48",
    "high_p8x8_64x48",
];

fn weighted(names: &[&str]) {
    let design = design(&[], &[]);
    for name in names {
        match check_stream(&design, name, STEADY) {
            Ok(d) => {
                report(name, &d);
                assert_eq!(d.status, 0, "{name}: status {:#04x}", d.status);
            }
            Err(e) => panic!("{e}"),
        }
    }
}

/// Explicit weighted prediction of P slices (8.4.2.3.2) through the whole
/// decoder: the parser's `PWT_DENOM` and `PWT` tokens, `h264_inter`
/// applying them, `h264_dpb` no longer flagging the slice. Every frame
/// against ffmpeg's, and `status` 0.
///
/// `weightp_64x48` is a fade encoded with `weightp=2`: 25 weights over
/// seven P pictures, logWD 0, 3, 5 and 6 for luma and 0, 5 and 6 for
/// chroma, offsets down to -128, in both chroma planes. `cabac_p_64x48`
/// is libx264's defaults, whose list 0 names one picture twice — once
/// as it is and once with weight 1, offset -1 under logWD 0 — and has
/// logWD 4 for luma and 7 for chroma.
///
/// **This test was `dec_flags_weighted_prediction_it_does_not_apply`**,
/// and asserted that `cabac_p_64x48` raised `status[7]`, with nothing
/// about its pictures, which were wrong from the first P picture on.
/// That was true until `h264_inter` applied the weights (2 December
/// 2026); `status[7]` now means a B slice and nothing else.
///
/// Would catch: the weights not applied or applied to the wrong
/// component or reference index, the rounding or the clip wrong for the
/// logWDs and offsets above, the two names of one picture merged into one
/// partition, and the table of one slice used for another's macroblocks
/// (the two `fault_*` tests below are the first and the third, tried).
/// Would not catch: a negative weight, logWD 1 or 2, a weight above 117
/// — libx264 wrote none here, and `tests/ip_h264_inter.rs` has them
/// only against a model by the same hand — nor weighted bi-prediction,
/// explicit or implicit, which B slices need and nothing here does.
#[test]
fn dec_applies_explicit_weighted_prediction() {
    weighted(&["weightp_64x48", "cabac_p_64x48"]);
}

/// All eight streams of the corpus with weighted P slices: CABAC and
/// CAVLC, the 8x8 transform, three slices a picture, cabac_init_idc 1 and
/// 2, mb_qp_delta. Ignored because it is minutes of simulation, not
/// because it fails: it was run on 2 December 2026 and every frame of
/// every one matched ffmpeg's, 40 pictures.
#[test]
#[ignore = "minutes of simulation"]
fn dec_decodes_every_weighted_stream() {
    weighted(&WEIGHTED);
}

/// `PWT` tokens ignored, which is the decoder as it was before weighted
/// prediction: the fade must come out wrong.
#[test]
fn fault_weights_not_applied() {
    fault(
        "the weights ignored",
        "weightp_64x48",
        (
            "h264_inter.v",
            "T_PWT: if (pwt_take) begin",
            "T_PWT: if (1'b0) begin",
        ),
    );
}

/// The reference index left out of what `h264_inter` keeps of a block, so
/// that two indices naming one picture share a partition and a weight:
/// libx264's default list, in `cabac_p_64x48`.
#[test]
fn fault_weight_by_picture_not_by_ref_idx() {
    fault(
        "one weight for both names of a picture",
        "cabac_p_64x48",
        (
            "h264_inter.v",
            "{c_wp ? tok[16:13] : 4'd0, rmap_sh[FB-1:0]",
            "{4'd0, rmap_sh[FB-1:0]",
        ),
    );
}

/// Scaling matrices through the whole decoder: `h264_parse` keeping the
/// lists and sending each picture's as `SCL` tokens, `h264_recon`
/// dequantising with them. Every frame against ffmpeg's, and `status` 0.
///
/// `cqm_p_64x48` is libx264's `cqm=jvt`: the default lists of Tables 7-3
/// and 7-4, sent in the PPS, over a picture of Intra_16x16 macroblocks,
/// then Intra_8x8 and inter macroblocks of both transforms, with weighted
/// prediction. `craft_scl` is that stream's first three pictures four
/// times, under parameter sets `tools/h264_craft.py` writes: lists in the
/// SPS alone, in the SPS and the PPS, in the PPS alone — between them
/// every row of Table 7-2 under both fall-back rules, the default-list
/// flag, lists that end early — and then none at all.
///
/// Would catch: a list resolved from the wrong place, a weight at the
/// wrong position of a block or in the wrong list for its component and
/// prediction, the DC paths of Intra_16x16 and chroma left at 16, and
/// the weights of one picture surviving into a picture with none (the
/// three `fault_*` tests below are those, tried). Would not catch:
/// lists under parameter set ids other than 0; matrices changing between
/// two pictures of one IDR period, which no stream here does; a weight
/// large enough to take a coefficient past 16 bits, which these lists
/// (6 to 48) do not; or anything in B slices.
#[test]
fn dec_applies_scaling_matrices() {
    weighted(&["cqm_p_64x48", "craft_scl"]);
}

/// `SCL` tokens ignored by `h264_recon`, which is the dequantiser as it
/// was: the stream with the default lists must come out wrong.
#[test]
fn fault_scaling_lists_not_applied() {
    fault(
        "the scaling lists ignored",
        "cqm_p_64x48",
        ("h264_tokin.v", "scl_we <= 1'b1;", "scl_we <= 1'b0;"),
    );
}

/// Fall-back rule B taken as rule A: a PPS's absent list 0, 3, 6 or 7
/// read from the default list where the SPS has one of its own, which
/// `craft_scl`'s second period does.
#[test]
fn fault_scaling_fallback_rule_b_as_rule_a() {
    fault(
        "a PPS's lists falling back past the SPS",
        "craft_scl",
        (
            "h264_parse.v",
            "wire [4:0] e_fall = (a_scal && e_sc == 2'd1) ? {SRC_SPS, el_q} : {SRC_ROM, el_q};",
            "wire [4:0] e_fall = {SRC_ROM, el_q};",
        ),
    );
}

/// The weights left as the last picture had them when a picture sends
/// none: `craft_scl`'s fourth period is flat after three that are not.
#[test]
fn fault_scaling_lists_outlive_their_picture() {
    fault(
        "a picture's weights kept for the next",
        "craft_scl",
        ("h264_tokin.v", "scl_clr <= 1'b1;", "scl_clr <= 1'b0;"),
    );
}

/// A stream outside the hardware's scope is refused, not decoded wrongly:
/// `craft_scl_far` carries scaling lists in a sequence parameter set with
/// id 5, and lists are kept for ids 0 to 3 (0 to 7 for picture parameter
/// sets). The parser answers every slice with `ERROR`, and `h264_dpb`
/// raises `status[0]` and displays nothing.
///
/// This test asserted the same of `high_cqm_64x48` while every scaling
/// matrix was refused (until 2 December 2026), and of a CABAC stream
/// before that. `high_cqm_64x48` is still not decoded: it has B slices.
#[test]
fn dec_reports_a_stream_it_cannot_decode() {
    let design = design(&[], &[]);
    let d = decode(&design, &stream_bytes("craft_scl_far"), 0, STEADY).expect("runs");
    assert_eq!(
        d.frames.len(),
        0,
        "frames from a stream whose scaling lists are not kept"
    );
    assert_eq!(d.status & 1, 1, "status {:#04x}", d.status);
}

/// B slices through the whole decoder (3 December 2026): the parser's
/// CAVLC B tokens, `h264_mvpred`'s vectors of both lists with spatial
/// direct prediction, `h264_dpb`'s two lists and scale factors,
/// `h264_inter` predicting from both and combining with the implicit
/// weights libx264 writes by default (weighted_bipred_idc 2),
/// `h264_recon`'s boundary strengths over two lists — every frame
/// against ffmpeg's, in ffmpeg's order, and `status` 0.
///
/// `b_cavlc_64x48` is eight pictures, IBBPBBP with one B picture of each
/// pair kept as a reference: 16x16, 16x8 and 8x16 on either list and
/// both, B_8x8. `b_cavlc_skip_64x48` adds B_Skip runs, B_Direct_16x16,
/// direct sub-macroblocks, three references and list modification.
///
/// **Until this test, a B stream stopped the decoder**: `h264_dpb`
/// raised `status[7]` at the first B slice and no picture came out
/// (`b_cavlc_64x48`: no frame, `status` 0x80, by hand on the day
/// `h264_parse` first tokenised one; before that the parser refused the
/// slice and four of the eight frames came out with `status` 0x07).
/// Nothing in this file asserted either: the refusal a test did assert,
/// `dec_reports_a_stream_it_cannot_decode`, is of another stream and
/// still holds. What is still not decoded is asserted below
/// (`dec_flags_temporal_direct_it_does_not_decode`).
///
/// Would catch: what the six `fault_*` tests after it put in, each
/// tried — list 1 built from the wrong side, the second list's
/// prediction left out, the implicit weights replaced by the mean,
/// colZeroFlag ignored, boundary strengths from list 0 alone, a
/// two-list rectangle's first prediction kept out of place — and
/// pictures leaving in decoding order. Would not catch: explicit
/// weights in a B slice, a list 1 of two entries or modified, the
/// sub-macroblock shapes below 8x8 — `craft_b_syntax` has those, with
/// temporal direct pictures this does not decode; a long-term picture
/// in a B slice's list, the exchange of list 1's first two entries, or
/// a co-located block predicted from list 1 alone, which no stream of
/// the corpus has; nor anything of CABAC B slices, which the parser
/// still refuses.
#[test]
fn dec_decodes_b_slices() {
    let design = design(&[], &[]);
    for name in ["b_cavlc_64x48", "b_cavlc_skip_64x48"] {
        match check_stream(&design, name, STEADY) {
            Ok(d) => {
                report(name, &d);
                assert_eq!(d.status, 0, "{name}: status {:#04x}", d.status);
            }
            Err(e) => panic!("{e}"),
        }
    }
}

/// The same two streams with the input, both memory ports and the
/// display stalling at random, a slower memory, and `REORDER` 2, which
/// is what their B pyramids need: pictures leave as soon as two later
/// ones wait, not when the buffer fills.
///
/// Would catch: a handshake between the stages that B slices added —
/// `h264_mvpred` waiting for `h264_dpb`'s lists, `h264_inter` draining
/// before a slice's weights change — that only works when nothing
/// stalls; and a picture bumped before one that precedes it.
#[test]
fn dec_decodes_b_slices_under_back_pressure() {
    let design = design(&[], &[("REORDER", "2")]);
    for name in ["b_cavlc_64x48", "b_cavlc_skip_64x48"] {
        match check_stream(&design, name, STALLING) {
            Ok(d) => {
                report(&format!("{name} (stalling, REORDER 2)"), &d);
                assert_eq!(d.status, 0, "{name}: status {:#04x}", d.status);
            }
            Err(e) => panic!("{e}"),
        }
    }
}

/// `craft_b_direct` (`tools/h264_craft.py`): what the two encoded
/// streams above leave unseparated, with the plain mean of two
/// predictions (weighted_bipred_idc 0). Every frame against ffmpeg's,
/// `status` 0.
///
/// Would catch, each tried by the three `fault_*` tests after it:
/// colZeroFlag taken from the co-located block's list 0 where the block
/// has only list 1 (the co-located picture is a reference B picture
/// predicted from list 1 alone); the exchange of list 1's first two
/// entries left out (its last picture follows all its references);
/// boundary strengths compared list for list only, where one picture
/// is named through list 0 in one macroblock and through list 1 in the
/// next. Would not catch: a long-term picture in either role, or
/// anything of residuals beside these, since the stream has none.
#[test]
fn dec_decodes_b_direct_from_a_b_picture_and_crossed_lists() {
    let design = design(&[], &[]);
    match check_stream(&design, "craft_b_direct", STEADY) {
        Ok(d) => {
            report("craft_b_direct", &d);
            assert_eq!(d.status, 0, "status {:#04x}", d.status);
        }
        Err(e) => panic!("{e}"),
    }
}

/// colZeroFlag from the co-located block's list 0 alone: a block
/// predicted from list 1 only then never counts as still.
#[test]
fn fault_col_zero_flag_from_list_0_alone() {
    fault(
        "colZeroFlag from list 0 alone",
        "craft_b_direct",
        (
            "h264_mvpred.v",
            "wire       cm_cz = cur0_rd[37] ? still(cur1_rd) : still(cur0_rd);",
            "wire       cm_cz = still(cur0_rd);",
        ),
    );
}

/// 8.2.4.2.3's exchange of list 1's first two entries left out.
#[test]
fn fault_list_1_not_exchanged() {
    fault(
        "list 1 left equal to list 0",
        "craft_b_direct",
        ("h264_dpb.v", "if (swap1) begin", "if (1'b0) begin"),
    );
}

/// Boundary strengths compared list for list only: a picture reached
/// through list 0 on one side of an edge and list 1 on the other then
/// counts as two pictures.
#[test]
fn fault_boundary_strength_not_across_lists() {
    fault(
        "boundary strengths list for list only",
        "craft_b_direct",
        (
            "h264_tokin.v",
            "(near(bq_p0, bq_q1) && near(bq_p1, bq_q0));",
            "1'b0;",
        ),
    );
}

/// Temporal direct prediction (8.4.1.2.3) through the whole decoder, 4
/// December 2026: `h264_mvpred` keeps the co-located vectors of the
/// reference pictures decoded last and scales them by `h264_dpb`'s
/// DistScaleFactor. Every frame against ffmpeg's, `status` 0.
///
/// `craft_b_syntax` has two pictures with direct_spatial_mv_pred_flag 0
/// (its other B-slice syntax is the reason it was written; this test
/// was `dec_flags_temporal_direct_it_does_not_decode` until temporal
/// direct was built, and asserted that its frames differed with
/// `status` 0x80). `b_temporal_cavlc_64x48` is libx264's temporal
/// direct over three references, with direct blocks whose co-located
/// reference is not RefPicList0[0], so that MapColToList0 is not the
/// identity, and implicit weights; `b_temporal_pyr_64x48` a B pyramid
/// whose reference B pictures are the co-located pictures of the B
/// pictures beside them, with B_Skip runs; `craft_b_temporal`
/// (`tools/h264_craft.py`) a co-located picture whose blocks are
/// predicted from list 1 alone, so that mvCol is list 1's — which no
/// libx264 stream here has: with that fault in, `b_temporal_pyr_64x48`
/// and `b_pyramid_64x48` both still matched ffmpeg (tried).
///
/// Would catch, each tried by the `fault_temporal_*` tests after it:
/// MapColToList0 taken as 0, mvL1 left zero, the rounding of the
/// scaled vector, the co-located block's list 1 never used, and the
/// vectors of one picture only kept. Would not catch: a long-term
/// reference in either list (no stream here has one in a temporal B
/// slice), direct_8x8_inference_flag 0 (refused with `status[7]`), or
/// a co-located picture older than the two reference pictures decoded
/// last, which `h264_mvpred` does not keep and flags.
#[test]
fn dec_decodes_temporal_direct() {
    let design = design(&[], &[]);
    for name in [
        "craft_b_syntax",
        "craft_b_temporal",
        "b_temporal_cavlc_64x48",
        "b_temporal_pyr_64x48",
    ] {
        match check_stream(&design, name, STEADY) {
            Ok(d) => {
                report(name, &d);
                assert_eq!(d.status, 0, "{name}: status {:#04x}", d.status);
            }
            Err(e) => panic!("{e}"),
        }
    }
}

/// B slices with CABAC through the whole decoder (4 December 2026):
/// `h264_parse`'s CABAC B binarisations and context increments, then
/// everything behind it as for CAVLC. Every frame against ffmpeg's,
/// `status` 0.
///
/// The six libx264 streams with CABAC B slices in the corpus — spatial
/// and temporal direct, a B pyramid with implicit weights, the High
/// profile's 8x8 transform with and without scaling matrices, and
/// `high_mix_128x96`, everything at once — and `craft_cabac_b`, what
/// libx264 leaves out: sub_mb_types 4 to 12, ref_idx_l1 1, Intra_4x4
/// and I_PCM in B slices. Two of them here, in the gate:
/// `craft_cabac_b`, and `b_pyramid_64x48` (direct prediction chosen a
/// slice at a time, a reference B picture, implicit weights); all seven
/// in `dec_decodes_every_cabac_b_stream` (ignored: ten minutes here).
///
/// Would catch: anything of the parser's CABAC B decoding that changes
/// a token, which loses step with the arithmetic decoder and changes
/// every macroblock after it (`tests/ip_h264_parse.rs` holds the same
/// streams to the model token for token, and says which faults were
/// tried there). Would not catch: what the streams lack — the summary
/// of each is printed.
#[test]
fn dec_decodes_cabac_b_slices() {
    cabac_b(&["craft_cabac_b", "b_pyramid_64x48"]);
}

/// Every stream of the corpus with CABAC B slices, seven. Ignored
/// because it is minutes of simulation, not because it fails.
#[test]
#[ignore = "minutes of simulation"]
fn dec_decodes_every_cabac_b_stream() {
    cabac_b(&CABAC_B);
}

fn cabac_b(names: &[&str]) {
    let design = design(&[], &[]);
    let mut failed = Vec::new();
    for &name in names {
        match check_stream(&design, name, STEADY) {
            Ok(d) => {
                report(name, &d);
                if d.status != 0 {
                    failed.push(format!("{name}: status {:#04x}", d.status));
                }
            }
            Err(e) => failed.push(e),
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}

/// The streams of the corpus with CABAC B slices.
const CABAC_B: [&str; 7] = [
    "craft_cabac_b",
    "b_spatial_64x48",
    "b_temporal_64x48",
    "b_pyramid_64x48",
    "high_8x8_64x48",
    "high_cqm_64x48",
    "high_mix_128x96",
];

/// MapColToList0 as the identity's first entry: a direct block whose
/// co-located block referred to another picture predicts from
/// RefPicList0[0].
#[test]
fn fault_temporal_col_reference_as_index_0() {
    fault(
        "MapColToList0 taken as 0",
        "b_temporal_cavlc_64x48",
        (
            "h264_mvpred.v",
            "wire [3:0]  t_find = lowest16(t_hit);",
            "wire [3:0]  t_find = 4'd0;",
        ),
    );
}

/// mvL1 = mvL0 - mvCol (8-196) left out: list 1's vector zero.
#[test]
fn fault_temporal_list_1_vector_zero() {
    fault(
        "mvL1 left zero",
        "b_temporal_cavlc_64x48",
        (
            "h264_mvpred.v",
            "4'd4: d_mv1 <= t_plain ? 32'd0 :",
            "4'd4: d_mv1 <= 1'b1 ? 32'd0 :",
        ),
    );
}

/// (DistScaleFactor * mvCol + 128) >> 8 without its rounding term.
#[test]
fn fault_temporal_scaled_vector_unrounded() {
    fault(
        "the scaled vector unrounded",
        "b_temporal_cavlc_64x48",
        (
            "h264_mvpred.v",
            "wire signed [24:0] t_px_r = t_px + 25'sd128;",
            "wire signed [24:0] t_px_r = t_px;",
        ),
    );
}

/// The co-located block's motion always from list 0, so that a block
/// predicted from list 1 alone counts as intra.
#[test]
fn fault_temporal_col_block_list_0_alone() {
    fault(
        "the co-located block's list 1 ignored",
        "craft_b_temporal",
        (
            "h264_mvpred.v",
            "wire        ce_l1   = cur0_rd[37];",
            "wire        ce_l1   = 1'b0;",
        ),
    );
}

/// One picture's vectors kept: every reference picture overwrites the
/// last one's, and a B picture whose co-located picture is not the
/// reference decoded last reads another picture's vectors.
#[test]
fn fault_temporal_one_picture_kept() {
    fault(
        "one picture's vectors kept",
        "b_temporal_pyr_64x48",
        (
            "h264_mvpred.v",
            "ms_nxt <= ms_nxt + 1'b1;",
            "ms_nxt <= ms_nxt;",
        ),
    );
}

/// List 1 started, like list 0, with the pictures before the current
/// one: a B picture between two references then predicts from the
/// earlier one twice.
#[test]
fn fault_list_1_built_as_list_0() {
    fault(
        "list 1 in list 0's order",
        "b_cavlc_64x48",
        ("h264_dpb.v", "lmode    <= M_ASC;", "lmode    <= M_DESC;"),
    );
}

/// A block with a vector in each list predicted from one only.
#[test]
fn fault_second_list_not_predicted() {
    fault(
        "bi-prediction from one list",
        "b_cavlc_64x48",
        (
            "h264_inter.v",
            "wire          g_two = g_u0 && g_u1;",
            "wire          g_two = 1'b0;",
        ),
    );
}

/// weighted_bipred_idc 2 taken as 0: the rounded mean in place of the
/// implicit weights, which differ from it wherever a B picture is not
/// midway between its references.
#[test]
fn fault_implicit_weights_as_the_mean() {
    fault(
        "implicit weights ignored",
        "b_cavlc_64x48",
        (
            "h264_inter.v",
            "end else if (c_imp) begin",
            "end else if (1'b0) begin",
        ),
    );
}

/// Spatial direct prediction without colZeroFlag: a still background
/// behind moving neighbours takes their vector.
#[test]
fn fault_col_zero_flag_ignored() {
    fault(
        "colZeroFlag ignored",
        "b_cavlc_skip_64x48",
        (
            "h264_mvpred.v",
            "wire        dw_colz = col_short && cz_q[dw_q];",
            "wire        dw_colz = 1'b0;",
        ),
    );
}

/// Boundary strengths from list 0 alone, as they were before B slices.
#[test]
fn fault_boundary_strength_from_list_0_alone() {
    fault(
        "boundary strengths without list 1",
        "b_cavlc_64x48",
        (
            "h264_tokin.v",
            "wire        s_same = (near(bq_p0, bq_q0) && near(bq_p1, bq_q1)) ||",
            "wire        s_same = near(bq_p0, bq_q0) || 1'b0 &&",
        ),
    );
}

/// The first prediction of a two-list rectangle kept a sample out of
/// place in the scratch buffer, so that the second combines with the
/// wrong sample of it.
#[test]
fn fault_first_prediction_kept_out_of_place() {
    fault(
        "list 0's prediction kept a sample out of place",
        "b_cavlc_64x48",
        (
            "h264_inter.v",
            "if (w_sc && w_l[0]) sc0[w_a[6:0]] <= w_d[7:0];",
            "if (w_sc && w_l[0]) sc0[w_a[6:0]] <= w_d[15:8];",
        ),
    );
}

// ---------------------------------------------------------------------------
// Builds without some tools
// ---------------------------------------------------------------------------

/// The Constrained Baseline build: every tool a build may leave out, left
/// out, and one picture parameter set id kept
/// (`ip/video/h264_dec/README.md`, "Builds without some tools").
const BASELINE_BUILD: [(&str, &str); 7] = [
    ("EN_CABAC", "0"),
    ("EN_B", "0"),
    ("EN_8X8", "0"),
    ("EN_WP", "0"),
    ("EN_SCALING", "0"),
    ("EN_POC1", "0"),
    ("PPS_IDS", "1"),
];

/// The streams of the corpus whose SPS has pic_order_cnt_type 1, which
/// the Constrained Baseline build refuses (`EN_POC1` 0).
const POC_TYPE_1: [&str; 2] = ["craft_mmco_poc1", "craft_poc1_reorder"];

/// `h264_parse`'s `ERROR` code for a slice that needs a tool the build
/// left out, and the bit of its detail for each tool.
const E_FEATURE: u32 = 7;
const NEED_CABAC: u32 = 1;
const NEED_B: u32 = 2;
const NEED_8X8: u32 = 4;
const NEED_WP: u32 = 8;
const NEED_SCALING: u32 = 16;
const NEED_POC1: u32 = 32;
/// Not a tool: a slice naming a picture parameter set id at or above
/// `PPS_IDS`, which the parser has no store for.
const NEED_PPS_ID: u32 = 64;

/// `status[5]`: a slice was refused for a tool the build left out.
const STATUS_REFUSED: u64 = 0x20;

/// Feeds `name` to a build that cannot decode all of it, and checks that
/// it is refused and nothing is decoded wrongly: exactly one `ERROR`
/// token, code `E_FEATURE` with `need` as its detail (the tools the
/// first slice it cannot decode needs and the build lacks), `status[5]`
/// and `status[0]` raised, fewer frames than ffmpeg shows, and every
/// frame that is shown one of ffmpeg's, in ffmpeg's order. The parser
/// drops everything after the refusal, so a second `ERROR` would mean it
/// went on.
fn check_refused(design: &Design, name: &str, need: u32) -> Result<Decoded, String> {
    check_refused_bytes(design, name, &stream_bytes(name), &reference(name), need)
}

/// `check_refused` for bytes that are not a stream of the corpus, with
/// the frames ffmpeg shows for them.
fn check_refused_bytes(
    design: &Design,
    name: &str,
    stream: &[u8],
    want: &[String],
    need: u32,
) -> Result<Decoded, String> {
    let drive = Drive {
        quiet_ends: true,
        ..STEADY
    };
    let d = decode(design, stream, want.len(), drive).map_err(|e| format!("{name}: {e}"))?;
    let expected = (E_FEATURE << 16) | need;
    if d.errors != [expected] {
        return Err(format!(
            "{name}: ERROR tokens {:x?}, where one, {expected:#08x}, was expected \
             (status {:#04x}, {} of {} frames)",
            d.errors,
            d.status,
            d.frames.len(),
            want.len()
        ));
    }
    if d.status & (STATUS_REFUSED | 1) != STATUS_REFUSED | 1 {
        return Err(format!(
            "{name}: status {:#04x}, without bits 5 and 0",
            d.status
        ));
    }
    if d.frames.len() >= want.len() {
        return Err(format!(
            "{name}: all {} frames shown from a stream that was refused",
            d.frames.len()
        ));
    }
    let mut at = 0;
    for (k, f) in d.frames.iter().enumerate() {
        match want[at..].iter().position(|w| w == f) {
            Some(p) => at += p + 1,
            None => {
                return Err(format!(
                    "{name}: frame {k} shown is none of ffmpeg's from its frame {at} on"
                ));
            }
        }
    }
    Ok(d)
}

/// The Constrained Baseline build decodes the quick streams as the full
/// build does: every frame against ffmpeg's, in output order, `status` 0.
///
/// Would catch: a tool's gating that takes away logic CAVLC I and P
/// slices use — a `generate` block or a constant that removes more than
/// its tool, such as list 0's motion along with list 1's, the 4x4
/// transform along with the 8x8, or the flat weights along with the
/// matrices. Would not catch what these five streams do not use; the
/// ignored `baseline_build_decodes_every_baseline_stream` is the whole
/// corpus's share.
#[test]
fn baseline_build_decodes_streams_end_to_end() {
    let design = design(&[], &BASELINE_BUILD);
    for name in QUICK {
        match check_stream(&design, name, STEADY) {
            Ok(d) => {
                report(name, &d);
                assert_eq!(d.status, 0, "{name}: status {:#04x}", d.status);
                assert!(d.errors.is_empty(), "{name}: ERROR tokens {:x?}", d.errors);
            }
            Err(e) => panic!("{e}"),
        }
    }
}

/// Every stream of the corpus that needs none of the tools the build
/// leaves out — the 28 of `BASELINE` whose pic_order_cnt_type is 0 or 2,
/// and in the portrait layout `tall_32x1280` and `wide_720x32` — on the
/// Constrained Baseline build, every frame against ffmpeg's. The two
/// streams of type 1 (`POC_TYPE_1`) are refused, and
/// `baseline_build_refuses_what_it_left_out` checks that. Ignored because
/// it is minutes of simulation, not because it fails.
#[test]
#[ignore = "minutes of simulation"]
fn baseline_build_decodes_every_baseline_stream() {
    let landscape = design(&[], &BASELINE_BUILD);
    let mut params = BASELINE_BUILD.to_vec();
    params.extend([("TW", "23"), ("TH", "40")]);
    let portrait = design(&[], &params);
    let tall = Drive {
        layout: PORTRAIT,
        ..STEADY
    };
    let mut runs: Vec<(&str, &Design, Drive)> = BASELINE
        .iter()
        .filter(|n| !POC_TYPE_1.contains(n))
        .map(|n| (*n, &landscape, STEADY))
        .collect();
    runs.push(("tall_32x1280", &portrait, tall));
    runs.push(("wide_720x32", &portrait, tall));
    let results = jobs::map(&runs, |(name, design, drive)| {
        check_stream(design, name, *drive).and_then(|d| {
            if d.status != 0 || !d.errors.is_empty() {
                Err(format!(
                    "{name}: status {:#04x}, ERROR tokens {:x?}",
                    d.status, d.errors
                ))
            } else {
                Ok(((*name).to_owned(), d))
            }
        })
    });
    let mut failed = Vec::new();
    let mut frames = 0;
    for r in results {
        match r {
            Ok((name, d)) => {
                frames += d.frames.len();
                report(&name, &d);
            }
            Err(e) => {
                println!("{e}");
                failed.push(e);
            }
        }
    }
    println!("{} streams, {frames} frames", runs.len() - failed.len());
    assert!(
        failed.is_empty(),
        "{} streams differ:\n{}",
        failed.len(),
        failed.join("\n")
    );
}

/// The streams the Constrained Baseline build is given that it cannot
/// decode, and the detail its refusal must carry: the tools the first
/// slice it cannot decode needs. Between them, every one of the six.
const BASELINE_REFUSED: [(&str, u32); 7] = [
    ("cabac_i_qp1", NEED_CABAC),
    ("craft_b_direct", NEED_B),
    ("i8_48x32_modes", NEED_8X8),
    // Its first P slice, behind a CAVLC I slice it decodes.
    ("b_cavlc_64x48", NEED_WP),
    ("craft_scl", NEED_CABAC | NEED_8X8 | NEED_SCALING),
    // pic_order_cnt_type 1: Baseline syntax otherwise, so these two were
    // in the build's corpus until 10 December 2026.
    ("craft_mmco_poc1", NEED_POC1),
    ("craft_poc1_reorder", NEED_POC1),
];

/// The Constrained Baseline build refuses a slice that needs a tool it
/// left out — CABAC, a B slice, the 8x8 transform, explicit weighted
/// prediction, scaling matrices, pic_order_cnt_type 1 — with `ERROR` 7
/// naming the tools and
/// `status[5]`, and decodes nothing after it; the pictures it did show
/// before are ffmpeg's.
///
/// Would catch: a build that decodes such a slice instead of refusing it
/// (`fault_baseline_build_parses_cabac_as_cavlc` and
/// `fault_baseline_build_takes_a_b_slice_for_another` plant two), a
/// refusal without `status[5]` (`fault_refusal_without_its_status_bit`),
/// the wrong tool named, and a parser that goes on after refusing. Would
/// not catch a tool used only in a slice after the first refused one —
/// nothing is parsed after it — nor a slice a stream marks as needing
/// nothing that in fact uses a tool, which the syntax does not allow.
#[test]
fn baseline_build_refuses_what_it_left_out() {
    let design = design(&[], &BASELINE_BUILD);
    for (name, need) in BASELINE_REFUSED {
        match check_refused(&design, name, need) {
            Ok(d) => println!(
                "{name}: refused, ERROR {:06x}, status {:#04x}, {} of {} frames shown before",
                d.errors[0],
                d.status,
                d.frames.len(),
                reference(name).len()
            ),
            Err(e) => panic!("{e}"),
        }
    }
}

/// Each tool left out alone: the build refuses a stream that needs it,
/// naming that tool and no other, and still decodes, every frame against
/// ffmpeg's, a stream that needs only the tools it kept.
///
/// | build | refused, and its detail | decoded whole |
/// |---|---|---|
/// | `EN_CABAC` 0 | `cabac_i_qp1`: CABAC | `i8_48x32_modes` (CAVLC, 8x8) |
/// | `EN_B` 0 | `craft_b_direct`: B, at its third slice | `weightp_64x48` (CABAC, weights) |
/// | `EN_8X8` 0 | `i8_48x32_modes`: 8x8 | `craft_b_direct` (CAVLC B slices) |
/// | `EN_WP` 0 | `weightp_64x48`: weights, at its first P slice | `high8_cabac_64x48` (CABAC, 8x8) |
/// | `EN_SCALING` 0 | `craft_scl`: scaling | `high8_cabac_64x48` |
/// | `EN_POC1` 0 | `craft_poc1_reorder`: pic_order_cnt_type 1 | `craft_b_temporal` (CAVLC B, temporal direct, type 0) |
///
/// Would catch: one tool's parameter removing another's logic, or the
/// parser naming the wrong tool. Would not catch a pair of tools that
/// interfere only when both are left out; the Constrained Baseline build
/// has its own two tests.
#[test]
fn one_tool_builds_refuse_only_what_they_lack() {
    let cases: [(&str, &str, u32, &str); 6] = [
        ("EN_CABAC", "cabac_i_qp1", NEED_CABAC, "i8_48x32_modes"),
        ("EN_B", "craft_b_direct", NEED_B, "weightp_64x48"),
        ("EN_8X8", "i8_48x32_modes", NEED_8X8, "craft_b_direct"),
        ("EN_WP", "weightp_64x48", NEED_WP, "high8_cabac_64x48"),
        ("EN_SCALING", "craft_scl", NEED_SCALING, "high8_cabac_64x48"),
        (
            "EN_POC1",
            "craft_poc1_reorder",
            NEED_POC1,
            "craft_b_temporal",
        ),
    ];
    let results = jobs::map(&cases, |(param, refused, need, decoded)| {
        let design = design(&[], &[(*param, "0")]);
        let r = check_refused(&design, refused, *need).map(|d| d.frames.len());
        let k = check_stream(&design, decoded, STEADY).and_then(|d| {
            if d.status == 0 {
                Ok(d.frames.len())
            } else {
                Err(format!("{decoded}: status {:#04x}", d.status))
            }
        });
        (format!("{param} 0"), r, k)
    });
    let mut failed = Vec::new();
    for (build, r, k) in results {
        match (r, k) {
            (Ok(shown), Ok(frames)) => println!(
                "{build}: refused with {shown} frames shown before; decoded {frames} frames"
            ),
            (r, k) => failed.push(format!("{build}: {r:?} / {k:?}")),
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}

/// A refusal check that a build passes when it is planted with `patch`.
fn refusal_fault(what: &str, name: &str, need: u32, patch: Patch<'_>) {
    let design = design(&[patch], &BASELINE_BUILD);
    match check_refused(&design, name, need) {
        Ok(_) => panic!("the refusal check passes with {what}"),
        Err(e) => println!("with {what}: {e}"),
    }
}

/// The parser's check for CABAC taken out: the Constrained Baseline
/// build, whose CABAC decoder is not there, reads a CABAC slice's data
/// as CAVLC — decoding instead of refusing.
#[test]
fn fault_baseline_build_parses_cabac_as_cavlc() {
    refusal_fault(
        "no check for CABAC",
        "cabac_i_qp1",
        NEED_CABAC,
        ("h264_parse.v", "(EN_CABAC == 0) && ap_cabac_r", "1'b0"),
    );
}

/// The parser's check for B slices taken out: a B slice, to a build that
/// has none, is neither P nor B, and its macroblocks are read as an I
/// slice's.
#[test]
fn fault_baseline_build_takes_a_b_slice_for_another() {
    refusal_fault(
        "no check for B slices",
        "craft_b_direct",
        NEED_B,
        ("h264_parse.v", "(EN_B == 0) && (stype_q == 3'd1),", "1'b0,"),
    );
}

/// The parser's check for pic_order_cnt_type 1 taken out: a build whose
/// `h264_dpb` has no type-1 order count works the stream's out as type
/// 2's, and shows its pictures in decoding order.
#[test]
fn fault_baseline_build_takes_poc_type_1_for_type_2() {
    refusal_fault(
        "no check for pic_order_cnt_type 1",
        "craft_poc1_reorder",
        NEED_POC1,
        (
            "h264_parse.v",
            "(EN_POC1 == 0) && (sps_rd_q[SPSW-32 -: 2] == 2'd1),",
            "1'b0,",
        ),
    );
}

/// `stream` with every picture parameter set and every slice naming
/// pic_parameter_set_id `id` instead of 0: the PPS's first ue(v) (7.3.2.2)
/// and a slice header's third (7.3.3, after first_mb_in_slice and
/// slice_type), rewritten bit by bit with the rest of the RBSP shifted
/// behind them, its stop bit put back and the emulation prevention
/// bytes of 7.4.1 made again. CAVLC slices only: their data has no
/// alignment for the shift to break.
fn with_pps_id(stream: &[u8], id: u32) -> Vec<u8> {
    fn rbsp(p: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(p.len());
        let mut zeros = 0;
        for &b in p {
            if zeros >= 2 && b == 3 {
                zeros = 0;
                continue;
            }
            out.push(b);
            zeros = if b == 0 { zeros + 1 } else { 0 };
        }
        out
    }
    fn ebsp(r: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(r.len() + 8);
        let mut zeros = 0;
        for &b in r {
            if zeros >= 2 && b <= 3 {
                out.push(3);
                zeros = 0;
            }
            out.push(b);
            zeros = if b == 0 { zeros + 1 } else { 0 };
        }
        out
    }
    let bit = |d: &[u8], i: usize| (d[i / 8] >> (7 - i % 8)) & 1;
    let read_ue = |d: &[u8], at: &mut usize| {
        let mut z = 0;
        while bit(d, *at) == 0 {
            z += 1;
            *at += 1;
        }
        *at += 1;
        let mut v = 0u32;
        for _ in 0..z {
            v = (v << 1) | u32::from(bit(d, *at));
            *at += 1;
        }
        (1u32 << z) - 1 + v
    };
    let ue_bits = |v: u32, out: &mut Vec<u8>| {
        let n = 32 - (v + 1).leading_zeros();
        out.extend(std::iter::repeat_n(0, n as usize - 1));
        for k in (0..n).rev() {
            out.push(u8::try_from(((v + 1) >> k) & 1).expect("a bit"));
        }
    };
    // The NAL units, each with its start code's position.
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= stream.len() {
        if stream[i] == 0 && stream[i + 1] == 0 && stream[i + 2] == 1 {
            starts.push(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    // Everything between the NAL units — start codes, a four-byte one's
    // leading zero, trailing zeros — is copied as it is.
    let mut out = Vec::with_capacity(stream.len() + 64);
    let mut copied = 0;
    for (k, &s) in starts.iter().enumerate() {
        let mut e = starts.get(k + 1).map_or(stream.len(), |&n| n - 3);
        while e > s && stream[e - 1] == 0 {
            e -= 1;
        }
        out.extend_from_slice(&stream[copied..s]);
        copied = e;
        let nal = &stream[s..e];
        let t = nal[0] & 31;
        if t != 1 && t != 5 && t != 8 {
            out.extend_from_slice(nal);
            continue;
        }
        let r = rbsp(&nal[1..]);
        // The last set bit is the stop bit.
        let last = (0..r.len() * 8)
            .rev()
            .find(|&b| bit(&r, b) == 1)
            .expect("a stop bit");
        let mut at = 0;
        let mut bits = Vec::new();
        let skip = if t == 8 { 0 } else { 2 };
        for _ in 0..skip {
            let v = read_ue(&r, &mut at);
            ue_bits(v, &mut bits);
        }
        let old = read_ue(&r, &mut at);
        assert_eq!(old, 0, "the corpus's streams use pic_parameter_set_id 0");
        ue_bits(id, &mut bits);
        bits.extend((at..last).map(|b| bit(&r, b)));
        bits.push(1);
        while bits.len() % 8 != 0 {
            bits.push(0);
        }
        let packed: Vec<u8> = bits
            .chunks(8)
            .map(|c| c.iter().fold(0u8, |a, &b| (a << 1) | b))
            .collect();
        out.push(nal[0]);
        out.extend(ebsp(&packed));
    }
    out.extend_from_slice(&stream[copied..]);
    out
}

/// `PPS_IDS`: a build that keeps one picture parameter set id refuses a
/// slice that names id 1, with `ERROR` 7's detail bit 6 and
/// `status[5]`, and decodes nothing; one that keeps two decodes the same
/// stream, every frame against ffmpeg's decode of the stream before its
/// ids were rewritten (the ids change nothing else). `p_32x32_dump`, I
/// and P pictures, with its ids rewritten by `with_pps_id`; and with ids
/// rewritten to 0, which is the stream itself, the rewriting checked to
/// give back the corpus's bytes.
///
/// Would catch: a PPS above the build's ids stored over another id (it
/// would decode as id 0 instead of being refused), a refusal with the
/// wrong code or no status bit, and the store sized by one id too few
/// for the ids it is given. Would not catch a PPS sent with two ids in
/// one stream, which no stream here has.
#[test]
fn builds_refuse_a_pps_id_they_do_not_keep() {
    let name = "p_32x32_dump";
    let orig = stream_bytes(name);
    let same = with_pps_id(&orig, 0);
    assert!(
        same == orig,
        "rewriting the ids to 0 does not give back the stream"
    );
    let moved = with_pps_id(&orig, 1);
    let want = reference(name);
    let one = design(&[], &BASELINE_BUILD);
    match check_refused_bytes(&one, name, &moved, &want, NEED_PPS_ID) {
        Ok(d) => println!(
            "PPS_IDS 1: id 1 refused, ERROR {:06x}, status {:#04x}",
            d.errors[0], d.status
        ),
        Err(e) => panic!("{e}"),
    }
    let mut params = BASELINE_BUILD.to_vec();
    params.retain(|(k, _)| *k != "PPS_IDS");
    params.push(("PPS_IDS", "2"));
    let two = design(&[], &params);
    match check_bytes(&two, name, &moved, &want, STEADY) {
        Ok(d) => {
            report(name, &d);
            assert_eq!(d.status, 0, "PPS_IDS 2: status {:#04x}", d.status);
            assert!(
                d.errors.is_empty(),
                "PPS_IDS 2: ERROR tokens {:x?}",
                d.errors
            );
        }
        Err(e) => panic!("PPS_IDS 2: {e}"),
    }
}

/// The parser's check of a slice's PPS id against `PPS_IDS` taken out:
/// the PPS with id 1 was dropped as it arrived, so the slice finds no
/// PPS and is reported as naming one never received (`ERROR` 3), not
/// refused.
#[test]
fn fault_pps_id_not_checked() {
    let name = "p_32x32_dump";
    let moved = with_pps_id(&stream_bytes(name), 1);
    let design = design(
        &[(
            "h264_parse.v",
            "else if (uev > PPS_IDS - 1) begin",
            "else if (1'b0) begin",
        )],
        &BASELINE_BUILD,
    );
    match check_refused_bytes(&design, name, &moved, &reference(name), NEED_PPS_ID) {
        Ok(_) => panic!("the refusal check passes with the PPS id not checked"),
        Err(e) => println!("with the PPS id not checked: {e}"),
    }
}

/// `h264_dpb` not raising `status[5]`: the slice is still refused, and
/// nothing a system reads says why.
#[test]
fn fault_refusal_without_its_status_bit() {
    refusal_fault(
        "no status bit",
        "cabac_i_qp1",
        NEED_CABAC,
        (
            "h264_dpb.v",
            "if (data[23:16] == 8'd7) status[5] <= 1'b1;",
            "if (1'b0) status[5] <= 1'b1;",
        ),
    );
}

/// The encoding recipe of `ip/video/h264_dec/README.md`, "Encoding for the
/// Constrained Baseline build": libx264's options, as ffmpeg takes them,
/// for `REF` references, which the build's `NSLOT` must be at least two
/// more than.
fn recipe_args(refs: u32) -> Vec<String> {
    [
        "-c:v",
        "libx264",
        "-profile:v",
        "baseline",
        "-level",
        "3.1",
        "-pix_fmt",
        "yuv420p",
        "-threads",
        "1",
        "-x264-params",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .chain([format!(
        "cabac=0:bframes=0:8x8dct=0:weightp=0:cqm=flat:ref={refs}:keyint=8:slices=2"
    )])
    .collect()
}

/// A stream made with the recipe at test time — a rotating test pattern,
/// 80x48, twelve pictures, three references, two slices a picture, an
/// IDR picture every eight — decoded by the Constrained Baseline build
/// with `NSLOT` 5, every frame against ffmpeg's decode of the same
/// bytes, `status` 0 and no `ERROR`. Skipped, saying so, when there is no
/// ffmpeg or it has no libx264.
///
/// Would catch: an option the recipe leaves to libx264's defaults that
/// makes it use a tool the build refuses (the refusal shows as an
/// `ERROR` and missing frames), a reference count the slots cannot hold
/// (`status[3]`, or a stall), and anything the build gets wrong in what
/// the stream uses. Would not catch a libx264 that behaves differently
/// at another size, rate or content: the stream is small, and the
/// recipe's claim for 720x1280 rests on the options, which are the same,
/// and on the tests of the corpus at full width and height. ffmpeg's
/// decoder is the reference here as everywhere in this file, and its
/// output is recomputed each run, not recorded.
#[test]
fn baseline_build_decodes_the_recipe() {
    use std::process::Command;
    let have = Command::new("ffmpeg")
        .args(["-hide_banner", "-encoders"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .is_some_and(|o| String::from_utf8_lossy(&o.stdout).contains("libx264"));
    if !have {
        println!("skipping: no ffmpeg with libx264");
        return;
    }
    let dir = std::env::temp_dir().join(format!("reticle-h264-recipe-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("a scratch directory");
    let stream = dir.join("recipe.264");
    let (w, h, frames) = (80usize, 48usize, 12usize);
    let made = Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
        ])
        .arg(format!(
            "testsrc2=size={w}x{h}:rate=25,rotate=a=t*2:c=black"
        ))
        .args(["-frames:v", &frames.to_string()])
        .args(recipe_args(3))
        .args(["-f", "h264"])
        .arg(&stream)
        .status()
        .expect("ffmpeg runs");
    assert!(made.success(), "ffmpeg could not encode with the recipe");
    let raw = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-i"])
        .arg(&stream)
        .args(["-f", "rawvideo", "-pix_fmt", "yuv420p", "-"])
        .output()
        .expect("ffmpeg runs");
    assert!(raw.status.success(), "ffmpeg could not decode the stream");
    let size = w * h * 3 / 2;
    assert_eq!(raw.stdout.len(), size * frames, "ffmpeg's frames");
    let want: Vec<String> = raw.stdout.chunks(size).map(md5).collect();
    let bytes = fs::read(&stream).expect("the stream");
    let _ = fs::remove_dir_all(&dir);

    let mut params = BASELINE_BUILD.to_vec();
    params.push(("NSLOT", "5"));
    let design = design(&[], &params);
    match check_bytes(&design, "recipe", &bytes, &want, STEADY) {
        Ok(d) => {
            report("recipe", &d);
            assert_eq!(d.status, 0, "status {:#04x}", d.status);
            assert!(d.errors.is_empty(), "ERROR tokens {:x?}", d.errors);
        }
        Err(e) => panic!("{e}"),
    }
}

/// The size ports' check fails when they are wrong: width and height
/// latched the wrong way round, which a square picture would not show,
/// so a picture of 4 x 3 macroblocks.
#[test]
fn fault_picture_size_ports_swapped() {
    let design = design(
        &[(
            "h264_dec.v",
            "{pic_w_mbs, pic_h_mbs} <= p_tok[23:0];",
            "{pic_h_mbs, pic_w_mbs} <= p_tok[23:0];",
        )],
        &[],
    );
    match check_stream(&design, "intra_64x48_qp38", STEADY) {
        Ok(_) => panic!("the size ports' check passes with width and height swapped"),
        Err(e) => println!("with the size ports swapped: {e}"),
    }
}
