//! `ip/video/h264_parse`: the front end of the H.264 decoder, simulated.
//!
//! | Test | What it proves |
//! |------|----------------|
//! | `the_vlc_transcription_is_a_set_of_prefix_codes` | every VLC of `testdata/ip/h264_parse_vlc_tables.txt` is prefix-free with the Kraft sum its table's shape implies, and each cbp column is a permutation of 0..47 |
//! | `h264_vlc_decodes_every_code_of_the_tables` | the generated `h264_vlc` decodes every one of those codes, under every padding tried, to the transcribed value and length |
//! | `h264_parse_agrees_with_ffmpeg_on_every_macroblock` | every structural corpus decodes to the macroblock classes and QPY ffmpeg's decoder reports, picture for picture, with no `ERROR` token and the token grammar of docs/h264-decoder.md §1 respected |
//! | `h264_parse_reads_long_exp_golomb_codes_whole` | the values of two 35-bit se(v) codes of the `pcm` corpus, which take the long path (a wrong value consumes the right bits, so the comparison above cannot see one) |
//! | `h264_parse_holds_a_stream_under_backpressure` | the same token stream comes out when the consumer stalls at random and the producer gaps at random |
//! | `h264_parse_reports_truncation_and_survives_corruption` | a slice cut short is one `ERROR` code 6 and costs only its picture; forty single-bit corruptions of slice data never stop the parser or lose the last picture's end |
//! | `h264_parse_matches_the_models_token_dumps` | token for token against `tools/h264_model.py`'s dumps, `testdata/ip/h264_tokens_*.txt`: six CAVLC and eleven CABAC |
//! | `h264_parse_resolves_scaling_lists_as_the_model_does`, `h264_parse_refuses_scaling_lists_it_has_no_room_for` | scaling lists: every fall-back of Table 7-2 against the model's tokens of `craft_scl` (needs python3), and the refusal of a parameter set id lists are not kept for |
//! | `the_default_scaling_lists_are_what_the_generator_writes` | `rtl/h264_scl_rom.v` is `tools/gen_scl.py`'s output from the model's lists (needs python3) |
//! | `h264_parse_decodes_cabac_b_slices_as_the_model_does` | the six committed CABAC streams with B slices, whole, token for token against the model (until 4 December 2026 `h264_parse_decodes_cabac_and_refuses_b_slices`: every B slice one `ERROR` code 4) |
//! | `a_wrong_cabac_context_or_sign_is_caught` | three deliberate faults in `h264_cabac.v` each make the model comparison fail, and says which of them the ffmpeg comparison would also have seen |
//! | `the_cabac_tables_are_what_the_generator_writes` | `rtl/h264_cabac_tables.v` is `tools/gen_cabac.py`'s output from the model's tables (needs python3) |
//! | `the_cabac_token_dumps_are_what_the_model_writes` | each committed CABAC token dump is the model's, regenerated (needs python3) |
//! | `h264_parse_matches_the_model_on_whole_streams` (`#[ignore]`) | every stream of `testdata/ip/h264/` in full against the model run there and then; B and scaling-matrix streams must be refused (needs python3) |
//! | `h264_parse_cycles_per_macroblock` (`#[ignore]`) | prints cycles per macroblock on each corpus and each dump |
//!
//! What the ffmpeg comparison catches and what it does not: ffmpeg prints a
//! class and a QPY per macroblock, so a wrong coefficient value or a wrong
//! intra mode is invisible to it **unless** it changes how many bits are
//! consumed — and in CAVLC nearly every mistake does, because the next
//! syntax element is then read from the wrong place and the stream goes off
//! the rails within a macroblock or two. A wrong level *sign*, a wrong
//! scan position or a wrong resolved intra mode consumes the same bits and
//! is caught only by the model's dumps.
//!
//! CABAC is the same and more so: a wrong context index, a wrong bin or a
//! context state off by one changes the arithmetic decoder's interval, and
//! every bin after it is noise, so the slice ends in an `ERROR` or in
//! classes ffmpeg does not report. What it leaves alone is what is decoded
//! in bypass and changes no later context: a level's or an mvd's sign.
//! `a_wrong_cabac_context_or_sign_is_caught` shows one of each.
#![cfg(all(feature = "verilog", feature = "sim"))]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use reticle::diag::Diagnostics;
use reticle::ip::IpManifest;
use reticle::ir::Design;
use reticle::logic::Logic;
use reticle::sim::NetHandle;
use reticle::sim::compiled::{CompileOptions, CompiledSim};
use reticle::source::SourceMap;
use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf()
}

fn read(rel: &str) -> String {
    fs::read_to_string(root().join(rel))
        .unwrap_or_else(|e| panic!("{rel}: {e}"))
        .replace("\r\n", "\n")
}

const PACKAGE: &str = "ip/video/h264_parse";

/// The package's sources, as its manifest lists them.
fn sources() -> Vec<(String, String)> {
    let path = format!("{PACKAGE}/reticle.ip");
    let text = read(&path);
    let mut map = SourceMap::new();
    let file = map.add(path.clone(), &text).expect("fits");
    let mut diags = Diagnostics::new();
    let ip = IpManifest::parse(&text, file, &mut diags).expect("the manifest parses");
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    ip.sources
        .iter()
        .map(|s| {
            let p = format!("{PACKAGE}/{}", s.path);
            let t = read(&p);
            (p, t)
        })
        .collect()
}

fn design(top: &str) -> Design {
    design_of(top, sources())
}

/// `top` elaborated from `sources`: the package's, or a copy with a fault
/// put in.
fn design_of(top: &str, sources: Vec<(String, String)>) -> Design {
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let mut files = Vec::new();
    for (path, text) in sources {
        let id = map.add(path.clone(), &text).expect("fits");
        files.push(parse_source(
            &mut map,
            id,
            Dialect::Verilog2005,
            &mut NoIncludes,
            &mut diags,
        ));
    }
    assert!(!diags.has_errors(), "parse:\n{}", diags.render(&map));
    let options = ElabOptions::new(Dialect::Verilog2005).with_top(top);
    let refs: Vec<_> = files.iter().collect();
    let design = elaborate(&refs, &options, &mut diags);
    assert!(!diags.has_errors(), "elaborate:\n{}", diags.render(&map));
    design.expect("a design")
}

fn compiled(design: &Design) -> CompiledSim<'_> {
    let options = CompileOptions {
        zero_init: true,
        ..CompileOptions::default()
    };
    CompiledSim::new(design, options).unwrap_or_else(|why| {
        let lines: Vec<String> = why.iter().map(|w| format!("{w:?}")).collect();
        panic!(
            "not eligible for compiled simulation:\n{}",
            lines.join("\n")
        )
    })
}

fn net(sim: &CompiledSim<'_>, name: &str) -> NetHandle {
    let path = format!("{}.{name}", sim.top_name());
    sim.net(&path).unwrap_or_else(|| panic!("no net {path}"))
}

fn get(sim: &mut CompiledSim<'_>, h: NetHandle) -> u64 {
    sim.get(h).to_u64().expect("two-state")
}

// ---------------------------------------------------------------------------
// The tables
// ---------------------------------------------------------------------------

/// One picture: its dimensions in macroblocks, and a class and QPY per
/// macroblock in raster order.
type Picture = (u32, u32, Vec<(String, u32)>);

/// One VLC of the transcription: (table, selector) -> [(code, value)].
type Vlcs = BTreeMap<(String, i32), Vec<(String, Vec<u32>)>>;

fn tables() -> (Vlcs, BTreeMap<(String, u32), u32>) {
    let mut vlcs: Vlcs = BTreeMap::new();
    let mut cbp = BTreeMap::new();
    for line in read("testdata/ip/h264_parse_vlc_tables.txt").lines() {
        let p: Vec<&str> = line.split_whitespace().collect();
        if p.is_empty() || p[0].starts_with('#') {
            continue;
        }
        let sel = |s: &str| -> i32 { s.parse().unwrap_or_else(|_| panic!("{line}")) };
        let num = |s: &str| -> u32 { s.parse().unwrap_or_else(|_| panic!("{line}")) };
        match p[0] {
            "coeff_token" => vlcs
                .entry(("coeff_token".into(), sel(p[1])))
                .or_default()
                .push((p[4].into(), vec![num(p[2]), num(p[3])])),
            "run_before" => vlcs
                .entry(("run_before".into(), sel(p[1])))
                .or_default()
                .push((p[3].into(), vec![num(p[2])])),
            t if t.starts_with("total_zeros") => vlcs
                .entry((t.into(), sel(p[1])))
                .or_default()
                .push((p[3].into(), vec![num(p[2])])),
            "cbp_intra" | "cbp_inter" => {
                cbp.insert((p[0].into(), num(p[1])), num(p[2]));
            }
            other => panic!("unknown table {other}"),
        }
    }
    (vlcs, cbp)
}

#[test]
fn the_vlc_transcription_is_a_set_of_prefix_codes() {
    let (vlcs, cbp) = tables();
    for ((table, sel), codes) in &vlcs {
        for (i, (a, _)) in codes.iter().enumerate() {
            assert!(
                a.chars().all(|c| c == '0' || c == '1'),
                "{table} {sel}: {a}"
            );
            for (j, (b, _)) in codes.iter().enumerate() {
                assert!(
                    i == j || !b.starts_with(a.as_str()),
                    "{table} {sel}: {a} is a prefix of {b}"
                );
            }
        }
        // Kraft sum, in units of 2^-16.
        let kraft: u64 = codes.iter().map(|(c, _)| 1u64 << (16 - c.len())).sum();
        // The tables that leave codes unused, and how much: everything else
        // is complete. coeff_token's columns leave the all-zero corner, the
        // 6-bit FLC of 8 <= nC leaves two words, total_zeros for
        // tzVlcIndex 1 leaves 000000000, and run_before for zerosLeft > 6
        // stops at 14.
        let expect: u64 = match (table.as_str(), *sel) {
            ("coeff_token", 0) => 65536 - 2,
            ("coeff_token", 2) => 65536 - 8,
            ("coeff_token", 4) => 65536 - 64,
            ("coeff_token", 8) => 65536 - 2048,
            ("coeff_token", -2) => 65536 - 56,
            ("total_zeros16", 1) => 65536 - 128,
            ("run_before", 7) => 65536 - 32,
            _ => 65536,
        };
        assert_eq!(kraft, expect, "{table} {sel}: Kraft sum");
    }
    let counts: BTreeMap<&str, usize> = vlcs.iter().fold(BTreeMap::new(), |mut m, ((t, _), c)| {
        *m.entry(t.as_str()).or_default() += c.len();
        m
    });
    assert_eq!(counts["coeff_token"], 4 * 62 + 14 + 30);
    assert_eq!(counts["total_zeros16"], 135);
    assert_eq!(counts["total_zeros4"], 9);
    assert_eq!(counts["run_before"], 2 + 3 + 4 + 5 + 6 + 7 + 15);
    for kind in ["cbp_intra", "cbp_inter"] {
        let values: BTreeSet<u32> = (0..48).map(|c| cbp[&(kind.to_owned(), c)]).collect();
        assert_eq!(
            values,
            (0..48).collect(),
            "{kind} is not a permutation of 0..47"
        );
    }
}

#[test]
fn h264_vlc_decodes_every_code_of_the_tables() {
    let (vlcs, cbp) = tables();
    let d = design("h264_vlc");
    let mut sim = compiled(&d);
    let n = |s: &CompiledSim<'_>, name: &str| net(s, name);
    let (ct_cls, ct_bits, ct_valid, ct_len, ct_t1, ct_tc) = (
        n(&sim, "ct_cls"),
        n(&sim, "ct_bits"),
        n(&sim, "ct_valid"),
        n(&sim, "ct_len"),
        n(&sim, "ct_t1"),
        n(&sim, "ct_tc"),
    );
    let (tz_dc, tz_tc, tz_bits, tz_valid, tz_len, tz_val) = (
        n(&sim, "tz_dc"),
        n(&sim, "tz_tc"),
        n(&sim, "tz_bits"),
        n(&sim, "tz_valid"),
        n(&sim, "tz_len"),
        n(&sim, "tz_val"),
    );
    let (rb_zl, rb_bits, rb_valid, rb_len, rb_val) = (
        n(&sim, "rb_zl"),
        n(&sim, "rb_bits"),
        n(&sim, "rb_valid"),
        n(&sim, "rb_len"),
        n(&sim, "rb_val"),
    );
    let (cbp_code, cbp_inter, cbp_valid, cbp_val) = (
        n(&sim, "cbp_code"),
        n(&sim, "cbp_inter"),
        n(&sim, "cbp_valid"),
        n(&sim, "cbp_val"),
    );
    // A code left-aligned in `width` bits, padded with `pad`.
    let aligned = |code: &str, width: usize, pad: u64| -> u64 {
        let v = u64::from_str_radix(code, 2).expect("binary");
        let rest = width - code.len();
        (v << rest) | (pad & ((1u64 << rest) - 1))
    };
    let pads = [0u64, u64::MAX, 0x5555_5555, 0xAAAA_AAAA, 0x1234_5678];
    let mut checked = 0;
    for ((table, sel), codes) in &vlcs {
        for (code, value) in codes {
            for pad in pads {
                match table.as_str() {
                    "coeff_token" => {
                        let cls = match sel {
                            0 => 0,
                            2 => 1,
                            4 => 2,
                            8 => 3,
                            -1 => 4,
                            _ => break, // 4:2:2 chroma DC is not decoded
                        };
                        sim.set(ct_cls, Logic::from_u64(cls, 3));
                        sim.set(ct_bits, Logic::from_u64(aligned(code, 16, pad), 16));
                        assert_eq!(get(&mut sim, ct_valid), 1, "coeff_token {sel} {code}");
                        assert_eq!(get(&mut sim, ct_len), code.len() as u64);
                        assert_eq!(get(&mut sim, ct_t1), u64::from(value[0]));
                        assert_eq!(get(&mut sim, ct_tc), u64::from(value[1]));
                    }
                    "total_zeros16" | "total_zeros4" => {
                        sim.set(tz_dc, Logic::from_bool(table == "total_zeros4"));
                        sim.set(
                            tz_tc,
                            Logic::from_u64(u64::try_from(*sel).expect("index"), 4),
                        );
                        sim.set(tz_bits, Logic::from_u64(aligned(code, 9, pad), 9));
                        assert_eq!(get(&mut sim, tz_valid), 1, "{table} {sel} {code}");
                        assert_eq!(get(&mut sim, tz_len), code.len() as u64);
                        assert_eq!(get(&mut sim, tz_val), u64::from(value[0]));
                    }
                    "run_before" => {
                        sim.set(
                            rb_zl,
                            Logic::from_u64(u64::try_from(*sel).expect("zerosLeft"), 3),
                        );
                        sim.set(rb_bits, Logic::from_u64(aligned(code, 11, pad), 11));
                        assert_eq!(get(&mut sim, rb_valid), 1, "run_before {sel} {code}");
                        assert_eq!(get(&mut sim, rb_len), code.len() as u64);
                        assert_eq!(get(&mut sim, rb_val), u64::from(value[0]));
                    }
                    _ => break, // 4:2:2 total_zeros is not decoded
                }
                checked += 1;
            }
        }
    }
    assert!(
        checked >= 5 * (4 * 62 + 14 + 135 + 9 + 42),
        "only {checked} decodes"
    );
    for ((kind, code), value) in &cbp {
        sim.set(cbp_code, Logic::from_u64(u64::from(*code), 6));
        sim.set(cbp_inter, Logic::from_bool(kind == "cbp_inter"));
        assert_eq!(get(&mut sim, cbp_valid), 1);
        assert_eq!(get(&mut sim, cbp_val), u64::from(*value), "{kind} {code}");
    }
    // And codeNum 48 and up match nothing.
    sim.set(cbp_code, Logic::from_u64(48, 6));
    assert_eq!(get(&mut sim, cbp_valid), 0);
}

// ---------------------------------------------------------------------------
// Streams
// ---------------------------------------------------------------------------

/// One structural corpus: the stream, and per picture its dimensions and
/// ffmpeg's class and QPY for every macroblock.
struct Corpus {
    name: String,
    stream: Vec<u8>,
    pics: Vec<Picture>,
}

fn corpora() -> Vec<Corpus> {
    let dir = root().join("testdata/ip");
    let mut names: Vec<String> = fs::read_dir(&dir)
        .expect("testdata/ip")
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| {
            n.starts_with("h264_parse_") && n.ends_with(".txt") && n != "h264_parse_vlc_tables.txt"
        })
        .collect();
    names.sort();
    names
        .into_iter()
        .map(|file| {
            let text = read(&format!("testdata/ip/{file}"));
            let mut stream = Vec::new();
            let mut pics: Vec<Picture> = Vec::new();
            for line in text.lines() {
                let p: Vec<&str> = line.split_whitespace().collect();
                match p.first() {
                    Some(&"stream") => {
                        let hex = p[1];
                        for i in (0..hex.len()).step_by(2) {
                            stream.push(u8::from_str_radix(&hex[i..i + 2], 16).expect("hex"));
                        }
                    }
                    Some(&"pic") => pics.push((
                        p[1].parse().expect("w"),
                        p[2].parse().expect("h"),
                        Vec::new(),
                    )),
                    Some(&"mb") => pics
                        .last_mut()
                        .expect("pic before mb")
                        .2
                        .push((p[1].to_owned(), p[2].parse().expect("qp"))),
                    _ => {}
                }
            }
            Corpus {
                name: file
                    .trim_start_matches("h264_parse_")
                    .trim_end_matches(".txt")
                    .to_owned(),
                stream,
                pics,
            }
        })
        .collect()
}

/// A run of the parser over one stream.
struct Run {
    tokens: Vec<u32>,
    /// The cycle each token left on.
    cycles: Vec<u64>,
    total_cycles: u64,
    /// Bins the arithmetic decoder decoded: decisions, bypass and
    /// terminate alike.
    bins: u64,
}

/// A small deterministic generator for stalls.
struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> u32 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 33) as u32
    }
}

/// Feeds `stream` to h264_parse and collects the tokens. `stall` is the
/// percentage of cycles on which the producer offers nothing and, apart,
/// the consumer refuses; 0 is full speed.
fn run(sim: &mut CompiledSim<'_>, stream: &[u8], stall: u32, seed: u64) -> Run {
    let rst_n = net(sim, "rst_n");
    let in_byte = net(sim, "in_byte");
    let in_valid = net(sim, "in_valid");
    let in_last = net(sim, "in_last");
    let in_ready = net(sim, "in_ready");
    let tok = net(sim, "tok");
    let tok_valid = net(sim, "tok_valid");
    let tok_ready = net(sim, "tok_ready");
    // High on the cycle a CABAC bin is decoded. The instance is inside
    // the `EN_CABAC` generate block, whose name the path may or may not
    // carry.
    let bin = sim
        .nets()
        .into_iter()
        .find(|(n, _)| n.ends_with("u_cab.d_exec"))
        .map(|(_, h)| h)
        .unwrap_or_else(|| panic!("no net u_cab.d_exec"));
    let mut rng = Lcg(seed);

    sim.set(in_valid, Logic::from_bool(false));
    sim.set(in_last, Logic::from_bool(false));
    sim.set(in_byte, Logic::from_u64(0, 8));
    sim.set(tok_ready, Logic::from_bool(false));
    sim.set(rst_n, Logic::from_bool(false));
    sim.step();
    sim.step();
    sim.set(rst_n, Logic::from_bool(true));

    let mut pos = 0usize;
    let mut out = Run {
        tokens: Vec::new(),
        cycles: Vec::new(),
        total_cycles: 0,
        bins: 0,
    };
    let mut idle = 0u64;
    let mut cycle = 0u64;
    // Enough for any corpus here: the parser needs a few cycles a bit at
    // the very worst.
    let limit = 4000 + 400 * stream.len() as u64;
    while cycle < limit {
        let offer = pos < stream.len() && (stall == 0 || rng.next() % 100 >= stall);
        let accept = stall == 0 || rng.next() % 100 >= stall;
        sim.set(in_valid, Logic::from_bool(offer));
        if offer {
            sim.set(in_byte, Logic::from_u64(u64::from(stream[pos]), 8));
            sim.set(in_last, Logic::from_bool(pos + 1 == stream.len()));
        }
        sim.set(tok_ready, Logic::from_bool(accept));
        let took = offer && get(sim, in_ready) == 1;
        let gave = accept && get(sim, tok_valid) == 1;
        out.bins += get(sim, bin);
        if gave {
            out.tokens
                .push(u32::try_from(get(sim, tok)).expect("32 bits"));
            out.cycles.push(cycle);
        }
        sim.step();
        cycle += 1;
        if took {
            pos += 1;
        }
        if pos == stream.len() && !gave {
            idle += 1;
            // Drained: nothing has come out for a long while after the
            // last byte went in.
            if idle > 2000 {
                break;
            }
        } else {
            idle = 0;
        }
    }
    assert!(
        pos == stream.len(),
        "the parser stopped taking bytes at {pos} of {}",
        stream.len()
    );
    out.total_cycles = cycle - idle;
    out
}

/// Checks the token grammar of docs/h264-decoder.md §1 and reduces the
/// stream to pictures of (class, QPY) per macroblock.
fn structure(tokens: &[u32]) -> Vec<Picture> {
    let mut pics: Vec<Picture> = Vec::new();
    let mut i = 0;
    let tag = |t: u32| t >> 24;
    let data = |t: u32| t & 0xFF_FFFF;
    let mut dims = (0, 0);
    let mut in_pic = false;
    while i < tokens.len() {
        let t = tokens[i];
        match tag(t) {
            0x7F => panic!("ERROR token {:06x} at token {i}", data(t)),
            0x01 => {
                dims = (data(t) >> 12, data(t) & 0xFFF);
                assert!(!in_pic, "SPS_DIMS inside a picture at {i}");
                in_pic = true;
                pics.push((
                    dims.0,
                    dims.1,
                    vec![(String::new(), 0); (dims.0 * dims.1) as usize],
                ));
                i += 1;
            }
            // SPS and slice tokens, and SPS_POC1 (the pic_order_cnt_type 1
            // parameters, behind SPS_POC), all inside a picture.
            0x02..=0x0F | 0x1A => {
                assert!(in_pic, "slice token {t:08x} outside a picture at {i}");
                i += 1;
            }
            0x40 => i += 1,
            0x41 => {
                assert!(in_pic, "PIC_END outside a picture");
                let pic = pics.last().expect("a picture");
                assert!(
                    pic.2.iter().all(|(c, _)| !c.is_empty()),
                    "picture {} ended with macroblocks missing",
                    pics.len() - 1
                );
                in_pic = false;
                i += 1;
            }
            0x10 => {
                // One macroblock: MB_START MB_TYPE [SUB] [modes] [ref/mvd]
                // MB_CBP MB_QP [PCM x128 | (COEF_BLK COEF*)*] MB_END.
                let (x, y) = (data(t) >> 12, data(t) & 0xFFF);
                assert!(
                    x < dims.0 && y < dims.1,
                    "macroblock ({x}, {y}) outside the picture"
                );
                i += 1;
                assert_eq!(tag(tokens[i]), 0x11, "MB_TYPE after MB_START at {i}");
                let kind = data(tokens[i]) >> 19;
                i += 1;
                let class = match kind {
                    0 => "i",
                    1 => "I",
                    2 => "PCM",
                    4 => "P16",
                    5 => "P168",
                    6 => "P816",
                    7 | 8 => "P8",
                    9 => "S",
                    k => panic!("kind {k}"),
                };
                let mut modes = 0;
                let mut refs = 0;
                let mut mvds = 0;
                while matches!(tag(tokens[i]), 0x15 | 0x13 | 0x17 | 0x18 | 0x14) {
                    match tag(tokens[i]) {
                        0x13 | 0x17 => modes += 1,
                        0x18 => refs += 1,
                        0x14 => mvds += 1,
                        _ => {}
                    }
                    i += 1;
                }
                match kind {
                    0 => assert!(modes == 16 || modes == 4, "{modes} intra modes"),
                    4 => assert!(refs == 1 && mvds == 2),
                    5 | 6 => assert!(refs == 2 && mvds == 4),
                    7 | 8 => assert!(refs == 4 && (8..=32).contains(&mvds) && mvds % 2 == 0),
                    _ => assert!(modes == 0 && refs == 0 && mvds == 0),
                }
                assert_eq!(tag(tokens[i]), 0x19, "MB_CBP at {i}");
                let cbp = data(tokens[i]) & 0x3F;
                i += 1;
                assert_eq!(tag(tokens[i]), 0x12, "MB_QP at {i}");
                let qp = data(tokens[i]) & 0xFF;
                i += 1;
                if kind == 2 {
                    for _ in 0..128 {
                        assert_eq!(tag(tokens[i]), 0x30);
                        i += 1;
                    }
                }
                let mut blocks = 0;
                while tag(tokens[i]) == 0x20 {
                    let mut tc = data(tokens[i]) & 0x1F;
                    let cat = (data(tokens[i]) >> 20) & 0xF;
                    i += 1;
                    if cat == 7 && tc == 31 {
                        // An 8x8 block's TotalCoeff saturates at 31: count
                        // its COEF tokens instead.
                        let n = tokens[i..].iter().take_while(|t| tag(**t) == 0x21).count();
                        tc = u32::try_from(n).expect("a count of tokens");
                        assert!((31..=64).contains(&tc), "{tc} coefficients in an 8x8 block");
                    }
                    let mut last = 64;
                    for _ in 0..tc {
                        assert_eq!(tag(tokens[i]), 0x21, "COEF at {i}");
                        let p = data(tokens[i]) >> 18;
                        assert!(p < last, "positions not descending at {i}");
                        let level = data(tokens[i]) & 0xFFFF;
                        assert!(level != 0, "a zero level at {i}");
                        let limit = match cat {
                            3 | 4 => 4,
                            7 => 64,
                            _ => 16,
                        };
                        assert!(p < limit, "position {p} in category {cat}");
                        if matches!(cat, 1 | 5 | 6) {
                            assert!(p >= 1, "AC block coefficient at 0");
                        }
                        last = p;
                        i += 1;
                    }
                    blocks += 1;
                }
                if cbp == 0 && kind != 1 {
                    assert_eq!(blocks, 0, "residual with cbp 0");
                }
                assert_eq!(tag(tokens[i]), 0x3F, "MB_END at {i}, got {:08x}", tokens[i]);
                i += 1;
                let pic = pics.last_mut().expect("a picture");
                pic.2[(y * dims.0 + x) as usize] = (class.to_owned(), qp);
            }
            other => panic!("unexpected tag {other:02x} at token {i}"),
        }
    }
    assert!(!in_pic, "the stream ended inside a picture");
    pics
}

#[test]
fn h264_parse_agrees_with_ffmpeg_on_every_macroblock() {
    let d = design("h264_parse");
    let mut sim = compiled(&d);
    let all = corpora();
    assert!(!all.is_empty(), "no testdata/ip/h264_parse_*.txt corpora");
    for corpus in &all {
        let r = run(&mut sim, &corpus.stream, 0, 1);
        if let Some(dir) = std::env::var_os("H264_DUMP_DIR") {
            let text: String = r.tokens.iter().map(|t| format!("{t:08x}\n")).collect();
            fs::write(Path::new(&dir).join(format!("{}.tok", corpus.name)), text).expect("dump");
        }
        let got = structure(&r.tokens);
        assert_eq!(
            got.len(),
            corpus.pics.len(),
            "{}: picture count",
            corpus.name
        );
        for (n, (g, e)) in got.iter().zip(&corpus.pics).enumerate() {
            assert_eq!(
                (g.0, g.1),
                (e.0, e.1),
                "{} picture {n}: dimensions",
                corpus.name
            );
            for (a, (gm, em)) in g.2.iter().zip(&e.2).enumerate() {
                assert_eq!(
                    gm.0, em.0,
                    "{} picture {n} macroblock {a}: class",
                    corpus.name
                );
                // ffmpeg prints 0 for an I_PCM macroblock, which is the qP
                // deblocking uses for it (8.7.2.2), not its QPY: 7.4.5
                // infers mb_qp_delta = 0 for every macroblock without one,
                // so an I_PCM macroblock's QPY is its predecessor's, and
                // ffmpeg's own map shows the next macroblock carrying on
                // from that value and not from 0.
                if gm.0 != "PCM" {
                    assert_eq!(
                        gm.1, em.1,
                        "{} picture {n} macroblock {a}: QPY",
                        corpus.name
                    );
                }
            }
        }
        let mbs: usize = got.iter().map(|p| p.2.len()).sum();
        println!(
            "{}: {} pictures, {mbs} macroblocks, {} tokens, {} cycles",
            corpus.name,
            got.len(),
            r.tokens.len(),
            r.total_cycles
        );
    }
}

/// The values of Exp-Golomb codes too long for the window, which take
/// the parser's two-state long path: the `pcm` corpus's
/// offset_for_non_ref_pic -100000 (a 35-bit se(v)) and its P picture's
/// delta_pic_order_cnt[0] 70000 (a 35-bit se(v); `ip/video/h264_parse/
/// tools/make_pcm.py`). The corpus's other test reads macroblocks, which
/// a long code's length decides and its value does not: a value worked
/// out wrong (planted: codeNum + 1 taken as two more) passed it, and the
/// model's token dumps, which have no code this long.
#[test]
fn h264_parse_reads_long_exp_golomb_codes_whole() {
    let d = design("h264_parse");
    let mut sim = compiled(&d);
    let corpus = corpora()
        .into_iter()
        .find(|c| c.name == "pcm")
        .expect("the pcm corpus");
    let r = run(&mut sim, &corpus.stream, 0, 1);
    let poc1: Vec<u32> = r
        .tokens
        .iter()
        .filter(|t| *t >> 24 == 0x1A)
        .map(|t| t & 0xFF_FFFF)
        .collect();
    assert_eq!(
        poc1.first(),
        Some(&1),
        "num_ref_frames_in_pic_order_cnt_cycle: {poc1:x?}"
    );
    let want_onrp = 0x100_0000 - 100_000;
    assert_eq!(
        poc1.get(1),
        Some(&want_onrp),
        "offset_for_non_ref_pic: {poc1:x?}"
    );
    let deltas: Vec<u32> = r
        .tokens
        .iter()
        .filter(|t| *t >> 24 == 0x0A && (*t >> 22) & 3 == 2)
        .map(|t| t & 0x3F_FFFF)
        .collect();
    assert!(
        deltas.contains(&70_000),
        "delta_pic_order_cnt[0]: {deltas:x?}"
    );
}

#[test]
fn h264_parse_holds_a_stream_under_backpressure() {
    let d = design("h264_parse");
    let mut sim = compiled(&d);
    let all = corpora();
    // The smallest CAVLC corpus and the smallest CABAC one: the arithmetic
    // decoder takes its bytes on a path of its own and holds a token until
    // the output slot is free, so it needs the stalls as much.
    for cabac in [false, true] {
        let corpus = all
            .iter()
            .filter(|c| c.name.starts_with("cabac") == cabac)
            .min_by_key(|c| c.stream.len())
            .expect("a corpus");
        let clean = run(&mut sim, &corpus.stream, 0, 1);
        assert!(
            clean.tokens.iter().any(|t| t >> 24 == 0x41),
            "{}: no picture came out",
            corpus.name
        );
        for (stall, seed) in [(30, 7u64), (70, 11)] {
            let r = run(&mut sim, &corpus.stream, stall, seed);
            assert_eq!(r.tokens, clean.tokens, "{} at {stall}% stalls", corpus.name);
        }
    }
}

/// The offsets of each start code's first payload byte.
fn nal_starts(stream: &[u8]) -> Vec<usize> {
    (2..stream.len())
        .filter(|&i| stream[i] == 1 && stream[i - 1] == 0 && stream[i - 2] == 0)
        .map(|i| i + 1)
        .collect()
}

/// A slice cut short reports `ERROR` code 6 and costs only its own
/// picture; and no single corrupted byte in slice data hangs the parser or
/// breaks the token grammar's framing of what follows.
///
/// What it would catch: a parser that waits forever for bits a NAL unit
/// does not have, one that reports the wrong code for it, one that does
/// not resynchronise at the next NAL unit, and a corruption that stops the
/// parser taking input (`run` asserts every byte was taken). What it would
/// not: a corruption decoded into plausible but wrong tokens, which no
/// parser can tell from a valid stream.
///
/// Once with CAVLC (`tiny`) and once with CABAC (`cabac`, the same
/// pictures). A corrupted arithmetic stream never says where it went
/// wrong: every bin after the fault is noise, and what bounds the decoding
/// is that each syntax element has a longest binarisation, each macroblock
/// a fixed number of elements, and the picture a last macroblock. `run`
/// gives the parser 400 cycles a byte and fails if it has not finished.
#[test]
fn h264_parse_reports_truncation_and_survives_corruption() {
    let d = design("h264_parse");
    let mut sim = compiled(&d);
    let all = corpora();
    for name in ["tiny", "cabac"] {
        let corpus = all
            .iter()
            .find(|c| c.name == name)
            .unwrap_or_else(|| panic!("the {name} corpus"));
        truncation_and_corruption(&mut sim, corpus);
    }
}

fn truncation_and_corruption(sim: &mut CompiledSim<'_>, corpus: &Corpus) {
    let starts = nal_starts(&corpus.stream);
    // The IDR slice, NAL type 5, and the NAL unit after it.
    let idr = starts
        .iter()
        .position(|&s| corpus.stream[s] & 0x1F == 5)
        .expect("an IDR slice");
    let (from, to) = (starts[idr], starts[idr + 1] - 4);
    let mut cut = corpus.stream[..from + (to - from) / 2].to_vec();
    cut.extend_from_slice(&corpus.stream[to..]);
    let r = run(sim, &cut, 0, 1);
    let errors: Vec<u32> = r
        .tokens
        .iter()
        .filter(|t| *t >> 24 == 0x7F)
        .copied()
        .collect();
    assert_eq!(
        errors.len(),
        1,
        "one ERROR for one short slice: {errors:08x?}"
    );
    assert_eq!(
        (errors[0] >> 16) & 0xFF,
        6,
        "the code for a NAL unit that ended early"
    );
    let pic_ends = r.tokens.iter().filter(|t| *t >> 24 == 0x41).count();
    assert_eq!(
        pic_ends,
        corpus.pics.len() - 1,
        "the other pictures still end"
    );

    let mut rng = Lcg(5);
    let mut reported = 0;
    let trials = 40;
    for _ in 0..trials {
        let mut bad = corpus.stream.clone();
        // A byte of slice data: past the first slice's header bytes.
        let at = from + 4 + (rng.next() as usize) % (to - from - 4);
        bad[at] ^= 1 << (rng.next() % 8);
        let r = run(sim, &bad, 0, 1);
        if r.tokens.iter().any(|t| *t >> 24 == 0x7F) {
            reported += 1;
        }
        // Whatever happened to that slice, the last picture's header and
        // end still come out.
        assert_eq!(
            r.tokens.last().map(|t| t >> 24),
            Some(0x41),
            "corruption at {at}"
        );
    }
    println!(
        "{}: {reported} of {trials} single-bit corruptions reported an ERROR",
        corpus.name
    );
}

#[test]
#[ignore = "prints a measurement rather than asserting one"]
fn h264_parse_cycles_per_macroblock() {
    let d = design("h264_parse");
    let mut sim = compiled(&d);
    // The structural corpora, and the streams of the model's token dumps.
    let mut all = corpora();
    for (file, text) in dumps() {
        let (stream, _) = parse_dump(&text);
        all.push(Corpus {
            name: file
                .trim_start_matches("h264_tokens_")
                .trim_end_matches(".txt")
                .to_owned(),
            stream,
            pics: Vec::new(),
        });
    }
    // And any streams too large to commit: every `.264` of the directory
    // `RETICLE_H264_EXTRA` names.
    if let Some(dir) = std::env::var_os("RETICLE_H264_EXTRA") {
        let mut paths: Vec<PathBuf> = fs::read_dir(&dir)
            .expect("RETICLE_H264_EXTRA")
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "264"))
            .collect();
        paths.sort();
        if std::env::var_os("RETICLE_H264_EXTRA_ONLY").is_some() {
            all.clear();
        }
        for path in paths {
            all.push(Corpus {
                name: path
                    .file_stem()
                    .expect("a name")
                    .to_string_lossy()
                    .into_owned(),
                stream: fs::read(&path).expect("the stream"),
                pics: Vec::new(),
            });
        }
    }
    for corpus in all {
        let r = run(&mut sim, &corpus.stream, 0, 1);
        // Cycles between consecutive MB_START tokens, per macroblock kind.
        let mut starts = Vec::new();
        for (k, t) in r.tokens.iter().enumerate() {
            if t >> 24 == 0x10 {
                starts.push((r.cycles[k], r.tokens[k + 1] >> 19 & 0x1F));
            }
        }
        let mut by_kind: BTreeMap<u32, (u64, u64, u64)> = BTreeMap::new();
        for w in starts.windows(2) {
            let span = w[1].0 - w[0].0;
            let e = by_kind.entry(w[0].1).or_insert((0, 0, 0));
            e.0 += 1;
            e.1 += span;
            e.2 = e.2.max(span);
        }
        let mbs = starts.len().max(1) as u64;
        // What a CABAC slice costs before its first macroblock: the cycles
        // from SLICE_DBLK, the last header token, to the first MB_START.
        let mut slice_start = Vec::new();
        for (k, t) in r.tokens.iter().enumerate() {
            if t >> 24 == 0x04 && r.tokens.get(k + 1).is_some_and(|n| n >> 24 == 0x10) {
                slice_start.push(r.cycles[k + 1] - r.cycles[k]);
            }
        }
        println!(
            "{}: {} bytes, {mbs} macroblocks, {} cycles, {:.1} cycles/MB overall, {:.2} cycles/byte, slice start {:?}..{:?} cycles",
            corpus.name,
            corpus.stream.len(),
            r.total_cycles,
            r.total_cycles as f64 / mbs as f64,
            r.total_cycles as f64 / corpus.stream.len() as f64,
            slice_start.iter().min(),
            slice_start.iter().max()
        );
        if r.bins != 0 {
            // The cycles of slice data alone: everything but the slices'
            // starts, over the bins decoded.
            let data = r.total_cycles - slice_start.iter().sum::<u64>();
            println!(
                "    {} bins, {:.1} bins/MB, {:.2} bins/byte, {:.2} cycles/bin over slice data, {:.0} cycles/MB beyond two a bin",
                r.bins,
                r.bins as f64 / mbs as f64,
                r.bins as f64 / corpus.stream.len() as f64,
                data as f64 / r.bins as f64,
                (data as f64 - 2.0 * r.bins as f64) / mbs as f64
            );
        }
        for (kind, (n, sum, max)) in by_kind {
            println!(
                "    kind {kind:2}: {n:5} MBs, mean {:.1}, max {max} cycles",
                sum as f64 / n as f64
            );
        }
    }
}

/// One of the model's token dumps as the parser's input and expected
/// output: its `nal` lines, each behind a four-byte start code, and its
/// `tok` lines.
fn parse_dump(text: &str) -> (Vec<u8>, Vec<u32>) {
    let mut stream = Vec::new();
    let mut want = Vec::new();
    for line in text.lines() {
        let p: Vec<&str> = line.split_whitespace().collect();
        match p.first() {
            Some(&"nal") => {
                stream.extend_from_slice(&[0, 0, 0, 1]);
                for i in (0..p[1].len()).step_by(2) {
                    stream.push(u8::from_str_radix(&p[1][i..i + 2], 16).expect("hex"));
                }
            }
            Some(&"tok") => want.push(u32::from_str_radix(p[1], 16).expect("hex")),
            _ => {}
        }
    }
    (stream, want)
}

/// The committed token dumps, by file name, in name order.
fn dumps() -> Vec<(String, String)> {
    let dir = root().join("testdata/ip");
    let mut names: Vec<String> = fs::read_dir(&dir)
        .expect("testdata/ip")
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("h264_tokens_") && n.ends_with(".txt"))
        .collect();
    names.sort();
    names
        .into_iter()
        .map(|file| {
            let text = read(&format!("testdata/ip/{file}"));
            (file, text)
        })
        .collect()
}

/// Whether a token stream is a CABAC one: its first `SLICE_HDR` says so.
fn is_cabac(tokens: &[u32]) -> bool {
    tokens
        .iter()
        .find(|t| *t >> 24 == 0x02)
        .is_some_and(|t| t >> 16 & 1 == 1)
}

/// Fails at the first token that is not the model's.
fn assert_tokens(name: &str, got: &[u32], want: &[u32]) {
    for (k, (g, w)) in got.iter().zip(want).enumerate() {
        assert_eq!(
            g, w,
            "{name}: token {k}: got {g:08x}, the model says {w:08x}"
        );
    }
    assert_eq!(got.len(), want.len(), "{name}: token count");
}

/// The software model's token dumps, `testdata/ip/h264_tokens_*.txt`
/// (docs/h264-decoder.md, *Model dumps*): its `nal` lines are the input,
/// each behind a four-byte start code, and its `tok` lines the stream the
/// parser must produce, token for token.
///
/// This is the independent check the ffmpeg comparison is not: the model
/// was written separately from the same Recommendation and is bit-exact
/// with ffmpeg's decoded pictures, so a level sign, a scan position, a
/// resolved intra mode or an mvd that is wrong here is caught here.
///
/// What it would not catch: a fault in a part of the syntax no dump
/// reaches. For CABAC the ten dumps reach every element of I and P
/// macroblocks, both transforms, I_PCM, three slices a picture, a picture
/// seventeen macroblocks wide and all three cabac_init_idc tables; they do
/// not reach a level beyond 672 (what QP 1 gives) or an mvd beyond 40, a
/// ref_idx above 3, or a slice that starts in the middle of a row.
#[test]
fn h264_parse_matches_the_models_token_dumps() {
    let all = dumps();
    assert!(!all.is_empty(), "no testdata/ip/h264_tokens_*.txt");
    let d = design("h264_parse");
    let mut sim = compiled(&d);
    let (mut total, mut cabac, mut cabac_dumps) = (0, 0, 0);
    for (file, text) in &all {
        let (stream, want) = parse_dump(text);
        let r = run(&mut sim, &stream, 0, 1);
        assert_tokens(file, &r.tokens, &want);
        total += want.len();
        if is_cabac(&want) {
            cabac += want.len();
            cabac_dumps += 1;
        }
    }
    assert!(cabac_dumps >= 10, "the CABAC dumps are missing");
    println!(
        "{} model dumps, {total} tokens, matched; {cabac_dumps} of them CABAC, {cabac} tokens",
        all.len()
    );
}

/// The slice_type (0..9) of a slice NAL unit whose payload starts at
/// `at`, or `None` for another NAL unit type. first_mb_in_slice and
/// slice_type are the first two ue(v) of the header; neither is long
/// enough here for an emulation prevention byte to fall inside them.
fn slice_type(stream: &[u8], at: usize) -> Option<u32> {
    if !matches!(stream[at] & 0x1F, 1 | 5) {
        return None;
    }
    let bit = |n: usize| u32::from(stream[at + 1 + n / 8] >> (7 - n % 8) & 1);
    let mut pos = 0;
    let mut ue = || {
        let mut zeros = 0;
        while bit(pos) == 0 {
            zeros += 1;
            pos += 1;
        }
        let mut v = 0;
        for _ in 0..=zeros {
            v = v << 1 | bit(pos);
            pos += 1;
        }
        v - 1
    };
    let _first_mb = ue();
    Some(ue())
}

/// CABAC B slices are decoded (4 December 2026), as the model decodes
/// them, token for token.
///
/// This test was `h264_parse_decodes_cabac_and_refuses_b_slices`, which
/// held the parser to refusing every B slice of `high_8x8_64x48` with
/// one `ERROR` code 4 and decoding its I and P slices: what was right
/// while `h264_cabac` had no B binarisations. It holds that stream and
/// the other committed CABAC streams with B slices to the model now,
/// whole, and asserts the coverage the change needs: every B kind, every
/// B sub_mb_type libx264 wrote, the intra prefix of a B mb_type, and
/// ref_idx and mvd of list 1.
///
/// Would catch: a bin of Table 9-37 (b) or 9-38 read with the wrong
/// context or in the wrong order, mb_skip_flag or mb_type's first bin
/// looking at the wrong neighbours (B_Skip and B_Direct_16x16 count as
/// 0), list 1's ref_idx and mvd taking list 0's neighbours, an mvd of a
/// list a partition does not use left from the macroblock before, and
/// the contexts initialised from the I column — each loses step with
/// the arithmetic decoder and everything after differs. Would not
/// catch: a misreading the model shares, whose check is ffmpeg's
/// pictures (`tests/h264_model.rs`).
///
/// The six encoded streams have only sub_mb_types 0 to 3, one entry in
/// list 1 and no intra macroblock in a B slice; `craft_cabac_b`
/// (`tools/h264_craft.py`, its own arithmetic encoder) has the rest:
/// sub_mb_types 4 to 12, ref_idx_l1 1, every B mb_type, Intra_4x4 and
/// I_PCM in B slices.
#[test]
fn h264_parse_decodes_cabac_b_slices_as_the_model_does() {
    let Some(py) = python() else { return };
    let stream = fs::read(root().join("testdata/ip/h264/high_8x8_64x48.264")).expect("the stream");
    let types: Vec<u32> = nal_starts(&stream)
        .into_iter()
        .filter_map(|at| slice_type(&stream, at))
        .map(|t| t % 5)
        .collect();
    let b = types.iter().filter(|&&t| t == 1).count();
    assert!(b >= 2, "{b} B slices in high_8x8_64x48");
    let d = design("h264_parse");
    let mut sim = compiled(&d);
    let mut all = [0u32; 6];
    let mut all_subs = std::collections::BTreeSet::new();
    let (mut b_intra, mut b_slices, mut l1_ref1) = (0, 0, 0);
    for name in [
        "high_8x8_64x48",
        "b_spatial_64x48",
        "b_temporal_64x48",
        "b_pyramid_64x48",
        "high_cqm_64x48",
        "high_mix_128x96",
        "craft_cabac_b",
    ] {
        let path = root().join(format!("testdata/ip/h264/{name}.264"));
        let (stream, want) = parse_dump(&model_tokens(py, &path, None, None));
        assert!(is_cabac(&want), "{name} is a CABAC stream");
        let r = run(&mut sim, &stream, 0, 1);
        assert_tokens(name, &r.tokens, &want);
        let (kinds, subs, l1_ref, l1_mvd) = b_coverage(&want);
        println!(
            "{name}: {} tokens, {} cycles; kinds 10..15 {kinds:?}; B sub_mb_types {subs:?}; \
             {l1_ref} REF_IDX and {l1_mvd} MVD of list 1",
            want.len(),
            r.total_cycles
        );
        assert!(l1_ref > 0 && l1_mvd > 0, "{name}: list 1");
        for (a, k) in all.iter_mut().zip(kinds) {
            *a += k;
        }
        all_subs.extend(subs);
        let mut in_b = false;
        for t in &want {
            match t >> 24 {
                0x02 => {
                    in_b = t >> 20 & 0xF == 1;
                    b_slices += u32::from(in_b);
                }
                // An intra macroblock of a B slice: the intra prefix.
                0x11 if in_b && t >> 19 & 0x1F <= 2 => b_intra += 1,
                0x18 if t >> 23 & 1 == 1 && t & 31 != 0 => l1_ref1 += 1,
                _ => {}
            }
        }
    }
    println!(
        "{b_slices} CABAC B slices, {b_intra} intra macroblocks in them, {l1_ref1} ref_idx_l1 above 0, \
         B sub_mb_types {all_subs:?}"
    );
    assert!(
        all.iter().all(|&n| n > 0),
        "a B kind never occurred: {all:?}"
    );
    assert!(b_intra > 0, "no intra macroblock in a B slice");
    assert!(l1_ref1 > 0, "no ref_idx_l1 above 0");
    assert_eq!(
        all_subs.into_iter().collect::<Vec<u32>>(),
        (0..=12).collect::<Vec<u32>>(),
        "the B sub_mb_types that occurred"
    );
}

/// What ffmpeg's maps say of a token stream: per macroblock its position,
/// kind and QPY, or `None` when the stream holds an `ERROR`.
fn classes(tokens: &[u32]) -> Option<Vec<(u32, u32, u32)>> {
    let mut out = Vec::new();
    for (k, t) in tokens.iter().enumerate() {
        match t >> 24 {
            0x7F => return None,
            0x10 => out.push((t & 0xFF_FFFF, tokens.get(k + 1)? >> 19 & 0x1F, 0)),
            0x12 => out.last_mut()?.2 = t & 0xFF,
            _ => {}
        }
    }
    Some(out)
}

/// Deliberate faults in the CABAC decoder, and which check sees each.
///
/// Each fault is one edit of `h264_cabac.v`, simulated on the stream of
/// one of the model's CABAC dumps. The model comparison must fail for all
/// three. The second verdict is what the ffmpeg comparison could have
/// seen: whether the macroblock kinds and QPY, which is all ffmpeg's maps
/// hold, still agree with the model's.
///
/// * coded_block_flag's ctxIdxInc with the two neighbours' weights
///   swapped (9.3.3.1.1.9 has condTermFlagA + 2 * condTermFlagB): a wrong
///   context, so the decoder's interval is wrong from that bin on and both
///   checks see it.
/// * mb_skip_flag's ctxIdxInc counting skipped neighbours instead of
///   unskipped ones: the same.
/// * a level's sign inverted: a bypass bin, read correctly and used
///   wrongly, so every later bin is right. Only the model sees it. This is
///   the kind of fault the dumps exist for.
///
/// What this test would not catch is a fault it does not inject; it is
/// here to show that the comparison has teeth, not to enumerate faults.
#[test]
fn a_wrong_cabac_context_or_sign_is_caught() {
    let text = read("testdata/ip/h264_tokens_cabac_aq_64x48.txt");
    let (stream, want) = parse_dump(&text);
    let want_classes = classes(&want).expect("the model's dump has no ERROR");
    let faults: [(&str, &str, &str, bool); 3] = [
        (
            "coded_block_flag ctxIdxInc swapped",
            "inc_n = {cbf_b, cbf_a};",
            "inc_n = {cbf_a, cbf_b};",
            true,
        ),
        (
            "mb_skip_flag ctxIdxInc inverted",
            "{1'b0, ava_q && !l_skip_q} + {1'b0, avb_q && !t_skip}",
            "{1'b0, ava_q && l_skip_q} + {1'b0, avb_q && t_skip}",
            true,
        ),
        (
            "level sign inverted",
            "bin_q ? (16'd0 - lvl[15:0]) : lvl[15:0]",
            "bin_q ? lvl[15:0] : (16'd0 - lvl[15:0])",
            false,
        ),
    ];
    for (what, from, to, ffmpeg_sees) in faults {
        let mut src = sources();
        let file = src
            .iter_mut()
            .find(|(p, _)| p.ends_with("h264_cabac.v"))
            .expect("h264_cabac.v");
        assert_eq!(file.1.matches(from).count(), 1, "{what}: the line to break");
        file.1 = file.1.replace(from, to);
        let d = design_of("h264_parse", src);
        let mut sim = compiled(&d);
        let r = run(&mut sim, &stream, 0, 1);
        assert_ne!(
            r.tokens, want,
            "{what}: the model comparison did not see it"
        );
        let seen = classes(&r.tokens).is_none_or(|c| c != want_classes);
        assert_eq!(
            seen, ffmpeg_sees,
            "{what}: whether macroblock kinds and QPY alone show it"
        );
        let first = r
            .tokens
            .iter()
            .zip(&want)
            .position(|(g, w)| g != w)
            .unwrap_or(want.len().min(r.tokens.len()));
        println!(
            "{what}: first wrong token {first} of {}; kinds and QPY {}",
            want.len(),
            if seen { "differ too" } else { "still agree" }
        );
    }
}

/// The Python interpreter, or `None` (with the reason printed) when there
/// is none.
fn python() -> Option<&'static str> {
    match Command::new("python3").arg("--version").output() {
        Ok(o) if o.status.success() => Some("python3"),
        _ => {
            println!("skipping: python3 is not installed");
            None
        }
    }
}

/// `rtl/h264_cabac_tables.v` is what `tools/gen_cabac.py` writes from the
/// tables the model decodes with, so the two cannot hold different ones.
///
/// What it would catch: the generated file edited by hand, or left behind
/// by a change to the model's tables or to the generator. What it would
/// not: a table wrong in the model too, which is `tests/h264_model.rs`'s to
/// find, against ffmpeg's pictures.
#[test]
fn the_cabac_tables_are_what_the_generator_writes() {
    let Some(py) = python() else { return };
    let out = Command::new(py)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .arg(root().join(format!("{PACKAGE}/tools/gen_cabac.py")))
        .output()
        .expect("run gen_cabac.py");
    assert!(
        out.status.success(),
        "gen_cabac.py failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let fresh = String::from_utf8(out.stdout)
        .expect("text")
        .replace("\r\n", "\n");
    assert!(
        fresh == read(&format!("{PACKAGE}/rtl/h264_cabac_tables.v")),
        "rtl/h264_cabac_tables.v is not what tools/gen_cabac.py writes; regenerate it"
    );
}

/// `rtl/h264_scl_rom.v` is what `tools/gen_scl.py` writes from the default
/// scaling lists the model decodes with (Tables 7-3 and 7-4).
///
/// What it would catch: the generated file edited by hand, or left behind
/// by a change to the model's lists. What it would not: a list wrong in
/// the model too, which `tests/h264_model.rs` finds against ffmpeg's
/// pictures of `cqm_p_64x48`, `i8_cqm_128x96` and `craft_scl`, whose
/// parameter sets fall back to all four.
#[test]
fn the_default_scaling_lists_are_what_the_generator_writes() {
    let Some(py) = python() else { return };
    let out = Command::new(py)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .arg(root().join(format!("{PACKAGE}/tools/gen_scl.py")))
        .output()
        .expect("run gen_scl.py");
    assert!(
        out.status.success(),
        "gen_scl.py failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let fresh = String::from_utf8(out.stdout)
        .expect("text")
        .replace("\r\n", "\n");
    assert!(
        fresh == read(&format!("{PACKAGE}/rtl/h264_scl_rom.v")),
        "rtl/h264_scl_rom.v is not what tools/gen_scl.py writes; regenerate it"
    );
}

/// The scaling matrices of `craft_scl`, whole, against the model run on
/// it there and then (so this skips, saying so, where there is no
/// python3): twelve pictures in four IDR periods, whose parameter sets
/// send lists in the SPS alone, in the SPS and the PPS, in the PPS
/// alone, and not at all. Between them every row of Table 7-2 under
/// both fall-back rules, the default-list flag in both sets, and lists
/// that end early.
///
/// Would catch: a list read from the wrong parameter set or the wrong
/// default, a fall-back to the wrong list, a list that ends early not
/// filled with its last value, `SCL` tokens for a picture with no
/// matrix or none for one that has them, and a stale list of an earlier
/// parameter set with the same id. Twelve one-line faults in
/// `h264_parse.v` were tried on it on 2 December 2026, and each fails it
/// (`ip/video/h264_parse/README.md`, "Scaling matrices", lists them).
/// Would not catch: a misreading of 7.3.2.1.1.1 or Table 7-2 the model
/// shares — the model's own check is ffmpeg's pictures of this stream —
/// nor lists under parameter set ids other than 0.
#[test]
fn h264_parse_resolves_scaling_lists_as_the_model_does() {
    let Some(py) = python() else { return };
    let path = root().join("testdata/ip/h264/craft_scl.264");
    let (stream, want) = parse_dump(&model_tokens(py, &path, None, None));
    let d = design("h264_parse");
    let mut sim = compiled(&d);
    let r = run(&mut sim, &stream, 0, 1);
    assert_tokens("craft_scl", &r.tokens, &want);
    // Three periods of three pictures with all 224 weights each, and
    // one with none.
    let scl = want.iter().filter(|t| *t >> 24 == 0x50).count();
    assert_eq!(scl, 9 * 224, "SCL tokens in the model's dump");
}

/// A matrix in a parameter set whose id has no room for lists is refused
/// with `ERROR` 4, as every matrix was before lists were kept:
/// `craft_scl_far` is `craft_scl`'s pictures under seq_parameter_set_id 5.
#[test]
fn h264_parse_refuses_scaling_lists_it_has_no_room_for() {
    let d = design("h264_parse");
    let mut sim = compiled(&d);
    let stream = fs::read(root().join("testdata/ip/h264/craft_scl_far.264")).expect("the stream");
    let r = run(&mut sim, &stream, 0, 1);
    assert_eq!(r.tokens.len(), 3, "tokens: {:08x?}", r.tokens);
    for t in &r.tokens {
        assert_eq!(t >> 16, 0x7F04, "token {t:08x}");
    }
}

/// What a token stream holds of B slices: macroblocks of kinds 10..15,
/// the B sub_mb_types that occurred, and list-1 `REF_IDX` and `MVD`
/// tokens.
fn b_coverage(want: &[u32]) -> ([u32; 6], std::collections::BTreeSet<u32>, u32, u32) {
    let mut kinds = [0u32; 6];
    let mut subs = std::collections::BTreeSet::new();
    let (mut l1_ref, mut l1_mvd) = (0, 0);
    let mut b8 = false;
    for t in want {
        match t >> 24 {
            0x11 => {
                let k = (t >> 19 & 31) as usize;
                b8 = k == 14;
                if (10..16).contains(&k) {
                    kinds[k - 10] += 1;
                }
            }
            0x15 if b8 => {
                for i in 0..4 {
                    subs.insert(t >> (4 * i) & 15);
                }
            }
            0x18 if t >> 23 & 1 == 1 => l1_ref += 1,
            0x14 if t >> 23 & 1 == 1 => l1_mvd += 1,
            _ => {}
        }
    }
    (kinds, subs, l1_ref, l1_mvd)
}

/// B slices with CAVLC, whole, against the model run on each stream
/// there and then (so this skips, saying so, where there is no python3):
/// `b_cavlc_64x48`, eight pictures, five of them B, every 16x16, 16x8
/// and 8x16 B type the encoder chose and B_8x8; and `b_cavlc_skip_64x48`,
/// which adds B_Skip runs, B_Direct_16x16, direct sub-macroblocks, three
/// references and list modification. The slice header's
/// direct_spatial_mv_pred_flag and list-1 fields, ref_idx and mvd of
/// both lists in the order of 7.3.5.1 and 7.3.5.2, and the residual
/// behind them.
///
/// Would catch: a B mb_type or sub_mb_type mapped to the wrong kind or
/// the wrong lists, a ref_idx or mvd read for a partition that does not
/// use the list or in the wrong order, the list bit wrong in a token,
/// and transform_size_8x8_flag asked for or not at the wrong times
/// (which loses step with the bits, so everything after differs). Would
/// not catch: a misreading of Tables 7-14 and 7-18 the model shares —
/// its check is ffmpeg's pictures — nor anything of CABAC B slices,
/// which the parser still refuses.
///
/// `craft_b_syntax` is what libx264 never writes, from
/// `tools/h264_craft.py`: sub_mb_types 4 to 12, a `pred_weight_table`
/// in a B slice, two entries in list 1 with ref_idx_l1 1, and list 1
/// modified. The asserts at the end hold the three streams to having
/// had all of it. (Until that stream, those four were written from the
/// syntax and had never met a bit; it found nothing wrong in them.)
#[test]
fn h264_parse_decodes_cavlc_b_slices_as_the_model_does() {
    let Some(py) = python() else { return };
    let d = design("h264_parse");
    let mut sim = compiled(&d);
    let mut all = [0u32; 6];
    let mut all_subs = std::collections::BTreeSet::new();
    let (mut l1_ref1, mut l1_rplm, mut l1_pwt, mut l1_active) = (0, 0, 0, 0);
    for name in ["b_cavlc_64x48", "b_cavlc_skip_64x48", "craft_b_syntax"] {
        let path = root().join(format!("testdata/ip/h264/{name}.264"));
        let (stream, want) = parse_dump(&model_tokens(py, &path, None, None));
        let r = run(&mut sim, &stream, 0, 1);
        assert_tokens(name, &r.tokens, &want);
        let (kinds, subs, l1_ref, l1_mvd) = b_coverage(&want);
        println!(
            "{name}: {} tokens; kinds 10..15 {kinds:?}; B sub_mb_types {subs:?}; \
             {l1_ref} REF_IDX and {l1_mvd} MVD of list 1",
            want.len()
        );
        assert!(l1_ref > 0 && l1_mvd > 0);
        for (a, k) in all.iter_mut().zip(kinds) {
            *a += k;
        }
        all_subs.extend(subs);
        for t in &want {
            let list1 = t >> 23 & 1 == 1;
            match t >> 24 {
                0x18 if list1 && t & 31 == 1 => l1_ref1 += 1,
                0x0B if list1 => l1_rplm += 1,
                0x0D if list1 => l1_pwt += 1,
                0x05 if t >> 16 & 15 == 1 => l1_active += 1,
                _ => {}
            }
        }
    }
    assert!(
        all.iter().all(|&n| n > 0),
        "a B kind never occurred: {all:?}"
    );
    assert_eq!(
        all_subs.into_iter().collect::<Vec<u32>>(),
        (0..=12).collect::<Vec<u32>>(),
        "the B sub_mb_types that occurred"
    );
    assert!(
        l1_ref1 > 0 && l1_rplm > 0 && l1_pwt > 0 && l1_active > 0,
        "list 1: {l1_ref1} ref_idx of 1, {l1_rplm} RPLM, {l1_pwt} PWT, {l1_active} slices with two entries"
    );
}

/// The committed token-only dumps: (stream, frames). The same list as the
/// `tokens` lines of `tools/h264_dumps.sh`, which regenerates them.
const TOKENS: &[(&str, u32)] = &[
    ("cabac_i_qp1", 1),
    ("cabac_p_64x48", 3),
    ("cabac_aq_64x48", 2),
    ("cabac_idc1_64x48", 2),
    ("cabac_idc2_64x48", 2),
    ("cabac_slices_64x48", 2),
    ("cabac_wide_272x32", 2),
    ("high_p8x8_64x48", 2),
    ("i8_cabac_128x96", 1),
    ("craft_cabac_pcm", 6),
];

/// Runs the model's `dump` on `stream` into a scratch directory and
/// returns the token file's text.
fn model_tokens(py: &str, stream: &Path, frames: Option<u32>, desc: Option<&str>) -> String {
    let name = stream.file_stem().expect("a name").to_string_lossy();
    // One directory a call: two tests may dump the same stream at once.
    static CALLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let call = CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let scratch = std::env::temp_dir().join(format!(
        "reticle-h264-parse-{}-{call}-{name}",
        std::process::id()
    ));
    fs::create_dir_all(&scratch).expect("scratch directory");
    let mut cmd = Command::new(py);
    cmd.env("PYTHONDONTWRITEBYTECODE", "1")
        .arg(root().join("tools/h264_model.py"))
        .arg("dump")
        .arg(stream)
        .arg(&scratch);
    if let Some(n) = frames {
        cmd.args(["--frames", &n.to_string()]);
    }
    if let Some(d) = desc {
        cmd.args(["--desc", d]);
    }
    let out = cmd.output().expect("run the model");
    assert!(
        out.status.success(),
        "dump of {name} failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = fs::read_to_string(scratch.join(format!("h264_tokens_{name}.txt")))
        .expect("the token dump")
        .replace("\r\n", "\n");
    let _ = fs::remove_dir_all(&scratch);
    text
}

/// The committed CABAC token dumps are what the model writes now.
/// `tests/h264_model.rs` does this for the dumps that come with their
/// recon and inter files; these are the token file alone.
#[test]
fn the_cabac_token_dumps_are_what_the_model_writes() {
    let Some(py) = python() else { return };
    let script = read("tools/h264_dumps.sh");
    let mut stale = Vec::new();
    for (name, frames) in TOKENS {
        let line = script
            .lines()
            .find(|l| l.starts_with("tokens ") && l.split_whitespace().nth(1) == Some(name))
            .unwrap_or_else(|| panic!("{name} is not a tokens line of tools/h264_dumps.sh"));
        assert_eq!(
            line.split_whitespace().nth(2),
            Some(frames.to_string().as_str()),
            "tools/h264_dumps.sh and TOKENS disagree about {name}"
        );
        let desc = line.split('"').nth(1).expect("a quoted description");
        let stream = root().join(format!("testdata/ip/h264/{name}.264"));
        let fresh = model_tokens(py, &stream, Some(*frames), Some(desc));
        if fresh != read(&format!("testdata/ip/h264_tokens_{name}.txt")) {
            stale.push(*name);
        }
    }
    assert!(
        stale.is_empty(),
        "these dumps differ from what the model writes now; run tools/h264_dumps.sh: {stale:?}"
    );
}

/// Every stream of `testdata/ip/h264/` (or of `RETICLE_H264_STREAMS`), in
/// full, against the model run on it there and then. `craft_scl_far`
/// must be refused with `ERROR` code 4 and nothing worse; every other
/// stream must match token for token. (Until 4 December 2026 the streams
/// with CABAC B slices were refused too.)
///
/// Ignored because it simulates every picture of fifty streams, which
/// takes minutes; the committed dumps are a few pictures of the same
/// streams. Run with `cargo test --test ip_h264_parse -- --ignored whole`.
#[test]
#[ignore = "minutes of simulation; the committed dumps are its short form"]
fn h264_parse_matches_the_model_on_whole_streams() {
    let Some(py) = python() else { return };
    let dir = std::env::var_os("RETICLE_H264_STREAMS")
        .map(PathBuf::from)
        .unwrap_or_else(|| root().join("testdata/ip/h264"));
    let mut streams: Vec<PathBuf> = fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "264"))
        .collect();
    streams.sort();
    let d = design("h264_parse");
    let mut sim = compiled(&d);
    let (mut matched, mut tokens, mut cabac, mut cabac_tokens) = (0, 0, 0, 0);
    let mut refused = Vec::new();
    for path in &streams {
        let name = path
            .file_stem()
            .expect("a name")
            .to_string_lossy()
            .into_owned();
        let (stream, want) = parse_dump(&model_tokens(py, path, None, None));
        let r = run(&mut sim, &stream, 0, 1);
        let errors: Vec<u32> = r
            .tokens
            .iter()
            .filter(|t| *t >> 24 == 0x7F)
            .copied()
            .collect();
        if name == "craft_scl_far" {
            // Scaling lists past the ids they are kept for: refused, and
            // only refused.
            assert!(!errors.is_empty(), "{name}: not refused");
            for e in &errors {
                assert_eq!(e >> 16 & 0xFF, 4, "{name}: ERROR {e:08x}");
            }
            refused.push(name);
            continue;
        }
        assert_tokens(&name, &r.tokens, &want);
        matched += 1;
        tokens += want.len();
        if is_cabac(&want) {
            cabac += 1;
            cabac_tokens += want.len();
        }
        println!(
            "{name}: {} tokens, {} cycles{}",
            want.len(),
            r.total_cycles,
            if is_cabac(&want) { ", CABAC" } else { "" }
        );
    }
    println!(
        "{matched} streams matched the model, {tokens} tokens; {cabac} of them CABAC, {cabac_tokens} tokens; refused: {refused:?}"
    );
}
