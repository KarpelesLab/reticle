//! The RDP, the console's rasteriser: its command registers, its command
//! set, and as much of its pixel pipeline as is built so far.
//!
//! **What is here.** The DP registers with the transfer they start; the
//! decode of every command and the state each one sets; the edge walker
//! with scissor and coverage; fill mode; copy mode with TMEM, the three
//! loads and the tile descriptors; and 1-cycle mode as far as a primitive
//! whose colour comes from registers alone — the colour combiner over
//! its register inputs, and the blender's first input passed through.
//!
//! **What is not**, and a primitive that needs one of these says so in
//! [`Rdp::unimplemented`] instead of drawing something plausible: shade
//! and texture and depth interpolation, texel fetch outside copy mode,
//! filtering, blending proper, the Z-buffer, dither, noise, YUV, 2-cycle
//! mode's second blender pass, and every hazard the wiki lists — this
//! draws what a correctly synchronised list means.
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
    /// words), texture (8), depth (2). Decoded and kept; nothing uses
    /// them yet.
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
    /// The pixel in hand: its shade and its texel, when the primitive
    /// has them, as the combiner's nine-bit inputs.
    px_shade: Option<[i32; 4]>,
    px_tex: Option<[i32; 4]>,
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
            px_shade: None,
            px_tex: None,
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
        let tile = (w[0] >> 48 & 7) as usize;
        let shade = (op & 4 != 0).then_some(self.last_shade);
        self.draw(&e, tile, None, shade, host);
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
        let (tile, coords) = if textured {
            let flip = c >> 56 & 1 != 0;
            let st = [
                (w[1] >> 48) as i16,
                (w[1] >> 32) as i16,
                (w[1] >> 16) as i16,
                w[1] as i16,
            ];
            ((c >> 24 & 7) as usize, (st, flip, ulx >> 2, uly >> 2))
        } else {
            (0, ([0; 4], false, ulx >> 2, uly >> 2))
        };
        self.draw(&e, tile, Some(coords), None, host);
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
    /// points are inside, and whether the first one is.
    ///
    /// `[R]`: sixteen points a pixel on a quarter grid, of which the
    /// eight of a chequerboard count — offsets 0 and 2 on sublines 0 and
    /// 2, offsets 1 and 3 on the others. A point is inside from the left
    /// edge to *before* the right one, on a subline that counts.
    fn coverage(span: &Span, x: i32) -> (u32, bool) {
        let mut count = 0;
        let mut first = false;
        for sub in 0..4 {
            if !span.valid[sub] {
                continue;
            }
            for i in [sub as i32 & 1, (sub as i32 & 1) + 2] {
                let p = (x * 4 + i) * 2;
                if span.left[sub] <= p && p < span.right[sub] {
                    count += 1;
                    first |= sub == 0 && i == 0;
                }
            }
        }
        (count, first)
    }

    // -- drawing --------------------------------------------------------------

    /// A primitive, in whichever of the four modes is set. `rect` is a
    /// rectangle's texture start and steps (S, T, DsDx, DtDy), whether
    /// it is flipped, and its upper-left pixel.
    fn draw(
        &mut self,
        e: &Edges,
        tile: usize,
        rect: Option<([i16; 4], bool, i32, i32)>,
        shade: Option<[u64; 8]>,
        host: &mut dyn Host,
    ) {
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
                let Some((st, flip, x0, y0)) = rect else {
                    // What a triangle draws in copy mode is not described.
                    self.lacks("a triangle in copy mode");
                    return;
                };
                for span in &spans {
                    for x in span.lx..=span.rx {
                        self.copy_pixel(host, tile, x, span.y, st, flip, x - x0, span.y - y0);
                    }
                }
            }
            cycle => {
                if cycle == 1 {
                    self.lacks("2-cycle mode's second blender pass");
                }
                for span in &spans {
                    for x in span.lx..=span.rx {
                        let (cvg, first) = Rdp::coverage(span, x);
                        self.px_shade = shade.map(|c| Rdp::shade_at(&c, e, span, x));
                        self.px_tex = rect.map(|(st, flip, x0, y0)| {
                            self.rect_texel(tile, st, flip, x - x0, span.y - y0)
                        });
                        self.cycle_pixel(host, x, span.y, cvg, first);
                    }
                }
            }
        }
    }

    /// The shade of pixel `x` of a span: red, green, blue, alpha.
    ///
    /// The coefficients are the wiki's `[W: Commands, Fill Triangle,
    /// Optional Shading Properties]`: each channel s15.16 "at (xh,
    /// floor(yh))", its change along a scanline, and its change along the
    /// major edge a scanline. So a line's value at the major edge is the
    /// start plus that many edge steps, and a pixel's is that plus the
    /// horizontal step for each pixel it is from the edge's.
    ///
    /// **`[R]` and unwitnessed**: that the edge's pixel is the integer
    /// part of its X on the subline `walk` notes, with no correction for
    /// the fraction; and the nine-bit clamp of the result, which is the
    /// combiner's. No test here or elsewhere compares a shaded pixel with
    /// a console's: snapper64's one shade group is of a shade nobody set.
    fn shade_at(c: &[u64; 8], e: &Edges, span: &Span, x: i32) -> [i32; 4] {
        let field = |w: u64, ch: usize| (w >> (48 - 16 * ch)) as u16;
        let lines = span.y - (e.yh >> 2);
        let across = x - (span.major_x >> 16);
        let mut out = [0; 4];
        for (ch, out) in out.iter_mut().enumerate() {
            let join = |hi: u64, lo: u64| {
                (i32::from(field(hi, ch) as i16) << 16) | i32::from(field(lo, ch))
            };
            let start = join(c[0], c[2]);
            let (dx, de) = (join(c[1], c[3]), join(c[4], c[6]));
            let v = start
                .wrapping_add(de.wrapping_mul(lines))
                .wrapping_add(dx.wrapping_mul(across));
            *out = match (v >> 16) & 0x1FF {
                v @ 0..=255 => v,
                256..=383 => 255,
                _ => 0,
            };
        }
        out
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
    fn decode(&mut self, tile: &Tile, raw: u32) -> [i32; 4] {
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
            let index = match tile.size {
                0 => u32::from(tile.palette) << 4 | raw,
                _ => raw & 0xFF,
            };
            let a = 0x800 + index * 8;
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

    /// The texel of a texture rectangle's pixel in 1-cycle and 2-cycle
    /// mode, point sampled: S and T step a whole DsDx and DtDy a pixel
    /// `[W: Commands, Texture Rectangle]`, then shift, the tile's corner,
    /// clamp, mirror and mask `[W: Pipeline, 1-Cycle Pipeline]`.
    ///
    /// `[R]`: the clamp holds a coordinate between the tile's two
    /// corners, and applies when the tile asks for it or has no mask.
    /// The bilinear filter is not built.
    fn rect_texel(&mut self, tile: usize, st: [i16; 4], flip: bool, dx: i32, dy: i32) -> [i32; 4] {
        if self.mode(45) {
            self.lacks("the bilinear filter");
        }
        if self.mode(48) {
            self.lacks("texture LOD");
        }
        let t = self.tiles[tile];
        let [s0, t0, dsdx, dtdy] = st.map(i32::from);
        let (along_s, along_t) = if flip { (dy, dx) } else { (dx, dy) };
        let s = ((s0 << 5) + dsdx * along_s) >> 5;
        let tt = ((t0 << 5) + dtdy * along_t) >> 5;
        let axis = |c: i32, shift: u8, lo: u16, hi: u16, clamp: bool, mirror: bool, mask: u8| {
            let c = if shift <= 10 {
                c >> shift
            } else {
                c << (16 - shift)
            };
            let mut c = c - (i32::from(lo) << 3);
            if clamp || mask == 0 {
                c = c.clamp(0, (i32::from(hi) - i32::from(lo)).max(0) << 3);
            }
            let mut c = c >> 5;
            if mask != 0 {
                if mirror && c >> mask & 1 != 0 {
                    c = !c;
                }
                c &= (1 << mask) - 1;
            }
            c as u32 & 0x3FF
        };
        let ss = axis(s, t.shift_s, t.sl, t.sh, t.clamp_s, t.mirror_s, t.mask_s);
        let ts = axis(tt, t.shift_t, t.tl, t.th, t.clamp_t, t.mirror_t, t.mask_t);
        let raw = self.texel(&t, ss, ts);
        self.decode(&t, raw)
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
                let a = (row / 2 + 2 * s) & 0x7FF;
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
    /// to the upper, a pair of texels to a 64-bit source word.
    fn load_words32(&mut self, host: &dyn Host, from: u32, to: u32, words: u32, odd: bool) {
        for i in 0..words * 2 {
            let src = from.wrapping_add(i * 4);
            let swap = if odd { 4 } else { 0 };
            let a = ((to * 4 + i * 2) ^ swap) & 0x7FF;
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
            let to = u32::from(t.tmem) + w + u32::from(t.line) * line;
            if t.size == 3 {
                self.load_words32(host, from + w * 8, to, 1, line & 1 != 0);
            } else {
                self.load_words(host, from + w * 8, to, 1, line & 1 != 0);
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
                self.load_words32(host, from, to, words, row & 1 != 0);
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

    /// One input of the colour combiner as a signed value: the three
    /// colour channels and alpha. `which` is 0 for A, 1 for B, 2 for C,
    /// 3 for D `[W: Commands, Set Combine Mode]`; "1" is 256.
    /// SHADE, or zero and a note when the primitive carries none.
    fn shade_input(&mut self) -> [i32; 4] {
        self.px_shade.unwrap_or_else(|| {
            self.lacks("shade on a primitive without shade coefficients");
            [0; 4]
        })
    }

    /// TEX0, or zero and a note when it is not built for this primitive.
    fn texel_input(&mut self) -> [i32; 4] {
        self.px_tex.unwrap_or_else(|| {
            self.lacks("texture on a triangle, or on a primitive without texture");
            [0; 4]
        })
    }

    fn combiner_input(
        &mut self,
        which: u32,
        sel: u32,
        alpha: bool,
        combined: [i32; 4],
    ) -> [i32; 3] {
        let c = |v: Rgba| [i32::from(v[0]), i32::from(v[1]), i32::from(v[2])];
        let a = |v: i32| [v; 3];
        if alpha {
            return a(match sel {
                0 if which == 2 => {
                    self.lacks("texture LOD");
                    0
                }
                0 => combined[3],
                1 => self.texel_input()[3],
                2 => {
                    self.lacks("the second texture");
                    0
                }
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
                let t = self.texel_input();
                [t[0], t[1], t[2]]
            }
            (2, 8) => a(self.texel_input()[3]),
            (_, 2) | (2, 9) => {
                self.lacks("the second texture");
                [0; 3]
            }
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
            (2, 13) => {
                self.lacks("texture LOD");
                [0; 3]
            }
            (2, 14) => a(i32::from(self.prim_lod_frac)),
            (2, 15) => a(sext(u64::from(self.convert[5]), 9)),
            _ => [0; 3],
        }
    }

    /// The colour combiner: (A − B) · C + D on each channel `[W:
    /// Commands, Set Combine Mode]`, the first cycle's selects in 2-cycle
    /// mode only and its result, unclamped, the second's COMBINED.
    ///
    /// The arithmetic is `[R]`: the product is rounded by a half and
    /// loses eight bits, and the result is nine bits. The clamp is the
    /// wiki's: of those nine bits 256 to 383 are 255 and 384 to 511 are
    /// 0 `[W: ibid., Hazards]`. COMBINED in a first cycle is "ill-defined"
    /// there and zero here.
    fn combiner(&mut self) -> Rgba {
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
        let first = if self.cycle_type() == 1 { 0 } else { 1 };
        for sel in &cycles[first..] {
            let mut out = [0i32; 4];
            let ins: Vec<[i32; 3]> = (0..4)
                .map(|w| self.combiner_input(w, sel[w as usize], false, combined))
                .collect();
            let alphas: Vec<i32> = (0..4)
                .map(|w| self.combiner_input(w, sel[4 + w as usize], true, combined)[0])
                .collect();
            for ch in 0..3 {
                out[ch] = ((ins[0][ch] - ins[1][ch]) * ins[2][ch] + (ins[3][ch] << 8) + 0x80) >> 8;
            }
            out[3] = ((alphas[0] - alphas[1]) * alphas[2] + (alphas[3] << 8) + 0x80) >> 8;
            // Nine bits, signed, into the next cycle.
            combined = out.map(|v| sext(v as u64 & 0x1FF, 9));
        }
        combined.map(|v| match v & 0x1FF {
            v @ 0..=255 => v as u8,
            256..=383 => 255,
            _ => 0,
        })
    }

    /// One pixel of 1-cycle mode, from its coverage to memory, in the
    /// order of `[W: Pipeline, 1-Cycle Pipeline]`.
    ///
    /// * Without anti-aliasing a pixel is drawn when "the LSB of
    ///   coverage" is set `[W: ibid.]`; which sample point that is, is
    ///   `[R]`: the first, the pixel's own corner. With it, when any is.
    /// * Alpha compare against the blend colour's alpha `[W: Commands,
    ///   Set Other Modes]`.
    /// * Blending happens when forced, or with anti-aliasing on a pixel
    ///   whose coverage added to memory's does not overflow `[W:
    ///   Pipeline]`, `[R]` for "overflow" being a sum of eight or more.
    ///   **It is not built**: the pixel is the blender's first input, as
    ///   a pixel that does not blend is `[W: ibid.]`.
    /// * Memory's coverage is full when the image is not read `[W:
    ///   ibid.]`.
    /// * What is written `[R]`: to a 32-bit image the three channels and,
    ///   in the alpha byte's top three bits, the coverage; to a 16-bit
    ///   one five bits a channel, the coverage's top bit as the sixteenth
    ///   and its other two as the ninth bits; to an 8-bit one, red. And
    ///   the coverage written by `cvg_dest` `[W: Commands, Set Other
    ///   Modes]`: the sum clamped, the sum wrapped, full, or memory's —
    ///   except that clamp without blending writes the pixel's own
    ///   coverage less one `[R]`.
    fn cycle_pixel(&mut self, host: &mut dyn Host, x: i32, y: i32, cvg: u32, first: bool) {
        let aa = self.mode(3);
        if if aa { cvg == 0 } else { !first } {
            return;
        }
        if self.mode(4) || self.mode(5) {
            self.lacks("the Z-buffer");
        }
        if self.mode(12) || self.mode(13) {
            self.lacks("coverage times alpha");
        }
        let addr = self.pixel_addr(x, y);
        let size = self.color_image.size;
        let read = self.mode(6);
        let (mem, mem_cvg) = if !read {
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
        let overflow = cvg + mem_cvg >= 8;
        let force = self.mode(14);
        let blend = force || (aa && !overflow);
        // The combiner is not asked when nothing takes its output, so
        // that what it lacks is reported only when it mattered.
        let p_select = (self.other_modes >> 30 & 3) as u32;
        let blender_takes_it =
            blend && (self.other_modes >> 26 & 3 == 0 || self.other_modes >> 22 & 3 == 0);
        let combined = if p_select == 0 || self.mode(0) || blender_takes_it {
            self.combiner()
        } else {
            [0; 4]
        };
        if self.mode(0) {
            if self.mode(1) {
                self.lacks("alpha compare against a random threshold");
            } else if combined[3] < self.blend[3] {
                return;
            }
        }
        if (self.other_modes >> 38 & 3) != 3 {
            self.lacks("dither");
        }
        let (blend_colour, fog) = (self.blend, self.fog);
        let colour = |sel: u32| match sel {
            0 => [combined[0], combined[1], combined[2]],
            1 => mem,
            2 => [blend_colour[0], blend_colour[1], blend_colour[2]],
            _ => [fog[0], fog[1], fog[2]],
        };
        let mut rgb = colour(p_select);
        if blend {
            // The blender: P · A + M · B, the two factors five bits
            // `[W: Pipeline, Blender]`. B counts one more than its five
            // bits say, so that A and "1 − A" add up to a whole, and the
            // sum loses five bits: `[R]` when written; two results
            // libdragon's tests assert agree (`tests/n64_rdp.rs`), and
            // snapper64's dumps do for the one case of a pixel blended
            // with itself. Forced, there is no division.
            let a = match (self.other_modes >> 26 & 3) as u32 {
                0 => u32::from(combined[3]),
                1 => u32::from(self.fog[3]),
                2 => self.shade_input()[3].clamp(0, 255) as u32,
                _ => 0,
            } >> 3;
            let b = match (self.other_modes >> 18 & 3) as u32 {
                0 => !a & 31,
                1 => mem_cvg << 2,
                2 => 31,
                _ => 0,
            };
            if force {
                let m = colour((self.other_modes >> 22 & 3) as u32);
                for ch in 0..3 {
                    rgb[ch] = ((u32::from(rgb[ch]) * a + u32::from(m[ch]) * (b + 1)) >> 5) as u8;
                }
            } else {
                self.lacks("blending an edge without force_blend, which divides");
            }
        }
        let out_cvg = match (self.other_modes >> 8 & 3) as u32 {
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
    }
}
