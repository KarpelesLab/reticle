//! `ip/video/gpu2d`, the 2D GPU, in simulation.
//!
//! The GPU sits between three things this file models, each written from
//! `ip/video/gpu2d/README.md` and not from the RTL under test:
//!
//! * **the CPU**: a driver on the slave port that keeps its handshake
//!   (request held until `ready`), writes commands into a ring in memory
//!   and moves `CMD_TAIL`, and waits for interrupts;
//! * **the memory**: one master-port slave holding RAM, which answers a
//!   request after a number of clocks set by a *pace* — at random, or
//!   shaped like the board's 16-bit SDRAM behind a controller (see
//!   [`Pace::Sdram`] for exactly what that model is and is not) — and
//!   checks, every clock, that a request is held unchanged until it is
//!   answered, is in RAM, and reads only doublewords the test said the
//!   GPU may read;
//! * **the display client**: every pixel clock of the stream is decoded
//!   against the raster the parameters describe — every `de`, `hs`, `vs`,
//!   `sof` and `sol` — and every active pixel against the framebuffer as
//!   it was at the vertical blanking the frame was taken at.
//!
//! **A reference renderer** written from the README computes the whole
//! expected memory for every command. After a test's commands, every byte
//! of RAM — not only the destination — is compared with it, so a write
//! outside a rectangle is caught as surely as a wrong pixel inside it.
//!
//! The two clocks are simulated at 2500 to 3367 (100 MHz to 74.25 MHz),
//! or at the panel's assumed 100 to 62.4 MHz, so that their edges drift
//! through each other. A simulation has no metastability: what is shown
//! about the crossings is that the design is right for every *ordering*
//! of edges met.
//!
//! | Test | What it proves |
//! |------|----------------|
//! | `registers_say_what_they_are` | ID, VERSION, SIZE, PARAMS; every register's width and byte lanes; the same through a 32-bit slave port |
//! | `fills_clip_and_cover_every_lane` | random fills: every lane alignment, widths 0 to 70, rectangles off every edge, odd strides and bases, compared byte for byte |
//! | `copies_overlap_in_every_direction` | overlapping copies within one surface in all eight directions and none, wider than a row buffer so that segments are crossed, every alignment |
//! | `copy_key_leaves_the_destination` | the colour key, over copies that overlap and that do not |
//! | `scales_nearest_and_bilinear` | up and down, integer and not, 1 to 1, one pixel to many and many to one, clipped at the destination, key on nearest; both filters |
//! | `bad_commands_halt_and_reset_recovers` | each error code, ERR_AT, the interrupt, nothing written after; a reset, and the next commands right |
//! | `soft_reset_mid_blit_keeps_the_bus` | a reset while a request is out: nothing withdrawn, nothing after it, and the next commands right |
//! | `display_shows_every_pixel` | pan by every pixel phase, a stride wider than the line, wrap, display off, at one pixel a clock and one in two |
//! | `flips_only_at_vsync` | double buffering by FLIP with wait, the CPU committing at random instants: every frame whole and from one buffer, the flip in the frame after its commit |
//! | `scanout_margin_under_sdram_bandwidth` | 720-pixel lines at the panel's assumed timing, the blitter running flat out, the SDRAM-shaped memory: no line late, and the margin measured |
//! | `the_bench_catches_deliberate_faults` | each of the checks above fails on a planted fault |
//! | `jpeg_images_decode_through_the_gpu` | JPEG in every format through DEC_START, DEC_WAIT, YUV_BLIT and DEC_RELEASE: each picture against ffmpeg's decode, each blit byte for byte |
//! | `mpeg2_streams_decode_through_the_gpu` | MPEG-2 with B pictures, two decoders running at once |
//! | `a_video_plays_with_flip_between_frames` | decoded pictures blitted and flipped: every frame shown one of them, whole, in order |
//! | `a_refused_stream_halts_with_the_decoders_status`, `a_decoder_left_out_and_a_bad_slot_halt` | errors 4, 5 and 6, and the reset after them |
//! | `the_colour_constants_are_the_formulas` | the conversion's table is its formulas; no simulation |
//! | `scanout_margin_with_the_decoders_running` | the display's margin with a decoder running |
//! | `h264_streams_decode_through_the_gpu` (ignored) | H.264 Constrained Baseline, every frame's md5 ffmpeg's |
//! | `the_video_bench_catches_deliberate_faults` | the decoders' checks fail on planted faults |
//! | `yuv_rows_overlap_fetch_with_conversion` | YUV_BLIT's row loader at a clock a pixel plus a constant; fails on the loader planted serial |
//! | `blends_mix_every_byte_right` | COPY, SCALE and BLEND with alphas at both ends and between, keyed, in place, clipped, every byte |
//! | `a_crossfade_between_two_jpegs_plays` | two decoded JPEG pictures crossfaded with BLEND and FLIP: every frame shown checked |
//! | `full_size_frames_measured` (ignored) | clocks a 720 x 1280 frame for each command, the display running, the SDRAM model at 100 and 166.7 MHz |
//! | `mpeg2_pace_measured`, `jpeg_pace_measured`, `h264_pace_measured` (ignored) | each decoder's clocks a macroblock or MCU through its bridge, with a memory that answers at once, the SDRAM model, the SDRAM model beside the display at 100 and 166.7 MHz, and `sdram_burst` itself on its tests' model of the part, every doubleword it reads back held to what was written; every picture against ffmpeg's |
//! | `layers_show_every_pixel_frame_by_frame` | the display's two layers: pans and zooms by sub-pixel steps, both filters, alphas, edges and background, every frame against the reference, each configuration committed shown in order and nothing else, 1:1 equal to the old scanout |
//! | `scales_from_sub_pixel_origins_and_steps` | SCALE with FX's origin and steps, and its integer form equal to SCALE without it |
//! | `a_photo_album_pans_zooms_and_crossfades` | two JPEGs decoded at half size through DEC_START's scale, a sub-pixel YUV_BLIT, then panned, zoomed and crossfaded on the layers, every frame checked |
//! | `layers_margin_under_sdram_bandwidth`, `layers_margin_measured` (ignored) | the layers against the SDRAM model at the panel's line |
//! | `the_layer_bench_catches_deliberate_faults` | the layers', FX's and the scale's checks fail on planted faults |
//!
//! Nothing here has run on a part, and no panel has shown a picture.

#![cfg(all(feature = "verilog", feature = "sim"))]

mod jobs;
mod sdram_model;

use std::collections::VecDeque;
use std::fs;
use std::path::PathBuf;

use reticle::diag::Diagnostics;
use reticle::ir::Design;
use reticle::logic::Logic;
use reticle::sim::{NetHandle, SimOptions, Simulator};
use reticle::source::SourceMap;
use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};
use sdram_model::{Pins as SdPins, Sdram, Timing};

// ---------------------------------------------------------------------------
// Elaboration
// ---------------------------------------------------------------------------

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(rel: &str) -> (String, String) {
    let path = root().join(rel);
    let text = fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        .replace("\r\n", "\n");
    (rel.to_owned(), text)
}

/// The sources a package's manifest lists, in its order.
fn package(dir: &str) -> Vec<(String, String)> {
    let (_, manifest) = read(&format!("{dir}/reticle.ip"));
    manifest
        .lines()
        .filter_map(|l| l.strip_prefix("source "))
        .map(|rel| read(&format!("{dir}/{}", rel.trim())))
        .collect()
}

/// The sources of a build: the GPU's, `frame_addr` (which YUV_BLIT's row
/// loader instantiates), and the packages of each decoder `dec` builds
/// (bit 0 JPEG, 1 MPEG-2, 2 H.264). A decoder left out is not given to
/// the elaborator at all, so a build without it shows that nothing of it
/// is needed.
fn sources(dec: u32) -> Vec<(String, String)> {
    let mut all = package("ip/memory/ram_wrapper");
    all.extend(package("ip/util/cdc_sync"));
    all.push(read("ip/memory/sdram_burst/rtl/frame_addr.v"));
    let mut pkgs: Vec<&str> = Vec::new();
    if dec & 3 != 0 {
        pkgs.push("ip/video/dct8_common");
    }
    if dec & 1 != 0 {
        pkgs.push("ip/video/jpeg_dec");
    }
    if dec & 2 != 0 {
        pkgs.push("ip/video/mpeg2_dec");
    }
    if dec & 4 != 0 {
        pkgs.extend([
            "ip/video/h264_parse",
            "ip/video/h264_inter",
            "ip/video/h264_recon",
            "ip/video/h264_dec",
        ]);
    }
    for p in pkgs {
        all.extend(package(p));
    }
    all.extend(package("ip/video/gpu2d"));
    all
}

/// A deliberate fault: `from` replaced by `to`, found exactly once so
/// that a fault that no longer applies fails loudly.
#[derive(Clone, Copy)]
struct Fault {
    from: &'static str,
    to: &'static str,
}

/// The raster and the build parameters a test runs with.
#[derive(Clone, Copy, Debug)]
struct Config {
    dw: u32,
    h: [u32; 4],
    v: [u32; 4],
    lines: u32,
    lb_pix: u32,
    border: u16,
    /// The decoders built: bit 0 JPEG, 1 MPEG-2, 2 H.264.
    dec: u32,
    /// Their frame layout, `frame_addr`'s luma tiles across and down
    /// (`DEC_TW`, `DEC_TH`).
    tw: u32,
    th: u32,
    /// Each decoder's own (`JPEG_TW` ... `H264_TH`), or `None` to leave
    /// those parameters out of the build, so that they follow `tw`, `th`.
    dec_lay: Option<[(u32, u32); 3]>,
    /// JPEG's decoder replaced by `STUB_JPEG`, which decodes nothing and
    /// offers the picture the test planted: the full-size measurements.
    stub: Option<StubPic>,
    /// Bytes of RAM.
    ram: usize,
    /// `LAYERS`: the display's layer mode built.
    layers: u32,
}

/// The picture `STUB_JPEG` offers, again and again: slot 0, its size
/// and format.
#[derive(Clone, Copy, Debug)]
struct StubPic {
    w: u32,
    h: u32,
    fmt: u32,
}

impl Config {
    fn h_total(&self) -> u32 {
        self.h.iter().sum()
    }

    fn v_total(&self) -> u32 {
        self.v.iter().sum()
    }
}

/// A small raster for the drawing tests: 32 x 16 in 48 x 20.
const SMALL: Config = Config {
    dw: 64,
    h: [32, 4, 4, 8],
    v: [16, 1, 1, 2],
    lines: 2,
    lb_pix: 64,
    border: 0x1234,
    dec: 0,
    tw: 2,
    th: 2,
    dec_lay: None,
    stub: None,
    ram: RAM_SIZE,
    layers: 1,
};

/// A stand-in for `jpeg_dec` with its ports: it takes every byte and
/// decodes nothing, and offers slot 0 as a picture of `@W` x `@H` in
/// format `@F` whenever the GPU does not hold it. The test plants the
/// planes; the GPU's bridge, slot table and YUV_BLIT are the real ones.
const STUB_JPEG: &str = "
module jpeg_dec #(parameter TW = 40, parameter TH = 23, parameter NSLOT = 4,
                  parameter REDUCED = 0) (
    input  wire        clk,
    input  wire        rst_n,
    input  wire [7:0]  in_byte,
    input  wire        in_valid,
    input  wire        in_last,
    output wire        in_ready,
    output wire [1:0]  cmd_valid,
    input  wire [1:0]  cmd_ready,
    output wire [1:0]  cmd_we,
    output wire [47:0] cmd_addr,
    output wire [7:0]  cmd_len,
    output wire [1:0]  wr_valid,
    input  wire [1:0]  wr_ready,
    output wire [31:0] wr_data,
    output wire [3:0]  wr_be,
    input  wire [1:0]  rd_valid,
    input  wire [31:0] rd_data,
    input  wire [1:0]  rd_last,
    output reg         disp_valid,
    input  wire        disp_ready,
    output reg  [3:0]  disp_frame,
    output reg  [31:0] disp_poc,
    output reg  [11:0] disp_w,
    output reg  [11:0] disp_h,
    output reg  [1:0]  disp_fmt,
    input  wire        rel_valid,
    input  wire [3:0]  rel_frame,
    output reg  [7:0]  status,
    input  wire [1:0]  scale
);
    assign in_ready  = 1'b1;
    assign cmd_valid = 2'b00;
    assign cmd_we    = 2'b00;
    assign cmd_addr  = 48'd0;
    assign cmd_len   = 8'd0;
    assign wr_valid  = 2'b00;
    assign wr_data   = 32'd0;
    assign wr_be     = 4'd0;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            disp_valid <= 1'b0;
            disp_frame <= 4'd0;
            disp_poc   <= 32'd0;
            disp_w     <= 12'd@W;
            disp_h     <= 12'd@H;
            disp_fmt   <= 2'd@F;
            status     <= 8'd0;
        end else if (disp_valid && disp_ready) begin
            disp_valid <= 1'b0;
            disp_poc   <= disp_poc + 1'b1;
        end else if (rel_valid) begin
            disp_valid <= 1'b1;
        end else if (disp_poc == 32'd0) begin
            disp_valid <= 1'b1;
        end
    end
endmodule
";

fn design(cfg: Config, fault: Option<Fault>) -> Design {
    let mut all = sources(cfg.dec & if cfg.stub.is_some() { !1 } else { !0 });
    if let Some(p) = cfg.stub {
        let text = STUB_JPEG
            .replace("@W", &p.w.to_string())
            .replace("@H", &p.h.to_string())
            .replace("@F", &p.fmt.to_string());
        all.insert(0, ("stub_jpeg.v".to_owned(), text));
    }
    if let Some(f) = fault {
        let hits: usize = all.iter().map(|(_, t)| t.matches(f.from).count()).sum();
        assert_eq!(hits, 1, "the fault `{}` applies {hits} times", f.from);
        for (_, text) in &mut all {
            *text = text.replace(f.from, f.to);
        }
    }
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let mut files = Vec::new();
    for (path, text) in &all {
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
    let params = [
        ("DW", cfg.dw),
        ("AW", 32),
        ("H_ACTIVE", cfg.h[0]),
        ("H_FP", cfg.h[1]),
        ("H_SYNC", cfg.h[2]),
        ("H_BP", cfg.h[3]),
        ("V_ACTIVE", cfg.v[0]),
        ("V_FP", cfg.v[1]),
        ("V_SYNC", cfg.v[2]),
        ("V_BP", cfg.v[3]),
        ("LINES", cfg.lines),
        ("LB_PIX", cfg.lb_pix),
        ("BORDER", u32::from(cfg.border)),
        ("EN_JPEG", cfg.dec & 1),
        ("EN_MPEG2", cfg.dec >> 1 & 1),
        ("EN_H264", cfg.dec >> 2 & 1),
        ("DEC_TW", cfg.tw),
        ("DEC_TH", cfg.th),
        ("LAYERS", cfg.layers),
    ];
    let lay_names = [
        ("JPEG_TW", "JPEG_TH"),
        ("MPEG2_TW", "MPEG2_TH"),
        ("H264_TW", "H264_TH"),
    ];
    let lays: Vec<(&str, u32)> = cfg
        .dec_lay
        .iter()
        .flat_map(|l| {
            l.iter()
                .zip(lay_names)
                .flat_map(|(&(tw, th), (nw, nh))| [(nw, tw), (nh, th)])
        })
        .collect();
    let mut options = ElabOptions::new(Dialect::Verilog2005).with_top("gpu2d");
    let values: Vec<(&str, String)> = params
        .iter()
        .chain(&lays)
        .map(|(n, v)| (*n, v.to_string()))
        .collect();
    for (name, value) in &values {
        options = options.with_param(*name, value.as_str());
    }
    let refs: Vec<_> = files.iter().collect();
    let design = elaborate(&refs, &options, &mut diags);
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    design.expect("a design")
}

/// A small, deterministic generator.
#[derive(Clone)]
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    fn range(&mut self, lo: i64, hi: i64) -> i64 {
        lo + i64::try_from(self.below(u64::try_from(hi - lo + 1).expect("a range"))).expect("small")
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }

    fn u16(&mut self) -> u16 {
        u16::try_from(self.next() >> 48).expect("sixteen bits")
    }
}

fn us(v: u64) -> usize {
    usize::try_from(v).expect("small")
}

fn i(v: u32) -> i64 {
    i64::from(v)
}

// ---------------------------------------------------------------------------
// Surfaces, commands and the reference renderer (README.md, "Commands")
// ---------------------------------------------------------------------------

const RAM_BASE: u64 = 0x8000_0000;
const RAM_SIZE: usize = 1 << 20;
/// The SDRAM model's ticks in a clock of the GPU's (100 MHz): a tick is
/// 2 ns, so that 166.7 MHz is a whole 3.
const TICKS: u64 = 5;
/// What a bridge between the GPU's clock and a faster memory's costs an
/// access that does not continue a run: two GPU clocks each way, a
/// request's synchroniser and its data's.
const CDC: u64 = 4 * TICKS;

#[derive(Clone, Copy, Debug)]
struct Surface {
    base: u64,
    stride: u32,
    w: u32,
    h: u32,
}

#[derive(Clone, Copy, Debug)]
struct Rect {
    x: i64,
    y: i64,
    w: i64,
    h: i64,
}

impl Rect {
    fn word(&self) -> u64 {
        let f = |v: i64| u64::try_from(v & 0xFFFF).expect("sixteen bits");
        f(self.x) | f(self.y) << 16 | f(self.w) << 32 | f(self.h) << 48
    }
}

#[derive(Clone, Debug)]
enum Cmd {
    Nop,
    Dst(Surface),
    Src(Surface),
    Fill(Rect, u16),
    Copy {
        dst: Rect,
        sx: i64,
        sy: i64,
        key: Option<u16>,
    },
    Scale {
        dst: Rect,
        src: Rect,
        bil: bool,
        key: Option<u16>,
    },
    Flip {
        base: u64,
        wait: bool,
    },
    WaitVsync,
    Fence(u32),
    Raw(Vec<u64>),
    /// DEC_START: a decoder, a chunk of bitstream, LAST.
    DecStart {
        dec: u32,
        addr: u64,
        len: u32,
        last: bool,
    },
    /// DEC_WAIT for a decoder's next picture.
    DecWait(u32),
    /// YUV_BLIT: from the slot given, or the decoder's current picture.
    Yuv {
        dec: u32,
        slot: Option<u32>,
        dst: Rect,
        src: Rect,
        bil: bool,
        mat: u32,
    },
    /// DEC_RELEASE: the slot given, or the current picture.
    DecRelease {
        dec: u32,
        slot: Option<u32>,
    },
    /// COPY, SCALE or YUV_BLIT blended onto the destination with an
    /// alpha (README.md, "Blending").
    Alpha(u8, Box<Cmd>),
    /// SET_SRC2: BLEND's second source.
    Src2(Surface),
    /// BLEND: the rectangle from (ax, ay) of the source and (bx, by) of
    /// the second source, mixed with an alpha, into the destination.
    Blend {
        dst: Rect,
        ax: i64,
        ay: i64,
        bx: i64,
        by: i64,
        alpha: u8,
    },
    /// SCALE or YUV_BLIT with FX (README.md, "Sub-pixel scaling"): the
    /// origin of the first sample, relative to the source rectangle, and
    /// the steps, all in 16.16.
    Fx(Fx, Box<Cmd>),
    /// DEC_START with JPEG's scale, 0 to 3 (1/1 to 1/8).
    Reduced(u32, Box<Cmd>),
}

/// A sub-pixel origin and steps, 16.16.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Fx {
    u0: i32,
    v0: i32,
    sx: u32,
    sy: u32,
}

/// The alpha's weight of the source, 0 to 256 (README.md, "Blending").
fn alpha_weight(a: u8) -> u32 {
    u32::from(a) + u32::from(a >> 7)
}

/// README.md's blend of a source pixel over an operand pixel, each
/// channel at its own width.
fn mix(src: u16, op: u16, a: u8) -> u16 {
    let w = alpha_weight(a);
    let ch = |sh: u32, m: u16| {
        let (s, o) = (u32::from((src >> sh) & m), u32::from((op >> sh) & m));
        u16::try_from((w * s + (256 - w) * o + 128) >> 8).expect("a channel") << sh
    };
    ch(11, 31) | ch(5, 63) | ch(0, 31)
}

/// A pixel written with or without an alpha.
fn put_mix(mem: &mut [u8], s: &Surface, x: i64, y: i64, c: u16, alpha: Option<u8>) {
    let c = match alpha {
        Some(a) => mix(c, px(mem, s, x, y), a),
        None => c,
    };
    put(mem, s, x, y, c);
}

/// A command's slot field: `[11]` set and the slot in `[15:12]`, or
/// nothing for the decoder's current picture.
fn slot_bits(slot: Option<u32>) -> u64 {
    slot.map_or(0, |s| 1 << 11 | u64::from(s) << 12)
}

fn surface_words(op: u64, s: &Surface) -> Vec<u64> {
    vec![
        op | (s.base & 0xFFFF_FFFF) << 32,
        u64::from(s.stride) | u64::from(s.w) << 16 | u64::from(s.h) << 32,
    ]
}

impl Cmd {
    fn words(&self) -> Vec<u64> {
        let key = |k: Option<u16>| k.map_or(0, |c| 1 << 8 | u64::from(c) << 16);
        match self {
            Cmd::Nop => vec![0],
            Cmd::Dst(s) => surface_words(1, s),
            Cmd::Src(s) => surface_words(2, s),
            Cmd::Fill(r, c) => vec![3 | u64::from(*c) << 16, r.word()],
            Cmd::Copy {
                dst,
                sx,
                sy,
                key: k,
            } => vec![
                4 | key(*k),
                dst.word(),
                Rect {
                    x: *sx,
                    y: *sy,
                    w: 0,
                    h: 0,
                }
                .word(),
            ],
            Cmd::Scale {
                dst,
                src,
                bil,
                key: k,
            } => vec![5 | key(*k) | u64::from(*bil) << 9, dst.word(), src.word()],
            Cmd::Flip { base, wait } => vec![6 | u64::from(*wait) << 8 | base << 32],
            Cmd::WaitVsync => vec![7],
            Cmd::Fence(v) => vec![8 | u64::from(*v) << 32],
            Cmd::Raw(w) => w.clone(),
            Cmd::DecStart {
                dec,
                addr,
                len,
                last,
            } => vec![
                0x10 | u64::from(*dec) << 8 | u64::from(*last) << 12 | (addr & 0xFFFF_FFFF) << 32,
                u64::from(*len),
            ],
            Cmd::DecWait(dec) => vec![0x11 | u64::from(*dec) << 8],
            Cmd::Yuv {
                dec,
                slot,
                dst,
                src,
                bil,
                mat,
            } => vec![
                0x12 | u64::from(*dec) << 8
                    | u64::from(*bil) << 10
                    | slot_bits(*slot)
                    | u64::from(*mat) << 16,
                dst.word(),
                src.word(),
            ],
            Cmd::DecRelease { dec, slot } => vec![0x13 | u64::from(*dec) << 8 | slot_bits(*slot)],
            Cmd::Alpha(a, c) => {
                let mut w = c.words();
                w[0] |= 1 << 32 | u64::from(*a) << 40;
                w
            }
            Cmd::Src2(s) => surface_words(0x0A, s),
            Cmd::Fx(f, c) => {
                let mut w = c.words();
                w[0] |= 1 << 33;
                w.push(u64::from(f.u0.cast_unsigned()) | u64::from(f.v0.cast_unsigned()) << 32);
                w.push(u64::from(f.sx) | u64::from(f.sy) << 32);
                w
            }
            Cmd::Reduced(k, c) => {
                let mut w = c.words();
                w[0] |= u64::from(*k) << 13;
                w
            }
            Cmd::Blend {
                dst,
                ax,
                ay,
                bx,
                by,
                alpha,
            } => {
                let f = |v: i64| u64::try_from(v & 0xFFFF).expect("sixteen bits");
                vec![
                    9 | u64::from(*alpha) << 40,
                    dst.word(),
                    f(*ax) | f(*ay) << 16 | f(*bx) << 32 | f(*by) << 48,
                ]
            }
        }
    }
}

/// The renderer's state: the surfaces, and what a command did.
#[derive(Clone, Debug, Default)]
struct RefState {
    dst: Option<Surface>,
    src: Option<Surface>,
    src2: Option<Surface>,
    /// The decoders built (`Config::dec`).
    dec_en: u32,
    /// The pictures each decoder's DEC_WAITs take, in order, as the
    /// probe saw them in memory; none left means the stream ended.
    pics: [VecDeque<Pic>; 3],
    /// The slots taken and not given back: (decoder, picture).
    held: Vec<(u32, Pic)>,
    /// Each decoder's current picture: the slot its last DEC_WAIT took.
    cur: [Option<u32>; 3],
    /// A DEC_WAIT on this decoder halts on a refusal (the test says so).
    refuse: [bool; 3],
}

impl RefState {
    fn held_pic(&self, dec: u32, slot: u32) -> Option<&Pic> {
        self.held
            .iter()
            .find(|(d, p)| *d == dec && p.slot == slot)
            .map(|(_, p)| p)
    }

    /// The slot a YUV_BLIT or DEC_RELEASE acts on: `Ok(None)` for none.
    fn slot_of(&self, dec: u32, slot: Option<u32>) -> Result<Option<u32>, Halt> {
        match slot {
            Some(s) if self.held_pic(dec, s).is_none() => Err(Halt::BadSlot),
            Some(s) => Ok(Some(s)),
            None => Ok(self.cur[us(u64::from(dec))]),
        }
    }

    fn built(&self, dec: u32) -> Result<(), Halt> {
        if dec < 3 && self.dec_en >> dec & 1 != 0 {
            Ok(())
        } else {
            Err(Halt::NoDecoder)
        }
    }
}

/// An error a command stops the GPU with (README.md, "Errors").
#[derive(Clone, Copy, Debug, PartialEq)]
enum Halt {
    Opcode,
    Wide,
    Outside,
    NoDecoder,
    Refused,
    BadSlot,
}

impl Halt {
    fn code(self) -> u64 {
        match self {
            Halt::Opcode => 1,
            Halt::Wide => 2,
            Halt::Outside => 3,
            Halt::NoDecoder => 4,
            Halt::Refused => 5,
            Halt::BadSlot => 6,
        }
    }
}

fn px(mem: &[u8], s: &Surface, x: i64, y: i64) -> u16 {
    let a = us(s.base - RAM_BASE) + us(u64::try_from(y * i(s.stride) + 2 * x).expect("inside"));
    u16::from_le_bytes([mem[a], mem[a + 1]])
}

fn put(mem: &mut [u8], s: &Surface, x: i64, y: i64, c: u16) {
    let a = us(s.base - RAM_BASE) + us(u64::try_from(y * i(s.stride) + 2 * x).expect("inside"));
    mem[a..a + 2].copy_from_slice(&c.to_le_bytes());
}

/// COPY's and FILL's clip (README.md, "Clipping"): both corners moved in
/// by the most either is off the top or left, then the size cut to what
/// fits both surfaces. FILL is the copy of a surface onto itself.
fn clip(d: &Surface, s: &Surface, r: Rect, sx: i64, sy: i64) -> Option<(Rect, i64, i64)> {
    let ox = 0.max(-r.x).max(-sx);
    let oy = 0.max(-r.y).max(-sy);
    let (dx, sx, dy, sy) = (r.x + ox, sx + ox, r.y + oy, sy + oy);
    let w = (r.w - ox).min(i(d.w) - dx).min(i(s.w) - sx);
    let h = (r.h - oy).min(i(d.h) - dy).min(i(s.h) - sy);
    (w > 0 && h > 0).then_some((Rect { x: dx, y: dy, w, h }, sx, sy))
}

/// The four neighbours' weights and positions of one destination
/// coordinate (README.md, "The arithmetic"): the top-left sample, whether
/// the next one is the same (clamped), and the 8-bit fraction.
///
/// `org` is the origin of the first sample (0 but with FX): the sample
/// is at `org + step / 2 + i * step`, and with FX it may be anywhere, so
/// both filters clamp to the rectangle (which without FX never matters
/// to nearest, and to bilinear only at its last column).
fn sample(org: i64, step: u64, i: i64, size: i64, bil: bool) -> (i64, bool, u64) {
    let step = i64::try_from(step).expect("fits");
    let u = org + step / 2 + i * step;
    if !bil {
        return ((u >> 16).clamp(0, size - 1), true, 0);
    }
    let v = u - 32768;
    let x0 = v >> 16;
    let f = u64::try_from((v >> 8) & 255).expect("a byte");
    if v < 0 {
        (0, true, f)
    } else if x0 >= size - 1 {
        (size - 1, true, f)
    } else {
        (x0, false, f)
    }
}

/// One channel by the README's formula.
fn blend(c: [u64; 4], fx: u64, fy: u64) -> u64 {
    (c[0] * (256 - fx) * (256 - fy)
        + c[1] * fx * (256 - fy)
        + c[2] * (256 - fx) * fy
        + c[3] * fx * fy
        + 32768)
        >> 16
}

/// SCALE's resampling (README.md, "The arithmetic") of a source given
/// as `get(x, y)` relative to the source rectangle, into the destination
/// rectangle clipped to `d`: the pixels to write. With `key` and
/// nearest, a sample of the key colour is left out.
fn resample(
    d: &Surface,
    dst: Rect,
    src: Rect,
    bil: bool,
    key: Option<u16>,
    get: &dyn Fn(i64, i64) -> u16,
) -> Vec<(i64, i64, u16)> {
    resample_fx(d, dst, src, bil, key, None, get)
}

/// `resample`, with FX's origin and steps where they are given.
fn resample_fx(
    d: &Surface,
    dst: Rect,
    src: Rect,
    bil: bool,
    key: Option<u16>,
    fx: Option<Fx>,
    get: &dyn Fn(i64, i64) -> u16,
) -> Vec<(i64, i64, u16)> {
    let (u0, v0, step_x, step_y) = match fx {
        Some(f) => (
            i64::from(f.u0),
            i64::from(f.v0),
            u64::from(f.sx & 0x3FFF_FFFF),
            u64::from(f.sy & 0x3FFF_FFFF),
        ),
        None => (
            0,
            0,
            (u64::try_from(src.w).expect("w") << 16) / u64::try_from(dst.w).expect("w"),
            (u64::try_from(src.h).expect("h") << 16) / u64::try_from(dst.h).expect("h"),
        ),
    };
    let (i0, i1) = (0.max(-dst.x), dst.w.min(i(d.w) - dst.x));
    let (j0, j1) = (0.max(-dst.y), dst.h.min(i(d.h) - dst.y));
    let mut out = Vec::new();
    for j in j0..j1 {
        let (y0, ys, fy) = sample(v0, step_y, j, src.h, bil);
        let y1 = if ys { y0 } else { y0 + 1 };
        for ii in i0..i1 {
            let (x0, xs, fx) = sample(u0, step_x, ii, src.w, bil);
            let x1 = if xs { x0 } else { x0 + 1 };
            let n = [get(x0, y0), get(x1, y0), get(x0, y1), get(x1, y1)];
            if !bil && Some(n[0]) == key {
                continue;
            }
            let ch = |sh: u32, m: u16| {
                let c = n.map(|p| u64::from((p >> sh) & m));
                u16::try_from(blend(c, fx, fy)).expect("a channel") << sh
            };
            out.push((dst.x + ii, dst.y + j, ch(11, 31) | ch(5, 63) | ch(0, 31)));
        }
    }
    out
}

/// One command on the expected memory. `Err` is the error it halts with.
fn render(mem: &mut [u8], st: &mut RefState, cmd: &Cmd, lb_pix: u32) -> Result<(), Halt> {
    render_with(mem, st, cmd, lb_pix, None, None)
}

/// `render`, blending with `alpha` where it is given (README.md,
/// "Blending"): as if every source pixel and every destination pixel
/// were read before anything is written.
fn render_with(
    mem: &mut [u8],
    st: &mut RefState,
    cmd: &Cmd,
    lb_pix: u32,
    alpha: Option<u8>,
    fx: Option<Fx>,
) -> Result<(), Halt> {
    // A blended SCALE or YUV_BLIT reads its destination row whole: at
    // most LB_PIX - 4 pixels.
    let wide_dst = |dst: &Rect| alpha.is_some() && dst.w > i(lb_pix) - 4;
    match cmd {
        Cmd::Alpha(a, c) => return render_with(mem, st, c, lb_pix, Some(*a), fx),
        Cmd::Fx(f, c) => return render_with(mem, st, c, lb_pix, alpha, Some(*f)),
        Cmd::Reduced(_, c) => return render_with(mem, st, c, lb_pix, alpha, fx),
        Cmd::Src2(s) => st.src2 = Some(*s),
        Cmd::Blend {
            dst,
            ax,
            ay,
            bx,
            by,
            alpha: a,
        } => {
            let (d, s, s2) = (
                st.dst.expect("a destination"),
                st.src.expect("a source"),
                st.src2.expect("a second source"),
            );
            let ox = 0.max(-dst.x).max(-ax).max(-bx);
            let oy = 0.max(-dst.y).max(-ay).max(-by);
            let (dx, dy) = (dst.x + ox, dst.y + oy);
            let (ax, ay, bx, by) = (ax + ox, ay + oy, bx + ox, by + oy);
            let w = (dst.w - ox)
                .min(i(d.w) - dx)
                .min(i(s.w) - ax)
                .min(i(s2.w) - bx);
            let h = (dst.h - oy)
                .min(i(d.h) - dy)
                .min(i(s.h) - ay)
                .min(i(s2.h) - by);
            if w > 0 && h > 0 {
                let mut pix = Vec::new();
                for y in 0..h {
                    for x in 0..w {
                        pix.push(mix(
                            px(mem, &s, ax + x, ay + y),
                            px(mem, &s2, bx + x, by + y),
                            *a,
                        ));
                    }
                }
                for y in 0..h {
                    for x in 0..w {
                        put(
                            mem,
                            &d,
                            dx + x,
                            dy + y,
                            pix[us(u64::try_from(y * w + x).expect("index"))],
                        );
                    }
                }
            }
        }
        Cmd::Nop | Cmd::Flip { .. } | Cmd::WaitVsync | Cmd::Fence(_) => {}
        Cmd::Dst(s) => st.dst = Some(*s),
        Cmd::Src(s) => st.src = Some(*s),
        Cmd::Raw(w) => match w[0] & 0xFF {
            0 | 7 | 8 => {}
            // The decoders' commands, here only to name one not built.
            0x10..=0x13 => st.built(u32::try_from(w[0] >> 8 & 3).expect("two bits"))?,
            _ => return Err(Halt::Opcode),
        },
        Cmd::DecStart { dec, .. } => st.built(*dec)?,
        Cmd::DecWait(dec) => {
            st.built(*dec)?;
            let d = us(u64::from(*dec));
            if st.refuse[d] {
                return Err(Halt::Refused);
            }
            if let Some(p) = st.pics[d].pop_front() {
                st.cur[d] = Some(p.slot);
                st.held
                    .retain(|(hd, hp)| !(*hd == *dec && hp.slot == p.slot));
                st.held.push((*dec, p));
            }
        }
        Cmd::DecRelease { dec, slot } => {
            st.built(*dec)?;
            if let Some(s) = st.slot_of(*dec, *slot)? {
                st.held.retain(|(hd, hp)| !(*hd == *dec && hp.slot == s));
                let d = us(u64::from(*dec));
                if st.cur[d] == Some(s) {
                    st.cur[d] = None;
                }
            }
        }
        Cmd::Yuv {
            dec,
            slot,
            dst,
            src,
            bil,
            mat,
        } => {
            st.built(*dec)?;
            let Some(s) = st.slot_of(*dec, *slot)? else {
                return Ok(());
            };
            let pic = st.held_pic(*dec, s).expect("held").clone();
            let d = st.dst.expect("a destination");
            if dst.w == 0 || dst.h == 0 || src.w == 0 || src.h == 0 {
                return Ok(());
            }
            if src.x < 0 || src.y < 0 || src.x + src.w > i(pic.w) || src.y + src.h > i(pic.h) {
                return Err(Halt::Outside);
            }
            if src.w > i(lb_pix) - 7 || src.h > 16383 || wide_dst(dst) {
                return Err(Halt::Wide);
            }
            let k = ycc_constants(*mat);
            let get = |x: i64, y: i64| pic.rgb(src.x + x, src.y + y, *mat, &k);
            for (x, y, c) in resample_fx(&d, *dst, *src, *bil, None, fx, &get) {
                put_mix(mem, &d, x, y, c, alpha);
            }
        }
        Cmd::Fill(r, c) => {
            let d = st.dst.expect("a destination");
            if let Some((r, _, _)) = clip(&d, &d, *r, r.x, r.y) {
                for y in r.y..r.y + r.h {
                    for x in r.x..r.x + r.w {
                        put(mem, &d, x, y, *c);
                    }
                }
            }
        }
        Cmd::Copy { dst, sx, sy, key } => {
            let (d, s) = (st.dst.expect("a destination"), st.src.expect("a source"));
            if let Some((r, sx, sy)) = clip(&d, &s, *dst, *sx, *sy) {
                // As if the whole source were read first.
                let mut pix = Vec::new();
                for y in 0..r.h {
                    for x in 0..r.w {
                        pix.push(px(mem, &s, sx + x, sy + y));
                    }
                }
                for y in 0..r.h {
                    for x in 0..r.w {
                        let c = pix[us(u64::try_from(y * r.w + x).expect("index"))];
                        if Some(c) != *key {
                            put_mix(mem, &d, r.x + x, r.y + y, c, alpha);
                        }
                    }
                }
            }
        }
        Cmd::Scale { dst, src, bil, key } => {
            let (d, s) = (st.dst.expect("a destination"), st.src.expect("a source"));
            if dst.w == 0 || dst.h == 0 || src.w == 0 || src.h == 0 {
                return Ok(());
            }
            if src.x < 0 || src.y < 0 || src.x + src.w > i(s.w) || src.y + src.h > i(s.h) {
                return Err(Halt::Outside);
            }
            if src.w > i(lb_pix) - 3 || src.h > 16383 || wide_dst(dst) {
                return Err(Halt::Wide);
            }
            let out = {
                let get = |x: i64, y: i64| px(mem, &s, src.x + x, src.y + y);
                resample_fx(&d, *dst, *src, *bil, *key, fx, &get)
            };
            for (x, y, c) in out {
                put_mix(mem, &d, x, y, c, alpha);
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// The memory model
// ---------------------------------------------------------------------------

/// How fast the memory answers.
#[derive(Clone, Copy, Debug)]
enum Pace {
    /// Answers once `min` clocks have passed, then each clock with a
    /// chance of `stall` percent of waiting another.
    Random { min: u32, stall: u64 },
    /// Shaped like the board's W9825G6KH (16 bits, 100 MHz) behind a
    /// controller that a 64-bit request/ready port reaches through a
    /// bridge. **This is a model of the bandwidth, not of `sdram_burst`**:
    ///
    /// * a doubleword is four 16-bit words: 4 clocks of data;
    /// * a request that continues the one before it (the next doubleword,
    ///   same direction, asked for within 4 clocks of the last transfer)
    ///   is answered 4 clocks after that transfer: the bridge keeps the
    ///   burst going, reading ahead or draining posted writes, so the
    ///   port's own gap between requests costs nothing;
    /// * any other read is answered 4 + 5 clocks after it is seen, for
    ///   the data, the CAS latency (3) and the controller (2); any other
    ///   write 4 + 1;
    /// * a request to a bank whose open row is another costs 4 more
    ///   (tRP + tRCD, 2 + 2 clocks at 100 MHz); rows are 1 KiB, banks the
    ///   next two address bits (`sdram_burst`'s {row, bank, column});
    /// * every 780 clocks (7.8 µs) a refresh takes 8 clocks, closes every
    ///   row and ends any burst;
    /// * another master (the CPU) holds the memory for `other` percent of
    ///   all clocks, in accesses of 10 clocks begun at random, each
    ///   ending any burst and closing a row;
    /// * while the memory is busy with a refresh or the other master, a
    ///   waiting request's answer moves a clock later for each clock.
    Sdram { other: u64 },
    /// Every write answered `min` clocks after it is seen, every read in
    /// the clock after: slow enough that a decoder's write queue fills,
    /// with the display still fed.
    SlowWrites { min: u32 },
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Req {
    addr: u64,
    we: bool,
    wdata: u64,
    be: u64,
}

struct Memory {
    ram: Vec<u8>,
    /// One bit a doubleword: the GPU may read it.
    readable: Vec<bool>,
    pace: Pace,
    rng: Rng,
    pending: Option<Req>,
    /// Clocks the pending request has waited, and what it costs; for the
    /// SDRAM model, the clock it is due instead.
    waited: u32,
    cost: u32,
    due: u64,
    // The SDRAM model's state, its times in ticks of 2 ns (`TICKS` a
    // clock of the GPU's 100 MHz): the last transfer's address,
    // direction, clock and the tick its data was ready.
    last: Option<(u64, bool, u64, u64)>,
    /// Ticks of the SDRAM's own clock: 5 at 100 MHz (the GPU's clock),
    /// 3 at 166.7 MHz. Anything but 5 also puts a bridge across the two
    /// clocks, `CDC` ticks on every access that does not continue a run.
    mt: u64,
    rows: [Option<u64>; 4],
    busy_until: u64,
    next_refresh: u64,
    // Counts.
    reads: u64,
    writes: u64,
    /// How the SDRAM model took the last request it saw first: 0 a run
    /// continued, 1 a fresh access to an open row, 2 a row opened. Taken
    /// (and cleared) by a probe that counts them.
    class: Option<u8>,
    error: Option<String>,
    /// `sdram_burst` itself answering instead of the pace, with RAM kept
    /// as the bench's copy (`RealMem`).
    real: Option<Box<RealMem>>,
}

impl Memory {
    /// A memory of `size` bytes from `RAM_BASE`.
    fn sized(pace: Pace, seed: u64, size: usize) -> Memory {
        let mut rng = Rng(seed | 1);
        let ram = (0..size).map(|_| (rng.next() >> 56) as u8).collect();
        Memory {
            ram,
            readable: vec![false; size / 8],
            pace,
            rng,
            pending: None,
            waited: 0,
            cost: 0,
            due: 0,
            last: None,
            mt: TICKS,
            rows: [None; 4],
            busy_until: 0,
            next_refresh: 780 * TICKS,
            reads: 0,
            writes: 0,
            class: None,
            error: None,
            real: None,
        }
    }

    /// Lets the GPU read the doublewords holding bytes `a .. a + n`.
    fn allow(&mut self, a: u64, n: u64) {
        let lo = us((a - RAM_BASE) / 8);
        let hi = us((a - RAM_BASE + n).div_ceil(8));
        for w in &mut self.readable[lo..hi] {
            *w = true;
        }
    }

    fn allow_surface(&mut self, s: &Surface) {
        self.allow(s.base, u64::from(s.stride) * u64::from(s.h));
    }

    /// The tick the SDRAM model answers a request first seen at tick
    /// `now`. At 100 MHz (`mt` = `TICKS`) every figure is the README's
    /// in clocks; at another memory clock the same figures count the
    /// memory's clocks, and a run's next doubleword is ready four of
    /// them after the last one was (the bridge holding at most that one
    /// ahead of the port), not after its transfer. A request continues a
    /// run if it comes within four clocks of the memory or of the GPU,
    /// whichever is longer: the bridge, on the GPU's side, keeps a burst
    /// going across the port's own gap at either clock.
    fn sdram_due(&mut self, r: &Req, now: u64) -> u64 {
        let off = r.addr - RAM_BASE;
        let bank = us((off >> 10) & 3);
        let row = off >> 12;
        let open = self.rows[bank] == Some(row);
        self.rows[bank] = Some(row);
        let mt = self.mt;
        match self.last {
            Some((a, we, t, ready))
                if a + 8 == r.addr && we == r.we && now <= t + 4 * mt.max(TICKS) && open =>
            {
                self.class = Some(0);
                now.max(t).max(ready + 4 * mt)
            }
            _ => {
                self.class = Some(if open { 1 } else { 2 });
                let cdc = if mt == TICKS { 0 } else { CDC };
                now + cdc + (3 + if r.we { 1 } else { 5 } + if open { 0 } else { 4 }) * mt
            }
        }
    }

    /// The memory's clock: the request the GPU presents (if any) and
    /// whether it is answered at this edge, and with what.
    fn cycle(&mut self, now: u64, req: Option<Req>) -> Result<Option<u64>, String> {
        if self.real.is_some() {
            return self.real_cycle(now, req);
        }
        // The SDRAM model's time, in ticks.
        let tk = now * TICKS;
        if let Pace::Sdram { other } = self.pace {
            if tk >= self.next_refresh {
                self.next_refresh += 780 * TICKS;
                self.busy_until = self.busy_until.max(tk) + 8 * TICKS;
                self.rows = [None; 4];
                self.last = None;
            }
            // Begun with a chance q a free clock, a 10-clock access keeps
            // the memory busy 10q / (1 + 10q) of the time: `other` percent
            // for q = other / (10 (100 - other)).
            if tk >= self.busy_until && self.rng.below(10 * (100 - other)) < other {
                self.busy_until = tk + 10 * TICKS;
                self.rows[us(self.rng.below(4))] = None;
                self.last = None;
            }
        }
        let Some(r) = req else {
            if self.pending.is_some() {
                return Err(format!("clock {now}: a request was withdrawn before ready"));
            }
            return Ok(None);
        };
        match self.pending {
            Some(p) if p != r => {
                return Err(format!(
                    "clock {now}: a request changed before ready: {p:x?} became {r:x?}"
                ));
            }
            Some(_) => self.waited += 1,
            None => {
                let off = r
                    .addr
                    .checked_sub(RAM_BASE)
                    .filter(|o| *o + 8 <= self.ram.len() as u64);
                let Some(off) = off else {
                    return Err(format!("clock {now}: {:#x} is not RAM", r.addr));
                };
                if r.addr % 8 != 0 {
                    return Err(format!("clock {now}: {:#x} is not aligned", r.addr));
                }
                if !r.we && !self.readable[us(off / 8)] {
                    return Err(format!(
                        "clock {now}: a read of {:#x}, which the GPU had no business reading",
                        r.addr
                    ));
                }
                self.pending = Some(r);
                self.waited = 0;
                match self.pace {
                    Pace::Random { min, .. } => self.cost = min,
                    Pace::SlowWrites { min } => self.cost = if r.we { min } else { 0 },
                    Pace::Sdram { .. } => self.due = self.sdram_due(&r, tk),
                }
            }
        }
        let answer = match self.pace {
            Pace::Random { stall, .. } => self.waited >= self.cost && !self.rng.chance(stall),
            Pace::SlowWrites { .. } => self.waited >= self.cost,
            Pace::Sdram { .. } => {
                if tk < self.busy_until {
                    self.due += TICKS;
                }
                tk >= self.due && tk >= self.busy_until
            }
        };
        if !answer {
            return Ok(None);
        }
        self.pending = None;
        // At 100 MHz a run's next doubleword counts from the transfer, as
        // it always has; at another clock, from when the data was ready.
        let ready = if self.mt == TICKS {
            tk
        } else {
            self.due.min(tk)
        };
        self.last = Some((r.addr, r.we, tk, ready));
        let base = us(r.addr - RAM_BASE);
        if r.we {
            for lane in 0..8 {
                if r.be >> lane & 1 != 0 {
                    self.ram[base + lane] = r.wdata.to_le_bytes()[lane];
                }
            }
            self.writes += 1;
            Ok(Some(0))
        } else {
            self.reads += 1;
            let mut b = [0u8; 8];
            b.copy_from_slice(&self.ram[base..base + 8]);
            Ok(Some(u64::from_le_bytes(b)))
        }
    }
}

impl Memory {
    /// `cycle` with `sdram_burst` answering: the same rules held of the
    /// GPU's requests, and every doubleword the controller reads back held
    /// to what the GPU wrote there.
    fn real_cycle(&mut self, now: u64, req: Option<Req>) -> Result<Option<u64>, String> {
        match (req, self.pending) {
            (None, Some(_)) => {
                return Err(format!("clock {now}: a request was withdrawn before ready"));
            }
            (Some(r), Some(p)) if p != r => {
                return Err(format!(
                    "clock {now}: a request changed before ready: {p:x?} became {r:x?}"
                ));
            }
            (Some(r), None) => {
                let off = r
                    .addr
                    .checked_sub(RAM_BASE)
                    .filter(|o| *o + 8 <= self.ram.len() as u64);
                let Some(off) = off else {
                    return Err(format!("clock {now}: {:#x} is not RAM", r.addr));
                };
                if r.addr % 8 != 0 {
                    return Err(format!("clock {now}: {:#x} is not aligned", r.addr));
                }
                if !r.we && !self.readable[us(off / 8)] {
                    return Err(format!(
                        "clock {now}: a read of {:#x}, which the GPU had no business reading",
                        r.addr
                    ));
                }
                self.pending = Some(r);
                // The part learns from the bench's RAM what the GPU has not
                // written and this request may bring: a read's group of four
                // doublewords (the bridge reads ahead), a write's own.
                let real = self.real.as_mut().expect("the controller");
                let dw = us(off / 8);
                let last = if r.we {
                    dw
                } else {
                    (dw | 3).min(real.written.len() - 1)
                };
                for d in dw..=last {
                    if real.written[d] {
                        continue;
                    }
                    for i in 0..4 {
                        let a = 8 * d + 2 * i;
                        let word = u32::try_from(a / 2).expect("a word of the part");
                        real.model
                            .mem
                            .insert(word, u16::from_le_bytes([self.ram[a], self.ram[a + 1]]));
                    }
                }
            }
            _ => {}
        }
        let real = self.real.as_mut().expect("the controller");
        let Some(v) = real.step(req)? else {
            return Ok(None);
        };
        let Some(r) = req else {
            return Err(format!("clock {now}: the bridge answered no request"));
        };
        self.pending = None;
        let base = us(r.addr - RAM_BASE);
        if r.we {
            for lane in 0..8 {
                if r.be >> lane & 1 != 0 {
                    self.ram[base + lane] = r.wdata.to_le_bytes()[lane];
                }
            }
            real.written[base / 8] = true;
            self.writes += 1;
            Ok(Some(0))
        } else {
            let mut b = [0u8; 8];
            b.copy_from_slice(&self.ram[base..base + 8]);
            let want = u64::from_le_bytes(b);
            if v != want {
                return Err(format!(
                    "clock {now}: sdram_burst gave {v:#018x} at {:#x}, which holds {want:#018x}",
                    r.addr
                ));
            }
            self.reads += 1;
            Ok(Some(v))
        }
    }
}

// ---------------------------------------------------------------------------
// The display client
// ---------------------------------------------------------------------------

/// What the display was showing a frame with: the active configuration,
/// read at the vertical blanking it was taken at.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Scan {
    en: bool,
    base: u64,
    stride: u64,
    whi: u64,
    wsz: u64,
    wrap: bool,
    /// The layer mode's configuration, if the frame was in it.
    lay: Option<Layers>,
}

/// One display layer (README.md, "Display layers").
#[derive(Clone, Copy, Debug, PartialEq, Default)]
struct Layer {
    en: bool,
    bil: bool,
    alpha: u8,
    base: u64,
    stride: u32,
    w: u32,
    h: u32,
    /// The origin, signed 16.16, and the steps, 1.16.
    ox: i32,
    oy: i32,
    sx: u32,
    sy: u32,
}

/// The layer mode: the background and the two layers, 1 over 0.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
struct Layers {
    bg: u16,
    l: [Layer; 2],
}

impl Layer {
    /// A layer showing surface `s` from its pixel (x, y) at 1:1.
    fn of(s: &Surface, x: i32, y: i32) -> Layer {
        Layer {
            en: true,
            bil: false,
            alpha: 255,
            base: s.base,
            stride: s.stride,
            w: s.w,
            h: s.h,
            ox: x << 16,
            oy: y << 16,
            sx: 1 << 16,
            sy: 1 << 16,
        }
    }

    /// Its sample for output pixel (i, j), or `None` where it does not
    /// cover it: README.md's arithmetic, written again.
    fn sample(&self, mem: &[u8], i: i64, j: i64) -> Option<u16> {
        if !self.en || self.w == 0 || self.h == 0 {
            return None;
        }
        let u = i64::from(self.ox) + i64::from(self.sx >> 1) + i * i64::from(self.sx);
        let v = i64::from(self.oy) + i64::from(self.sy >> 1) + j * i64::from(self.sy);
        let (w, h) = (i64::from(self.w), i64::from(self.h));
        if u < 0 || u >= w << 16 || v < 0 || v >= h << 16 {
            return None;
        }
        // The neighbours and the weight in one direction.
        let axis = |p: i64, size: i64| -> (i64, i64, u64) {
            if !self.bil {
                return (p >> 16, p >> 16, 0);
            }
            let q = p - 32768;
            let f = u64::try_from((q >> 8) & 255).expect("a byte");
            let k = q >> 16;
            if q < 0 {
                (0, 0, f)
            } else if k >= size - 1 {
                (size - 1, size - 1, f)
            } else {
                (k, k + 1, f)
            }
        };
        let (x0, x1, fx) = axis(u, w);
        let (y0, y1, fy) = axis(v, h);
        let at = |x: i64, y: i64| {
            let a = us(self.base - RAM_BASE)
                + us(u64::try_from(y * i64::from(self.stride) + 2 * x).expect("inside"));
            u16::from_le_bytes([mem[a], mem[a + 1]])
        };
        let n = [at(x0, y0), at(x1, y0), at(x0, y1), at(x1, y1)];
        let ch = |sh: u32, m: u16| {
            let c = n.map(|p| u64::from((p >> sh) & m));
            u16::try_from(blend(c, fx, fy)).expect("a channel") << sh
        };
        Some(ch(11, 31) | ch(5, 63) | ch(0, 31))
    }
}

impl Layers {
    /// Output pixel (i, j): layer 0 over the background, layer 1 over
    /// that, each with its alpha where it covers the pixel.
    fn pixel(&self, mem: &[u8], i: i64, j: i64) -> u16 {
        let mut c = self.bg;
        for l in &self.l {
            if let Some(p) = l.sample(mem, i, j) {
                c = mix(p, c, l.alpha);
            }
        }
        c
    }
}

/// The expected frame for a configuration and a memory.
fn frame_of(cfg: &Config, scan: &Scan, mem: &[u8]) -> Vec<u16> {
    let (w, h) = (us(u64::from(cfg.h[0])), us(u64::from(cfg.v[0])));
    if !scan.en {
        return vec![cfg.border; w * h];
    }
    if let Some(lay) = &scan.lay {
        let mut out = Vec::with_capacity(w * h);
        for j in 0..cfg.v[0] {
            for i in 0..cfg.h[0] {
                out.push(lay.pixel(mem, i64::from(i), i64::from(j)));
            }
        }
        return out;
    }
    let mut out = Vec::with_capacity(w * h);
    let mut la = scan.base;
    for _ in 0..h {
        for x in 0..w {
            let a = us(la - RAM_BASE) + 2 * x;
            out.push(u16::from_le_bytes([mem[a], mem[a + 1]]));
        }
        la += scan.stride;
        if scan.wrap && la >= scan.whi {
            la -= scan.wsz;
        }
    }
    out
}

#[derive(Default)]
struct Video {
    /// Pixel clocks since the first start of frame.
    k: Option<u64>,
    /// Frames queued by vertical blankings, waiting for their start.
    queue: VecDeque<(Scan, Vec<u16>)>,
    /// The frame being shown.
    current: Option<(Scan, Vec<u16>)>,
    /// Frames whose every pixel was compared, with what they showed.
    frames: Vec<(Scan, Vec<u16>)>,
    pixels: u64,
    /// Count wrong pixels instead of stopping at the first: for runs
    /// that measure how late lines are, whose pixels are then wrong.
    tolerate: bool,
    wrong: u64,
    error: Option<String>,
}

// ---------------------------------------------------------------------------
// The bench
// ---------------------------------------------------------------------------

const SYS_PERIOD: u64 = 2500;
const PIX_PERIOD: u64 = 3367;

/// Register offsets (README.md, "Registers").
mod reg {
    pub(super) const ID: u32 = 0x00;
    pub(super) const VERSION: u32 = 0x04;
    pub(super) const CTRL: u32 = 0x08;
    pub(super) const STATUS: u32 = 0x0C;
    pub(super) const PEND: u32 = 0x10;
    pub(super) const EN: u32 = 0x14;
    pub(super) const CMD_BASE: u32 = 0x18;
    pub(super) const CMD_SIZE: u32 = 0x1C;
    pub(super) const CMD_HEAD: u32 = 0x20;
    pub(super) const CMD_TAIL: u32 = 0x24;
    pub(super) const FENCE: u32 = 0x28;
    pub(super) const ERR_AT: u32 = 0x2C;
    pub(super) const SCAN_CTRL: u32 = 0x30;
    pub(super) const SCAN_BASE: u32 = 0x34;
    pub(super) const SCAN_STRIDE: u32 = 0x38;
    pub(super) const SCAN_WLO: u32 = 0x3C;
    pub(super) const SCAN_WHI: u32 = 0x40;
    pub(super) const SCAN_CUR: u32 = 0x44;
    pub(super) const FRAMES: u32 = 0x48;
    pub(super) const UNDERRUNS: u32 = 0x4C;
    pub(super) const SIZE: u32 = 0x50;
    pub(super) const PARAMS: u32 = 0x54;
    pub(super) const DEC_PARAMS: u32 = 0x58;
    pub(super) const DEC_LAYOUT: u32 = 0x5C;
    pub(super) const FB_JPEG: u32 = 0x60;
    pub(super) const FB_MPEG2: u32 = 0x64;
    pub(super) const FB_H264: u32 = 0x68;
    pub(super) const DEC_STATUS: u32 = 0x6C;
    pub(super) const PIC_SIZE: u32 = 0x70;
    pub(super) const PIC_INFO: u32 = 0x74;
    pub(super) const PIC_POC: u32 = 0x78;
    pub(super) const DEC_ERR: u32 = 0x7C;
    pub(super) const DEC_HELD0: u32 = 0x80;
    pub(super) const DEC_HELD1: u32 = 0x84;
    pub(super) const LAYER_BG: u32 = 0x88;
    pub(super) const DEC_LAYOUT_JPEG: u32 = 0x8C;
    pub(super) const DEC_LAYOUT_MPEG2: u32 = 0x90;
    pub(super) const DEC_LAYOUT_H264: u32 = 0x94;

    /// Layer n's k-th register: CTRL, BASE, STRIDE, SIZE, X, Y, DX, DY.
    pub(super) const fn layer(n: u32, k: u32) -> u32 {
        0xA0 + 0x20 * n + 4 * k
    }
}

/// PEND bits.
const P_CMD: u64 = 1;
const P_VSYNC: u64 = 2;
const P_FLIP: u64 = 4;
const P_ERROR: u64 = 8;
const P_UNDER: u64 = 16;
const P_PIC: u64 = 32;
const P_DECERR: u64 = 64;

/// Where the command ring lives in every test.
const RING: u64 = RAM_BASE + 0xF_0000;
const RING_SIZE: u64 = 0x800;

struct Pins {
    clk: NetHandle,
    pix_clk: NetHandle,
    pix_ce: NetHandle,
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
    de: NetHandle,
    hs: NetHandle,
    vs: NetHandle,
    sof: NetHandle,
    sol: NetHandle,
    pixel: NetHandle,
    vsync: NetHandle,
    a_en: NetHandle,
    a_base: NetHandle,
    a_stride: NetHandle,
    a_whi: NetHandle,
    a_wsz: NetHandle,
    a_wrap: NetHandle,
}

/// What the scanout margin probe saw.
#[derive(Default)]
struct Margin {
    /// The clock each line of the current frame was wholly fetched.
    done_at: Vec<Option<u64>>,
    /// For each due line: clocks between its last word and its deadline.
    slack: Vec<i64>,
    /// Lines fetched ahead of the one due, at each deadline.
    ahead: Vec<i64>,
    late: u64,
    fl: u64,
    /// Clocks each line's fetch took, from the scanout's first request
    /// for it to its last word.
    fetch: Vec<u64>,
    /// The same for every line but a frame's first (which may read two
    /// rows a layer where the others read one): the steady state.
    fetch_rest: Vec<u64>,
    started: Option<u64>,
    busy: bool,
    /// A frame's restart has been seen: every line from here is timed.
    armed: bool,
    /// The GPU's own count of late lines when the probe armed.
    unders0: u64,
    // The probes.
    busy_net: Option<NetHandle>,
    fl_net: Option<NetHandle>,
    /// The layer mode: a line is ready once composed, and its fetch is
    /// timed from the layers' fetch starting it to its rows all read.
    layers: bool,
    lf_net: Option<NetHandle>,
    lf: u64,
    ev_hit: Option<NetHandle>,
    ev_line: Option<NetHandle>,
}

struct Bench<'d> {
    sim: Simulator<'d>,
    p: Pins,
    cfg: Config,
    now: u64,
    next_sys: u64,
    next_pix: u64,
    periods: (u64, u64),
    /// `clk` cycles so far.
    cyc: u64,
    /// `pix_ce` pattern: high one pixel clock in this many.
    ce_every: u64,
    pix_n: u64,
    ce_was: bool,
    mem: Memory,
    /// The CPU's access in progress: (offset, we, data, be).
    access: Option<(u32, bool, u64, u64)>,
    done: Option<u64>,
    video: Video,
    margin: Option<Margin>,
    /// Transfers on the master port by the arbiter's client: the scanout,
    /// the three decoders, the engine.
    xfers: [u64; 5],
    /// The decoders' probe, for the tests that build them.
    vid: Option<VidProbe>,
    /// A decoder's pace, for the `*_pace_measured` tests.
    pace: Option<PaceProbe>,
}

fn get(sim: &Simulator<'_>, n: NetHandle, what: &str) -> u64 {
    sim.get(n)
        .to_u64()
        .unwrap_or_else(|| panic!("{what} ({}) holds x or z", sim.net_name(n)))
}

impl<'d> Bench<'d> {
    fn new(design: &'d Design, cfg: Config, pace: Pace, seed: u64) -> Bench<'d> {
        Bench::with_periods(design, cfg, pace, seed, (SYS_PERIOD, PIX_PERIOD))
    }

    fn with_periods(
        design: &'d Design,
        cfg: Config,
        pace: Pace,
        seed: u64,
        periods: (u64, u64),
    ) -> Bench<'d> {
        let sim = Simulator::new(design, SimOptions::default())
            .unwrap_or_else(|d| panic!("cannot simulate: {} problem(s)", d.len()));
        let n = |name: &str| {
            let path = format!("{}.{name}", sim.top_name());
            sim.net(&path).unwrap_or_else(|| panic!("no net {path}"))
        };
        let p = Pins {
            clk: n("clk"),
            pix_clk: n("pix_clk"),
            pix_ce: n("pix_ce"),
            s_req: n("s_req"),
            s_we: n("s_we"),
            s_addr: n("s_addr"),
            s_wdata: n("s_wdata"),
            s_be: n("s_be"),
            s_rdata: n("s_rdata"),
            s_ready: n("s_ready"),
            m_req: n("m_req"),
            m_we: n("m_we"),
            m_addr: n("m_addr"),
            m_wdata: n("m_wdata"),
            m_be: n("m_be"),
            m_rdata: n("m_rdata"),
            m_ready: n("m_ready"),
            irq: n("irq"),
            de: n("vid_de"),
            hs: n("vid_hs"),
            vs: n("vid_vs"),
            sof: n("vid_sof"),
            sol: n("vid_sol"),
            pixel: n("vid_pixel"),
            vsync: n("u_scan.vsync"),
            a_en: n("u_scan.a_en"),
            a_base: n("u_scan.a_base"),
            a_stride: n("u_scan.a_stride"),
            a_whi: n("u_scan.a_whi"),
            a_wsz: n("u_scan.a_wsz"),
            a_wrap: n("u_scan.a_wrap"),
        };
        let mut b = Bench {
            sim,
            p,
            cfg,
            now: 0,
            next_sys: periods.0,
            next_pix: periods.1 + 700,
            periods,
            cyc: 0,
            ce_every: 1,
            pix_n: 0,
            ce_was: false,
            mem: Memory::sized(pace, seed, cfg.ram),
            access: None,
            done: None,
            video: Video::default(),
            margin: None,
            xfers: [0; 5],
            vid: None,
            pace: None,
        };
        let dw = cfg.dw;
        let rst_n = b.n("rst_n");
        let pix_rst_n = b.n("pix_rst_n");
        for (n, w) in [
            (b.p.s_req, 1),
            (b.p.s_we, 1),
            (b.p.s_addr, 12),
            (b.p.s_wdata, dw),
            (b.p.s_be, dw / 8),
            (b.p.m_rdata, 64),
            (b.p.m_ready, 1),
            (b.p.clk, 1),
            (b.p.pix_clk, 1),
            (b.p.pix_ce, 1),
            (rst_n, 1),
            (pix_rst_n, 1),
        ] {
            b.sim.set(n, Logic::from_u64(0, w));
        }
        b.sim.run_for(10);
        // The decoders have registers with synchronous resets, which a
        // reset with no clock edge in it leaves unknown: give a build
        // with decoders eight clocks of reset.
        let mut extra = 0;
        if cfg.dec != 0 {
            for _ in 0..8 {
                b.sim.set(b.p.clk, Logic::from_bool(true));
                b.sim.run_for(1);
                b.sim.set(b.p.clk, Logic::from_bool(false));
                b.sim.run_for(1);
                extra += 2;
            }
        }
        b.sim.set(rst_n, Logic::from_u64(1, 1));
        b.sim.set(pix_rst_n, Logic::from_u64(1, 1));
        b.sim.set(b.p.pix_ce, Logic::from_u64(1, 1));
        b.sim.run_for(10);
        b.now = 20 + extra;
        // The first frame after reset is shown with the display off.
        let off = Scan {
            en: false,
            base: 0,
            stride: 0,
            whi: 0,
            wsz: 0,
            wrap: false,
            lay: None,
        };
        b.video.queue.push_back((off, frame_of(&cfg, &off, &[])));
        b.mem.allow(RING, RING_SIZE);
        b
    }

    fn n(&self, name: &str) -> NetHandle {
        let path = format!("{}.{name}", self.sim.top_name());
        self.sim
            .net(&path)
            .unwrap_or_else(|| panic!("no net {path}"))
    }

    fn g(&self, n: NetHandle) -> u64 {
        get(&self.sim, n, "a net")
    }

    fn set(&mut self, n: NetHandle, w: u32, v: u64) {
        self.sim.set(n, Logic::from_u64(v, w));
    }

    /// Runs one edge of either clock. `Err` is a broken rule.
    fn step(&mut self) -> Result<(), String> {
        let sys = self.next_sys <= self.next_pix;
        let at = if sys { self.next_sys } else { self.next_pix };
        if at > self.now + 2 {
            self.sim.run_for(at - 2 - self.now);
            self.now = at - 2;
        }
        if sys {
            self.sys_before()?;
        } else {
            self.pix_before();
        }
        let clk = if sys { self.p.clk } else { self.p.pix_clk };
        self.sim.run_for(1);
        self.sim.set(clk, Logic::from_bool(true));
        self.sim.run_for(1);
        self.sim.set(clk, Logic::from_bool(false));
        self.sim.run_for(1);
        self.now += 3;
        if sys {
            self.next_sys += self.periods.0;
            self.cyc += 1;
            if self.done.is_some() {
                self.access = None;
            }
        } else {
            self.next_pix += self.periods.1;
        }
        if let Some(e) = self.mem.error.take().or_else(|| self.video.error.take()) {
            return Err(e);
        }
        Ok(())
    }

    /// Everything in `clk`'s domain before its edge.
    fn sys_before(&mut self) -> Result<(), String> {
        // The CPU's port.
        let dw = self.cfg.dw;
        let (sreq, swe, soff, swd, sbe) = match self.access {
            Some((o, we, wd, be)) => (1, u64::from(we), u64::from(o), wd, be),
            None => (0, 0, 0, 0, 0),
        };
        self.set(self.p.s_req, 1, sreq);
        self.set(self.p.s_we, 1, swe);
        self.set(self.p.s_addr, 12, soff);
        self.set(self.p.s_wdata, dw, swd);
        self.set(self.p.s_be, dw / 8, sbe);
        self.set(self.p.m_ready, 1, 0);
        self.sim.run_for(1);
        self.done = None;
        if self.access.is_some() && self.g(self.p.s_ready) != 0 {
            self.done = Some(self.g(self.p.s_rdata));
        }

        // The memory's port.
        let req = (self.g(self.p.m_req) != 0).then(|| Req {
            addr: self.g(self.p.m_addr),
            we: self.g(self.p.m_we) != 0,
            wdata: if self.g(self.p.m_we) != 0 {
                self.write_data()
            } else {
                0
            },
            be: self.g(self.p.m_be),
        });
        if let Some(v) = self.mem.cycle(self.cyc, req)? {
            self.set(self.p.m_rdata, 64, v);
            self.set(self.p.m_ready, 1, 1);
            let grant = self.g(self.n_grant());
            let who = us(u64::from(grant.trailing_zeros()));
            self.xfers[who] += 1;
            if let Some(r) = req
                && r.we
            {
                self.check_write(who, r.addr)?;
                if let Some(v) = self.vid.as_mut()
                    && (1..=3).contains(&who)
                {
                    v.order[who - 1].written += 1;
                }
            }
        }
        if self.pace.is_some() {
            self.probe_pace(req.is_some());
        }
        if self.vid.is_some() {
            self.probe_decoders();
        }

        // A vertical blanking: the frame to come, as memory is now.
        if self.g(self.p.vsync) != 0 {
            let scan = Scan {
                en: self.g(self.p.a_en) != 0,
                base: self.g(self.p.a_base) << 1,
                stride: self.g(self.p.a_stride) << 3,
                whi: self.g(self.p.a_whi) << 3,
                wsz: self.g(self.p.a_wsz) << 3,
                wrap: self.g(self.p.a_wrap) != 0,
                lay: self.active_layers(),
            };
            let frame = frame_of(&self.cfg, &scan, &self.mem.ram);
            self.video.queue.push_back((scan, frame));
        }
        if self.margin.is_some() {
            self.probe_margin();
        }
        Ok(())
    }

    /// A write's data in the lanes it writes: the others may be unknown
    /// (a decoder's collector passes on whatever its decoder left in the
    /// lanes it does not write — jpeg_dec's reduced paths leave x), and
    /// are taken as zero; a lane written must be known.
    fn write_data(&self) -> u64 {
        let be = self.g(self.p.m_be);
        let mask = (0..8)
            .filter(|l| be >> l & 1 != 0)
            .fold(0u64, |m, l| m | 0xFF << (8 * l));
        let v = self.sim.get(self.p.m_wdata);
        assert!(
            v.unknown_words()[0] & mask == 0,
            "a write of x in a lane it writes: be {be:#x}"
        );
        v.value_words()[0] & mask
    }

    /// The layer mode's active configuration, if the display is in it.
    fn active_layers(&self) -> Option<Layers> {
        if self.g(self.n("u_scan.a_lay")) == 0 {
            return None;
        }
        let g = |name: &str| self.g(self.n(&format!("u_scan.{name}")));
        let (len, lbil, lalpha) = (g("a_len"), g("a_lbil"), g("a_lalpha"));
        let (lbase, lstride, lw, lh) = (g("a_lbase"), g("a_lstride"), g("a_lw"), g("a_lh"));
        let (lx, ly, ldx, ldy) = (g("a_lx"), g("a_ly"), g("a_ldx"), g("a_ldy"));
        let bits = |v: u64, k: u32, w: u32| (v >> (k * w)) & ((1 << w) - 1);
        let small = |v: u64| u32::try_from(v).expect("small");
        let l = [0, 1].map(|k| Layer {
            en: bits(len, k, 1) != 0,
            bil: bits(lbil, k, 1) != 0,
            alpha: u8::try_from(bits(lalpha, k, 8)).expect("a byte"),
            base: bits(lbase, k, 29) << 3,
            stride: small(bits(lstride, k, 13) << 3),
            w: small(bits(lw, k, 15)),
            h: small(bits(lh, k, 15)),
            ox: small(bits(lx, k, 32)).cast_signed(),
            oy: small(bits(ly, k, 32)).cast_signed(),
            sx: small(bits(ldx, k, 17)),
            sy: small(bits(ldy, k, 17)),
        });
        Some(Layers {
            bg: u16::try_from(g("a_bg")).expect("sixteen bits"),
            l,
        })
    }

    fn n_grant(&self) -> NetHandle {
        self.n("u_arb.grant")
    }

    /// The margin probe: when each line was wholly fetched, and how long
    /// before it was due.
    fn probe_margin(&mut self) {
        let mut m = self.margin.take().expect("a probe");
        let fl_net = *m.fl_net.get_or_insert_with(|| self.n("u_scan.fdone"));
        let ev_hit = *m.ev_hit.get_or_insert_with(|| self.n("u_scan.ev_hit"));
        let ev_line = *m.ev_line.get_or_insert_with(|| self.n("u_scan.ev_line"));
        let layers = m.layers;
        let busy_net = *m.busy_net.get_or_insert_with(|| {
            self.n(if layers {
                "u_scan.ly_fbusy"
            } else {
                "u_scan.busy"
            })
        });
        let busy = self.g(busy_net) != 0;
        if busy && !m.busy {
            m.started = Some(self.cyc);
        }
        m.busy = busy;
        let fl = self.g(fl_net);
        if layers {
            let lf_net = *m.lf_net.get_or_insert_with(|| self.n("u_scan.ly_fl"));
            let lf = self.g(lf_net);
            if lf == m.lf + 1
                && m.armed
                && let Some(t) = m.started.take()
            {
                m.fetch.push(self.cyc - t);
                if m.lf > 0 {
                    m.fetch_rest.push(self.cyc - t);
                }
            }
            m.lf = lf;
        }
        let va = u64::from(self.cfg.v[0]);
        if m.done_at.len() != us(va) {
            m.done_at = vec![None; us(va)];
        }
        if fl == 0 && m.fl != 0 {
            m.done_at = vec![None; us(va)];
            if !m.armed {
                m.unders0 = self.g(self.n("unders"));
            }
            m.armed = true;
        }
        if fl == m.fl + 1 && m.armed {
            m.done_at[us(m.fl)] = Some(self.cyc);
            if !layers && let Some(t) = m.started.take() {
                m.fetch.push(self.cyc - t);
                if m.fl > 0 {
                    m.fetch_rest.push(self.cyc - t);
                }
            }
        }
        m.fl = fl;
        if self.g(ev_hit) != 0 {
            let e = self.g(ev_line);
            let due = if e + 1 < va {
                Some(e + 1)
            } else if e == u64::from(self.cfg.v_total()) - 1 {
                Some(0)
            } else {
                None
            };
            if let Some(n) = due
                && m.armed
                && self.g(self.p.a_en) != 0
            {
                match m.done_at[us(n)] {
                    Some(t) => m.slack.push(i64::try_from(self.cyc - t).expect("small")),
                    None => {
                        m.late += 1;
                        m.slack.push(-1);
                    }
                }
                m.ahead
                    .push(i64::try_from(fl).expect("small") - i64::try_from(n).expect("small"));
            }
        }
        self.margin = Some(m);
    }

    /// Everything in `pix_clk`'s domain before its edge: the stream the
    /// last edge produced, if it was a pixel's, and this edge's enable.
    fn pix_before(&mut self) {
        if self.ce_was {
            self.sample();
        }
        self.pix_n += 1;
        let ce = self.pix_n.is_multiple_of(self.ce_every);
        self.set(self.p.pix_ce, 1, u64::from(ce));
        self.ce_was = ce;
    }

    fn sample(&mut self) {
        let de = self.g(self.p.de) != 0;
        let hs = self.g(self.p.hs) != 0;
        let vs = self.g(self.p.vs) != 0;
        let sof = self.g(self.p.sof) != 0;
        let sol = self.g(self.p.sol) != 0;
        // A line buffer word never written reads x: a pixel of a line
        // that was late before anything was ever written there.
        let pixel = self
            .sim
            .get(self.p.pixel)
            .to_u64()
            .map(|v| u16::try_from(v).expect("sixteen bits"));
        let cfg = self.cfg;
        let v = &mut self.video;
        if v.error.is_some() {
            return;
        }
        if v.k.is_none() {
            if !sof {
                return;
            }
            v.k = Some(0);
        }
        let k = v.k.expect("started");
        let (ht, vt) = (u64::from(cfg.h_total()), u64::from(cfg.v_total()));
        let (hp, vp) = (k % ht, (k / ht) % vt);
        let [ha, hfp, hsw, _] = cfg.h.map(u64::from);
        let [va, vfp, vsw, _] = cfg.v.map(u64::from);
        let want_de = hp < ha && vp < va;
        let want_hs = hp >= ha + hfp && hp < ha + hfp + hsw;
        let want_vs = vp >= va + vfp && vp < va + vfp + vsw;
        let want_sof = hp == 0 && vp == 0;
        let want_sol = hp == 0 && vp < va;
        // The syncs are active low at the parameters the tests use.
        let got = (de, !hs, !vs, sof, sol);
        let want = (want_de, want_hs, want_vs, want_sof, want_sol);
        if got != want {
            v.error = Some(format!(
                "pixel clock {k} ({hp}, {vp}): (de, hs, vs, sof, sol) {got:?}, not {want:?}"
            ));
            return;
        }
        if want_sof {
            if let Some(f) = v.current.take() {
                v.frames.push(f);
            }
            match v.queue.pop_front() {
                Some(f) => v.current = Some(f),
                None => {
                    v.error = Some(format!(
                        "a frame began at pixel clock {k} with no vsync before it"
                    ));
                    return;
                }
            }
            if !v.queue.is_empty() {
                v.error = Some(format!("two vsyncs before the frame at pixel clock {k}"));
                return;
            }
        }
        if de {
            let (_, frame) = v.current.as_ref().expect("a frame");
            let want = frame[us(vp * ha + hp)];
            if pixel != Some(want) && v.tolerate {
                v.wrong += 1;
            } else if pixel != Some(want) {
                let got = pixel.map_or("x".to_owned(), |p| format!("{p:#06x}"));
                v.error = Some(format!(
                    "frame {}: pixel ({hp}, {vp}) is {got}, not {want:#06x}",
                    v.frames.len()
                ));
                return;
            }
            v.pixels += 1;
        }
        v.k = Some(k + 1);
    }

    fn sys_cycle(&mut self) -> Result<(), String> {
        let c = self.cyc;
        while self.cyc == c {
            self.step()?;
        }
        Ok(())
    }

    fn idle(&mut self, cycles: u64) -> Result<(), String> {
        for _ in 0..cycles {
            self.sys_cycle()?;
        }
        Ok(())
    }

    /// One register access, start to finish.
    fn access(&mut self, off: u32, we: bool, data: u64, be: u64) -> Result<u64, String> {
        self.access = Some((off, we, data, be));
        loop {
            self.sys_cycle()?;
            if let Some(v) = self.done {
                return Ok(v);
            }
        }
    }

    /// A 32-bit register: on a 64-bit port the doubleword's half its
    /// offset names, under that half's lanes.
    fn rd(&mut self, off: u32) -> Result<u64, String> {
        if self.cfg.dw == 64 {
            let hi = off & 4 != 0;
            let v = self.access(off & !7, false, 0, if hi { 0xF0 } else { 0x0F })?;
            Ok(if hi { v >> 32 } else { v & 0xFFFF_FFFF })
        } else {
            self.access(off, false, 0, 0xF)
        }
    }

    fn wr(&mut self, off: u32, v: u64) -> Result<(), String> {
        if self.cfg.dw == 64 {
            let hi = off & 4 != 0;
            let (d, be) = if hi { (v << 32, 0xF0) } else { (v, 0x0F) };
            self.access(off & !7, true, d, be).map(|_| ())
        } else {
            self.access(off, true, v, 0xF).map(|_| ())
        }
    }

    fn irq(&self) -> bool {
        self.g(self.p.irq) != 0
    }

    /// Waits for `irq`, at most `limit` clocks.
    fn wait_irq(&mut self, limit: u64) -> Result<(), String> {
        let from = self.cyc;
        while !self.irq() {
            self.sys_cycle()?;
            if self.cyc - from > limit {
                let st = self.rd(reg::STATUS)?;
                let pend = self.rd(reg::PEND)?;
                return Err(format!(
                    "no interrupt in {limit} clocks (STATUS {st:#x}, PEND {pend:#x})"
                ));
            }
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// The driver
// ---------------------------------------------------------------------------

/// A program's view: the ring, and the expected memory beside the real.
struct Driver {
    tail: u64,
    expect: Vec<u8>,
    st: RefState,
    lb_pix: u32,
    fence: u32,
    /// The first command the GPU will halt on, by the reference.
    halt: Option<Halt>,
    /// Render only at `settle`, once the pictures the decoders gave are
    /// known: the video tests.
    defer: bool,
    pending: Vec<Cmd>,
    /// Byte ranges (offsets in RAM) `compare` leaves out: the decoders'
    /// frame regions, which only the decoders write (the bench checks
    /// that at every write) and which the test compares otherwise.
    skip: Vec<(usize, usize)>,
}

impl Driver {
    fn new(b: &mut Bench<'_>) -> Result<Driver, String> {
        b.wr(reg::CMD_BASE, RING)?;
        b.wr(reg::CMD_SIZE, RING_SIZE)?;
        b.wr(reg::CMD_TAIL, 0)?;
        b.wr(reg::EN, P_CMD | P_ERROR)?;
        b.wr(reg::CTRL, 1)?;
        Ok(Driver {
            tail: 0,
            expect: b.mem.ram.clone(),
            st: RefState {
                dec_en: b.cfg.dec,
                ..RefState::default()
            },
            lb_pix: b.cfg.lb_pix,
            fence: 0,
            halt: None,
            defer: false,
            pending: Vec::new(),
            skip: Vec::new(),
        })
    }

    /// Renders what `push` deferred, with the pictures the probe saw.
    fn settle(&mut self, b: &mut Bench<'_>) {
        if let Some(v) = b.vid.as_mut() {
            for (d, q) in v.pics.iter_mut().enumerate() {
                self.st.pics[d].extend(q.drain(..));
            }
        }
        for c in std::mem::take(&mut self.pending) {
            if self.halt.is_none()
                && let Err(h) = render(&mut self.expect, &mut self.st, &c, self.lb_pix)
            {
                self.halt = Some(h);
            }
        }
    }

    /// Puts `bytes` at `off` in RAM, real and expected, readable.
    fn place(&mut self, b: &mut Bench<'_>, off: u64, bytes: &[u8]) {
        let a = us(off);
        b.mem.ram[a..a + bytes.len()].copy_from_slice(bytes);
        self.expect[a..a + bytes.len()].copy_from_slice(bytes);
        b.mem.allow(RAM_BASE + off, bytes.len() as u64);
    }

    /// Writes commands into the ring, waiting for room, and moves the
    /// tail once; the reference renders them as it goes.
    fn push(&mut self, b: &mut Bench<'_>, cmds: &[Cmd]) -> Result<(), String> {
        let words: Vec<u64> = cmds.iter().flat_map(Cmd::words).collect();
        assert!(
            (words.len() as u64) * 8 < RING_SIZE,
            "too many commands at once"
        );
        loop {
            let head = b.rd(reg::CMD_HEAD)?;
            let free = (head + RING_SIZE - self.tail - 8) % RING_SIZE;
            if free >= words.len() as u64 * 8 {
                break;
            }
            b.idle(20)?;
        }
        for w in words {
            let a = us(RING - RAM_BASE + self.tail);
            b.mem.ram[a..a + 8].copy_from_slice(&w.to_le_bytes());
            self.expect[a..a + 8].copy_from_slice(&w.to_le_bytes());
            self.tail = (self.tail + 8) % RING_SIZE;
        }
        if self.defer {
            self.pending.extend(cmds.iter().cloned());
        } else {
            for c in cmds {
                if self.halt.is_none()
                    && let Err(h) = render(&mut self.expect, &mut self.st, c, self.lb_pix)
                {
                    self.halt = Some(h);
                }
            }
        }
        b.wr(reg::CMD_TAIL, self.tail)
    }

    /// A FENCE, and the wait for it; then every byte of memory compared.
    fn finish(&mut self, b: &mut Bench<'_>, limit: u64) -> Result<(), String> {
        self.fence += 1;
        let f = self.fence;
        self.push(b, &[Cmd::Fence(f)])?;
        loop {
            b.wait_irq(limit)?;
            let pend = b.rd(reg::PEND)?;
            if pend & P_ERROR != 0 {
                return Err(format!(
                    "the GPU halted: STATUS {:#x}, ERR_AT {:#x}, DEC_ERR {:#x}",
                    b.rd(reg::STATUS)?,
                    b.rd(reg::ERR_AT)?,
                    b.rd(reg::DEC_ERR)?
                ));
            }
            if pend & P_CMD != 0 {
                b.wr(reg::PEND, P_CMD)?;
                let got = b.rd(reg::FENCE)?;
                if got == u64::from(f) {
                    break;
                }
            }
        }
        self.settle(b);
        self.compare(b)
    }

    fn compare(&self, b: &Bench<'_>) -> Result<(), String> {
        let bad: Vec<usize> = (0..b.mem.ram.len())
            .filter(|&a| b.mem.ram[a] != self.expect[a])
            .filter(|&a| !self.skip.iter().any(|&(lo, hi)| (lo..hi).contains(&a)))
            .collect();
        if let Some(&a) = bad.first() {
            if std::env::var_os("GPU2D_SHOW_DIFFS").is_some() {
                for &a in bad.iter().take(40) {
                    eprintln!(
                        "  {:#x}: {:#04x}, not {:#04x}",
                        RAM_BASE + a as u64,
                        b.mem.ram[a],
                        self.expect[a]
                    );
                }
            }
            return Err(format!(
                "{} bytes of memory differ; the first at {:#x}: {:#04x}, not {:#04x}",
                bad.len(),
                RAM_BASE + a as u64,
                b.mem.ram[a],
                self.expect[a]
            ));
        }
        Ok(())
    }
}

/// A surface whose bytes the GPU may read.
fn surface(b: &mut Bench<'_>, off: u64, stride: u32, w: u32, h: u32) -> Surface {
    let s = Surface {
        base: RAM_BASE + off,
        stride,
        w,
        h,
    };
    b.mem.allow_surface(&s);
    s
}

/// Turns the display on with a configuration, committed for the next
/// vertical blanking.
fn show(b: &mut Bench<'_>, base: u64, stride: u64, wrap: Option<(u64, u64)>) -> Result<(), String> {
    b.wr(reg::SCAN_BASE, base)?;
    b.wr(reg::SCAN_STRIDE, stride)?;
    let (lo, hi) = wrap.unwrap_or((0, 0));
    b.wr(reg::SCAN_WLO, lo)?;
    b.wr(reg::SCAN_WHI, hi)?;
    b.wr(reg::SCAN_CTRL, 3)
}

/// Writes the layer mode's pending registers (README.md, "Display
/// layers"); a COMMIT is the caller's.
fn set_layers(b: &mut Bench<'_>, lay: &Layers) -> Result<(), String> {
    b.wr(reg::LAYER_BG, u64::from(lay.bg))?;
    for (n, l) in (0u32..).zip(&lay.l) {
        let words = [
            u64::from(l.en) | u64::from(l.bil) << 1 | u64::from(l.alpha) << 8,
            l.base & 0xFFFF_FFFF,
            u64::from(l.stride),
            u64::from(l.w) | u64::from(l.h) << 16,
            u64::from(l.ox.cast_unsigned()),
            u64::from(l.oy.cast_unsigned()),
            u64::from(l.sx),
            u64::from(l.sy),
        ];
        for (k, w) in (0u32..).zip(words) {
            b.wr(reg::layer(n, k), w)?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// The drawing tests
// ---------------------------------------------------------------------------

/// A destination and a source, with odd strides and a base that is not
/// doubleword aligned, the display reading a third.
fn drawing_bench(
    design: &Design,
    cfg: Config,
    pace: Pace,
    seed: u64,
) -> Result<(Bench<'_>, Driver, Surface, Surface), String> {
    let mut b = Bench::new(design, cfg, pace, seed);
    let d = surface(&mut b, 0x1002, 2 * 97 + 6, 97, 41);
    let s = surface(&mut b, 0x8006, 2 * 83 + 2, 83, 37);
    let fb = surface(&mut b, 0x2_0000, 2 * cfg.h[0], cfg.h[0], cfg.v[0]);
    let mut drv = Driver::new(&mut b)?;
    show(&mut b, fb.base, u64::from(2 * cfg.h[0]), None)?;
    drv.push(&mut b, &[Cmd::Dst(d), Cmd::Src(s)])?;
    Ok((b, drv, d, s))
}

fn fills(design: &Design, pace: Pace, seed: u64) -> Result<u64, String> {
    let (mut b, mut drv, _, _) = drawing_bench(design, SMALL, pace, seed)?;
    let mut rng = Rng(seed ^ 0x55);
    let mut n = 0;
    // Every lane alignment and width 0..9 along one row, then random
    // rectangles, many off an edge.
    let mut cmds = Vec::new();
    for x in 0..4 {
        for w in 0..10 {
            cmds.push(Cmd::Fill(
                Rect {
                    x: x + 12 * w,
                    y: x,
                    w,
                    h: 2,
                },
                rng.u16(),
            ));
        }
    }
    for _ in 0..40 {
        let r = Rect {
            x: rng.range(-20, 100),
            y: rng.range(-10, 45),
            w: rng.range(0, 70),
            h: rng.range(0, 12),
        };
        cmds.push(Cmd::Fill(r, rng.u16()));
    }
    // Wholly outside, and the largest rectangle there is.
    cmds.push(Cmd::Fill(
        Rect {
            x: -5,
            y: 3,
            w: 5,
            h: 4,
        },
        0xFFFF,
    ));
    cmds.push(Cmd::Fill(
        Rect {
            x: 97,
            y: 3,
            w: 5,
            h: 4,
        },
        0xFFFF,
    ));
    cmds.push(Cmd::Fill(
        Rect {
            x: -32768,
            y: -32768,
            w: 65535,
            h: 3,
        },
        0x0F0F,
    ));
    for chunk in cmds.chunks(20) {
        drv.push(&mut b, chunk)?;
        n += chunk.len() as u64;
    }
    drv.finish(&mut b, 200_000)?;
    eprintln!(
        "fills {pace:?}: {n} commands, {} clocks, {} reads, {} writes, {} frames, {} pixels",
        b.cyc,
        b.mem.reads,
        b.mem.writes,
        b.video.frames.len(),
        b.video.pixels
    );
    Ok(n)
}

#[test]
fn fills_clip_and_cover_every_lane() {
    let design = design(SMALL, None);
    let paces = [
        (Pace::Random { min: 0, stall: 0 }, 1),
        (Pace::Random { min: 1, stall: 40 }, 2),
    ];
    let results = jobs::map(&paces, |(pace, seed)| fills(&design, *pace, *seed));
    for r in results {
        let n = r.unwrap_or_else(|e| panic!("{e}"));
        assert!(n > 80);
    }
}

// ---------------------------------------------------------------------------
// Registers
// ---------------------------------------------------------------------------

fn registers(design: &Design, cfg: Config) -> Result<(), String> {
    let mut b = Bench::new(design, cfg, Pace::Random { min: 0, stall: 0 }, 3);
    let want = |name: &str, got: u64, want: u64| {
        if got == want {
            Ok(())
        } else {
            Err(format!("{name} reads {got:#x}, not {want:#x}"))
        }
    };
    want("ID", b.rd(reg::ID)?, 0x4750_3244)?;
    want("VERSION", b.rd(reg::VERSION)?, 5)?;
    want(
        "SIZE",
        b.rd(reg::SIZE)?,
        u64::from(cfg.v[0]) << 16 | u64::from(cfg.h[0]),
    )?;
    let lg = |v: u32| u64::from(v.trailing_zeros());
    want(
        "PARAMS",
        b.rd(reg::PARAMS)?,
        32 | lg(cfg.lb_pix) << 8 | lg(cfg.lines) << 12 | u64::from(cfg.dw) << 16,
    )?;
    // Every writable register holds the bits README.md says and no more.
    for (name, off, mask) in [
        ("EN", reg::EN, 0x7F),
        ("FB_JPEG", reg::FB_JPEG, 0xFFFF_FFF8),
        ("FB_MPEG2", reg::FB_MPEG2, 0xFFFF_FFF8),
        ("FB_H264", reg::FB_H264, 0xFFFF_FFF8),
        ("CMD_BASE", reg::CMD_BASE, 0xFFFF_FFF8),
        ("CMD_SIZE", reg::CMD_SIZE, 0xFFF8),
        ("CMD_TAIL", reg::CMD_TAIL, 0xFFF8),
        ("SCAN_BASE", reg::SCAN_BASE, 0xFFFF_FFFE),
        ("SCAN_STRIDE", reg::SCAN_STRIDE, 0xFFF8),
        ("SCAN_WLO", reg::SCAN_WLO, 0xFFFF_FFF8),
        ("SCAN_WHI", reg::SCAN_WHI, 0xFFFF_FFF8),
    ] {
        b.wr(off, 0xFFFF_FFFF)?;
        want(name, b.rd(off)?, mask)?;
        b.wr(off, 0)?;
        want(name, b.rd(off)?, 0)?;
    }
    // The layers' registers: each as wide as what it holds, or, with the
    // layer mode not built, nothing at all.
    let on = |m: u64| if cfg.layers != 0 { m } else { 0 };
    let mut lregs = vec![("LAYER_BG".to_owned(), reg::LAYER_BG, on(0xFFFF))];
    for n in 0..2 {
        for (k, name, mask) in [
            (0, "CTRL", 0xFF03),
            (1, "BASE", 0xFFFF_FFF8),
            (2, "STRIDE", 0xFFF8),
            (3, "SIZE", 0x7FFF_7FFF),
            (4, "X", 0xFFFF_FFFF),
            (5, "Y", 0xFFFF_FFFF),
            (6, "DX", 0x1_FFFF),
            (7, "DY", 0x1_FFFF),
        ] {
            lregs.push((format!("L{n}_{name}"), reg::layer(n, k), on(mask)));
        }
    }
    for (name, off, mask) in &lregs {
        b.wr(*off, 0xFFFF_FFFF)?;
        want(name, b.rd(*off)?, *mask)?;
    }
    // Every one apart from the others: zero one, the rest stay.
    for (k, (name, off, _)) in lregs.iter().enumerate() {
        b.wr(*off, 0)?;
        for (name2, off2, mask2) in &lregs[k + 1..] {
            want(
                &format!("{name2} after {name} was cleared"),
                b.rd(*off2)?,
                *mask2,
            )?;
        }
    }
    // A byte lane at a time.
    let dw = cfg.dw;
    let (o, sh) = if dw == 64 {
        (reg::CMD_BASE & !7, 8 * (reg::CMD_BASE & 4))
    } else {
        (reg::CMD_BASE, 0)
    };
    b.access(o, true, 0x1234_5678u64 << sh, 0b0010 << (sh / 8))?;
    want("CMD_BASE after one lane", b.rd(reg::CMD_BASE)?, 0x5600)?;
    b.wr(reg::CMD_BASE, 0)?;
    // The read-only and the empty offsets ignore writes.
    for off in [
        reg::ID,
        reg::STATUS,
        reg::CMD_HEAD,
        reg::FENCE,
        reg::ERR_AT,
        reg::SIZE,
        reg::DEC_LAYOUT,
        reg::DEC_LAYOUT_JPEG,
        reg::DEC_LAYOUT_MPEG2,
        reg::DEC_LAYOUT_H264,
    ] {
        let before = b.rd(off)?;
        b.wr(off, 0xFFFF_FFFF)?;
        want("a read-only register", b.rd(off)?, before)?;
    }
    // No decoder built: their registers read zero, but for the layout.
    for off in [
        reg::DEC_PARAMS,
        reg::DEC_STATUS,
        reg::PIC_SIZE,
        reg::PIC_INFO,
        reg::PIC_POC,
        reg::DEC_ERR,
        reg::DEC_HELD0,
        reg::DEC_HELD1,
        reg::DEC_LAYOUT_JPEG,
        reg::DEC_LAYOUT_MPEG2,
        reg::DEC_LAYOUT_H264,
        0x98,
        0x9C,
        0xE0,
        0xFC,
        0x100,
        0x800,
        0xFFC,
    ] {
        b.wr(off, 0xFFFF_FFFF)?;
        want(&format!("offset {off:#x}"), b.rd(off)?, 0)?;
    }
    // CTRL and SCAN_CTRL: what they keep.
    b.wr(reg::CTRL, 1)?;
    want("CTRL", b.rd(reg::CTRL)?, 1)?;
    b.wr(reg::CTRL, 0)?;
    b.wr(reg::SCAN_CTRL, 5)?;
    want(
        "SCAN_CTRL",
        b.rd(reg::SCAN_CTRL)?,
        if cfg.layers != 0 { 5 } else { 1 },
    )?;
    b.wr(reg::SCAN_CTRL, 1)?;
    want("SCAN_CTRL", b.rd(reg::SCAN_CTRL)?, 1)?;
    // A 64-bit access reads two registers.
    if dw == 64 {
        want(
            "ID and VERSION",
            b.access(0, false, 0, 0xFF)?,
            5 << 32 | 0x4750_3244,
        )?;
    }
    // VSYNC pends every frame; EN gates irq; a write of ones clears.
    let frame = u64::from(cfg.h_total() * cfg.v_total()) * PIX_PERIOD / SYS_PERIOD + 10;
    b.idle(frame)?;
    want("PEND after a frame", b.rd(reg::PEND)? & P_VSYNC, P_VSYNC)?;
    if b.irq() {
        return Err("irq with EN zero".into());
    }
    b.wr(reg::EN, P_VSYNC)?;
    b.idle(2)?;
    if !b.irq() {
        return Err("no irq with VSYNC pending and enabled".into());
    }
    b.wr(reg::EN, 0)?;
    b.wr(reg::PEND, P_VSYNC)?;
    if b.rd(reg::PEND)? & P_VSYNC != 0 {
        return Err("VSYNC still pending after a write of one".into());
    }
    let f0 = b.rd(reg::FRAMES)?;
    b.idle(3 * frame)?;
    let f1 = b.rd(reg::FRAMES)?;
    if !(2..=4).contains(&(f1 - f0)) {
        return Err(format!("FRAMES went {f0} to {f1} in three frames"));
    }
    want("UNDERRUNS", b.rd(reg::UNDERRUNS)?, 0)?;
    // The layout the decoders would use: 2 x 2 tiles, four rows a frame.
    want(
        "DEC_LAYOUT",
        b.rd(reg::DEC_LAYOUT)?,
        u64::from(cfg.tw) | u64::from(cfg.th) << 8 | u64::from(Layout::of(&cfg).frame_rows()) << 16,
    )?;
    Ok(())
}

#[test]
fn registers_say_what_they_are() {
    let cfgs = [
        SMALL,
        Config { dw: 32, ..SMALL },
        Config { layers: 0, ..SMALL },
    ];
    let designs: Vec<Design> = cfgs.iter().map(|c| design(*c, None)).collect();
    let items: Vec<usize> = (0..cfgs.len()).collect();
    for r in jobs::map(&items, |&k| registers(&designs[k], cfgs[k])) {
        r.unwrap_or_else(|e| panic!("{e}"));
    }
}

// ---------------------------------------------------------------------------
// COPY
// ---------------------------------------------------------------------------

/// Overlapping copies within the destination surface in all eight
/// directions and in none, wide enough to cross row-buffer segments,
/// then copies between the two surfaces with clipping on either side.
fn copies(design: &Design, pace: Pace, seed: u64, key: bool) -> Result<u64, String> {
    let (mut b, mut drv, d, s) = drawing_bench(design, SMALL, pace, seed)?;
    let mut rng = Rng(seed ^ 0x77);
    let mut n = 0;
    let k = |rng: &mut Rng| key.then(|| 0x8000 | (rng.u16() & 7));
    // Some key-coloured pixels in both surfaces.
    if key {
        let mut cmds = Vec::new();
        for surf in [d, s] {
            cmds.push(Cmd::Dst(surf));
            for _ in 0..25 {
                let r = Rect {
                    x: rng.range(0, 80),
                    y: rng.range(0, 35),
                    w: rng.range(1, 9),
                    h: rng.range(1, 4),
                };
                cmds.push(Cmd::Fill(r, 0x8000 | (rng.u16() & 7)));
            }
        }
        cmds.push(Cmd::Dst(d));
        drv.push(&mut b, &cmds)?;
    }
    drv.push(&mut b, &[Cmd::Src(d)])?;
    for (dxs, dys) in [
        (1, 0),
        (-1, 0),
        (0, 1),
        (0, -1),
        (1, 1),
        (1, -1),
        (-1, 1),
        (-1, -1),
        (0, 0),
    ] {
        for _ in 0..2 {
            let w = rng.range(1, 90);
            let h = rng.range(1, 14);
            let sx = rng.range(0, 96 - w);
            let sy = rng.range(0, 40 - h);
            let (mx, my) = (rng.range(1, 7), rng.range(1, 5));
            let dst = Rect {
                x: sx + dxs * mx,
                y: sy + dys * my,
                w,
                h,
            };
            let key = k(&mut rng);
            drv.push(&mut b, &[Cmd::Copy { dst, sx, sy, key }])?;
            n += 1;
        }
    }
    // A band shifted by one pixel each way, wider than a segment.
    for dx in [1, -1] {
        let dst = Rect {
            x: 5 + dx,
            y: 7,
            w: 85,
            h: 3,
        };
        let key = k(&mut rng);
        drv.push(
            &mut b,
            &[Cmd::Copy {
                dst,
                sx: 5,
                sy: 7,
                key,
            }],
        )?;
        n += 1;
    }
    drv.push(&mut b, &[Cmd::Src(s)])?;
    for _ in 0..12 {
        let dst = Rect {
            x: rng.range(-30, 100),
            y: rng.range(-10, 45),
            w: rng.range(0, 95),
            h: rng.range(0, 12),
        };
        let (sx, sy) = (rng.range(-20, 85), rng.range(-8, 40));
        let key = k(&mut rng);
        drv.push(&mut b, &[Cmd::Copy { dst, sx, sy, key }])?;
        n += 1;
    }
    drv.finish(&mut b, 400_000)?;
    eprintln!(
        "copies {pace:?} key {key}: {n} copies, {} clocks, {} reads, {} writes, {} frames",
        b.cyc,
        b.mem.reads,
        b.mem.writes,
        b.video.frames.len()
    );
    Ok(n)
}

#[test]
fn copies_overlap_in_every_direction() {
    let design = design(SMALL, None);
    let runs = [
        (Pace::Random { min: 0, stall: 0 }, 11),
        (Pace::Random { min: 2, stall: 30 }, 12),
    ];
    for r in jobs::map(&runs, |(pace, seed)| copies(&design, *pace, *seed, false)) {
        r.unwrap_or_else(|e| panic!("{e}"));
    }
}

#[test]
fn copy_key_leaves_the_destination() {
    let design = design(SMALL, None);
    let runs = [
        (Pace::Random { min: 0, stall: 20 }, 21),
        (Pace::Random { min: 0, stall: 0 }, 22),
    ];
    for r in jobs::map(&runs, |(pace, seed)| copies(&design, *pace, *seed, true)) {
        r.unwrap_or_else(|e| panic!("{e}"));
    }
}

// ---------------------------------------------------------------------------
// SCALE
// ---------------------------------------------------------------------------

/// Source and destination sizes: up and down by integers and not, one
/// to one, one pixel to many and many to one, and the widest source a
/// 64-pixel row buffer takes.
const SCALES: &[(i64, i64, i64, i64)] = &[
    (7, 5, 16, 12),
    (16, 12, 7, 5),
    (13, 9, 5, 4),
    (1, 1, 9, 7),
    (9, 7, 1, 1),
    (37, 23, 37, 23),
    (20, 10, 41, 21),
    (41, 21, 20, 10),
    (61, 3, 61, 30),
    (3, 30, 30, 3),
    (10, 10, 30, 30),
];

fn scales(design: &Design, pace: Pace, seed: u64, bil: bool) -> Result<u64, String> {
    let (mut b, mut drv, d, s) = drawing_bench(design, SMALL, pace, seed)?;
    let mut rng = Rng(seed ^ 0x99);
    let mut n = 0;
    for &(sw, sh, dw, dh) in SCALES {
        let src = Rect {
            x: rng.range(0, 83 - sw),
            y: rng.range(0, 37 - sh),
            w: sw,
            h: sh,
        };
        let dst = Rect {
            x: rng.range(0, 97 - dw),
            y: rng.range(0, 41 - dh),
            w: dw,
            h: dh,
        };
        drv.push(
            &mut b,
            &[Cmd::Scale {
                dst,
                src,
                bil,
                key: None,
            }],
        )?;
        n += 1;
    }
    // Clipped at every edge of the destination.
    for (x, y) in [(-7, 3), (90, 3), (10, -6), (10, 37), (-9, -9), (93, 38)] {
        let src = Rect {
            x: 4,
            y: 2,
            w: 13,
            h: 9,
        };
        let dst = Rect { x, y, w: 20, h: 14 };
        drv.push(
            &mut b,
            &[Cmd::Scale {
                dst,
                src,
                bil,
                key: None,
            }],
        )?;
        n += 1;
    }
    // The key, which nearest honours and bilinear ignores, over a source
    // painted with key-coloured pixels.
    let mut cmds = vec![Cmd::Dst(s)];
    for _ in 0..20 {
        let r = Rect {
            x: rng.range(0, 30),
            y: rng.range(0, 20),
            w: rng.range(1, 6),
            h: rng.range(1, 4),
        };
        cmds.push(Cmd::Fill(r, 0x07E0));
    }
    cmds.push(Cmd::Dst(d));
    cmds.push(Cmd::Scale {
        dst: Rect {
            x: 3,
            y: 2,
            w: 50,
            h: 30,
        },
        src: Rect {
            x: 0,
            y: 0,
            w: 30,
            h: 20,
        },
        bil,
        key: Some(0x07E0),
    });
    drv.push(&mut b, &cmds)?;
    n += 1;
    drv.finish(&mut b, 600_000)?;
    eprintln!(
        "scales {pace:?} bilinear {bil}: {n} scales, {} clocks, {} reads, {} writes",
        b.cyc, b.mem.reads, b.mem.writes
    );
    Ok(n)
}

#[test]
fn scales_nearest_and_bilinear() {
    let design = design(SMALL, None);
    let runs = [
        (Pace::Random { min: 0, stall: 0 }, 31, false),
        (Pace::Random { min: 0, stall: 0 }, 32, true),
        (Pace::Random { min: 1, stall: 35 }, 33, true),
    ];
    for r in jobs::map(&runs, |(pace, seed, bil)| {
        scales(&design, *pace, *seed, *bil)
    }) {
        r.unwrap_or_else(|e| panic!("{e}"));
    }
}

// ---------------------------------------------------------------------------
// Errors and reset
// ---------------------------------------------------------------------------

/// One bad command between good ones: the GPU stops on it with its code
/// and ring offset, writes nothing after it, and a reset brings it back.
fn bad_command(design: &Design, bad: &Cmd, halt: Halt) -> Result<(), String> {
    bad_command_on(design, SMALL, bad, halt)
}

fn bad_command_on(design: &Design, cfg: Config, bad: &Cmd, halt: Halt) -> Result<(), String> {
    let pace = Pace::Random { min: 0, stall: 10 };
    let (mut b, mut drv, d, s) = drawing_bench(design, cfg, pace, 41)?;
    let fill = |x, y, c| Cmd::Fill(Rect { x, y, w: 20, h: 5 }, c);
    drv.push(&mut b, &[fill(1, 1, 0x1111)])?;
    let at = drv.tail;
    drv.push(&mut b, &[bad.clone(), fill(3, 9, 0x2222), Cmd::Fence(99)])?;
    if drv.halt != Some(halt) {
        return Err(format!(
            "the reference says {:?}, the test {halt:?}",
            drv.halt
        ));
    }
    b.wait_irq(100_000)?;
    let pend = b.rd(reg::PEND)?;
    if pend & P_ERROR == 0 || pend & P_CMD != 0 {
        return Err(format!("PEND {pend:#x} after a bad command"));
    }
    let status = b.rd(reg::STATUS)?;
    if status & 2 == 0 || (status >> 8) & 7 != halt.code() {
        return Err(format!("STATUS {status:#x} after {halt:?}"));
    }
    let err_at = b.rd(reg::ERR_AT)?;
    if err_at != at {
        return Err(format!("ERR_AT {err_at:#x}, not {at:#x}"));
    }
    b.idle(500)?;
    drv.compare(&b)?;
    // The reset: the ring starts again from 0.
    b.wr(reg::CTRL, 3)?;
    while b.rd(reg::CTRL)? & 2 != 0 {}
    let (st, head, tail) = (
        b.rd(reg::STATUS)?,
        b.rd(reg::CMD_HEAD)?,
        b.rd(reg::CMD_TAIL)?,
    );
    if st & 3 != 0 || head != 0 || tail != 0 {
        return Err(format!(
            "after the reset STATUS {st:#x}, CMD_HEAD {head:#x}, CMD_TAIL {tail:#x}"
        ));
    }
    b.wr(reg::PEND, P_ERROR)?;
    drv.tail = 0;
    drv.halt = None;
    drv.push(&mut b, &[Cmd::Dst(d), Cmd::Src(s), fill(5, 5, 0x3333)])?;
    drv.finish(&mut b, 100_000)
}

fn scale_cmd(src: Rect, bil: bool) -> Cmd {
    Cmd::Scale {
        dst: Rect {
            x: 0,
            y: 0,
            w: 10,
            h: 10,
        },
        src,
        bil,
        key: None,
    }
}

#[test]
fn bad_commands_halt_and_reset_recovers() {
    let design = design(SMALL, None);
    let r = |x, w| Rect { x, y: 0, w, h: 4 };
    let cases = [
        (Cmd::Raw(vec![0x42]), Halt::Opcode),
        // 0x10 is DEC_START now; with no decoder built, error 4.
        (Cmd::Raw(vec![0xFFFF_FF10]), Halt::NoDecoder),
        (Cmd::Raw(vec![0xFFFF_FF14]), Halt::Opcode),
        (Cmd::DecWait(0), Halt::NoDecoder),
        (scale_cmd(r(80, 4), true), Halt::Outside),
        (scale_cmd(r(-1, 4), false), Halt::Outside),
        (scale_cmd(r(0, 62), false), Halt::Wide),
    ];
    for res in jobs::map(&cases, |(c, h)| bad_command(&design, c, *h)) {
        res.unwrap_or_else(|e| panic!("{e}"));
    }
}

#[test]
fn soft_reset_mid_blit_keeps_the_bus() {
    let design = design(SMALL, None);
    let run = || -> Result<(), String> {
        let pace = Pace::Random { min: 3, stall: 50 };
        let (mut b, mut drv, d, s) = drawing_bench(&design, SMALL, pace, 51)?;
        let whole = Rect {
            x: 0,
            y: 0,
            w: 97,
            h: 41,
        };
        drv.finish(&mut b, 100_000)?;
        let old = b.mem.ram.clone();
        // Not through the reference: what survives is checked by hand.
        let start = drv.tail;
        for (k, w) in Cmd::Fill(whole, 0xABCD).words().iter().enumerate() {
            let a = us(RING - RAM_BASE + start) + 8 * k;
            b.mem.ram[a..a + 8].copy_from_slice(&w.to_le_bytes());
        }
        b.wr(reg::CMD_TAIL, start + 16)?;
        // Wait for a write of the engine's (client 4) to be out on the bus.
        let grant = b.n_grant();
        let mut spins = 0;
        while spins < 300 || !(b.g(b.p.m_req) != 0 && b.g(b.p.m_we) != 0 && b.g(grant) == 1 << 4) {
            b.sys_cycle()?;
            spins += 1;
        }
        b.wr(reg::CTRL, 3)?;
        while b.rd(reg::CTRL)? & 2 != 0 {}
        let writes = b.mem.writes;
        b.idle(2000)?;
        if b.mem.writes != writes {
            return Err("the engine wrote after its reset".into());
        }
        // Every pixel of the surface is the old one or the fill's; every
        // other byte outside the ring is the old one.
        let ring = us(RING - RAM_BASE)..us(RING - RAM_BASE + RING_SIZE);
        let mut done = 0;
        for (a, &was) in old.iter().enumerate().take(RAM_SIZE) {
            if ring.contains(&a) || b.mem.ram[a] == was {
                continue;
            }
            let off = (a as u64 + RAM_BASE).wrapping_sub(d.base);
            let inside =
                off < u64::from(d.stride) * u64::from(d.h) && off % u64::from(d.stride) < 2 * 97;
            let fill = 0xABCDu16.to_le_bytes()[us(off % 2)];
            if !inside || b.mem.ram[a] != fill {
                return Err(format!(
                    "byte {:#x} changed to {:#04x}",
                    a as u64 + RAM_BASE,
                    b.mem.ram[a]
                ));
            }
            done += 1;
        }
        if done == 0 || done >= 2 * 97 * 41 {
            return Err(format!(
                "the reset came after {done} bytes of the fill, not during it"
            ));
        }
        // Then the ring from 0 again, and everything right.
        drv.tail = 0;
        drv.expect = b.mem.ram.clone();
        let copy = Cmd::Copy {
            dst: Rect {
                x: 3,
                y: 2,
                w: 40,
                h: 9,
            },
            sx: 0,
            sy: 0,
            key: None,
        };
        drv.push(
            &mut b,
            &[Cmd::Dst(d), Cmd::Src(s), Cmd::Fill(whole, 0x1357), copy],
        )?;
        drv.finish(&mut b, 200_000)
    };
    run().unwrap_or_else(|e| panic!("{e}"));
}

// ---------------------------------------------------------------------------
// The display
// ---------------------------------------------------------------------------

/// The configuration the CPU committed, as the display should take it.
fn committed(base: u64, stride: u64, wrap: Option<(u64, u64)>, en: bool) -> Scan {
    let (lo, hi) = wrap.unwrap_or((0, 0));
    Scan {
        en,
        base,
        stride,
        whi: hi,
        wsz: hi.wrapping_sub(lo) & 0xFFFF_FFF8,
        wrap: hi > lo,
        lay: None,
    }
}

fn display(design: &Design, ce_every: u64, seed: u64) -> Result<usize, String> {
    let cfg = SMALL;
    let mut b = Bench::new(design, cfg, Pace::Random { min: 0, stall: 30 }, seed);
    b.ce_every = ce_every;
    // A framebuffer of 20 lines of 56 pixels.
    let stride = 112;
    let fb = RAM_BASE + 0x3_0000;
    b.mem.allow(fb, stride * 21);
    let frame = u64::from(cfg.h_total() * cfg.v_total()) * PIX_PERIOD * ce_every / SYS_PERIOD;
    let mut checks = Vec::new();
    let mut set =
        |b: &mut Bench<'_>, base: u64, wrap: Option<(u64, u64)>, en: bool| -> Result<(), String> {
            b.wr(reg::PEND, P_FLIP)?;
            show(b, base, stride, wrap)?;
            if !en {
                b.wr(reg::SCAN_CTRL, 2)?;
            }
            let from = b.cyc;
            while b.rd(reg::PEND)? & P_FLIP == 0 {
                if b.cyc - from > 2 * frame + 100 {
                    return Err("no flip within two frames of a commit".into());
                }
            }
            if b.rd(reg::SCAN_CTRL)? & 2 != 0 {
                return Err("COMMIT still set after the flip".into());
            }
            let cur = b.rd(reg::SCAN_CUR)?;
            if en && cur != base {
                return Err(format!("SCAN_CUR {cur:#x}, not {base:#x}"));
            }
            let first = b.video.frames.len() + 2;
            b.idle(3 * frame)?;
            checks.push((
                first,
                b.video.frames.len(),
                committed(base, stride, wrap, en),
            ));
            Ok(())
        };
    // Aligned; panned by one, two and three pixels; down by lines; the
    // ring wrapping; and off.
    set(&mut b, fb, None, true)?;
    for px in 1..4 {
        set(&mut b, fb + 2 * px, None, true)?;
    }
    set(&mut b, fb + 3 * stride + 10, None, true)?;
    let wrap = Some((fb, fb + 20 * stride));
    set(&mut b, fb + 13 * stride, wrap, true)?;
    set(&mut b, fb + 19 * stride + 4, wrap, true)?;
    set(&mut b, fb, wrap, false)?;
    for (from, to, want) in &checks {
        if to <= from {
            return Err("no whole frame compared after a flip".into());
        }
        for (k, (scan, _)) in b.video.frames[*from..*to].iter().enumerate() {
            let scan = if want.en {
                *scan
            } else {
                Scan { en: false, ..*want }
            };
            if scan != *want {
                return Err(format!(
                    "frame {}: shown with {scan:x?}, committed {want:x?}",
                    from + k
                ));
            }
        }
    }
    let unders = b.rd(reg::UNDERRUNS)?;
    if unders != 0 {
        return Err(format!("{unders} lines late"));
    }
    eprintln!(
        "display, pix_ce one in {ce_every}: {} frames, {} pixels compared",
        b.video.frames.len(),
        b.video.pixels
    );
    Ok(b.video.frames.len())
}

#[test]
fn display_shows_every_pixel() {
    let design = design(SMALL, None);
    let runs = [(1, 61), (2, 62)];
    for r in jobs::map(&runs, |(ce, seed)| display(&design, *ce, *seed)) {
        let frames = r.unwrap_or_else(|e| panic!("{e}"));
        assert!(frames >= 24, "{frames} frames");
    }
}

/// Double buffering by the command list: draw into the back buffer,
/// FLIP to it with wait, draw into the other. Then the CPU committing
/// pans at random instants.
fn flips(design: &Design, seed: u64) -> Result<usize, String> {
    let cfg = SMALL;
    let mut b = Bench::new(design, cfg, Pace::Random { min: 0, stall: 25 }, seed);
    let bufs = [
        surface(&mut b, 0x4_0000, 64, 32, 16),
        surface(&mut b, 0x4_8000, 64, 32, 16),
    ];
    // Room to pan into: four lines more of each.
    b.mem.allow(bufs[0].base, 64 * 21);
    b.mem.allow(bufs[1].base, 64 * 21);
    let s = surface(&mut b, 0x8006, 2 * 83 + 2, 83, 37);
    let mut drv = Driver::new(&mut b)?;
    show(&mut b, bufs[0].base, 64, None)?;
    // WAIT_VSYNC waits for one each.
    let f0 = b.rd(reg::FRAMES)?;
    drv.push(
        &mut b,
        &[Cmd::Nop, Cmd::WaitVsync, Cmd::WaitVsync, Cmd::Nop],
    )?;
    drv.finish(&mut b, 100_000)?;
    let f1 = b.rd(reg::FRAMES)?;
    if f1 - f0 < 2 {
        return Err(format!("two WAIT_VSYNCs finished in {} frames", f1 - f0));
    }
    let mut rng = Rng(seed);
    // The picture each flip showed, with its buffer.
    let mut pictures: Vec<(u64, Vec<u16>)> = Vec::new();
    let pic = |mem: &[u8], buf: &Surface| -> Vec<u16> {
        (0..16)
            .flat_map(|y| (0..32).map(move |x| (x, y)))
            .map(|(x, y)| px(mem, buf, x, y))
            .collect()
    };
    for k in 0..8 {
        let back = bufs[(k + 1) % 2];
        let whole = Rect {
            x: 0,
            y: 0,
            w: 32,
            h: 16,
        };
        let mut cmds = vec![Cmd::Dst(back), Cmd::Src(s), Cmd::Fill(whole, rng.u16())];
        for _ in 0..3 {
            let src = Rect {
                x: rng.range(0, 60),
                y: rng.range(0, 20),
                w: rng.range(4, 20),
                h: rng.range(2, 15),
            };
            let dst = Rect {
                x: rng.range(-4, 28),
                y: rng.range(-4, 12),
                w: rng.range(4, 24),
                h: rng.range(2, 12),
            };
            let bil = rng.chance(50);
            cmds.push(Cmd::Scale {
                dst,
                src,
                bil,
                key: None,
            });
        }
        drv.push(&mut b, &cmds)?;
        pictures.push((back.base, pic(&drv.expect, &back)));
        drv.push(
            &mut b,
            &[Cmd::Flip {
                base: back.base,
                wait: true,
            }],
        )?;
    }
    drv.finish(&mut b, 400_000)?;
    let frame = u64::from(cfg.h_total() * cfg.v_total()) * PIX_PERIOD / SYS_PERIOD;
    b.idle(2 * frame)?;
    // Every frame shown is a whole picture: the last one flipped to its
    // buffer before the frame, in order.
    let mut next = 0;
    for (f, (scan, data)) in b.video.frames.iter().enumerate() {
        if !scan.en || (next == 0 && scan.base == bufs[0].base) {
            continue;
        }
        let k = pictures
            .iter()
            .position(|(base, p)| *base == scan.base && p == data)
            .ok_or_else(|| format!("frame {f} is not one of the finished pictures"))?;
        if k + 1 < next {
            return Err(format!("frame {f} went back to picture {k}"));
        }
        next = k + 1;
    }
    if next != pictures.len() {
        return Err(format!(
            "the last picture shown was {next} of {}",
            pictures.len()
        ));
    }
    // The CPU commits at random instants; a commit shows from the frame
    // after the vertical blanking that takes it, and stays.
    let mut seen = b.video.frames.len();
    let mut commits = 0;
    for _ in 0..6 {
        b.idle(rng.below(frame))?;
        let base = bufs[us(rng.below(2))].base + 2 * rng.below(4) + 64 * rng.below(4);
        b.wr(reg::SCAN_BASE, base)?;
        b.wr(reg::SCAN_CTRL, 3)?;
        while b.rd(reg::SCAN_CTRL)? & 2 != 0 {}
        b.idle(frame + frame / 2)?;
        let after = &b.video.frames[seen..];
        match after.iter().position(|(sc, _)| sc.base == base) {
            Some(p) if after[p..].iter().all(|(sc, _)| sc.base == base) => commits += 1,
            _ => return Err(format!("the commit of {base:#x} did not show and stay")),
        }
        seen = b.video.frames.len();
    }
    eprintln!(
        "flips: {} frames, {} pictures and {commits} commits, every frame whole",
        b.video.frames.len(),
        pictures.len()
    );
    Ok(b.video.frames.len())
}

#[test]
fn flips_only_at_vsync() {
    let design = design(SMALL, None);
    let seeds = [71, 72];
    for r in jobs::map(&seeds, |seed| flips(&design, *seed)) {
        let frames = r.unwrap_or_else(|e| panic!("{e}"));
        assert!(frames > 12, "{frames} frames");
    }
}

// ---------------------------------------------------------------------------
// The scanout's margin
// ---------------------------------------------------------------------------

/// The panel's line: 720 active pixels of 800, at 62.4 MHz, with
/// `clk` at 100 MHz (README.md, "The board"). The blanking is assumed,
/// as `frame_scanout`'s README assumes it; the panel's own belongs to
/// the DSI client. 24 active lines stand for the 1280: the margin is a
/// property of a line, and a whole 1280-line frame would cost a million
/// pixel clocks of simulation for nothing more.
fn panel(lines: u32) -> Config {
    Config {
        dw: 64,
        h: [720, 24, 16, 40],
        v: [24, 2, 1, 1],
        lines,
        lb_pix: 2048,
        border: 0,
        dec: 0,
        tw: 2,
        th: 2,
        dec_lay: None,
        stub: None,
        ram: RAM_SIZE,
        layers: 1,
    }
}

const PANEL_PERIODS: (u64, u64) = (10_000, 16_026);

/// What a margin run measured.
#[derive(Debug)]
struct MarginReport {
    lines: u32,
    other: u64,
    frames: usize,
    due: usize,
    late: u64,
    wrong: u64,
    min_slack: i64,
    avg_slack: i64,
    min_ahead: i64,
    fetch_max: u64,
    fetch_avg: u64,
    fetch_rest_avg: u64,
    line_period: u64,
    scan_xfers: u64,
    engine_xfers: u64,
    clocks: u64,
    /// The decoders' transfers, and the pictures DEC_WAIT took.
    dec_xfers: u64,
    pictures: usize,
    /// What the display showed, and the memory's clock.
    disp: Disp,
    mt: u64,
}

/// What a margin run's display shows.
#[derive(Clone, Copy, Debug)]
enum Disp {
    /// The framebuffer, by the scanout of before the layers.
    Scanout,
    /// `n` layers, bilinear, each its own surface, stepping `step`
    /// (16.16) both ways from a fractional origin; layer 1 at alpha 128.
    Layers { n: usize, step: u32 },
}

/// The display showing a 720-pixel-wide framebuffer while the engine
/// fills, scales bilinearly and copies flat out in other surfaces, the
/// memory shaped like the board's SDRAM with another master taking
/// `other` percent of its clocks.
fn margin(
    design: &Design,
    lines: u32,
    other: u64,
    frames: usize,
    strict: bool,
) -> Result<MarginReport, String> {
    margin_with(design, lines, other, frames, strict, false)
}

/// `margin`, and with `video` the JPEG and MPEG-2 decoders built and
/// MPEG-2 decoding all the while too: each picture waited for, blitted
/// into the engine's surface scaled bilinearly to 96 x 72 (clipped to
/// its 24 lines), given back, and the stream started again when it ends.
fn margin_with(
    design: &Design,
    lines: u32,
    other: u64,
    frames: usize,
    strict: bool,
    video: bool,
) -> Result<MarginReport, String> {
    margin_run(
        design,
        lines,
        other,
        frames,
        strict,
        video,
        Disp::Scanout,
        TICKS,
    )
}

/// `margin_with`, the display showing `disp`, the memory's clock `mt`
/// ticks (`TICKS` 100 MHz, 3 166.7 MHz).
#[allow(clippy::too_many_arguments)]
fn margin_run(
    design: &Design,
    lines: u32,
    other: u64,
    frames: usize,
    strict: bool,
    video: bool,
    disp: Disp,
    mt: u64,
) -> Result<MarginReport, String> {
    let cfg = Config {
        dec: if video { 0b011 } else { 0 },
        ..panel(lines)
    };
    let mut b = Bench::with_periods(design, cfg, Pace::Sdram { other }, 81, PANEL_PERIODS);
    b.mem.mt = mt;
    b.video.tolerate = !strict;
    let fb = surface(&mut b, 0, 1440, 720, 24);
    let a = surface(&mut b, 0x1_0000, 1440, 720, 24);
    let small = surface(&mut b, 0x2_0000, 720, 360, 12);
    let mut drv = Driver::new(&mut b)?;
    let mut stream = Vec::new();
    if video {
        b.vid = Some(VidProbe {
            layouts: Layout::each(&cfg),
            pics: Default::default(),
            taken: Vec::new(),
            nets: None,
            fb: FB_REGION,
            order: Default::default(),
        });
        drv.defer = true;
        for (dec, off) in [reg::FB_JPEG, reg::FB_MPEG2].into_iter().enumerate() {
            b.wr(off, RAM_BASE + FB_REGION[dec])?;
            let (lo, hi) = b.vid.as_ref().expect("a probe").region(dec);
            b.mem.allow(lo, hi - lo);
            drv.skip.push((us(lo - RAM_BASE), us(hi - RAM_BASE)));
        }
        let m2v = testdata("mpeg2/ipb_64x48.m2v");
        let n = testdata("mpeg2/ipb_64x48.yuv").len() / (64 * 48 * 3 / 2);
        drv.place(&mut b, BS_MPEG2, &m2v);
        stream.push(Cmd::DecStart {
            dec: MPEG2,
            addr: RAM_BASE + BS_MPEG2,
            len: u32::try_from(m2v.len()).expect("small"),
            last: true,
        });
        for _ in 0..n {
            stream.extend([
                Cmd::DecWait(MPEG2),
                Cmd::Dst(a),
                Cmd::Yuv {
                    dec: MPEG2,
                    slot: None,
                    dst: Rect {
                        x: 100,
                        y: 0,
                        w: 96,
                        h: 72,
                    },
                    src: Rect {
                        x: 0,
                        y: 0,
                        w: 64,
                        h: 48,
                    },
                    bil: true,
                    mat: 0,
                },
                Cmd::DecRelease {
                    dec: MPEG2,
                    slot: None,
                },
            ]);
        }
        // The DEC_WAIT that finds the end.
        stream.push(Cmd::DecWait(MPEG2));
    }
    match disp {
        Disp::Scanout => show(&mut b, fb.base, 1440, None)?,
        Disp::Layers { n, step } => {
            // Surfaces big enough for the step: the source a line reads
            // is 720 steps across, a frame's 24 down, and a little more.
            let (w, h) = (
                ((720 * u64::from(step)) >> 16) + 8,
                ((24 * u64::from(step)) >> 16) + 4,
            );
            let (w, h) = (
                u32::try_from(w).expect("small"),
                u32::try_from(h).expect("small"),
            );
            let stride = (2 * w).next_multiple_of(8);
            let mut lay = Layers {
                bg: 0x1234,
                ..Layers::default()
            };
            for (k, off) in [0x3_0000, 0x6_0000].into_iter().take(n).enumerate() {
                let s = surface(&mut b, off, stride, w, h);
                lay.l[k] = Layer {
                    bil: true,
                    alpha: if k == 0 { 255 } else { 128 },
                    ox: 0x1_4000,
                    oy: 0x8000,
                    sx: step,
                    sy: step,
                    ..Layer::of(&s, 0, 0)
                };
            }
            set_layers(&mut b, &lay)?;
            b.wr(reg::SCAN_CTRL, 7)?;
        }
    }
    let whole = Rect {
        x: 0,
        y: 0,
        w: 720,
        h: 24,
    };
    let work = [
        Cmd::Dst(a),
        Cmd::Src(small),
        Cmd::Fill(whole, 0x1234),
        Cmd::Scale {
            dst: whole,
            src: Rect {
                x: 0,
                y: 0,
                w: 360,
                h: 12,
            },
            bil: true,
            key: None,
        },
        Cmd::Src(a),
        Cmd::Copy {
            dst: Rect {
                x: 3,
                y: 1,
                w: 700,
                h: 22,
            },
            sx: 0,
            sy: 0,
            key: None,
        },
    ];
    // The display is on from the second frame; measure from the third.
    let line = u64::from(cfg.h_total()) * PANEL_PERIODS.1 / PANEL_PERIODS.0;
    while b.video.frames.len() < 2 {
        b.idle(200)?;
    }
    b.margin = Some(Margin {
        layers: matches!(disp, Disp::Layers { .. }),
        ..Margin::default()
    });
    let (s0, e0) = (b.xfers[0], b.xfers[4]);
    let d0 = b.xfers[1] + b.xfers[2];
    let c0 = b.cyc;
    while b.video.frames.len() < 2 + frames {
        // Keep the engine's queue from running dry.
        if b.rd(reg::CMD_HEAD)? == drv.tail {
            if !stream.is_empty() {
                drv.push(&mut b, &stream)?;
            }
            drv.push(&mut b, &work)?;
        }
        b.idle(500)?;
    }
    let dec_xfers = b.xfers[1] + b.xfers[2] - d0;
    let m = b.margin.take().expect("the probe");
    let pend = b.rd(reg::PEND)?;
    let unders = b.rd(reg::UNDERRUNS)? - m.unders0;
    if unders != m.late || (m.late > 0 && pend & P_UNDER == 0) {
        return Err(format!(
            "UNDERRUNS counted {unders} and PEND is {pend:#x}; the probe timed {} late",
            m.late
        ));
    }
    let (scan_xfers, engine_xfers, clocks) = (b.xfers[0] - s0, b.xfers[4] - e0, b.cyc - c0);
    // The engine's work is checked, byte for byte, where nothing is
    // expected to be late; where the display is behind it may hold the
    // engine off for as long as it stays behind.
    if strict {
        drv.finish(&mut b, 5_000_000)?;
    }
    let n = m.fetch.len().max(1) as u64;
    Ok(MarginReport {
        lines,
        other,
        frames,
        due: m.slack.len(),
        late: m.late,
        wrong: b.video.wrong,
        min_slack: m.slack.iter().copied().min().unwrap_or(0),
        avg_slack: m.slack.iter().sum::<i64>()
            / i64::try_from(m.slack.len().max(1)).expect("small"),
        min_ahead: m.ahead.iter().copied().min().unwrap_or(0),
        fetch_max: m.fetch.iter().copied().max().unwrap_or(0),
        fetch_avg: m.fetch.iter().sum::<u64>() / n,
        fetch_rest_avg: m.fetch_rest.iter().sum::<u64>() / m.fetch_rest.len().max(1) as u64,
        line_period: line,
        scan_xfers,
        engine_xfers,
        clocks,
        dec_xfers,
        pictures: b.vid.as_ref().map_or(0, |v| v.taken.len()),
        disp,
        mt,
    })
}

fn print_margin(r: &MarginReport) {
    eprintln!(
        "margin, {:?} at {} MHz, {} lines buffered, other master {}%: {} frames, {} lines due, {} late \
         ({} pixels wrong); \
         slack {} clocks at least, {} on average, least lines ahead {}; \
         a line's fetch {} clocks at most, \
         {} on average ({} but for a frame's first line), of a {}-clock line; transfers: scanout {}, engine {}, decoders {} \
         ({} pictures), in {} clocks",
        r.disp,
        if r.mt == TICKS { "100" } else { "166.7" },
        r.lines,
        r.other,
        r.frames,
        r.due,
        r.late,
        r.wrong,
        r.min_slack,
        r.avg_slack,
        r.min_ahead,
        r.fetch_max,
        r.fetch_avg,
        r.fetch_rest_avg,
        r.line_period,
        r.scan_xfers,
        r.engine_xfers,
        r.dec_xfers,
        r.pictures,
        r.clocks
    );
}

#[test]
fn scanout_margin_under_sdram_bandwidth() {
    let d4 = design(panel(4), None);
    let d2 = design(panel(2), None);
    let runs = [(4, 10), (2, 10)];
    let reports = jobs::map(&runs, |&(lines, other)| {
        let d = if lines == 4 { &d4 } else { &d2 };
        margin(d, lines, other, 2, true)
    });
    for r in reports {
        let r = r.unwrap_or_else(|e| panic!("{e}"));
        print_margin(&r);
        assert!(r.due >= 24, "{} lines due", r.due);
        assert_eq!(r.late, 0, "a line was late");
        assert!(r.engine_xfers > 1000, "the engine hardly ran");
    }
}

/// The display's margin with the decoders built and MPEG-2 decoding and
/// blitting beside the drawing, the other master at a tenth: no line
/// late, and every byte the engine and the decoders' blits wrote right.
///
/// Would catch: the decoders put ahead of the display in the arbiter, or
/// a decoder's traffic that starves the display. Would not catch: a
/// decoder's worst case — 64 x 48 pictures are what it decodes here.
#[test]
fn scanout_margin_with_the_decoders_running() {
    let d = design(
        Config {
            dec: 0b011,
            ..panel(4)
        },
        None,
    );
    let r = margin_with(&d, 4, 10, 2, true, true).unwrap_or_else(|e| panic!("{e}"));
    print_margin(&r);
    assert_eq!(r.late, 0, "a line was late");
    assert!(r.pictures >= 2, "{} pictures decoded", r.pictures);
    assert!(r.dec_xfers > 1000, "the decoder hardly ran");
}

/// The same with the decoders, longer and at a quarter: for the README.
#[test]
#[ignore = "longer margin runs with the decoders, for the README's table"]
fn scanout_margin_with_the_decoders_measured_longer() {
    let d4 = design(
        Config {
            dec: 0b011,
            ..panel(4)
        },
        None,
    );
    let d2 = design(
        Config {
            dec: 0b011,
            ..panel(2)
        },
        None,
    );
    let runs = [(4, 10), (2, 10), (4, 25), (2, 25)];
    let reports = jobs::map(&runs, |&(lines, other)| {
        let d = if lines == 4 { &d4 } else { &d2 };
        margin_with(d, lines, other, 6, false, true)
    });
    for r in reports {
        print_margin(&r.unwrap_or_else(|e| panic!("{e}")));
    }
}

/// The same, with the other master taking a quarter of the memory, and
/// longer: reported, for the README's table.
#[test]
#[ignore = "longer margin runs for the README's table; a minute or two"]
fn scanout_margin_measured_longer() {
    let d4 = design(panel(4), None);
    let d2 = design(panel(2), None);
    let runs = [(4, 10), (2, 10), (4, 25), (2, 25), (4, 40), (2, 40)];
    let reports = jobs::map(&runs, |&(lines, other)| {
        let d = if lines == 4 { &d4 } else { &d2 };
        margin(d, lines, other, 6, false)
    });
    for r in reports {
        print_margin(&r.unwrap_or_else(|e| panic!("{e}")));
    }
}

// ---------------------------------------------------------------------------
// Deliberate faults
// ---------------------------------------------------------------------------

/// Which check a fault is for.
#[derive(Clone, Copy, Debug)]
enum Check {
    Fills,
    Copies,
    CopyKey,
    Nearest,
    Bilinear,
    Display,
    Flips,
    BadCommand,
    Margin,
    Blend,
}

fn run_check(design: &Design, check: Check, cfg: Config) -> Result<(), String> {
    let quick = Pace::Random { min: 0, stall: 0 };
    match check {
        Check::Fills => fills(design, quick, 1).map(|_| ()),
        Check::Copies => copies(design, quick, 11, false).map(|_| ()),
        Check::CopyKey => copies(design, quick, 22, true).map(|_| ()),
        Check::Nearest => scales(design, quick, 31, false).map(|_| ()),
        Check::Bilinear => scales(design, quick, 32, true).map(|_| ()),
        Check::Display => display(design, 1, 61).map(|_| ()),
        Check::Flips => flips(design, 71).map(|_| ()),
        Check::BadCommand => bad_command(design, &Cmd::Raw(vec![0x42]), Halt::Opcode),
        Check::Blend => blends(design, quick, 301).map(|_| ()),
        Check::Margin => {
            let r = margin(design, cfg.lines, 10, 2, true)?;
            if r.late == 0 {
                Ok(())
            } else {
                Err(format!("{} lines late", r.late))
            }
        }
    }
}

const FAULTS: &[(&str, Fault, Check)] = &[
    (
        "COPY never goes backwards",
        Fault {
            from: "rev   <= drow > srow;\n                ro    <= (drow > srow) ? ch[15:0] - 1'b1 : 16'd0;",
            to: "rev   <= 1'b0;\n                ro    <= 16'd0;",
        },
        Check::Copies,
    ),
    (
        "COPY clipped a pixel past the destination's right edge",
        Fault {
            from: "wire signed [17:0] rw_d = lw_d - cx;",
            to: "wire signed [17:0] rw_d = lw_d - cx + 18'sd1;",
        },
        Check::Copies,
    ),
    (
        "FILL's left clip a pixel short",
        Fault {
            from: "ox <= (mx1 > 0) ? mx1 : 18'sd0;",
            to: "ox <= (mx1 > 0) ? mx1 - 18'sd1 : 18'sd0;",
        },
        Check::Fills,
    ),
    (
        "a run's last doubleword never written",
        Fault {
            from: "wire s4_emit = s4_v && (s4_ln == 2'd3 || s4_last);",
            to: "wire s4_emit = s4_v && (s4_ln == 2'd3);",
        },
        Check::Copies,
    ),
    (
        "FILL's last doubleword of a line written whole",
        Fault {
            from: "wire [7:0]  fl_be   = ((8'd1 << {fl_n, 1'b0}) - 8'd1) << {g_dptr[2:1], 1'b0};",
            to: "wire [7:0]  fl_be   = 8'hFF << {g_dptr[2:1], 1'b0};",
        },
        Check::Fills,
    ),
    (
        "the key compared with the right-hand neighbour",
        Fault {
            from: "(paP == m_colour)",
            to: "(pbP == m_colour)",
        },
        Check::CopyKey,
    ),
    (
        "nearest samples at the left edge, not the centre",
        Fault {
            from: "ux0 <= {2'b00, step_x[29:1]} + mul_p[31:0] + (m_fx ? w3[31:0] : 32'd0);",
            to: "ux0 <= mul_p[31:0] + (m_fx ? w3[31:0] : 32'd0);",
        },
        Check::Nearest,
    ),
    (
        "bilinear green not rounded",
        Fault {
            from: "+ s3_h1g * wy1 + 23'd32768;",
            to: "+ s3_h1g * wy1;",
        },
        Check::Bilinear,
    ),
    (
        "the row cache never misses",
        Fault {
            from: "wire          t_hit0 = tv0 && (tag0 == ya);",
            to: "wire          t_hit0 = tv0;",
        },
        Check::Bilinear,
    ),
    (
        "the ring wraps a line late",
        Fault {
            from: "(nxt[AW-1:3] >= a_whi)",
            to: "(nxt[AW-1:3] > a_whi)",
        },
        Check::Display,
    ),
    (
        "the pan's pixel phase ignored",
        Fault {
            from: "lane1 <= pidx[1:0];",
            to: "lane1 <= hc[1:0];",
        },
        Check::Display,
    ),
    (
        "a commit taken at any line, not at vsync",
        Fault {
            from: "                    lim  <= e_next + LIM0;\n",
            to: "                    lim  <= e_next + LIM0;\n                    if (p_commit) begin taken <= 1'b1; a_en <= p_en; \
                 a_base <= p_base; a_stride <= p_stride; a_whi <= p_whi; \
                 a_wsz <= p_whi - p_wlo; a_wrap <= p_whi > p_wlo; \
                 la <= p_base + (la - a_base); end\n",
        },
        Check::Flips,
    ),
    (
        "FLIP's wait does not wait",
        Fault {
            from: "S_WFLIP: if (taken) state <= S_IDLE;",
            to: "S_WFLIP: state <= S_IDLE;",
        },
        Check::Flips,
    ),
    (
        "a reset leaves the ring's tail",
        Fault {
            from: "assign rst_done = rst_go;",
            to: "assign rst_done = 1'b0;",
        },
        Check::BadCommand,
    ),
    (
        "the arbiter serves the engine first",
        Fault {
            from: "for (i = NC - 1; i >= 0; i = i - 1)",
            to: "for (i = 0; i < NC; i = i + 1)",
        },
        Check::Margin,
    ),
    (
        "the blend's weight a step short: alpha 255 is not the source",
        Fault {
            from: "m_alpha <= {1'b0, w0[47:40]} + {8'd0, w0[47]};",
            to: "m_alpha <= {1'b0, w0[47:40]};",
        },
        Check::Blend,
    ),
    (
        "the blend's green not rounded",
        Fault {
            from: "+ s4_opg + 15'd128;",
            to: "+ s4_opg;",
        },
        Check::Blend,
    ),
    (
        "the key ignored when blending",
        Fault {
            from: "(s4_kh ? 8'd0 : (8'b11 << {s4_ln, 1'b0}))",
            to: "(s4_kh && !m_blend ? 8'd0 : (8'b11 << {s4_ln, 1'b0}))",
        },
        Check::Blend,
    ),
    (
        "the operand pixel from the next lane",
        Fault {
            from: "q_ob[{s1_ol, 4'b0000} +: 16]",
            to: "q_ob[{s1_ol + 2'd1, 4'b0000} +: 16]",
        },
        Check::Blend,
    ),
    (
        "BLEND's next segment read from the second source's line",
        Fault {
            from: "// The source line's offset again, for the next segment.\n                mul_a   <= qy[15:0] + ro;",
            to: "mul_a   <= mul_a;",
        },
        Check::Blend,
    ),
];

#[test]
fn the_bench_catches_deliberate_faults() {
    let results = jobs::map(FAULTS, |(name, fault, check)| {
        let cfg = if matches!(check, Check::Margin) {
            panel(2)
        } else {
            SMALL
        };
        let d = design(cfg, Some(*fault));
        let r =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run_check(&d, *check, cfg)));
        let said = match r {
            Ok(Ok(())) => None,
            Ok(Err(e)) => Some(e),
            Err(p) => Some(
                p.downcast_ref::<String>()
                    .cloned()
                    .or_else(|| p.downcast_ref::<&str>().map(|s| (*s).to_owned()))
                    .unwrap_or_else(|| "a panic".to_owned()),
            ),
        };
        (*name, *check, said)
    });
    let mut missed = Vec::new();
    for (name, check, said) in results {
        match said {
            Some(e) => eprintln!("caught: {name} ({check:?}): {e}"),
            None => missed.push(name),
        }
    }
    assert!(missed.is_empty(), "faults no check noticed: {missed:?}");
}

// ---------------------------------------------------------------------------
// The decoders (README.md, "The decoders")
// ---------------------------------------------------------------------------
//
// A build with decoders is checked as the drawing is, and more:
//
// * the **probe** watches the engine take each picture (`d_pop`) and
//   copies the picture's planes out of the memory model at that clock,
//   through the frame layout written again here; the reference renderer
//   converts and scales *that copy*, so every byte YUV_BLIT writes is
//   held to the README's arithmetic exactly;
// * the copy is held to **ffmpeg's decode** of the same stream — within
//   the decoder's own tolerance for JPEG (2) and MPEG-2 (3), whose
//   transforms ffmpeg approximates its own way, and by md5 for H.264,
//   which is bit exact — so the decoder, its DMA and its bridge through
//   the GPU are checked against something independent of all of them;
// * every write on the master port is checked for **who** made it: a
//   decoder's only inside its own frame region, the engine never inside
//   one. The regions are then left out of the byte-for-byte comparison of
//   the rest of memory, which still covers every other byte.

const JPEG: u32 = 0;
const MPEG2: u32 = 1;
const H264: u32 = 2;

/// Where things live in the video tests (offsets in RAM).
const BS_JPEG: u64 = 0x3_0000;
const BS_MPEG2: u64 = 0x3_8000;
const BS_H264: u64 = 0x3_C000;
const FB_REGION: [u64; 3] = [0x4_0000, 0x6_0000, 0x8_0000];
const FB_A: u64 = 0xC_0000;
const FB_B: u64 = 0xC_4000;
/// The decoders' slots at the GPU's defaults.
const NSLOTS: [u32; 3] = [3, 5, 6];

/// A raster and build for the video tests: JPEG and MPEG-2, a 48 x 32
/// panel, row buffers of 128 (YUV_BLIT takes sources up to 121 wide),
/// and a 64 x 64 frame layout.
const VIDEO: Config = Config {
    dw: 64,
    h: [48, 4, 4, 8],
    v: [32, 1, 1, 2],
    lines: 2,
    lb_pix: 128,
    border: 0x0841,
    dec: 0b011,
    tw: 2,
    th: 2,
    dec_lay: None,
    stub: None,
    ram: RAM_SIZE,
    layers: 1,
};

/// `frame_addr`'s layout, written again from
/// `ip/memory/sdram_burst/README.md`, "The frame layout".
#[derive(Clone, Copy, Debug)]
struct Layout {
    tw: u32,
    th: u32,
}

impl Layout {
    /// `DEC_TW` x `DEC_TH`.
    fn of(cfg: &Config) -> Layout {
        Layout {
            tw: cfg.tw,
            th: cfg.th,
        }
    }

    /// Each decoder's: its own if the build sets it, else `of`'s.
    fn each(cfg: &Config) -> [Layout; 3] {
        cfg.dec_lay.map_or([Layout::of(cfg); 3], |l| {
            l.map(|(tw, th)| Layout { tw, th })
        })
    }

    /// (rows of luma, rows of a chroma plane, tiles across over four for
    /// luma and for chroma), each rounded up.
    fn rows(self) -> (u32, u32, u32, u32) {
        let twq = self.tw.div_ceil(4);
        let ctwq = self.tw.div_ceil(2).div_ceil(4);
        (self.th * twq, self.th.div_ceil(2) * ctwq, twq, ctwq)
    }

    fn frame_rows(self) -> u32 {
        let (l, c, _, _) = self.rows();
        l + 2 * c
    }

    /// A slot's bytes: its rows in each of four banks, 512 words a row.
    fn slot_bytes(self) -> u64 {
        u64::from(self.frame_rows()) * 4096
    }

    /// The word address of sample (x, y) of a plane of a slot.
    fn word(self, slot: u32, plane: usize, x: u32, y: u32) -> u64 {
        let (tx, ty) = (x >> 5, y >> 5);
        let (luma_rows, chroma_rows, twq, ctwq) = self.rows();
        let (base, across) = match plane {
            0 => (0, twq),
            1 => (luma_rows, ctwq),
            _ => (luma_rows + chroma_rows, ctwq),
        };
        let row = slot * self.frame_rows() + base + ty * across + (tx >> 2);
        let bank = (tx + 2 * ty) & 3;
        u64::from((row << 11) | (bank << 9) | ((y & 31) << 4) | ((x & 31) >> 1))
    }
}

/// A decoded picture as it was in memory when the GPU took it.
#[derive(Clone, Debug)]
struct Pic {
    dec: u32,
    slot: u32,
    w: u32,
    h: u32,
    x0: u32,
    y0: u32,
    /// 0 grey, 1 4:2:0, 2 4:2:2, 3 4:4:4.
    fmt: u32,
    poc: u32,
    /// The planes from (0, 0) to the picture's far corner (its crop
    /// origin plus its size), each at its own resolution, and their sizes.
    planes: [Vec<u8>; 3],
    dims: [(u32, u32); 3],
}

/// A chroma plane's size for a luma size, by format.
fn chroma_dims(fmt: u32, w: u32, h: u32) -> (u32, u32) {
    match fmt {
        0 => (0, 0),
        1 => (w.div_ceil(2), h.div_ceil(2)),
        2 => (w.div_ceil(2), h),
        _ => (w, h),
    }
}

impl Pic {
    #[allow(clippy::too_many_arguments)]
    fn snapshot(
        mem: &[u8],
        layout: Layout,
        fbase: u64,
        dec: u32,
        slot: u32,
        (w, h, x0, y0): (u32, u32, u32, u32),
        fmt: u32,
        poc: u32,
    ) -> Pic {
        let (fw, fh) = (x0 + w, y0 + h);
        let dims = [(fw, fh), chroma_dims(fmt, fw, fh), chroma_dims(fmt, fw, fh)];
        let planes = [0, 1, 2].map(|p| {
            let (pw, ph) = dims[p];
            let mut v = Vec::with_capacity(us(u64::from(pw * ph)));
            for y in 0..ph {
                for x in 0..pw {
                    let a = fbase - RAM_BASE + 2 * layout.word(slot, p, x, y) + u64::from(x & 1);
                    v.push(mem[us(a)]);
                }
            }
            v
        });
        Pic {
            dec,
            slot,
            w,
            h,
            x0,
            y0,
            fmt,
            poc,
            planes,
            dims,
        }
    }

    fn at(&self, p: usize, x: u32, y: u32) -> u8 {
        self.planes[p][us(u64::from(y * self.dims[p].0 + x))]
    }

    /// The picture's pixel (x, y), from its origin, in RGB565 (README.md,
    /// "The colour conversion"): luma at the pixel, the chroma sample
    /// that covers it (each repeated over two columns at 4:2:x and two
    /// rows at 4:2:0), 128 for grey.
    fn rgb(&self, x: i64, y: i64, mat: u32, k: &[i64; 5]) -> u16 {
        let lx = self.x0 + u32::try_from(x).expect("inside");
        let ly = self.y0 + u32::try_from(y).expect("inside");
        let (cx, cy) = match self.fmt {
            1 => (lx / 2, ly / 2),
            2 => (lx / 2, ly),
            _ => (lx, ly),
        };
        let (cb, cr) = if self.fmt == 0 {
            (128, 128)
        } else {
            (self.at(1, cx, cy), self.at(2, cx, cy))
        };
        ycc(self.at(0, lx, ly), cb, cr, mat, k)
    }

    /// The visible picture's planes, cropped, one after another: what
    /// ffmpeg writes (luma, then Cb and Cr at the format's resolution;
    /// grey is luma alone).
    fn cropped(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for y in 0..self.h {
            for x in 0..self.w {
                out.push(self.at(0, self.x0 + x, self.y0 + y));
            }
        }
        if self.fmt != 0 {
            let (cw, ch) = chroma_dims(self.fmt, self.w, self.h);
            let (sx, sy) = match self.fmt {
                1 => (1, 1),
                2 => (1, 0),
                _ => (0, 0),
            };
            for p in 1..3 {
                for y in 0..ch {
                    for x in 0..cw {
                        out.push(self.at(p, (self.x0 >> sx) + x, (self.y0 >> sy) + y));
                    }
                }
            }
        }
        out
    }
}

/// The conversion's constants for a matrix (`[16]` BT.709, `[17]` full
/// range): KY, KRV, KGU, KGV, KBU, the real coefficients times 4096
/// rounded to the nearest, computed here from Kr and Kb and the ranges'
/// stretches — not copied from the README's table, which
/// `the_colour_constants_are_the_formulas` holds to these.
fn ycc_constants(mat: u32) -> [i64; 5] {
    let (kr, kb) = if mat & 1 != 0 {
        (0.2126, 0.0722)
    } else {
        (0.299, 0.114)
    };
    let kg = 1.0 - kr - kb;
    let (sy, sc) = if mat & 2 != 0 {
        (1.0, 1.0)
    } else {
        (255.0 / 219.0, 255.0 / 224.0)
    };
    let r = |v: f64| {
        let t = (v * 4096.0).round();
        assert!((0.0..20_000.0).contains(&t), "a constant out of range");
        // In range by the assertion.
        #[allow(clippy::cast_possible_truncation)]
        let k = t as i64;
        k
    };
    [
        r(sy),
        r(2.0 * (1.0 - kr) * sc),
        r(2.0 * kb * (1.0 - kb) / kg * sc),
        r(2.0 * kr * (1.0 - kr) / kg * sc),
        r(2.0 * (1.0 - kb) * sc),
    ]
}

/// README.md's conversion of one pixel, to RGB565.
fn ycc(y: u8, cb: u8, cr: u8, mat: u32, k: &[i64; 5]) -> u16 {
    let y0 = if mat & 2 != 0 { 0 } else { 16 };
    let (ys, cbs, crs) = (i64::from(y) - y0, i64::from(cb) - 128, i64::from(cr) - 128);
    let clip = |v: i64| (v >> 12).clamp(0, 255);
    let r8 = clip(k[0] * ys + k[1] * crs + 2048);
    let g8 = clip(k[0] * ys - k[2] * cbs - k[3] * crs + 2048);
    let b8 = clip(k[0] * ys + k[4] * cbs + 2048);
    let n = |c: i64, m: i64| u16::try_from((c * m + 127) / 255).expect("a channel");
    n(r8, 31) << 11 | n(g8, 63) << 5 | n(b8, 31)
}

/// What the decoders' probe keeps.
struct VidProbe {
    /// Each decoder's frame layout.
    layouts: [Layout; 3],
    /// Pictures taken, by decoder, not yet handed to the reference.
    pics: [VecDeque<Pic>; 3],
    /// Every picture taken, in order.
    taken: Vec<Pic>,
    nets: Option<[NetHandle; 9]>,
    /// Each decoder's frame region, offsets in RAM.
    fb: [u64; 3],
    /// Each decoder's writes against its reads (`Order`).
    order: [Order; 3],
}

/// The bridge's one ordering rule, held from outside: when a decoder's
/// read command is taken, every doubleword whose beats the decoder gave
/// in an earlier clock has been written to memory (README.md, "Each
/// decoder: `gpu2d_dec`"). Counted from the decoder's port 0 — a
/// doubleword is gathered by the beat at its last lane or the burst's
/// last — and the client's writes answered on the master port.
#[derive(Clone, Copy, Default)]
struct Order {
    /// `gpu2d_dec`'s `cmd_valid`, `cmd_ready`, `cmd_addr`, `cmd_len`,
    /// `wr_valid`, `wr_ready`, `rst_busy` and `wq_n`.
    nets: Option<[NetHandle; 8]>,
    /// The next beat's lane, and the beats after it, of the burst being
    /// given.
    lane: u64,
    left: u64,
    gathered: u64,
    written: u64,
    /// The most doublewords the bridge's write queue held at once.
    most: u64,
}

impl VidProbe {
    fn region(&self, dec: usize) -> (u64, u64) {
        let lo = RAM_BASE + self.fb[dec];
        (
            lo,
            lo + u64::from(NSLOTS[dec]) * self.layouts[dec].slot_bytes(),
        )
    }
}

impl Bench<'_> {
    /// A write's maker may write there: a decoder inside its own frame
    /// region only, anything else outside every region.
    fn check_write(&self, who: usize, addr: u64) -> Result<(), String> {
        let Some(v) = &self.vid else {
            return Ok(());
        };
        for d in 0..3 {
            let (lo, hi) = v.region(d);
            let inside = (lo..hi).contains(&addr);
            if who == d + 1 && !inside {
                return Err(format!(
                    "clock {}: decoder {d} wrote {addr:#x}, outside its frames",
                    self.cyc
                ));
            }
            if who != d + 1 && inside && self.cfg.dec >> d & 1 != 0 {
                return Err(format!(
                    "clock {}: client {who} wrote {addr:#x}, into decoder {d}'s frames",
                    self.cyc
                ));
            }
        }
        Ok(())
    }

    /// When the engine takes a picture, its planes as memory holds them.
    fn probe_decoders(&mut self) {
        let mut v = self.vid.take().expect("a probe");
        let nets = *v.nets.get_or_insert_with(|| {
            [
                "d_pop", "pic_slot", "pic_w", "pic_h", "pic_x0", "pic_y0", "pic_fmt", "pic_poc",
                "pic_dec",
            ]
            .map(|n| self.n(&format!("u_engine.{n}")))
        });
        let pop = self.g(nets[0]);
        if pop != 0 {
            let g = |k: usize| u32::try_from(self.g(nets[k])).expect("small");
            let dec = pop.trailing_zeros();
            assert_eq!(g(8), dec, "the picture's decoder");
            let pic = Pic::snapshot(
                &self.mem.ram,
                v.layouts[us(u64::from(dec))],
                RAM_BASE + v.fb[us(u64::from(dec))],
                dec,
                g(1),
                (g(2), g(3), g(4), g(5)),
                g(6),
                g(7),
            );
            v.pics[us(u64::from(dec))].push_back(pic.clone());
            v.taken.push(pic);
        }
        for (d, o) in v.order.iter_mut().enumerate() {
            if self.cfg.dec >> d & 1 != 0 {
                self.probe_order(o, d);
            }
        }
        self.vid = Some(v);
    }

    /// One clock of `Order` for decoder `d`.
    fn probe_order(&mut self, o: &mut Order, d: usize) {
        let n = *o.nets.get_or_insert_with(|| {
            [
                "u_dec.cmd_valid",
                "u_dec.cmd_ready",
                "u_dec.cmd_addr",
                "u_dec.cmd_len",
                "u_dec.wr_valid",
                "u_dec.wr_ready",
                "u_dec.rst_busy",
                "u_dec.wq_n",
            ]
            .map(|end| self.dec_net(d, end))
        });
        o.most = o.most.max(self.g(n[7]));
        if self.g(n[6]) != 0 {
            o.gathered = 0;
            o.written = 0;
            return;
        }
        let took = self.g(n[0]) & self.g(n[1]);
        if took & 1 != 0 {
            o.lane = self.g(n[2]) & 3;
            o.left = self.g(n[3]) & 15;
        }
        // A doubleword gathered in the clock the read is taken is not
        // before it: the two ports are not ordered against each other.
        if took & 2 != 0 && o.gathered != o.written && self.mem.error.is_none() {
            self.mem.error = Some(format!(
                "clock {}: decoder {d} had a read command taken with {} of its doublewords \
                 written of {} gathered",
                self.cyc, o.written, o.gathered
            ));
        }
        if self.g(n[4]) & self.g(n[5]) & 1 != 0 {
            if o.lane == 3 || o.left == 0 {
                o.gathered += 1;
            }
            o.lane = (o.lane + 1) & 3;
            o.left = o.left.saturating_sub(1);
        }
    }
}

/// A bench for the decoders: their frame bases set, their regions
/// readable and left out of the comparison, a destination surface of
/// 130 x 90 (odd base, a stride wider than the line), the display on.
fn video_bench(
    design: &Design,
    cfg: Config,
    pace: Pace,
    seed: u64,
) -> Result<(Bench<'_>, Driver, Surface), String> {
    let mut b = Bench::new(design, cfg, pace, seed);
    b.vid = Some(VidProbe {
        layouts: Layout::each(&cfg),
        pics: Default::default(),
        taken: Vec::new(),
        nets: None,
        fb: FB_REGION,
        order: Default::default(),
    });
    let d = surface(&mut b, 0x1002, 2 * 130 + 6, 130, 90);
    let fb = surface(&mut b, FB_A, 2 * cfg.h[0], cfg.h[0], cfg.v[0]);
    let mut drv = Driver::new(&mut b)?;
    drv.defer = true;
    for (dec, off) in [reg::FB_JPEG, reg::FB_MPEG2, reg::FB_H264]
        .into_iter()
        .enumerate()
    {
        b.wr(off, RAM_BASE + FB_REGION[dec])?;
        let (lo, hi) = b.vid.as_ref().expect("a probe").region(dec);
        b.mem.allow(lo, hi - lo);
        drv.skip.push((us(lo - RAM_BASE), us(hi - RAM_BASE)));
    }
    show(&mut b, fb.base, u64::from(2 * cfg.h[0]), None)?;
    drv.push(&mut b, &[Cmd::Dst(d)])?;
    Ok((b, drv, d))
}

fn testdata(rel: &str) -> Vec<u8> {
    let p = root().join("testdata/ip").join(rel);
    fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

/// The "WxH" in a test file's name.
fn size_in_name(name: &str) -> (u32, u32) {
    name.split('_')
        .find_map(|t| {
            let (w, h) = t.split_once('x')?;
            Some((w.parse().ok()?, h.parse().ok()?))
        })
        .unwrap_or_else(|| panic!("{name}: no size in the name"))
}

/// The largest difference between two sample runs.
fn max_diff(a: &[u8], b: &[u8]) -> u8 {
    a.iter()
        .zip(b)
        .map(|(x, y)| x.abs_diff(*y))
        .max()
        .unwrap_or(0)
}

/// Three blits of a picture of w x h: the whole of it 1:1, a crop of it
/// scaled bilinearly, and a quarter of it scaled up past the surface's
/// left and bottom edges. `k` moves them and picks the matrices.
fn three_blits(dec: u32, w: u32, h: u32, k: u32) -> Vec<Cmd> {
    let (w, h, k) = (i(w), i(h), i(k));
    let mat = |m: i64| u32::try_from(m % 4).expect("small");
    vec![
        Cmd::Yuv {
            dec,
            slot: None,
            dst: Rect {
                x: 1 + k % 5,
                y: 1,
                w,
                h,
            },
            src: Rect { x: 0, y: 0, w, h },
            bil: false,
            mat: if dec == JPEG { 2 } else { mat(k) },
        },
        Cmd::Yuv {
            dec,
            slot: None,
            dst: Rect {
                x: 70,
                y: 2 + k % 3,
                w: 2 * w / 3 + 1,
                h: h / 2 + 3,
            },
            src: Rect {
                x: 1,
                y: 2,
                w: w - 3,
                h: h - 3,
            },
            bil: true,
            mat: mat(k + 1),
        },
        Cmd::Yuv {
            dec,
            slot: None,
            dst: Rect {
                x: -5,
                y: 55,
                w: w + 9,
                h: h * 3 / 2,
            },
            src: Rect {
                x: w / 4,
                y: h / 4,
                w: w / 2,
                h: h / 2,
            },
            bil: k % 2 == 1,
            mat: mat(k + 2),
        },
    ]
}

/// The JPEG format a test image's name says.
fn jpeg_fmt(name: &str) -> u32 {
    if name.contains("gray") {
        0
    } else if name.contains("422") {
        2
    } else if name.contains("444") {
        3
    } else {
        1
    }
}

/// Decodes JPEG images (and Motion JPEG) one after another through the
/// GPU, three blits a picture; every byte of memory compared, the
/// pictures against ffmpeg's decodes, PIC_* against the images.
fn jpegs(design: &Design, pace: Pace, seed: u64, names: &[&str]) -> Result<usize, String> {
    let (mut b, mut drv, _) = video_bench(design, VIDEO, pace, seed)?;
    let mut want = Vec::new();
    for (k, name) in names.iter().enumerate() {
        let file = if name.contains("mjpeg") {
            format!("jpeg/{name}.mjpeg")
        } else {
            format!("jpeg/{name}.jpg")
        };
        let bytes = testdata(&file);
        let (w, h) = size_in_name(name);
        let fmt = jpeg_fmt(name);
        let (cw, ch) = chroma_dims(fmt, w, h);
        let ff = testdata(&format!("jpeg/{name}.yuv"));
        let per = us(u64::from(w * h + 2 * cw * ch));
        let n = ff.len() / per;
        drv.place(&mut b, BS_JPEG, &bytes);
        let mut cmds = vec![Cmd::DecStart {
            dec: JPEG,
            addr: RAM_BASE + BS_JPEG,
            len: u32::try_from(bytes.len()).expect("small"),
            last: true,
        }];
        for p in 0..n {
            cmds.push(Cmd::DecWait(JPEG));
            cmds.extend(three_blits(
                JPEG,
                w,
                h,
                u32::try_from(k + p).expect("small"),
            ));
            cmds.push(Cmd::DecRelease {
                dec: JPEG,
                slot: None,
            });
            want.push((w, h, fmt, ff[p * per..(p + 1) * per].to_vec(), *name));
        }
        // A Motion JPEG stream ends: a DEC_WAIT finds no picture, and a
        // YUV_BLIT of the current picture, given back, does nothing.
        if n > 1 {
            cmds.push(Cmd::DecWait(JPEG));
            cmds.extend(three_blits(JPEG, w, h, 0));
        }
        drv.push(&mut b, &cmds)?;
        // A JPEG picture here is some tens of thousands of clocks.
        drv.finish(&mut b, 600_000)?;
        let (info, size) = (b.rd(reg::PIC_INFO)?, b.rd(reg::PIC_SIZE)?);
        // After the end, PICTURE is clear and ENDED set; the other
        // fields keep the last picture's.
        let (mask, want_info) = if n > 1 {
            (0x3C0, 1 << 9)
        } else {
            (0x3F0, 1 << 8 | u64::from(fmt) << 4)
        };
        if info & mask != want_info || (n == 1 && size != u64::from(h) << 16 | u64::from(w)) {
            return Err(format!(
                "{name}: PIC_INFO {info:#x}, PIC_SIZE {size:#x} after its last DEC_WAIT"
            ));
        }
    }
    let taken = b.vid.as_ref().expect("a probe").taken.clone();
    if taken.len() != want.len() {
        return Err(format!(
            "{} pictures taken, {} expected",
            taken.len(),
            want.len()
        ));
    }
    for (p, (w, h, fmt, ff, name)) in taken.iter().zip(&want) {
        if (p.w, p.h, p.fmt) != (*w, *h, *fmt) {
            return Err(format!(
                "{name}: the picture is {}x{} format {}",
                p.w, p.h, p.fmt
            ));
        }
        let d = max_diff(&p.cropped(), ff);
        if d > 2 {
            return Err(format!("{name}: {d} from ffmpeg's decode"));
        }
    }
    let pend = b.rd(reg::PEND)?;
    if pend & P_PIC == 0 || pend & P_DECERR != 0 {
        return Err(format!("PEND {pend:#x} after the pictures"));
    }
    let most = b.vid.as_ref().expect("a probe").order[0].most;
    if matches!(pace, Pace::SlowWrites { .. }) && most < 32 {
        return Err(format!(
            "JPEG's write queue held {most} at most, never full"
        ));
    }
    Ok(taken.len())
}

const JPEG_IMAGES: [&str; 7] = [
    "cj_gray_27x19_rst2b",
    "ff420_37x21_q5",
    "ff422_48x32_q2",
    "cj422_40x24_q90_opt",
    "ff444_32x24_q4",
    "cj444_24x16_q100",
    "ffmjpeg_48x32_4f",
];

/// Every format JPEG has: grey at an odd size, 4:2:0 at an odd size,
/// 4:2:2 in both encoders' layouts, 4:4:4 in both, and a four-picture
/// Motion JPEG stream; under a memory that stalls.
///
/// Would catch: a wrong sample address in the row loader (a plane, a
/// tile, a bank, the chroma row of 4:2:0 or 4:2:2), chroma taken from
/// the wrong column, any error of the conversion's arithmetic or
/// rounding in any of the four matrices, a crop or scale wrong, a blit
/// written outside its rectangle, the decoder's DMA or bridge wrong
/// (against ffmpeg), the picture taken before its last write is in
/// memory (the snapshot then differs from what the blit reads), a slot
/// not given back (the Motion JPEG stream stops at its fourth picture
/// with three slots). Would not catch: what no image here exercises —
/// pictures wider than 48, crop origins (JPEG has none).
#[test]
fn jpeg_images_decode_through_the_gpu() {
    let design = design(VIDEO, None);
    let n = jpegs(
        &design,
        Pace::Random { min: 0, stall: 30 },
        101,
        &JPEG_IMAGES,
    )
    .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(n, 10, "pictures");
}

/// JPEG with every write answered 40 clocks after it is seen
/// (`VCheck::JpegSlow`): the write queue full (its 32 doublewords seen
/// held at once), and the picture and its blits still right. The check
/// three of `the_video_bench_catches_deliberate_faults` run on; this is
/// it on the design as it is, so that their catches are the faults'.
///
/// Would catch: beats taken into a full queue (writes lost or
/// overwritten), a queue that never fills on this memory (then the faults
/// that need it would prove nothing). Would not catch: a queue deeper
/// than 32 that fills later.
#[test]
fn jpeg_decodes_with_its_write_queue_full() {
    let design = design(VIDEO, None);
    run_vcheck(&design, VCheck::JpegSlow).unwrap_or_else(|e| panic!("{e}"));
}

/// MPEG-2 streams and a Motion JPEG stream decoded at once, their
/// pictures waited for in turn and blitted: two decoders on the arbiter
/// together; then the layout registers read back against `cfg`. Returns
/// the pictures taken.
fn mpeg2_and_jpeg(
    design: &Design,
    cfg: Config,
    pace: Pace,
    seed: u64,
    stream: &str,
) -> Result<Vec<Pic>, String> {
    let (mut b, mut drv, _) = video_bench(design, cfg, pace, seed)?;
    let m2v = testdata(&format!("mpeg2/{stream}.m2v"));
    let mj = testdata("jpeg/ffmjpeg_48x32_4f.mjpeg");
    let (w, h) = size_in_name(stream);
    let ff = testdata(&format!("mpeg2/{stream}.yuv"));
    let per = us(u64::from(w * h * 3 / 2));
    let n = ff.len() / per;
    drv.place(&mut b, BS_MPEG2, &m2v);
    drv.place(&mut b, BS_JPEG, &mj);
    let mut cmds = vec![
        Cmd::DecStart {
            dec: MPEG2,
            addr: RAM_BASE + BS_MPEG2,
            len: u32::try_from(m2v.len()).expect("small"),
            last: true,
        },
        Cmd::DecStart {
            dec: JPEG,
            addr: RAM_BASE + BS_JPEG,
            len: u32::try_from(mj.len()).expect("small"),
            last: true,
        },
    ];
    for p in 0..n {
        cmds.push(Cmd::DecWait(MPEG2));
        cmds.extend(three_blits(MPEG2, w, h, u32::try_from(p).expect("small")));
        cmds.push(Cmd::DecRelease {
            dec: MPEG2,
            slot: None,
        });
        if p < 4 {
            cmds.push(Cmd::DecWait(JPEG));
            cmds.push(Cmd::Yuv {
                dec: JPEG,
                slot: None,
                dst: Rect {
                    x: 80,
                    y: 40,
                    w: 48,
                    h: 32,
                },
                src: Rect {
                    x: 0,
                    y: 0,
                    w: 48,
                    h: 32,
                },
                bil: false,
                mat: 2,
            });
            cmds.push(Cmd::DecRelease {
                dec: JPEG,
                slot: None,
            });
        }
        if cmds.len() > 20 {
            drv.push(&mut b, &cmds)?;
            cmds.clear();
        }
    }
    cmds.push(Cmd::DecWait(MPEG2));
    drv.push(&mut b, &cmds)?;
    drv.finish(&mut b, 5_000_000)?;
    let info = b.rd(reg::PIC_INFO)?;
    if info & 0x3C0 != 1 << 9 | 1 << 6 {
        return Err(format!("PIC_INFO {info:#x} after the stream ended"));
    }
    let taken = b.vid.take().expect("a probe").taken;
    let m: Vec<&Pic> = taken.iter().filter(|p| p.dec == MPEG2).collect();
    if m.len() != n {
        return Err(format!("{} MPEG-2 pictures, {n} expected", m.len()));
    }
    for (k, p) in m.iter().enumerate() {
        if (p.w, p.h, p.fmt, p.poc) != (w, h, 1, u32::try_from(k).expect("small")) {
            return Err(format!(
                "picture {k}: {}x{} format {} poc {}",
                p.w, p.h, p.fmt, p.poc
            ));
        }
        let d = max_diff(&p.cropped(), &ff[k * per..(k + 1) * per]);
        if d > 3 {
            return Err(format!("{stream} picture {k}: {d} from ffmpeg's decode"));
        }
    }
    let jf = testdata("jpeg/ffmjpeg_48x32_4f.yuv");
    for (k, p) in taken.iter().filter(|p| p.dec == JPEG).enumerate() {
        let per = 48 * 32 * 3 / 2;
        let d = max_diff(&p.cropped(), &jf[k * per..(k + 1) * per]);
        if d > 2 {
            return Err(format!("Motion JPEG picture {k}: {d} from ffmpeg's decode"));
        }
    }
    layout_registers(&mut b, &cfg)?;
    Ok(taken)
}

/// The layout registers (README.md, "Registers"): each built decoder's
/// own word, `[6:0]` TW, `[14:8]` TH, `[28:16]` FRAME_ROWS, zero for one
/// not built; DEC_LAYOUT the largest layout, the most tiles across and
/// the most down of any built decoder, and that layout's FRAME_ROWS.
fn layout_registers(b: &mut Bench<'_>, cfg: &Config) -> Result<(), String> {
    let word = |l: Layout| u64::from(l.tw) | u64::from(l.th) << 8 | u64::from(l.frame_rows()) << 16;
    let each = Layout::each(cfg);
    let built: Vec<Layout> = (0..3)
        .filter(|d| cfg.dec >> d & 1 != 0)
        .map(|d| each[d])
        .collect();
    let largest = Layout {
        tw: built.iter().map(|l| l.tw).max().unwrap_or(cfg.tw),
        th: built.iter().map(|l| l.th).max().unwrap_or(cfg.th),
    };
    let mut want = vec![("DEC_LAYOUT", reg::DEC_LAYOUT, word(largest))];
    for (d, (name, off)) in [
        ("DEC_LAYOUT_JPEG", reg::DEC_LAYOUT_JPEG),
        ("DEC_LAYOUT_MPEG2", reg::DEC_LAYOUT_MPEG2),
        ("DEC_LAYOUT_H264", reg::DEC_LAYOUT_H264),
    ]
    .into_iter()
    .enumerate()
    {
        let w = if cfg.dec >> d & 1 != 0 {
            word(each[d])
        } else {
            0
        };
        want.push((name, off, w));
    }
    for (name, off, w) in want {
        let got = b.rd(off)?;
        if got != w {
            return Err(format!("{name} reads {got:#x}, not {w:#x}"));
        }
    }
    Ok(())
}

/// `VIDEO` with a frame layout for each decoder, every one different from
/// the others and from `DEC_TW` x `DEC_TH` (2 x 2, 4 rows a slot): JPEG
/// 2 x 3 (7 rows), MPEG-2 5 x 2 (6 rows, two tile quads across), H.264
/// (not built) 1 x 1. DEC_LAYOUT is then 5 x 3, 10 rows: the most across
/// from MPEG-2's, the most down from JPEG's.
const TWO_LAYOUTS: Config = Config {
    dec_lay: Some([(2, 3), (5, 2), (1, 1)]),
    ..VIDEO
};

/// JPEG and MPEG-2 each at its own layout at once: `ipb_64x48`, whose
/// pictures span two tile rows and two columns, beside the four-picture
/// Motion JPEG, their DEC_WAITs and YUV_BLITs interleaved; every picture
/// against ffmpeg's decode as read from its slot at its decoder's
/// layout, every blit byte for byte, each decoder's writes inside its
/// own region (the slots at its own size); then the four layout
/// registers.
///
/// Would catch: a decoder built at another layout than its own (its
/// pictures, read at its own, then differ from ffmpeg's); the loader
/// reading a picture at another decoder's layout or placing its slot at
/// another's FRAME_ROWS, or keeping the layout of the command before
/// (the blits differ; `the_video_bench_catches_deliberate_faults` plants
/// each); a register reporting the wrong layout. Would not catch: H.264's
/// layout in the loader (not built here: the third leg of the selection
/// is exercised only in elaboration, `three_layouts_elaborate_and_say_so`), a layout
/// whose tiles across or down exceed what these 64 x 48 and 48 x 32
/// pictures reach (rows beyond the second, quads beyond the second are
/// never addressed), and anything about timing.
#[test]
fn two_decoders_each_at_its_own_layout() {
    let design = design(TWO_LAYOUTS, None);
    let taken = mpeg2_and_jpeg(
        &design,
        TWO_LAYOUTS,
        Pace::Random { min: 0, stall: 20 },
        113,
        "ipb_64x48",
    )
    .unwrap_or_else(|e| panic!("{e}"));
    let slots = |d: u32| {
        let mut s: Vec<u32> = taken
            .iter()
            .filter(|p| p.dec == d)
            .map(|p| p.slot)
            .collect();
        s.sort_unstable();
        s.dedup();
        s
    };
    // Slots past the first are what tell FRAME_ROWS apart.
    assert!(
        slots(MPEG2).len() > 1,
        "MPEG-2 used slots {:?}",
        slots(MPEG2)
    );
    assert!(slots(JPEG).len() > 1, "JPEG used slots {:?}", slots(JPEG));
}

/// All three decoders built, each at its own layout, read back without
/// decoding anything: it elaborates, and each register says its
/// decoder's layout, DEC_LAYOUT the largest.
///
/// Would catch: the third layout not reaching its register, a build of
/// three layouts that does not elaborate. Would not catch: anything
/// about H.264 decoding at its layout (`h264_streams_decode_through_the_gpu`
/// is ignored for its time, and runs one layout).
#[test]
fn three_layouts_elaborate_and_say_so() {
    let cfg = Config {
        dec: 0b111,
        dec_lay: Some([(3, 2), (2, 4), (6, 1)]),
        ..VIDEO
    };
    let design = design(cfg, None);
    let mut b = Bench::new(&design, cfg, Pace::Random { min: 0, stall: 0 }, 5);
    layout_registers(&mut b, &cfg).unwrap_or_else(|e| panic!("{e}"));
    let decp = b.rd(reg::DEC_PARAMS).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(decp & 7, 7, "DEC_PARAMS: all three built");
}

/// `ipb_64x48` (I, P and B pictures, shown out of decoding order) with
/// a Motion JPEG stream decoding beside it; and `odd_40x24`, a size of
/// whole macroblocks and a part.
///
/// Would catch, beyond the JPEG test: port 1 of the bridge (MPEG-2's
/// reference reads) handing over a wrong word — every P and B picture
/// then drifts from ffmpeg's; the write-before-read order broken where
/// it shows; display order lost (the order counts are checked); the two
/// decoders' traffic crossed (each write is checked for its region).
/// Would not catch: an ordering fault the timing here never exposes.
#[test]
fn mpeg2_streams_decode_through_the_gpu() {
    let design = design(VIDEO, None);
    let cases = [("ipb_64x48", 111u64), ("odd_40x24", 112)];
    for r in jobs::map(&cases, |(s, seed)| {
        mpeg2_and_jpeg(&design, VIDEO, Pace::Random { min: 0, stall: 20 }, *seed, s)
    }) {
        r.unwrap_or_else(|e| panic!("{e}"));
    }
}

// ---------------------------------------------------------------------------
// The decoders' pace through the bridge
// ---------------------------------------------------------------------------

/// What one decoder's client of the arbiter, its bridge and the decoder
/// spent their clocks on, from DEC_START to the last picture taken
/// (`mpeg2_pace_measured`, `jpeg_pace_measured`, `h264_pace_measured`).
#[derive(Default)]
struct PaceProbe {
    /// The decoder: 0 JPEG, 1 MPEG-2, 2 H.264.
    dec: usize,
    /// The top's `dc_req`, `d_go`, the engine's `d_pop`, the arbiter's
    /// `grant`; inside the decoder's `gpu2d_dec`, its sequencer `q`, both
    /// ports' `cmd_valid`, `cmd_ready`, and port 0's `wr_valid`,
    /// `wr_ready`; for MPEG-2, inside `mpeg2_dec`, `mc_busy`, `d_v` and
    /// `r_ph`.
    nets: Option<Vec<NetHandle>>,
    /// The clock DEC_START gave the decoder its stream.
    go: Option<u64>,
    /// The clock each picture was taken, and how many make the stream.
    pops: Vec<u64>,
    want: usize,
    /// The clock the decoder's last write was answered.
    last_write: u64,
    /// Clocks the bridge asked (`c_req`), and of those the arbiter had
    /// its request on the master port.
    asked: u64,
    on_port: u64,
    /// The requests the memory saw, [read, write] by class: a run
    /// continued, a fresh access to an open row, a row opened.
    kinds: [[u64; 3]; 2],
    /// Clocks the bridge's sequencer spent idle, writing, reading
    /// references and fetching the stream.
    q: [u64; 4],
    /// Clocks the decoder held a write the bridge did not take (its
    /// command or one of its beats), and a read command.
    wr_wait: u64,
    rd_wait: u64,
    /// MPEG-2 only: clocks `mpeg2_mc` was busy, and a macroblock's
    /// reconstruction waited for its prediction.
    mc_busy: u64,
    pred_wait: u64,
}

impl Bench<'_> {
    /// A net inside decoder `dec`'s `gpu2d_dec`, by the end of its name.
    fn dec_net(&self, dec: usize, end: &str) -> NetHandle {
        let inside = format!("g_dec[{dec}]");
        self.sim
            .nets()
            .into_iter()
            .find(|(n, _)| n.contains(&inside) && n.ends_with(end))
            .unwrap_or_else(|| panic!("no net ending {end} in decoder {dec}"))
            .1
    }

    fn probe_pace(&mut self, m_req: bool) {
        let mut p = self.pace.take().expect("a probe");
        let d = p.dec;
        let nets = if let Some(n) = &p.nets {
            n.clone()
        } else {
            let mut n = vec![
                self.n("dc_req"),
                self.n("d_go"),
                self.n("u_engine.d_pop"),
                self.n_grant(),
                self.dec_net(d, "u_dec.q"),
                self.dec_net(d, "u_dec.cmd_valid"),
                self.dec_net(d, "u_dec.cmd_ready"),
                self.dec_net(d, "u_dec.wr_valid"),
                self.dec_net(d, "u_dec.wr_ready"),
            ];
            if d == 1 {
                for end in ["dec.mc_busy", "dec.d_v", "dec.r_ph"] {
                    n.push(self.dec_net(d, end));
                }
            }
            p.nets = Some(n.clone());
            n
        };
        if p.go.is_none() && self.g(nets[1]) >> d & 1 != 0 {
            p.go = Some(self.cyc);
        }
        if p.go.is_some() && p.pops.len() < p.want {
            if self.g(nets[2]) >> d & 1 != 0 {
                p.pops.push(self.cyc);
            }
            let mine = self.g(nets[3]) == 1 << (d + 1);
            if self.g(nets[0]) >> d & 1 != 0 {
                p.asked += 1;
                if m_req && mine {
                    p.on_port += 1;
                }
            }
            let we = self.g(self.p.m_we) != 0;
            if let Some(c) = self.mem.class.take()
                && mine
            {
                p.kinds[usize::from(we)][usize::from(c)] += 1;
            }
            if mine && we && self.g(self.p.m_ready) != 0 {
                p.last_write = self.cyc;
            }
            let q = us(self.g(nets[4]));
            if q < 4 {
                p.q[q] += 1;
            }
            let (cv, cr) = (self.g(nets[5]), self.g(nets[6]));
            let (wv, wr) = (self.g(nets[7]), self.g(nets[8]));
            if (cv & !cr | wv & !wr) & 1 != 0 {
                p.wr_wait += 1;
            }
            if cv & !cr & 2 != 0 {
                p.rd_wait += 1;
            }
            if d == 1 {
                if self.g(nets[9]) != 0 {
                    p.mc_busy += 1;
                }
                if self.g(nets[10]) != 0 && self.g(nets[11]) != 2 {
                    p.pred_wait += 1;
                }
            }
        }
        self.mem.class = None;
        self.pace = Some(p);
    }
}

/// How a pace run's memory and display are set.
#[derive(Clone, Copy, Debug)]
enum PaceMem {
    /// Every request answered the clock after it is seen, nothing else
    /// asking: the bridge's own pace.
    Ideal,
    /// The SDRAM model with nothing else asking, the display off.
    Sdram,
    /// The SDRAM model, the display showing the panel's 720-pixel lines
    /// at 62.4 MHz and another master holding a tenth of the memory; the
    /// memory's clock `mt` ticks (`TICKS` 100 MHz, 3 166.7 MHz).
    Shared { mt: u64 },
    /// `sdram_burst` itself at 100 MHz behind `SDR_BRIDGE`, the part its
    /// tests' model, nothing else asking: `Sdram`'s case on the real
    /// controller.
    Controller,
}

/// Every memory a pace test runs each stream against.
const PACE_MEMS: [PaceMem; 5] = [
    PaceMem::Ideal,
    PaceMem::Sdram,
    PaceMem::Shared { mt: TICKS },
    PaceMem::Shared { mt: 3 },
    PaceMem::Controller,
];

/// JPEG alone, at a layout of 192 x 256 (6 x 8 tiles): the photographs.
const JPEG_PACE: Config = Config {
    dec: 0b001,
    tw: 6,
    th: 8,
    ..VIDEO
};

/// H.264 alone, the Constrained Baseline build, at 96 x 64 (3 x 2
/// tiles), so that `p_80x48_pan` fits.
const H264_PACE: Config = Config {
    dec: 0b100,
    tw: 3,
    th: 2,
    ..VIDEO
};

/// A pace build's twin for `PaceMem::Shared`: the same decoders and
/// layout, the panel's raster.
fn pace_panel_of(cfg: Config) -> Config {
    Config {
        dec: cfg.dec,
        tw: cfg.tw,
        th: cfg.th,
        dec_lay: cfg.dec_lay,
        ..panel(4)
    }
}

/// Decoder `dec` decoding `stream` alone through the GPU: DEC_START, then
/// each of its `n` pictures waited for and given straight back, so that
/// nothing but the decoder and (with `Shared`) the display uses the
/// memory. `small` is the build for `Ideal` and `Sdram`; `Shared` runs on
/// its `pace_panel_of` twin. Returns the probe and the pictures taken,
/// for the caller to hold against ffmpeg's.
fn pace_run(
    design: &Design,
    small: Config,
    mem: PaceMem,
    dec: u32,
    stream: &[u8],
    n: usize,
) -> Result<(PaceProbe, Vec<Pic>), String> {
    let (cfg, pace, periods) = match mem {
        PaceMem::Ideal => (
            small,
            Pace::Random { min: 0, stall: 0 },
            (SYS_PERIOD, PIX_PERIOD),
        ),
        PaceMem::Sdram => (small, Pace::Sdram { other: 0 }, (SYS_PERIOD, PIX_PERIOD)),
        PaceMem::Controller => (
            small,
            Pace::Random { min: 0, stall: 0 },
            (SYS_PERIOD, PIX_PERIOD),
        ),
        PaceMem::Shared { .. } => (
            pace_panel_of(small),
            Pace::Sdram { other: 10 },
            PANEL_PERIODS,
        ),
    };
    let mut b = Bench::with_periods(design, cfg, pace, 91, periods);
    if let PaceMem::Shared { mt } = mem {
        b.mem.mt = mt;
    }
    if let PaceMem::Controller = mem {
        b.mem.real = Some(Box::new(RealMem::new(sdr_design(), cfg.ram)));
    }
    b.vid = Some(VidProbe {
        layouts: Layout::each(&cfg),
        pics: Default::default(),
        taken: Vec::new(),
        nets: None,
        fb: FB_REGION,
        order: Default::default(),
    });
    let mut drv = Driver::new(&mut b)?;
    drv.defer = true;
    for (d, off) in [reg::FB_JPEG, reg::FB_MPEG2, reg::FB_H264]
        .into_iter()
        .enumerate()
    {
        if cfg.dec >> d & 1 == 0 {
            continue;
        }
        b.wr(off, RAM_BASE + FB_REGION[d])?;
        let (lo, hi) = b.vid.as_ref().expect("a probe").region(d);
        b.mem.allow(lo, hi - lo);
        drv.skip.push((us(lo - RAM_BASE), us(hi - RAM_BASE)));
    }
    if matches!(mem, PaceMem::Shared { .. }) {
        let fb = surface(&mut b, 0, 1440, 720, 24);
        show(&mut b, fb.base, 1440, None)?;
        while b.video.frames.len() < 2 {
            b.idle(200)?;
        }
    }
    let bs = [BS_JPEG, BS_MPEG2, BS_H264][us(u64::from(dec))];
    drv.place(&mut b, bs, stream);
    b.pace = Some(PaceProbe {
        dec: us(u64::from(dec)),
        want: n,
        ..PaceProbe::default()
    });
    let mut cmds = vec![Cmd::DecStart {
        dec,
        addr: RAM_BASE + bs,
        len: u32::try_from(stream.len()).expect("small"),
        last: true,
    }];
    for _ in 0..n {
        cmds.push(Cmd::DecWait(dec));
        cmds.push(Cmd::DecRelease { dec, slot: None });
    }
    cmds.push(Cmd::DecWait(dec));
    drv.push(&mut b, &cmds)?;
    drv.finish(&mut b, 40_000_000)?;
    let taken = b.vid.take().expect("a probe").taken;
    if taken.len() != n {
        return Err(format!("{} pictures, {n} expected", taken.len()));
    }
    let p = b.pace.take().expect("the probe");
    if p.pops.len() != n {
        return Err(format!("the probe saw {} pictures taken", p.pops.len()));
    }
    Ok((p, taken))
}

/// MPEG-2 decoding `stream` through `pace_run`, every picture held
/// against ffmpeg's decode as in `mpeg2_streams_decode_through_the_gpu`.
fn mpeg2_pace(design: &Design, mem: PaceMem, stream: &str) -> Result<PaceProbe, String> {
    let m2v = testdata(&format!("mpeg2/{stream}.m2v"));
    let (w, h) = size_in_name(stream);
    let ff = testdata(&format!("mpeg2/{stream}.yuv"));
    let per = us(u64::from(w * h * 3 / 2));
    let n = ff.len() / per;
    let (p, taken) =
        pace_run(design, VIDEO, mem, MPEG2, &m2v, n).map_err(|e| format!("{stream}: {e}"))?;
    for (k, pic) in taken.iter().enumerate() {
        let d = max_diff(&pic.cropped(), &ff[k * per..(k + 1) * per]);
        if d > 3 {
            return Err(format!("{stream} picture {k}: {d} from ffmpeg's decode"));
        }
    }
    Ok(p)
}

/// One line of a pace run: its clocks, a picture and a `unit` (`units`
/// of them a picture), and where the bridge's went.
fn print_pace(name: &str, mem: PaceMem, p: &PaceProbe, units: u64, unit: &str) {
    let pics = p.pops.len() as u64;
    let go = p.go.unwrap_or(0);
    let clocks = p.pops.last().copied().unwrap_or(0) - go;
    let written = p.last_write.saturating_sub(go);
    let [rd, wr] = p.kinds;
    let mut line = format!(
        "{name}, {mem:?}: {pics} pictures in {clocks} clocks, {} a picture, {} a {unit} (the \
         last write at {written}, {} a {unit}); the bridge asked {} clocks, {} of them on the \
         master port; reads {} continued / {} fresh / {} opening a row, writes {} / {} / {}; its \
         sequencer idle {}, writing {}, reading {}, fetching {}; the decoder's writes waiting \
         {}, its reads {}",
        clocks / pics,
        clocks / (units * pics),
        written / (units * pics),
        p.asked,
        p.on_port,
        rd[0],
        rd[1],
        rd[2],
        wr[0],
        wr[1],
        wr[2],
        p.q[0],
        p.q[1],
        p.q[2],
        p.q[3],
        p.wr_wait,
        p.rd_wait
    );
    if p.dec == 1 {
        line.push_str(&format!(
            "; mpeg2_mc busy {}, reconstruction waiting on it {}",
            p.mc_busy, p.pred_wait
        ));
    }
    println!("{line}");
}

/// A pace test's cases: the streams `var` names if set (comma-separated),
/// else `default`, each against every memory of `PACE_MEMS` — or only
/// those whose name (`Ideal`, `Sdram`, `Shared`) `PACE_MEM` names.
fn pace_cases(var: &str, default: &str) -> Vec<(PaceMem, String)> {
    let names: Vec<String> = std::env::var(var)
        .unwrap_or_else(|_| default.to_owned())
        .split(',')
        .map(str::to_owned)
        .collect();
    let only = std::env::var("PACE_MEM").ok();
    PACE_MEMS
        .into_iter()
        .filter(|m| {
            only.as_ref()
                .is_none_or(|o| format!("{m:?}").contains(o.as_str()))
        })
        .flat_map(|m| names.iter().map(move |s| (m, s.clone())))
        .collect()
}

/// MPEG-2's clocks a picture and a macroblock through the GPU's bridge,
/// for each memory of `PACE_MEMS` — `sdram_burst` itself among them,
/// behind `SDR_BRIDGE` — with where the bridge's clocks went:
/// printed, never asserted (a count of clocks, not a time). The same
/// streams as `mpeg2_dec`'s own `mpeg2_dec_cycles_a_macroblock`, which
/// counts the decoder against a memory that never waits.
///
/// Would catch: a picture that differs from ffmpeg's by more than the
/// tolerance, or a stream that does not finish. Would not catch a change
/// of pace, which it only prints.
#[test]
#[ignore = "a measurement for the README: minutes in the event simulator"]
fn mpeg2_pace_measured() {
    let small = design(VIDEO, None);
    let panel = design(pace_panel_of(VIDEO), None);
    let cases = pace_cases("MPEG2_PACE_STREAMS", "ip_64x48,ipb_64x48,pan_64x48");
    let results = jobs::map(&cases, |(mem, stream)| {
        let d = if matches!(mem, PaceMem::Shared { .. }) {
            &panel
        } else {
            &small
        };
        mpeg2_pace(d, *mem, stream)
    });
    for ((mem, stream), r) in cases.iter().zip(results) {
        let p = r.unwrap_or_else(|e| panic!("{e}"));
        let (w, h) = size_in_name(stream);
        let mbs = u64::from(w.div_ceil(16) * h.div_ceil(16));
        print_pace(stream, *mem, &p, mbs, "macroblock");
    }
}

/// An image's minimum coded units: 8 x 8 for grey and 4:4:4, 16 x 8 for
/// 4:2:2, 16 x 16 for 4:2:0.
fn mcus(fmt: u32, w: u32, h: u32) -> u64 {
    let (mw, mh) = match fmt {
        1 => (16, 16),
        2 => (16, 8),
        _ => (8, 8),
    };
    u64::from(w.div_ceil(mw) * h.div_ceil(mh))
}

/// JPEG's clocks an image and an MCU through the GPU's bridge, for the
/// memories of `mpeg2_pace_measured`: the corpus's two photographs
/// (`ff420_128x96_photo`, 48 MCUs, and `ff420_192x256_portrait`, 192),
/// each its own stream, at a layout that holds the larger. Printed, never
/// asserted.
///
/// Would catch: a picture that differs from ffmpeg's decode by more than
/// `jpeg_images_decode_through_the_gpu`'s 2, or an image that does not
/// finish. Would not catch a change of pace, which it only prints.
#[test]
#[ignore = "a measurement for the README: minutes in the event simulator"]
fn jpeg_pace_measured() {
    let small = design(JPEG_PACE, None);
    let panel = design(pace_panel_of(JPEG_PACE), None);
    let cases = pace_cases(
        "JPEG_PACE_IMAGES",
        "ff420_128x96_photo,ff420_192x256_portrait",
    );
    let results = jobs::map(&cases, |(mem, name)| {
        let d = if matches!(mem, PaceMem::Shared { .. }) {
            &panel
        } else {
            &small
        };
        let bytes = testdata(&format!("jpeg/{name}.jpg"));
        let ff = testdata(&format!("jpeg/{name}.yuv"));
        let (p, taken) =
            pace_run(d, JPEG_PACE, *mem, JPEG, &bytes, 1).map_err(|e| format!("{name}: {e}"))?;
        let got = taken[0].cropped();
        let diff = max_diff(&got, &ff);
        if diff > 2 || got.len() != ff.len() {
            return Err(format!("{name}: {diff} from ffmpeg's decode"));
        }
        Ok(p)
    });
    for ((mem, name), r) in cases.iter().zip(results) {
        let p = r.unwrap_or_else(|e: String| panic!("{e}"));
        let (w, h) = size_in_name(name);
        print_pace(name, *mem, &p, mcus(jpeg_fmt(name), w, h), "MCU");
    }
}

/// H.264's clocks a picture and a macroblock through the GPU's bridge,
/// for the memories of `mpeg2_pace_measured`, in the Constrained Baseline
/// build: `p_64x48_parts` (6 pictures, every partition), `p_64x48_ref4`
/// (10, four references) and `p_80x48_pan` (6, a panning window).
/// Printed, never asserted.
///
/// Its clocks are given to the decoder's last write as well as to the
/// last picture taken: `h264_dec` offers its last pictures only once the
/// stream has ended and its end-of-stream wait has passed.
///
/// Would catch: a picture whose md5 is not ffmpeg's, or a stream that
/// does not finish. Would not catch a change of pace, which it only
/// prints.
#[test]
#[ignore = "a measurement for the README: many minutes in the event simulator"]
fn h264_pace_measured() {
    let small = design(H264_PACE, None);
    let panel = design(pace_panel_of(H264_PACE), None);
    let cases = pace_cases(
        "H264_PACE_STREAMS",
        "p_64x48_parts,p_64x48_ref4,p_80x48_pan",
    );
    let results = jobs::map(&cases, |(mem, name)| {
        let d = if matches!(mem, PaceMem::Shared { .. }) {
            &panel
        } else {
            &small
        };
        let bytes = testdata(&format!("h264/{name}.264"));
        let md5s = h264_md5s(name).ok_or_else(|| format!("{name}: no md5 file"))?;
        let (p, taken) = pace_run(d, H264_PACE, *mem, H264, &bytes, md5s.len())
            .map_err(|e| format!("{name}: {e}"))?;
        for (k, (pic, m)) in taken.iter().zip(&md5s).enumerate() {
            if md5(&pic.cropped()) != *m {
                return Err(format!("{name}: frame {k} is not ffmpeg's"));
            }
        }
        Ok(p)
    });
    for ((mem, name), r) in cases.iter().zip(results) {
        let p = r.unwrap_or_else(|e: String| panic!("{e}"));
        let (w, h) = size_in_name(name);
        let mbs = u64::from(w.div_ceil(16) * h.div_ceil(16));
        print_pace(name, *mem, &p, mbs, "macroblock");
    }
}

// ---------------------------------------------------------------------------
// The real controller: `sdram_burst` behind a bridge, on the part's model
// ---------------------------------------------------------------------------

/// A bridge from the GPU's master port to one `sdram_burst` client port,
/// for `mpeg2_on_sdram_burst_measured` only: no package has one yet, and
/// this one is the simplest that reads ahead and posts writes, both in
/// the GPU's clock.
///
/// * a doubleword read asks for the words from it to the end of its
///   aligned group of four doublewords (at most 16 words, never across
///   an SDRAM row), and every doubleword of that group is answered from
///   the burst once its fourth word is in;
/// * a write is one four-word burst under its lanes, answered when the
///   bridge has it, its beats given after; any write forgets the group
///   read;
/// * one thing at a time: a request that needs the controller waits for
///   the write before it to be given and the read before it to be in.
const SDR_BRIDGE: &str = "
module sdr_bridge (
    input  wire        clk,
    input  wire        rst_n,
    input  wire        m_req,
    input  wire        m_we,
    input  wire [31:3] m_addr,
    input  wire [63:0] m_wdata,
    input  wire [7:0]  m_be,
    output reg         m_ready,
    output reg  [63:0] m_rdata,
    output reg         cmd_valid,
    input  wire        cmd_ready,
    output reg         cmd_we,
    output reg  [23:0] cmd_addr,
    output reg  [3:0]  cmd_len,
    output wire        wr_valid,
    input  wire        wr_ready,
    output wire [15:0] wr_data,
    output wire [1:0]  wr_be,
    input  wire        rd_valid,
    input  wire [15:0] rd_data
);
    wire [21:0] dw = m_addr[24:3];
    reg         g_v;
    reg  [21:0] g_base;
    reg  [2:0]  g_n;
    reg  [4:0]  g_got;
    reg  [63:0] g_d0, g_d1, g_d2, g_d3;
    wire        g_busy = g_v && g_got != {g_n, 2'b00};
    wire [21:0] g_off  = dw - g_base;
    wire        g_hit  = g_v && g_off < {19'd0, g_n};
    wire [4:0]  g_need = {g_off[2:0] + 3'd1, 2'b00};
    wire [63:0] g_pick = (g_off[1:0] == 2'd0) ? g_d0 : (g_off[1:0] == 2'd1) ? g_d1 :
                         (g_off[1:0] == 2'd2) ? g_d2 : g_d3;
    reg  [63:0] w_d;
    reg  [7:0]  w_b;
    reg  [2:0]  w_left;
    reg  [1:0]  w_i;
    assign wr_valid = w_left != 3'd0 && !cmd_valid;
    assign wr_data  = w_d[{w_i, 4'b0000} +: 16];
    assign wr_be    = w_b[{w_i, 1'b0} +: 2];
    wire        idle = !cmd_valid && w_left == 3'd0 && !g_busy;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            m_ready <= 1'b0;  m_rdata <= 64'd0;
            cmd_valid <= 1'b0; cmd_we <= 1'b0; cmd_addr <= 24'd0; cmd_len <= 4'd0;
            g_v <= 1'b0; g_base <= 22'd0; g_n <= 3'd0; g_got <= 5'd0;
            g_d0 <= 64'd0; g_d1 <= 64'd0; g_d2 <= 64'd0; g_d3 <= 64'd0;
            w_d <= 64'd0; w_b <= 8'd0; w_left <= 3'd0; w_i <= 2'd0;
        end else begin
            m_ready <= 1'b0;
            if (cmd_valid && cmd_ready) cmd_valid <= 1'b0;
            if (wr_valid && wr_ready) begin
                w_left <= w_left - 3'd1;
                w_i    <= w_i + 2'd1;
            end
            if (rd_valid) begin
                case (g_got[4:2])
                    3'd0:    g_d0[{g_got[1:0], 4'b0000} +: 16] <= rd_data;
                    3'd1:    g_d1[{g_got[1:0], 4'b0000} +: 16] <= rd_data;
                    3'd2:    g_d2[{g_got[1:0], 4'b0000} +: 16] <= rd_data;
                    default: g_d3[{g_got[1:0], 4'b0000} +: 16] <= rd_data;
                endcase
                g_got <= g_got + 5'd1;
            end
            if (m_req && !m_ready) begin
                if (m_we) begin
                    if (idle) begin
                        cmd_valid <= 1'b1;
                        cmd_we    <= 1'b1;
                        cmd_addr  <= {dw, 2'b00};
                        cmd_len   <= 4'd3;
                        w_d       <= m_wdata;
                        w_b       <= m_be;
                        w_left    <= 3'd4;
                        w_i       <= 2'd0;
                        g_v       <= 1'b0;
                        m_ready   <= 1'b1;
                    end
                end else if (g_hit) begin
                    if (g_got >= g_need) begin
                        m_rdata <= g_pick;
                        m_ready <= 1'b1;
                    end
                end else if (idle) begin
                    cmd_valid <= 1'b1;
                    cmd_we    <= 1'b0;
                    cmd_addr  <= {dw, 2'b00};
                    cmd_len   <= {~dw[1:0], 2'b11};
                    g_v       <= 1'b1;
                    g_base    <= dw;
                    g_n       <= 3'd4 - {1'b0, dw[1:0]};
                    g_got     <= 5'd0;
                end
            end
        end
    end
endmodule

module sdr_mem (
    input  wire        clk,
    input  wire        rst_n,
    input  wire        m_req,
    input  wire        m_we,
    input  wire [31:3] m_addr,
    input  wire [63:0] m_wdata,
    input  wire [7:0]  m_be,
    output wire        m_ready,
    output wire [63:0] m_rdata,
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
    input  wire [15:0] dq_rise,
    input  wire [15:0] dq_fall
);
    wire        cv, cr, cw, wv, wr, rv, rl;
    wire [23:0] ca;
    wire [3:0]  cl;
    wire [15:0] wd, rd;
    wire [1:0]  wb;
    sdr_bridge u_br (
        .clk(clk), .rst_n(rst_n),
        .m_req(m_req), .m_we(m_we), .m_addr(m_addr), .m_wdata(m_wdata), .m_be(m_be),
        .m_ready(m_ready), .m_rdata(m_rdata),
        .cmd_valid(cv), .cmd_ready(cr), .cmd_we(cw), .cmd_addr(ca), .cmd_len(cl),
        .wr_valid(wv), .wr_ready(wr), .wr_data(wd), .wr_be(wb),
        .rd_valid(rv), .rd_data(rd)
    );
    wire        cal_busy, cal_ok, cal_edge, dly_ld;
    wire [4:0]  cal_tap, dly_tap;
    wire [1:0]  cal_lat;
    sdram_burst #(
        .NPORTS(1), .PRIO(32'h1), .CLK_MHZ(100), .CAS_LATENCY(3),
        .T_INIT_US(2), .CAL_EN(0)
    ) u_ctl (
        .clk(clk), .rst_n(rst_n),
        .cmd_valid(cv), .cmd_ready(cr), .cmd_we(cw), .cmd_addr(ca), .cmd_len(cl),
        .wr_valid(wv), .wr_ready(wr), .wr_data(wd), .wr_be(wb),
        .rd_valid(rv), .rd_data(rd), .rd_last(rl),
        .init_done(init_done), .cal_req(1'b0), .cal_busy(cal_busy), .cal_ok(cal_ok),
        .cal_tap(cal_tap), .cal_edge(cal_edge), .cal_lat(cal_lat),
        .sdram_cke(sdram_cke), .sdram_cs_n(sdram_cs_n), .sdram_ras_n(sdram_ras_n),
        .sdram_cas_n(sdram_cas_n), .sdram_we_n(sdram_we_n), .sdram_ba(sdram_ba),
        .sdram_a(sdram_a), .sdram_dqm(sdram_dqm), .sdram_dq_o(sdram_dq_o),
        .sdram_dq_oe(sdram_dq_oe), .dq_rise(dq_rise), .dq_fall(dq_fall),
        .dly_tap(dly_tap), .dly_ld(dly_ld), .ref_hold(1'b0)
    );
endmodule
";

/// `SDR_BRIDGE` and `sdram_burst` elaborated, once a run: leaked, as a
/// simulator of it must outlive the bench that holds it.
fn sdr_design() -> &'static Design {
    let mut all = vec![
        read("ip/memory/sdram_burst/rtl/sdram_burst.v"),
        ("sdr_bridge.v".to_owned(), SDR_BRIDGE.to_owned()),
    ];
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let mut files = Vec::new();
    for (path, text) in all.drain(..) {
        let id = map.add(path, &text).expect("the source fits");
        files.push(parse_source(
            &mut map,
            id,
            Dialect::Verilog2005,
            &mut NoIncludes,
            &mut diags,
        ));
    }
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    let options = ElabOptions::new(Dialect::Verilog2005).with_top("sdr_mem");
    let refs: Vec<_> = files.iter().collect();
    let design = elaborate(&refs, &options, &mut diags);
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    Box::leak(Box::new(design.expect("a design")))
}

/// The real controller in step with the GPU's clock: `sdr_mem`'s
/// simulator and the part's model (`tests/sdram_model`), whose words are
/// `sdram_burst`'s addresses, a byte offset in RAM halved.
struct RealMem {
    sim: Simulator<'static>,
    model: Sdram,
    /// `clk`, `rst_n`, the master port's seven, `init_done`, the pins'
    /// ten, `dq_rise`, `dq_fall`.
    n: Vec<NetHandle>,
    cycle: u64,
    /// One bit a doubleword: the GPU has written it, so the part's copy
    /// is the only one. Any other is copied from the bench's RAM into the
    /// part as the GPU first asks for it (the driver writes the ring and
    /// the streams into that RAM, not through the controller).
    written: Vec<bool>,
}

impl RealMem {
    fn new(design: &'static Design, bytes: usize) -> RealMem {
        let sim = Simulator::new(design, SimOptions::default())
            .unwrap_or_else(|d| panic!("cannot simulate: {} problem(s)", d.len()));
        let top = sim.top_name().to_owned();
        let n = [
            "clk",
            "rst_n",
            "m_req",
            "m_we",
            "m_addr",
            "m_wdata",
            "m_be",
            "m_ready",
            "m_rdata",
            "init_done",
            "sdram_cke",
            "sdram_cs_n",
            "sdram_ras_n",
            "sdram_cas_n",
            "sdram_we_n",
            "sdram_ba",
            "sdram_a",
            "sdram_dqm",
            "sdram_dq_o",
            "sdram_dq_oe",
            "dq_rise",
            "dq_fall",
        ]
        .iter()
        .map(|name| {
            sim.net(&format!("{top}.{name}"))
                .unwrap_or_else(|| panic!("no net {name}"))
        })
        .collect();
        let mut t = Timing::w9825g6kh6(100, 3);
        t.init_ps = 2_000_000;
        let mut r = RealMem {
            sim,
            model: Sdram::new(t),
            n,
            cycle: 0,
            written: vec![false; bytes / 8],
        };
        for (k, w) in [
            (1, 1),
            (2, 1),
            (3, 1),
            (4, 29),
            (5, 64),
            (6, 8),
            (20, 16),
            (21, 16),
        ] {
            r.sim.set(r.n[k], Logic::from_u64(0, w));
        }
        r.sim.set(r.n[0], Logic::from_bool(false));
        for _ in 0..2 {
            r.clock();
        }
        r.sim.set(r.n[1], Logic::from_bool(true));
        r
    }

    fn clock(&mut self) {
        self.sim.run_for(1);
        self.sim.set(self.n[0], Logic::from_bool(true));
        self.sim.run_for(1);
        self.sim.set(self.n[0], Logic::from_bool(false));
    }

    fn g(&self, k: usize) -> u64 {
        get(&self.sim, self.n[k], "a net of sdram_burst's")
    }

    /// One clock with `req` on the port: the answer the bridge gives in
    /// it, if any.
    fn step(&mut self, req: Option<Req>) -> Result<Option<u64>, String> {
        let m = self.cycle;
        let r = req.unwrap_or(Req {
            addr: 0,
            we: false,
            wdata: 0,
            be: 0,
        });
        let dq = match self.model.output(m) {
            Some(o) if o.masked == 0 => o.value,
            _ => 0,
        };
        let s = &mut self.sim;
        s.set(self.n[2], Logic::from_u64(u64::from(req.is_some()), 1));
        s.set(self.n[3], Logic::from_u64(u64::from(r.we), 1));
        s.set(self.n[4], Logic::from_u64(r.addr >> 3, 29));
        s.set(self.n[5], Logic::from_u64(r.wdata, 64));
        s.set(self.n[6], Logic::from_u64(r.be, 8));
        s.set(self.n[20], Logic::from_u64(u64::from(dq), 16));
        s.run_for(1);
        let answer = (self.g(7) != 0).then(|| self.g(8));
        self.clock();
        let pins = SdPins {
            cke: self.g(10) == 1,
            cs_n: self.g(11) == 1,
            ras_n: self.g(12) == 1,
            cas_n: self.g(13) == 1,
            we_n: self.g(14) == 1,
            ba: us(self.g(15)),
            a: u16::try_from(self.g(16)).expect("13 bits"),
            dqm: u8::try_from(self.g(17)).expect("2 bits"),
            dq: u16::try_from(self.g(18)).expect("16 bits"),
            oe: self.g(19) == 1,
        };
        self.model.step(m + 1, pins);
        self.model.settle_output(m + 1);
        self.cycle += 1;
        if let Some(e) = self.model.errors.first() {
            return Err(format!("the SDRAM model: {e}"));
        }
        Ok(answer)
    }
}

/// A video played: each MPEG-2 picture blitted into the back buffer,
/// scaled to the panel, its slot given back, then FLIP with WAIT. The
/// memory is compared as everywhere; and every frame the display showed
/// from the first flip on must be one of the pictures, rendered by the
/// reference, whole, in order, none skipped.
fn video_flips(design: &Design, seed: u64, stream: &str) -> Result<usize, String> {
    let (mut b, mut drv, _) = video_bench(design, VIDEO, Pace::Random { min: 0, stall: 10 }, seed)?;
    let fbs = [
        surface(&mut b, FB_A, 96, 48, 32),
        surface(&mut b, FB_B, 96, 48, 32),
    ];
    let m2v = testdata(&format!("mpeg2/{stream}.m2v"));
    let (w, h) = size_in_name(stream);
    let n = testdata(&format!("mpeg2/{stream}.yuv")).len() / us(u64::from(w * h * 3 / 2));
    drv.place(&mut b, BS_MPEG2, &m2v);
    let whole = Rect {
        x: 0,
        y: 0,
        w: 48,
        h: 32,
    };
    let src = Rect {
        x: 0,
        y: 0,
        w: i(w),
        h: i(h),
    };
    let mut cmds = vec![Cmd::DecStart {
        dec: MPEG2,
        addr: RAM_BASE + BS_MPEG2,
        len: u32::try_from(m2v.len()).expect("small"),
        last: true,
    }];
    for k in 0..n {
        let back = fbs[(k + 1) % 2];
        cmds.extend([
            Cmd::DecWait(MPEG2),
            Cmd::Dst(back),
            Cmd::Yuv {
                dec: MPEG2,
                slot: None,
                dst: whole,
                src,
                bil: true,
                mat: 1,
            },
            Cmd::DecRelease {
                dec: MPEG2,
                slot: None,
            },
            Cmd::Flip {
                base: back.base,
                wait: true,
            },
        ]);
    }
    drv.push(&mut b, &cmds)?;
    drv.finish(&mut b, 10_000_000)?;
    // Two frames more, so that the last picture is shown.
    let shown = b.video.frames.len();
    while b.video.frames.len() < shown + 2 {
        b.idle(500)?;
    }
    // The pictures as the reference blits them.
    let taken = b.vid.as_ref().expect("a probe").taken.clone();
    if taken.len() != n {
        return Err(format!("{} pictures taken, {n} expected", taken.len()));
    }
    let k1 = ycc_constants(1);
    let images: Vec<Vec<u16>> = taken
        .iter()
        .map(|p| {
            let mut img = vec![0u16; 48 * 32];
            let get = |x: i64, y: i64| p.rgb(x, y, 1, &k1);
            for (x, y, c) in resample(&fbs[0], whole, src, true, None, &get) {
                img[us(u64::try_from(y * 48 + x).expect("inside"))] = c;
            }
            img
        })
        .collect();
    let mut next = 0;
    for (k, (scan, frame)) in b.video.frames.iter().enumerate() {
        let from_buffer = scan.en && (scan.base == fbs[0].base || scan.base == fbs[1].base);
        let which = images.iter().position(|img| img == frame);
        match which {
            Some(p) if p == next || (next > 0 && p == next - 1) => {
                if p == next {
                    next += 1;
                }
            }
            Some(p) => {
                return Err(format!(
                    "frame {k} shows picture {p} where {} or {next} was due",
                    next.saturating_sub(1)
                ));
            }
            None if next > 0 && from_buffer => {
                return Err(format!(
                    "frame {k} is no picture: a torn or unfinished frame"
                ));
            }
            None => {}
        }
    }
    if next != n {
        return Err(format!("{next} of {n} pictures shown"));
    }
    Ok(n)
}

/// Would catch: a picture blitted wrong or into the buffer on screen
/// (a frame is then no picture, or a torn one), FLIP's wait not waiting
/// for the decoder's pictures, a picture shown out of order or skipped,
/// and the scanned stream not what memory held (the bench's pixel check).
/// Would not catch: what the drawing tests already cover and this does
/// not repeat (every pan and wrap of the display).
#[test]
fn a_video_plays_with_flip_between_frames() {
    let design = design(VIDEO, None);
    let n = video_flips(&design, 121, "ipb_64x48").unwrap_or_else(|e| panic!("{e}"));
    assert!(n >= 6, "{n} pictures");
}

/// A stream a decoder refuses: DEC_WAIT halts with error 5, DEC_ERR
/// says which decoder and its status, DECERR and ERROR pend, nothing
/// after it is drawn; RESET clears the decoder too, and the next stream
/// decodes.
fn refused(design: &Design, dec: u32, file: &str, status: u64) -> Result<(), String> {
    let (mut b, mut drv, _) = video_bench(design, VIDEO, Pace::Random { min: 0, stall: 10 }, 131)?;
    let bad = testdata(file);
    let bs = if dec == JPEG { BS_JPEG } else { BS_MPEG2 };
    drv.place(&mut b, bs, &bad);
    b.wr(reg::EN, P_ERROR | P_DECERR)?;
    drv.push(
        &mut b,
        &[Cmd::DecStart {
            dec,
            addr: RAM_BASE + bs,
            len: u32::try_from(bad.len()).expect("small"),
            last: true,
        }],
    )?;
    let at = drv.tail;
    drv.push(
        &mut b,
        &[
            Cmd::DecWait(dec),
            Cmd::Fill(
                Rect {
                    x: 0,
                    y: 0,
                    w: 30,
                    h: 30,
                },
                0x7777,
            ),
        ],
    )?;
    b.wait_irq(3_000_000)?;
    // The DECERR interrupt may come first; wait for the halt.
    let mut tries = 0;
    while b.rd(reg::PEND)? & P_ERROR == 0 {
        b.idle(1000)?;
        tries += 1;
        if tries > 3000 {
            return Err("DECERR but no halt".into());
        }
    }
    let (pend, status_r, err_at, derr) = (
        b.rd(reg::PEND)?,
        b.rd(reg::STATUS)?,
        b.rd(reg::ERR_AT)?,
        b.rd(reg::DEC_ERR)?,
    );
    if pend & P_DECERR == 0 || (status_r >> 8) & 7 != 5 || err_at != at {
        return Err(format!(
            "PEND {pend:#x}, STATUS {status_r:#x}, ERR_AT {err_at:#x} after a refusal"
        ));
    }
    if derr != u64::from(dec) << 8 | status {
        return Err(format!(
            "DEC_ERR {derr:#x}, not decoder {dec} status {status:#x}"
        ));
    }
    drv.st.refuse[us(u64::from(dec))] = true;
    drv.settle(&mut b);
    drv.compare(&b)?;
    // RESET: the engine and the decoders.
    b.wr(reg::CTRL, 3)?;
    while b.rd(reg::CTRL)? & 2 != 0 {}
    b.wr(reg::PEND, 0x7F)?;
    let ds = b.rd(reg::DEC_STATUS)?;
    if ds & 0xFFFF != 0 {
        return Err(format!("DEC_STATUS {ds:#x} after the reset"));
    }
    drv.tail = 0;
    drv.halt = None;
    drv.st.refuse = [false; 3];
    let good = testdata("jpeg/ff420_48x32_q3.jpg");
    drv.place(&mut b, BS_JPEG, &good);
    let mut cmds = vec![
        Cmd::DecStart {
            dec: JPEG,
            addr: RAM_BASE + BS_JPEG,
            len: u32::try_from(good.len()).expect("small"),
            last: true,
        },
        Cmd::DecWait(JPEG),
    ];
    cmds.extend(three_blits(JPEG, 48, 32, 3));
    cmds.push(Cmd::DecRelease {
        dec: JPEG,
        slot: None,
    });
    drv.push(&mut b, &cmds)?;
    b.wr(reg::EN, P_CMD | P_ERROR)?;
    drv.finish(&mut b, 3_000_000)
}

/// A progressive JPEG (status bit 0) and an MPEG-1 stream (bit 0 of
/// MPEG-2's), each refused, then a good image after a reset.
///
/// Would catch: a refusal waited on for ever (the halt never comes), the
/// wrong decoder or status reported, a command after the refusal carried
/// out (the fill after it is compared), a reset that leaves the decoder
/// refused (the next image would not decode). Would not catch: a refusal
/// reported only after a picture of the same stream, which these streams
/// do not have.
#[test]
fn a_refused_stream_halts_with_the_decoders_status() {
    let design = design(VIDEO, None);
    let cases = [
        (JPEG, "jpeg/cj_progressive_32x16.jpg", 0x01u64),
        (MPEG2, "mpeg2/mpeg1_64x48.m1v", 0x01),
    ];
    for r in jobs::map(&cases, |(d, f, s)| refused(&design, *d, f, *s)) {
        r.unwrap_or_else(|e| panic!("{e}"));
    }
}

/// A decoder that was not built, and slots that are not held: errors 4
/// and 6, with nothing after them drawn, and the reset recovering.
///
/// Would catch: a command to a missing decoder waiting for ever or doing
/// something, a slot given back or blitted that the GPU does not hold.
/// Would not catch: a slot held by the GPU but stale — the decoder's
/// table is what it is.
#[test]
fn a_decoder_left_out_and_a_bad_slot_halt() {
    let design = design(VIDEO, None);
    let r = Rect {
        x: 0,
        y: 0,
        w: 8,
        h: 8,
    };
    let cases = [
        (Cmd::DecWait(H264), Halt::NoDecoder),
        (
            Cmd::DecStart {
                dec: 3,
                addr: RAM_BASE,
                len: 8,
                last: true,
            },
            Halt::NoDecoder,
        ),
        (
            Cmd::Yuv {
                dec: H264,
                slot: None,
                dst: r,
                src: r,
                bil: false,
                mat: 0,
            },
            Halt::NoDecoder,
        ),
        (
            Cmd::DecRelease {
                dec: JPEG,
                slot: Some(2),
            },
            Halt::BadSlot,
        ),
        (
            Cmd::Yuv {
                dec: MPEG2,
                slot: Some(1),
                dst: r,
                src: r,
                bil: true,
                mat: 1,
            },
            Halt::BadSlot,
        ),
    ];
    for res in jobs::map(&cases, |(c, h)| bad_command_on(&design, VIDEO, c, *h)) {
        res.unwrap_or_else(|e| panic!("{e}"));
    }
}

/// The README's table of the conversion's constants is what the formulas
/// give, and limited range is `frame_scanout`'s `ycbcr_rgb`: no
/// simulation.
#[test]
fn the_colour_constants_are_the_formulas() {
    let table: [[i64; 5]; 4] = [
        [4769, 6537, 1605, 3330, 8263],
        [4769, 7343, 873, 2183, 8652],
        [4096, 5743, 1410, 2925, 7258],
        [4096, 6450, 767, 1917, 7601],
    ];
    for (mat, row) in table.iter().enumerate() {
        assert_eq!(
            &ycc_constants(u32::try_from(mat).expect("small")),
            row,
            "matrix {mat}"
        );
    }
    // The 565 narrowing: round to the nearest, no ties, and the RTL's
    // (t + (t >> 8) + 1) >> 8 for t / 255.
    for c in 0..=255i64 {
        for m in [31, 63] {
            let t = c * m + 127;
            assert_eq!((t + (t >> 8) + 1) >> 8, t / 255, "{c} to {m}");
            let exact = c * m * 2;
            assert_ne!(exact % 510, 255, "a tie at {c}");
        }
    }
    // Black, white and the primaries at limited range.
    let k = ycc_constants(0);
    assert_eq!(ycc(16, 128, 128, 0, &k), 0);
    assert_eq!(ycc(235, 128, 128, 0, &k), 0xFFFF);
    let kf = ycc_constants(2);
    assert_eq!(ycc(0, 128, 128, 2, &kf), 0);
    assert_eq!(ycc(255, 128, 128, 2, &kf), 0xFFFF);
}

/// H.264's md5 files: one line a frame, "N md5".
fn h264_md5s(name: &str) -> Option<Vec<String>> {
    let p = root().join(format!("testdata/ip/h264/{name}.md5"));
    let text = fs::read_to_string(p).ok()?;
    Some(
        text.lines()
            .filter(|l| !l.starts_with('#'))
            .filter_map(|l| l.split_whitespace().nth(1).map(str::to_owned))
            .collect(),
    )
}

/// RFC 1321, as `tests/ip_h264_dec.rs` has it (and holds to the RFC's
/// own test suite there).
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
}

/// H.264 alone, the Constrained Baseline build.
const VIDEO_H264: Config = Config {
    dec: 0b100,
    ..VIDEO
};

/// Constrained Baseline streams through the GPU: every frame's md5
/// against ffmpeg's, the blits byte for byte, PIC_SIZE and the crop.
fn h264s(design: &Design, seed: u64, names: &[&str]) -> Result<usize, String> {
    let (mut b, mut drv, _) =
        video_bench(design, VIDEO_H264, Pace::Random { min: 0, stall: 20 }, seed)?;
    let mut want = Vec::new();
    for (k, name) in names.iter().enumerate() {
        let Some(md5s) = h264_md5s(name) else {
            println!("{name}: no md5 file, skipped");
            continue;
        };
        let bytes = testdata(&format!("h264/{name}.264"));
        let (w, h) = size_in_name(name);
        drv.place(&mut b, BS_H264, &bytes);
        let mut cmds = vec![Cmd::DecStart {
            dec: H264,
            addr: RAM_BASE + BS_H264,
            len: u32::try_from(bytes.len()).expect("small"),
            last: true,
        }];
        for p in 0..md5s.len() {
            cmds.push(Cmd::DecWait(H264));
            cmds.extend(three_blits(
                H264,
                w,
                h,
                u32::try_from(k + p).expect("small"),
            ));
            cmds.push(Cmd::DecRelease {
                dec: H264,
                slot: None,
            });
        }
        cmds.push(Cmd::DecWait(H264));
        drv.push(&mut b, &cmds)?;
        drv.finish(&mut b, 20_000_000)?;
        let info = b.rd(reg::PIC_INFO)?;
        if info & 0x3C0 != 1 << 9 | 2 << 6 {
            return Err(format!("{name}: PIC_INFO {info:#x} after the stream ended"));
        }
        want.extend(md5s.into_iter().map(|m| (*name, w, h, m)));
    }
    let ds = b.rd(reg::DEC_STATUS)?;
    let taken = &b.vid.as_ref().expect("a probe").taken;
    if taken.len() != want.len() {
        return Err(format!(
            "{} frames, {} expected; DEC_STATUS {ds:#x}, transfers by client {:?}",
            taken.len(),
            want.len(),
            b.xfers
        ));
    }
    for (k, (p, (name, w, h, m))) in taken.iter().zip(&want).enumerate() {
        if (p.w, p.h, p.fmt) != (*w, *h, 1) {
            return Err(format!(
                "{name}: frame {k} is {}x{} format {}",
                p.w, p.h, p.fmt
            ));
        }
        if md5(&p.cropped()) != *m {
            return Err(format!("{name}: frame {k} is not ffmpeg's"));
        }
    }
    Ok(taken.len())
}

/// I and P pictures, and a cropped picture (30 x 18 from 32 x 32), the
/// Constrained Baseline build. Ignored: the H.264 decoder in the event
/// simulator takes half a minute in a release build (27.6 s, 10 December 2026).
///
/// Would catch, beyond the others: the crop (PIC_SIZE, and the blits'
/// origin), the H.264 decoder's bridge (every frame's md5). Would not
/// catch: a crop with a left or top offset — libx264 crops at the right
/// and bottom only, and no stream here has one.
#[test]
#[ignore = "half a minute in a release build, minutes in a debug one: H.264 in the event simulator"]
fn h264_streams_decode_through_the_gpu() {
    let design = design(VIDEO_H264, None);
    let n = h264s(
        &design,
        141,
        &["intra_32x32_qp26", "p_32x32_dump", "crop_30x18"],
    )
    .unwrap_or_else(|e| panic!("{e}"));
    assert!(n > 0, "no frame");
}

/// Which video check a fault is for.
#[derive(Clone, Copy, Debug)]
enum VCheck {
    /// 4:2:0 at an odd size, 4:2:2 and 4:4:4.
    Jpeg,
    /// Motion JPEG: four pictures through three slots.
    Mjpeg,
    /// MPEG-2 with B pictures, beside Motion JPEG.
    Mpeg2,
    /// `jpeg_images_decode_through_the_gpu` exactly: its images, its
    /// stalling memory and seed.
    JpegStalling,
    /// 4:2:0 at an odd size under a memory that answers each write 40
    /// clocks after it is seen: the decoder's write queue fills, and the
    /// check says so if it never does.
    JpegSlow,
    /// MPEG-2 beside Motion JPEG, each decoder at its own layout
    /// (`TWO_LAYOUTS`, the build this check runs on).
    TwoLayouts,
}

fn run_vcheck(design: &Design, check: VCheck) -> Result<(), String> {
    let quick = Pace::Random { min: 0, stall: 0 };
    match check {
        VCheck::Jpeg => jpegs(
            design,
            quick,
            201,
            &["ff420_37x21_q5", "ff422_48x32_q2", "cj444_24x16_q100"],
        )
        .map(|_| ()),
        VCheck::Mjpeg => jpegs(design, quick, 202, &["ffmjpeg_48x32_4f"]).map(|_| ()),
        VCheck::Mpeg2 => mpeg2_and_jpeg(design, VIDEO, quick, 203, "ipb_64x48").map(|_| ()),
        VCheck::TwoLayouts => {
            mpeg2_and_jpeg(design, TWO_LAYOUTS, quick, 204, "ipb_64x48").map(|_| ())
        }
        VCheck::JpegStalling => jpegs(
            design,
            Pace::Random { min: 0, stall: 30 },
            101,
            &JPEG_IMAGES,
        )
        .map(|_| ()),
        VCheck::JpegSlow => jpegs(
            design,
            Pace::SlowWrites { min: 40 },
            205,
            &["ff420_37x21_q5"],
        )
        .map(|_| ()),
    }
}

const VFAULTS: &[(&str, Fault, VCheck)] = &[
    (
        "MPEG-2's rows read at JPEG's layout",
        Fault {
            from: "| ({13{m_dsel[1]}} & a_m[23:11])",
            to: "| ({13{m_dsel[1]}} & a_j[23:11])",
        },
        VCheck::TwoLayouts,
    ),
    (
        "MPEG-2's slot placed at JPEG's FRAME_ROWS",
        Fault {
            from: "| ({17{m_dsel[1]}} & ({13'd0, m_slot} * {4'd0, F_FM}))",
            to: "| ({17{m_dsel[1]}} & ({13'd0, m_slot} * {4'd0, F_FJ}))",
        },
        VCheck::TwoLayouts,
    ),
    (
        "the layout chosen by the decoder of the command before",
        Fault {
            from: "m_dsel <= d_one;",
            to: "m_dsel <= (m_dsel == 3'd0) ? d_one : m_dsel;",
        },
        VCheck::TwoLayouts,
    ),
    (
        "every decoder built at DEC_TW x DEC_TH",
        Fault {
            from: ".TW (LTW), .TH (LTH)",
            to: ".TW (DEC_TW), .TH (DEC_TH)",
        },
        VCheck::TwoLayouts,
    ),
    (
        "DEC_LAYOUT_MPEG2 reads JPEG's word",
        Fault {
            from: "R_LAYM:    rd32 = LAYM_V;",
            to: "R_LAYM:    rd32 = LAYJ_V;",
        },
        VCheck::TwoLayouts,
    ),
    (
        "4:2:0's kept chroma row taken for any luma row",
        Fault {
            from: "cr_v && (cr_row == yl_y[10:1]);",
            to: "cr_v;",
        },
        VCheck::Jpeg,
    ),
    (
        "4:2:x chroma always from the first half of its doubleword",
        Fault {
            from: "(m_fmt == 2'd3) ? c_i : {c_kx[0], c_i[2:1]};",
            to: "(m_fmt == 2'd3) ? c_i : {1'b0, c_i[2:1]};",
        },
        VCheck::Jpeg,
    ),
    (
        "the 4:2:0 chroma row not halved",
        Fault {
            from: "(f_nxt != 2'd0 && m_fmt == 2'd1) ? {1'b0, yl_y[10:1]} : yl_y;",
            to: "yl_y;",
        },
        VCheck::Jpeg,
    ),
    (
        "full range converted with limited range's luma offset",
        Fault {
            from: "(mat[1] ? 10'sd0 : 10'sd16)",
            to: "10'sd16",
        },
        VCheck::Jpeg,
    ),
    (
        "green narrowed to six bits without rounding",
        Fault {
            from: "* 14'd63 + 14'd127;",
            to: "* 14'd63;",
        },
        VCheck::Jpeg,
    ),
    (
        "a picture offered in the clock it rises, its last burst unwritten",
        Fault {
            from: "&& !(d_rise && w_pend)",
            to: "",
        },
        VCheck::JpegStalling,
    ),
    (
        "a picture offered with its last rows still in the write queue",
        Fault {
            from: "assign w_pend = cst != C_FREE || wq_n != {(WQB+1){1'b0}};",
            to: "assign w_pend = cst != C_FREE;",
        },
        VCheck::JpegSlow,
    ),
    (
        "a read command taken with writes queued",
        Fault {
            from: "&& wq_n == {(WQB+1){1'b0}} && !(f_want && f_prio);",
            to: "&& !(f_want && f_prio);",
        },
        VCheck::Mpeg2,
    ),
    (
        "a burst's beats taken with the write queue full",
        Fault {
            from: "assign wr_ready[0]  = cst == C_FILL && wq_room;",
            to: "assign wr_ready[0]  = cst == C_FILL;",
        },
        VCheck::JpegSlow,
    ),
    (
        "a run of writes goes on with the head's data again",
        Fault {
            from: "c_wdata <= wq_d[wq_rp1];",
            to: "c_wdata <= wq_d[wq_rp];",
        },
        VCheck::JpegSlow,
    ),
    (
        "a write's third lane gathered into its second",
        Fault {
            from: "2'd2:    begin c_dn[47:32]",
            to: "2'd2:    begin c_dn[31:16]",
        },
        VCheck::Jpeg,
    ),
    (
        "port 1 hands over the word in the next lane",
        Fault {
            from: "rbuf[{r_lane, 4'b0000} +: 16]",
            to: "rbuf[{r_lane + 2'd1, 4'b0000} +: 16]",
        },
        VCheck::Mpeg2,
    ),
    (
        "port 1 asks for a doubleword with nowhere to put its answer",
        Fault {
            from: "wire        r_ask    = r_act && !wb_next && (!c_req || c_ready);",
            to: "wire        r_ask    = r_act && (!c_req || c_ready);",
        },
        VCheck::Mpeg2,
    ),
    (
        "DEC_RELEASE never reaches the decoder",
        Fault {
            from: "rel_q <= rel && dec_run && !rst_req;",
            to: "rel_q <= 1'b0;",
        },
        VCheck::Mjpeg,
    ),
    (
        "the bitstream's bytes from the wrong end of each doubleword",
        Fault {
            from: "fbuf[{fb_ptr, 3'b000} +: 8]",
            to: "fbuf[{~fb_ptr, 3'b000} +: 8]",
        },
        VCheck::Jpeg,
    ),
];

/// Each fault above must fail its check: the decoders' part of the GPU.
#[test]
fn the_video_bench_catches_deliberate_faults() {
    let results = jobs::map(VFAULTS, |(name, fault, check)| {
        let cfg = if matches!(check, VCheck::TwoLayouts) {
            TWO_LAYOUTS
        } else {
            VIDEO
        };
        let d = design(cfg, Some(*fault));
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run_vcheck(&d, *check)));
        let said = match r {
            Ok(Ok(())) => None,
            Ok(Err(e)) => Some(e),
            Err(p) => Some(
                p.downcast_ref::<String>()
                    .cloned()
                    .or_else(|| p.downcast_ref::<&str>().map(|s| (*s).to_owned()))
                    .unwrap_or_else(|| "a panic".to_owned()),
            ),
        };
        (*name, *check, said)
    });
    let mut missed = Vec::new();
    for (name, check, said) in results {
        match said {
            Some(e) => eprintln!("caught: {name} ({check:?}): {e}"),
            None => missed.push(name),
        }
    }
    assert!(missed.is_empty(), "faults no check noticed: {missed:?}");
}

// ---------------------------------------------------------------------------
// Full size: clocks a frame
// ---------------------------------------------------------------------------

/// The panel's whole raster, 720 x 1280 in 800 x 1300 at 62.4 MHz beside
/// a 100 MHz `clk`, the defaults otherwise, and `STUB_JPEG` offering a
/// 720 x 1280 4:2:0 picture in a 720 x 1280 frame layout (23 x 40
/// tiles): what full-size video asks of the engine, without decoding a
/// full-size picture in simulation.
fn full_cfg() -> Config {
    Config {
        dw: 64,
        h: [720, 24, 16, 40],
        v: [1280, 8, 4, 8],
        lines: 4,
        lb_pix: 2048,
        border: 0,
        dec: 1,
        tw: 23,
        th: 40,
        dec_lay: None,
        stub: Some(StubPic {
            w: 720,
            h: 1280,
            fmt: 1,
        }),
        ram: 16 << 20,
        layers: 1,
    }
}

/// Where things live in the full-size runs (offsets in RAM): the
/// stand-in decoder's slots, the framebuffer shown and the one drawn.
const FULL_SLOTS: u64 = 0x20_0000;
const FULL_A: u64 = 0x80_0000;
const FULL_B: u64 = 0xA0_0000;
/// The crossfade's other picture.
const FULL_C: u64 = 0xC0_0000;

/// What one full-size command cost.
#[derive(Debug)]
struct OpReport {
    name: &'static str,
    /// From the tail's write to the FENCE after it.
    clocks: u64,
    engine: u64,
    scan: u64,
    /// The display's lines due while it ran, late, and the least slack.
    due: usize,
    late: u64,
    min_slack: i64,
}

/// The full-size commands, each alone with the display showing another
/// framebuffer and the memory shaped like the SDRAM (`mt`: its clock,
/// `TICKS` for 100 MHz, 3 for 166.7 MHz; another master at a tenth),
/// each timed in clocks and every byte compared after it.
fn full_size(
    design: &Design,
    mt: u64,
    n_ops: usize,
    pick: Option<&[usize]>,
) -> Result<Vec<OpReport>, String> {
    let cfg = full_cfg();
    let mut b = Bench::with_periods(design, cfg, Pace::Sdram { other: 10 }, 91, PANEL_PERIODS);
    b.mem.mt = mt;
    b.margin = Some(Margin {
        armed: true,
        ..Margin::default()
    });
    b.vid = Some(VidProbe {
        layouts: Layout::each(&cfg),
        pics: Default::default(),
        taken: Vec::new(),
        nets: None,
        fb: [FULL_SLOTS, 0, 0],
        order: Default::default(),
    });
    let a = surface(&mut b, FULL_A, 1440, 720, 1280);
    let fb = surface(&mut b, FULL_B, 1440, 720, 1280);
    let mut drv = Driver::new(&mut b)?;
    drv.defer = true;
    b.wr(reg::FB_JPEG, RAM_BASE + FULL_SLOTS)?;
    let (lo, hi) = b.vid.as_ref().expect("a probe").region(0);
    b.mem.allow(lo, hi - lo);
    drv.skip.push((us(lo - RAM_BASE), us(hi - RAM_BASE)));
    show(&mut b, a.base, 1440, None)?;
    drv.push(&mut b, &[Cmd::Dst(fb), Cmd::Src(a), Cmd::DecWait(JPEG)])?;
    drv.finish(&mut b, 4_000_000)?;
    while b.g(b.p.a_en) == 0 {
        b.idle(1000)?;
    }
    let whole = Rect {
        x: 0,
        y: 0,
        w: 720,
        h: 1280,
    };
    let yuv = |src: Rect, bil: bool| Cmd::Yuv {
        dec: JPEG,
        slot: None,
        dst: whole,
        src,
        bil,
        mat: 1,
    };
    let c = surface(&mut b, FULL_C, 1440, 720, 1280);
    let ops: Vec<(&'static str, Cmd)> = vec![
        ("FILL", Cmd::Fill(whole, 0x1234)),
        (
            "COPY",
            Cmd::Copy {
                dst: whole,
                sx: 0,
                sy: 0,
                key: None,
            },
        ),
        ("YUV_BLIT 1:1", yuv(whole, false)),
        (
            "YUV_BLIT 360x640 bilinear",
            yuv(
                Rect {
                    x: 0,
                    y: 0,
                    w: 360,
                    h: 640,
                },
                true,
            ),
        ),
        (
            "YUV_BLIT 1:1, alpha 100",
            Cmd::Alpha(100, Box::new(yuv(whole, false))),
        ),
        (
            "BLEND (a crossfade frame)",
            Cmd::Blend {
                dst: whole,
                ax: 0,
                ay: 0,
                bx: 0,
                by: 0,
                alpha: 77,
            },
        ),
    ];
    let picked = |k: usize| pick.is_none_or(|p| p.contains(&k));
    if n_ops > 4 && picked(5) {
        drv.push(&mut b, &[Cmd::Src2(c)])?;
    }
    let mut out = Vec::new();
    for (k, (name, cmd)) in ops.into_iter().take(n_ops).enumerate() {
        if !picked(k) {
            continue;
        }
        let (c0, e0, s0) = (b.cyc, b.xfers[4], b.xfers[0]);
        let (m0, l0) = {
            let m = b.margin.as_ref().expect("the probe");
            (m.slack.len(), m.late)
        };
        drv.push(&mut b, &[cmd])?;
        drv.finish(&mut b, 40_000_000)?;
        let m = b.margin.as_ref().expect("the probe");
        let slack = &m.slack[m0..];
        out.push(OpReport {
            name,
            clocks: b.cyc - c0,
            engine: b.xfers[4] - e0,
            scan: b.xfers[0] - s0,
            due: slack.len(),
            late: m.late - l0,
            min_slack: slack.iter().copied().min().unwrap_or(0),
        });
    }
    Ok(out)
}

/// Clocks a full-size frame for FILL, COPY, YUV_BLIT (1:1, and 360 x 640
/// scaled bilinearly to the panel, and 1:1 with an alpha) and BLEND (a
/// crossfade frame) with the display running, at 100 MHz and at 166.7
/// MHz memory: the README's *Throughput* table. Each command's every
/// byte is compared too. Half an hour: ignored.
///
/// `GPU2D_FULL_MEM` (100 or 166) runs one memory clock of the two,
/// `GPU2D_FULL_OPS` only the first so many commands (for measuring a
/// past version of the engine, which has fewer), and `GPU2D_FULL_PICK`
/// only the commands of the indices it lists, comma-separated (0 FILL
/// to 5 BLEND).
#[test]
#[ignore = "full-size frames for the README's throughput table; half an hour"]
fn full_size_frames_measured() {
    let d = design(full_cfg(), None);
    let env = |k: &str| std::env::var(k).ok();
    let runs: Vec<u64> = match env("GPU2D_FULL_MEM").as_deref() {
        Some("100") => vec![TICKS],
        Some("166") => vec![3],
        _ => vec![TICKS, 3],
    };
    let n_ops = env("GPU2D_FULL_OPS")
        .and_then(|v| v.parse().ok())
        .unwrap_or(usize::MAX);
    let pick: Option<Vec<usize>> =
        env("GPU2D_FULL_PICK").map(|v| v.split(',').filter_map(|k| k.parse().ok()).collect());
    let reports = jobs::map(&runs, |&mt| full_size(&d, mt, n_ops, pick.as_deref()));
    for (mt, r) in runs.iter().zip(reports) {
        let r = r.unwrap_or_else(|e| panic!("{e}"));
        let mhz = if *mt == TICKS { "100" } else { "166.7" };
        for o in r {
            eprintln!(
                "memory {mhz} MHz: {}: {} clocks ({:.2} ms at 100 MHz, {:.1} a second); \
                 engine {} doublewords, display {}; {} lines due, {} late, least slack {}",
                o.name,
                o.clocks,
                o.clocks as f64 / 1e5,
                1e8 / o.clocks as f64,
                o.engine,
                o.scan,
                o.due,
                o.late,
                o.min_slack
            );
        }
    }
}

// ---------------------------------------------------------------------------
// The YUV row loader's overlap
// ---------------------------------------------------------------------------

/// A build for the overlap's pin: `STUB_JPEG` offering a 640 x 4
/// picture in format `fmt`, row buffers of 1024, a 640-wide layout.
fn overlap_cfg(fmt: u32) -> Config {
    Config {
        lb_pix: 1024,
        dec: 1,
        tw: 20,
        th: 1,
        stub: Some(StubPic { w: 640, h: 4, fmt }),
        ..SMALL
    }
}

/// The engine's states that bound a YUV row load (`S_YS`, `S_YL`).
const S_YS: u64 = 42;
const S_YL: u64 = 43;

/// YUV_BLITs at 1:1 of rows of 600 and 580 pixels (the second from
/// x = 13, so its first and last chunks are partial), the memory
/// answering at the arbiter's quickest: the clocks of each row load,
/// with the luma doublewords it read. Every byte is compared after.
fn overlap_rows(design: &Design, fmt: u32) -> Result<Vec<(u64, u64)>, String> {
    let cfg = overlap_cfg(fmt);
    let mut b = Bench::new(design, cfg, Pace::Random { min: 0, stall: 0 }, 77);
    b.vid = Some(VidProbe {
        layouts: Layout::each(&cfg),
        pics: Default::default(),
        taken: Vec::new(),
        nets: None,
        fb: FB_REGION,
        order: Default::default(),
    });
    let d = surface(&mut b, 0x1_0000, 1280, 640, 8);
    let mut drv = Driver::new(&mut b)?;
    drv.defer = true;
    b.wr(reg::FB_JPEG, RAM_BASE + FB_REGION[0])?;
    let (lo, hi) = b.vid.as_ref().expect("a probe").region(0);
    b.mem.allow(lo, hi - lo);
    drv.skip.push((us(lo - RAM_BASE), us(hi - RAM_BASE)));
    let blit = |x: i64, w: i64| Cmd::Yuv {
        dec: JPEG,
        slot: None,
        dst: Rect {
            x: 0,
            y: 0,
            w,
            h: 4,
        },
        src: Rect { x, y: 0, w, h: 4 },
        bil: false,
        mat: 0,
    };
    drv.push(
        &mut b,
        &[Cmd::Dst(d), Cmd::DecWait(JPEG), blit(0, 600), blit(13, 580)],
    )?;
    let state = b.n("u_engine.state");
    let mut rows = Vec::new();
    let mut from = None;
    let mut fence = 0;
    // Watch the loads go by, then the FENCE and the comparison.
    while rows.len() < 8 {
        let st = b.g(state);
        match (st, from) {
            (S_YS, None) => from = Some(b.cyc),
            (S_YS | S_YL, _) => {}
            (_, Some(t)) => {
                // The luma doublewords: 75 from x = 0; from x = 13,
                // (5 + 580 + 7) / 8 = 74.
                let n = if rows.len() < 4 { 75 } else { 74 };
                rows.push((b.cyc - t, n));
                from = None;
            }
            _ => {}
        }
        b.sys_cycle()?;
        fence += 1;
        if fence > 200_000 {
            return Err("the blits never finished".into());
        }
    }
    drv.finish(&mut b, 200_000)?;
    Ok(rows)
}

/// The bound the README derives for a row load of `n` luma doublewords
/// with the memory at the arbiter's quickest: a clock a pixel, `8 n`,
/// plus two chunk fetches before the conversion runs steadily (each at
/// most a clock to start and two a doubleword for twelve doublewords,
/// at 4:4:4) and the conversion's pipeline: `8 n + 2 (1 + 24) + 8`.
fn overlap_bound(n: u64) -> u64 {
    8 * n + 58
}

/// YUV_BLIT's row loader overlaps its reads with its conversion: with
/// quick memory a row load costs a clock a pixel and a constant, at
/// 4:2:0 and at 4:4:4 (the most reads a chunk), and every byte is
/// right. The same run with the loader planted serial — the next
/// chunk's fetch waiting for the conversion to empty both buffers, which
/// is what the loader did before — must break the bound.
///
/// Would catch: the fetch and the conversion serialised again, or a
/// loader slower than a clock a pixel plus the constant. Would not
/// catch: a loss of overlap only on slow memory, where reads bound the
/// row anyway (`full_size_frames_measured` measures that).
#[test]
fn yuv_rows_overlap_fetch_with_conversion() {
    let serial = Fault {
        from: "if (!(w_s ? full1 : full0)) begin",
        to: "if (!full0 && !full1) begin",
    };
    let runs = [(1, None), (3, None), (1, Some(serial))];
    let results = jobs::map(&runs, |&(fmt, fault)| {
        let d = design(overlap_cfg(fmt), fault);
        overlap_rows(&d, fmt)
    });
    for (&(fmt, fault), r) in runs.iter().zip(results) {
        let rows = r.unwrap_or_else(|e| panic!("format {fmt}: {e}"));
        let worst = rows
            .iter()
            .map(|&(c, n)| (c, overlap_bound(n)))
            .max_by_key(|&(c, b)| c * 1000 / b)
            .expect("rows");
        eprintln!(
            "format {fmt}{}: row loads {:?} (clocks, luma doublewords); worst {} of a bound of {}",
            if fault.is_some() { ", serial" } else { "" },
            rows,
            worst.0,
            worst.1
        );
        let within = rows.iter().all(|&(c, n)| c <= overlap_bound(n));
        if fault.is_some() {
            assert!(!within, "the serial loader kept within the bound");
        } else {
            assert!(within, "a row load past the bound");
        }
    }
}

// ---------------------------------------------------------------------------
// Blending
// ---------------------------------------------------------------------------

/// The alphas every blend test goes through: the ends, either side of
/// the half, and the two the weight's top bit changes between.
const ALPHAS: [u8; 7] = [0, 1, 2, 127, 128, 254, 255];

/// COPY, SCALE (nearest with a key, and bilinear) and BLEND with every
/// alpha in `ALPHAS` and random ones: in place in all eight directions,
/// across segments, clipped at every edge, keyed, and BLEND into its own
/// second source and from a first source that overlaps the destination.
/// Every byte compared with the reference.
fn blends(design: &Design, pace: Pace, seed: u64) -> Result<u64, String> {
    let (mut b, mut drv, d, s) = drawing_bench(design, SMALL, pace, seed)?;
    let s2 = surface(&mut b, 0xA004, 2 * 90 + 4, 90, 30);
    let mut rng = Rng(seed ^ 0xB1E);
    let mut n = 0;
    let alpha = |rng: &mut Rng, k: u64| {
        if us(k) < ALPHAS.len() {
            ALPHAS[us(k)]
        } else {
            u8::try_from(rng.below(256)).expect("a byte")
        }
    };
    // Key-coloured pixels in the sources.
    let mut cmds = Vec::new();
    for surf in [d, s] {
        cmds.push(Cmd::Dst(surf));
        for _ in 0..20 {
            let r = Rect {
                x: rng.range(0, 80),
                y: rng.range(0, 35),
                w: rng.range(1, 9),
                h: rng.range(1, 4),
            };
            cmds.push(Cmd::Fill(r, 0x8000 | (rng.u16() & 3)));
        }
    }
    cmds.extend([Cmd::Dst(d), Cmd::Src(d), Cmd::Src2(s2)]);
    drv.push(&mut b, &cmds)?;
    let key = |rng: &mut Rng| rng.chance(50).then(|| 0x8000 | (rng.u16() & 3));
    // COPY in place, every direction, and a band wider than a segment.
    let mut k = 0;
    for (dxs, dys) in [
        (1, 0),
        (-1, 0),
        (0, 1),
        (0, -1),
        (1, 1),
        (1, -1),
        (-1, 1),
        (-1, -1),
        (0, 0),
    ] {
        let w = rng.range(1, 90);
        let h = rng.range(1, 12);
        let sx = rng.range(0, 96 - w);
        let sy = rng.range(0, 40 - h);
        let (mx, my) = (rng.range(1, 7), rng.range(1, 5));
        let dst = Rect {
            x: sx + dxs * mx,
            y: sy + dys * my,
            w,
            h,
        };
        let a = alpha(&mut rng, k);
        k += 1;
        let key = key(&mut rng);
        drv.push(
            &mut b,
            &[Cmd::Alpha(a, Box::new(Cmd::Copy { dst, sx, sy, key }))],
        )?;
        n += 1;
    }
    // From the other surface, clipped anywhere.
    drv.push(&mut b, &[Cmd::Src(s)])?;
    for _ in 0..10 {
        let dst = Rect {
            x: rng.range(-30, 100),
            y: rng.range(-10, 45),
            w: rng.range(0, 95),
            h: rng.range(0, 12),
        };
        let (sx, sy) = (rng.range(-20, 85), rng.range(-8, 40));
        let a = alpha(&mut rng, k);
        k += 1;
        let key = key(&mut rng);
        drv.push(
            &mut b,
            &[Cmd::Alpha(a, Box::new(Cmd::Copy { dst, sx, sy, key }))],
        )?;
        n += 1;
    }
    // SCALE, nearest keyed and bilinear, up and down, clipped.
    for t in 0..10 {
        let src = Rect {
            x: rng.range(0, 40),
            y: rng.range(0, 20),
            w: rng.range(1, 40),
            h: rng.range(1, 15),
        };
        let dst = Rect {
            x: rng.range(-10, 80),
            y: rng.range(-5, 35),
            w: rng.range(1, 60),
            h: rng.range(1, 20),
        };
        let bil = t % 2 == 1;
        let a = alpha(&mut rng, k);
        k += 1;
        let key = if bil { None } else { key(&mut rng) };
        drv.push(
            &mut b,
            &[Cmd::Alpha(a, Box::new(Cmd::Scale { dst, src, bil, key }))],
        )?;
        n += 1;
    }
    // BLEND: the two sources apart from the destination, clipped
    // anywhere; then into its own second source (the crossfade's
    // in-place form); then from a first source that overlaps it.
    for t in 0..21 {
        let dst = Rect {
            x: rng.range(-20, 90),
            y: rng.range(-8, 40),
            w: rng.range(0, 95),
            h: rng.range(0, 12),
        };
        let (ax, ay) = (rng.range(-10, 80), rng.range(-5, 35));
        let (mut bx, mut by) = (rng.range(-10, 85), rng.range(-5, 28));
        let a = ALPHAS[t % ALPHAS.len()];
        let mut cmds = Vec::new();
        match t / 7 {
            0 => cmds.extend([Cmd::Src(s), Cmd::Src2(s2)]),
            1 => {
                cmds.extend([Cmd::Src(s), Cmd::Src2(d)]);
                (bx, by) = (dst.x, dst.y);
            }
            _ => cmds.extend([Cmd::Src(d), Cmd::Src2(s2)]),
        }
        cmds.push(Cmd::Blend {
            dst,
            ax,
            ay,
            bx,
            by,
            alpha: a,
        });
        drv.push(&mut b, &cmds)?;
        n += 1;
    }
    // BLENDs wider than a segment (60 pixels here), forwards, backwards
    // (the first source overlapping below and right) and in place.
    for (src, src2, dst, (ax, ay), (bx, by)) in [
        (s, s2, (4, 2, 80), (1, 3), (6, 1)),
        (d, s2, (5, 4, 85), (2, 1), (3, 5)),
        (s, d, (3, 6, 88), (0, 2), (3, 6)),
    ] {
        let dst = Rect {
            x: dst.0,
            y: dst.1,
            w: dst.2,
            h: 5,
        };
        let a = alpha(&mut rng, 99);
        drv.push(
            &mut b,
            &[
                Cmd::Src(src),
                Cmd::Src2(src2),
                Cmd::Blend {
                    dst,
                    ax,
                    ay,
                    bx,
                    by,
                    alpha: a,
                },
            ],
        )?;
        n += 1;
    }
    drv.finish(&mut b, 600_000)?;
    eprintln!("blends {pace:?}: {n} commands, {} clocks", b.cyc);
    Ok(n)
}

/// Would catch: a weight off by one (alpha 255 not giving the source, or
/// 0 not the destination), a channel rounded wrong, the key ignored
/// while blending, the destination read from the wrong place or after
/// an overlapping write, BLEND's second source clipped or addressed
/// wrong. Would not catch: BLEND from a second source that overlaps the
/// destination other than exactly in place, which is not supported.
#[test]
fn blends_mix_every_byte_right() {
    let design = design(SMALL, None);
    let runs = [
        (Pace::Random { min: 0, stall: 0 }, 301),
        (Pace::Random { min: 1, stall: 40 }, 302),
    ];
    for r in jobs::map(&runs, |&(pace, seed)| blends(&design, pace, seed)) {
        r.unwrap_or_else(|e| panic!("{e}"));
    }
}

/// The crossfade's alphas, frame by frame: from the first picture to
/// the second.
const XFADE: [u8; 9] = [0, 32, 64, 96, 128, 160, 192, 224, 255];

/// Two JPEG pictures decoded through the GPU and converted into two
/// surfaces, then a crossfade between them, a BLEND into the back buffer
/// and a FLIP with WAIT a frame, and a last frame made by COPY and a
/// YUV_BLIT with an alpha: every frame shown is one of the frames as the
/// reference makes them, whole and in order, none skipped.
fn crossfade(design: &Design, seed: u64) -> Result<usize, String> {
    let (mut b, mut drv, _) = video_bench(design, VIDEO, Pace::Random { min: 0, stall: 10 }, seed)?;
    let fbs = [
        surface(&mut b, FB_A, 96, 48, 32),
        surface(&mut b, FB_B, 96, 48, 32),
    ];
    let sp = surface(&mut b, 0xC_8000, 96, 48, 32);
    let sq = surface(&mut b, 0xC_C000, 96, 48, 32);
    let whole = Rect {
        x: 0,
        y: 0,
        w: 48,
        h: 32,
    };
    let names = ["ff420_48x32_q3", "ff422_48x32_q2"];
    let mut cmds = Vec::new();
    let mut at = BS_JPEG;
    for (k, name) in names.iter().enumerate() {
        let bytes = testdata(&format!("jpeg/{name}.jpg"));
        drv.place(&mut b, at, &bytes);
        cmds.extend([
            Cmd::DecStart {
                dec: JPEG,
                addr: RAM_BASE + at,
                len: u32::try_from(bytes.len()).expect("small"),
                last: true,
            },
            Cmd::DecWait(JPEG),
            Cmd::Dst(if k == 0 { sp } else { sq }),
            Cmd::Yuv {
                dec: JPEG,
                slot: None,
                dst: whole,
                src: whole,
                bil: false,
                mat: 2,
            },
        ]);
        // The first stream given back and waited out before the next
        // starts; the second picture stays the current one.
        if k == 0 {
            cmds.extend([
                Cmd::DecRelease {
                    dec: JPEG,
                    slot: None,
                },
                Cmd::DecWait(JPEG),
            ]);
        }
        at += (bytes.len() as u64).div_ceil(8) * 8;
    }
    cmds.extend([Cmd::Src(sq), Cmd::Src2(sp)]);
    drv.push(&mut b, &cmds)?;
    for (k, &a) in XFADE.iter().enumerate() {
        let back = fbs[(k + 1) % 2];
        drv.push(
            &mut b,
            &[
                Cmd::Dst(back),
                Cmd::Blend {
                    dst: whole,
                    ax: 0,
                    ay: 0,
                    bx: 0,
                    by: 0,
                    alpha: a,
                },
                Cmd::Flip {
                    base: back.base,
                    wait: true,
                },
            ],
        )?;
    }
    // The last frame: the first picture, and the second (still the
    // decoder's current picture) blitted over it with an alpha.
    let back = fbs[(XFADE.len() + 1) % 2];
    drv.push(
        &mut b,
        &[
            Cmd::Dst(back),
            Cmd::Src(sp),
            Cmd::Copy {
                dst: whole,
                sx: 0,
                sy: 0,
                key: None,
            },
            Cmd::Alpha(
                100,
                Box::new(Cmd::Yuv {
                    dec: JPEG,
                    slot: None,
                    dst: whole,
                    src: whole,
                    bil: false,
                    mat: 2,
                }),
            ),
            Cmd::Flip {
                base: back.base,
                wait: true,
            },
            Cmd::DecRelease {
                dec: JPEG,
                slot: None,
            },
        ],
    )?;
    drv.finish(&mut b, 4_000_000)?;
    let shown = b.video.frames.len();
    while b.video.frames.len() < shown + 2 {
        b.idle(500)?;
    }
    // The frames as the reference makes them.
    let taken = b.vid.as_ref().expect("a probe").taken.clone();
    if taken.len() != 2 {
        return Err(format!("{} pictures taken, 2 expected", taken.len()));
    }
    let k2 = ycc_constants(2);
    let rgb: Vec<Vec<u16>> = taken
        .iter()
        .map(|p| {
            (0..32)
                .flat_map(|y| (0..48).map(move |x| (x, y)))
                .map(|(x, y)| p.rgb(x, y, 2, &k2))
                .collect()
        })
        .collect();
    let mut images: Vec<Vec<u16>> = XFADE
        .iter()
        .map(|&a| (0..48 * 32).map(|k| mix(rgb[1][k], rgb[0][k], a)).collect())
        .collect();
    images.push(
        (0..48 * 32)
            .map(|k| mix(rgb[1][k], rgb[0][k], 100))
            .collect(),
    );
    let mut next = 0;
    for (k, (scan, frame)) in b.video.frames.iter().enumerate() {
        let from_buffer = scan.en && (scan.base == fbs[0].base || scan.base == fbs[1].base);
        if !from_buffer {
            continue;
        }
        if next < images.len() && *frame == images[next] {
            next += 1;
        } else if next > 0 && *frame != images[next - 1] {
            let which = images.iter().position(|img| img == frame);
            return Err(format!(
                "frame {k} is {which:?} where crossfade frame {} or {next} was due",
                next.saturating_sub(1)
            ));
        }
    }
    if next != images.len() {
        return Err(format!("{next} of {} crossfade frames shown", images.len()));
    }
    Ok(next)
}

/// Would catch: a blend wrong anywhere on the picture (the frame is then
/// none of the reference's), BLEND's sources swapped (the sequence runs
/// backwards), a crossfade frame skipped or shown before it was drawn,
/// and YUV_BLIT's alpha wrong. Would not catch: what
/// `blends_mix_every_byte_right` covers and this does not repeat (keys,
/// clipping, overlap).
#[test]
fn a_crossfade_between_two_jpegs_plays() {
    let design = design(VIDEO, None);
    let n = crossfade(&design, 131).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(n, XFADE.len() + 1);
}

// ---------------------------------------------------------------------------
// Display layers (README.md, "Display layers")
// ---------------------------------------------------------------------------
//
// Every frame shown is compared pixel by pixel, as every display test's
// are, against the reference's frame for the configuration the display
// was taken with at that frame's vertical blanking (`Layers::pixel`:
// README.md's sampling, bilinear weights, alphas and background, written
// again). On top of that the tests hold the sequence of configurations
// the frames were shown with to the sequence the CPU committed: each one,
// in order, none skipped, none that was written and not committed.

/// A raster for the layer tests: 32 x 16 in 128 x 20, so that a line
/// period (172 clocks) has room for two layers at the smallest zoom
/// against a memory that stalls.
const LAYERED: Config = Config {
    h: [32, 8, 8, 80],
    ..SMALL
};

/// A configuration to commit: SCAN_CTRL's ENABLE and LAYERS, and the
/// layers (written whether or not LAYERS is set).
#[derive(Clone, Copy, Debug)]
struct Shown {
    en: bool,
    lay: Option<Layers>,
}

/// Commits `want` and waits for the vertical blanking that takes it;
/// with `garbage`, first writes another configuration without COMMIT and
/// lets two frames pass, which must show nothing of it.
fn commit_shown(
    b: &mut Bench<'_>,
    want: &Shown,
    garbage: Option<&Layers>,
    frame: u64,
) -> Result<(), String> {
    if let Some(g) = garbage {
        set_layers(b, g)?;
        b.wr(reg::SCAN_CTRL, u64::from(want.en) | 4)?;
        b.idle(2 * frame)?;
    }
    if let Some(l) = &want.lay {
        set_layers(b, l)?;
    }
    b.wr(reg::PEND, P_FLIP)?;
    b.wr(
        reg::SCAN_CTRL,
        u64::from(want.en) | 2 | u64::from(want.lay.is_some()) << 2,
    )?;
    let from = b.cyc;
    while b.rd(reg::PEND)? & P_FLIP == 0 {
        if b.cyc - from > 2 * frame + 200 {
            return Err("no flip within two frames of a commit".into());
        }
    }
    Ok(())
}

/// The frames shown from `start` on, as a run of distinct consecutive
/// configurations, held to `want` (the committed ones, in order), after
/// whatever was shown before the first commit was taken.
fn check_sequence(b: &Bench<'_>, start: usize, want: &[Scan]) -> Result<(), String> {
    let mut runs: Vec<(usize, Scan)> = Vec::new();
    for (k, (scan, _)) in b.video.frames.iter().enumerate().skip(start) {
        if runs.last().is_none_or(|(_, s)| s != scan) {
            runs.push((k, *scan));
        }
    }
    let first = runs
        .iter()
        .position(|(_, s)| *s == want[0])
        .ok_or("the first configuration committed was never shown")?;
    let got: Vec<Scan> = runs[first..].iter().map(|(_, s)| *s).collect();
    for (k, w) in want.iter().enumerate() {
        match got.get(k) {
            Some(g) if g == w => {}
            Some(g) => {
                return Err(format!(
                    "configuration {k} committed was shown as {g:x?}, not {w:x?} (frame {})",
                    runs[first + k].0
                ));
            }
            None => return Err(format!("configuration {k} committed was never shown")),
        }
    }
    if got.len() > want.len() {
        return Err(format!(
            "{} configurations shown after the last committed",
            got.len() - want.len()
        ));
    }
    Ok(())
}

/// The layer test's configurations, and which of them a quick run (the
/// planted faults') keeps.
fn layer_plan(sa: &Surface, sb: &Surface) -> Vec<(bool, Shown)> {
    let bg = 0x5AA5;
    let l0 = |ox: i32, oy: i32, s: (u32, u32), bil: bool| Layer {
        bil,
        ox,
        oy,
        sx: s.0,
        sy: s.1,
        ..Layer::of(sa, 0, 0)
    };
    let one = (1 << 16, 1 << 16);
    let lays = |a: Layer, c: Layer| Shown {
        en: true,
        lay: Some(Layers { bg, l: [a, c] }),
    };
    let off = Layer::default();
    let l1 = |alpha: u8, bil: bool| Layer {
        bil,
        alpha,
        ox: -0x3_B333,
        oy: -0x2_3333,
        sx: 0xAAAB,
        sy: 0xAAAB,
        ..Layer::of(sb, 0, 0)
    };
    let pan = l0(0x3_4000, 0x2_8000, one, true);
    let mut plan = vec![
        // 1:1 at a whole pixel, nearest and bilinear: the old scanout's
        // frame (the test compares them).
        (false, lays(l0(3 << 16, 2 << 16, one, false), off)),
        (false, lays(l0(3 << 16, 2 << 16, one, true), off)),
        // A quarter and a half pixel of pan, each filter.
        (true, lays(l0(0x3_4000, 0x2_8000, one, false), off)),
        (true, lays(pan, off)),
        // Zoom 2x and 8x from fractional origins, and 0.5x past the
        // surface's right and bottom edges.
        (
            true,
            lays(l0(0x5_4CCD, 0x4_B333, (0x8000, 0x8000), true), off),
        ),
        (
            false,
            lays(l0(0x11_E666, 0x9_1999, (0x2000, 0x2000), true), off),
        ),
        (
            false,
            lays(l0(-0x1_8000, -0x4000, (0x1_FFFF, 0x1_FFFF), true), off),
        ),
        // Different steps across and down, off the left edge, nearest.
        (
            true,
            lays(l0(-0x6_C000, 0x3_0000, (0x1_4000, 0xC000), false), off),
        ),
        // Layer 1 over layer 0 at half, off its top left, zoomed 1.5x.
        (true, lays(pan, l1(128, true))),
        (false, lays(pan, l1(0, true))),
        // Layer 0 itself at 100 over the background, layer 1 opaque.
        (true, lays(Layer { alpha: 100, ..pan }, l1(255, true))),
        (false, lays(off, l1(200, false))),
        (false, lays(off, off)),
        // The display off in layer mode: the border.
        (
            false,
            Shown {
                en: false,
                lay: Some(Layers { bg, l: [pan, off] }),
            },
        ),
    ];
    // A pan by sub-pixel steps, a frame each, then a zoom about a point.
    for k in 0..5 {
        plan.push((
            false,
            lays(
                l0(
                    0x2_0000 + k * 0x2800,
                    0x1_0000 + k * 0x1C00,
                    (0xCCCD, 0xCCCD),
                    true,
                ),
                off,
            ),
        ));
    }
    for k in 0..4 {
        let s = 0xCCCD - u32::try_from(k).expect("small") * 0x0800;
        // Keep source point (20, 12) at output (16, 8): ox = 20 - 16.5 s.
        let ox = (20 << 16) - i32::try_from((33 * u64::from(s)) >> 1).expect("small");
        let oy = (12 << 16) - i32::try_from((17 * u64::from(s)) >> 1).expect("small");
        plan.push((false, lays(l0(ox, oy, (s, s), true), off)));
    }
    // A crossfade to layer 1 by its alpha.
    for a in [0, 64, 128, 192, 255] {
        plan.push((false, lays(pan, l1(a, true))));
    }
    plan
}

/// The layer mode through the plan above, a configuration at least a
/// frame each, every frame's every pixel compared; the old scanout first,
/// whose frames the 1:1 layer's must equal. Returns the frames compared.
fn layers_seq(design: &Design, seed: u64, quick: bool) -> Result<usize, String> {
    let cfg = LAYERED;
    let mut b = Bench::new(design, cfg, Pace::Random { min: 0, stall: 20 }, seed);
    // Two surfaces, the second of odd sizes; random contents.
    let sa = surface(&mut b, 0x3_0000, 80, 40, 24);
    let sb = surface(&mut b, 0x3_8000, 48, 23, 19);
    let frame = u64::from(cfg.h_total() * cfg.v_total()) * PIX_PERIOD / SYS_PERIOD;
    let legacy_base = sa.base + 2 * 3 + 80 * 2;
    show(&mut b, legacy_base, 80, None)?;
    let legacy = committed(legacy_base, 80, None, true);
    while b.video.frames.len() < 3 {
        b.idle(200)?;
    }
    let start = b.video.frames.len();
    let mut want = Vec::new();
    if !quick {
        want.push(legacy);
        b.idle(2 * frame)?;
    }
    let plan = layer_plan(&sa, &sb);
    let garbage = Layers {
        bg: 0xFFFF,
        l: [Layer::of(&sb, 1, 1), Layer::default()],
    };
    for (k, (q, shown)) in plan.iter().enumerate() {
        if quick && !q {
            continue;
        }
        // Once, a configuration written and not committed.
        let g = (k == 7).then_some(&garbage);
        commit_shown(&mut b, shown, g, frame)?;
        want.push(Scan {
            en: shown.en,
            lay: shown.lay,
            ..legacy
        });
        if k < 2 {
            b.idle(2 * frame)?;
        }
    }
    b.idle(2 * frame + 100)?;
    check_sequence(&b, start, &want)?;
    // The old scanout's frame, and the 1:1 layer's, nearest and bilinear.
    if !quick {
        let frame_with = |s: &Scan| {
            b.video
                .frames
                .iter()
                .find(|(f, _)| f == s)
                .map(|(_, d)| d.clone())
                .ok_or("a configuration's frame is missing")
        };
        let old = frame_with(&want[0])?;
        for w in &want[1..3] {
            if frame_with(w)? != old {
                return Err("a layer at 1:1 is not the old scanout's frame".into());
            }
        }
    }
    let unders = b.rd(reg::UNDERRUNS)?;
    if unders != 0 {
        return Err(format!("{unders} lines late"));
    }
    eprintln!(
        "layers: {} configurations, {} frames, {} pixels compared",
        want.len(),
        b.video.frames.len(),
        b.video.pixels
    );
    Ok(b.video.frames.len())
}

/// Would catch: any sampling, weight, alpha, coverage or background
/// wrong anywhere on a frame (the pixel is then not the reference's), a
/// configuration taken anywhere but at a vertical blanking (a frame
/// shown torn, or a configuration shown that was not committed), a
/// commit skipped, a 1:1 layer that differs from the old scanout in any
/// pixel, a line late. Would not catch: anything at the panel's size and
/// memory (the margin tests), a surface wider than 40 pixels.
#[test]
fn layers_show_every_pixel_frame_by_frame() {
    let design = design(LAYERED, None);
    let frames = layers_seq(&design, 91, false).unwrap_or_else(|e| panic!("{e}"));
    assert!(frames > 30, "{frames} frames");
}

// ---------------------------------------------------------------------------
// Sub-pixel SCALE (README.md, "Sub-pixel scaling")
// ---------------------------------------------------------------------------

/// SCALE with FX: origins anywhere around the source rectangle, steps
/// from an eighth to three, both filters, the key, an alpha, clipped
/// destinations; and the integer form given as FX next to the same
/// SCALE without it. Every byte of memory compared.
fn fx_scales(design: &Design, pace: Pace, seed: u64) -> Result<u64, String> {
    let (mut b, mut drv, _, _) = drawing_bench(design, SMALL, pace, seed)?;
    let mut rng = Rng(seed ^ 0x77);
    let mut cmds = Vec::new();
    // The integer form: each SCALE, then the same with FX's origin 0 and
    // the step SCALE would divide out, one rectangle further down.
    for &(sw, sh, dw, dh) in &SCALES[..6] {
        let src = Rect {
            x: 2,
            y: 1,
            w: sw,
            h: sh,
        };
        for (k, bil) in [false, true].into_iter().enumerate() {
            let dst = |y: i64| Rect {
                x: 3 + 40 * i64::try_from(k).expect("small"),
                y,
                w: dw,
                h: dh,
            };
            let step = |s: i64, d: i64| u32::try_from((s << 16) / d).expect("fits");
            cmds.push(Cmd::Scale {
                dst: dst(0),
                src,
                bil,
                key: None,
            });
            cmds.push(Cmd::Fx(
                Fx {
                    u0: 0,
                    v0: 0,
                    sx: step(sw, dw),
                    sy: step(sh, dh),
                },
                Box::new(Cmd::Scale {
                    dst: dst(20),
                    src,
                    bil,
                    key: None,
                }),
            ));
        }
        drv.push(&mut b, &cmds)?;
        cmds.clear();
        // Each pair compared before the next draws over it.
        drv.finish(&mut b, 400_000)?;
    }
    let mut n = 0;
    // Random ones.
    for _ in 0..40 {
        let sw = rng.range(1, 40);
        let sh = rng.range(1, 20);
        let src = Rect {
            x: rng.range(0, 83 - sw),
            y: rng.range(0, 37 - sh),
            w: sw,
            h: sh,
        };
        let dst = Rect {
            x: rng.range(-10, 90),
            y: rng.range(-6, 38),
            w: rng.range(1, 30),
            h: rng.range(1, 14),
        };
        let f = Fx {
            u0: i32::try_from(rng.range(-3 << 16, (sw + 3) << 16)).expect("fits"),
            v0: i32::try_from(rng.range(-3 << 16, (sh + 3) << 16)).expect("fits"),
            sx: u32::try_from(rng.range(0x2000, 0x3_0000)).expect("fits"),
            sy: u32::try_from(rng.range(0x2000, 0x3_0000)).expect("fits"),
        };
        let bil = rng.chance(50);
        let key = (!bil && rng.chance(30))
            .then(|| px(&drv.expect, &drv.st.src.expect("a source"), src.x, src.y));
        let c = Cmd::Fx(f, Box::new(Cmd::Scale { dst, src, bil, key }));
        cmds.push(if rng.chance(25) {
            Cmd::Alpha(u8::try_from(rng.below(256)).expect("a byte"), Box::new(c))
        } else {
            c
        });
        n += 1;
        if cmds.len() == 10 {
            drv.push(&mut b, &cmds)?;
            cmds.clear();
        }
    }
    drv.push(&mut b, &cmds)?;
    drv.finish(&mut b, 600_000)?;
    eprintln!("sub-pixel scales {pace:?}: {n} random and 24 integer, every byte right");
    Ok(n)
}

/// Would catch: FX's origin or steps dropped, truncated or taken from
/// the wrong word, a clamp missing (a sample outside the rectangle reads
/// a pixel it should not, or another row), the integer form changed in
/// any byte. Would not catch: sources wider than 61 pixels (the row
/// buffer is 64 in the tests).
#[test]
fn scales_from_sub_pixel_origins_and_steps() {
    let design = design(SMALL, None);
    let paces = [
        (Pace::Random { min: 0, stall: 0 }, 401),
        (Pace::Random { min: 1, stall: 40 }, 402),
    ];
    for r in jobs::map(&paces, |(pace, seed)| fx_scales(&design, *pace, *seed)) {
        r.unwrap_or_else(|e| panic!("{e}"));
    }
}

// ---------------------------------------------------------------------------
// A photo album: JPEG at a reduced scale through the GPU, and the layers
// ---------------------------------------------------------------------------

/// The album's raster and build: JPEG alone, 48 x 32 in 128 x 36.
const ALBUM: Config = Config {
    h: [48, 8, 8, 64],
    dec: 0b001,
    ..VIDEO
};

/// A plane of `w` x `h` averaged over squares of `s`, rounded to the
/// nearest: what a reduced decode stands for (jpeg_dec's README, "A
/// fraction of the size"). Sizes here are multiples of `s`.
fn box_down(plane: &[u8], w: usize, h: usize, s: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(w * h / (s * s));
    for y in (0..h).step_by(s) {
        for x in (0..w).step_by(s) {
            let sum: usize = (0..s)
                .flat_map(|dy| (0..s).map(move |dx| (dx, dy)))
                .map(|(dx, dy)| usize::from(plane[(y + dy) * w + x + dx]))
                .sum();
            out.push(u8::try_from((sum + s * s / 2) / (s * s)).expect("a sample"));
        }
    }
    out
}

/// A 4:2:0 picture of ffmpeg's at 1/s, plane by plane, as `Pic::cropped`
/// lays them out.
fn ffmpeg_reduced(yuv: &[u8], w: usize, h: usize, s: usize) -> Vec<u8> {
    let (cw, ch) = (w / 2, h / 2);
    let mut out = box_down(&yuv[..w * h], w, h, s);
    out.extend(box_down(&yuv[w * h..w * h + cw * ch], cw, ch, s));
    out.extend(box_down(&yuv[w * h + cw * ch..], cw, ch, s));
    out
}

/// The largest difference jpeg_dec's reduced pictures are allowed from
/// ffmpeg's whole picture averaged: twice the worse measured here (3 for
/// the photograph, 1 for the other on 10 December 2026), well inside
/// jpeg_dec's README's bound against its own whole decode at 1/2 (16 on
/// its coarsest image) plus its whole decode's against ffmpeg's (2).
const REDUCED_TOLERANCE: u8 = 6;

/// Two photographs decoded through the GPU at half their size (DEC_START's
/// scale) into two surfaces, a thumbnail of the first by a sub-pixel
/// YUV_BLIT, every byte compared; then the display in layer mode: the
/// first faded in over the background, panned and zoomed by sub-pixel
/// steps a frame each, the second crossfaded over it on layer 1, the
/// first taken away. Every frame's every pixel against the reference,
/// and the configurations shown the ones committed, in order.
fn album(design: &Design, seed: u64) -> Result<usize, String> {
    let cfg = ALBUM;
    let (mut b, mut drv, _) = video_bench(design, cfg, Pace::Random { min: 0, stall: 10 }, seed)?;
    let sa = surface(&mut b, 0xD_0000, 128, 64, 48);
    let sb = surface(&mut b, 0xD_8000, 64, 32, 24);
    let thumb = surface(&mut b, 0xD_C000, 48, 20, 15);
    let photos = [("ff420_128x96_photo", sa), ("ff420_64x48_q1", sb)];
    let mut at = BS_JPEG;
    let mut cmds = Vec::new();
    for (k, (name, s)) in photos.iter().enumerate() {
        let bytes = testdata(&format!("jpeg/{name}.jpg"));
        drv.place(&mut b, at, &bytes);
        let whole = Rect {
            x: 0,
            y: 0,
            w: i(s.w),
            h: i(s.h),
        };
        cmds.extend([
            Cmd::Reduced(
                1,
                Box::new(Cmd::DecStart {
                    dec: JPEG,
                    addr: RAM_BASE + at,
                    len: u32::try_from(bytes.len()).expect("small"),
                    last: true,
                }),
            ),
            Cmd::DecWait(JPEG),
            Cmd::Dst(*s),
            Cmd::Yuv {
                dec: JPEG,
                slot: None,
                dst: whole,
                src: whole,
                bil: false,
                mat: 2,
            },
        ]);
        if k == 0 {
            // A thumbnail, 20 x 15, from a fractional origin.
            cmds.extend([
                Cmd::Dst(thumb),
                Cmd::Fx(
                    Fx {
                        u0: 0x1_8000,
                        v0: 0xC000,
                        sx: 0x3_2666,
                        sy: 0x3_1999,
                    },
                    Box::new(Cmd::Yuv {
                        dec: JPEG,
                        slot: None,
                        dst: Rect {
                            x: 0,
                            y: 0,
                            w: 20,
                            h: 15,
                        },
                        src: whole,
                        bil: true,
                        mat: 2,
                    }),
                ),
            ]);
        }
        cmds.extend([
            Cmd::DecRelease {
                dec: JPEG,
                slot: None,
            },
            Cmd::DecWait(JPEG),
        ]);
        at += (bytes.len() as u64).div_ceil(8) * 8;
    }
    drv.push(&mut b, &cmds)?;
    drv.finish(&mut b, 4_000_000)?;
    // The pictures: half the size, and ffmpeg's averaged.
    let taken = b.vid.as_ref().expect("a probe").taken.clone();
    if taken.len() != 2 {
        return Err(format!("{} pictures taken, 2 expected", taken.len()));
    }
    for (p, (name, s)) in taken.iter().zip(&photos) {
        if (p.w, p.h, p.fmt) != (s.w, s.h, 1) {
            return Err(format!(
                "{name} at 1/2 is {}x{} format {}, not {}x{}",
                p.w, p.h, p.fmt, s.w, s.h
            ));
        }
        let ff = testdata(&format!("jpeg/{name}.yuv"));
        let want = ffmpeg_reduced(&ff, us(u64::from(2 * s.w)), us(u64::from(2 * s.h)), 2);
        let d = max_diff(&p.cropped(), &want);
        eprintln!("album: {name} at 1/2 within {d} of ffmpeg's picture averaged");
        if d > REDUCED_TOLERANCE {
            return Err(format!("{name} at 1/2: {d} from ffmpeg's picture averaged"));
        }
    }

    // The album.
    let frame = u64::from(cfg.h_total() * cfg.v_total()) * PIX_PERIOD / SYS_PERIOD;
    let base = b
        .video
        .frames
        .last()
        .map(|(s, _)| *s)
        .ok_or("no frame shown")?;
    let lay = |l0: Layer, l1: Layer| Shown {
        en: true,
        lay: Some(Layers {
            bg: 0x0841,
            l: [l0, l1],
        }),
    };
    let a = |alpha: u8, ox: i32, oy: i32, s: u32| Layer {
        bil: true,
        alpha,
        ox,
        oy,
        sx: s,
        sy: s,
        ..Layer::of(&sa, 0, 0)
    };
    let bl = |alpha: u8| Layer {
        bil: true,
        alpha,
        sx: 0xAAAB,
        sy: 0xAAAB,
        ..Layer::of(&sb, 0, 0)
    };
    let off = Layer::default();
    let mut plan = Vec::new();
    for alpha in [0, 128, 255] {
        plan.push(lay(a(alpha, 8 << 16, 8 << 16, 1 << 16), off));
    }
    let (mut ox, mut oy) = (8 << 16, 8 << 16);
    for _ in 0..4 {
        ox += 0x3000;
        oy += 0x1800;
        plan.push(lay(a(255, ox, oy, 1 << 16), off));
    }
    // Zoom in about the picture's point under the screen's centre.
    let (cx, cy) = (i64::from(ox) + (24 << 16), i64::from(oy) + (16 << 16));
    let mut last = off;
    for k in 1..5 {
        let s = 0x1_0000 - 0x1000 * k;
        let o = |c: i64, half: i64| i32::try_from(c - half * i64::from(s)).expect("fits");
        last = a(255, o(cx, 24), o(cy, 16), s);
        plan.push(lay(last, off));
    }
    for alpha in [0, 64, 128, 192, 255] {
        plan.push(lay(last, bl(alpha)));
    }
    plan.push(lay(off, bl(255)));
    let start = b.video.frames.len();
    let mut want = Vec::new();
    for shown in &plan {
        commit_shown(&mut b, shown, None, frame)?;
        want.push(Scan {
            en: true,
            lay: shown.lay,
            ..base
        });
    }
    b.idle(2 * frame + 100)?;
    check_sequence(&b, start, &want)?;
    let unders = b.rd(reg::UNDERRUNS)?;
    if unders != 0 {
        return Err(format!("{unders} lines late"));
    }
    eprintln!(
        "album: {} configurations, {} frames and {} pixels compared",
        want.len(),
        b.video.frames.len(),
        b.video.pixels
    );
    Ok(want.len())
}

/// Would catch: DEC_START's scale not reaching the decoder or not held
/// (the picture is then whole, 128 x 96, or the wrong size), a reduced
/// picture written or read wrong (against ffmpeg's, averaged; and the
/// blits byte for byte), a sub-pixel YUV_BLIT wrong in any byte, and on
/// the display what `layers_show_every_pixel_frame_by_frame` catches, on
/// decoded pictures. Would not catch: a reduced decode wrong by less than
/// the tolerance (jpeg_dec's own tests hold it to its model exactly), a
/// photograph larger than the tests' 128 x 96.
#[test]
fn a_photo_album_pans_zooms_and_crossfades() {
    let design = design(ALBUM, None);
    let n = album(&design, 141).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(n, 17, "{n} configurations");
}

// ---------------------------------------------------------------------------
// The layers' margin (README.md, "Display layers": "What fits")
// ---------------------------------------------------------------------------

/// The margin run with the display in layer mode, at the panel's line,
/// four lines buffered, the blitter flat out and another master taking a
/// tenth of the memory, at 100 MHz or 166.7 MHz memory.
fn layer_margin(
    design: &Design,
    n: usize,
    step: u32,
    mt: u64,
    frames: usize,
    strict: bool,
) -> Result<MarginReport, String> {
    margin_run(
        design,
        4,
        10,
        frames,
        strict,
        false,
        Disp::Layers { n, step },
        mt,
    )
}

/// Would catch: the layers' fetch or composer too slow for one layer at
/// 1:1 at 100 MHz, or two zoomed in 2x — the display's main uses — with
/// the blitter running (lines late, or a pixel wrong: the run is
/// strict); the engine starved. Would not catch: the combinations that do
/// not fit, which `layers_margin_measured` reports (ignored).
#[test]
fn layers_margin_under_sdram_bandwidth() {
    let d = design(panel(4), None);
    let runs = [(1, 0x1_0000, TICKS), (2, 0x8000, TICKS)];
    let reports = jobs::map(&runs, |&(n, step, mt)| {
        layer_margin(&d, n, step, mt, 2, true)
    });
    for r in reports {
        let r = r.unwrap_or_else(|e| panic!("{e}"));
        print_margin(&r);
        assert!(r.due >= 24, "{} lines due", r.due);
        assert_eq!(r.late, 0, "a line was late");
        assert!(r.engine_xfers > 300, "the engine hardly ran");
    }
}

/// Every combination the README's table has: one and two layers, at 1x,
/// 2x and 0.5x (a step just under two), at 100 and 166.7 MHz memory.
#[test]
#[ignore = "the layers' margin table for the README; a few minutes"]
fn layers_margin_measured() {
    let d = design(panel(4), None);
    let mut runs = Vec::new();
    for mt in [TICKS, 3] {
        for n in [1, 2] {
            for step in [0x1_0000, 0x8000, 0x1_FFFF] {
                runs.push((n, step, mt));
            }
        }
    }
    let reports = jobs::map(&runs, |&(n, step, mt)| {
        layer_margin(&d, n, step, mt, 3, false)
    });
    for r in reports {
        print_margin(&r.unwrap_or_else(|e| panic!("{e}")));
    }
}

// ---------------------------------------------------------------------------
// The layers' and the new fields' planted faults
// ---------------------------------------------------------------------------

/// Which check a layer fault is for.
#[derive(Clone, Copy, Debug)]
enum LCheck {
    Layers,
    FxScale,
    Album,
}

const LFAULTS: &[(&str, Fault, LCheck)] = &[
    (
        "the layers' horizontal fraction truncated",
        Fault {
            from: "a_fx  <= cfg_bil ? gp[15:8] : 8'd0;",
            to: "a_fx  <= 8'd0;",
        },
        LCheck::Layers,
    ),
    (
        "the layers' vertical position stepped by the horizontal step",
        Fault {
            from: "if (c_adv) vc <= vc + sy33;",
            to: "if (c_adv) vc <= vc + sx33;",
        },
        LCheck::Layers,
    ),
    (
        "layer 0 blended with layer 1's alpha",
        Fault {
            from: "wire [8:0]   a0  = {1'b0, alpha[7:0]}  + {8'd0, alpha[7]};",
            to: "wire [8:0]   a0  = {1'b0, alpha[15:8]} + {8'd0, alpha[15]};",
        },
        LCheck::Layers,
    ),
    (
        "the layers' registers taken at every line, not latched at vsync",
        Fault {
            from: "                    lim  <= e_next + LIM0;\n",
            to: "                    lim  <= e_next + LIM0;\n                    if (a_lay) begin \
                 a_len <= p_len; a_lbil <= p_lbil; a_lalpha <= p_lalpha; a_lx <= p_lx; \
                 a_ly <= p_ly; a_ldx <= p_ldx; a_ldy <= p_ldy; a_bg <= p_bg; end\n",
        },
        LCheck::Layers,
    ),
    (
        "the layers' bilinear weight off by one",
        Fault {
            from: "wx1   <= {1'b0, b_fx};",
            to: "wx1   <= {1'b0, b_fx} + 9'sd1;",
        },
        LCheck::Layers,
    ),
    (
        "FX's horizontal origin dropped",
        Fault {
            from: "+ mul_p[31:0] + (m_fx ? w3[31:0] : 32'd0);",
            to: "+ mul_p[31:0];",
        },
        LCheck::FxScale,
    ),
    (
        "SCALE's nearest sample not clamped to the rectangle",
        Fault {
            from: "wire [15:0] g_xc  = g_ge ? r_swm1 : g_x0;",
            to: "wire [15:0] g_xc  = g_x0;",
        },
        LCheck::FxScale,
    ),
    (
        "DEC_START's scale never reaches the decoder",
        Fault {
            from: "d_go_scale <= w0[14:13];",
            to: "d_go_scale <= 2'd0;",
        },
        LCheck::Album,
    ),
];

/// Would catch: a check above that passes against its fault. The album's
/// fault runs the whole album (the slowest of these).
#[test]
fn the_layer_bench_catches_deliberate_faults() {
    let results = jobs::map(LFAULTS, |(name, fault, check)| {
        let cfg = match check {
            LCheck::Layers => LAYERED,
            LCheck::FxScale => SMALL,
            LCheck::Album => ALBUM,
        };
        let d = design(cfg, Some(*fault));
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match check {
            LCheck::Layers => layers_seq(&d, 91, true).map(|_| ()),
            LCheck::FxScale => fx_scales(&d, Pace::Random { min: 0, stall: 0 }, 401).map(|_| ()),
            LCheck::Album => album(&d, 141).map(|_| ()),
        }));
        let said = match r {
            Ok(Ok(())) => None,
            Ok(Err(e)) => Some(e),
            Err(p) => Some(
                p.downcast_ref::<String>()
                    .cloned()
                    .or_else(|| p.downcast_ref::<&str>().map(|s| (*s).to_owned()))
                    .unwrap_or_else(|| "a panic".to_owned()),
            ),
        };
        (*name, *check, said)
    });
    let mut missed = Vec::new();
    for (name, check, said) in results {
        match said {
            Some(e) => eprintln!("caught: {name} ({check:?}): {e}"),
            None => missed.push(name),
        }
    }
    assert!(missed.is_empty(), "faults no check noticed: {missed:?}");
}
