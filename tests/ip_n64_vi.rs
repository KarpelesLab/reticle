//! `ip/video/n64_vi`, the Nintendo 64's Video Interface, in simulation.
//!
//! The block alone on the compiled simulator, its video clock enabled
//! every cycle, reading its framebuffer through a model of an
//! `n64_rdram` port (`tests/n64_bench/unit.rs`). The framebuffer is
//! whatever that model's memory holds, which for a byte nobody wrote is
//! a function of its address: every pixel is different, and a row or a
//! pixel fetched from the wrong place shows.
//!
//! A frame is taken off the block's outputs by cycle: the `vid_frame`
//! pulse is cycle 0 of the field, a line is VI_H_TOTAL + 1 cycles, a
//! pixel four. So a pixel given a cycle early, or on the wrong line, is
//! a failure even when its colour is right.
//!
//! | Test | What it proves |
//! |------|----------------|
//! | `lines_of_640_pixels_are_scanned_out` | NTSC's line and the usual 320-wide scale, 16-bit, over a short field: every pixel's place and colour against a frame computed from the registers |
//! | `a_320_by_240_frame_is_scanned_out` (`#[ignore]`) | the same over a whole NTSC field, 640 x 237 pixels; it passed when this was written, in 100 s on a loaded machine |
//! | `a_32_bit_frame_through_odd_scales` | 8/8/8/8, scales that are not powers of two, both offsets, a framebuffer at an address that is not a multiple of 32 bytes; and 16-bit shrinking by more than a row a line |
//! | `fields_alternate_when_v_total_is_even` | interlaced: the two fields' lengths and which lines of each are active |
//! | `the_interrupt_comes_on_the_half_line_asked_for` | VI_V_INTR in progressive and interlaced modes, with the part's one-line-early quirk, and its clearing |
//! | `sync_is_as_long_as_vi_burst_says` | the two sync levels counted in cycles and lines |
//! | `the_registers_hold_what_the_wiki_says` | reset values, widths, the mirror, and nothing running while TYPE is 0 |
//! | `late_says_when_rdram_did_not_keep_up` | a memory that answers too slowly raises `late`, and the picture is right again when it answers in time |
//! | `a_saved_state_restores_and_the_vi_retraces_itself` | the parameter-gated save-state: a mid-flight state saved, traced, restored and replayed to the same trace, with the line buffer streamed through its addressed port |
//!
//! **What these would and would not catch.** A row or pixel from the
//! wrong address, a colour bit in the wrong place, a pixel at the wrong
//! time, a line too many or too few, an interrupt on the wrong line.
//! They would not catch a misreading of the wiki's page that the
//! reference here shares with the RTL — one reader wrote both — and
//! above all they say nothing about what a console's *filter* would
//! have made of the same framebuffer: this is the unfiltered picture,
//! which a console only shows with AA_MODE set to REPLICATE.

#![cfg(all(feature = "verilog", feature = "sim"))]

mod n64_asm;
mod n64_bench;
mod sdram_model;

use std::collections::BTreeMap;
use std::sync::OnceLock;

use reticle::ir::Design;
use reticle::logic::Logic;
use reticle::sim::NetHandle;
use reticle::sim::compiled::{CompileOptions, CompiledSim};

use n64_bench::unit::Unit;

fn design() -> &'static Design {
    static DESIGN: OnceLock<Design> = OnceLock::new();
    DESIGN.get_or_init(|| {
        n64_bench::elaborate_top(&n64_bench::package("ip/video/n64_vi"), "n64_vi", &[])
    })
}

/// The same block with its save-state ports built (`SS_ENABLE` on). In
/// simulation the parameter costs nothing — it does not change RAM
/// inference, which the compiled sim does not model — so the functional
/// tests above leave it off and only the round-trip below turns it on.
fn design_ss() -> &'static Design {
    static DESIGN: OnceLock<Design> = OnceLock::new();
    DESIGN.get_or_init(|| {
        n64_bench::elaborate_top(
            &n64_bench::package("ip/video/n64_vi"),
            "n64_vi",
            &[("SS_ENABLE", "1".to_owned())],
        )
    })
}

const CTRL: u32 = 0x00;
const ORIGIN: u32 = 0x04;
const WIDTH: u32 = 0x08;
const V_INTR: u32 = 0x0C;
const V_CURRENT: u32 = 0x10;
const BURST: u32 = 0x14;
const V_TOTAL: u32 = 0x18;
const H_TOTAL: u32 = 0x1C;
const H_VIDEO: u32 = 0x24;
const V_VIDEO: u32 = 0x28;
const X_SCALE: u32 = 0x30;
const Y_SCALE: u32 = 0x34;

/// What the registers are set to.
#[derive(Clone, Copy)]
struct Mode {
    bits32: bool,
    origin: u32,
    width: u32,
    h_total: u32,
    v_total: u32,
    h: (u32, u32),
    v: (u32, u32),
    x: (u32, u32),
    y: (u32, u32),
    hsync: u32,
    vsync: u32,
}

impl Mode {
    /// NTSC 320 x 240, from the typical values the wiki's page gives
    /// register by register.
    fn ntsc_320() -> Mode {
        Mode {
            bits32: false,
            origin: 0x0010_0000,
            width: 320,
            h_total: 3093,
            v_total: 525,
            h: (108, 748),
            v: (0x25, 0x1FF),
            x: (0, 0x200),
            y: (0, 0x400),
            hsync: 57,
            vsync: 5,
        }
    }

    /// A small raster, for tests that are about something else.
    fn small() -> Mode {
        Mode {
            bits32: false,
            origin: 0x0002_0000,
            width: 40,
            h_total: 4 * 120 - 1,
            v_total: 61,
            h: (20, 100),
            v: (10, 50),
            x: (0, 0x200),
            y: (0, 0x400),
            hsync: 6,
            vsync: 4,
        }
    }

    fn program(&self, vi: &mut Unit<'_>) {
        vi.write_reg(ORIGIN, self.origin);
        vi.write_reg(WIDTH, self.width);
        vi.write_reg(BURST, self.vsync << 16 | self.hsync);
        vi.write_reg(V_TOTAL, self.v_total);
        vi.write_reg(H_TOTAL, self.h_total);
        vi.write_reg(H_VIDEO, self.h.0 << 16 | self.h.1);
        vi.write_reg(V_VIDEO, self.v.0 << 16 | self.v.1);
        vi.write_reg(X_SCALE, self.x.0 << 16 | self.x.1);
        vi.write_reg(Y_SCALE, self.y.0 << 16 | self.y.1);
        vi.write_reg(CTRL, if self.bits32 { 3 } else { 2 });
    }

    /// The colour of framebuffer pixel `x` of row `row`.
    fn pixel(&self, vi: &Unit<'_>, row: u32, x: u32) -> [u64; 3] {
        let size = if self.bits32 { 4 } else { 2 };
        let at = self.origin + (row * self.width + x) * size;
        let byte = |i: u32| u64::from(vi.ram_byte(at + i));
        if self.bits32 {
            [byte(0), byte(1), byte(2)]
        } else {
            let word = byte(0) << 8 | byte(1);
            let wide = |five: u64| five << 3 | five >> 2;
            [wide(word >> 11), wide(word >> 6 & 31), wide(word >> 1 & 31)]
        }
    }

    /// The field that starts at half-line `field`: its number of lines,
    /// and every pixel it should give as (line, screen pixel) to colour.
    fn expect(&self, vi: &Unit<'_>, field: u32) -> (u32, BTreeMap<(u32, u32), [u64; 3]>) {
        let mut out = BTreeMap::new();
        let mut lines = 0;
        let mut shown = 0;
        let mut v = field;
        while v <= self.v_total {
            if v >= self.v.0 && v < self.v.1 {
                let row = ((self.y.0 & 0x3FF) + shown * self.y.1) >> 10;
                for x in self.h.0..self.h.1 {
                    let src = (self.x.0 + (x - self.h.0) * self.x.1) >> 10;
                    out.insert((lines, x), self.pixel(vi, row, src));
                }
                shown += 1;
            }
            lines += 1;
            v += 2;
        }
        (lines, out)
    }
}

/// One field as it came out: its length in cycles, and its pixels by
/// (line, screen pixel).
struct Field {
    cycles: u64,
    pixels: BTreeMap<(u32, u32), [u64; 3]>,
}

/// Runs until `fields` whole fields have come out after the first
/// `vid_frame` seen from now, and returns them.
fn capture(vi: &mut Unit<'_>, mode: &Mode, fields: usize) -> Vec<Field> {
    let pixel = vi.watch("vid_valid", &["vid_r", "vid_g", "vid_b"]);
    let frame = vi.watch("vid_frame", &[]);
    let line = u64::from(mode.h_total) + 1;
    let limit = vi.cycle + line * (u64::from(mode.v_total) / 2 + 2) * (fields as u64 + 3);
    let starts = |vi: &Unit<'_>| -> Vec<u64> {
        vi.log
            .iter()
            .filter(|e| e.1 == frame)
            .map(|e| e.0)
            .collect()
    };
    while starts(vi).len() < fields + 2 {
        assert!(vi.cycle < limit, "only {} fields began", starts(vi).len());
        vi.run(line);
    }
    let starts = starts(vi);
    // The first field after the mode was set is not looked at: the row
    // of its first line may not have been asked for.
    let mut out = Vec::new();
    for pair in starts[1..].windows(2).take(fields) {
        let mut pixels = BTreeMap::new();
        for (cycle, which, values) in &vi.log {
            if *which != pixel || *cycle <= pair[0] || *cycle > pair[1] {
                continue;
            }
            // A pixel evaluated at quarter-pixel `q` of a line is given
            // the cycle after.
            let d = cycle - pair[0] - 1;
            assert_eq!(d % line % 4, 0, "a pixel at cycle {d} of its field");
            let key = (
                u32::try_from(d / line).expect("a line"),
                u32::try_from(d % line / 4).expect("a pixel"),
            );
            let colour = [values[0], values[1], values[2]];
            assert!(
                pixels.insert(key, colour).is_none(),
                "two pixels at {key:?}"
            );
        }
        out.push(Field {
            cycles: pair[1] - pair[0],
            pixels,
        });
    }
    out
}

fn same(got: &Field, mode: &Mode, vi: &Unit<'_>, field: u32, what: &str) {
    let (lines, want) = mode.expect(vi, field);
    assert_eq!(
        got.cycles,
        u64::from(lines) * (u64::from(mode.h_total) + 1),
        "{what}: the field's length"
    );
    assert_eq!(got.pixels.len(), want.len(), "{what}: how many pixels");
    for (key, colour) in &want {
        assert_eq!(
            got.pixels.get(key),
            Some(colour),
            "{what}: line {} pixel {}",
            key.0,
            key.1
        );
    }
}

#[test]
fn lines_of_640_pixels_are_scanned_out() {
    // NTSC's line and the 320-wide framebuffer's scale, in a field of
    // 21 lines so that it takes seconds: 640 screen pixels a line from
    // 320 of the framebuffer, sixteen of them.
    let mut vi = Unit::new(design(), 9);
    vi.set("vclk_en", 1);
    let mode = Mode {
        v_total: 41,
        v: (6, 38),
        ..Mode::ntsc_320()
    };
    mode.program(&mut vi);
    let late = vi.watch("late", &[]);
    let fields = capture(&mut vi, &mode, 1);
    same(&fields[0], &mode, &vi, 0, "NTSC lines");
    assert_eq!(fields[0].pixels.len(), 640 * 16);
    assert!(vi.log.iter().all(|e| e.1 != late), "a row was late");
    // A row of 320 sixteen-bit pixels is twenty bursts of sixteen words.
    assert!(vi.bursts.iter().all(|b| !b.0 && b.2 == 16));
    vi.check();
}

#[test]
#[ignore = "a whole NTSC field, 2.4 million clocks: a minute or two"]
fn a_320_by_240_frame_is_scanned_out() {
    let mut vi = Unit::new(design(), 1);
    vi.set("vclk_en", 1);
    let mode = Mode::ntsc_320();
    mode.program(&mut vi);
    let late = vi.watch("late", &[]);
    let fields = capture(&mut vi, &mode, 1);
    same(&fields[0], &mode, &vi, 0, "NTSC 320 x 240");
    // 640 screen pixels on each of 237 lines, from 320 x 237 of the
    // framebuffer.
    assert_eq!(fields[0].pixels.len(), 640 * 237);
    assert!(vi.log.iter().all(|e| e.1 != late), "a row was late");
    vi.check();
    println!("{} clocks, {} bursts", vi.cycle, vi.bursts.len());
}

#[test]
fn a_32_bit_frame_through_odd_scales() {
    let mut vi = Unit::new(design(), 2);
    vi.set("vclk_en", 1);
    let mode = Mode {
        bits32: true,
        origin: 0x0003_1238,
        width: 96,
        x: (0x155, 0x333),
        y: (0x2AB, 0x555),
        ..Mode::small()
    };
    mode.program(&mut vi);
    let fields = capture(&mut vi, &mode, 2);
    same(&fields[0], &mode, &vi, 0, "32-bit");
    same(&fields[1], &mode, &vi, 0, "32-bit, the next field");
    vi.check();
    // The same through 16 bits, shrinking: more than a row a line.
    let mut vi = Unit::new(design(), 3);
    vi.set("vclk_en", 1);
    let mode = Mode {
        width: 200,
        x: (0x3FF, 0x7C1),
        y: (0x111, 0xA07),
        ..Mode::small()
    };
    mode.program(&mut vi);
    let fields = capture(&mut vi, &mode, 1);
    same(&fields[0], &mode, &vi, 0, "16-bit, shrinking");
    vi.check();
}

#[test]
fn fields_alternate_when_v_total_is_even() {
    let mut vi = Unit::new(design(), 4);
    vi.set("vclk_en", 1);
    let mode = Mode {
        v_total: 60,
        v: (11, 49),
        ..Mode::small()
    };
    mode.program(&mut vi);
    let fields = capture(&mut vi, &mode, 4);
    // 61 half-lines: an even field of 31 lines and an odd one of 30,
    // "the even field will be one line longer".
    let line = u64::from(mode.h_total) + 1;
    let lengths: Vec<u64> = fields.iter().map(|f| f.cycles / line).collect();
    assert!(
        lengths == [31, 30, 31, 30] || lengths == [30, 31, 30, 31],
        "{lengths:?}"
    );
    for (i, field) in fields.iter().enumerate() {
        let which = u32::from(field.cycles / line == 30);
        same(field, &mode, &vi, which, &format!("field {i}"));
    }
    vi.check();
}

/// The values of VI_V_CURRENT at which the interrupt rose, over
/// `count` interrupts.
fn interrupts(v_total: u32, v_intr: u32, count: usize) -> Vec<u32> {
    let mut vi = Unit::new(design(), 5);
    vi.set("vclk_en", 1);
    let mode = Mode {
        v_total,
        ..Mode::small()
    };
    mode.program(&mut vi);
    vi.write_reg(V_INTR, v_intr);
    vi.write_reg(V_CURRENT, 0);
    let mut out = Vec::new();
    let limit = vi.cycle + 480 * 70 * (count as u64 + 2);
    while out.len() < count {
        assert!(vi.cycle < limit, "{} interrupts: {out:?}", out.len());
        if vi.get("irq") == 1 {
            out.push(vi.read_reg(V_CURRENT));
            // "Writing anything to this register clears the currently
            // triggered VI Interrupt."
            vi.write_reg(V_CURRENT, 0xFFFF_FFFF);
            assert_eq!(vi.get("irq"), 0);
        } else {
            vi.clock();
        }
    }
    out
}

#[test]
fn the_interrupt_comes_on_the_half_line_asked_for() {
    // Progressive (VI_V_TOTAL odd): "bit 0 of VI_V_INTR is effectively
    // ignored".
    assert_eq!(interrupts(61, 2, 3), [2, 2, 2]);
    assert_eq!(interrupts(61, 3, 3), [2, 2, 2]);
    assert_eq!(interrupts(61, 60, 2), [60, 60]);
    // Interlaced, bit 0 set: "setting VI_V_INTR=15 ... will trigger when
    // VI_V_CURRENT is either 14 (line 7, field 0) or 15 (line 7, field
    // 1)".
    let mut got = interrupts(60, 15, 4);
    got.sort_unstable();
    assert_eq!(got, [14, 14, 15, 15]);
    // Bit 0 clear: "setting VI_V_INTR=14 causes an interrupt ... when
    // VI_V_CURRENT is either 14 (line 7, field 0) or 13 (line 6, field
    // 1)".
    let mut got = interrupts(60, 14, 4);
    got.sort_unstable();
    assert_eq!(got, [13, 13, 14, 14]);
    // And at zero: "either 0 (line 0, field 0), or 524", the last line
    // of the even field, for a V_TOTAL of 524; here of 60.
    let mut got = interrupts(60, 0, 4);
    got.sort_unstable();
    assert_eq!(got, [0, 0, 60, 60]);
}

#[test]
fn sync_is_as_long_as_vi_burst_says() {
    let mut vi = Unit::new(design(), 6);
    vi.set("vclk_en", 1);
    let mode = Mode::small();
    mode.program(&mut vi);
    let frame = vi.watch("vid_frame", &[]);
    let hsync = vi.watch("vid_hsync", &[]);
    let vsync = vi.watch("vid_vsync", &[]);
    let line = u64::from(mode.h_total) + 1;
    vi.run(line * 31 * 3);
    let starts: Vec<u64> = vi
        .log
        .iter()
        .filter(|e| e.1 == frame)
        .map(|e| e.0)
        .collect();
    let (from, to) = (starts[0], starts[1]);
    assert_eq!(to - from, 31 * line, "62 half-lines are 31 lines");
    let within = |which: usize| -> Vec<u64> {
        vi.log
            .iter()
            .filter(|e| e.1 == which && e.0 >= from && e.0 < to)
            .map(|e| e.0 - from)
            .collect()
    };
    // HSYNC_WIDTH pixels from the start of every line.
    let h = within(hsync);
    assert_eq!(h.len() as u64, 31 * 4 * 6);
    assert!(
        h.iter().all(|c| c % line < 24),
        "hsync is at the line's start"
    );
    // VSYNC_HEIGHT + 1 half-lines from the start of the field: five,
    // so the three lines that begin at half-lines 0, 2 and 4.
    let v = within(vsync);
    assert_eq!(v.len() as u64, 3 * line);
    assert!(v.iter().all(|c| *c < 3 * line));
}

#[test]
fn the_registers_hold_what_the_wiki_says() {
    let mut vi = Unit::new(design(), 7);
    vi.set("vclk_en", 1);
    // Reset: V_INTR 0x3FF, HSYNC_WIDTH 1, H_TOTAL 0x7FF, the rest zero.
    let reset = [0, 0, 0, 0x3FF, 0, 1, 0, 0x7FF, 0, 0, 0, 0, 0, 0, 0, 0];
    for (i, want) in reset.iter().enumerate() {
        let offset = 4 * u32::try_from(i).expect("small");
        assert_eq!(vi.read_reg(offset), *want, "register {offset:#x} at reset");
    }
    for (offset, mask) in [
        (CTRL, 0x0001_FFFFu32),
        (ORIGIN, 0x00FF_FFFF),
        (WIDTH, 0x0FFF),
        (V_INTR, 0x03FF),
        (BURST, 0x3FFF_FFFF),
        (V_TOTAL, 0x03FF),
        (H_TOTAL, 0x001F_0FFF),
        (0x20, 0x0FFF_0FFF),
        (H_VIDEO, 0x03FF_03FF),
        (V_VIDEO, 0x03FF_03FF),
        (0x2C, 0x03FF_03FF),
        (X_SCALE, 0x0FFF_0FFF),
        (Y_SCALE, 0x0FFF_0FFF),
        (0x38, 0x7F),
    ] {
        // TYPE stays 0 throughout: bit 1 of VI_CTRL is left clear.
        let ones = if offset == CTRL {
            0xFFFF_FFFC
        } else {
            0xFFFF_FFFF
        };
        vi.write_reg(offset, ones);
        assert_eq!(vi.read_reg(offset), mask & ones, "register {offset:#x}");
        assert_eq!(vi.read_reg(0x40 + offset), mask & ones, "its mirror");
    }
    // "When the VI is turned off (VI_CTRL.TYPE is 0), this register is
    // fixed to 0", and "no VI interrupt is ever generated".
    let valid = vi.watch("vid_valid", &[]);
    let frame = vi.watch("vid_frame", &[]);
    let hsync = vi.watch("vid_hsync", &[]);
    vi.write_reg(H_TOTAL, 99);
    vi.write_reg(V_TOTAL, 21);
    vi.write_reg(V_INTR, 4);
    vi.run(100 * 40);
    assert_eq!(vi.read_reg(V_CURRENT), 0);
    assert_eq!(vi.get("irq"), 0);
    assert!(
        vi.log
            .iter()
            .all(|e| e.1 != valid && e.1 != frame && e.1 != hsync)
    );
    assert!(vi.bursts.is_empty(), "it read RDRAM while off");
    // Turned on it counts 0, 2, 4, ... 20, by twos, "sampled once per
    // line".
    vi.write_reg(H_VIDEO, 0);
    vi.write_reg(CTRL, 2);
    let mut seen = Vec::new();
    for _ in 0..24 {
        seen.push(vi.read_reg(V_CURRENT));
        vi.run(100 - 2);
    }
    let from = seen.iter().position(|v| *v == 0).expect("it wraps");
    let want: Vec<u32> = (0..11).map(|i| 2 * i).collect();
    assert_eq!(seen[from..from + 11], want[..]);
    assert_eq!(vi.get("irq"), 1, "and the interrupt at half-line 4 came");
}

#[test]
fn late_says_when_rdram_did_not_keep_up() {
    let mut vi = Unit::new(design(), 8);
    vi.set("vclk_en", 1);
    let mode = Mode::small();
    mode.program(&mut vi);
    // Forty words a line in three bursts; a line is 480 cycles. A grant
    // held back up to 400 cycles cannot keep up.
    let late = vi.watch("late", &[]);
    vi.slow = 400;
    vi.run(480 * 31 * 3);
    let lates = vi.log.iter().filter(|e| e.1 == late).count();
    assert!(lates > 0, "nothing was late");
    // Answered in time again, the picture is the framebuffer again.
    vi.slow = 3;
    vi.run(480 * 31);
    let mark = vi.log.len();
    let fields = capture(&mut vi, &mode, 1);
    same(&fields[0], &mode, &vi, 0, "after the memory caught up");
    assert!(
        vi.log[mark..].iter().all(|e| e.1 != late),
        "late again with a prompt memory"
    );
    vi.check();
}

// ---------------------------------------------------------------------------
// Save-state round-trip
// ---------------------------------------------------------------------------

/// The save ports of `n64_vi`, gathered for the round-trip.
struct Save {
    o: NetHandle,
    i: NetHandle,
    we: NetHandle,
    lbuf_addr: NetHandle,
    lbuf_we: NetHandle,
    lbuf_wd: NetHandle,
    lbuf_rd: NetHandle,
}

/// What a save captured: the scalar vector and the 2048-word line buffer,
/// each read combinationally with no clock, so the capture is one instant.
struct Snap {
    scalar: Logic,
    lbuf: Vec<Logic>,
}

impl Save {
    fn of(vi: &Unit<'_>) -> Save {
        let n = |s: &str| vi.net(s);
        Save {
            o: n("ss_o"),
            i: n("ss_i"),
            we: n("ss_we"),
            lbuf_addr: n("ss_lbuf_addr"),
            lbuf_we: n("ss_lbuf_we"),
            lbuf_wd: n("ss_lbuf_wd"),
            lbuf_rd: n("ss_lbuf_rd"),
        }
    }

    fn save(&self, vi: &mut Unit<'_>) -> Snap {
        let lbuf = (0..2048u64)
            .map(|idx| {
                vi.sim.set(self.lbuf_addr, Logic::from_u64(idx, 11));
                vi.sim.get(self.lbuf_rd)
            })
            .collect();
        Snap {
            scalar: vi.sim.get(self.o),
            lbuf,
        }
    }

    /// Streams the line buffer back, the write port held high across the
    /// pass; `ss_we` must already be high so the block stands frozen.
    fn stream(&self, vi: &mut Unit<'_>, words: &[Logic]) {
        vi.sim.set(self.lbuf_we, Logic::from_u64(1, 1));
        for (idx, word) in words.iter().enumerate() {
            vi.sim.set(self.lbuf_addr, Logic::from_u64(idx as u64, 11));
            vi.sim.set(self.lbuf_wd, word.clone());
            vi.sim.step();
        }
        vi.sim.set(self.lbuf_we, Logic::from_u64(0, 1));
    }

    /// A restore: hold `ss_we` so the block freezes at `snap.scalar`,
    /// stream the line buffer back under it, then let go. The buffer is
    /// scribbled first with a value the snapshot never held, so a dropped
    /// stream shows as a divergence rather than a buffer already right.
    fn restore(&self, vi: &mut Unit<'_>, snap: &Snap) {
        vi.sim.set(self.we, Logic::from_u64(1, 1));
        vi.sim.set(self.i, snap.scalar.clone());
        let junk = vec![Logic::from_u64(0x5A_A5A5, 24); 2048];
        self.stream(vi, &junk);
        self.stream(vi, &snap.lbuf);
        vi.sim.set(self.we, Logic::from_u64(0, 1));
    }
}

/// The RDRAM port and the register port held quiescent, so that the clocks
/// after a save are a function of the block's own state alone and can be
/// replayed exactly. `vclk_en` stays high, so the raster runs on.
fn freeze(vi: &mut Unit<'_>) {
    for name in ["cmd_ready", "rd_valid", "rd_data", "rd_last", "reg_req"] {
        vi.set(name, 0);
    }
}

/// A rich mid-flight state saved, the block free-run with its RDRAM and
/// register ports quiescent and `ss_o` traced every clock, the save
/// restored and the same clocks replayed: the two traces must match. The
/// scalar vector rides `ss_o`; the line buffer — the block's one block RAM
/// — is streamed through its addressed save port, never a parallel
/// restore, so the default build keeps inferring it as RAM.
///
/// Why it is sharp. After the restore the scalar vector is compared whole
/// (`ss_o == snap.scalar`), and then every clock of the replay against the
/// ground trace: a flip-flop the free-run moved — the raster counters, the
/// fetch engine's state, `xacc`, `show`, the interrupt — that is dropped
/// from the restore keeps its post-run value and shows at once. The line
/// buffer is read back and compared; the scribble makes a dropped stream
/// show whether or not the replay would read that word.
///
/// The one flip-flop the trace cannot catch is `lq`, the line-buffer read
/// latch, because it is overwritten every clock by `lbuf[{disp_sel,xacc}]`
/// — so after the buffer stream it reconstructs on its own, whether or not
/// it was restored, and its saved value is observable only at the restore
/// instant itself. To hold the `lq` restore to account, the save point is
/// chosen deliberately at a clock where `lq` differs from the buffer word
/// its read address then points at: there a dropped `lq` restore leaves
/// the reconstructed `lbuf[addr]`, not the saved `lq`, and the whole-vector
/// comparison catches it.
///
/// Verified sharp by hand, each reverted: dropping `lq` from the restore
/// (the whole-vector comparison fails, because of the chosen save point);
/// dropping the line-buffer stream from `restore` (the read-back fails);
/// routing `xacc` to a scratch field in the restore branch (the replay
/// diverges).
///
/// What it does not catch: a flip-flop the free-run leaves static — a
/// register nothing writes while the ports are quiescent — is carried on
/// `ss_o` and restored but is not told from a drop by the trace, though a
/// drop could not compile (the concatenation is width-pinned) and the
/// whole-vector comparison would still catch a mis-wired restore. And,
/// being pure simulation, nothing about RAM inference on a part: that
/// rests on `SS_ENABLE` gating the save-port write, read by eye.
#[test]
fn a_saved_state_restores_and_the_vi_retraces_itself() {
    const TRACE: u64 = 80;
    let mut vi = Unit::new(design_ss(), 11);
    vi.set("vclk_en", 1);
    let ss = Save::of(&vi);

    // A small raster so the active region and its line fetches come
    // quickly: run it into the active region, so the line buffers hold a
    // fetched row, `xacc` is walking it and `show` is toggling — live
    // state, not a reset.
    let mode = Mode::small();
    mode.program(&mut vi);
    let mut setup = 0;
    while vi.get("vid_valid") == 0 {
        vi.clock();
        setup += 1;
        assert!(setup < 20_000, "no pixel was ever scanned out");
    }
    // Then stop at a clock where `lq` (the low 24 bits of `ss_o`) differs
    // from the buffer word its read address `{disp_sel, xacc[19:10]}`
    // points at. `xacc` is `ss_o[44:25]`, `disp_sel` is `ss_o[199]`. There
    // a dropped `lq` restore cannot hide behind the streamed buffer.
    let mut found = false;
    for _ in 0..40_000 {
        vi.clock();
        let o = vi.sim.get(ss.o);
        let lq = o.slice(23, 0).to_u64().expect("lq fits");
        let xacc = o.slice(44, 25).to_u64().expect("xacc fits");
        let disp = o.slice(199, 199).to_u64().expect("a bit");
        let addr = (disp << 10) | (xacc >> 10);
        vi.sim.set(ss.lbuf_addr, Logic::from_u64(addr, 11));
        let word = vi.sim.get(ss.lbuf_rd).to_u64().expect("a word");
        if lq != word {
            found = true;
            break;
        }
    }
    assert!(
        found,
        "no clock had `lq` differ from its buffer word; the lq restore would be untested"
    );

    // Quiesce the ports and take the snapshot; from here the block's
    // evolution is its own and replayable.
    freeze(&mut vi);
    let snapshot = ss.save(&mut vi);

    // Not vacuous: off reset, and the line buffer holds a fetched row.
    let reset_scalar = Unit::new(design_ss(), 11).sim.get(ss.o);
    assert_ne!(
        snapshot.scalar, reset_scalar,
        "the setup left the block at reset; the round-trip would be vacuous"
    );
    assert!(
        snapshot.lbuf.iter().any(|w| !w.is_zero()),
        "the line buffer was never filled; the stream would be untested"
    );

    // Free-run from the save, tracing `ss_o`.
    let mut ground = Vec::new();
    for _ in 0..TRACE {
        vi.sim.step();
        ground.push(vi.sim.get(ss.o));
    }
    assert_ne!(
        ground.last().expect("a trace"),
        &snapshot.scalar,
        "the trace did not move the block; the save point is dead"
    );

    // Restore and replay the same clocks.
    ss.restore(&mut vi, &snapshot);
    assert_eq!(
        vi.sim.get(ss.o),
        snapshot.scalar,
        "restore did not reproduce the saved scalar state"
    );
    let after = ss.save(&mut vi);
    assert!(
        after.lbuf == snapshot.lbuf,
        "restore did not reproduce the line buffer"
    );

    let mut replay = Vec::new();
    for _ in 0..TRACE {
        vi.sim.step();
        replay.push(vi.sim.get(ss.o));
    }
    assert_eq!(ground, replay, "the restored block did not retrace itself");
    println!(
        "saved {} scalar bits plus the 2048-word line buffer, traced {TRACE} clocks, restored and \
         retraced them exactly",
        snapshot.scalar.width()
    );
}

// ---------------------------------------------------------------------------
// The coverage-reading filter, its resample and gamma (FILTER != 0)
// ---------------------------------------------------------------------------
//
// The block alone with FILTER on, driven here against a dedicated model
// of the RDRAM read port that supplies the ninth (coverage) bits — which
// the shared `n64_bench::unit` port model does not, so this test owns its
// own. The framebuffer is a pure function of the word address
// ([`fbword`]); both the port model and the reference below read it, so
// the reference recomputes the whole filter the RTL applies — the three
// horizontal taps, then the bilinear resample, then the gamma — and the
// field is held to it pixel for pixel.
//
// **The reference is self-authored.** It is the same reader's reading of
// the filter as the RTL's — a 1-2-1 de-dither, a coverage blend toward
// the horizontal neighbours' mean, a median-of-three divot, a bilinear
// blend of two filtered columns by the X_SCALE fraction, and a
// square-root gamma from the same table — all in the integer widths the
// RTL uses, so it proves the RTL computes *that* filter, not that the
// filter is a console's. There is no public capture of the N64 filter
// this project has found; see README.md.
//
// **The filter is a two-stage pipeline** (stage one de-dither and
// anti-alias, stage two the divot median), and the resample and gamma add
// two scan-out stages, so the filtered pixel lags the arriving one by two
// and the output lags the quarter-pixel by three where the nearest filter
// lagged by one. The reference is *timing-agnostic*: it computes the
// colour each screen pixel should hold, and the scanned-out field reads
// the line buffer a whole line later, so the same reference holds across
// the re-timing — the architectural output is unchanged, only its clock.
// What this therefore catches: the coverage read from the ninth bits (a
// dropped or swapped ninth bit changes the blend and the median gate),
// each tap's arithmetic and its enable, the edge pixels taking themselves
// as the missing neighbour, the lag and its flush, the interpolation
// weight, the right-edge neighbour clamp, REPLICATE keeping the nearest
// pixel, and the gamma and its dither. A pixel written to the wrong column
// (a mis-timed `g_wi`), or a last pixel never drained (a dropped flush
// tick), leaves a column holding a stale word and fails. Verified sharp by
// hand, each reverted: dropping the second flush tick (`F_FLUSH` straight
// to `F_IDLE`) fails the last column; writing stage one at `fwi + 1` fails
// every column; swapping the two interpolation weights, dropping the
// right-edge clamp, skipping the gamma, and forcing the dither bit flat
// each fail the affected pixels. What it does not: that the filter, the
// gamma curve or the dither pattern matches a console, anything vertical
// (the reference is horizontal, as is the RTL), or the 32-bit coverage
// path (this drives 16-bit, the ninth-bit case).

/// `n64_vi` with `FILTER` on.
fn design_filter() -> &'static Design {
    static DESIGN: OnceLock<Design> = OnceLock::new();
    DESIGN.get_or_init(|| {
        n64_bench::elaborate_top(
            &n64_bench::package("ip/video/n64_vi"),
            "n64_vi",
            &[("FILTER", "1".to_owned())],
        )
    })
}

/// The framebuffer: a sixteen-bit pixel and a three-bit coverage, a pure
/// function of the word address so the model and the reference agree. The
/// colour's low bit carries coverage bit 2, the two ninth bits the low
/// two, which is how `n64_vi` reads a sixteen-bit pixel's coverage.
fn fbword(wa: u32) -> (u16, u8) {
    let h = wa.wrapping_mul(0x9E37_79B1);
    let cvg = ((h >> 11) & 7) as u8;
    let color = ((h & 0xFFFF) as u16 & !1) | u16::from((cvg >> 2) & 1);
    (color, cvg)
}

/// Five bits to eight, the top three repeated, as the RTL widens them.
fn wide5(c: u16) -> u32 {
    let c = u32::from(c & 31);
    c << 3 | c >> 2
}

/// One channel of the reference filter, in the RTL's integer widths and
/// order: de-dither, then the coverage blend on an edge pixel, then the
/// median-of-three divot on an edge pixel. `l`, `m`, `r` are the raw
/// widened neighbours; `cvg` the centre's coverage.
fn ref_ch(l: u32, m: u32, r: u32, cvg: u32, de: bool, aa: bool, dv: bool) -> u32 {
    let mut x = m;
    if de {
        x = (l + 2 * m + r + 2) >> 2;
    }
    if aa && cvg != 7 && cvg != 0 {
        let bg = (l + r + 1) >> 1;
        x = (x * (cvg + 1) + bg * (7 - cvg)) >> 3;
    }
    if dv && cvg != 7 {
        let mut v = [l, x, r];
        v.sort_unstable();
        x = v[1];
    }
    x
}

/// The gamma decode the RTL applies: `floor(sqrt(255 * v))`, eight bits in
/// and out — a square-root (gamma 2) curve. The same reading as the RTL's
/// `gamma8`; not a measurement of the part's own table (there is none).
fn ref_gamma8(v: u32) -> u32 {
    (255 * v).isqrt()
}

/// One channel of the output stage: with gamma off the channel passes
/// through; with it on, an optional one-step dither `dth` is added first
/// (saturating), then the gamma decode — as the RTL's `gamma_ch`.
fn ref_gamma_ch(v: u32, dth: u32, g_en: bool, gd_en: bool) -> u32 {
    if !g_en {
        return v;
    }
    let pre = if gd_en { (v + dth).min(255) } else { v };
    ref_gamma8(pre)
}

/// The registers for a filter run: a 1:1 scale so a screen pixel is a
/// framebuffer pixel, the row wide enough that the fetched run stays
/// inside one row, and progressive timing.
#[derive(Clone, Copy)]
struct FMode {
    origin: u32,
    width: u32,
    h_total: u32,
    v_total: u32,
    h: (u32, u32),
    v: (u32, u32),
    hsync: u32,
    vsync: u32,
    ctrl: u32,
    /// VI_X_SCALE's step and offset, 2.10: 0x400 is a whole pixel (nearest),
    /// below it upsamples and exercises the bilinear fraction.
    x_scale: u32,
    x_off: u32,
}

impl FMode {
    fn base() -> FMode {
        FMode {
            origin: 0x0002_0000,
            width: 128,
            h_total: 4 * 140 - 1,
            v_total: 41,
            h: (20, 100),
            v: (6, 30),
            hsync: 4,
            vsync: 3,
            ctrl: 2,        // TYPE 2, every filter bit clear
            x_scale: 0x400, // a whole pixel a step: the nearest sample
            x_off: 0,
        }
    }

    fn enables(&self) -> (bool, bool, bool) {
        (
            self.ctrl & 1 << 16 != 0, // de-dither
            self.ctrl & 1 << 9 == 0,  // AA_MODE 0 or 1
            self.ctrl & 1 << 4 != 0,  // divot
        )
    }

    /// Resample runs for AA_MODE 0, 1 and 2; AA_MODE 3 (REPLICATE) keeps the
    /// nearest pixel.
    fn resample(&self) -> bool {
        (self.ctrl >> 8) & 3 != 3
    }

    /// Gamma and gamma-dither, VI_CTRL[3] and VI_CTRL[2].
    fn gamma(&self) -> (bool, bool) {
        (self.ctrl & 1 << 3 != 0, self.ctrl & 1 << 2 != 0)
    }

    /// `n_src`, the framebuffer pixels fetched for a row, as the RTL sizes
    /// it.
    fn n_src(&self) -> u32 {
        let npix = self.h.1 - self.h.0;
        let want = ((npix - 1) * self.x_scale + self.x_off) >> 10;
        (want + 1).min(1024)
    }

    /// The expected field: every active pixel, the three-tap filter over the
    /// framebuffer row, then the horizontal bilinear resample by the X_SCALE
    /// fraction, then the output gamma — in the RTL's integer widths and
    /// order. Keyed by (line, screen pixel) as the capture is.
    fn expect(&self) -> BTreeMap<(u32, u32), [u32; 3]> {
        let (de, aa, dv) = self.enables();
        let resample = self.resample();
        let (g_en, gd_en) = self.gamma();
        let n_src = self.n_src();
        let mut out = BTreeMap::new();
        let mut line = 0u32;
        let mut shown = 0u32;
        let mut v = 0u32;
        while v <= self.v_total {
            if v >= self.v.0 && v < self.v.1 {
                let row = shown; // Y_SCALE 1.0, Y_OFFSET 0
                let base = self.origin / 2 + row * self.width;
                // The filtered columns 0..n_src, as the RTL writes them into
                // the line buffer: the three horizontal taps per column, the
                // edges taking themselves for the missing neighbour.
                let filt: Vec<[u32; 3]> = (0..n_src)
                    .map(|col| {
                        let lcol = col.saturating_sub(1);
                        let rcol = if col == n_src - 1 { col } else { col + 1 };
                        let (cc, cvg) = fbword(base + col);
                        let (lc, _) = fbword(base + lcol);
                        let (rc, _) = fbword(base + rcol);
                        let chan = |sh: u32| {
                            let l = wide5(lc >> sh);
                            let m = wide5(cc >> sh);
                            let r = wide5(rc >> sh);
                            ref_ch(l, m, r, u32::from(cvg), de, aa, dv)
                        };
                        [chan(11), chan(6), chan(1)]
                    })
                    .collect();
                // Resample each screen pixel from the filtered columns by the
                // X_SCALE accumulator, the right neighbour clamped to the
                // last fetched column, then gamma the output.
                for x in self.h.0..self.h.1 {
                    let acc = self.x_off + (x - self.h.0) * self.x_scale;
                    let idx = (acc >> 10) as usize;
                    let frac = acc & 0x3FF;
                    let nbr = if resample && idx + 1 < n_src as usize {
                        idx + 1
                    } else {
                        idx
                    };
                    let dth = (x & 1) ^ (line & 1);
                    let chan = |c: usize| {
                        let a = filt[idx][c];
                        let b = filt[nbr][c];
                        let s = if resample {
                            (a * (0x400 - frac) + b * frac) >> 10
                        } else {
                            a
                        };
                        ref_gamma_ch(s, dth, g_en, gd_en)
                    };
                    out.insert((line, x), [chan(0), chan(1), chan(2)]);
                }
                shown += 1;
            }
            line += 1;
            v += 2;
        }
        out
    }
}

/// `n64_vi` alone, driven by the test, with a read-only RDRAM-port model
/// that supplies the ninth bits.
struct Filt<'d> {
    sim: CompiledSim<'d>,
    cycle: u64,
    port: PortState,
    /// The frame-pulse cycles seen.
    frames: Vec<u64>,
    /// The captured field, (line, screen pixel) -> colour.
    pixels: BTreeMap<(u32, u32), [u32; 3]>,
    line_cycles: u64,
    field_start: Option<u64>,
}

#[derive(Clone, Copy)]
enum PortState {
    Idle,
    Granted(u32, u32),
    Reading(u32, u32),
}

impl<'d> Filt<'d> {
    fn new(design: &'d Design, line_cycles: u64) -> Filt<'d> {
        let options = CompileOptions {
            zero_init: true,
            ..CompileOptions::default()
        };
        let sim = CompiledSim::new(design, options).expect("the block qualifies");
        let mut f = Filt {
            sim,
            cycle: 0,
            port: PortState::Idle,
            frames: Vec::new(),
            pixels: BTreeMap::new(),
            line_cycles,
            field_start: None,
        };
        for (name, _) in f.sim.nets() {
            if let Some(h) = f.sim.net(&name)
                && name.matches('.').count() == 1
                && f.sim.is_settable(h)
            {
                let w = f.sim.get(h).width();
                f.sim.set(h, Logic::zero(w));
            }
        }
        f.sim.step();
        f.sim.step();
        f.put("rst_n", 1);
        f.put("vclk_en", 1);
        f
    }

    fn net(&self, name: &str) -> NetHandle {
        let path = format!("{}.{name}", self.sim.top_name());
        self.sim
            .net(&path)
            .unwrap_or_else(|| panic!("no net `{path}`"))
    }

    fn put(&mut self, name: &str, value: u64) {
        let n = self.net(name);
        let w = self.sim.get(n).width();
        self.sim.set(n, Logic::from_u64(value, w));
    }

    fn get(&mut self, name: &str) -> u64 {
        let n = self.net(name);
        self.sim.get(n).to_u64().expect("no x")
    }

    /// One clock: the read-port model, then the step, then the capture.
    fn clock(&mut self) {
        let cmd_valid = self.get("cmd_valid") == 1;
        let mut next_cmd_ready = false;
        let mut next_rd: Option<(u64, bool)> = None;
        self.port = match self.port {
            PortState::Idle => {
                if cmd_valid {
                    let addr: u32 = n64_bench::cast(self.get("cmd_addr"));
                    let words: u32 = n64_bench::cast::<u32>(self.get("cmd_len")) + 1;
                    next_cmd_ready = true;
                    PortState::Granted(addr, words)
                } else {
                    PortState::Idle
                }
            }
            PortState::Granted(addr, words) => PortState::Reading(addr, words),
            PortState::Reading(addr, left) => {
                let (color, cvg) = fbword(addr);
                next_rd = Some((u64::from(color) | u64::from(cvg & 3) << 16, left == 1));
                if left == 1 {
                    PortState::Idle
                } else {
                    PortState::Reading(addr + 1, left - 1)
                }
            }
        };

        self.sim.step();
        self.cycle += 1;
        self.put("cmd_ready", u64::from(next_cmd_ready));
        match next_rd {
            Some((data, last)) => {
                self.put("rd_valid", 1);
                self.put("rd_data", data);
                self.put("rd_last", u64::from(last));
            }
            None => {
                self.put("rd_valid", 0);
                self.put("rd_data", 0);
                self.put("rd_last", 0);
            }
        }

        // Capture, as `capture()` above does: a frame pulse is the field's
        // cycle 0, a pixel comes the clock after its quarter-pixel.
        if self.get("vid_frame") == 1 {
            self.frames.push(self.cycle);
            if self.field_start.is_none() && self.frames.len() == 2 {
                self.field_start = Some(self.cycle);
                self.pixels.clear();
            }
        }
        if self.get("vid_valid") == 1
            && let Some(start) = self.field_start
            && self.cycle > start
            && self.frames.len() < 3
        {
            // The resample and gamma add two scan-out stages: with FILTER
            // the pixel reaches the output three clocks after its quarter-
            // pixel, where the nearest filter wrote one. The frame pulse is
            // not pipelined, so the per-pixel offset is just the latency.
            let d = self.cycle - start - 3;
            assert_eq!(d % self.line_cycles % 4, 0, "a pixel off its grid");
            let key = (
                u32::try_from(d / self.line_cycles).expect("line"),
                u32::try_from(d % self.line_cycles / 4).expect("pixel"),
            );
            let colour: [u32; 3] = [
                n64_bench::cast(self.get("vid_r")),
                n64_bench::cast(self.get("vid_g")),
                n64_bench::cast(self.get("vid_b")),
            ];
            assert!(self.pixels.insert(key, colour).is_none(), "two at {key:?}");
        }
    }

    fn write_reg(&mut self, offset: u32, value: u32) {
        self.put("reg_req", 1);
        self.put("reg_we", 1);
        self.put("reg_addr", u64::from(offset >> 2) & 0x3_FFFF);
        self.put("reg_wdata", u64::from(value));
        for _ in 0..20 {
            if self.get("reg_ready") == 1 {
                self.clock();
                self.put("reg_req", 0);
                return;
            }
            self.clock();
        }
        panic!("register write at {offset:#x} not answered");
    }

    fn program(&mut self, m: &FMode) {
        self.write_reg(ORIGIN, m.origin);
        self.write_reg(WIDTH, m.width);
        self.write_reg(BURST, m.vsync << 16 | m.hsync);
        self.write_reg(V_TOTAL, m.v_total);
        self.write_reg(H_TOTAL, m.h_total);
        self.write_reg(H_VIDEO, m.h.0 << 16 | m.h.1);
        self.write_reg(V_VIDEO, m.v.0 << 16 | m.v.1);
        self.write_reg(X_SCALE, m.x_off << 16 | m.x_scale);
        self.write_reg(Y_SCALE, 0x400);
        self.write_reg(CTRL, m.ctrl);
    }
}

/// Stall two bursts of the second row across its deadline. The displayed
/// line must repeat the first row exactly. Neither late burst may shift
/// the third row, even when a burst starts partway through a 16-word block.
#[test]
fn read_ahead_drains_late_bursts_before_the_next_row() {
    use std::collections::VecDeque;

    let design = n64_bench::elaborate_top(
        &n64_bench::package("ip/video/n64_vi"),
        "n64_vi",
        &[
            ("READ_AHEAD", "1".to_owned()),
            ("SS_ENABLE", "1".to_owned()),
        ],
    );
    let mode = FMode {
        origin: 0x20006,
        v: (6, 14),
        v_total: 17,
        ..FMode::base()
    };
    let line = u64::from(mode.h_total) + 1;
    let mut vi = Filt::new(&design, line);
    vi.program(&mode);
    let base = mode.origin / 2;
    let mut reads = VecDeque::new();
    let mut pixels = Vec::new();
    let mut missed = 0;
    let mut waited = 0;
    let mut overlap = false;
    for cycle in 0..20 * line {
        let grant = vi.get("cmd_valid") == 1 && cycle % 3 == 0;
        vi.put("cmd_ready", u64::from(grant));
        vi.put("rd_valid", 0);
        vi.put("rd_last", 0);
        if let Some(&(addr, left)) = reads.front() {
            // Let a few words arrive so the late row is partly filled.
            if addr == base + mode.width + 5 && waited < line {
                waited += 1;
                overlap |= reads.len() == 2;
            } else {
                reads.pop_front();
                vi.put("rd_valid", 1);
                vi.put("rd_data", u64::from(fbword(addr).0));
                vi.put("rd_last", u64::from(left == 1));
                if left > 1 {
                    reads.push_front((addr + 1, left - 1));
                }
            }
        }
        if grant {
            let addr: u32 = n64_bench::cast(vi.get("cmd_addr"));
            let len = n64_bench::cast::<u32>(vi.get("cmd_len")) + 1;
            assert!((addr & 15) + len <= 16);
            reads.push_back((addr, len));
            assert!(reads.len() <= 2);
        }
        vi.sim.step();
        assert_eq!(vi.get("ss_idle"), u64::from(reads.is_empty()));
        missed += vi.get("late");
        if vi.get("vid_valid") == 1 {
            pixels
                .push(["vid_r", "vid_g", "vid_b"].map(|name| n64_bench::cast::<u32>(vi.get(name))));
        }
        if vi.get("vid_frame") == 1 && !pixels.is_empty() {
            break;
        }
    }
    assert!(overlap);
    assert_eq!(missed, 1);
    let width = mode.h.1 - mode.h.0;
    let want: Vec<_> = [0, 0, 2, 3]
        .into_iter()
        .flat_map(|row| {
            (0..width).map(move |x| {
                let c = fbword(base + row * mode.width + x).0;
                [wide5(c >> 11), wide5(c >> 6), wide5(c >> 1)]
            })
        })
        .collect();
    assert_eq!(pixels, want);
}

/// Runs a filter mode and holds the scanned-out field to the reference.
fn hold_mode(mode: &FMode, what: &str) {
    let line = u64::from(mode.h_total) + 1;
    let mut f = Filt::new(design_filter(), line);
    f.program(mode);
    // Run until the second field after the mode has fully come out: the
    // first is skipped (its first row was not asked for a line early).
    let limit = f.cycle + line * (u64::from(mode.v_total) / 2 + 2) * 5;
    while f.frames.len() < 3 {
        assert!(f.cycle < limit, "{what}: only {} frames", f.frames.len());
        f.clock();
    }
    let want = mode.expect();
    assert_eq!(f.pixels.len(), want.len(), "{what}: pixel count");
    for (key, colour) in &want {
        assert_eq!(
            f.pixels.get(key),
            Some(colour),
            "{what}: line {} pixel {}",
            key.0,
            key.1
        );
    }
    assert!(f.get("late") == 0, "{what}: a row was late");
}

/// A whole-pixel X_SCALE (the nearest sample) with the given VI_CTRL.
fn hold_filter(seed_ctrl: u32, what: &str) {
    hold_mode(
        &FMode {
            ctrl: seed_ctrl,
            ..FMode::base()
        },
        what,
    );
}

#[test]
fn the_filter_reworks_the_picture_by_coverage() {
    // De-dither, anti-alias and divot together, then each on its own, so
    // that a tap wrongly enabled or disabled shows.
    hold_filter(2 | 1 << 16 | 1 << 4, "all three taps");
    hold_filter(2 | 1 << 16, "de-dither alone");
    hold_filter(2 | 1 << 4, "divot alone");
    hold_filter(2, "anti-alias alone (AA_MODE 0)");
    // AA_MODE 3 (REPLICATE) with every other tap clear is the unfiltered
    // picture again: the reference then does nothing and the field is the
    // nearest framebuffer pixel.
    hold_filter(2 | 3 << 8, "replicate, no tap");
}

#[test]
fn the_filter_resamples_and_gamma_corrects() {
    // --- Bilinear resample. X_SCALE below a whole pixel upsamples, so every
    // screen pixel carries a non-zero fraction and the blend of two filtered
    // columns is exercised. A wrong weight, a dropped neighbour or a missed
    // clamp fails the affected columns against the reference.
    let aa = 2; // AA_MODE 0: resample on, anti-alias and nothing else
    hold_mode(
        &FMode {
            ctrl: aa,
            x_scale: 0x200, // 0.5: two screen pixels a framebuffer pixel
            ..FMode::base()
        },
        "resample x2 (X_SCALE 0.5)",
    );
    hold_mode(
        &FMode {
            ctrl: aa | 1 << 16 | 1 << 4, // all three taps, then resample
            x_scale: 0x2AB,              // a third-ish, not a power of two
            ..FMode::base()
        },
        "resample odd scale, all taps",
    );
    // AA_MODE 3 (REPLICATE) must keep the nearest pixel even at a fractional
    // scale: resample is off, so the fraction is ignored.
    hold_mode(
        &FMode {
            ctrl: 2 | 3 << 8,
            x_scale: 0x200,
            ..FMode::base()
        },
        "replicate ignores the fraction",
    );

    // --- Gamma. The square-root curve on the output; a skipped gamma leaves
    // the linear value and fails. At a whole-pixel scale so resample is a
    // no-op and the gamma stands alone.
    hold_filter(2 | 1 << 3, "gamma alone");
    // Gamma with its dither: the one-step ordered add before the curve.
    hold_filter(2 | 1 << 3 | 1 << 2, "gamma and gamma-dither");

    // --- Everything at once: all three taps, a fractional resample, and
    // gamma with dither.
    hold_mode(
        &FMode {
            ctrl: 2 | 1 << 16 | 1 << 4 | 1 << 3 | 1 << 2,
            x_scale: 0x2AB,
            ..FMode::base()
        },
        "taps, resample and gamma together",
    );
}
