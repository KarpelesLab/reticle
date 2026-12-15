//! The RDP, the console's rasteriser: its command registers, its command
//! set, and its pixel pipeline.
//!
//! **What is here.** The DP registers with the transfer they start; the
//! decode of every command and the state each one sets; the edge walker
//! with scissor and coverage; fill mode; copy mode with TMEM, the three
//! loads and the tile descriptors; and 1-cycle and 2-cycle mode: shade,
//! texture coordinates and depth interpolated over a triangle, the
//! perspective division, the tile's shift, clamp, mirror and mask, the
//! texel fetch and the filter, the second texture and level of detail,
//! both cycles of the colour combiner, the alpha fixup, both passes of
//! the blender with and without its division, the depth compare and
//! update, and dither by the two matrices.
//!
//! **What is not**, and a primitive that needs one of these says so in
//! [`Rdp::unimplemented`] instead of drawing something plausible: noise,
//! alpha dither, the texture filter as a YUV converter, chroma key,
//! sharpen and detail textures. And, without saying so: every hazard the
//! wiki lists but TEX1's — this draws what a correctly synchronised list
//! means — and the counters.
//!
//! **How much of it a console holds** is `docs/n64.md` section 10, rule
//! by rule. In short: the edge walker, coverage, the combiner over
//! registers, what is written, and shade's interpolation are a
//! console's, by 4 679 framebuffers; everything about texture and depth
//! is one reading, and the perspective divider and the blender's
//! divider are `[chosen]`, because the part's are in nothing that was
//! read.
//!
//! **Where each rule was read**, with the tags of `docs/n64.md` section 0:
//! `[W: page]` is the n64brew wiki's *Reality Display Processor/page*,
//! read on 2026-12-03; `[T: file]` is n64-systemtest's source stating what
//! a console returns; `[R]` is **recalled, not read** — how the part is
//! generally understood to behave, written down from memory with no
//! document open, and nothing below `[R]` has a witness unless the line
//! says which; `[chosen]` is where nothing said. No emulator's source, no
//! other FPGA core's and no reference renderer's was read.
//!
//! Nothing is timed: a command list is drawn inside the register write
//! that hands it over, and the three waiting syncs are therefore nothing.

/// What the RDP reaches outside itself.
pub trait Host {
    /// A byte of RDRAM; zero beyond the memory fitted.
    fn rdram(&self, addr: u32) -> u8;
    /// Writes a byte of RDRAM; nothing beyond the memory fitted.
    fn set_rdram(&mut self, addr: u32, value: u8);
    /// A word of DMEM, for a list fetched over XBUS; `addr` is taken
    /// modulo 4 KiB and rounded down to four.
    fn dmem_word(&self, addr: u32) -> u32;
}

/// DP_STATUS, read `[W: Interface, DPC_STATUS]`.
pub const STATUS_XBUS: u32 = 1 << 0;
/// The transfer is paused.
pub const STATUS_FREEZE: u32 = 1 << 1;
/// Transfers end at once.
pub const STATUS_FLUSH: u32 = 1 << 2;
/// The pipeline's gated clock.
pub const STATUS_GCLK: u32 = 1 << 3;
/// From the first transfer to the next SYNC_FULL.
pub const STATUS_PIPE_BUSY: u32 = 1 << 5;
/// The command buffer can take more.
pub const STATUS_CBUF_READY: u32 = 1 << 7;
/// END was written while a transfer ran. Never set here: none runs.
pub const STATUS_END_PENDING: u32 = 1 << 9;
/// START was written and END not yet.
pub const STATUS_START_PENDING: u32 = 1 << 10;

/// A tile descriptor `[W: Commands, Set Tile and Set Tile Size]`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tile {
    /// 0 RGBA, 1 YUV, 2 CI, 3 IA, 4 and up I.
    pub format: u8,
    /// 0 to 3: 4, 8, 16, 32 bits a texel.
    pub size: u8,
    /// Length of a row in TMEM, in 64-bit words.
    pub line: u16,
    /// Where it starts in TMEM, in 64-bit words.
    pub tmem: u16,
    /// The upper half of a CI4 texel's index.
    pub palette: u8,
    /// Clamp, mirror, mask and shift for T.
    pub clamp_t: bool,
    /// Mirror T.
    pub mirror_t: bool,
    /// Bits of T kept; zero keeps all.
    pub mask_t: u8,
    /// Shift of T: 1 to 10 right, 11 to 15 left by 16 minus it.
    pub shift_t: u8,
    /// The same four for S.
    pub clamp_s: bool,
    /// Mirror S.
    pub mirror_s: bool,
    /// Bits of S kept.
    pub mask_s: u8,
    /// Shift of S.
    pub shift_s: u8,
    /// The tile's extent, u10.2: low S, low T, high S, high T.
    pub sl: u16,
    /// Low T.
    pub tl: u16,
    /// High S.
    pub sh: u16,
    /// High T.
    pub th: u16,
}

/// An image in RDRAM: SET_COLOR_IMAGE or SET_TEXTURE_IMAGE.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Image {
    /// As a tile's.
    pub format: u8,
    /// As a tile's.
    pub size: u8,
    /// Pixels a row: the field plus one `[W: Commands, Set Color Image]`.
    pub width: u32,
    /// Where it is in RDRAM, 24 bits.
    pub addr: u32,
}

/// A colour register, red first.
pub type Rgba = [u8; 4];

/// The three edges of a primitive as a command gives them `[W: Commands,
/// Fill Triangle]`: Y in s11.2, X in s11.16, slopes in s13.16, all sign
/// extended.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Edges {
    /// Bit 55, "lmajor": the major edge is the left one.
    pub left_major: bool,
    /// Where the walk starts.
    pub yh: i32,
    /// Where the minor edge changes from XM to XL.
    pub ym: i32,
    /// Where it ends.
    pub yl: i32,
    /// The major edge at floor(YH), and its slope.
    pub xh: i32,
    /// Slope of the major edge.
    pub dxhdy: i32,
    /// The first minor edge at floor(YH).
    pub xm: i32,
    /// Its slope.
    pub dxmdy: i32,
    /// The second minor edge at YM.
    pub xl: i32,
    /// Its slope.
    pub dxldy: i32,
}

/// One scanline of a primitive after the scissor: its four sublines'
/// bounds, in eighths of a pixel with the lowest bit sticky.
#[derive(Clone, Copy, Debug)]
struct Span {
    y: i32,
    /// First and last pixel, both included.
    lx: i32,
    rx: i32,
    left: [i32; 4],
    right: [i32; 4],
    valid: [bool; 4],
    /// The major edge's X, s11.16, on the subline attributes are taken
    /// at.
    major_x: i32,
    /// Whether that subline is the line's last, so that the attribute
    /// has to be brought back up the edge to the line's first.
    offset: bool,
}

/// One interpolated attribute of a triangle: its value "at (xh,
/// floor(yh))", its change a pixel along a line, a line down the major
/// edge, and a line straight down `[W: Commands, Fill Triangle]`. Shade
/// and depth are s15.16; S, T and W are the same 32 bits with the point
/// ten places further left, so that their upper half is s10.5.
#[derive(Clone, Copy, Debug, Default)]
struct Attr {
    start: i32,
    dx: i32,
    de: i32,
    dy: i32,
}

/// Where a primitive's texture coordinates come from.
#[derive(Clone, Copy, Debug)]
enum Tex {
    /// A triangle without the texture bit.
    None,
    /// A rectangle: S, T, DsDx and DtDy, whether it is flipped, and its
    /// upper-left pixel.
    Rect {
        st: [i16; 4],
        flip: bool,
        x0: i32,
        y0: i32,
    },
    /// A triangle: S, T and W.
    Tri([Attr; 3]),
}

/// What a primitive carries besides its edges.
#[derive(Clone, Copy, Debug)]
struct Prim {
    tile: usize,
    /// A triangle's "level": the highest LOD level.
    level: u32,
    shade: Option<[Attr; 4]>,
    tex: Tex,
    z: Option<Attr>,
    left_major: bool,
    yh: i32,
}

/// The pixel in hand, and what has been worked out for it so far.
#[derive(Clone, Copy, Debug)]
struct Px {
    prim: Prim,
    span: Span,
    x: i32,
    /// Where in the pixel its attributes are taken, in quarters.
    off: (i32, i32),
    /// The first texture, the second, the LOD fraction, the first's tile.
    tex: Option<([i32; 4], [i32; 4], i32, usize)>,
    /// The first texture at the line's next pixel.
    next: Option<[i32; 4]>,
}

/// The RDP's whole state.
pub struct Rdp {
    start: u32,
    end: u32,
    current: u32,
    status: u32,
    /// Words fetched that are not yet a whole command.
    pending: Vec<u64>,
    /// SET_OTHER_MODES, as written `[W: Commands, Set Other Modes]`.
    pub other_modes: u64,
    /// SET_COMBINE_MODE, as written.
    pub combine: u64,
    /// The scissor, u10.2: left, top, right, bottom.
    pub scissor: [u16; 4],
    /// Its field bit, and which lines it keeps.
    pub scissor_field: bool,
    /// Keep odd lines.
    pub scissor_odd: bool,
    /// Primitive depth and its delta.
    pub prim_z: u16,
    /// The delta.
    pub prim_dz: u16,
    /// The fill colour, 32 bits used as the colour image's size says.
    pub fill: u32,
    /// Fog, blend, primitive and environment colours.
    pub fog: Rgba,
    /// Blend colour.
    pub blend: Rgba,
    /// Primitive colour.
    pub prim: Rgba,
    /// Environment colour.
    pub env: Rgba,
    /// SET_PRIM_COLOR's minimum level and LOD fraction.
    pub prim_min_level: u8,
    /// The fraction.
    pub prim_lod_frac: u8,
    /// Chroma key: width (4.8), centre and scale for red, green, blue.
    pub key_width: [u16; 3],
    /// Centres.
    pub key_center: [u8; 3],
    /// Scales.
    pub key_scale: [u8; 3],
    /// SET_CONVERT's K0 to K5, nine bits each.
    pub convert: [u16; 6],
    /// The eight tile descriptors.
    pub tiles: [Tile; 8],
    /// Where loads read.
    pub texture_image: Image,
    /// Where primitives draw.
    pub color_image: Image,
    /// The Z-buffer's address.
    pub z_image: u32,
    /// Texture memory, 4 KiB, in the order sampling addresses it.
    pub tmem: Vec<u8>,
    /// The ninth bit of each byte of RDRAM, a bit a byte, grown when
    /// first written `[W: RDRAM]`.
    ninth: Vec<u8>,
    /// Coefficients of the last triangle that carried them: shade (8
    /// words), texture (8), depth (2), as the command had them.
    pub last_shade: [u64; 8],
    /// Texture coefficients.
    pub last_texture: [u64; 8],
    /// Depth coefficients.
    pub last_depth: [u64; 2],
    /// Every command executed, counted by its six-bit number.
    pub executed: [u32; 64],
    /// What a primitive needed that this model does not have, each named
    /// once. Empty means every pixel drawn came from a rule that is here.
    pub unimplemented: Vec<&'static str>,
    /// The pixel in hand.
    px: Option<Px>,
    /// Memory's colour and coverage as the last pixel of 1-cycle or
    /// 2-cycle mode read them, which 2-cycle mode's first pass takes in
    /// place of its own pixel's ([`Rdp::cycle_pixel`]).
    prev_mem: ([u8; 3], u32),
}

fn sext(v: u64, bits: u32) -> i32 {
    ((v << (64 - bits)) as i64 >> (64 - bits)) as i32
}

fn rgba(w: u64) -> Rgba {
    [(w >> 24) as u8, (w >> 16) as u8, (w >> 8) as u8, w as u8]
}

/// How many 64-bit words the command starting with `first` has `[W:
/// Commands]`: a triangle is 4, plus 8 for shade, 8 for texture and 2 for
/// depth; a texture rectangle 2; everything else 1.
pub fn command_words(first: u64) -> usize {
    let op = (first >> 56 & 0x3F) as u32;
    match op {
        0x08..=0x0F => {
            4 + if op & 4 != 0 { 8 } else { 0 }
                + if op & 2 != 0 { 8 } else { 0 }
                + if op & 1 != 0 { 2 } else { 0 }
        }
        0x24 | 0x25 => 2,
        _ => 1,
    }
}

impl Default for Rdp {
    fn default() -> Rdp {
        Rdp::new()
    }
}

impl Rdp {
    /// The RDP at power-on. What its registers hold then is not
    /// documented; everything is zero `[chosen]`, and the status reads
    /// only "buffer ready", which is what the ROM's first RDP test finds
    /// `[T: rdp/mod.rs]`.
    pub fn new() -> Rdp {
        Rdp {
            start: 0,
            end: 0,
            current: 0,
            status: STATUS_CBUF_READY,
            pending: Vec::new(),
            other_modes: 0,
            combine: 0,
            scissor: [0; 4],
            scissor_field: false,
            scissor_odd: false,
            prim_z: 0,
            prim_dz: 0,
            fill: 0,
            fog: [0; 4],
            blend: [0; 4],
            prim: [0; 4],
            env: [0; 4],
            prim_min_level: 0,
            prim_lod_frac: 0,
            key_width: [0; 3],
            key_center: [0; 3],
            key_scale: [0; 3],
            convert: [0; 6],
            tiles: [Tile::default(); 8],
            texture_image: Image::default(),
            color_image: Image::default(),
            z_image: 0,
            tmem: vec![0; 4096],
            ninth: Vec::new(),
            last_shade: [0; 8],
            last_texture: [0; 8],
            last_depth: [0; 2],
            executed: [0; 64],
            unimplemented: Vec::new(),
            px: None,
            prev_mem: ([0; 3], 0),
        }
    }

    fn lacks(&mut self, what: &'static str) {
        if !self.unimplemented.contains(&what) {
            self.unimplemented.push(what);
        }
    }

    // -- the registers --------------------------------------------------------

    /// A read of DP register `reg`, 0 to 7 `[W: Interface]`. The four
    /// counters — CLOCK, CMD_BUSY, PIPE_BUSY, TMEM_BUSY — count clocks
    /// and read zero: nothing is timed here.
    pub fn read(&self, reg: u32) -> u32 {
        match reg & 7 {
            0 => self.start,
            1 => self.end,
            2 => self.current,
            3 => self.status,
            _ => 0,
        }
    }

    /// A write of DP register `reg`. Returns whether a SYNC_FULL ran,
    /// which is the DP interrupt `[W: Commands, Sync Full]`.
    ///
    /// START and END keep bits 23:3 `[T: rdp/mod.rs, "START & END REG
    /// (masking)"]`. START is taken once and then held, START_PENDING
    /// saying so, until END is written; a second write of START while it
    /// is pending is **ignored** `[T: rdp/mod.rs, "start-valid"]` — the
    /// wiki says it replaces the pending value, and the ROM measured
    /// otherwise. A write of END with START pending begins a transfer at
    /// START; without, it extends the last one from CURRENT `[W:
    /// Interface, "Incremental transfers"]`.
    ///
    /// Not here: the second, queued transfer of `[W: Interface, "Double
    /// buffering"]`. A transfer never runs for longer than the write that
    /// starts it, so there is nothing to queue behind — except under
    /// FREEZE, where a new START and END replace what was paused
    /// `[chosen]`.
    pub fn write(&mut self, reg: u32, value: u32, host: &mut dyn Host) -> bool {
        match reg & 7 {
            0 => {
                if self.status & STATUS_START_PENDING == 0 {
                    self.start = value & 0x00FF_FFF8;
                    self.status |= STATUS_START_PENDING;
                }
                false
            }
            1 => {
                self.end = value & 0x00FF_FFF8;
                if self.status & STATUS_START_PENDING != 0 {
                    self.current = self.start;
                    self.status &= !STATUS_START_PENDING;
                    self.pending.clear();
                }
                self.transfer(host)
            }
            3 => {
                // Clear and set pairs for XBUS, FREEZE, FLUSH `[W:
                // Interface, DPC_STATUS write]`. Bits 6 to 9 clear the
                // four counters, which are not here.
                for bit in 0..3 {
                    if value >> (2 * bit) & 1 != 0 {
                        self.status &= !(1 << bit);
                    }
                    if value >> (2 * bit + 1) & 1 != 0 {
                        self.status |= 1 << bit;
                    }
                }
                // Leaving FREEZE resumes what was paused.
                self.transfer(host)
            }
            _ => false,
        }
    }

    /// Fetches from CURRENT to END and runs every command that is whole.
    ///
    /// PIPE_BUSY and GCLK rise when a transfer starts — even one of no
    /// bytes, which is what the ROM sees after START = END — and fall at
    /// SYNC_FULL `[T: rdp/mod.rs, "Flags during a run"]`, `[W: Interface,
    /// PIPE_BUSY]`. The loop compares the 24-bit registers unmasked and
    /// only the *fetch* wraps inside DMEM, so a list may run off the end
    /// of DMEM onto its start `[T: rdp/mod.rs, "(overflowing dmem)"]`.
    fn transfer(&mut self, host: &mut dyn Host) -> bool {
        if self.status & STATUS_FREEZE != 0 {
            return false;
        }
        if self.status & STATUS_FLUSH != 0 {
            // "All transfers are instantly terminated" `[W: Interface,
            // FLUSH]`; what CURRENT reads then is not said `[chosen]`.
            self.current = self.end;
            self.pending.clear();
            return false;
        }
        if self.current >= self.end && self.status & STATUS_PIPE_BUSY != 0 {
            return false;
        }
        self.status |= STATUS_PIPE_BUSY | STATUS_GCLK;
        let mut interrupt = false;
        while self.current < self.end {
            let word = if self.status & STATUS_XBUS != 0 {
                u64::from(host.dmem_word(self.current)) << 32
                    | u64::from(host.dmem_word(self.current + 4))
            } else {
                let mut w = 0;
                for i in 0..8 {
                    w = w << 8 | u64::from(host.rdram(self.current + i));
                }
                w
            };
            self.current += 8;
            self.pending.push(word);
            if self.pending.len() >= command_words(self.pending[0]) {
                let words = std::mem::take(&mut self.pending);
                interrupt |= self.command(&words, host);
            }
        }
        interrupt
    }

    // -- mode bits ------------------------------------------------------------

    fn mode(&self, bit: u32) -> bool {
        self.other_modes >> bit & 1 != 0
    }

    /// 0 1-cycle, 1 2-cycle, 2 copy, 3 fill.
    pub fn cycle_type(&self) -> u32 {
        (self.other_modes >> 52 & 3) as u32
    }

    // -- RDRAM ----------------------------------------------------------------

    /// The ninth bit of the byte at `addr`.
    pub fn ninth(&self, addr: u32) -> bool {
        self.ninth
            .get((addr >> 3) as usize)
            .is_some_and(|b| b >> (addr & 7) & 1 != 0)
    }

    fn put(&mut self, host: &mut dyn Host, addr: u32, value: u8, ninth: bool) {
        let addr = addr & 0x00FF_FFFF;
        host.set_rdram(addr, value);
        let at = (addr >> 3) as usize;
        if at >= self.ninth.len() {
            if !ninth {
                return;
            }
            self.ninth.resize(at + 1, 0);
        }
        self.ninth[at] = (self.ninth[at] & !(1 << (addr & 7))) | u8::from(ninth) << (addr & 7);
    }

    /// A 16-bit word with both its ninth bits.
    fn put16(&mut self, host: &mut dyn Host, addr: u32, value: u16, ninth: u8) {
        self.put(host, addr, (value >> 8) as u8, ninth & 2 != 0);
        self.put(host, addr + 1, value as u8, ninth & 1 != 0);
    }

    // -- commands -------------------------------------------------------------

    /// Runs one whole command. Returns whether it was SYNC_FULL.
    pub fn command(&mut self, w: &[u64], host: &mut dyn Host) -> bool {
        let c = w[0];
        let op = (c >> 56 & 0x3F) as usize;
        self.executed[op] += 1;
        let f = |hi: u32, lo: u32| (c >> lo & ((1 << (hi - lo + 1)) - 1)) as u32;
        match op {
            0x08..=0x0F => self.triangle(w, host),
            0x24 | 0x25 => self.rectangle(w, true, host),
            0x36 => self.rectangle(w, false, host),
            // The three waits `[W: Commands, Sync Load, Pipe, Tile]`.
            0x26..=0x28 => {}
            0x29 => {
                self.status &= !(STATUS_PIPE_BUSY | STATUS_GCLK);
                return true;
            }
            0x2A => {
                self.key_width[1] = f(55, 44) as u16;
                self.key_width[2] = f(43, 32) as u16;
                self.key_center[1] = f(31, 24) as u8;
                self.key_scale[1] = f(23, 16) as u8;
                self.key_center[2] = f(15, 8) as u8;
                self.key_scale[2] = f(7, 0) as u8;
            }
            0x2B => {
                self.key_width[0] = f(27, 16) as u16;
                self.key_center[0] = f(15, 8) as u8;
                self.key_scale[0] = f(7, 0) as u8;
            }
            0x2C => {
                for (k, out) in self.convert.iter_mut().enumerate() {
                    *out = (c >> (45 - 9 * k) & 0x1FF) as u16;
                }
            }
            0x2D => {
                self.scissor = [
                    f(55, 44) as u16,
                    f(43, 32) as u16,
                    f(23, 12) as u16,
                    f(11, 0) as u16,
                ];
                self.scissor_field = f(25, 25) != 0;
                self.scissor_odd = f(24, 24) != 0;
            }
            0x2E => {
                self.prim_z = f(31, 16) as u16;
                self.prim_dz = f(15, 0) as u16;
            }
            0x2F => self.other_modes = c & 0x00FF_FFFF_FFFF_FFFF,
            0x30 => self.load_tlut(c, host),
            0x32 => {
                let t = &mut self.tiles[f(26, 24) as usize];
                t.sl = f(55, 44) as u16;
                t.tl = f(43, 32) as u16;
                t.sh = f(23, 12) as u16;
                t.th = f(11, 0) as u16;
            }
            0x33 => self.load_block(c, host),
            0x34 => self.load_tile(c, host),
            0x35 => {
                let t = &mut self.tiles[f(26, 24) as usize];
                t.format = f(55, 53) as u8;
                t.size = f(52, 51) as u8;
                t.line = f(49, 41) as u16;
                t.tmem = f(40, 32) as u16;
                t.palette = f(23, 20) as u8;
                t.clamp_t = f(19, 19) != 0;
                t.mirror_t = f(18, 18) != 0;
                t.mask_t = f(17, 14) as u8;
                t.shift_t = f(13, 10) as u8;
                t.clamp_s = f(9, 9) != 0;
                t.mirror_s = f(8, 8) != 0;
                t.mask_s = f(7, 4) as u8;
                t.shift_s = f(3, 0) as u8;
            }
            0x37 => self.fill = c as u32,
            0x38 => self.fog = rgba(c),
            0x39 => self.blend = rgba(c),
            0x3A => {
                self.prim_min_level = f(47, 40) as u8;
                self.prim_lod_frac = f(39, 32) as u8;
                self.prim = rgba(c);
            }
            0x3B => self.env = rgba(c),
            0x3C => self.combine = c & 0x00FF_FFFF_FFFF_FFFF,
            0x3D | 0x3F => {
                let image = Image {
                    format: f(55, 53) as u8,
                    size: f(52, 51) as u8,
                    width: f(41, 32) + 1,
                    addr: f(23, 0),
                };
                if op == 0x3D {
                    self.texture_image = image;
                } else {
                    self.color_image = image;
                }
            }
            0x3E => self.z_image = f(23, 0),
            // 0x00–0x07, 0x10–0x23 and 0x31 do nothing `[W: Commands, No
            // Operation]`.
            _ => {}
        }
        false
    }

    fn triangle(&mut self, w: &[u64], host: &mut dyn Host) {
        let op = (w[0] >> 56 & 0x3F) as u32;
        let x = |word: u64| sext(word >> 32 & 0x0FFF_FFFF, 28);
        let d = |word: u64| sext(word & 0x3FFF_FFFF, 30);
        let e = Edges {
            left_major: w[0] >> 55 & 1 != 0,
            yl: sext(w[0] >> 32 & 0x3FFF, 14),
            ym: sext(w[0] >> 16 & 0x3FFF, 14),
            yh: sext(w[0] & 0x3FFF, 14),
            xl: x(w[1]),
            dxldy: d(w[1]),
            xh: x(w[2]),
            dxhdy: d(w[2]),
            xm: x(w[3]),
            dxmdy: d(w[3]),
        };
        // Shade, then texture, then depth `[W: Commands, Fill Triangle]`.
        let mut at = 4;
        if op & 4 != 0 {
            self.last_shade.copy_from_slice(&w[at..at + 8]);
            at += 8;
        }
        if op & 2 != 0 {
            self.last_texture.copy_from_slice(&w[at..at + 8]);
            at += 8;
        }
        if op & 1 != 0 {
            self.last_depth.copy_from_slice(&w[at..at + 2]);
        }
        let tex = if op & 2 != 0 {
            let [s, t, w, _] = Rdp::lanes(&self.last_texture);
            Tex::Tri([s, t, w])
        } else {
            Tex::None
        };
        let d = self.last_depth;
        let prim = Prim {
            tile: (w[0] >> 48 & 7) as usize,
            level: (w[0] >> 51 & 7) as u32,
            shade: (op & 4 != 0).then(|| Rdp::lanes(&self.last_shade)),
            tex,
            z: (op & 1 != 0).then_some(Attr {
                start: (d[0] >> 32) as i32,
                dx: d[0] as i32,
                de: (d[1] >> 32) as i32,
                dy: d[1] as i32,
            }),
            left_major: e.left_major,
            yh: e.yh,
        };
        self.draw(&e, &prim, host);
    }

    /// FILL_RECTANGLE and the two texture rectangles: "a left-major
    /// triangle where dxhdy = dxmdy = dxldy = 0, yl = ym = lry, yh = uly,
    /// xl = xm = lrx, xh = ulx" `[W: Commands, Fill Rectangle]`.
    ///
    /// In fill and copy mode the Y fraction is ignored and the lower edge
    /// is included `[W: ibid.]`. How: the lower Y's two fraction bits are
    /// set, so that the last scanline has sublines in it `[R]`.
    fn rectangle(&mut self, w: &[u64], textured: bool, host: &mut dyn Host) {
        let c = w[0];
        let (lrx, lry) = ((c >> 44 & 0xFFF) as i32, (c >> 32 & 0xFFF) as i32);
        let (ulx, uly) = ((c >> 12 & 0xFFF) as i32, (c & 0xFFF) as i32);
        let lry = if self.cycle_type() >= 2 { lry | 3 } else { lry };
        let e = Edges {
            left_major: true,
            yh: uly,
            ym: lry,
            yl: lry,
            xh: ulx << 14,
            xm: lrx << 14,
            xl: lrx << 14,
            ..Edges::default()
        };
        // A fill rectangle outside fill mode "behaves like a texture
        // rectangle with all texture attributes set to 0" `[W: ibid.,
        // marked TOVERIFY there]`.
        let (tile, st, flip) = if textured {
            let st = [
                (w[1] >> 48) as i16,
                (w[1] >> 32) as i16,
                (w[1] >> 16) as i16,
                w[1] as i16,
            ];
            ((c >> 24 & 7) as usize, st, c >> 56 & 1 != 0)
        } else {
            (0, [0; 4], false)
        };
        let prim = Prim {
            tile,
            level: 0,
            shade: None,
            tex: Tex::Rect {
                st,
                flip,
                x0: ulx >> 2,
                y0: uly >> 2,
            },
            z: None,
            left_major: true,
            yh: uly,
        };
        self.draw(&e, &prim, host);
    }

    // -- the edge walker ------------------------------------------------------

    /// Walks a primitive's edges and returns its scanlines, scissored.
    ///
    /// The wiki gives the coefficients' meaning — XH and XM at floor(YH),
    /// XL at YM, slopes a whole line — and the scissor's inclusions `[W:
    /// Commands, Fill Triangle, Set Scissor]`. How the walk itself goes
    /// is in no page that was read, and **everything else here is `[R]`**:
    ///
    /// * a scanline is four sublines, and both edges step a quarter of
    ///   their slope each subline, from the scanline YH is in. X and the
    ///   quarter slope lose their lowest bit;
    /// * the minor edge becomes XL on the subline that *is* YM;
    /// * a subline counts from YH to before YL, both clipped to the
    ///   scissor's Y in quarter lines, and not if its edges have crossed
    ///   by a quarter pixel or more;
    /// * an edge is kept in eighths of a pixel, the last bit set if
    ///   anything below a quarter pixel is — so a comparison with a
    ///   quarter-pixel position is exact — and is clipped to the
    ///   scissor's X; a line whose edges are all left of it, or all at or
    ///   right of it, is dropped;
    /// * the line's pixels run from the leftmost left bound of its valid
    ///   sublines to the rightmost right bound, both included.
    fn walk(&self, e: &Edges) -> Vec<Span> {
        let [sxh, syh, sxl, syl] = self.scissor.map(i32::from);
        let (clip_l, clip_r) = (sxh * 2, sxl * 2);
        let y_first = e.yh.max(syh);
        let y_end = e.yl.min(syl);
        let mut spans = Vec::new();
        let mut major = e.xh & !1;
        let mut minor = e.xm & !1;
        let d_major = (e.dxhdy >> 2) & !1;
        let mut d_minor = (e.dxmdy >> 2) & !1;
        let eighths = |x: i32| ((x >> 13) & !1) | i32::from(x & 0x3FFE != 0);
        let mut span = Span {
            y: 0,
            lx: 0,
            rx: 0,
            left: [0; 4],
            right: [0; 4],
            valid: [false; 4],
            major_x: 0,
            offset: false,
        };
        let (mut all_under, mut all_over) = (true, true);
        let mut k = e.yh & !3;
        while k < y_end || k & 3 != 0 {
            if k == e.ym {
                minor = e.xl & !1;
                d_minor = (e.dxldy >> 2) & !1;
            }
            let sub = (k & 3) as usize;
            if sub == 0 {
                span.valid = [false; 4];
                span.y = k >> 2;
                all_under = true;
                all_over = true;
            }
            let (l, r) = if e.left_major {
                (major, minor)
            } else {
                (minor, major)
            };
            let crossed = (r >> 14) < (l >> 14);
            for (x, out) in [(l, &mut span.left[sub]), (r, &mut span.right[sub])] {
                let x8 = eighths(x);
                let under = x8 < clip_l;
                let over = x8 >= clip_r;
                all_under &= under;
                all_over &= over;
                // A scissor whose right is left of its left clips to its right.
                *out = x8.max(clip_l).min(clip_r);
            }
            span.valid[sub] = k >= y_first && k < y_end && !crossed;
            // `[R]`, unwitnessed: attributes belong to the major edge where
            // it is on the line's last subline, or its first when the edge
            // leans away from the primitive.
            let lean_out = (e.dxhdy < 0) != e.left_major;
            if sub == if lean_out { 0 } else { 3 } {
                span.major_x = major;
                span.offset = !lean_out;
            }
            if sub == 3 {
                let field_ok = !self.scissor_field || (span.y & 1 != 0) == self.scissor_odd;
                if span.valid.contains(&true) && !all_under && !all_over && field_ok {
                    span.lx = i32::MAX;
                    span.rx = i32::MIN;
                    for s in 0..4 {
                        if span.valid[s] {
                            span.lx = span.lx.min(span.left[s] >> 3);
                            span.rx = span.rx.max(span.right[s] >> 3);
                        }
                    }
                    spans.push(span);
                }
            }
            // An edge is 28 bits and wraps: one that runs past 2048 comes
            // back negative. Checked: snapper64, "RDP Rect-Tri - Slopes".
            major = sext(major.wrapping_add(d_major) as u64 & 0x0FFF_FFFF, 28);
            minor = sext(minor.wrapping_add(d_minor) as u64 & 0x0FFF_FFFF, 28);
            k += 1;
        }
        spans
    }

    /// The coverage of pixel `x` of a span: how many of its eight sample
    /// points are inside, whether the first one is, and where the first
    /// one inside is, in quarters of a pixel across and down.
    ///
    /// `[R]`: sixteen points a pixel on a quarter grid, of which the
    /// eight of a chequerboard count — offsets 0 and 2 on sublines 0 and
    /// 2, offsets 1 and 3 on the others. A point is inside from the left
    /// edge to *before* the right one, on a subline that counts.
    /// Checked: snapper64, three groups (`docs/n64.md` section 10).
    fn coverage(span: &Span, x: i32) -> (u32, bool, (i32, i32)) {
        let mut count = 0;
        let mut first = false;
        let mut at = None;
        for sub in 0..4 {
            if !span.valid[sub] {
                continue;
            }
            for i in [sub as i32 & 1, (sub as i32 & 1) + 2] {
                let p = (x * 4 + i) * 2;
                if span.left[sub] <= p && p < span.right[sub] {
                    count += 1;
                    first |= sub == 0 && i == 0;
                    at.get_or_insert((i, sub as i32));
                }
            }
        }
        (count, first, at.unwrap_or((0, 0)))
    }

    // -- drawing --------------------------------------------------------------

    /// A primitive, in whichever of the four modes is set.
    fn draw(&mut self, e: &Edges, prim: &Prim, host: &mut dyn Host) {
        let spans = self.walk(e);
        match self.cycle_type() {
            3 => {
                for span in &spans {
                    for x in span.lx..=span.rx {
                        self.fill_pixel(host, x, span.y);
                    }
                }
            }
            2 => {
                let Tex::Rect { st, flip, x0, y0 } = prim.tex else {
                    // What a triangle draws in copy mode is not described.
                    self.lacks("a triangle in copy mode");
                    return;
                };
                for span in &spans {
                    for x in span.lx..=span.rx {
                        self.copy_pixel(host, prim.tile, x, span.y, st, flip, x - x0, span.y - y0);
                    }
                }
            }
            _ => {
                // In the walker's order: from the major edge, so leftward
                // when it is on the right `[W: Commands, Fill Triangle]`.
                // Only 2-cycle mode's first pass can tell.
                for span in &spans {
                    for i in 0..=span.rx - span.lx {
                        let x = if prim.left_major {
                            span.lx + i
                        } else {
                            span.rx - i
                        };
                        self.cycle_pixel(host, prim, span, x);
                    }
                }
                self.px = None;
            }
        }
    }

    // -- interpolated attributes ----------------------------------------------

    /// The four attributes of eight coefficient words, sixteen bits each:
    /// integer parts, then fractions, of the start and the step along X;
    /// then of the steps along the edge and along Y `[W: Commands, Fill
    /// Triangle, Optional Shading Properties]`.
    fn lanes(c: &[u64; 8]) -> [Attr; 4] {
        let join = |hi: u64, lo: u64, ch: usize| {
            let field = |w: u64| (w >> (48 - 16 * ch)) as u16;
            (i32::from(field(hi) as i16) << 16) | i32::from(field(lo))
        };
        std::array::from_fn(|ch| Attr {
            start: join(c[0], c[2], ch),
            dx: join(c[1], c[3], ch),
            de: join(c[4], c[6], ch),
            dy: join(c[5], c[7], ch),
        })
    }

    /// An attribute at pixel `x` of a span, before the pixel's own
    /// correction.
    ///
    /// What the wiki gives is the coefficients' meaning. How the part
    /// gets from them to a pixel was `[R]`, and is now **checked:
    /// snapper64, "RDP Test-Mode - Span Tri"**, 216 pictures of a shaded
    /// triangle, all the console's with these rules and, with one broken,
    /// the count in brackets:
    ///
    /// * the value at the major edge gains DE a line from floor(YH), at
    ///   full precision;
    /// * it is taken where the edge is on the subline `walk` notes — the
    ///   line's last when the edge leans into the primitive, its first
    ///   otherwise. On the last it is three quarters of a line down the
    ///   edge, and is brought back to the line by three quarters of DE
    ///   less three quarters of DY, both without their low nine bits
    ///   (12 with those bits kept; 4 if the first subline is used and
    ///   nothing brought back);
    /// * the edge's own value loses its low nine bits (12);
    /// * the fraction of the edge's X, eight bits of it, times DX without
    ///   its low **nine** bits, over 256, is taken off: the value is then
    ///   the one at
    ///   the pixel the edge is in (0 without);
    /// * the result loses its low ten bits (6), and gains DX without its
    ///   low five (11) for each pixel from there.
    ///
    /// **Not in those pictures**: a major edge that leans out (every one
    /// leans in, and is on the left), so the first-subline case and a
    /// span walked right to left are `[R]` still; and texture and depth,
    /// which are given the same arithmetic here by analogy alone.
    fn attr_at(a: &Attr, yh: i32, span: &Span, x: i32) -> i32 {
        Rdp::attr_stepped(a, yh, span, x, !0x1F)
    }

    /// [`Rdp::attr_at`] with the step along X kept to `dx_mask`'s bits:
    /// depth keeps all of DX, where shade drops its low five
    /// (angrylion-rdp-plus, measured; `docs/n64.md` section 10).
    fn attr_stepped(a: &Attr, yh: i32, span: &Span, x: i32, dx_mask: i32) -> i32 {
        let lines = span.y - (yh >> 2);
        let edge = a.start.wrapping_add(a.de.wrapping_mul(lines));
        let diff = if span.offset {
            let (de, dy) = (a.de & !0x1FF, a.dy & !0x1FF);
            (de - (de >> 2)).wrapping_sub(dy - (dy >> 2))
        } else {
            0
        };
        let frac = (span.major_x >> 8) & 0xFF;
        let start = (edge & !0x1FF)
            .wrapping_add(diff)
            // DX's ninth bit from the bottom is dropped too: the console's
            // pictures match either way, the second reading only without
            // it (this kept it until 2026-12-09, `docs/n64.md` section 10).
            .wrapping_sub(frac.wrapping_mul((a.dx >> 9) << 1))
            & !0x3FF;
        start.wrapping_add((a.dx & dx_mask).wrapping_mul(x - (span.major_x >> 16)))
    }

    /// "RGBA and Depth Correction": shade and depth are "subpixel-
    /// corrected using the computed coverage value" `[W: Pipeline]`. How,
    /// is `[R]` and **unwitnessed by a console**: a pixel whose own
    /// corner is not covered takes them at its first covered sample point
    /// instead, which is `off` quarters across and down. A pixel drawn
    /// without anti-aliasing always has its corner covered, which is why
    /// the console's shaded pictures, none anti-aliased, say nothing of
    /// it. Texture coordinates are not corrected at all.
    ///
    /// The arithmetic is angrylion-rdp-plus's, measured (`docs/n64.md`
    /// section 10): everything loses its low `drop` bits — the value, DX
    /// and DY — and the value gains DX times the quarters across plus DY
    /// times the quarters down, over four, rounded down. Shade drops
    /// fourteen and depth ten ([`Rdp::depth`]). This took all 32 bits of
    /// each, which for shade was a unit off the witness in 7 641 of
    /// 48 733 channels of anti-aliased pixels corrected off the corner.
    fn corrected(a: &Attr, v: i32, off: (i32, i32), drop: u32) -> i32 {
        let cor = ((a.dx >> drop) * off.0 + (a.dy >> drop) * off.1) >> 2;
        (v >> drop).wrapping_add(cor) << drop
    }

    /// Nine bits to eight: 256 to 383 are 255 and 384 to 511 are 0, the
    /// combiner's clamp `[W: Commands, Set Combine Mode]`.
    fn clamp9(v: i32) -> i32 {
        match v & 0x1FF {
            v @ 0..=255 => v,
            256..=383 => 255,
            _ => 0,
        }
    }

    /// A texel as the combiner sees it: four channels of eight bits.
    ///
    /// `[R]` when written, and then found stated: libdragon's
    /// `test_rdpq_tex_upload` asserts this same table for I4, IA4, I8,
    /// IA8, IA16, RGBA16, RGBA32 and CI through an RGBA16 palette
    /// `[libdragon: tests/test_rdpq_tex.c]` — a test run on consoles,
    /// read and not run here. An IA16 palette is still `[R]` alone. Five
    /// bits widen by repeating their top three below them; an RGBA16's alpha is its lowest bit; IA is
    /// intensity then alpha, four bits each widened by repeating at 8, at
    /// 4 three of intensity and one of alpha; I is the same value in all
    /// four channels; and with `tlut_en` the texel is an index into the
    /// palette, whose entries are RGBA16 or IA16 by `tlut_type` `[W:
    /// Commands, Set Other Modes]`.
    fn decode(&mut self, tile: &Tile, raw: u32, copy: u32) -> [i32; 4] {
        let five = |v: u32| ((v & 31) << 3 | (v & 31) >> 2) as i32;
        let four = |v: u32| ((v & 15) << 4 | (v & 15)) as i32;
        let sixteen = |w: u32, ia: bool| {
            if ia {
                let i = (w >> 8) as i32;
                [i, i, i, (w & 0xFF) as i32]
            } else {
                [
                    five(w >> 11),
                    five(w >> 6),
                    five(w >> 1),
                    (w & 1) as i32 * 255,
                ]
            }
        };
        if self.mode(47) {
            // A 16- or 32-bit texel indexes by its top byte. This said
            // its low byte, which nothing held; angrylion-rdp-plus takes
            // the top one (`tests/n64_rdp_angrylion.rs`).
            let index = match tile.size {
                0 => u32::from(tile.palette) << 4 | raw,
                1 => raw & 0xFF,
                2 => raw >> 8 & 0xFF,
                _ => raw >> 24,
            };
            let a = 0x800 + index * 8 + copy * 2;
            let w = u32::from(self.tmem[(a & 0xFFF) as usize]) << 8
                | u32::from(self.tmem[((a + 1) & 0xFFF) as usize]);
            return sixteen(w, self.mode(46));
        }
        match (tile.format, tile.size) {
            (0, 2) => sixteen(raw, false),
            (0, 3) => [
                (raw >> 24) as i32,
                (raw >> 16 & 0xFF) as i32,
                (raw >> 8 & 0xFF) as i32,
                (raw & 0xFF) as i32,
            ],
            (3, 2) => sixteen(raw, true),
            (3, 1) => {
                let i = four(raw >> 4);
                [i, i, i, four(raw)]
            }
            (3, 0) => {
                let i3 = raw >> 1 & 7;
                let i = (i3 << 5 | i3 << 2 | i3 >> 1) as i32;
                [i, i, i, (raw & 1) as i32 * 255]
            }
            (_, 1) if tile.format != 1 => [raw as i32; 4],
            (_, 0) => [four(raw); 4],
            _ => {
                self.lacks("a texel format: YUV, or a size its format does not have");
                [0; 4]
            }
        }
    }

    /// The texture coordinates of the pixel in hand, or of the one
    /// `step_x` pixels along its line and `step_y` lines down: S, T and W
    /// as 32 bits whose upper half is s10.5.
    ///
    /// A rectangle's are a triangle's — "a left-major triangle" `[W:
    /// Commands, Texture Rectangle]` — whose S changes by DsDx along X
    /// and T by DtDy down the edge and along Y, exchanged when flipped,
    /// through [`Rdp::attr_at`]; W is zero. So the coordinate along X
    /// starts back by the fraction of the pixel its left edge is in.
    /// **This said** "S and T at its upper-left pixel plus a whole DsDx a
    /// pixel … nothing is corrected for where in the pixel the corner
    /// is"; angrylion-rdp-plus corrects, as the triangle arithmetic
    /// snapper64 checked does (`tests/n64_rdp_angrylion.rs`), and no
    /// console picture of a rectangle has said either. A triangle's are
    /// [`Rdp::attr_at`]'s, **`[R]` by analogy with shade**: no console
    /// picture has a texture in it. Unlike shade and depth they are not
    /// corrected to a pixel's first covered sample: angrylion-rdp-plus
    /// does not correct S, T or W, measured on anti-aliased pixels where
    /// a correction would have moved the texel (`docs/n64.md` section
    /// 10).
    fn coords(px: &Px, step_x: i32, step_y: i32) -> Option<[i32; 3]> {
        match px.prim.tex {
            Tex::None => None,
            Tex::Rect { st, flip, .. } => {
                let [s0, t0, dsdx, dtdy] = st.map(i32::from);
                // S and T as a triangle's attributes: one changes along
                // X, the other down the (upright) edge and along Y.
                let along_x = |start: i32, d: i32| Attr {
                    start: start << 16,
                    dx: d << 11,
                    de: 0,
                    dy: 0,
                };
                let along_y = |start: i32, d: i32| Attr {
                    start: start << 16,
                    dx: 0,
                    de: d << 11,
                    dy: d << 11,
                };
                let (s, t) = if flip {
                    (along_y(s0, dsdx), along_x(t0, dtdy))
                } else {
                    (along_x(s0, dsdx), along_y(t0, dtdy))
                };
                let at = |a: &Attr| {
                    Rdp::attr_at(a, px.prim.yh, &px.span, px.x)
                        .wrapping_add((a.dx & !0x1F).wrapping_mul(step_x))
                        .wrapping_add((a.dy & !0x1F).wrapping_mul(step_y))
                };
                Some([at(&s), at(&t), 0])
            }
            Tex::Tri(attrs) => Some(attrs.map(|a| {
                Rdp::attr_at(&a, px.prim.yh, &px.span, px.x)
                    .wrapping_add((a.dx & !0x1F).wrapping_mul(step_x))
                    .wrapping_add((a.dy & !0x1F).wrapping_mul(step_y))
            })),
        }
    }

    /// "Texture Perspective Correction: only if persp_tex_en. Divides
    /// the (s,t) attributes of each pixel by the pixel's w attribute"
    /// `[W: Pipeline]`. Takes the three as [`Rdp::coords`] gives them and
    /// returns S and T as s10.5 in sixteen bits.
    ///
    /// **That sentence is all that was read.** The scale is libdragon's
    /// convention, which its tests assert of the triangle it sends: a W
    /// of `7FFF` is one `[libdragon: tests/test_rdpq_tri.c,
    /// test_rdpq_triangle_w1]`. So S / W · 2^15.
    ///
    /// The part is understood to do this with one reciprocal of W shared
    /// by S and T — W normalised, a small table, two multiplies `[R]` —
    /// and **its table is in no document that was read**. This one is
    /// `[chosen]`, in that shape so that an RTL can be the same
    /// arithmetic: W's fifteen bits shifted up until the top one is set;
    /// its next six bits pick an entry of floor(2^21 / (64 + i)); its low
    /// eight interpolate to the next entry, rounding the reciprocal
    /// down; S and T are multiplied by that and shifted down. So a W of
    /// `7FFF` leaves a coordinate exactly as it is, a W that is a power
    /// of two divides exactly, and otherwise the quotient is within a few
    /// thirty-seconds of a texel of the true one: **its low bits are
    /// this model's, not the console's**. A W of zero or less saturates
    /// the coordinate by its sign `[chosen]`.
    fn perspective(&self, c: [i32; 3]) -> (i32, i32) {
        let (s, t, w) = (c[0] >> 16, c[1] >> 16, c[2] >> 16);
        if self.mode(51) {
            Rdp::divide(s, t, w)
        } else {
            (s, t)
        }
    }

    /// S and T, s10.5, divided by W with `7FFF` as one: the arithmetic
    /// of [`Rdp::perspective`], on its own so that a test and an RTL's
    /// corpus can reach it.
    pub fn divide(s: i32, t: i32, w: i32) -> (i32, i32) {
        if w <= 0 {
            let sat = |v: i32| if v < 0 { -0x8000 } else { 0x7FFF };
            return (sat(s), sat(t));
        }
        let shift = (w as u32).leading_zeros() as i32 - 17;
        let n = w << shift;
        let (i, frac) = ((n >> 8) & 0x3F, n & 0xFF);
        let point = (1 << 21) / (64 + i);
        let next = (1 << 21) / (65 + i);
        let rcp = point - (((point - next) * frac + 0xFF) >> 8);
        let div = |v: i32| {
            ((i64::from(v) * i64::from(rcp)) >> (14 - shift)).clamp(-0x8000, 0x7FFF) as i32
        };
        (div(s), div(t))
    }

    /// One coordinate, s10.5, as a tile sees it: its texel and the five
    /// bits of fraction the filter uses. "Shift, Clamp, Mirror, Mask …
    /// subtracting the tile's upper-left coordinates happens between
    /// shift and clamp" `[W: Pipeline]`; this is the shift, the
    /// subtraction and the clamp.
    ///
    /// `[R]`, unwitnessed: the clamp applies when the tile asks for it or
    /// has no mask; it holds the texel between the tile's two corners,
    /// and a clamped coordinate has no fraction. Past the far corner the
    /// texel is the far corner's whole texel less the near one's. **This
    /// said** the corners' difference taken whole — 22 for corners at
    /// 1.75 and 24.5, where angrylion-rdp-plus has 23
    /// (`tests/n64_rdp_angrylion.rs`); neither is a console's.
    fn tile_axis(c: i32, shift: u8, lo: u16, hi: u16, clamp: bool, mask: u8) -> (i32, i32) {
        let c = if shift <= 10 {
            c >> shift
        } else {
            c << (16 - shift)
        };
        let c = c - (i32::from(lo) << 3);
        if clamp || mask == 0 {
            let max = i32::from(hi) - i32::from(lo);
            if c < 0 {
                return (0, 0);
            }
            if (c >> 3) >= max {
                let top = (i32::from(hi) >> 2) - (i32::from(lo) >> 2);
                return (top.max(0), 0);
            }
        }
        (c >> 5, c & 31)
    }

    /// Mirror, then mask `[W: Pipeline]`: a texel index inside the tile.
    fn wrap_axis(c: i32, mirror: bool, mask: u8) -> u32 {
        let mut c = c;
        if mask != 0 {
            if mirror && c >> mask & 1 != 0 {
                c = !c;
            }
            c &= (1 << mask) - 1;
        }
        c as u32 & 0x3FF
    }

    /// One texture's colour for the pixel: "four texels are sampled …
    /// all converted to RGBA32 … combined into a single result by the
    /// selected filter mode" `[W: Pipeline]`. `second` is the second
    /// cycle's texture.
    ///
    /// Point sampled, it is the texel the coordinate is in. Filtered
    /// (`sample_type`), it is **`[R]` and unwitnessed**: of the four
    /// texels round the coordinate three are used — the one it is in and
    /// its two neighbours when the fractions add to less than one, the
    /// far corner and the same two otherwise — each difference weighted
    /// by its five-bit fraction, with a half added before the five bits
    /// are dropped. With `mid_texel` a coordinate exactly in the middle
    /// takes the mean of all four `[W: Commands, Set Other Modes,
    /// "average mode"]`. Each neighbour is mirrored and masked on its
    /// own, so a filter at a tile's edge reaches round it.
    ///
    /// Not built, and said: the filter as a YUV converter, which is what
    /// a cleared `bi_lerp` selects, and `convert_one`.
    fn sample(&mut self, index: usize, s: i32, t: i32, second: bool) -> [i32; 4] {
        let tile = self.tiles[index & 7];
        if !self.mode(if second { 42 } else { 43 }) {
            self.lacks("the texture filter as a YUV converter, which a cleared bi_lerp selects");
        }
        if second && self.mode(41) {
            self.lacks("convert_one");
        }
        let (si, sf) = Rdp::tile_axis(s, tile.shift_s, tile.sl, tile.sh, tile.clamp_s, tile.mask_s);
        let (ti, tf) = Rdp::tile_axis(t, tile.shift_t, tile.tl, tile.th, tile.clamp_t, tile.mask_t);
        let fetch = |this: &mut Rdp, ds: i32, dt: i32, copy: u32| {
            let ss = Rdp::wrap_axis(si + ds, tile.mirror_s, tile.mask_s);
            let ts = Rdp::wrap_axis(ti + dt, tile.mirror_t, tile.mask_t);
            let raw = this.texel(&tile, ss, ts);
            this.decode(&tile, raw, copy)
        };
        // Point sampled, the four taps are the one texel; through a
        // palette each still reads its own copy of the entry, and the
        // filter still weighs them. This read the entry's first copy for
        // every tap; the copies are LOAD_TLUT's four of one entry and
        // differ only when something else wrote them. angrylion-rdp-plus's
        // reading (`tests/n64_rdp_angrylion.rs`), not a console's.
        let point = !self.mode(45);
        let near = |d: i32| if point { 0 } else { d };
        let t00 = fetch(self, 0, 0, 0);
        if point && !self.mode(47) {
            return t00;
        }
        let (t10, t01, t11) = (
            fetch(self, near(1), 0, 1),
            fetch(self, 0, near(1), 2),
            fetch(self, near(1), near(1), 3),
        );
        let middle = self.mode(44) && sf == 16 && tf == 16;
        std::array::from_fn(|ch| {
            if middle {
                (t00[ch] + t10[ch] + t01[ch] + t11[ch] + 2) >> 2
            } else if sf + tf < 32 {
                t00[ch] + ((sf * (t10[ch] - t00[ch]) + tf * (t01[ch] - t00[ch]) + 16) >> 5)
            } else {
                t11[ch]
                    + (((32 - sf) * (t01[ch] - t11[ch]) + (32 - tf) * (t10[ch] - t11[ch]) + 16)
                        >> 5)
            }
        })
    }

    /// The pixel's two textures, its LOD fraction and the first
    /// texture's tile, worked out once a pixel and only when asked for.
    ///
    /// The second texture is the next tile's at the same coordinates, in
    /// 2-cycle mode only `[W: Hazards, RH#001]`.
    ///
    /// **Level of detail is `[R]` throughout and unwitnessed**; the wiki
    /// has the bits that switch it on and the triangle's highest level
    /// and nothing of its arithmetic. As built: the coordinates of the
    /// line's next pixel and of the pixel below are found the same way
    /// as this one's, each with its own division; the largest of the
    /// four differences, never below the primitive colour's minimum
    /// level, is the scale, with 32 a texel a pixel. Below that the
    /// texture is magnified: level 0, fraction 0. Otherwise the level is
    /// the whole part of its logarithm and the fraction the next eight
    /// bits; at the triangle's highest level and beyond, the level stays
    /// there, the fraction is 255 and both textures are that level's.
    /// The first texture's tile is the primitive's plus the level — **in
    /// 2-cycle mode only**: libdragon forces 2-cycle mode for mipmaps
    /// "otherwise the RDP will not switch LOD" `[libdragon: rsp_rdpq.inc,
    /// a comment]`. Sharpen and detail are not built.
    fn textures(&mut self) -> ([i32; 4], [i32; 4], i32, usize) {
        let px = self.px.expect("a pixel is in hand");
        if let Some(t) = px.tex {
            return t;
        }
        let two = self.cycle_type() == 1;
        let out = if let Some(c) = Rdp::coords(&px, 0, 0) {
            let (s, t) = self.perspective(c);
            let (mut tile, mut second, mut frac) = (px.prim.tile, px.prim.tile + 1, 0xFF);
            if self.mode(48) {
                if self.mode(49) || self.mode(50) {
                    self.lacks("sharpen and detail textures");
                }
                let along = if px.prim.left_major { 1 } else { -1 };
                let (sx, tx) = self.perspective(Rdp::coords(&px, along, 0).unwrap_or(c));
                let (sy, ty) = self.perspective(Rdp::coords(&px, 0, 1).unwrap_or(c));
                let lod = (sx - s)
                    .abs()
                    .max((tx - t).abs())
                    .max((sy - s).abs())
                    .max((ty - t).abs())
                    .clamp(i32::from(self.prim_min_level), 0x7FFF);
                let mut level = if lod < 32 {
                    0
                } else {
                    31 - (lod as u32 >> 5).leading_zeros()
                };
                frac = if lod < 32 {
                    0
                } else {
                    ((lod << 3) >> level) & 0xFF
                };
                let distant = level >= px.prim.level;
                if distant {
                    level = px.prim.level;
                    frac = 0xFF;
                }
                if two {
                    tile += level as usize;
                    second = tile + usize::from(!distant);
                }
            }
            let t0 = self.sample(tile, s, t, false);
            let t1 = if two {
                self.sample(second, s, t, true)
            } else {
                [0; 4]
            };
            (t0, t1, frac, tile)
        } else {
            self.lacks("texture on a primitive without texture coordinates");
            ([0; 4], [0; 4], 0xFF, 0)
        };
        if let Some(px) = &mut self.px {
            px.tex = Some(out);
        }
        out
    }

    /// The first texture at the line's next pixel, which is what TEX1
    /// reads in 1-cycle mode and in the second cycle of 2-cycle mode
    /// `[W: Hazards, RH#001, RH#002]`. On a line's last pixel the part
    /// reads "garbage"; this steps the coordinates once more, and says
    /// so.
    fn next_texture(&mut self) -> [i32; 4] {
        let px = self.px.expect("a pixel is in hand");
        if let Some(t) = px.next {
            return t;
        }
        let tile = self.textures().3;
        let along = if px.prim.left_major { 1 } else { -1 };
        // "The last visible pixel on each scanline": the one after it
        // has no coverage.
        let last = Rdp::coverage(&px.span, px.x + along).0 == 0;
        if last {
            self.lacks("TEX1 where it is the next pixel's and the line has none, which is garbage");
        }
        let out = match Rdp::coords(&px, along, 0) {
            Some(c) => {
                let (s, t) = self.perspective(c);
                self.sample(tile, s, t, false)
            }
            None => [0; 4],
        };
        if let Some(px) = &mut self.px {
            px.next = Some(out);
        }
        out
    }

    fn pixel_addr(&self, x: i32, y: i32) -> u32 {
        let index = (y as u32)
            .wrapping_mul(self.color_image.width)
            .wrapping_add(x as u32);
        self.color_image
            .addr
            .wrapping_add(index << self.color_image.size >> 1)
    }

    /// Fill mode: the fill colour "repeated verbatim out to memory" by
    /// the pixel's X — the whole word for 32 bits, the upper half on even
    /// pixels for 16, a byte every pixel for 8 `[W: Commands, Set Fill
    /// Color]`. A 4-bit image hangs the part `[W: ibid.]` and draws
    /// nothing here.
    ///
    /// The ninth bits are `[R]`, and **nothing witnesses them**: both of
    /// a 16-bit word's are that word's lowest bit, and a byte's own is
    /// its lowest bit.
    fn fill_pixel(&mut self, host: &mut dyn Host, x: i32, y: i32) {
        let addr = self.pixel_addr(x, y);
        match self.color_image.size {
            3 => {
                let (hi, lo) = ((self.fill >> 16) as u16, self.fill as u16);
                self.put16(host, addr, hi, if hi & 1 != 0 { 3 } else { 0 });
                self.put16(host, addr + 2, lo, if lo & 1 != 0 { 3 } else { 0 });
            }
            2 => {
                let v = (self.fill >> if x & 1 == 0 { 16 } else { 0 }) as u16;
                self.put16(host, addr, v, if v & 1 != 0 { 3 } else { 0 });
            }
            1 => {
                let v = (self.fill >> (24 - 8 * (x & 3))) as u8;
                self.put(host, addr, v, v & 1 != 0);
            }
            _ => self.lacks("fill mode on a 4-bit image, which hangs the part"),
        }
    }

    // -- texture --------------------------------------------------------------

    /// One texel of a tile as its raw bits, by coordinates already
    /// relative to the tile and wrapped.
    ///
    /// `[R]` throughout, the wiki saying only that odd lines are stored
    /// with their 32-bit halves exchanged `[W: Commands, Load Block]`:
    /// a row starts `line` words after the one before; a texel's byte
    /// address has bit 2 flipped on an odd row; and a 32-bit texel is
    /// two 16-bit halves, red and green in the lower half of TMEM and
    /// blue and alpha at the same place in the upper.
    ///
    /// For a 32-bit tile the address and the line count in each half's
    /// own 64-bit words, so that a row of four texels is one word of
    /// each. **This said the row's address was halved** — the tile's
    /// address and line counted across both halves — which nothing held;
    /// angrylion-rdp-plus counts them in each half's words
    /// (`tests/n64_rdp_angrylion.rs`), and libdragon's `rdpq_tex.c` sets
    /// an RGBA32 tile's pitch to half the row's bytes, "as texture data
    /// is split in two halves" — a quarter of the width in words, which
    /// under the old rule would have drawn every row from half a row.
    /// Neither is a console's picture.
    fn texel(&self, tile: &Tile, s: u32, t: u32) -> u32 {
        let row = u32::from(tile.tmem) * 8 + u32::from(tile.line) * 8 * t;
        let swap = if t & 1 != 0 { 4 } else { 0 };
        let byte = |a: u32| u32::from(self.tmem[((a ^ swap) & 0xFFF) as usize]);
        match tile.size {
            0 => {
                let b = byte(row + s / 2);
                if s & 1 == 0 { b >> 4 } else { b & 0xF }
            }
            1 => byte(row + s),
            2 => byte(row + 2 * s) << 8 | byte(row + 2 * s + 1),
            _ => {
                let a = (row + 2 * s) & 0x7FF;
                byte(a) << 24 | byte(a + 1) << 16 | byte(a | 0x800) << 8 | byte((a + 1) | 0x800)
            }
        }
    }

    /// A texture coordinate, s10.5, as a texel index of a tile for copy
    /// mode: shifted, made relative to the tile's corner, then mirrored
    /// and masked; no clamp `[W: Pipeline, Copy Pipeline]`. The shift
    /// table is `[W: Commands, Set Tile]`.
    fn wrap(coord: i32, shift: u8, low: u16, mirror: bool, mask: u8) -> u32 {
        let c = if shift <= 10 {
            coord >> shift
        } else {
            coord << (16 - shift)
        };
        let mut c = (c - (i32::from(low) << 3)) >> 5;
        if mask != 0 {
            if mirror && c >> mask & 1 != 0 {
                c = !c;
            }
            c &= (1 << mask) - 1;
        }
        c as u32 & 0x3FF
    }

    /// Copy mode: a texel to a pixel with nothing in between `[W:
    /// Pipeline, Copy Pipeline]`.
    ///
    /// * With `tlut_en` the texel is an index — a CI4's with the tile's
    ///   palette above it — into the 16-bit entries in the upper half of
    ///   TMEM, each stored four times, of which this reads the first
    ///   `[W: Commands, Load TLUT, Set Tile]`.
    /// * Alpha compare on a 16-bit image passes a texel whose lowest bit
    ///   is set; on an 8-bit one, a texel not below the blend colour's
    ///   alpha `[W: Pipeline]`. The random threshold is not here.
    /// * S advances a quarter of DsDx a pixel, because the part moves
    ///   four pixels a step and DsDx is given for a step `[W: Commands,
    ///   Texture Rectangle]`. **The part's grouping into 64-bit steps is
    ///   not modelled**: this is right when DsDx is 4.0, which is the
    ///   only value the wiki describes, and a guess otherwise.
    /// * The ninth bits are as fill mode's, `[R]`, unwitnessed.
    #[allow(clippy::too_many_arguments)]
    fn copy_pixel(
        &mut self,
        host: &mut dyn Host,
        tile: usize,
        x: i32,
        y: i32,
        st: [i16; 4],
        flip: bool,
        dx: i32,
        dy: i32,
    ) {
        let t = self.tiles[tile];
        let [s0, t0, dsdx, dtdy] = st.map(i32::from);
        // Flipped, S follows Y and T follows X `[R]`.
        let (along_s, along_t) = if flip { (dy, dx) } else { (dx, dy) };
        let (step_s, step_t) = if flip {
            (dsdx * along_s, (dtdy * along_t) >> 2)
        } else {
            ((dsdx * along_s) >> 2, dtdy * along_t)
        };
        let s = ((s0 << 5) + step_s) >> 5;
        let tt = ((t0 << 5) + step_t) >> 5;
        let ss = Rdp::wrap(s, t.shift_s, t.sl, t.mirror_s, t.mask_s);
        let ts = Rdp::wrap(tt, t.shift_t, t.tl, t.mirror_t, t.mask_t);
        let raw = self.texel(&t, ss, ts);
        let tlut = self.mode(47);
        let value = if tlut {
            let index = match t.size {
                0 => u32::from(t.palette) << 4 | raw,
                1 => raw,
                _ => {
                    self.lacks("a TLUT lookup from a 16- or 32-bit tile");
                    raw & 0xFF
                }
            };
            let a = 0x800 + index * 8;
            u32::from(self.tmem[(a & 0xFFF) as usize]) << 8
                | u32::from(self.tmem[((a + 1) & 0xFFF) as usize])
        } else {
            raw
        };
        let texel_bits = if tlut { 16 } else { 4 << t.size };
        let addr = self.pixel_addr(x, y);
        match (self.color_image.size, texel_bits) {
            (2, 16) => {
                if self.mode(0) && value & 1 == 0 {
                    return;
                }
                let v = value as u16;
                self.put16(host, addr, v, if v & 1 != 0 { 3 } else { 0 });
            }
            (1, 8) => {
                if self.mode(0) {
                    if self.mode(1) {
                        self.lacks("alpha compare against a random threshold");
                    } else if value < u32::from(self.blend[3]) {
                        return;
                    }
                }
                self.put(host, addr, value as u8, value & 1 != 0);
            }
            // "Copying a 16-bit texture is only possible if the
            // destination is 16-bit", and so on `[W: Commands, Set Color
            // Image]`; what the part writes otherwise is not said.
            _ => self.lacks("copy mode between an image and a texel of different sizes"),
        }
    }

    /// The bytes one row of a load moves from RDRAM into TMEM, word by
    /// 64-bit word from TMEM word `to`, an odd row with its halves
    /// exchanged `[W: Commands, Load Block]`; past the end of TMEM it
    /// goes on at the start `[W: ibid.]`.
    fn load_words(&mut self, host: &dyn Host, from: u32, to: u32, words: u32, odd: bool) {
        for i in 0..words * 8 {
            let swap = if odd { 4 } else { 0 };
            let at = ((to * 8 + i) ^ swap) & 0xFFF;
            self.tmem[at as usize] = host.rdram(from.wrapping_add(i) & 0x00FF_FFFF);
        }
    }

    /// The same for 32-bit texels, which go in halves `[R]`: of each
    /// texel, red and green to the lower half of TMEM and blue and alpha
    /// to the upper, a pair of texels to a 64-bit source word. The
    /// destination is a byte address in each half. The tile base and
    /// line count eight-byte words, as they do when sampling.
    fn load_words32(&mut self, host: &dyn Host, from: u32, to: u32, words: u32, odd: bool) {
        for i in 0..words * 2 {
            let src = from.wrapping_add(i * 4);
            let swap = if odd { 4 } else { 0 };
            let a = ((to + i * 2) ^ swap) & 0x7FF;
            for b in 0..2 {
                self.tmem[(a + b) as usize] = host.rdram((src + b) & 0x00FF_FFFF);
                self.tmem[((a + b) | 0x800) as usize] = host.rdram((src + 2 + b) & 0x00FF_FFFF);
            }
        }
    }

    fn tile_extent(&mut self, c: u64) -> (usize, [u32; 4]) {
        let index = (c >> 24 & 7) as usize;
        let ext = [
            (c >> 44 & 0xFFF) as u32,
            (c >> 32 & 0xFFF) as u32,
            (c >> 12 & 0xFFF) as u32,
            (c & 0xFFF) as u32,
        ];
        // Every load leaves its four fields as the tile's size `[W:
        // Commands, Load Block, Load Tile, Load TLUT]`.
        let t = &mut self.tiles[index];
        t.sl = ext[0] as u16;
        t.tl = ext[1] as u16;
        t.sh = ext[2] as u16;
        t.th = ext[3] as u16;
        (index, ext)
    }

    /// LOAD_BLOCK `[W: Commands, Load Block]`: `sh - sl + 1` texels in
    /// one run from the texture image, offset by both upper-left fields,
    /// to the tile's address; more than 2048 texels load nothing. A
    /// counter gains DxT for each 64-bit word, and while its integer part
    /// (above eleven fraction bits) is odd the word is on an odd line.
    ///
    /// `[R]`: the count's "+ 1"; that the fields are whole texels here
    /// (the wiki says so, u12.0); and that the counter's integer part
    /// also moves the TMEM address by the tile's line, which is why load
    /// tiles are given a line of zero.
    fn load_block(&mut self, c: u64, host: &mut dyn Host) {
        let (index, [sl, tl, sh, dxt]) = self.tile_extent(c);
        let t = self.tiles[index];
        let img = self.texture_image;
        let texels = sh.wrapping_sub(sl).wrapping_add(1) & 0xFFF;
        if sh < sl || texels > 2048 {
            return;
        }
        let bits = 4u32 << img.size;
        let words = (texels * bits).div_ceil(64);
        let from = img.addr + (((tl * img.width + sl) * bits) >> 3);
        let mut counter = 0u32;
        for w in 0..words {
            let line = counter >> 11;
            let base = u32::from(t.tmem) + u32::from(t.line) * line;
            if t.size == 3 {
                self.load_words32(host, from + w * 8, base * 8 + w * 4, 1, line & 1 != 0);
            } else {
                self.load_words(host, from + w * 8, base + w, 1, line & 1 != 0);
            }
            counter += dxt;
        }
    }

    /// LOAD_TILE `[W: Commands, Load Tile]`: the rectangle of the
    /// texture image from (sl, tl) to (sh, th), u10.2, a row of it to
    /// each `line` words of TMEM from the tile's address, padded to whole
    /// words. `[R]`: which rows are odd — counted from the first loaded,
    /// which is what sampling relative to the tile needs.
    fn load_tile(&mut self, c: u64, host: &mut dyn Host) {
        let (index, [sl, tl, sh, th]) = self.tile_extent(c);
        let t = self.tiles[index];
        let img = self.texture_image;
        let (sl, tl, sh, th) = (sl >> 2, tl >> 2, sh >> 2, th >> 2);
        if sh < sl || th < tl {
            return;
        }
        let bits = 4u32 << img.size;
        let words = ((sh - sl + 1) * bits).div_ceil(64);
        for row in 0..=th - tl {
            let from = img.addr + ((((tl + row) * img.width + sl) * bits) >> 3);
            let to = u32::from(t.tmem) + u32::from(t.line) * row;
            if t.size == 3 {
                self.load_words32(host, from, to * 8, words, row & 1 != 0);
            } else {
                self.load_words(host, from, to, words, row & 1 != 0);
            }
        }
    }

    /// LOAD_TLUT `[W: Commands, Load TLUT]`: entries `sl` to `sh`, u10.2,
    /// of a 16-bit texture image, each written four times to one word of
    /// TMEM from the tile's address.
    fn load_tlut(&mut self, c: u64, host: &mut dyn Host) {
        let (index, [sl, tl, sh, _]) = self.tile_extent(c);
        let t = self.tiles[index];
        let img = self.texture_image;
        let (sl, tl, sh) = (sl >> 2, tl >> 2, sh >> 2);
        if sh < sl {
            return;
        }
        for n in 0..=sh - sl {
            let from = (img.addr + (tl * img.width + sl + n) * 2) & 0x00FF_FFFF;
            let to = (u32::from(t.tmem) + n) * 8;
            for b in 0..8 {
                self.tmem[((to + b) & 0xFFF) as usize] = host.rdram(from + (b & 1));
            }
        }
    }

    // -- 1-cycle and 2-cycle mode ---------------------------------------------

    /// SHADE: the four channels at the pixel, corrected and clamped, or
    /// zero and a note when the primitive carries none — where the part
    /// has "garbage" `[W: Hazards, RH#004]`.
    fn shade_input(&mut self) -> [i32; 4] {
        let px = self.px.expect("a pixel is in hand");
        match px.prim.shade {
            Some(attrs) => attrs.map(|a| {
                let v = Rdp::attr_at(&a, px.prim.yh, &px.span, px.x);
                Rdp::clamp9(Rdp::corrected(&a, v, px.off, 14) >> 16)
            }),
            None => {
                self.lacks("shade on a primitive without shade coefficients");
                [0; 4]
            }
        }
    }

    /// TEX0 (`which` 0) or TEX1 (1) as a cycle of the combiner sees it
    /// `[W: Hazards, RH#001 and RH#002]`: in the first cycle the
    /// pixel's first and second texture; in the second cycle of 2-cycle
    /// mode TEX0 is the *second* texture and TEX1 the first texture of
    /// the line's next pixel, which is also what TEX1 is in 1-cycle mode.
    fn texture_input(&mut self, second: bool, which: u32) -> [i32; 4] {
        let two = self.cycle_type() == 1;
        match (two, second, which) {
            (_, false, 0) => self.textures().0,
            (true, false, _) | (true, true, 0) => self.textures().1,
            _ => self.next_texture(),
        }
    }

    /// LOD_FRACTION. With `tex_lod_en` clear what it reads is not known
    /// here; 255 and a note.
    fn lod_fraction(&mut self) -> i32 {
        if !self.mode(48) {
            self.lacks("LOD_FRACTION without tex_lod_en");
        }
        self.textures().2
    }

    /// One input of the colour combiner as a signed value: the three
    /// colour channels, or alpha three times. `which` is 0 for A, 1 for
    /// B, 2 for C, 3 for D `[W: Commands, Set Combine Mode]`; "1" is 256.
    fn combiner_input(
        &mut self,
        second: bool,
        which: u32,
        sel: u32,
        alpha: bool,
        combined: [i32; 4],
    ) -> [i32; 3] {
        let c = |v: Rgba| [i32::from(v[0]), i32::from(v[1]), i32::from(v[2])];
        let a = |v: i32| [v; 3];
        // The multiplier C sees signed nine bits. A and B take
        // COMBINED in the clamp's range -128..383. D's extension
        // drops out of the nine-bit result.
        let combined = combined.map(|v| if which != 2 && v < -128 { v + 512 } else { v });
        if alpha {
            return a(match sel {
                0 if which == 2 => self.lod_fraction(),
                0 => combined[3],
                1 => self.texture_input(second, 0)[3],
                2 => self.texture_input(second, 1)[3],
                3 => i32::from(self.prim[3]),
                4 => self.shade_input()[3],
                5 => i32::from(self.env[3]),
                6 if which == 2 => i32::from(self.prim_lod_frac),
                6 => 256,
                _ => 0,
            });
        }
        match (which, sel) {
            (_, 0) => [combined[0], combined[1], combined[2]],
            (_, 1) => {
                let t = self.texture_input(second, 0);
                [t[0], t[1], t[2]]
            }
            (_, 2) => {
                let t = self.texture_input(second, 1);
                [t[0], t[1], t[2]]
            }
            (2, 8) => a(self.texture_input(second, 0)[3]),
            (2, 9) => a(self.texture_input(second, 1)[3]),
            (_, 3) => c(self.prim),
            (_, 4) => {
                let v = self.shade_input();
                [v[0], v[1], v[2]]
            }
            (2, 11) => a(self.shade_input()[3]),
            (_, 5) => c(self.env),
            (0 | 3, 6) => a(256),
            (0, 7) => {
                self.lacks("noise");
                [0; 3]
            }
            (1, 6) => c([
                self.key_center[0],
                self.key_center[1],
                self.key_center[2],
                0,
            ]),
            (1, 7) => a(sext(u64::from(self.convert[4]), 9)),
            (2, 6) => c([self.key_scale[0], self.key_scale[1], self.key_scale[2], 0]),
            (2, 7) => a(combined[3]),
            (2, 10) => a(i32::from(self.prim[3])),
            (2, 12) => a(i32::from(self.env[3])),
            (2, 13) => a(self.lod_fraction()),
            (2, 14) => a(i32::from(self.prim_lod_frac)),
            (2, 15) => a(sext(u64::from(self.convert[5]), 9)),
            _ => [0; 3],
        }
    }

    /// The colour combiner: (A − B) · C + D on each channel `[W:
    /// Commands, Set Combine Mode]`, the first cycle's selects in 2-cycle
    /// mode only and its result, unclamped, the second's COMBINED.
    ///
    /// The product is rounded by a half and loses eight bits, and the
    /// result is nine bits; of those 256 to 383 are 255 and 384 to 511
    /// are 0 `[W: ibid., Hazards]`. Checked: snapper64, "RDP
    /// Color-Combiner 1C". The RGB inputs' treatment of the nine bits
    /// between cycles was measured against angrylion-rdp-plus. Every
    /// console picture compared is 1-cycle, or 2-cycle with nothing to
    /// carry. COMBINED in a first cycle is the previous
    /// pixel's `[W: Hazards, RH#003]` and zero here.
    fn combiner(&mut self) -> Rgba {
        self.combine_cycles(false).map(|v| Rdp::clamp9(v) as u8)
    }

    /// The combiner's cycles, as nine bits signed: both of 2-cycle mode,
    /// or only its first when `first_only`.
    fn combine_cycles(&mut self, first_only: bool) -> [i32; 4] {
        let m = self.combine;
        let f = |hi: u32, lo: u32| (m >> lo & ((1 << (hi - lo + 1)) - 1)) as u32;
        // (RGB A, B, C, D; alpha A, B, C, D), first cycle then second.
        let cycles = [
            [
                f(55, 52),
                f(31, 28),
                f(51, 47),
                f(17, 15),
                f(46, 44),
                f(14, 12),
                f(43, 41),
                f(11, 9),
            ],
            [
                f(40, 37),
                f(27, 24),
                f(36, 32),
                f(8, 6),
                f(23, 21),
                f(5, 3),
                f(20, 18),
                f(2, 0),
            ],
        ];
        let mut combined = [0i32; 4];
        let two = self.cycle_type() == 1;
        let first = if two { 0 } else { 1 };
        let end = if two && first_only { 1 } else { 2 };
        for (n, sel) in cycles.iter().enumerate().take(end).skip(first) {
            let second = two && n == 1;
            let mut out = [0i32; 4];
            // A and B alike are a difference of nothing, and C is then
            // not asked: libdragon's pass-through cycle is all zeros,
            // whose alpha C is LOD_FRACTION, and nothing is read of it.
            let same = sel[0] == sel[1] && sel[0] <= 5;
            let mut ins = [[0i32; 3]; 4];
            for w in 0..4 {
                if !(same && w < 3) {
                    ins[w] = self.combiner_input(second, w as u32, sel[w], false, combined);
                }
            }
            let same = sel[4] == sel[5];
            let mut alphas = [0i32; 4];
            for w in 0..4 {
                if !(same && w < 3) {
                    alphas[w] =
                        self.combiner_input(second, w as u32, sel[4 + w], true, combined)[0];
                }
            }
            for ch in 0..3 {
                out[ch] = ((ins[0][ch] - ins[1][ch]) * ins[2][ch] + (ins[3][ch] << 8) + 0x80) >> 8;
            }
            out[3] = ((alphas[0] - alphas[1]) * alphas[2] + (alphas[3] << 8) + 0x80) >> 8;
            // Nine bits, signed, into the next cycle.
            combined = out.map(|v| sext(v as u64 & 0x1FF, 9));
        }
        combined
    }

    /// What 2-cycle mode's alpha compare sees for the pixel before `x` in
    /// the walker's order: the first cycle's alpha at the pixel after it
    /// in that order — "the output of the first combiner cycle of the
    /// next pixel" `[W: Commands, Set Other Modes, Hazards]` — after the
    /// alpha fixup with that pixel's own coverage. The next pixel may be
    /// one past the span's end, where it has none. Which pixel, and the
    /// fixup, were measured against angrylion-rdp-plus (`docs/n64.md`
    /// section 10).
    fn next_first_alpha(&mut self, prim: &Prim, span: &Span, x: i32) -> u32 {
        let here = self.px;
        let (cvg, first, off) = Rdp::coverage(span, x);
        self.px = Some(Px {
            prim: *prim,
            span: *span,
            x,
            off: if first { (0, 0) } else { off },
            tex: None,
            next: None,
        });
        let alpha = Rdp::clamp9(self.combine_cycles(true)[3]) as u32;
        self.px = here;
        Rdp::alpha_fixup(self.other_modes, alpha, cvg).1
    }

    /// The alpha fixup on an alpha and a coverage: with `cvg_x_alpha` the
    /// coverage is alpha (255 as 256) times it, rounded, less three bits,
    /// and with `alpha_cvg_select` alpha is that product, or the coverage
    /// times 32. Gives the coverage and the alpha.
    fn alpha_fixup(om: u64, alpha: u32, cvg: u32) -> (u32, u32) {
        let (cxa, acs) = (om >> 12 & 1 != 0, om >> 13 & 1 != 0);
        if cxa {
            let product = ((if alpha == 255 { 256 } else { alpha }) * cvg + 4) >> 3;
            (product >> 5, if acs { product.min(255) } else { alpha })
        } else if acs {
            (cvg, (cvg << 5).min(255))
        } else {
            (cvg, alpha)
        }
    }

    // -- depth ----------------------------------------------------------------

    /// A Z-buffer word's fourteen bits as the eighteen of a depth, u15.3.
    ///
    /// The format is `[R]` — it is in the console maker's own manual and
    /// in no page that was read: three bits of exponent, which is how
    /// many ones the depth begins with, and eleven of mantissa, which are
    /// the bits after the zero that follows them. So the nearer half of
    /// the range is kept to 64 units and the farthest 2048 values
    /// exactly.
    pub fn z_decode(word: u16) -> u32 {
        const SHIFT: [u32; 8] = [6, 5, 4, 3, 2, 1, 0, 0];
        const BASE: [u32; 8] = [
            0, 0x2_0000, 0x3_0000, 0x3_8000, 0x3_C000, 0x3_E000, 0x3_F000, 0x3_F800,
        ];
        let e = usize::from(word >> 13);
        (u32::from(word >> 2 & 0x7FF) << SHIFT[e]) + BASE[e]
    }

    /// The other way: the upper fourteen bits of a Z-buffer word.
    pub fn z_encode(z: u32) -> u16 {
        const SHIFT: [u32; 8] = [6, 5, 4, 3, 2, 1, 0, 0];
        let z = z & 0x3_FFFF;
        let e = ((!z << 14).leading_zeros()).min(7);
        ((e << 13) | ((z >> SHIFT[e as usize]) & 0x7FF) << 2) as u16
    }

    /// The pixel's depth, u15.3, and its dz as a power of two's exponent.
    ///
    /// With `z_source_sel` both are the primitive depth register's: the
    /// depth is "the integer part of the s15.3 value" and dz goes through
    /// "a cheap integer log2" `[W: Commands, Set Primitive Depth]` — here
    /// the position of its highest bit. Otherwise the triangle's
    /// interpolated depth, `[R]` but for what the second reading measured
    /// (`docs/n64.md` section 10, angrylion-rdp-plus, no console):
    ///
    /// * the step along the line keeps all of DzDx, where shade's drops
    ///   its low five bits (this took shade's: over sixty triangles on an
    ///   upright edge, at depths the format keeps exactly, 73 of 4 077
    ///   pixels were a unit off the witness; with all of DzDx, 10);
    /// * the correction to the first covered sample is taken without the
    ///   low ten bits of anything ([`Rdp::corrected`]): the value's bits
    ///   31:10 gain DzDx's bits 31:10 times the quarters across and
    ///   DzDy's times the quarters down, over four, rounded down (this
    ///   corrected with all 32 bits, as shade then was, and was a unit
    ///   deeper in 105 of 1 854 anti-aliased pixels at depths kept
    ///   exactly);
    /// * the depth is the value's bits 30:13 where its top two bits are
    ///   00 or 01, the farthest where they are 10 and nothing where they
    ///   are 11 — so a value that wraps past the top of 32 bits comes
    ///   round again (this held anything negative to nothing);
    ///
    /// and dz is in [`Rdp::pixel_dz`].
    fn depth(&mut self) -> (u32, u32) {
        if self.mode(2) {
            return ((u32::from(self.prim_z) << 3) & 0x3_FFFF, self.pixel_dz());
        }
        let px = self.px.expect("a pixel is in hand");
        let Some(a) = px.prim.z else {
            self.lacks("per-pixel depth on a primitive without depth coefficients");
            return (0, 0);
        };
        let at = Rdp::attr_stepped(&a, px.prim.yh, &px.span, px.x, !0);
        let v = Rdp::corrected(&a, at, px.off, 10);
        let z = match (v as u32) >> 30 {
            2 => 0x3_FFFF,
            3 => 0,
            _ => (v >> 13) as u32 & 0x3_FFFF,
        };
        (z, self.pixel_dz())
    }

    /// The pixel's dz exponent as [`Rdp::depth`] gives it, for a pixel
    /// whether or not depth is enabled: a primitive without depth
    /// coefficients has a dz of one, exponent 0. The blender wants it
    /// even without depth (see [`Rdp::blend_pass`]).
    ///
    /// A triangle's: the sizes of DzDx's and DzDy's upper halves, a
    /// negative one's its ones' complement (-8.0 is 7, -7.5 is 7),
    /// summed, and the number of bits the sum takes, held to 15 — so a
    /// sum of 8 is dz 16, of 7 dz 8, of nothing dz 1. Measured against
    /// angrylion-rdp-plus, by the two bits of dz a Z-buffer word shows and
    /// by the slack of a decal over memory whose dz is one (`docs/n64.md`
    /// section 10). This was the sum of the two's complements, at least
    /// one, rounded up to a power of two — a sum of 8 was dz 8 — `[R]`
    /// that nothing held.
    fn pixel_dz(&self) -> u32 {
        if self.mode(2) {
            return 31u32
                .saturating_sub(u32::from(self.prim_dz).leading_zeros())
                .min(15);
        }
        let Some(a) = self.px.and_then(|px| px.prim.z) else {
            return 0;
        };
        // A negative coefficient's size is its ones' complement: -8.0 is
        // 7, -7.5 is 7.
        let size = |v: i32| ((v ^ (v >> 31)) >> 16) as u32;
        (32 - (size(a.dx) + size(a.dy)).leading_zeros()).min(15)
    }

    // -- the blender ----------------------------------------------------------

    /// One pass of the blender on one pixel: P · A + M · B `[W: Commands,
    /// Set Other Modes, Blender Configuration]`, by the selects of cycle
    /// `cycle`. `input` is what select 0 of P and M means in this pass.
    ///
    /// "The alpha input to the blender is reduced to 5 bits by taking the
    /// most significant 5 bits" `[W: Pipeline]`. Forced, B counts one
    /// more than its five bits, so that A and 1 − A make a whole, and the
    /// sum loses five bits: checked, snapper64 "Tri Shape+CVG" (a pixel
    /// blended with itself), and asserted by libdragon's
    /// `test_rdpq_blender_memory` and `test_rdpq_fog` for two more
    /// settings.
    ///
    /// **When B is memory's coverage** A loses its low two bits and B
    /// gains them set, so that coverage counts in quarters of the five
    /// bits; and both are first moved right by how far apart the pixel's
    /// dz and memory's are, as exponents (`dz_shift`): A by how much the
    /// pixel's is the larger, B by how much memory's is. Memory's dz is
    /// the Z-buffer's when depth is compared and 15 when it is not; the
    /// pixel's is [`Rdp::pixel_dz`]'s. So a surface meeting memory of a
    /// very different slope weighs less against it. **Taken from the
    /// second reading** (angrylion-rdp-plus, `docs/n64.md` section 10),
    /// measured one pixel at a time: in no document read and on no
    /// console's picture. The masking alone was this model's `[R]` and is
    /// the second reading's rule at equal dz.
    ///
    /// **Dividing** — an edge blended without `force_blend` — is "(p·a +
    /// m·b) / (a + b)" `[W: ibid.]`. As built, from the second reading:
    /// the sum is the forced one, P · A + M · (B + 1), and the divisor is
    /// A and B without their low two bits, plus four — so that with B as
    /// 1 − A the divide changes nothing, and with B as memory's coverage
    /// it divides by exactly A + B + 1. (This model had M counting four
    /// more, `[R]`, which overshot P · 1 − A blends by up to a seventh.)
    /// The quotient's low eight bits are written, as the forced sum's are:
    /// a quotient above 255 wraps. Up to a divisor of 32 that is the
    /// second reading's, exactly (and this said it was held to 255,
    /// `[chosen]`; the second reading wraps it). **Above 32 the quotient
    /// is `[chosen]`**, the same: the second reading gives values there
    /// that are no quotient of these sums, which no divide reached with A
    /// as coverage can be (coverage that does not overflow keeps it to
    /// 32).
    #[allow(clippy::too_many_arguments)]
    fn blend_pass(
        &mut self,
        cycle: u32,
        input: [u8; 3],
        mem: [u8; 3],
        alpha: u32,
        mem_cvg: u32,
        divide: bool,
        dz_shift: (u32, u32),
    ) -> [u8; 3] {
        let om = self.other_modes;
        let sel = |shift: u32| (om >> (shift - 2 * cycle) & 3) as u32;
        let (blend_colour, fog) = (self.blend, self.fog);
        let colour = |s: u32| match s {
            0 => input,
            1 => mem,
            2 => [blend_colour[0], blend_colour[1], blend_colour[2]],
            _ => [fog[0], fog[1], fog[2]],
        };
        let (p, m) = (colour(sel(30)), colour(sel(22)));
        let mut a = match sel(26) {
            0 => alpha,
            1 => u32::from(self.fog[3]),
            2 => self.shade_input()[3] as u32,
            _ => 0,
        } >> 3;
        let mut b = match sel(18) {
            0 => !a & 31,
            1 => mem_cvg << 2,
            2 => 31,
            _ => 0,
        };
        if sel(18) == 1 {
            a = (a >> dz_shift.0.min(31)) & !3;
            b = (b >> dz_shift.1.min(31)) | 3;
        }
        let mut out = [0u8; 3];
        let den = (a & !3) + (b & !3) + 4;
        for ch in 0..3 {
            let num = u32::from(p[ch]) * a + u32::from(m[ch]) * (b + 1);
            out[ch] = if divide {
                (num / den) as u8
            } else {
                (num >> 5) as u8
            };
        }
        out
    }

    /// One pixel of 1-cycle or 2-cycle mode, from its coverage to memory,
    /// in the order of `[W: Pipeline, 1-Cycle Pipeline]`. Each stage
    /// says where it was read and what holds it; `docs/n64.md` section
    /// 10 has the table.
    ///
    /// * **Coverage.** With anti-aliasing a pixel is drawn when any
    ///   sample is covered, without when "the LSB of coverage" is `[W]` —
    ///   the pixel's own corner. Checked: snapper64 "Rect-Tri".
    /// * **Combiner**, both cycles in 2-cycle mode.
    /// * **Alpha fixup** `[W: Pipeline; Commands, Set Other Modes]`:
    ///   `cvg_x_alpha` multiplies coverage by the combiner's alpha and
    ///   `alpha_cvg_select` makes the alpha the blender sees the coverage
    ///   (or that product). The arithmetic is `[R]`, unwitnessed: alpha
    ///   255 counts as 256, the product of alpha and the count of eight
    ///   is rounded and loses three bits, its top four bits are the new
    ///   coverage; a coverage alone as alpha is thirty-two times it, held
    ///   to 255.
    /// * **Image read**: memory's colour and coverage, the coverage full
    ///   when the image is not read `[W]`.
    /// * **Depth compare** ([`Rdp::depth`]). `[R]`, unwitnessed, and
    ///   simpler than the part: the stored depth and the larger of the
    ///   two dz give "farther" (the pixel is not in front of memory by
    ///   more than dz), "nearer" and "in front". Opaque and
    ///   interpenetrating surfaces pass in front where coverage
    ///   overflows and when nearer where it does not; transparent ones
    ///   pass in front; decals pass when within dz both ways. The
    ///   farthest depth always loses. Where the stored depth is coarse —
    ///   its exponent one of the three lowest — memory's dz counts twice
    ///   over and at least twice the format's step there: taken from the
    ///   second reading, measured (`docs/n64.md` section 10); that the
    ///   part widens a coarse stored dz was this model's `[R]`, how it
    ///   does was in nothing read. **Not built**: what an
    ///   interpenetrating surface does to coverage.
    /// * **Blend enable** `[W]`: forced, or with anti-aliasing on an
    ///   edge — a pixel whose coverage added to memory's does not
    ///   overflow (`[R]`: a sum of eight or more) and that is not in
    ///   front by more than dz.
    /// * **Alpha compare** against the blend colour's alpha `[W]`, of
    ///   the alpha after the fixup `[R]` — in 2-cycle mode the next
    ///   pixel's, below.
    /// * **Blender** ([`Rdp::blend_pass`]). In 2-cycle mode the first
    ///   pass is always made, never divides, and feeds the second;
    ///   `force_blend` and anti-aliasing gate the second only `[R]`,
    ///   which is what libdragon's RSP code says of the part too
    ///   `[libdragon: rsp_rdpq.inc]`. A pass that is not enabled gives
    ///   its P as it is `[W]`. **And one that is enabled still does not
    ///   blend when its A is the combiner's alpha, its B is 1 − A and
    ///   that alpha is 255**: P goes through untouched. `[R]`, asserted
    ///   by libdragon's `test_rdpq_fog`, whose second pass must leave
    ///   0x77 as 0x77 where thirty-one thirty-seconds of it is 0x73 —
    ///   the point `docs/n64.md` had open. With `color_on_cvg` a pixel
    ///   that does not overflow writes the pass's M input `[W: Commands,
    ///   Set Other Modes, bit 7]`.
    /// * **Dither** `[W: Commands, Set Other Modes]` for the two
    ///   matrices and how they are indexed; `[R]`, unwitnessed, for what
    ///   one does: a channel whose low three bits exceed the matrix's
    ///   entry goes up to the next multiple of eight, held to 255. Noise
    ///   and alpha dither are not built.
    /// * **What is written**: to a 32-bit image the three channels and,
    ///   in the alpha byte's top three bits, the coverage; to a 16-bit
    ///   one five bits a channel, the coverage's top bit as the sixteenth
    ///   and its other two as the ninth bits; to an 8-bit one, red. The
    ///   coverage by `cvg_dest` `[W]`: the sum clamped, the sum wrapped,
    ///   full, or memory's — except that clamp without blending writes
    ///   the pixel's own coverage less one. Checked: snapper64, four
    ///   groups; an 8-bit image is `[R]`.
    /// * **Depth write** with `z_update_en`: the depth compressed, dz's
    ///   upper two bits beside it and its lower two in the ninth bits
    ///   `[R]`, unwitnessed.
    ///
    /// * **2-cycle mode's first pass** takes memory's colour and coverage
    ///   from the pixel before in the walker's order — "In the first
    ///   cycle of 2-cycle mode, memory color is read from the previous
    ///   pixel", and coverage likewise `[W: Commands, Set Other Modes,
    ///   Hazards]`. Which pixel that is was measured against
    ///   angrylion-rdp-plus (`docs/n64.md` section 10): the walker goes
    ///   from the major edge, every pixel of the span reads memory drawn
    ///   or not, and at a line's start it is the last pixel the walker
    ///   read, on the line before or in the primitive before. The
    ///   overflow, the second pass and what is written take the pixel's
    ///   own.
    ///
    /// * **2-cycle mode's alpha compare** takes the first cycle's alpha
    ///   at the pixel after in the walker's order, after the alpha fixup
    ///   with that pixel's coverage `[W: Commands, Set Other Modes,
    ///   Hazards]` ([`Rdp::next_first_alpha`]; this compared the pixel's
    ///   own last cycle until 2026-12-09, `docs/n64.md` section 10).
    ///
    /// **Not modelled, of what the wiki lists:** chroma key; the 2-cycle
    /// pipeline's borrowings from the neighbouring pixel other than
    /// TEX1's, memory's and alpha compare's — shade alpha in the second
    /// cycle `[W: Commands, Set Other Modes, Hazards]`.
    fn cycle_pixel(&mut self, host: &mut dyn Host, prim: &Prim, span: &Span, x: i32) {
        const MAGIC: [[u8; 4]; 4] = [[0, 6, 1, 7], [4, 2, 5, 3], [3, 5, 2, 4], [7, 1, 6, 0]];
        const BAYER: [[u8; 4]; 4] = [[0, 4, 1, 5], [4, 0, 5, 1], [3, 7, 2, 6], [7, 3, 6, 2]];
        let y = span.y;
        let two = self.cycle_type() == 1;
        let aa = self.mode(3);
        let addr = self.pixel_addr(x, y);
        let size = self.color_image.size;
        let (mem, mem_cvg) = if !self.mode(6) {
            ([0u8; 3], 7)
        } else {
            match size {
                3 => (
                    [host.rdram(addr), host.rdram(addr + 1), host.rdram(addr + 2)],
                    u32::from(host.rdram(addr + 3)) >> 5,
                ),
                2 => {
                    let w = u32::from(host.rdram(addr)) << 8 | u32::from(host.rdram(addr + 1));
                    let c5 = |v: u32| ((v & 31) << 3) as u8;
                    (
                        [c5(w >> 11), c5(w >> 6), c5(w >> 1)],
                        (w & 1) << 2
                            | u32::from(self.ninth(addr)) << 1
                            | u32::from(self.ninth(addr + 1)),
                    )
                }
                _ => ([host.rdram(addr); 3], 7),
            }
        };
        // Every pixel the walker visits reads memory, drawn or not, and
        // 2-cycle mode's first pass is given the previous one's.
        let prev = std::mem::replace(&mut self.prev_mem, (mem, mem_cvg));
        let (mut cvg, first, off) = Rdp::coverage(span, x);
        if if aa { cvg == 0 } else { !first } {
            return;
        }
        self.px = Some(Px {
            prim: *prim,
            span: *span,
            x,
            off: if first { (0, 0) } else { off },
            tex: None,
            next: None,
        });
        if self.mode(40) {
            self.lacks("chroma key");
        }
        let om = self.other_modes;
        let sel = |shift: u32| (om >> shift & 3) as u32;
        let force = self.mode(14);
        let last = u32::from(two);

        // The combiner is not asked when nothing takes its output, so
        // that what it lacks is reported only when it mattered. Alpha
        // compare, coverage times alpha and 2-cycle mode's first pass
        // take it whatever happens after.
        let early = self.mode(0) || self.mode(12) || two;
        let mut combined = if early { self.combiner() } else { [0; 4] };
        let mut alpha;
        (cvg, alpha) = Rdp::alpha_fixup(om, u32::from(combined[3]), cvg);
        if self.mode(12) && aa && cvg == 0 {
            return;
        }

        let overflow = cvg + mem_cvg >= 8;

        let mut farther = true;
        let mut z_out = None;
        let mut mem_dz = 15;
        if self.mode(4) || self.mode(5) {
            let (z, dz) = self.depth();
            let index = (y as u32)
                .wrapping_mul(self.color_image.width)
                .wrapping_add(x as u32);
            let z_addr = self.z_image.wrapping_add(index << 1) & 0x00FF_FFFF;
            if self.mode(4) {
                let word = u16::from(host.rdram(z_addr)) << 8 | u16::from(host.rdram(z_addr + 1));
                let old = Rdp::z_decode(word);
                let old_dz = u32::from(word & 3) << 2
                    | u32::from(self.ninth(z_addr)) << 1
                    | u32::from(self.ninth(z_addr + 1));
                mem_dz = old_dz;
                // Where the stored depth is coarse — its exponent one of
                // the three lowest, a step of 16, 32 or 64 — memory's dz
                // counts twice over, and at least twice that step.
                let e = u32::from(word >> 13);
                let wide = if e < 3 {
                    (old_dz + 1).max(4 - e)
                } else {
                    old_dz
                };
                let slack = (1u32 << dz.max(wide)) << 3;
                farther = z + slack >= old;
                let nearer = z.saturating_sub(slack) <= old;
                let (in_front, farthest) = (z < old, old == 0x3_FFFF);
                let mode = (om >> 10 & 3) as u32;
                if mode == 1 && overflow && in_front && farther {
                    self.lacks("what an interpenetrating surface does to coverage");
                }
                let pass = match mode {
                    0 | 1 => farthest || if overflow { in_front } else { nearer },
                    2 => in_front || farthest,
                    _ => farther && nearer && !farthest,
                };
                if !pass {
                    return;
                }
            }
            if self.mode(5) {
                z_out = Some((z_addr, Rdp::z_encode(z) | (dz >> 2) as u16, (dz & 3) as u8));
            }
        }
        let blend = force || (aa && !overflow && farther);

        let (p_sel, a_sel, m_sel, b_sel) = (
            sel(30 - 2 * last),
            sel(26 - 2 * last),
            sel(22 - 2 * last),
            sel(18 - 2 * last),
        );
        let keep_memory = self.mode(7) && !overflow;
        if !early {
            let wanted = if keep_memory {
                m_sel == 0
            } else if blend {
                p_sel == 0 || m_sel == 0 || (a_sel == 0 && !self.mode(13))
            } else {
                p_sel == 0
            };
            if wanted {
                combined = self.combiner();
                if !self.mode(13) {
                    alpha = u32::from(combined[3]);
                }
            }
        }

        if self.mode(0) {
            if self.mode(1) {
                self.lacks("alpha compare against a random threshold");
            } else {
                // In 2-cycle mode, the next pixel's first cycle.
                let compared = if two {
                    let along = if prim.left_major { 1 } else { -1 };
                    self.next_first_alpha(prim, span, x + along)
                } else {
                    alpha
                };
                if compared < u32::from(self.blend[3]) {
                    return;
                }
            }
        }
        if sel(36) != 3
            && (self.mode(0) || ((blend || two) && (sel(26) & 1 == 0 || sel(24) & 1 == 0)))
        {
            self.lacks("alpha dither");
        }

        let pix_dz = self.pixel_dz();
        let dz_shift = (pix_dz.saturating_sub(mem_dz), mem_dz.saturating_sub(pix_dz));
        let mut input = [combined[0], combined[1], combined[2]];
        if two {
            input = self.blend_pass(0, input, prev.0, alpha, prev.1, false, dz_shift);
        }
        let colour = |s: u32, rdp: &Rdp| match s {
            0 => input,
            1 => mem,
            2 => [rdp.blend[0], rdp.blend[1], rdp.blend[2]],
            _ => [rdp.fog[0], rdp.fog[1], rdp.fog[2]],
        };
        let full = a_sel == 0 && b_sel == 0 && alpha >= 255;
        let mut rgb = if keep_memory {
            colour(m_sel, self)
        } else if blend && !full {
            self.blend_pass(last, input, mem, alpha, mem_cvg, !force, dz_shift)
        } else {
            colour(p_sel, self)
        };

        match sel(38) {
            3 => {}
            2 => self.lacks("noise as dither"),
            which => {
                let row = (if self.scissor_field { y >> 1 } else { y }) & 3;
                let matrix = if which == 0 { &MAGIC } else { &BAYER };
                let threshold = matrix[row as usize][(x & 3) as usize];
                for c in &mut rgb {
                    if *c & 7 > threshold {
                        *c = (u32::from(*c & 0xF8) + 8).min(255) as u8;
                    }
                }
            }
        }

        let out_cvg = match sel(8) {
            0 if !blend => cvg.wrapping_sub(1) & 7,
            0 => (cvg + mem_cvg).min(7),
            1 => (cvg + mem_cvg) & 7,
            2 => 7,
            _ => mem_cvg,
        };
        match size {
            3 => {
                self.put(host, addr, rgb[0], false);
                self.put(host, addr + 1, rgb[1], rgb[1] & 1 != 0);
                self.put(host, addr + 2, rgb[2], false);
                self.put(host, addr + 3, (out_cvg << 5) as u8, false);
            }
            2 => {
                let v = u16::from(rgb[0] >> 3) << 11
                    | u16::from(rgb[1] >> 3) << 6
                    | u16::from(rgb[2] >> 3) << 1
                    | (out_cvg >> 2) as u16;
                self.put16(host, addr, v, (out_cvg & 3) as u8);
            }
            1 => self.put(host, addr, rgb[0], rgb[0] & 1 != 0),
            _ => self.lacks("a 4-bit colour image"),
        }
        if let Some((z_addr, word, ninth)) = z_out {
            self.put16(host, z_addr, word, ninth);
        }
    }
}
