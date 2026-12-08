//! The executor's RDP (`tests/n64/rdp.rs`), as far as it is built: the DP
//! registers, the decode of every command, fill mode, copy mode with
//! TMEM, and flat primitives in 1-cycle mode.
//!
//! The model is a reading of the n64brew wiki plus a good deal that is
//! recalled and in no document that was read (`[R]` in the model). These
//! tests are of three kinds, and they are not equally good:
//!
//! * **against something measured on a console**: the register rules, by
//!   the sequences n64-systemtest's own RDP tests run (and the ROM itself
//!   runs them in `tests/n64_executor.rs`);
//! * **against a second description**: the command layouts, built here
//!   the way the ROM's assembler builds them; the edge walker, against
//!   the rule the ROM's disabled triangle tests state — disabled by its
//!   authors as "not stable on hardware yet", so a weak witness;
//! * **against the model's own reading**: everything else. Those tests
//!   pin what the model does so that an RTL can be held to it and a
//!   change is seen; they do not show it is what a console does.
//!
//! | Test | What it asserts | What it would not catch |
//! |------|-----------------|-------------------------|
//! | `every_command_has_its_length_and_is_decoded_once` | all 64 command numbers in one list: each runs exactly once, so each length is right, and only SYNC_FULL interrupts | a length wrong in the wiki's table |
//! | `the_setters_set_what_their_fields_say` | every attribute command's fields land in the state, with commands laid out as the ROM's assembler lays them out where it has one | a field both the wiki and this reader have wrong; the ROM's assembler covers only scissor, the two images' common fields, fill and blend colour and the mode word |
//! | `the_registers_do_what_the_rom_measures` | START and END masking, START held while pending, incremental END, the status flags through a run, FREEZE pausing and resuming, a command split over two writes of END | double buffering and FLUSH's exact effect, which the ROM does not test and the model has chosen |
//! | `a_list_runs_from_dmem_and_off_its_end` | XBUS: the list is read from DMEM, wrapping, with CURRENT not wrapped | — |
//! | `fill_mode_writes_the_fill_colour_by_x` | 32-, 16- and 8-bit images: the bytes written, the inclusive lower-right corner, the scissor's inclusive right and exclusive bottom, and that nothing else is touched | the ninth bits being right: they are asserted as the model has them, and nothing witnesses them |
//! | `load_block_load_tile_and_load_tlut_fill_tmem` | where each byte of a load lands in TMEM: the odd line's exchanged halves, a row every `line` words, the palette entry four times, the 32-bit split | the layout being the part's: the wiki gives the exchange and the quadrupling, the rest is recalled |
//! | `copy_mode_copies_texels_to_pixels` | RGBA16 by LOAD_BLOCK and by LOAD_TILE, CI8 through a TLUT, alpha compare, the flipped rectangle, mirror and mask | the part's 64-bit grouping when DsDx is not 4.0; a TMEM layout wrong the same way in load and fetch, which cancels |
//! | `flat_triangles_agree_with_the_rom_s_rule_where_it_is_exact` | the ROM's eleven fixed triangle scenes, every scissor step of them: the model draws exactly the pixels the ROM's rule expects, in the colour and coverage byte it expects | see the test: on these scenes two different inclusion rules agree, which is why they pass |
//! | `slanted_edges_are_where_the_two_rules_part` | 200 triangles with slanted edges: every pixel the model draws has coverage under the ROM's rule, and every pixel wholly inside the triangle is drawn | which rule is the console's on the pixels an edge passes through; counted and printed |
//! | `two_triangles_sharing_an_edge_tile_without_overlap` | 1-cycle, no anti-aliasing: the two halves of a rectangle cut along several diagonals draw every pixel of it once | a fill rule that is consistent and wrong |
//! | `coverage_is_counted_on_the_chequerboard` | a rectangle at quarter-pixel positions with anti-aliasing: the coverage written for edge and corner pixels | the sample pattern being the part's; it is `[R]` |
//! | `the_small_print_of_the_edge_walker` | six rules that no other test noticed when broken: the sticky bit below a quarter pixel, the slope's dropped bit, edges crossed inside a pixel, a line wholly left or right of the scissor, and clamp mode's coverage less one | that any of the six is the part's: all are `[R]`, the last also the ROM's placeholder table |
//! | `the_combiner_computes_and_clamps` | (A − B) · C + D over the register inputs, both cycles' selects, and the wiki's clamp of 256–383 and 384–511 | the rounding, which is `[R]` |
//! | `shade_steps_along_the_edge_and_along_the_line` | a shaded triangle's pixels: the start value, a step a line down the major edge, a step a pixel across, and the nine-bit clamp | anything about an edge that is not on a whole pixel: this one is. That is `tests/n64_rdp_pixel.rs` and, against a console, `tests/n64_rdp_snapper.rs` |
//! | `a_texture_rectangle_samples_its_tile_in_one_cycle_mode` | TEX0 through the combiner for RGBA16, RGBA32, IA8, I4 and CI4 with an IA16 palette: each texel widened as the model widens it, at one texel a pixel and at two | the widening and the clamp being the part's; bilinear filtering, which is not built |
//! | `forced_blending_gives_the_constants_libdragon_s_tests_assert` | P·A + M·B with five-bit factors against two results libdragon's own tests assert on a console: over memory, and towards the fog colour | more than those two settings; they are reached here with a rectangle and the primitive colour where libdragon draws textured and shaded triangles, so it is the blender's arithmetic that is compared and nothing before it |
//! | `what_is_not_built_says_so` | what is still missing — noise, the YUV converter, chroma key, sharpen and detail, an attribute the primitive does not carry, TEX1 past a line's end — is reported in `unimplemented`, and what is built reports nothing | — |
//!
//! The pixel pipeline past flat primitives — attributes on triangles,
//! texture, the 2-cycle blender, depth, dither — is in
//! `tests/n64_rdp_pixel.rs`.

// A test of a pixel model is indices, coordinates and fields of words.
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::cast_lossless,
    clippy::needless_range_loop
)]

mod n64;

use n64::rdp::{self, Edges, Host, Rdp, Tile};

/// RDRAM and DMEM for an RDP on its own.
struct Mem {
    ram: Vec<u8>,
    dmem: Vec<u32>,
}

impl Mem {
    fn new() -> Mem {
        Mem {
            ram: vec![0; 1 << 20],
            dmem: vec![0; 0x400],
        }
    }

    fn word16(&self, addr: u32) -> u16 {
        u16::from(self.ram[addr as usize]) << 8 | u16::from(self.ram[addr as usize + 1])
    }

    fn word32(&self, addr: u32) -> u32 {
        u32::from(self.word16(addr)) << 16 | u32::from(self.word16(addr + 2))
    }
}

impl Host for Mem {
    fn rdram(&self, addr: u32) -> u8 {
        self.ram.get(addr as usize).copied().unwrap_or(0)
    }
    fn set_rdram(&mut self, addr: u32, value: u8) {
        if let Some(b) = self.ram.get_mut(addr as usize) {
            *b = value;
        }
    }
    fn dmem_word(&self, addr: u32) -> u32 {
        self.dmem[(addr >> 2 & 0x3FF) as usize]
    }
}

const LIST: u32 = 0x8_0000;
const FB: u32 = 0x1000;

/// Puts `words` in RDRAM and hands them to the RDP through START and END.
/// Returns whether it interrupted.
fn run(rdp: &mut Rdp, mem: &mut Mem, words: &[u64]) -> bool {
    for (i, w) in words.iter().enumerate() {
        let at = LIST as usize + 8 * i;
        mem.ram[at..at + 8].copy_from_slice(&w.to_be_bytes());
    }
    rdp.write(0, LIST, mem);
    rdp.write(1, LIST + 8 * words.len() as u32, mem)
}

fn op(n: u64) -> u64 {
    n << 56
}

// The layouts of the ROM's assembler `[T: rdp/rdp_assembler.rs]`.
fn set_scissor(l: u64, t: u64, r: u64, b: u64) -> u64 {
    op(0x2D) | l << 44 | t << 32 | r << 12 | b
}
fn fill_rect(l: u64, t: u64, r: u64, b: u64) -> u64 {
    op(0x36) | r << 44 | b << 32 | l << 12 | t
}
fn set_color_image(format: u64, size: u64, width: u64, addr: u32) -> u64 {
    op(0x3F) | format << 53 | size << 51 | (width - 1) << 32 | u64::from(addr)
}
const CYCLE_COPY: u64 = 2 << 52;
const CYCLE_FILL: u64 = 3 << 52;
const NO_DITHER: u64 = 3 << 38 | 3 << 36;
fn other_modes(bits: u64) -> u64 {
    op(0x2F) | bits
}

// Layouts read off the wiki's tables.
fn set_texture_image(size: u64, width: u64, addr: u32) -> u64 {
    op(0x3D) | size << 51 | (width - 1) << 32 | u64::from(addr)
}
fn set_tile(index: u64, format: u64, size: u64, line: u64, tmem: u64, rest: u64) -> u64 {
    op(0x35) | format << 53 | size << 51 | line << 41 | tmem << 32 | index << 24 | rest
}
fn extent(code: u64, index: u64, sl: u64, tl: u64, sh: u64, th: u64) -> u64 {
    op(code) | sl << 44 | tl << 32 | index << 24 | sh << 12 | th
}
fn tex_rect(flip: bool, tile: u64, l: u64, t: u64, r: u64, b: u64, st: [i16; 4]) -> [u64; 2] {
    let w = |v: i16| u64::from(v as u16);
    [
        op(0x24 + u64::from(flip)) | r << 44 | b << 32 | tile << 24 | l << 12 | t,
        w(st[0]) << 48 | w(st[1]) << 32 | w(st[2]) << 16 | w(st[3]),
    ]
}
fn triangle(code: u64, e: &Edges) -> [u64; 4] {
    let y = |v: i32| (v as u64) & 0x3FFF;
    let x = |v: i32, d: i32| (v as u64 & 0x0FFF_FFFF) << 32 | (d as u64 & 0x3FFF_FFFF);
    [
        op(code) | u64::from(e.left_major) << 55 | y(e.yl) << 32 | y(e.ym) << 16 | y(e.yh),
        x(e.xl, e.dxldy),
        x(e.xh, e.dxhdy),
        x(e.xm, e.dxmdy),
    ]
}
/// SET_COMBINE_MODE from the second cycle's selects (RGB A, B, C, D and
/// alpha A, B, C, D) with the first cycle's given too.
fn combine(c0: [u64; 8], c1: [u64; 8]) -> u64 {
    op(0x3C)
        | c0[0] << 52
        | c0[2] << 47
        | c0[4] << 44
        | c0[6] << 41
        | c1[0] << 37
        | c1[2] << 32
        | c0[1] << 28
        | c1[1] << 24
        | c1[4] << 21
        | c1[6] << 18
        | c0[3] << 15
        | c0[5] << 12
        | c0[7] << 9
        | c1[3] << 6
        | c1[5] << 3
        | c1[7]
}
/// The combiner giving the primitive colour: (0 − 0) · 0 + PRIM.
const PRIM_ONLY: [u64; 8] = [8, 8, 16, 3, 7, 7, 7, 3];

#[test]
fn every_command_has_its_length_and_is_decoded_once() {
    // Each command is followed by as many words as its length says, and
    // every such word is a SYNC_FULL: a length too short runs one.
    let mut words = Vec::new();
    let mut expected_words = 0;
    for n in 0..64u64 {
        if n == 0x29 {
            continue;
        }
        let first = op(n);
        let len = rdp::command_words(first);
        let want = match n {
            0x08 => 4,
            0x09 => 6,
            0x0A | 0x0C => 12,
            0x0B | 0x0D => 14,
            0x0E => 20,
            0x0F => 22,
            0x24 | 0x25 => 2,
            _ => 1,
        };
        assert_eq!(len, want, "command {n:#04x}");
        words.push(first);
        words.extend(std::iter::repeat_n(op(0x29), len - 1));
        expected_words += len;
    }
    assert_eq!(words.len(), expected_words);
    let (mut rdp, mut mem) = (Rdp::new(), Mem::new());
    // A scissor of nothing, so that the primitives among them draw nothing.
    assert!(
        !run(&mut rdp, &mut mem, &words),
        "no SYNC_FULL was in the list"
    );
    for n in 0..64 {
        assert_eq!(rdp.executed[n], u32::from(n != 0x29), "command {n:#04x}");
    }
    assert_eq!(rdp.read(2), rdp.read(1), "CURRENT is END");
    assert!(run(&mut rdp, &mut mem, &[op(0x29)]), "SYNC_FULL interrupts");
    assert!(mem.ram[..LIST as usize].iter().all(|&b| b == 0));
}

#[test]
fn the_setters_set_what_their_fields_say() {
    let (mut rdp, mut mem) = (Rdp::new(), Mem::new());
    let list = [
        set_scissor(0x123, 0x456, 0x789, 0xABC) | 3 << 24,
        set_color_image(0, 2, 320, 0x12_3458),
        set_texture_image(3, 1024, 0xAB_CDE0),
        op(0x3E) | 0x65_4320,
        other_modes(CYCLE_COPY | 1 << 47 | 0x4321),
        op(0x37) | 0xDEAD_BEEF,
        op(0x38) | 0x0102_0304,
        op(0x39) | 0x1112_1314,
        op(0x3A) | 0x1F << 40 | 0x80 << 32 | 0x2122_2324,
        op(0x3B) | 0x3132_3334,
        op(0x2E) | 0x7FFF << 16 | 0x0100,
        // Key: widths 4.8, then centre and scale a channel.
        op(0x2A) | 0x345 << 44 | 0x678 << 32 | 0xA1 << 24 | 0xA2 << 16 | 0xB1 << 8 | 0xB2,
        op(0x2B) | 0x9AB << 16 | 0xC1 << 8 | 0xC2,
        // K0 to K5, nine bits each, from bit 53 down.
        op(0x2C) | 0x101 << 45 | 0x102 << 36 | 0x103 << 27 | 0x104 << 18 | 0x105 << 9 | 0x106,
        set_tile(
            5,
            2,
            1,
            0x155,
            0x0AA,
            0x9 << 20 | 1 << 19 | 0xC << 14 | 0xB << 10 | 1 << 8 | 0x7 << 4 | 0x3,
        ),
        extent(0x32, 5, 0x004, 0x008, 0x0FC, 0x07C),
        op(0x3C) | 0x00AB_CDEF_0123_4567,
    ];
    run(&mut rdp, &mut mem, &list);
    assert_eq!(rdp.scissor, [0x123, 0x456, 0x789, 0xABC]);
    assert!(rdp.scissor_field && rdp.scissor_odd);
    assert_eq!(
        (rdp.color_image.format, rdp.color_image.size),
        (0, 2),
        "colour image"
    );
    assert_eq!(
        (rdp.color_image.width, rdp.color_image.addr),
        (320, 0x12_3458)
    );
    assert_eq!(rdp.texture_image.size, 3);
    assert_eq!(
        (rdp.texture_image.width, rdp.texture_image.addr),
        (1024, 0xAB_CDE0)
    );
    assert_eq!(rdp.z_image, 0x65_4320);
    assert_eq!(rdp.other_modes, CYCLE_COPY | 1 << 47 | 0x4321);
    assert_eq!(rdp.cycle_type(), 2);
    assert_eq!(rdp.fill, 0xDEAD_BEEF);
    assert_eq!(rdp.fog, [1, 2, 3, 4]);
    assert_eq!(rdp.blend, [0x11, 0x12, 0x13, 0x14]);
    assert_eq!(rdp.prim, [0x21, 0x22, 0x23, 0x24]);
    assert_eq!((rdp.prim_min_level, rdp.prim_lod_frac), (0x1F, 0x80));
    assert_eq!(rdp.env, [0x31, 0x32, 0x33, 0x34]);
    assert_eq!((rdp.prim_z, rdp.prim_dz), (0x7FFF, 0x0100));
    assert_eq!(rdp.key_width, [0x9AB, 0x345, 0x678]);
    assert_eq!(rdp.key_center, [0xC1, 0xA1, 0xB1]);
    assert_eq!(rdp.key_scale, [0xC2, 0xA2, 0xB2]);
    assert_eq!(rdp.convert, [0x101, 0x102, 0x103, 0x104, 0x105, 0x106]);
    assert_eq!(
        rdp.tiles[5],
        Tile {
            format: 2,
            size: 1,
            line: 0x155,
            tmem: 0x0AA,
            palette: 9,
            clamp_t: true,
            mirror_t: false,
            mask_t: 0xC,
            shift_t: 0xB,
            clamp_s: false,
            mirror_s: true,
            mask_s: 7,
            shift_s: 3,
            sl: 0x004,
            tl: 0x008,
            sh: 0x0FC,
            th: 0x07C,
        }
    );
    assert_eq!(rdp.combine, 0x00AB_CDEF_0123_4567);
    assert!(
        rdp.tiles
            .iter()
            .enumerate()
            .all(|(i, t)| i == 5 || *t == Tile::default())
    );
    assert!(rdp.unimplemented.is_empty());
}

#[test]
fn the_registers_do_what_the_rom_measures() {
    let (mut rdp, mut mem) = (Rdp::new(), Mem::new());
    assert_eq!(rdp.read(3), rdp::STATUS_CBUF_READY);

    // "RDP START & END REG (masking)", frozen.
    rdp.write(3, 8, &mut mem);
    assert_ne!(rdp.read(3) & rdp::STATUS_FREEZE, 0);
    for v in [0xFFF, 0xFF_FFFF, 0x12FF_FFFF, 0x1280_0000, 0xFFFF_FFFF, 0] {
        rdp.write(0, v, &mut mem);
        rdp.write(1, v, &mut mem);
        for reg in 0..3 {
            assert_eq!(
                rdp.read(reg),
                v & 0x00FF_FFF8,
                "register {reg} after {v:#x}"
            );
        }
    }

    // "start-valid": a second START is ignored, END clears the flag.
    let before = rdp.read(2);
    rdp.write(0, 0x1238, &mut mem);
    assert_ne!(rdp.read(3) & rdp::STATUS_START_PENDING, 0);
    rdp.write(0, 0x12_3450, &mut mem);
    assert_eq!(rdp.read(0), 0x1238);
    assert_eq!(rdp.read(2), before, "START does not move CURRENT");
    rdp.write(1, 0x1238, &mut mem);
    assert_eq!(
        rdp.read(3) & (rdp::STATUS_START_PENDING | rdp::STATUS_END_PENDING),
        0
    );
    assert_eq!(rdp.read(2), 0x1238);
    rdp.write(3, 4, &mut mem);
    assert_eq!(rdp.read(3) & rdp::STATUS_FREEZE, 0);

    // "Flags during a run": a fill, a SYNC_PIPE and two SYNC_FULLs, END
    // moved along a step at a time.
    let list = [
        set_color_image(0, 2, 8, FB),
        set_scissor(0, 0, 7 << 2, 7 << 2),
        other_modes(CYCLE_FILL),
        op(0x37) | 0x003F_003F,
        fill_rect(0, 0, 7 << 2, 7 << 2),
        op(0x27),
        op(0x29),
        op(0x29),
    ];
    for (i, w) in list.iter().enumerate() {
        let at = LIST as usize + 8 * i;
        mem.ram[at..at + 8].copy_from_slice(&w.to_be_bytes());
    }
    let busy = rdp::STATUS_CBUF_READY | rdp::STATUS_PIPE_BUSY | rdp::STATUS_GCLK;
    let end = LIST + 8 * list.len() as u32;
    rdp.write(0, LIST, &mut mem);
    assert!(!rdp.write(1, LIST, &mut mem));
    assert_eq!((rdp.read(0), rdp.read(2)), (LIST, LIST));
    assert_eq!(rdp.read(3), busy, "a transfer of nothing has still started");
    assert!(!rdp.write(1, LIST + 8, &mut mem));
    assert_eq!((rdp.read(0), rdp.read(3)), (LIST, busy));
    assert!(!rdp.write(1, end - 16, &mut mem));
    assert_eq!(rdp.read(3), busy);
    assert_eq!(mem.word16(FB), 0x003F, "the rectangle is drawn");
    assert!(rdp.write(1, end - 8, &mut mem), "the first SYNC_FULL");
    assert_eq!(rdp.read(3), rdp::STATUS_CBUF_READY);
    assert!(rdp.write(1, end, &mut mem), "the second");
    assert_eq!(rdp.read(3), rdp::STATUS_CBUF_READY);
    assert_eq!((rdp.read(0), rdp.read(2)), (LIST, end));

    // Beyond the ROM. Frozen, nothing runs and CURRENT is START; thawed,
    // it runs. This is the wiki's FREEZE, and the model's reading of it.
    mem.ram[FB as usize..FB as usize + 128].fill(0);
    rdp.write(3, 8, &mut mem);
    rdp.write(0, LIST, &mut mem);
    assert!(!rdp.write(1, end - 8, &mut mem));
    assert_eq!(rdp.read(2), LIST);
    assert_eq!(mem.word16(FB), 0);
    assert!(
        rdp.write(3, 4, &mut mem),
        "thawing runs the list to its SYNC_FULL"
    );
    assert_eq!(rdp.read(2), end - 8);
    assert_eq!(mem.word16(FB), 0x003F);

    // A two-word command handed over a word at a time runs when whole.
    let rect = tex_rect(false, 0, 0, 0, 0, 0, [0; 4]);
    let two = [rect[0], rect[1]];
    for (i, w) in two.iter().enumerate() {
        let at = LIST as usize + 8 * i;
        mem.ram[at..at + 8].copy_from_slice(&w.to_be_bytes());
    }
    let ran = rdp.executed[0x24];
    rdp.write(0, LIST, &mut mem);
    rdp.write(1, LIST + 8, &mut mem);
    assert_eq!(rdp.executed[0x24], ran, "half a command is not run");
    rdp.write(1, LIST + 16, &mut mem);
    assert_eq!(rdp.executed[0x24], ran + 1);
}

#[test]
fn a_list_runs_from_dmem_and_off_its_end() {
    let list = [
        set_color_image(0, 2, 8, FB),
        set_scissor(0, 0, 7 << 2, 7 << 2),
        other_modes(CYCLE_FILL),
        op(0x37) | 0x07C1_07C1,
        fill_rect(0, 0, 7 << 2, 7 << 2),
        op(0x27),
        op(0x29),
    ];
    let len = 8 * list.len() as u32;
    // From the start, ending at the end, and running off the end.
    for start in [0, 0x1000 - len, 0xFF0] {
        let (mut rdp, mut mem) = (Rdp::new(), Mem::new());
        for (i, w) in list.iter().enumerate() {
            let at = ((start as usize + 8 * i) & 0xFFF) / 4;
            mem.dmem[at] = (w >> 32) as u32;
            mem.dmem[at + 1] = *w as u32;
        }
        rdp.write(3, 2, &mut mem);
        rdp.write(0, start, &mut mem);
        assert!(rdp.write(1, start + len, &mut mem), "from {start:#x}");
        assert_eq!(rdp.read(3), rdp::STATUS_CBUF_READY | rdp::STATUS_XBUS);
        assert_eq!(rdp.read(2), start + len, "CURRENT is not wrapped");
        assert_eq!(
            mem.word16(FB),
            0x07C1,
            "from {start:#x}: {:?}",
            rdp.executed
        );
        // The rectangle and the scissor both end at 7.0: the rectangle
        // includes its last line in fill mode and the scissor does not.
        assert_eq!(mem.word16(FB + 2 * 55), 0x07C1);
        assert_eq!(
            mem.word16(FB + 2 * 56),
            0,
            "the scissor's bottom is excluded"
        );
    }
}

/// Every byte of `mem` from `FB` for `len` bytes that is not `zero`, as
/// (offset, value).
fn written(mem: &Mem, len: usize) -> Vec<(usize, u8)> {
    (0..len)
        .filter(|&i| mem.ram[FB as usize + i] != 0)
        .map(|i| (i, mem.ram[FB as usize + i]))
        .collect()
}

#[test]
fn fill_mode_writes_the_fill_colour_by_x() {
    // 16 bits: the upper half on even pixels, the lower on odd.
    let (mut rdp, mut mem) = (Rdp::new(), Mem::new());
    run(
        &mut rdp,
        &mut mem,
        &[
            set_color_image(0, 2, 16, FB),
            set_scissor(0, 0, 16 << 2, 16 << 2),
            other_modes(CYCLE_FILL),
            op(0x37) | 0x1235_ABCE,
            // (2, 1) to (5.75, 3.5): the fractions are ignored and the
            // lower-right pixel is included.
            fill_rect(2 << 2, 1 << 2, (5 << 2) | 3, (3 << 2) | 2),
        ],
    );
    for y in 0..16u32 {
        for x in 0..16u32 {
            let inside = (2..=5).contains(&x) && (1..=3).contains(&y);
            let want = match (inside, x & 1) {
                (false, _) => 0,
                (true, 0) => 0x1235,
                (true, _) => 0xABCE,
            };
            let at = FB + 2 * (16 * y + x);
            assert_eq!(mem.word16(at), want, "pixel ({x}, {y})");
            // The ninth bits, as the model has them: the word's lowest bit.
            let ninth = inside && want & 1 != 0;
            assert_eq!((rdp.ninth(at), rdp.ninth(at + 1)), (ninth, ninth));
        }
    }

    // The scissor: its right edge is included and its bottom is not.
    let (mut rdp, mut mem) = (Rdp::new(), Mem::new());
    run(
        &mut rdp,
        &mut mem,
        &[
            set_color_image(0, 2, 16, FB),
            set_scissor(3 << 2, 2 << 2, 6 << 2, 5 << 2),
            other_modes(CYCLE_FILL),
            op(0x37) | 0xFFFF_FFFF,
            fill_rect(0, 0, 15 << 2, 15 << 2),
        ],
    );
    for y in 0..16u32 {
        for x in 0..16u32 {
            let inside = (3..=6).contains(&x) && (2..5).contains(&y);
            let got = mem.word16(FB + 2 * (16 * y + x));
            assert_eq!(got != 0, inside, "pixel ({x}, {y}) under the scissor");
        }
    }

    // 32 bits: the whole word. 8 bits: a byte of it by X modulo four.
    let (mut rdp, mut mem) = (Rdp::new(), Mem::new());
    run(
        &mut rdp,
        &mut mem,
        &[
            set_color_image(0, 3, 8, FB),
            set_scissor(0, 0, 8 << 2, 8 << 2),
            other_modes(CYCLE_FILL),
            op(0x37) | 0x1122_3344,
            fill_rect(1 << 2, 1 << 2, 2 << 2, 1 << 2),
        ],
    );
    assert_eq!(mem.word32(FB + 4 * 9), 0x1122_3344);
    assert_eq!(mem.word32(FB + 4 * 10), 0x1122_3344);
    assert_eq!(written(&mem, 4 * 64).len(), 8, "two pixels and no more");

    let (mut rdp, mut mem) = (Rdp::new(), Mem::new());
    run(
        &mut rdp,
        &mut mem,
        &[
            set_color_image(4, 1, 8, FB),
            set_scissor(0, 0, 8 << 2, 8 << 2),
            other_modes(CYCLE_FILL),
            op(0x37) | 0x1122_3344,
            fill_rect(1 << 2, 0, 6 << 2, 0),
        ],
    );
    assert_eq!(
        mem.ram[FB as usize..FB as usize + 8],
        [0, 0x22, 0x33, 0x44, 0x11, 0x22, 0x33, 0]
    );
    assert!(rdp.unimplemented.is_empty());
}

/// A texture of `n` 16-bit texels at `addr`, texel `i` being `f(i)`.
fn put16(mem: &mut Mem, addr: u32, n: u32, f: impl Fn(u32) -> u16) {
    for i in 0..n {
        let at = (addr + 2 * i) as usize;
        mem.ram[at..at + 2].copy_from_slice(&f(i).to_be_bytes());
    }
}

const TEX: u32 = 0x4_0000;

#[test]
fn load_block_load_tile_and_load_tlut_fill_tmem() {
    // LOAD_BLOCK: 16 bytes a line (DxT of half a line a word), so words
    // 0 and 1 are line 0, words 2 and 3 line 1 with their halves
    // exchanged.
    let (mut rdp, mut mem) = (Rdp::new(), Mem::new());
    for i in 0..64 {
        mem.ram[TEX as usize + i] = i as u8 + 1;
    }
    run(
        &mut rdp,
        &mut mem,
        &[
            set_texture_image(2, 8, TEX),
            set_tile(7, 0, 2, 0, 0x10, 0),
            extent(0x33, 7, 0, 0, 31, 0x400),
        ],
    );
    for w in 0..8usize {
        for b in 0..8usize {
            let odd = (w / 2) & 1 != 0;
            let at = 0x80 + w * 8 + if odd { b ^ 4 } else { b };
            assert_eq!(rdp.tmem[at], (w * 8 + b + 1) as u8, "word {w} byte {b}");
        }
    }
    assert!(rdp.tmem[..0x80].iter().all(|&b| b == 0));
    assert!(rdp.tmem[0xC0..].iter().all(|&b| b == 0));
    assert_eq!(
        (rdp.tiles[7].sh, rdp.tiles[7].th),
        (31, 0x400),
        "the load sets the size"
    );

    // More than 2048 texels load nothing.
    let (mut rdp, mut mem) = (Rdp::new(), Mem::new());
    mem.ram[TEX as usize..TEX as usize + 8192].fill(0xFF);
    run(
        &mut rdp,
        &mut mem,
        &[
            set_texture_image(2, 8, TEX),
            set_tile(7, 0, 2, 0, 0, 0),
            extent(0x33, 7, 0, 0, 2048, 0),
        ],
    );
    assert!(rdp.tmem.iter().all(|&b| b == 0));

    // LOAD_TILE: texels (2, 1) to (6, 3) of an image 10 wide, 8 bits:
    // five bytes a row, a row to each `line` = 2 words, row 1 exchanged.
    let (mut rdp, mut mem) = (Rdp::new(), Mem::new());
    for i in 0..80 {
        mem.ram[TEX as usize + i] = i as u8 + 100;
    }
    run(
        &mut rdp,
        &mut mem,
        &[
            set_texture_image(1, 10, TEX),
            set_tile(1, 4, 1, 2, 4, 0),
            extent(0x34, 1, 2 << 2, 1 << 2, 6 << 2, 3 << 2),
        ],
    );
    for row in 0..3usize {
        for s in 0..5usize {
            let at = (4 + 2 * row) * 8 + if row & 1 != 0 { s ^ 4 } else { s };
            let want = ((1 + row) * 10 + 2 + s) as u8 + 100;
            assert_eq!(rdp.tmem[at], want, "row {row} texel {s}");
        }
    }

    // LOAD_TLUT: entries 3 to 5, each four times.
    let (mut rdp, mut mem) = (Rdp::new(), Mem::new());
    put16(&mut mem, TEX, 16, |i| 0x1000 + i as u16);
    run(
        &mut rdp,
        &mut mem,
        &[
            set_texture_image(2, 16, TEX),
            set_tile(2, 2, 0, 0, 0x100, 0),
            extent(0x30, 2, 3 << 2, 0, 5 << 2, 0),
        ],
    );
    for n in 0..3usize {
        for copy in 0..4usize {
            let at = 0x800 + 8 * n + 2 * copy;
            assert_eq!(
                (rdp.tmem[at], rdp.tmem[at + 1]),
                (0x10, 3 + n as u8),
                "entry {n} copy {copy}"
            );
        }
    }
    assert_eq!(rdp.tmem[0x800 + 24], 0);

    // 32 bits: red and green low, blue and alpha high, the same place.
    let (mut rdp, mut mem) = (Rdp::new(), Mem::new());
    for i in 0..16 {
        mem.ram[TEX as usize + i] = 0xA0 + i as u8;
    }
    run(
        &mut rdp,
        &mut mem,
        &[
            set_texture_image(3, 4, TEX),
            set_tile(7, 0, 3, 0, 8, 0),
            extent(0x33, 7, 0, 0, 3, 0),
        ],
    );
    for texel in 0..4usize {
        let lo = 8 * 4 + 2 * texel;
        let got = [
            rdp.tmem[lo],
            rdp.tmem[lo + 1],
            rdp.tmem[lo | 0x800],
            rdp.tmem[(lo + 1) | 0x800],
        ];
        let b = 0xA0 + 4 * texel as u8;
        assert_eq!(got, [b, b + 1, b + 2, b + 3], "texel {texel}");
    }
}

#[test]
fn copy_mode_copies_texels_to_pixels() {
    let texel = |i: u32| (0x0800 + 0x0101 * (i & 0xFF)) as u16 | 1;
    // An 8 × 4 RGBA16 texture by LOAD_BLOCK, copied to (4, 2) of a
    // 16-wide image, one texel a pixel: DsDx is 4.0 in copy mode.
    let setup = |load: u64, line: u64| {
        vec![
            set_color_image(0, 2, 16, FB),
            set_scissor(0, 0, 15 << 2, 16 << 2),
            set_texture_image(2, 8, TEX),
            set_tile(7, 0, 2, line, 0, 0),
            load,
            set_tile(0, 0, 2, 2, 0, 0),
            extent(0x32, 0, 0, 0, 7 << 2, 3 << 2),
            other_modes(CYCLE_COPY),
        ]
    };
    let rect = tex_rect(
        false,
        0,
        4 << 2,
        2 << 2,
        11 << 2,
        5 << 2,
        [0, 0, 4 << 10, 1 << 10],
    );
    // DxT for 8 texels of 16 bits a line: 2 words, so 0x400 a word.
    let by_block = extent(0x33, 7, 0, 0, 31, 0x400);
    let by_tile = extent(0x34, 7, 0, 0, 7 << 2, 3 << 2);
    for (name, load, line) in [("LOAD_BLOCK", by_block, 0), ("LOAD_TILE", by_tile, 2)] {
        let (mut rdp, mut mem) = (Rdp::new(), Mem::new());
        put16(&mut mem, TEX, 32, texel);
        let mut list = setup(load, line);
        list.extend(rect);
        run(&mut rdp, &mut mem, &list);
        for y in 0..16u32 {
            for x in 0..16u32 {
                let inside = (4..=11).contains(&x) && (2..=5).contains(&y);
                let want = if inside {
                    texel((y - 2) * 8 + x - 4)
                } else {
                    0
                };
                assert_eq!(
                    mem.word16(FB + 2 * (16 * y + x)),
                    want,
                    "{name}: pixel ({x}, {y})"
                );
            }
        }
        assert!(
            rdp.unimplemented.is_empty(),
            "{name}: {:?}",
            rdp.unimplemented
        );
    }

    // Alpha compare: on a 16-bit image a texel is written when its
    // lowest bit is set.
    let (mut rdp, mut mem) = (Rdp::new(), Mem::new());
    put16(&mut mem, TEX, 32, |i| 0x8000 | (i & 1) as u16);
    let mut list = setup(by_block, 0);
    list.pop();
    list.push(other_modes(CYCLE_COPY | 1));
    list.extend(rect);
    run(&mut rdp, &mut mem, &list);
    for x in 4..12u32 {
        let want = if x & 1 != 0 { 0x8001 } else { 0 };
        assert_eq!(mem.word16(FB + 2 * (16 * 2 + x)), want, "pixel {x}");
    }

    // Flipped: S follows Y and T follows X, so the picture is transposed.
    let (mut rdp, mut mem) = (Rdp::new(), Mem::new());
    put16(&mut mem, TEX, 32, texel);
    let mut list = setup(by_block, 0);
    list.extend(tex_rect(
        true,
        0,
        0,
        0,
        3 << 2,
        7 << 2,
        [0, 0, 1 << 10, 4 << 10],
    ));
    run(&mut rdp, &mut mem, &list);
    for y in 0..8u32 {
        for x in 0..4u32 {
            assert_eq!(
                mem.word16(FB + 2 * (16 * y + x)),
                texel(x * 8 + y),
                "flipped ({x}, {y})"
            );
        }
    }

    // Mirror and mask on S: three bits kept, mirrored on the fourth, so
    // sixteen pixels read texels 0 to 7 and then 7 to 0.
    let (mut rdp, mut mem) = (Rdp::new(), Mem::new());
    put16(&mut mem, TEX, 32, texel);
    let mut list = setup(by_block, 0);
    list[5] = set_tile(0, 0, 2, 2, 0, 1 << 8 | 3 << 4);
    list.extend(tex_rect(
        false,
        0,
        0,
        0,
        15 << 2,
        0,
        [0, 0, 4 << 10, 1 << 10],
    ));
    run(&mut rdp, &mut mem, &list);
    for x in 0..16u32 {
        let s = if x < 8 { x } else { 15 - x };
        assert_eq!(mem.word16(FB + 2 * x), texel(s), "mirrored pixel {x}");
    }

    // CI8 through a TLUT of 256 entries in the upper half of TMEM.
    let (mut rdp, mut mem) = (Rdp::new(), Mem::new());
    let palette = |i: u32| (0xF000 ^ (i * 0x0123)) as u16;
    put16(&mut mem, TEX, 256, palette);
    let indices: Vec<u8> = (0..32).map(|i| (i * 37 + 5) as u8).collect();
    mem.ram[TEX as usize + 0x1000..TEX as usize + 0x1020].copy_from_slice(&indices);
    run(
        &mut rdp,
        &mut mem,
        &[
            set_color_image(0, 2, 16, FB),
            set_scissor(0, 0, 15 << 2, 16 << 2),
            set_texture_image(2, 256, TEX),
            set_tile(7, 2, 0, 0, 0x100, 0),
            extent(0x30, 7, 0, 0, 255 << 2, 0),
            set_texture_image(1, 8, TEX + 0x1000),
            set_tile(7, 2, 1, 0, 0, 0),
            extent(0x33, 7, 0, 0, 31, 0x800),
            set_tile(0, 2, 1, 1, 0, 0),
            extent(0x32, 0, 0, 0, 7 << 2, 3 << 2),
            other_modes(CYCLE_COPY | 1 << 47),
        ],
    );
    let rect = tex_rect(false, 0, 0, 0, 7 << 2, 3 << 2, [0, 0, 4 << 10, 1 << 10]);
    run(&mut rdp, &mut mem, &rect);
    for y in 0..4u32 {
        for x in 0..8u32 {
            let want = palette(u32::from(indices[(8 * y + x) as usize]));
            assert_eq!(mem.word16(FB + 2 * (16 * y + x)), want, "CI8 ({x}, {y})");
        }
    }
    assert!(rdp.unimplemented.is_empty(), "{:?}", rdp.unimplemented);
}

// ---------------------------------------------------------------------------
// Triangles
// ---------------------------------------------------------------------------

/// An 8 × 8 RGBA32 image cleared and one flat triangle in 1-cycle mode,
/// the way n64-systemtest's `render_on_rdp` sets it up `[T:
/// tests/rdp/filled_triangle.rs]`: the blender's first input is the blend
/// colour, nothing blends, coverage is written full ("zap"). `modes` is
/// added to the mode word.
fn draw_triangle(e: &Edges, scissor: [u64; 4], modes: u64) -> (Rdp, Mem) {
    let (mut rdp, mut mem) = (Rdp::new(), Mem::new());
    run(
        &mut rdp,
        &mut mem,
        &[
            set_color_image(0, 3, 8, FB),
            set_scissor(scissor[0], scissor[1], scissor[2], scissor[3]),
            other_modes(2 << 30 | 3 << 18 | 1 << 22 | 2 << 8 | modes),
            op(0x39) | 0xFF00_00FF,
        ],
    );
    run(&mut rdp, &mut mem, &triangle(0x08, e));
    (rdp, mem)
}

/// The rule n64-systemtest's `render_on_cpu` states, written out again:
/// how many of a pixel's sixteen quarter-positions a triangle covers.
///
/// Both edges start at YH itself and move a quarter of their slope a
/// subline; the minor edge is XM until YM and XL from there. On each
/// subline the quarter positions from floor(4·left) to just below 4·right
/// count. The scissor drops a line that begins above its top and a pixel
/// that begins left of its left, and cuts at its right and bottom to the
/// quarter.
///
/// **The ROM's authors disabled the tests that use this**, "as they are
/// not stable on hardware yet". It is a second description of the edge
/// walk by people with a console, not a measurement.
fn rom_rule(e: &Edges, scissor: [u64; 4]) -> [[u8; 8]; 8] {
    let [left, top, right, bottom] = scissor.map(|v| v as i64);
    let mut count = [[0u8; 8]; 8];
    let mut y = i64::from(e.yh);
    let mut major = i64::from(e.xh) << 2;
    for (until, start, slope) in [(e.ym, e.xm, e.dxmdy), (e.yl, e.xl, e.dxldy)] {
        let mut minor = i64::from(start) << 2;
        while y < i64::from(until) {
            if (y >> 2) >= ((top + 3) >> 2) {
                if y >= bottom {
                    break;
                }
                let (l, r) = if e.left_major {
                    (major, minor)
                } else {
                    (minor, major)
                };
                if r >= l {
                    for q in (l >> 16)..=((r - 8) >> 16) {
                        if (q >> 2) < ((left + 3) >> 2) {
                            continue;
                        }
                        if q >= right {
                            break;
                        }
                        if (0..32).contains(&y) && (0..32).contains(&q) {
                            count[(y >> 2) as usize][(q >> 2) as usize] += 1;
                        }
                    }
                }
            }
            y += 1;
            major += i64::from(e.dxhdy);
            minor += i64::from(slope);
        }
    }
    count
}

/// Which of the 64 pixels the model drew, and that each one drawn is the
/// blend colour with full coverage in the alpha byte's top three bits.
fn drawn(mem: &Mem) -> [[bool; 8]; 8] {
    let mut out = [[false; 8]; 8];
    for y in 0..8 {
        for x in 0..8 {
            let v = mem.word32(FB + 4 * (8 * y + x) as u32);
            assert!(v == 0 || v == 0xFF00_00E0, "pixel ({x}, {y}) is {v:#010x}");
            out[y][x] = v != 0;
        }
    }
    out
}

fn tri(left_major: bool, y: [i32; 3], x: [i32; 3], d: [i32; 3]) -> Edges {
    Edges {
        left_major,
        yl: y[0] << 2,
        ym: y[1] << 2,
        yh: y[2] << 2,
        xl: x[0] << 16,
        xm: x[1] << 16,
        xh: x[2] << 16,
        dxldy: d[0] << 16,
        dxmdy: d[1] << 16,
        dxhdy: d[2] << 16,
    }
}

/// The ROM's eleven fixed scenes — every one but its random one — with
/// every scissor step its tests take: 1 + 1 + 1 + 12 + 12 + 32 + 32 + 1 +
/// 1 = 93 pictures. On all of them the model draws exactly the pixels the
/// ROM's rule gives any coverage to.
///
/// **Why that is weaker than it sounds.** The model draws a pixel, with
/// anti-aliasing off, when the pixel's own corner sample is covered; the
/// ROM's rule draws it when any quarter-position is. The scenes have
/// whole-pixel vertices and slopes of 0 and −1 on a right edge, and on
/// those the two rules pick the same pixels — the test would pass with
/// either. What it does hold: which side of each edge is inside, the
/// change from XM to XL at YM, the scissor's four inclusions at quarter
/// steps, negative Y and X, the crossed-edges case that draws nothing,
/// and the pixel as written — colour, and coverage in the alpha byte's
/// top three bits. `slanted_edges_are_where_the_two_rules_part` is about
/// the rest.
#[test]
fn flat_triangles_agree_with_the_rom_s_rule_where_it_is_exact() {
    let full = [0, 0, 8 << 2, 8 << 2];
    let flat_top = tri(true, [5, 1, 1], [5, 5, 1], [-1, 0, 0]);
    let mut scenes: Vec<(String, Edges, [u64; 4])> = vec![
        (
            "degenerate as rectangle".into(),
            tri(true, [5, 3, 1], [3, 5, 1], [0, 0, 0]),
            full,
        ),
        ("right major with flat top".into(), flat_top, full),
        (
            "right major".into(),
            tri(true, [5, 1, 1], [4, 4, 6], [0, -1, 0]),
            full,
        ),
        (
            "with negative Y".into(),
            tri(true, [5, 3, -2], [3, 5, 1], [0, 0, 0]),
            full,
        ),
        (
            "negative X".into(),
            tri(false, [7, 7, 2], [-1, -1, 4], [0, 1, 0]),
            full,
        ),
    ];
    for v in 0..12 {
        scenes.push((format!("scissor left {v}"), flat_top, [v, 0, 32, 32]));
        let from_top = tri(true, [5, 0, 0], [5, 5, 1], [-1, 0, 0]);
        scenes.push((format!("scissor top {v}"), from_top, [0, v, 32, 32]));
    }
    for v in 0..32 {
        scenes.push((format!("scissor right {v}"), flat_top, [0, 0, v, 32]));
        scenes.push((format!("scissor bottom {v}"), flat_top, [0, 0, 32, v]));
    }
    assert_eq!(scenes.len(), 93);
    let mut pixels = 0;
    for (name, e, scissor) in &scenes {
        let (rdp, mem) = draw_triangle(e, *scissor, 0);
        let got = drawn(&mem);
        let want = rom_rule(e, *scissor).map(|row| row.map(|n| n != 0));
        assert_eq!(got, want, "{name}");
        pixels += got.iter().flatten().filter(|&&p| p).count();
        // The ROM leaves the dither select at zero, and dither is not
        // built: on a colour of 0 and 255 it would change nothing `[R]`.
        assert!(rdp.unimplemented.iter().all(|&l| l == "dither"), "{name}");
    }
    assert!(pixels > 500, "the scenes draw something: {pixels} pixels");
    let (_, mem) = draw_triangle(&scenes[2].1, full, 0);
    assert!(written(&mem, 256).is_empty(), "crossed edges draw nothing");
}

/// A generator of this file's own; the ROM's random scene uses a crate's.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u32) -> i32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 32) as u32 % n) as i32
    }
}

/// Triangles with real slopes, where the model's rule and the ROM's can
/// differ. Asserted, for 200 of them built from three random vertices
/// with exact slopes: the model never draws a pixel the ROM's rule gives
/// no coverage, and always draws a pixel whose whole square is inside
/// the triangle — geometry, worked out here from the vertices, which
/// any rule must satisfy.
///
/// **Not asserted, because nothing here can say which is right:** the
/// pixels an edge passes through. How many of those the ROM's rule
/// covers and the model leaves undrawn is printed. Two things differ
/// there — the model's left edge excludes a quarter-position the edge is
/// past where the ROM's rule includes the one the edge is in, and the
/// model wants the pixel's corner sample where the ROM's rule wants any.
/// The ROM's rule as written draws the pixels along a shared edge from
/// both sides, which `two_triangles_sharing_an_edge_tile_without_overlap`
/// shows the model does not; that is an argument for the model's reading
/// and not a measurement.
#[test]
fn slanted_edges_are_where_the_two_rules_part() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let full = [0, 0, 8 << 2, 8 << 2];
    let (mut made, mut differ, mut between) = (0, 0, 0);
    while made < 200 {
        // Three vertices on whole pixels, sorted by Y, distinct in Y.
        let mut v: Vec<(i32, i32)> = (0..3).map(|_| (rng.below(9), rng.below(9))).collect();
        v.sort_by_key(|&(_, y)| y);
        let [(x0, y0), (x1, y1), (x2, y2)] = [v[0], v[1], v[2]];
        if y0 == y1 || y1 == y2 {
            continue;
        }
        // Slopes that are exact in s13.16.
        let slope = |dx: i32, dy: i32| ((dx << 16) % dy == 0).then(|| (dx << 16) / dy);
        let (Some(dh), Some(dm), Some(dl)) = (
            slope(x2 - x0, y2 - y0),
            slope(x1 - x0, y1 - y0),
            slope(x2 - x1, y2 - y1),
        ) else {
            continue;
        };
        // The major edge is on the left when the middle vertex is to its
        // right at the middle's height.
        let major_at_mid = (x0 << 16) + dh * (y1 - y0);
        if major_at_mid == x1 << 16 {
            continue;
        }
        let e = Edges {
            left_major: major_at_mid < x1 << 16,
            yh: y0 << 2,
            ym: y1 << 2,
            yl: y2 << 2,
            xh: x0 << 16,
            dxhdy: dh,
            xm: x0 << 16,
            dxmdy: dm,
            xl: x1 << 16,
            dxldy: dl,
        };
        made += 1;
        let (_, mem) = draw_triangle(&e, full, 0);
        let got = drawn(&mem);
        let rule = rom_rule(&e, full);
        for y in 0..8 {
            for x in 0..8 {
                let n = rule[y][x];
                assert!(
                    !got[y][x] || n != 0,
                    "{e:?}: ({x}, {y}) drawn with no coverage"
                );
                // Inside or on every edge, for all four corners.
                let (px, py) = (x as i32, y as i32);
                let inside = [(px, py), (px + 1, py), (px, py + 1), (px + 1, py + 1)]
                    .iter()
                    .all(|&(cx, cy)| {
                        let side = |(ax, ay): (i32, i32), (bx, by): (i32, i32)| {
                            (bx - ax) * (cy - ay) - (by - ay) * (cx - ax)
                        };
                        let s = [side(v[0], v[1]), side(v[1], v[2]), side(v[2], v[0])];
                        s.iter().all(|&d| d >= 0) || s.iter().all(|&d| d <= 0)
                    });
                assert!(
                    got[y][x] || !inside,
                    "{e:?}: ({x}, {y}) is inside, not drawn"
                );
                if n != 0 && !inside {
                    between += 1;
                    differ += usize::from(!got[y][x]);
                }
            }
        }
    }
    println!(
        "{made} triangles: {between} pixels on an edge have coverage under the ROM's rule, \
         of which the model leaves {differ} undrawn"
    );
    assert!(between > 500 && differ > 0 && differ < between);
}

/// With anti-aliasing off, the two triangles a diagonal cuts a rectangle
/// into draw every pixel of it exactly once — which is the property that
/// makes meshes draw without seams or double blending, and the reason to
/// believe the corner-sample rule over the any-coverage one. Checked for
/// diagonals of five slopes, both directions.
///
/// It would not catch a rule that is consistent and wrong, such as every
/// edge shifted the same way.
#[test]
fn two_triangles_sharing_an_edge_tile_without_overlap() {
    let full = [0, 0, 8 << 2, 8 << 2];
    // A rectangle from (x0, 0) to (x1, h), cut from its top-left to its
    // bottom-right or the other way.
    for (w, h) in [(8, 8), (4, 8), (8, 4), (2, 8), (6, 3)] {
        for down_right in [true, false] {
            let slope = (w << 16) / h * if down_right { 1 } else { -1 };
            let top = if down_right { 0 } else { w };
            // The half whose third corner is on the right, and the other.
            let right_half = Edges {
                left_major: true,
                yh: 0,
                ym: if down_right { 0 } else { h << 2 },
                yl: h << 2,
                xh: top << 16,
                dxhdy: slope,
                xm: w << 16,
                dxmdy: 0,
                xl: w << 16,
                dxldy: 0,
            };
            let left_half = Edges {
                left_major: false,
                xm: 0,
                xl: 0,
                ym: if down_right { h << 2 } else { 0 },
                ..right_half
            };
            let a = drawn(&draw_triangle(&right_half, full, 0).1);
            let b = drawn(&draw_triangle(&left_half, full, 0).1);
            for y in 0..8 {
                for x in 0..8 {
                    let inside = (x as i32) < w && (y as i32) < h;
                    assert_eq!(
                        u32::from(a[y][x]) + u32::from(b[y][x]),
                        u32::from(inside),
                        "{w} × {h}, down-right {down_right}: pixel ({x}, {y})"
                    );
                }
            }
        }
    }
}

/// Coverage as the model counts it, read back from the alpha byte with
/// anti-aliasing on and `cvg_dest` "wrap" over a cleared image without
/// image read, which writes (coverage + 7) mod 8.
///
/// A rectangle from (1.25, 1.5) to (3.75, 3.25). Its interior pixel has
/// all eight samples; its edges and corners have what the chequerboard
/// leaves inside. This pins the pattern for the RTL; the pattern itself
/// is `[R]`.
#[test]
fn coverage_is_counted_on_the_chequerboard() {
    let (mut rdp, mut mem) = (Rdp::new(), Mem::new());
    run(
        &mut rdp,
        &mut mem,
        &[
            set_color_image(0, 3, 8, FB),
            set_scissor(0, 0, 8 << 2, 8 << 2),
            other_modes(NO_DITHER | 2 << 30 | 1 << 8 | 1 << 3),
            op(0x39) | 0x0000_FF00,
            fill_rect(5, 6, 15, 13),
        ],
    );
    // Columns 1 to 3 hold x in [1.25, 2), [2, 3), [3, 3.75); rows 1 to 3
    // hold y in [1.5, 2), [2, 3), [3, 3.25).
    //
    // Samples in a pixel, by subline: offsets {0, ½}, {¼, ¾}, {0, ½},
    // {¼, ¾}. Column 1 loses offset 0; column 3 loses offset ¾. Row 1
    // has sublines 2 and 3; row 3 has subline 0.
    let want = [[3, 4, 3], [6, 8, 6], [1, 2, 2]];
    for (row, counts) in want.iter().enumerate() {
        for (col, &cvg) in counts.iter().enumerate() {
            let v = mem.word32(FB + 4 * (8 * (row as u32 + 1) + col as u32 + 1));
            assert_eq!(
                v,
                0x0000_FF00 | ((cvg + 7) & 7) << 5,
                "pixel ({}, {})",
                col + 1,
                row + 1
            );
        }
    }
    assert_eq!(
        written(&mem, 256)
            .iter()
            .filter(|&&(i, _)| i % 4 == 2)
            .count(),
        9
    );
    assert!(rdp.unimplemented.is_empty(), "{:?}", rdp.unimplemented);
}

/// The combiner's output for a rectangle whose blender passes it through,
/// read from a 32-bit image.
fn combined(c0: [u64; 8], c1: [u64; 8], two_cycle: bool) -> (u32, Vec<&'static str>) {
    let (mut rdp, mut mem) = (Rdp::new(), Mem::new());
    run(
        &mut rdp,
        &mut mem,
        &[
            set_color_image(0, 3, 8, FB),
            set_scissor(0, 0, 8 << 2, 8 << 2),
            other_modes(NO_DITHER | u64::from(two_cycle) << 52 | 2 << 8),
            op(0x3A) | 0x40 << 32 | 0xC864_10FF,
            op(0x3B) | 0x0A32_FF80,
            combine(c0, c1),
            fill_rect(0, 0, 4, 4),
        ],
    );
    (mem.word32(FB) >> 8, rdp.unimplemented)
}

#[test]
fn the_combiner_computes_and_clamps() {
    // PRIM is (C8, 64, 10), ENV is (0A, 32, FF); alpha is not written to
    // a 32-bit image, whose low byte is coverage.
    let none = [8, 8, 16, 7, 7, 7, 7, 7];
    // 1-cycle mode uses the second cycle's selects.
    assert_eq!(combined(none, PRIM_ONLY, false), (0xC8_6410, vec![]));
    assert_eq!(
        combined(PRIM_ONLY, none, false).0,
        0,
        "the first cycle's are not used"
    );
    // (PRIM − ENV) · ENV_ALPHA + ENV, ENV_ALPHA being 0x80: halfway, the
    // half rounded up, and blue's negative difference kept.
    let lerp = [3, 5, 12, 5, 7, 7, 7, 7];
    assert_eq!(combined(none, lerp, false).0, 0x69_4B88);
    // (1 − 0) · PRIM + 0 is PRIM: "1" is 256.
    assert_eq!(combined(none, [6, 8, 3, 7, 7, 7, 7, 7], false).0, 0xC8_6410);
    // (0 − 0) · 0 + 1 is 256, which clamps to 255.
    assert_eq!(
        combined(none, [8, 8, 16, 6, 7, 7, 7, 7], false).0,
        0xFF_FFFF
    );
    // (1 − 0) · PRIM + PRIM: 400, 200 and 32 — past 383 it is 0.
    assert_eq!(combined(none, [6, 8, 3, 3, 7, 7, 7, 7], false).0, 0x00_C820);
    // (0 − PRIM) · PRIM_LOD_FRAC + 0, the fraction being 0x40: negative,
    // which is 384 to 511 of nine bits and so 0.
    assert_eq!(combined(none, [8, 3, 14, 7, 7, 7, 7, 7], false).0, 0);
    // 2-cycle: the first cycle makes PRIM − ENV unclamped — blue is
    // negative — and the second adds ENV back through COMBINED.
    let diff = [3, 5, 6, 7, 7, 7, 7, 7];
    let (v, lacks) = combined([3, 5, 10, 7, 7, 7, 7, 7], [0, 8, 10, 5, 7, 7, 7, 7], true);
    // PRIM alpha is FF: (d · 255 + 128) >> 8 twice, then + ENV.
    let step = |d: i32| (d * 255 + 128) >> 8;
    let want = [0xC8 - 0x0A, 0x64 - 0x32, 0x10 - 0xFF]
        .iter()
        .zip([0x0A, 0x32, 0xFF])
        .fold(0u32, |acc, (&d, env)| {
            acc << 8 | (step(step(d)) + env) as u32
        });
    assert_eq!(v, want);
    assert!(lacks.is_empty(), "{lacks:?}");
    let _ = diff;
}

#[test]
fn what_is_not_built_says_so() {
    let full = [0, 0, 8 << 2, 8 << 2];
    let e = tri(true, [5, 3, 1], [3, 5, 1], [0, 0, 0]);
    let lacks = |modes: u64, comb: [u64; 8], code: u64| {
        let (mut rdp, mut mem) = (Rdp::new(), Mem::new());
        run(
            &mut rdp,
            &mut mem,
            &[
                set_color_image(0, 2, 8, FB),
                set_scissor(full[0], full[1], full[2], full[3]),
                other_modes(modes),
                combine([8, 8, 16, 7, 7, 7, 7, 7], comb),
            ],
        );
        let mut words = triangle(code, &e).to_vec();
        words.resize(rdp::command_words(words[0]), 0);
        run(&mut rdp, &mut mem, &words);
        assert_ne!(mem.word16(FB + 2 * 9) | 1, 0);
        rdp.unimplemented
    };
    let plain = NO_DITHER | 2 << 8;
    assert!(lacks(plain, PRIM_ONLY, 0x08).is_empty());
    // The two dither matrices are built; noise is not.
    assert!(lacks(2 << 8, PRIM_ONLY, 0x08).is_empty());
    assert_eq!(
        lacks(2 << 38 | 3 << 36 | 2 << 8, PRIM_ONLY, 0x08),
        ["noise as dither"]
    );
    // Shade is built for a triangle that carries it, and asked of one
    // that does not it is reported.
    assert!(lacks(plain, [4, 8, 16, 7, 7, 7, 7, 7], 0x0C).is_empty());
    assert_eq!(
        lacks(plain, [4, 8, 16, 7, 7, 7, 7, 7], 0x08),
        ["shade on a primitive without shade coefficients"]
    );
    // So is texture — with the filter as a filter, which is bi_lerp;
    // as the YUV converter it is not built.
    let tex0 = [1, 8, 16, 7, 7, 7, 7, 7];
    assert!(lacks(plain | 1 << 43, tex0, 0x0A).is_empty());
    assert_eq!(
        lacks(plain, tex0, 0x0A),
        ["the texture filter as a YUV converter, which a cleared bi_lerp selects"]
    );
    assert_eq!(
        lacks(plain | 1 << 43, tex0, 0x08),
        ["texture on a primitive without texture coordinates"]
    );
    // TEX1 in 1-cycle mode is the next pixel's, and the line's last
    // pixel has none.
    assert_eq!(
        lacks(plain | 1 << 43, [2, 8, 16, 7, 7, 7, 7, 7], 0x0A),
        ["TEX1 where it is the next pixel's and the line has none, which is garbage"]
    );
    // The Z-buffer is built; per-pixel depth asked of a triangle with
    // none is reported.
    assert!(lacks(plain | 1 << 4, PRIM_ONLY, 0x09).is_empty());
    assert_eq!(
        lacks(plain | 1 << 4, PRIM_ONLY, 0x08),
        ["per-pixel depth on a primitive without depth coefficients"]
    );
    assert!(lacks(plain | 1 << 4 | 1 << 2, PRIM_ONLY, 0x08).is_empty());
    // Blending, forced and dividing, is built.
    assert!(lacks(plain | 1 << 14, PRIM_ONLY, 0x08).is_empty());
    assert!(lacks(plain | 1 << 3 | 1 << 6, PRIM_ONLY, 0x08).is_empty());
    assert_eq!(lacks(plain, [7, 8, 16, 7, 7, 7, 7, 7], 0x08), ["noise"]);
    assert_eq!(lacks(plain | 1 << 40, PRIM_ONLY, 0x08), ["chroma key"]);
    assert_eq!(
        lacks(plain | 1 << 48 | 1 << 49 | 1 << 43, tex0, 0x0A),
        ["sharpen and detail textures"]
    );
    assert_eq!(
        lacks(plain | CYCLE_COPY, PRIM_ONLY, 0x08),
        ["a triangle in copy mode"]
    );
}

/// Six rules of the model that the tests above did not notice when each
/// was broken on purpose. All six are `[R]`; this pins them so that an
/// RTL can be held to them, and shows nothing about the part.
#[test]
fn the_small_print_of_the_edge_walker() {
    let full = [0, 0, 8 << 2, 8 << 2];
    // **The sticky bit.** Upright edges at 1 1/8 and 3 1/16, which no
    // rectangle can have. The left one is past pixel 1's corner sample,
    // so pixel 1 is not drawn; the right one is past pixel 3's, so pixel
    // 3 is. Rounded down to a quarter both would be the other way.
    let e = Edges {
        left_major: true,
        yh: 0,
        ym: 16,
        yl: 16,
        xh: (1 << 16) + 0x2000,
        xm: (3 << 16) + 0x1000,
        xl: (3 << 16) + 0x1000,
        ..Edges::default()
    };
    let got = drawn(&draw_triangle(&e, full, 0).1);
    assert_eq!(
        got[1][..5],
        [false, false, true, true, false],
        "the sticky bit"
    );

    // **The slope's lowest bit.** A left edge at exactly 1.0 leaning
    // right by four 65536ths a line: a quarter of that a subline is one,
    // which is dropped, so the edge stays at 1.0 and pixel 1 is drawn on
    // every line. Kept, the edge would be past the corner from line 1.
    let e = Edges {
        left_major: true,
        yh: 0,
        ym: 16,
        yl: 16,
        xh: 1 << 16,
        dxhdy: 4,
        xm: 3 << 16,
        xl: 3 << 16,
        ..Edges::default()
    };
    let got = drawn(&draw_triangle(&e, full, 0).1);
    assert!((0..4).all(|y| got[y][1]), "the slope's dropped bit");

    // Fill mode draws from the leftmost to the rightmost bound of a
    // line with no coverage to say otherwise, so three rules show there.
    let fill = |scissor: [u64; 4], e: &Edges| {
        let (mut rdp, mut mem) = (Rdp::new(), Mem::new());
        run(
            &mut rdp,
            &mut mem,
            &[
                set_color_image(0, 2, 8, FB),
                set_scissor(scissor[0], scissor[1], scissor[2], scissor[3]),
                other_modes(CYCLE_FILL),
                op(0x37) | 0xFFFF_FFFF,
            ],
        );
        run(&mut rdp, &mut mem, &triangle(0x08, e));
        written(&mem, 128).len() / 2
    };
    // **Crossed edges.** The left edge at 2.5 and the right at 2.25 are
    // in one pixel, and crossed by a quarter: nothing, where the bounds
    // alone would say pixel 2.
    let crossed = Edges {
        left_major: true,
        yh: 0,
        ym: 8,
        yl: 8,
        xh: (2 << 16) + 0x8000,
        xm: (2 << 16) + 0x4000,
        xl: (2 << 16) + 0x4000,
        ..Edges::default()
    };
    assert_eq!(fill(full, &crossed), 0, "crossed edges");
    let uncrossed = Edges {
        xh: crossed.xm,
        xm: crossed.xh,
        xl: crossed.xh,
        ..crossed
    };
    assert_eq!(
        fill(full, &uncrossed),
        2,
        "the same edges the right way round"
    );
    // **Wholly outside the scissor.** A primitive from 5 to 6 under a
    // scissor from 1 to 3, and one from 0 to 0.75 under one from 1: each
    // would be clipped to the scissor's edge and draw the pixel there.
    let e = Edges {
        left_major: true,
        yh: 0,
        ym: 8,
        yl: 8,
        xh: 5 << 16,
        xm: 6 << 16,
        xl: 6 << 16,
        ..Edges::default()
    };
    assert_eq!(fill([1 << 2, 0, 3 << 2, 32], &e), 0, "right of the scissor");
    assert_eq!(fill(full, &e), 4, "and inside one");
    let e = Edges {
        xh: 0,
        xm: 0xC000,
        xl: 0xC000,
        ..e
    };
    assert_eq!(fill([1 << 2, 0, 3 << 2, 32], &e), 0, "left of the scissor");

    // **Clamp mode without blending writes the coverage less one.** The
    // rectangle of `coverage_is_counted_on_the_chequerboard`, with
    // anti-aliasing and no image read: memory's coverage is full, every
    // sum overflows, so nothing blends. The ROM's disabled triangle
    // tests carry a table for this mode that agrees — 4, 8, 12 and 16
    // sixteenths give 0x20, 0x60, 0xA0 and 0xE0 `[T:
    // tests/rdp/filled_triangle.rs]` — and call it a placeholder.
    let (mut rdp, mut mem) = (Rdp::new(), Mem::new());
    run(
        &mut rdp,
        &mut mem,
        &[
            set_color_image(0, 3, 8, FB),
            set_scissor(0, 0, 8 << 2, 8 << 2),
            other_modes(NO_DITHER | 2 << 30 | 1 << 3),
            op(0x39) | 0x0000_FF00,
            fill_rect(5, 6, 15, 13),
        ],
    );
    let want = [[3, 4, 3], [6, 8, 6], [1, 2, 2]];
    for (row, counts) in want.iter().enumerate() {
        for (col, &cvg) in counts.iter().enumerate() {
            let v = mem.word32(FB + 4 * (8 * (row as u32 + 1) + col as u32 + 1));
            assert_eq!(v, 0x0000_FF00 | (cvg - 1) << 5, "clamp at ({col}, {row})");
        }
    }
    assert!(rdp.unimplemented.is_empty(), "{:?}", rdp.unimplemented);
}

/// The shade coefficients of a triangle: each channel's start, its step
/// a pixel and its step a line down the major edge, all s15.16.
fn shade_words(start: [i32; 4], dx: [i32; 4], de: [i32; 4]) -> [u64; 8] {
    let pack = |v: [i32; 4], hi: bool| {
        v.iter().fold(0u64, |acc, &c| {
            acc << 16 | u64::from((if hi { c >> 16 } else { c }) as u16)
        })
    };
    [
        pack(start, true),
        pack(dx, true),
        pack(start, false),
        pack(dx, false),
        pack(de, true),
        0,
        pack(de, false),
        0,
    ]
}

/// A shaded triangle with an upright left edge at 2.0 from line 1 to
/// line 5, four pixels wide: red starts at 0x40 and gains 0x10 a pixel
/// and 4 a line; green falls from 0x08 by 6 a pixel, so it goes below
/// zero, which is nine bits' 384 to 511 and clamps to zero; blue climbs
/// from 0xF8 by 4 a pixel into 256 to 383, which clamps to 255.
///
/// The model's reading, pinned. Nothing compares a shaded pixel with a
/// console's.
#[test]
fn shade_steps_along_the_edge_and_along_the_line() {
    let (mut rdp, mut mem) = (Rdp::new(), Mem::new());
    let e = tri(true, [5, 5, 1], [6, 6, 2], [0, 0, 0]);
    run(
        &mut rdp,
        &mut mem,
        &[
            set_color_image(0, 3, 8, FB),
            set_scissor(0, 0, 8 << 2, 8 << 2),
            other_modes(NO_DITHER | 2 << 8),
            // (0 - 0) * 0 + SHADE.
            combine([8, 8, 16, 7, 7, 7, 7, 7], [8, 8, 16, 4, 7, 7, 7, 7]),
        ],
    );
    let mut words = triangle(0x0C, &e).to_vec();
    words.extend(shade_words(
        [0x40 << 16, 0x08 << 16, 0xF8 << 16, 0],
        [0x10 << 16, -(6 << 16), 4 << 16, 0],
        [4 << 16, 0, 0, 0],
    ));
    run(&mut rdp, &mut mem, &words);
    for y in 1..5u32 {
        for x in 2..6u32 {
            let (dx, dy) = (x - 2, y - 1);
            let r = 0x40 + 0x10 * dx + 4 * dy;
            let g = (8i32 - 6 * dx as i32).max(0) as u32;
            let b = (0xF8 + 4 * dx).min(255);
            assert_eq!(
                mem.word32(FB + 4 * (8 * y + x)),
                r << 24 | g << 16 | b << 8 | 0xE0,
                "pixel ({x}, {y})"
            );
        }
    }
    assert!(rdp.unimplemented.is_empty(), "{:?}", rdp.unimplemented);
}

/// TEX0 through the combiner, for a texture rectangle in 1-cycle mode
/// with point sampling: five formats, each from a 4 x 2 tile, drawn at one
/// texel a pixel. The expected values are the model's widening, written
/// out here by hand.
#[test]
fn a_texture_rectangle_samples_its_tile_in_one_cycle_mode() {
    // (format, size, bytes of the two rows, TLUT?, expected RGB of the
    // first four pixels of row 0).
    let draw = |format: u64, size: u64, rows: [&[u8]; 2], modes: u64, palette: Option<&[u16]>| {
        let (mut rdp, mut mem) = (Rdp::new(), Mem::new());
        // Each row is padded to a 64-bit word, as LOAD_BLOCK wants.
        for (r, row) in rows.iter().enumerate() {
            let at = TEX as usize + 8 * r * row.len().div_ceil(8);
            mem.ram[at..at + row.len()].copy_from_slice(row);
        }
        let words = rows[0].len().div_ceil(8) as u64;
        let mut list = vec![
            set_color_image(0, 3, 8, FB),
            set_scissor(0, 0, 8 << 2, 8 << 2),
        ];
        if let Some(entries) = palette {
            put16(&mut mem, TEX + 0x100, entries.len() as u32, |i| {
                entries[i as usize]
            });
            list.extend([
                set_texture_image(2, 16, TEX + 0x100),
                set_tile(7, 2, 0, 0, 0x100, 0),
                extent(0x30, 7, 0, 0, (entries.len() as u64 - 1) << 2, 0),
            ]);
        }
        let texels = 2 * words * 64 / (4 << size);
        list.extend([
            set_texture_image(size, 8, TEX),
            set_tile(7, format, size, 0, 0, 0),
            extent(0x33, 7, 0, 0, texels - 1, 0x800 / words),
            // A 32-bit tile's line counts each half's words: half the
            // row's (this test gave the whole row's, when the model
            // halved the row's address instead; docs/n64.md section 10).
            set_tile(
                0,
                format,
                size,
                if size == 3 { words / 2 } else { words },
                0,
                1 << 20,
            ),
            extent(0x32, 0, 0, 0, 3 << 2, 1 << 2),
            // bi_lerp_0: the filter is a filter and not the YUV converter.
            other_modes(NO_DITHER | 2 << 8 | 1 << 43 | modes),
            combine([8, 8, 16, 7, 7, 7, 7, 7], [8, 8, 16, 1, 7, 7, 7, 7]),
        ]);
        list.extend(tex_rect(
            false,
            0,
            0,
            0,
            4 << 2,
            2 << 2,
            [0, 0, 1 << 10, 1 << 10],
        ));
        run(&mut rdp, &mut mem, &list);
        assert!(rdp.unimplemented.is_empty(), "{:?}", rdp.unimplemented);
        let row = |y: u32| -> Vec<u32> {
            (0..4)
                .map(|x| mem.word32(FB + 4 * (8 * y + x)) >> 8)
                .collect()
        };
        (row(0), row(1))
    };
    // RGBA16: five bits widen by repeating their top three.
    let rgba16: [&[u8]; 2] = [
        &[0xF8, 0x01, 0x07, 0xC1, 0x00, 0x3F, 0x84, 0x21],
        &[0xFF, 0xFF, 0x00, 0x00, 0x08, 0x43, 0x10, 0x85],
    ];
    let (r0, r1) = draw(0, 2, rgba16, 0, None);
    assert_eq!(r0, [0xFF_0000, 0x00_FF00, 0x00_00FF, 0x84_8484]);
    assert_eq!(r1, [0xFF_FFFF, 0x00_0000, 0x08_0808, 0x10_1010]);
    // RGBA32: as it is, and an odd line's halves exchanged twice over.
    let rgba32: [&[u8]; 2] = [
        &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16],
        &[
            21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36,
        ],
    ];
    let (r0, r1) = draw(0, 3, rgba32, 0, None);
    assert_eq!(r0, [0x01_0203, 0x05_0607, 0x09_0A0B, 0x0D_0E0F]);
    assert_eq!(r1, [0x15_1617, 0x19_1A1B, 0x1D_1E1F, 0x21_2223]);
    // IA8: intensity is the upper four bits, repeated.
    let ia8: [&[u8]; 2] = [&[0x0F, 0x1F, 0x80, 0xF0], &[0x33, 0x44, 0xA5, 0xC0]];
    let (r0, r1) = draw(3, 1, ia8, 0, None);
    assert_eq!(r0, [0x00_0000, 0x11_1111, 0x88_8888, 0xFF_FFFF]);
    assert_eq!(r1, [0x33_3333, 0x44_4444, 0xAA_AAAA, 0xCC_CCCC]);
    // I4: four bits repeated.
    let i4: [&[u8]; 2] = [&[0x01, 0x8F], &[0x37, 0xC2]];
    let (r0, r1) = draw(4, 0, i4, 0, None);
    assert_eq!(r0, [0x00_0000, 0x11_1111, 0x88_8888, 0xFF_FFFF]);
    assert_eq!(r1, [0x33_3333, 0x77_7777, 0xCC_CCCC, 0x22_2222]);
    // CI4 through a palette of IA16: the index picks an entry whose
    // upper byte is the intensity. The tile's palette field is 1, so
    // index n is entry 16 + n.
    let palette: Vec<u16> = (0..32).map(|i| (i * 8) << 8 | 0xFF).collect();
    let ci4: [&[u8]; 2] = [&[0x01, 0x23], &[0xFE, 0xDC]];
    let (r0, r1) = draw(2, 0, ci4, 1 << 47 | 1 << 46, Some(&palette));
    let grey = |n: u32| (16 + n) * 8 * 0x01_0101;
    assert_eq!(r0, [grey(0), grey(1), grey(2), grey(3)]);
    assert_eq!(r1, [grey(15), grey(14), grey(13), grey(12)]);
}

/// Two results libdragon's test suite asserts, which is run on consoles
/// `[libdragon: tests/test_rdpq.c, test_rdpq_blender_memory and
/// test_rdpq_fog]`, reached by another road: the same blender setting
/// and the same colour and alpha into it, from a rectangle and the
/// primitive colour.
///
/// * (IN, IN_ALPHA, MEMORY, 1 - A) with a pixel of 0x80 and alpha 0x80
///   over memory of 0xB0 and of 0x30: libdragon asserts `0x989898e0` and
///   `0x585858e0`. That is sixteen thirty-seconds of each: A is the
///   alpha's top five bits, and B counts one more than its own five.
/// * (IN, alpha, FOG, 1 - A) with a pixel of (255, 0, 255), alpha a
///   half, and fog of (0, 255, 0): libdragon asserts (0x77, 0x87, 0x77),
///   fifteen and seventeen thirty-seconds.
///
/// **One thing those tests assert that the model does not do**: a second
/// pass with alpha "1" leaves the first pass's colour exactly as it was,
/// where thirty-one thirty-seconds of 0x77 would be 0x73. The list
/// libdragon sends for that case was not seen, so what rule that is, is
/// open; it is in the 2-cycle blender, which is not built.
#[test]
fn forced_blending_gives_the_constants_libdragon_s_tests_assert() {
    let blend = |prim: u32, modes: u64, fog: u32, memory: u32| {
        let (mut rdp, mut mem) = (Rdp::new(), Mem::new());
        mem.ram[FB as usize..FB as usize + 4].copy_from_slice(&memory.to_be_bytes());
        run(
            &mut rdp,
            &mut mem,
            &[
                set_color_image(0, 3, 8, FB),
                set_scissor(0, 0, 8 << 2, 8 << 2),
                // Forced blending, coverage written full.
                other_modes(NO_DITHER | 1 << 14 | 2 << 8 | modes),
                op(0x3A) | u64::from(prim),
                op(0x38) | u64::from(fog),
                // Colour and alpha both PRIMITIVE.
                combine([8, 8, 16, 7, 7, 7, 7, 7], PRIM_ONLY),
                fill_rect(0, 0, 4, 4),
            ],
        );
        assert!(rdp.unimplemented.is_empty(), "{:?}", rdp.unimplemented);
        mem.word32(FB)
    };
    // M is memory (1 << 22), with image read.
    let over = |memory| blend(0x8080_8080, 1 << 22 | 1 << 6, 0, memory);
    assert_eq!(over(0xB0B0_B080), 0x9898_98E0);
    assert_eq!(over(0x3030_3080), 0x5858_58E0);
    // M is the fog colour (3 << 22).
    assert_eq!(blend(0xFF00_FF7F, 3 << 22, 0x00FF_00FF, 0), 0x7787_77E0);
}
