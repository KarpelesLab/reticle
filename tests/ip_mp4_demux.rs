//! `ip/video/mp4_demux`, the MP4 demultiplexer, in simulation.
//!
//! The corpus, `testdata/ip/mp4_demux_corpus.txt`, holds each file in full,
//! what the model in `tools/mp4_demux_model.py` makes of it, and what
//! ffmpeg's own extraction of the same file was. The model was held to
//! ffmpeg when the corpus was written (`tools/mp4_demux_files.py check`);
//! these tests hold the RTL to both, with a reader behind the read port
//! that stalls, and consumers that stall.
//!
//! | Test | What it proves |
//! |------|----------------|
//! | `ffmpegs_files_come_out_as_ffmpeg_extracts_them` | a file with `moov` after `mdat` and one with it before: the video bytes equal `-c copy -bsf:v h264_mp4toannexb`, the audio bytes equal the raw AAC packets, byte for byte, and every sample's presentation time is ffprobe's |
//! | `every_file_matches_the_model` | all seventeen readable files: each sample's order, decode time, composition offset, sync flag, end flag and bytes, the info ports, and the exact read requests |
//! | `refuses_what_it_does_not_take` | all thirty-eight broken files end in `err` with the code the model gives, with the reader owed nothing; so does a reader that raises `rd_err` |
//! | `a_refusal_leaves_nothing_behind` | a file read after a refused one, on the same instance, comes out as if it were the first |
//! | `holds_and_stalls_change_the_order_and_nothing_else` | with video held until the audio is done every audio sample comes first; with every handshake stalled irregularly nothing changes at all |
//! | `a_deliberate_fault_is_caught` | two faults put into the RTL's source, one in the start codes and one in the program, each make the comparisons above fail |
//! | `feeds_the_decoders` | `h264_parse` and `aac_dec` wired to the demultiplexer give the tokens and the PCM they give when fed ffmpeg's extraction directly |
//!
//! What none of this catches is a misreading of ISO/IEC 14496-12 that the
//! model, the RTL and ffmpeg share, or a file laid out in a way the corpus
//! does not have. Nothing here has run on a part.

#![cfg(all(feature = "verilog", feature = "sim"))]

use std::fs;
use std::path::PathBuf;
use std::sync::OnceLock;

use reticle::diag::Diagnostics;
use reticle::ir::Design;
use reticle::logic::Logic;
use reticle::sim::{NetHandle, SimOptions, Simulator};
use reticle::source::SourceMap;
use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};

// ---------------------------------------------------------------------------
// Elaboration and the simulator
// ---------------------------------------------------------------------------

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// A package's sources, in the order its manifest lists them.
fn sources(package: &str) -> Vec<(String, String)> {
    let dir = root().join(package);
    let manifest = fs::read_to_string(dir.join("reticle.ip")).expect("the manifest");
    manifest
        .lines()
        .filter_map(|l| l.strip_prefix("source "))
        .map(|rel| {
            let path = dir.join(rel.trim());
            let text = fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
                .replace("\r\n", "\n");
            (path.display().to_string(), text)
        })
        .collect()
}

fn elaborate_sources(sources: &[(String, String)], top: &str) -> Design {
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let mut files = Vec::new();
    for (path, text) in sources {
        let id = map.add(path.clone(), text).expect("the source fits");
        files.push(parse_source(
            &mut map,
            id,
            Dialect::Verilog2005,
            &mut NoIncludes,
            &mut diags,
        ));
    }
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    let refs: Vec<_> = files.iter().collect();
    let options = ElabOptions::new(Dialect::Verilog2005).with_top(top);
    let design = elaborate(&refs, &options, &mut diags);
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    design.expect("a design")
}

const PACKAGE: &str = "ip/video/mp4_demux";

fn demux_design() -> &'static Design {
    static DESIGN: OnceLock<Design> = OnceLock::new();
    DESIGN.get_or_init(|| elaborate_sources(&sources(PACKAGE), "mp4_demux"))
}

const HALF: u64 = 5;

/// A simulation, a cycle at a time.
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

    /// Lets what was just set propagate, without a clock edge.
    fn settle(&mut self) {
        self.sim.run_for(1);
    }

    /// One rising edge, the inputs held across it.
    fn step(&mut self) {
        self.sim.run_for(HALF);
        self.sim.set(self.clk, Logic::from_bool(true));
        self.sim.run_for(HALF);
        self.sim.set(self.clk, Logic::from_bool(false));
    }
}

fn narrow(v: u64) -> u32 {
    u32::try_from(v).expect("32 bits")
}

fn fnv64(data: &[u8]) -> u64 {
    let mut h: u64 = 0xCBF2_9CE4_8422_2325;
    for b in data {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01B3);
    }
    h
}

// ---------------------------------------------------------------------------
// The corpus
// ---------------------------------------------------------------------------

/// A `track` line: what the info ports must show.
#[derive(Clone, Debug, PartialEq)]
struct Track {
    video: bool,
    timescale: u32,
    edit: u32,
    sfi: u64,
    chan: u64,
    samples: usize,
}

/// A `sample` line.
#[derive(Clone, Debug)]
struct Expected {
    video: bool,
    dts: u32,
    cto: i32,
    sync: bool,
    bytes: usize,
    hash: u64,
}

/// A `packet` line: ffprobe's account of a packet.
#[derive(Clone, Debug)]
struct Packet {
    video: bool,
    size: usize,
    dts: i64,
    pts: i64,
    key: u64,
}

#[derive(Default, Clone)]
struct File {
    name: String,
    data: Vec<u8>,
    error: u64,
    tracks: Vec<Track>,
    samples: Vec<Expected>,
    reads: (usize, u64),
    ffmpeg_v: Vec<u8>,
    ffmpeg_a: Vec<u8>,
    ffhash: Vec<(bool, usize, u64)>,
    packets: Vec<Packet>,
}

fn hex_bytes(text: &str) -> Vec<u8> {
    text.as_bytes()
        .chunks(2)
        .map(|p| u8::from_str_radix(std::str::from_utf8(p).expect("ascii"), 16).expect("hex"))
        .collect()
}

fn corpus() -> &'static [File] {
    static CORPUS: OnceLock<Vec<File>> = OnceLock::new();
    CORPUS.get_or_init(|| {
        let path = root().join("testdata/ip/mp4_demux_corpus.txt");
        let text = fs::read_to_string(&path).expect("the corpus");
        let mut out = Vec::new();
        let mut cur = File::default();
        for line in text.lines() {
            let mut words = line.split_whitespace();
            let Some(key) = words.next() else { continue };
            let rest: Vec<&str> = words.collect();
            let num = |i: usize| -> u64 { rest[i].parse().expect("a number") };
            let int = |i: usize| -> i64 { rest[i].parse().expect("a number") };
            let hash = |i: usize| u64::from_str_radix(rest[i], 16).expect("a hash");
            let size = |i: usize| usize::try_from(num(i)).expect("fits");
            match key {
                "file" => {
                    cur = File {
                        name: rest[0].to_owned(),
                        ..File::default()
                    };
                }
                "data" => {
                    if let Some(hex) = rest.first() {
                        cur.data.extend(hex_bytes(hex));
                    }
                }
                "error" => cur.error = num(0),
                "track" => cur.tracks.push(Track {
                    video: rest[0] == "video",
                    timescale: narrow(num(2)),
                    edit: narrow(num(4)),
                    sfi: num(6),
                    chan: num(8),
                    samples: size(10),
                }),
                "sample" => cur.samples.push(Expected {
                    video: rest[0] == "v",
                    dts: narrow(num(1)),
                    cto: i32::try_from(int(2)).expect("fits"),
                    sync: num(3) == 1,
                    bytes: size(4),
                    hash: hash(5),
                }),
                "reads" => cur.reads = (size(0), hash(1)),
                "ffmpeg" if rest[0] == "v" => cur.ffmpeg_v.extend(hex_bytes(rest[1])),
                "ffmpeg" => cur.ffmpeg_a.extend(hex_bytes(rest[1])),
                "ffhash" => cur.ffhash.push((rest[0] == "v", size(1), hash(2))),
                "packet" => cur.packets.push(Packet {
                    video: rest[0] == "v",
                    size: size(1),
                    dts: int(2),
                    pts: int(3),
                    key: num(4),
                }),
                "end" => out.push(std::mem::take(&mut cur)),
                _ => {}
            }
        }
        out
    })
}

fn file(name: &str) -> &'static File {
    corpus()
        .iter()
        .find(|f| f.name == name)
        .unwrap_or_else(|| panic!("no file {name} in the corpus"))
}

// ---------------------------------------------------------------------------
// The demultiplexer, a reader behind it and two consumers in front
// ---------------------------------------------------------------------------

struct Demux<'d> {
    s: Sim<'d>,
    start: NetHandle,
    cfg_size: NetHandle,
    busy: NetHandle,
    done: NetHandle,
    err: NetHandle,
    err_code: NetHandle,
    rd_req: NetHandle,
    rd_addr: NetHandle,
    rd_len: NetHandle,
    rd_ack: NetHandle,
    rd_data: NetHandle,
    rd_valid: NetHandle,
    rd_ready: NetHandle,
    rd_err: NetHandle,
    info_valid: NetHandle,
    has_video: NetHandle,
    has_audio: NetHandle,
    v_timescale: NetHandle,
    v_edit: NetHandle,
    a_timescale: NetHandle,
    a_edit: NetHandle,
    a_sfi: NetHandle,
    a_chan: NetHandle,
    s_data: NetHandle,
    s_first: NetHandle,
    s_last: NetHandle,
    s_end: NetHandle,
    s_sync: NetHandle,
    s_dts: NetHandle,
    s_cto: NetHandle,
    v_valid: NetHandle,
    v_ready: NetHandle,
    v_hold: NetHandle,
    a_valid: NetHandle,
    a_ready: NetHandle,
    a_hold: NetHandle,
}

/// A sample as it left the demultiplexer.
#[derive(Clone, Debug, PartialEq)]
struct Event {
    video: bool,
    dts: u32,
    cto: i32,
    sync: bool,
    end: bool,
    bytes: Vec<u8>,
}

/// What a run produced.
#[derive(Default, Debug)]
struct Run {
    events: Vec<Event>,
    reads: Vec<(u32, u32)>,
    /// (video, timescale, edit, sfi, chan), as the ports showed at the end.
    info: Vec<Track>,
    error: u64,
    done: bool,
    info_before_first_byte: bool,
    cycles: u64,
}

/// How the surroundings behave: each is asked once a cycle.
struct Drive<'a> {
    ack: &'a dyn Fn(u64) -> bool,
    data: &'a dyn Fn(u64) -> bool,
    v_ready: &'a dyn Fn(u64) -> bool,
    a_ready: &'a dyn Fn(u64) -> bool,
    v_hold: &'a dyn Fn(&Run) -> bool,
    a_hold: &'a dyn Fn(&Run) -> bool,
    /// The request, counted from zero, that the reader answers with `rd_err`.
    fail_read: Option<usize>,
}

fn always(_: u64) -> bool {
    true
}

fn never_held(_: &Run) -> bool {
    false
}

/// Everything ready, every cycle.
fn eager() -> Drive<'static> {
    Drive {
        ack: &always,
        data: &always,
        v_ready: &always,
        a_ready: &always,
        v_hold: &never_held,
        a_hold: &never_held,
        fail_read: None,
    }
}

/// A small generator for irregular stalls: a different pattern for each
/// handshake, the same on every run.
fn irregular(cycle: u64, salt: u64, per_mille: u64) -> bool {
    let mut x = cycle
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
        .wrapping_add(salt.wrapping_mul(0xD1B5_4A32_D192_ED03));
    x ^= x >> 29;
    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^= x >> 32;
    x % 1000 < per_mille
}

impl<'d> Demux<'d> {
    fn new(design: &'d Design) -> Demux<'d> {
        let s = Sim::new(design);
        let mut d = Demux {
            start: s.net("start"),
            cfg_size: s.net("cfg_size"),
            busy: s.net("busy"),
            done: s.net("done"),
            err: s.net("err"),
            err_code: s.net("err_code"),
            rd_req: s.net("rd_req"),
            rd_addr: s.net("rd_addr"),
            rd_len: s.net("rd_len"),
            rd_ack: s.net("rd_ack"),
            rd_data: s.net("rd_data"),
            rd_valid: s.net("rd_valid"),
            rd_ready: s.net("rd_ready"),
            rd_err: s.net("rd_err"),
            info_valid: s.net("info_valid"),
            has_video: s.net("has_video"),
            has_audio: s.net("has_audio"),
            v_timescale: s.net("v_timescale"),
            v_edit: s.net("v_edit"),
            a_timescale: s.net("a_timescale"),
            a_edit: s.net("a_edit"),
            a_sfi: s.net("a_sfi"),
            a_chan: s.net("a_chan"),
            s_data: s.net("s_data"),
            s_first: s.net("s_first"),
            s_last: s.net("s_last"),
            s_end: s.net("s_end"),
            s_sync: s.net("s_sync"),
            s_dts: s.net("s_dts"),
            s_cto: s.net("s_cto"),
            v_valid: s.net("v_valid"),
            v_ready: s.net("v_ready"),
            v_hold: s.net("v_hold"),
            a_valid: s.net("a_valid"),
            a_ready: s.net("a_ready"),
            a_hold: s.net("a_hold"),
            s,
        };
        let rst_n = d.s.net("rst_n");
        for (h, w) in [
            (d.start, 1),
            (d.cfg_size, 32),
            (d.rd_ack, 1),
            (d.rd_data, 8),
            (d.rd_valid, 1),
            (d.rd_err, 1),
            (d.v_ready, 1),
            (d.v_hold, 1),
            (d.a_ready, 1),
            (d.a_hold, 1),
            (rst_n, 1),
        ] {
            d.s.set(h, w, 0);
        }
        d.s.step();
        d.s.step();
        d.s.set(rst_n, 1, 1);
        d.s.step();
        d
    }

    /// Reads `data` as a file from `start` until `busy` falls.
    ///
    /// The reader here is the read port's contract, and it enforces the
    /// demultiplexer's half of it: a request while bytes are still owed, a
    /// request of no bytes and a request past the end of the file each
    /// fail the test where they happen.
    fn run(&mut self, data: &[u8], drive: &Drive<'_>) -> Run {
        let mut out = Run::default();
        // The bytes still owed for the request in hand: (next, end).
        let mut owed: Option<(usize, usize)> = None;
        let mut open: Option<Event> = None;
        let size = u64::try_from(data.len()).expect("fits");
        self.s.set(self.cfg_size, 32, size);
        self.s.set(self.start, 1, 1);
        self.s.step();
        self.s.set(self.start, 1, 0);
        let limit = 200_000 + 400 * size;
        let mut cycle = 0u64;
        loop {
            assert!(
                cycle < limit,
                "no end after {cycle} cycles: {} samples, {} reads",
                out.events.len(),
                out.reads.len()
            );
            let failing = drive.fail_read == Some(out.reads.len());
            let ack = owed.is_none() && (drive.ack)(cycle) && !failing;
            let offer = owed.is_some() && (drive.data)(cycle);
            let v_ready = (drive.v_ready)(cycle);
            let a_ready = (drive.a_ready)(cycle);
            self.s.set(self.rd_ack, 1, u64::from(ack));
            self.s.set(self.rd_valid, 1, u64::from(offer));
            if let Some((next, _)) = owed {
                self.s.set(self.rd_data, 8, u64::from(data[next]));
            }
            self.s.set(self.v_ready, 1, u64::from(v_ready));
            self.s.set(self.a_ready, 1, u64::from(a_ready));
            self.s.set(self.v_hold, 1, u64::from((drive.v_hold)(&out)));
            self.s.set(self.a_hold, 1, u64::from((drive.a_hold)(&out)));
            // A failing reader says so instead of acknowledging.
            self.s
                .set(self.rd_err, 1, u64::from(failing && owed.is_none()));
            self.s.settle();

            if !self.s.high(self.busy) {
                break;
            }
            let req = self.s.high(self.rd_req);
            assert!(!(req && owed.is_some()), "a request with bytes still owed");
            let accepted = req && ack;
            if accepted {
                let addr = self.s.get(self.rd_addr);
                let len = self.s.get(self.rd_len);
                assert!(len > 0, "a request of no bytes at {addr}");
                assert!(
                    addr + len <= size,
                    "a request past the end of the file: {len} bytes at {addr} of {size}"
                );
                out.reads.push((narrow(addr), narrow(len)));
            }
            let took = offer && self.s.high(self.rd_ready);
            let v = self.s.high(self.v_valid);
            let a = self.s.high(self.a_valid);
            assert!(!(v && a), "both streams valid at once");
            if (v && v_ready) || (a && a_ready) {
                if !out.info_before_first_byte && out.events.is_empty() && open.is_none() {
                    out.info_before_first_byte = self.s.high(self.info_valid);
                }
                let dts = narrow(self.s.get(self.s_dts));
                let cto = i32::from_ne_bytes(narrow(self.s.get(self.s_cto)).to_ne_bytes());
                let sync = self.s.high(self.s_sync);
                let first = self.s.high(self.s_first);
                let last = self.s.high(self.s_last);
                assert_eq!(
                    first,
                    open.is_none(),
                    "s_first on byte {} of sample {}",
                    open.as_ref().map_or(0, |e| e.bytes.len()),
                    out.events.len()
                );
                let e = open.get_or_insert(Event {
                    video: v,
                    dts,
                    cto,
                    sync,
                    end: false,
                    bytes: Vec::new(),
                });
                assert_eq!(
                    (e.video, e.dts, e.cto, e.sync),
                    (v, dts, cto, sync),
                    "a sample's fields changed under it"
                );
                e.bytes
                    .push(u8::try_from(self.s.get(self.s_data)).expect("a byte"));
                assert!(last || !self.s.high(self.s_end), "s_end without s_last");
                if last {
                    e.end = self.s.high(self.s_end);
                    out.events.push(open.take().expect("open"));
                }
            }
            self.s.step();
            cycle += 1;
            if accepted {
                let addr = usize::try_from(out.reads.last().expect("one").0).expect("fits");
                let len = usize::try_from(out.reads.last().expect("one").1).expect("fits");
                owed = Some((addr, addr + len));
            }
            if took {
                let (next, end) = owed.expect("owed");
                owed = (next + 1 < end).then_some((next + 1, end));
            }
        }
        self.s.set(self.rd_err, 1, 0);
        out.cycles = cycle;
        out.done = self.s.high(self.done);
        if self.s.high(self.err) {
            out.error = self.s.get(self.err_code);
        }
        assert!(out.done != (out.error != 0), "done and err: one, not both");
        assert!(
            owed.is_none() || drive.fail_read.is_some(),
            "the demultiplexer stopped with bytes of a read still owed to it"
        );
        if out.done {
            assert!(open.is_none(), "done inside a sample");
            if self.s.high(self.has_video) {
                out.info.push(Track {
                    video: true,
                    timescale: narrow(self.s.get(self.v_timescale)),
                    edit: narrow(self.s.get(self.v_edit)),
                    sfi: 0,
                    chan: 0,
                    samples: out.events.iter().filter(|e| e.video).count(),
                });
            }
            if self.s.high(self.has_audio) {
                out.info.push(Track {
                    video: false,
                    timescale: narrow(self.s.get(self.a_timescale)),
                    edit: narrow(self.s.get(self.a_edit)),
                    sfi: self.s.get(self.a_sfi),
                    chan: self.s.get(self.a_chan),
                    samples: out.events.iter().filter(|e| !e.video).count(),
                });
            }
        }
        out
    }
}

fn stream(run: &Run, video: bool) -> Vec<u8> {
    run.events
        .iter()
        .filter(|e| e.video == video)
        .flat_map(|e| e.bytes.iter().copied())
        .collect()
}

/// Holds a run to the model's account of the file. `ordered` also holds
/// the order of the samples across the two tracks and the read requests,
/// which are the model's only when nothing is held.
fn against_model(f: &File, run: &Run, ordered: bool) -> Result<(), String> {
    let name = &f.name;
    if run.error != 0 || !run.done {
        return Err(format!("{name}: stopped with error {}", run.error));
    }
    if run.events.len() != f.samples.len() {
        return Err(format!(
            "{name}: {} samples, the model has {}",
            run.events.len(),
            f.samples.len()
        ));
    }
    for video in [true, false] {
        let got: Vec<&Event> = run.events.iter().filter(|e| e.video == video).collect();
        let want: Vec<&Expected> = f.samples.iter().filter(|e| e.video == video).collect();
        if got.len() != want.len() {
            return Err(format!("{name}: {} samples of a track", got.len()));
        }
        for (i, (g, w)) in got.iter().zip(&want).enumerate() {
            let end = i + 1 == want.len();
            if (g.dts, g.cto, g.sync, g.end, g.bytes.len(), fnv64(&g.bytes))
                != (w.dts, w.cto, w.sync, end, w.bytes, w.hash)
            {
                return Err(format!(
                    "{name}: {} sample {i}: dts {} cto {} sync {} end {} {} bytes; the model: dts {} cto {} sync {} end {end} {} bytes",
                    if video { "video" } else { "audio" },
                    g.dts,
                    g.cto,
                    g.sync,
                    g.end,
                    g.bytes.len(),
                    w.dts,
                    w.cto,
                    w.sync,
                    w.bytes
                ));
            }
        }
    }
    let mut want_info: Vec<Track> = f.tracks.clone();
    want_info.sort_by_key(|t| !t.video);
    if run.info != want_info {
        return Err(format!(
            "{name}: the info ports show {:?}, the model {want_info:?}",
            run.info
        ));
    }
    if !run.info_before_first_byte && !f.samples.is_empty() {
        return Err(format!("{name}: a sample byte before info_valid"));
    }
    if ordered {
        for (i, (g, w)) in run.events.iter().zip(&f.samples).enumerate() {
            if g.video != w.video {
                return Err(format!("{name}: sample {i} is of the other track"));
            }
        }
        let mut trace = Vec::new();
        for (addr, len) in &run.reads {
            trace.extend(addr.to_be_bytes());
            trace.extend(len.to_be_bytes());
        }
        if (run.reads.len(), fnv64(&trace)) != f.reads {
            return Err(format!(
                "{name}: {} read requests, not the model's {}, or not the same ones",
                run.reads.len(),
                f.reads.0
            ));
        }
    }
    Ok(())
}

/// Holds a run to ffmpeg's extraction of the file: the bytes of each
/// stream, and each packet's presentation time and key flag.
fn against_ffmpeg(f: &File, run: &Run) -> Result<(), String> {
    let name = &f.name;
    for (video, want) in [(true, &f.ffmpeg_v), (false, &f.ffmpeg_a)] {
        let got = stream(run, video);
        if !want.is_empty() && got != *want {
            let at = got.iter().zip(want.iter()).position(|(a, b)| a != b);
            return Err(format!(
                "{name}: the {} stream is {} bytes, ffmpeg's {}; first difference at {at:?}",
                if video { "video" } else { "audio" },
                got.len(),
                want.len()
            ));
        }
    }
    for (video, len, hash) in &f.ffhash {
        let got = stream(run, *video);
        if (got.len(), fnv64(&got)) != (*len, *hash) {
            return Err(format!(
                "{name}: a stream of {} bytes is not ffmpeg's {len}",
                got.len()
            ));
        }
    }
    for video in [true, false] {
        let Some(info) = run.info.iter().find(|t| t.video == video) else {
            continue;
        };
        let got: Vec<&Event> = run.events.iter().filter(|e| e.video == video).collect();
        let want: Vec<&Packet> = f.packets.iter().filter(|p| p.video == video).collect();
        if got.len() != want.len() {
            return Err(format!(
                "{name}: {} samples, ffprobe has {}",
                got.len(),
                want.len()
            ));
        }
        // ffprobe moves decode times back by the most negative composition
        // offset (tools/mp4_demux_files.py, check_packets); the file's own
        // are what the demultiplexer gives.
        let shift = got
            .iter()
            .map(|e| -i64::from(e.cto))
            .max()
            .unwrap_or(0)
            .max(0);
        for (i, (g, p)) in got.iter().zip(&want).enumerate() {
            let dts = i64::from(g.dts) - i64::from(info.edit);
            let pts = dts + i64::from(g.cto);
            if pts != p.pts || dts - shift != p.dts {
                return Err(format!(
                    "{name}: sample {i}: dts {dts} pts {pts}, ffprobe's {} and {}",
                    p.dts + shift,
                    p.pts
                ));
            }
            if p.key != 2 && g.sync != (p.key == 1) {
                return Err(format!(
                    "{name}: sample {i}: sync {}, ffprobe's key {}",
                    g.sync, p.key
                ));
            }
            if !video && g.bytes.len() != p.size {
                return Err(format!("{name}: sample {i}: {} bytes", g.bytes.len()));
            }
        }
    }
    Ok(())
}

/// The top-level boxes of a file, in order.
fn top_boxes(data: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos + 8 <= data.len() {
        let size = u32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]);
        out.push(String::from_utf8_lossy(&data[pos + 4..pos + 8]).into_owned());
        let size = match size {
            0 => break,
            1 => usize::try_from(u64::from_be_bytes(
                data[pos + 8..pos + 16].try_into().expect("eight"),
            ))
            .expect("fits"),
            n => usize::try_from(n).expect("fits"),
        };
        pos += size;
    }
    out
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

/// The two files ffmpeg's muxer wrote, one each way round, against
/// ffmpeg's own extraction of them, which the corpus holds byte for byte.
///
/// What this catches: a wrong byte, a missing or extra byte, a start code
/// of the wrong length, parameter sets in the wrong place, a sample in the
/// wrong order within its track, a wrong decode time or composition offset
/// (ffprobe's presentation time is their sum less the edit), a wrong sync
/// flag. What it does not: anything about the order of the two tracks
/// against each other, which ffmpeg does not say and the next test holds
/// to the model; and anything these two files do not contain.
#[test]
fn ffmpegs_files_come_out_as_ffmpeg_extracts_them() {
    let tail = file("ff_tail");
    let head = file("ff_head");
    let boxes = top_boxes(&tail.data);
    let (mdat, moov) = (
        boxes.iter().position(|b| b == "mdat"),
        boxes.iter().position(|b| b == "moov"),
    );
    assert!(
        mdat < moov,
        "ff_tail has its moov after its mdat: {boxes:?}"
    );
    let boxes = top_boxes(&head.data);
    let (mdat, moov) = (
        boxes.iter().position(|b| b == "mdat"),
        boxes.iter().position(|b| b == "moov"),
    );
    assert!(
        moov < mdat,
        "ff_head has its moov before its mdat: {boxes:?}"
    );
    for f in [tail, head] {
        assert!(!f.ffmpeg_v.is_empty() && !f.ffmpeg_a.is_empty());
        let mut d = Demux::new(demux_design());
        let drive = Drive {
            ack: &|c| c % 3 != 0,
            data: &|c| c % 5 != 2,
            v_ready: &|c| c % 4 != 1,
            a_ready: &|c| c % 7 != 3,
            ..eager()
        };
        let run = d.run(&f.data, &drive);
        against_ffmpeg(f, &run).unwrap_or_else(|e| panic!("{e}"));
        println!(
            "{}: {} video and {} audio bytes equal to ffmpeg's, {} samples, {} reads, {} cycles",
            f.name,
            f.ffmpeg_v.len(),
            f.ffmpeg_a.len(),
            run.events.len(),
            run.reads.len(),
            run.cycles
        );
    }
}

/// Every readable file of the corpus against the model: the samples, the
/// info ports, the order across tracks, and the read requests one by one.
///
/// What this catches: any table walked wrongly on these layouts -- `stsc`
/// runs, `co64`, a uniform `stsz`, `ctts` of both versions, an `stss` or
/// none, NAL lengths of one to four bytes, a `moov` at either end, a box
/// to step over -- and any read the model does not make, which is how a
/// table read twice or a byte too far would show. What it does not: a
/// misreading the model shares; `tools/mp4_demux_files.py check` is what
/// stands behind the model, and the corpus records ffmpeg's bytes so this
/// test holds the RTL to those as well.
#[test]
fn every_file_matches_the_model() {
    let mut good = 0;
    for f in corpus().iter().filter(|f| f.error == 0) {
        let mut d = Demux::new(demux_design());
        let run = d.run(&f.data, &eager());
        against_model(f, &run, true).unwrap_or_else(|e| panic!("{e}"));
        against_ffmpeg(f, &run).unwrap_or_else(|e| panic!("{e}"));
        good += 1;
    }
    assert_eq!(good, 17, "the readable files of the corpus");
}

/// Every broken file of the corpus stops with the model's code.
///
/// What this catches: a refusal that hangs (the run has a cycle limit),
/// one that reports the wrong reason, one that asks for bytes past the
/// end of the file (the reader fails the test), and one that leaves the
/// reader with bytes it was asked for and never relieved of. What it does
/// not: a file with two faults, where which is reported is the program's
/// order and the model does not say.
#[test]
fn refuses_what_it_does_not_take() {
    let mut seen = std::collections::BTreeSet::new();
    let mut bad = 0;
    for f in corpus().iter().filter(|f| f.error != 0) {
        let mut d = Demux::new(demux_design());
        let drive = Drive {
            data: &|c| c % 3 != 1,
            ..eager()
        };
        let run = d.run(&f.data, &drive);
        assert_eq!(run.error, f.error, "{}: the wrong refusal", f.name);
        seen.insert(f.error);
        bad += 1;
    }
    assert_eq!(bad, 38, "the broken files of the corpus");
    // Every code but 6, which is the reader's and comes next.
    let want: std::collections::BTreeSet<u64> = (1..=20).filter(|c| *c != 6).collect();
    assert_eq!(seen, want, "the codes the corpus reaches");

    // A reader that fails: at the first request, and at a sample.
    let f = file("mux_len1");
    for at in [0, f.reads.0 - 1] {
        let mut d = Demux::new(demux_design());
        let drive = Drive {
            fail_read: Some(at),
            ..eager()
        };
        let run = d.run(&f.data, &drive);
        assert_eq!(run.error, 6, "rd_err at request {at}");
    }
}

/// A file read after a refused one, and after a finished one, on the same
/// instance without a reset.
///
/// What this catches: state a run leaves behind -- a flag, a page of the
/// register file, the parameter set cache, an engine half way through a
/// NAL unit (the refused file stops inside a sample). What it does not:
/// state that happens to be harmless for the file that follows.
#[test]
fn a_refusal_leaves_nothing_behind() {
    let mut d = Demux::new(demux_design());
    let broken = file("bad_nal_past");
    let run = d.run(&broken.data, &eager());
    assert_eq!(run.error, broken.error);
    for name in ["mux_len1", "mux_tracks", "ff_audio", "mux_sets"] {
        let f = file(name);
        let run = d.run(&f.data, &eager());
        against_model(f, &run, true).unwrap_or_else(|e| panic!("after another file: {e}"));
    }
}

/// The holds, and stalls on all four handshakes.
///
/// What this catches: a hold that is not honoured or that loses a sample,
/// a byte dropped or doubled when a consumer or the reader stalls, a
/// sample field that changes while its last byte waits. What it does not:
/// a stall pattern other than these.
#[test]
fn holds_and_stalls_change_the_order_and_nothing_else() {
    let f = file("ff_tail");
    let audio = f.samples.iter().filter(|s| !s.video).count();

    // Video held until the audio is done: all the audio comes first.
    let mut d = Demux::new(demux_design());
    let hold = move |r: &Run| r.events.iter().filter(|e| !e.video).count() < audio;
    let drive = Drive {
        v_hold: &hold,
        ..eager()
    };
    let run = d.run(&f.data, &drive);
    against_model(f, &run, false).unwrap_or_else(|e| panic!("{e}"));
    against_ffmpeg(f, &run).unwrap_or_else(|e| panic!("{e}"));
    assert!(
        run.events[..audio].iter().all(|e| !e.video),
        "a video sample went out while video was held"
    );

    // And the other way, with the audio held for the first video samples.
    let mut d = Demux::new(demux_design());
    let hold = |r: &Run| r.events.iter().filter(|e| e.video).count() < 3;
    let drive = Drive {
        a_hold: &hold,
        ..eager()
    };
    let run = d.run(&f.data, &drive);
    against_model(f, &run, false).unwrap_or_else(|e| panic!("{e}"));
    assert!(run.events[..3].iter().all(|e| e.video));

    // Everything stalled irregularly: nothing changes, the reads included.
    for f in [f, file("mux_inband"), file("mux_chunks")] {
        let mut d = Demux::new(demux_design());
        let drive = Drive {
            ack: &|c| irregular(c, 1, 400),
            data: &|c| irregular(c, 2, 600),
            v_ready: &|c| irregular(c, 3, 500),
            a_ready: &|c| irregular(c, 4, 300),
            ..eager()
        };
        let run = d.run(&f.data, &drive);
        against_model(f, &run, true).unwrap_or_else(|e| panic!("{e}"));
        against_ffmpeg(f, &run).unwrap_or_else(|e| panic!("{e}"));
    }
}

/// The package's sources with one string replaced, which must occur once.
fn faulty(file_name: &str, from: &str, to: &str) -> Design {
    let mut sources = sources(PACKAGE);
    let (_, text) = sources
        .iter_mut()
        .find(|(path, _)| path.ends_with(file_name))
        .expect("the source");
    assert_eq!(text.matches(from).count(), 1, "`{from}` in {file_name}");
    *text = text.replace(from, to);
    elaborate_sources(&sources, "mp4_demux")
}

/// Two faults, put into the source before it is elaborated, and the
/// comparisons the tests above rest on must each fail.
///
/// The first makes every start code that the rule chooses four bytes
/// long, which is still a valid Annex B stream that a decoder takes: only
/// the comparison with ffmpeg's bytes sees it. **And `ff_tail` does not**:
/// its pictures are one slice each, so its only three-byte start codes
/// are the ones behind the parameter sets, which are a constant and not
/// the rule. The first version of this test used `ff_tail` and the fault
/// passed; `ff_head` was then made with two slices a picture, and the
/// test asserts both halves so that the gap stays written down.
///
/// The second takes out of the program the one instruction that adds a
/// sample's duration to its track's decode time, so that every byte is
/// still right and every decode time is zero. A comparison that passed
/// either would be worth nothing.
#[test]
fn a_deliberate_fault_is_caught() {
    let design = faulty(
        "mp4_demux.v",
        "sc <= (first || is_set) ? 3'd4 : 3'd3;",
        "sc <= 3'd4;",
    );
    let f = file("ff_head");
    let run = Demux::new(&design).run(&f.data, &eager());
    let said = against_ffmpeg(f, &run).expect_err("four-byte start codes passed");
    assert!(said.contains("video stream"), "{said}");
    println!("start codes: {said}");
    let said = against_model(f, &run, true).expect_err("and passed the model");
    println!("start codes: {said}");
    let blind = file("ff_tail");
    let run = Demux::new(&design).run(&blind.data, &eager());
    assert!(
        against_ffmpeg(blind, &run).is_ok(),
        "ff_tail now sees the start code rule: say so above"
    );

    // ADD STTS_D: op 4, word 7 of the track's page.
    let design = faulty("mp4_demux_rom.v", "= 20'h20e00;", "= 20'h00000;");
    let f = file("ff_tail");
    let run = Demux::new(&design).run(&f.data, &eager());
    let said = against_model(f, &run, true).expect_err("decode times that never advance passed");
    assert!(said.contains("dts 0"), "{said}");
    println!("decode time: {said}");
    let said = against_ffmpeg(f, &run).expect_err("ffprobe's times passed too");
    println!("decode time: {said}");
}

// ---------------------------------------------------------------------------
// With the decoders behind it
// ---------------------------------------------------------------------------

/// The demultiplexer with `h264_parse` on its video and `aac_dec` on its
/// audio, wired the way README.md says to wire them.
const PLAYER: &str = "
module mp4_player (
    input  wire        clk,
    input  wire        rst_n,
    input  wire        start,
    input  wire [31:0] cfg_size,
    output wire        busy,
    output wire        err,
    output wire        rd_req,
    output wire [31:0] rd_addr,
    output wire [31:0] rd_len,
    input  wire        rd_ack,
    input  wire [7:0]  rd_data,
    input  wire        rd_valid,
    output wire        rd_ready,
    output wire [31:0] tok,
    output wire        tok_valid,
    input  wire        tok_ready,
    output wire [15:0] out_data,
    output wire        out_last,
    output wire        out_valid,
    input  wire        out_ready,
    output wire        frame_err
);
    wire [7:0] s_data;
    wire       s_last, s_end;
    wire       v_valid, v_ready, a_valid, a_ready;
    wire [3:0] a_sfi;
    wire [1:0] a_chan;

    mp4_demux u_demux (
        .clk(clk), .rst_n(rst_n), .start(start), .cfg_size(cfg_size),
        .busy(busy), .done(), .err(err), .err_code(),
        .rd_req(rd_req), .rd_addr(rd_addr), .rd_len(rd_len), .rd_ack(rd_ack),
        .rd_data(rd_data), .rd_valid(rd_valid), .rd_ready(rd_ready), .rd_err(1'b0),
        .info_valid(), .has_video(), .has_audio(),
        .v_timescale(), .v_edit(), .a_timescale(), .a_edit(),
        .a_sfi(a_sfi), .a_chan(a_chan),
        .s_data(s_data), .s_first(), .s_last(s_last), .s_end(s_end), .s_sync(),
        .s_dts(), .s_cto(),
        .v_valid(v_valid), .v_ready(v_ready), .v_hold(1'b0),
        .a_valid(a_valid), .a_ready(a_ready), .a_hold(1'b0)
    );

    h264_parse u_video (
        .clk(clk), .rst_n(rst_n),
        .in_byte(s_data), .in_valid(v_valid), .in_last(s_end), .in_ready(v_ready),
        .tok(tok), .tok_valid(tok_valid), .tok_ready(tok_ready)
    );

    aac_dec u_audio (
        .clk(clk), .rst_n(rst_n),
        .cfg_raw(1'b1), .cfg_sfi(a_sfi), .cfg_chan(a_chan),
        .in_data(s_data), .in_valid(a_valid), .in_last(s_last), .in_ready(a_ready),
        .out_data(out_data), .out_right(), .out_last(out_last),
        .out_valid(out_valid), .out_ready(out_ready),
        .stat_sfi(), .stat_stereo(), .frame_ok(), .frame_err(frame_err), .err_code()
    );
endmodule
";

/// Resets a design whose reset is `rst_n` with the named inputs at zero.
fn reset(s: &mut Sim<'_>, inputs: &[(&str, u32)]) {
    let rst_n = s.net("rst_n");
    s.set(rst_n, 1, 0);
    for (name, width) in inputs {
        let h = s.net(name);
        s.set(h, *width, 0);
    }
    s.step();
    s.step();
    s.set(rst_n, 1, 1);
    s.step();
}

/// `h264_parse` alone on an Annex B stream: its tokens.
fn tokens_of(stream: &[u8]) -> Vec<u32> {
    let design = elaborate_sources(&sources("ip/video/h264_parse"), "h264_parse");
    let mut s = Sim::new(&design);
    reset(
        &mut s,
        &[
            ("in_byte", 8),
            ("in_valid", 1),
            ("in_last", 1),
            ("tok_ready", 1),
        ],
    );
    let (in_byte, in_valid, in_last, in_ready) = (
        s.net("in_byte"),
        s.net("in_valid"),
        s.net("in_last"),
        s.net("in_ready"),
    );
    let (tok, tok_valid, tok_ready) = (s.net("tok"), s.net("tok_valid"), s.net("tok_ready"));
    s.set(tok_ready, 1, 1);
    let mut out = Vec::new();
    let mut at = 0usize;
    let mut idle = 0;
    while idle < 2000 {
        s.set(in_valid, 1, u64::from(at < stream.len()));
        if at < stream.len() {
            s.set(in_byte, 8, u64::from(stream[at]));
            s.set(in_last, 1, u64::from(at + 1 == stream.len()));
        }
        s.settle();
        let took = at < stream.len() && s.high(in_ready);
        idle += 1;
        if s.high(tok_valid) {
            out.push(narrow(s.get(tok)));
            idle = 0;
        }
        s.step();
        if took {
            at += 1;
            idle = 0;
        }
    }
    out
}

/// `aac_dec` alone, in raw mode, on access units: its frames.
fn pcm_of(units: &[&[u8]], sfi: u64, chan: u64) -> Vec<Vec<u16>> {
    let design = elaborate_sources(&sources("ip/audio/aac_dec"), "aac_dec");
    let mut s = Sim::new(&design);
    reset(
        &mut s,
        &[
            ("cfg_raw", 1),
            ("cfg_sfi", 4),
            ("cfg_chan", 2),
            ("in_data", 8),
            ("in_valid", 1),
            ("in_last", 1),
            ("out_ready", 1),
        ],
    );
    for (name, width, v) in [
        ("cfg_raw", 1, 1),
        ("cfg_sfi", 4, sfi),
        ("cfg_chan", 2, chan),
        ("out_ready", 1, 1),
    ] {
        let h = s.net(name);
        s.set(h, width, v);
    }
    let (in_data, in_valid, in_last, in_ready) = (
        s.net("in_data"),
        s.net("in_valid"),
        s.net("in_last"),
        s.net("in_ready"),
    );
    let (out_data, out_last, out_valid) =
        (s.net("out_data"), s.net("out_last"), s.net("out_valid"));
    let bytes: Vec<(u8, bool)> = units
        .iter()
        .flat_map(|u| u.iter().enumerate().map(|(i, b)| (*b, i + 1 == u.len())))
        .collect();
    let mut frames = Vec::new();
    let mut cur = Vec::new();
    let mut at = 0usize;
    let mut cycles = 0u64;
    while frames.len() < units.len() {
        assert!(
            cycles < 400_000 * 8,
            "aac_dec alone: {} frames",
            frames.len()
        );
        s.set(in_valid, 1, u64::from(at < bytes.len()));
        if at < bytes.len() {
            s.set(in_data, 8, u64::from(bytes[at].0));
            s.set(in_last, 1, u64::from(bytes[at].1));
        }
        s.settle();
        let took = at < bytes.len() && s.high(in_ready);
        if s.high(out_valid) {
            cur.push(u16::try_from(s.get(out_data)).expect("16 bits"));
            if s.high(out_last) {
                frames.push(std::mem::take(&mut cur));
            }
        }
        s.step();
        cycles += 1;
        if took {
            at += 1;
        }
    }
    frames
}

/// The demultiplexer feeding the two decoders it was written for, against
/// the same decoders fed ffmpeg's extraction of the same samples.
///
/// What this catches: an interface that does not fit -- `s_end` as
/// `h264_parse`'s end of stream, `s_last` as `aac_dec`'s end of an access
/// unit, `a_sfi` and `a_chan` as its configuration, the two ready signals
/// as real consumers drive them -- and a byte that differs under that
/// backpressure. What it does not: anything about the decoders, which see
/// the same bytes both ways; and it is one small file.
#[test]
fn feeds_the_decoders() {
    let f = file("mux_short");
    let whole = file("ff_tail");
    let audio = f.samples.iter().filter(|s| !s.video).count();
    // The reference is ffmpeg's extraction of ff_tail, whose first samples
    // these are: every picture, and the first audio packets.
    let mut units: Vec<&[u8]> = Vec::new();
    let mut at = 0usize;
    for p in whole.packets.iter().filter(|p| !p.video).take(audio) {
        units.push(&whole.ffmpeg_a[at..at + p.size]);
        at += p.size;
    }
    let (_, len, hash) = f.ffhash.iter().find(|h| !h.0).expect("audio");
    assert_eq!(
        (at, fnv64(&whole.ffmpeg_a[..at])),
        (*len, *hash),
        "the audio is ff_tail's"
    );
    let (_, len, hash) = f.ffhash.iter().find(|h| h.0).expect("video");
    assert_eq!(
        (whole.ffmpeg_v.len(), fnv64(&whole.ffmpeg_v)),
        (*len, *hash),
        "the video is ff_tail's"
    );
    let info = f.tracks.iter().find(|t| !t.video).expect("audio");
    let want_tokens = tokens_of(&whole.ffmpeg_v);
    let want_pcm = pcm_of(&units, info.sfi, info.chan);
    assert!(want_tokens.len() > 100, "{} tokens", want_tokens.len());

    let mut all = sources(PACKAGE);
    all.extend(sources("ip/video/h264_parse"));
    all.extend(sources("ip/audio/aac_dec"));
    all.push(("mp4_player.v".to_owned(), PLAYER.to_owned()));
    let design = elaborate_sources(&all, "mp4_player");
    let mut s = Sim::new(&design);
    reset(
        &mut s,
        &[
            ("start", 1),
            ("cfg_size", 32),
            ("rd_ack", 1),
            ("rd_data", 8),
            ("rd_valid", 1),
            ("tok_ready", 1),
            ("out_ready", 1),
        ],
    );
    let size = u64::try_from(f.data.len()).expect("fits");
    for (name, width, v) in [
        ("cfg_size", 32, size),
        ("tok_ready", 1, 1),
        ("out_ready", 1, 1),
        ("start", 1, 1),
    ] {
        let h = s.net(name);
        s.set(h, width, v);
    }
    s.step();
    let start = s.net("start");
    s.set(start, 1, 0);
    let (rd_req, rd_addr, rd_len, rd_ack) = (
        s.net("rd_req"),
        s.net("rd_addr"),
        s.net("rd_len"),
        s.net("rd_ack"),
    );
    let (rd_data, rd_valid, rd_ready) = (s.net("rd_data"), s.net("rd_valid"), s.net("rd_ready"));
    let (tok, tok_valid) = (s.net("tok"), s.net("tok_valid"));
    let (out_data, out_last, out_valid) =
        (s.net("out_data"), s.net("out_last"), s.net("out_valid"));
    let (busy, err, frame_err) = (s.net("busy"), s.net("err"), s.net("frame_err"));
    let mut owed: Option<(usize, usize)> = None;
    let mut tokens = Vec::new();
    let mut pcm = Vec::new();
    let mut cur = Vec::new();
    let mut idle = 0;
    let mut cycles = 0u64;
    while idle < 4000 {
        assert!(
            cycles < 400_000 * 8,
            "{} tokens, {} frames",
            tokens.len(),
            pcm.len()
        );
        s.set(rd_ack, 1, u64::from(owed.is_none()));
        s.set(rd_valid, 1, u64::from(owed.is_some()));
        if let Some((next, _)) = owed {
            s.set(rd_data, 8, u64::from(f.data[next]));
        }
        s.settle();
        assert!(!s.high(err), "the demultiplexer refused the file");
        assert!(!s.high(frame_err), "aac_dec refused an access unit");
        let asked = owed.is_none() && s.high(rd_req);
        let took = owed.is_some() && s.high(rd_ready);
        let request = (
            usize::try_from(s.get(rd_addr)).expect("fits"),
            usize::try_from(s.get(rd_len)).expect("fits"),
        );
        idle += 1;
        if s.high(busy) {
            idle = 0;
        }
        if s.high(tok_valid) {
            tokens.push(narrow(s.get(tok)));
            idle = 0;
        }
        if s.high(out_valid) {
            idle = 0;
            cur.push(u16::try_from(s.get(out_data)).expect("16 bits"));
            if s.high(out_last) {
                pcm.push(std::mem::take(&mut cur));
            }
        }
        s.step();
        cycles += 1;
        if asked {
            owed = Some((request.0, request.0 + request.1));
        }
        if took {
            let (next, end) = owed.expect("owed");
            owed = (next + 1 < end).then_some((next + 1, end));
        }
    }
    assert_eq!(tokens.len(), want_tokens.len(), "tokens");
    assert!(
        tokens == want_tokens,
        "h264_parse's tokens differ behind the demultiplexer"
    );
    assert_eq!(pcm.len(), want_pcm.len(), "frames of PCM");
    assert!(
        pcm == want_pcm,
        "aac_dec's samples differ behind the demultiplexer"
    );
    println!(
        "mux_short: {} tokens and {} frames of PCM equal to the decoders' own on ffmpeg's extraction, {cycles} cycles",
        tokens.len(),
        pcm.len()
    );
}
