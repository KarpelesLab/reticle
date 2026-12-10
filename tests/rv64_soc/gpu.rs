//! What `tests/rv64_soc.rs` needs to check the SoC's GPU from outside:
//! a reference renderer of the commands `sw/gpu_demo.c` and `sw/album.c`
//! put into the ring and of the display's layers, the decoders' frame
//! layout to copy a decoded picture out of RAM, the colour conversion, a
//! reduced JPEG's expected picture, and a decoder of the pixel stream.
//!
//! Everything here is written from `ip/video/gpu2d/README.md` ("Commands",
//! "Clipping", "The arithmetic", "The colour conversion", "Display
//! layers", "Blending", "The pixel stream"), `ip/memory/sdram_burst/README.md`
//! ("The frame layout") and `ip/video/jpeg_dec/README.md` ("A fraction of
//! the size"), after `tests/ip_gpu2d.rs`, which holds the GPU itself to
//! the same definitions byte for byte; nothing is taken from the RTL. Only
//! what `sw/gpu_demo.c` and `sw/album.c` use is here: FILL, COPY,
//! YUV_BLIT, the surfaces, and the display's two layers.

/// RAM's first byte: what the GPU's addresses are counted from.
pub(super) const RAM_BASE: u64 = 0x8000_0000;

/// A surface: pixel (x, y) is the two bytes at `base + y * stride + 2 *
/// x`, little-endian.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Surface {
    pub(super) base: u64,
    pub(super) stride: u32,
    pub(super) w: u32,
    pub(super) h: u32,
}

/// A rectangle as the commands carry it.
#[derive(Clone, Copy, Debug)]
pub(super) struct Rect {
    pub(super) x: i64,
    pub(super) y: i64,
    pub(super) w: i64,
    pub(super) h: i64,
}

/// The memory the renderer draws into: a window of RAM from `base`.
pub(super) struct Mem {
    pub(super) base: u64,
    pub(super) bytes: Vec<u8>,
}

impl Mem {
    fn at(&self, s: &Surface, x: i64, y: i64) -> usize {
        let off = s.base - self.base;
        usize::try_from(off).expect("small")
            + usize::try_from(y * i64::from(s.stride) + 2 * x).expect("inside")
    }

    pub(super) fn px(&self, s: &Surface, x: i64, y: i64) -> u16 {
        let a = self.at(s, x, y);
        u16::from_le_bytes([self.bytes[a], self.bytes[a + 1]])
    }

    fn put(&mut self, s: &Surface, x: i64, y: i64, c: u16) {
        let a = self.at(s, x, y);
        self.bytes[a..a + 2].copy_from_slice(&c.to_le_bytes());
    }

    /// A surface's pixels, row by row.
    pub(super) fn image(&self, s: &Surface) -> Vec<u16> {
        let mut out = Vec::new();
        for y in 0..i64::from(s.h) {
            for x in 0..i64::from(s.w) {
                out.push(self.px(s, x, y));
            }
        }
        out
    }

    /// FILL, clipped to the destination.
    pub(super) fn fill(&mut self, d: &Surface, r: Rect, c: u16) {
        if let Some((r, _, _)) = clip(d, d, r, r.x, r.y) {
            for y in r.y..r.y + r.h {
                for x in r.x..r.x + r.w {
                    self.put(d, x, y, c);
                }
            }
        }
    }

    /// COPY, without a key: as if the whole source were read first.
    pub(super) fn copy(&mut self, d: &Surface, s: &Surface, r: Rect, sx: i64, sy: i64) {
        if let Some((r, sx, sy)) = clip(d, s, r, sx, sy) {
            let mut pix = Vec::new();
            for y in 0..r.h {
                for x in 0..r.w {
                    pix.push(self.px(s, sx + x, sy + y));
                }
            }
            let mut k = 0;
            for y in 0..r.h {
                for x in 0..r.w {
                    self.put(d, r.x + x, r.y + y, pix[k]);
                    k += 1;
                }
            }
        }
    }

    /// YUV_BLIT of a whole decoded picture's rectangle `src`, which the
    /// demo always keeps inside the picture and narrow enough.
    pub(super) fn yuv_blit(
        &mut self,
        d: &Surface,
        pic: &Pic,
        dst: Rect,
        src: Rect,
        bil: bool,
        mat: u32,
    ) {
        if dst.w == 0 || dst.h == 0 || src.w == 0 || src.h == 0 {
            return;
        }
        assert!(
            src.x >= 0
                && src.y >= 0
                && src.x + src.w <= i64::from(pic.w)
                && src.y + src.h <= i64::from(pic.h),
            "the script blits outside the picture"
        );
        let k = ycc_constants(mat);
        let get = |x: i64, y: i64| pic.rgb(src.x + x, src.y + y, mat, &k);
        for (x, y, c) in resample(d, dst, src, bil, &get) {
            self.put(d, x, y, c);
        }
    }
}

/// One display layer (README, "Display layers"): a window onto an RGB565
/// surface at a 16.16 origin and 1.16 steps, with an alpha.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub(super) struct Layer {
    pub(super) en: bool,
    pub(super) bil: bool,
    pub(super) alpha: u8,
    pub(super) surface: Option<Surface>,
    /// The origin, signed 16.16, and the steps, 1.16.
    pub(super) ox: i32,
    pub(super) oy: i32,
    pub(super) sx: u32,
    pub(super) sy: u32,
}

/// The layer mode's configuration: the background and the two layers,
/// 1 over 0.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub(super) struct Layers {
    pub(super) bg: u16,
    pub(super) l: [Layer; 2],
}

/// The blend of a source pixel over another with an 8-bit alpha (README,
/// "Blending"): the weight `a + (a >> 7)`, each channel at its own width,
/// rounded once.
pub(super) fn mix(src: u16, under: u16, a: u8) -> u16 {
    let w = u32::from(a) + u32::from(a >> 7);
    let ch = |sh: u32, m: u16| {
        let (s, o) = (u32::from((src >> sh) & m), u32::from((under >> sh) & m));
        u16::try_from((w * s + (256 - w) * o + 128) >> 8).expect("a channel") << sh
    };
    ch(11, 31) | ch(5, 63) | ch(0, 31)
}

impl Layer {
    /// Its sample for output pixel (i, j), or `None` where it does not
    /// cover it (README, "Display layers", "The arithmetic").
    fn sample(&self, mem: &Mem, i: i64, j: i64) -> Option<u16> {
        let s = self.surface?;
        if !self.en || s.w == 0 || s.h == 0 {
            return None;
        }
        let u = i64::from(self.ox) + i64::from(self.sx >> 1) + i * i64::from(self.sx);
        let v = i64::from(self.oy) + i64::from(self.sy >> 1) + j * i64::from(self.sy);
        let (w, h) = (i64::from(s.w), i64::from(s.h));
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
        let n = [
            mem.px(&s, x0, y0),
            mem.px(&s, x1, y0),
            mem.px(&s, x0, y1),
            mem.px(&s, x1, y1),
        ];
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
    fn pixel(&self, mem: &Mem, i: i64, j: i64) -> u16 {
        let mut c = self.bg;
        for l in &self.l {
            if let Some(p) = l.sample(mem, i, j) {
                c = mix(p, c, l.alpha);
            }
        }
        c
    }

    /// The whole w x h frame the display composes from `mem`.
    pub(super) fn frame(&self, mem: &Mem, w: u32, h: u32) -> Vec<u16> {
        let mut out = Vec::with_capacity((w * h) as usize);
        for j in 0..i64::from(h) {
            for i in 0..i64::from(w) {
                out.push(self.pixel(mem, i, j));
            }
        }
        out
    }
}

/// COPY's and FILL's clip (README, "Clipping").
fn clip(d: &Surface, s: &Surface, r: Rect, sx: i64, sy: i64) -> Option<(Rect, i64, i64)> {
    let ox = 0.max(-r.x).max(-sx);
    let oy = 0.max(-r.y).max(-sy);
    let (dx, sx, dy, sy) = (r.x + ox, sx + ox, r.y + oy, sy + oy);
    let w = (r.w - ox).min(i64::from(d.w) - dx).min(i64::from(s.w) - sx);
    let h = (r.h - oy).min(i64::from(d.h) - dy).min(i64::from(s.h) - sy);
    (w > 0 && h > 0).then_some((Rect { x: dx, y: dy, w, h }, sx, sy))
}

/// One destination coordinate's sample (README, "The arithmetic"): the
/// first source position, whether the second is the same (clamped), and
/// the 8-bit fraction.
fn sample(step: u64, i: i64, size: i64, bil: bool) -> (i64, bool, u64) {
    let u = i64::try_from(step / 2 + u64::try_from(i).expect("non-negative") * step).expect("fits");
    if !bil {
        return (u >> 16, true, 0);
    }
    let v = u - 32768;
    let x0 = v >> 16;
    let f = u64::try_from((v >> 8) & 255).expect("a byte");
    if v < 0 {
        (0, true, f)
    } else {
        (x0, x0 == size - 1, f)
    }
}

/// One channel of the bilinear blend, rounded once.
fn blend(c: [u64; 4], fx: u64, fy: u64) -> u64 {
    (c[0] * (256 - fx) * (256 - fy)
        + c[1] * fx * (256 - fy)
        + c[2] * (256 - fx) * fy
        + c[3] * fx * fy
        + 32768)
        >> 16
}

/// SCALE's resampling of a source given as `get(x, y)` relative to the
/// source rectangle into the destination rectangle, clipped to `d`.
fn resample(
    d: &Surface,
    dst: Rect,
    src: Rect,
    bil: bool,
    get: &dyn Fn(i64, i64) -> u16,
) -> Vec<(i64, i64, u16)> {
    let step_x = (u64::try_from(src.w).expect("w") << 16) / u64::try_from(dst.w).expect("w");
    let step_y = (u64::try_from(src.h).expect("h") << 16) / u64::try_from(dst.h).expect("h");
    let (i0, i1) = (0.max(-dst.x), dst.w.min(i64::from(d.w) - dst.x));
    let (j0, j1) = (0.max(-dst.y), dst.h.min(i64::from(d.h) - dst.y));
    let mut out = Vec::new();
    for j in j0..j1 {
        let (y0, ys, fy) = sample(step_y, j, src.h, bil);
        let y1 = if ys { y0 } else { y0 + 1 };
        for ii in i0..i1 {
            let (x0, xs, fx) = sample(step_x, ii, src.w, bil);
            let x1 = if xs { x0 } else { x0 + 1 };
            let n = [get(x0, y0), get(x1, y0), get(x0, y1), get(x1, y1)];
            let ch = |sh: u32, m: u16| {
                let c = n.map(|p| u64::from((p >> sh) & m));
                u16::try_from(blend(c, fx, fy)).expect("a channel") << sh
            };
            out.push((dst.x + ii, dst.y + j, ch(11, 31) | ch(5, 63) | ch(0, 31)));
        }
    }
    out
}

/// The conversion's constants for a matrix (`[16]` BT.709, `[17]` full
/// range): KY, KRV, KGU, KGV, KBU, the real coefficients times 4096
/// rounded, computed from Kr and Kb (README, "The colour conversion").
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
        #[allow(clippy::cast_possible_truncation, reason = "in range by the assertion")]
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

/// The README's conversion of one pixel, to RGB565.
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

/// `frame_addr`'s layout (`ip/memory/sdram_burst/README.md`): luma tiles
/// of 32 x 32 across and down.
#[derive(Clone, Copy, Debug)]
pub(super) struct Layout {
    pub(super) tw: u32,
    pub(super) th: u32,
}

impl Layout {
    /// Rows of luma, rows of a chroma plane, and tile quads across for
    /// luma and for chroma.
    fn rows(self) -> (u32, u32, u32, u32) {
        let twq = self.tw.div_ceil(4);
        let ctwq = self.tw.div_ceil(2).div_ceil(4);
        (self.th * twq, self.th.div_ceil(2) * ctwq, twq, ctwq)
    }

    pub(super) fn frame_rows(self) -> u32 {
        let (l, c, _, _) = self.rows();
        l + 2 * c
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
pub(super) struct Pic {
    pub(super) dec: u32,
    pub(super) w: u32,
    pub(super) h: u32,
    /// 0 grey, 1 4:2:0, 2 4:2:2, 3 4:4:4.
    pub(super) fmt: u32,
    pub(super) poc: u32,
    planes: [Vec<u8>; 3],
    dims: [(u32, u32); 3],
}

fn chroma_dims(fmt: u32, w: u32, h: u32) -> (u32, u32) {
    match fmt {
        0 => (0, 0),
        1 => (w.div_ceil(2), h.div_ceil(2)),
        2 => (w.div_ceil(2), h),
        _ => (w, h),
    }
}

/// What the GPU said of the picture it took, from its engine's outputs.
pub(super) struct Taken {
    pub(super) dec: u32,
    pub(super) slot: u32,
    pub(super) w: u32,
    pub(super) h: u32,
    pub(super) fmt: u32,
    pub(super) poc: u32,
}

impl Pic {
    /// The picture's planes out of the decoder's frame region, which
    /// starts at `fbase`; `byte(a)` reads RAM at offset `a`. (No crop
    /// origin: JPEG and MPEG-2 have none.)
    pub(super) fn snapshot(byte: &dyn Fn(u64) -> u8, layout: Layout, fbase: u64, t: &Taken) -> Pic {
        let dims = [
            (t.w, t.h),
            chroma_dims(t.fmt, t.w, t.h),
            chroma_dims(t.fmt, t.w, t.h),
        ];
        let planes = [0, 1, 2].map(|p| {
            let (pw, ph) = dims[p];
            let mut v = Vec::new();
            for y in 0..ph {
                for x in 0..pw {
                    let a = fbase - RAM_BASE + 2 * layout.word(t.slot, p, x, y) + u64::from(x & 1);
                    v.push(byte(a));
                }
            }
            v
        });
        Pic {
            dec: t.dec,
            w: t.w,
            h: t.h,
            fmt: t.fmt,
            poc: t.poc,
            planes,
            dims,
        }
    }

    fn at(&self, p: usize, x: u32, y: u32) -> u8 {
        self.planes[p][(y * self.dims[p].0 + x) as usize]
    }

    /// Pixel (x, y) in RGB565: luma at the pixel, the chroma sample that
    /// covers it, 128 for grey.
    fn rgb(&self, x: i64, y: i64, mat: u32, k: &[i64; 5]) -> u16 {
        let lx = u32::try_from(x).expect("inside");
        let ly = u32::try_from(y).expect("inside");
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

    /// The planes one after another, as ffmpeg writes raw video.
    pub(super) fn planes(&self) -> Vec<u8> {
        self.planes.concat()
    }
}

/// A plane of `w` x `h` averaged over squares of `s`, rounded to the
/// nearest: what a reduced decode stands for (jpeg_dec's README, "A
/// fraction of the size": "a box filter of the whole-size picture").
/// Sizes here are multiples of `s`.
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

/// ffmpeg's whole 4:2:0 picture of `w` x `h` (raw planes, as committed
/// beside each JPEG) averaged to 1/s, plane by plane, as `Pic::planes`
/// lays them out.
pub(super) fn ffmpeg_reduced(yuv: &[u8], w: usize, h: usize, s: usize) -> Vec<u8> {
    let (cw, ch) = (w / 2, h / 2);
    let mut out = box_down(&yuv[..w * h], w, h, s);
    out.extend(box_down(&yuv[w * h..w * h + cw * ch], cw, ch, s));
    out.extend(box_down(&yuv[w * h + cw * ch..], cw, ch, s));
    out
}

/// The largest difference between two runs of samples.
pub(super) fn max_diff(a: &[u8], b: &[u8]) -> u8 {
    a.iter()
        .zip(b)
        .map(|(x, y)| x.abs_diff(*y))
        .max()
        .unwrap_or(0)
}

/// The raster the GPU was built with (gpu2d's `H_*`, `V_*`), syncs active
/// low.
#[derive(Clone, Copy, Debug)]
pub(super) struct Raster {
    pub(super) h: [u64; 4],
    pub(super) v: [u64; 4],
}

/// The display client: the stream decoded a pixel clock at a time, every
/// `de`, `hs`, `vs`, `sof` and `sol` held to the raster, and every frame
/// recorded from its first `sof` on.
pub(super) struct Display {
    raster: Raster,
    /// Pixel clocks since the first start of frame.
    k: Option<u64>,
    current: Vec<u16>,
    pub(super) frames: Vec<Vec<u16>>,
    pub(super) error: Option<String>,
}

impl Display {
    pub(super) fn new(raster: Raster) -> Display {
        Display {
            raster,
            k: None,
            current: Vec::new(),
            frames: Vec::new(),
            error: None,
        }
    }

    /// One pixel clock's outputs: (de, hs, vs, sof, sol, pixel).
    pub(super) fn sample(
        &mut self,
        de: bool,
        hs: bool,
        vs: bool,
        sof: bool,
        sol: bool,
        pixel: u16,
    ) {
        if self.error.is_some() {
            return;
        }
        if self.k.is_none() {
            if !sof {
                return;
            }
            self.k = Some(0);
        }
        let k = self.k.expect("started");
        let [ha, hfp, hsw, hbp] = self.raster.h;
        let [va, vfp, vsw, vbp] = self.raster.v;
        let (ht, vt) = (ha + hfp + hsw + hbp, va + vfp + vsw + vbp);
        let (hp, vp) = (k % ht, (k / ht) % vt);
        let want = (
            hp < ha && vp < va,
            hp >= ha + hfp && hp < ha + hfp + hsw,
            vp >= va + vfp && vp < va + vfp + vsw,
            hp == 0 && vp == 0,
            hp == 0 && vp < va,
        );
        let got = (de, !hs, !vs, sof, sol);
        if got != want {
            self.error = Some(format!(
                "pixel clock {k} ({hp}, {vp}): (de, hs, vs, sof, sol) {got:?}, not {want:?}"
            ));
            return;
        }
        if de {
            self.current.push(pixel);
            if self.current.len() as u64 == ha * va {
                self.frames.push(std::mem::take(&mut self.current));
            }
        }
        self.k = Some(k + 1);
    }
}

/// Holds the frames shown to the pictures expected: each frame, from the
/// first that is not the border on, must be one of `images` — the one
/// shown last or the next — so that every picture is shown, whole, in
/// order, none skipped, and nothing else is. Frames before the first
/// picture must be the display's `border`, everywhere. The frame the
/// stream ends in the middle of is not recorded.
pub(super) fn frames_are_the_pictures(
    frames: &[Vec<u16>],
    images: &[Vec<u16>],
    border: u16,
) -> Result<Vec<usize>, String> {
    let mut next = 0;
    // How many frames showed each picture.
    let mut shown = vec![0; images.len()];
    for (k, f) in frames.iter().enumerate() {
        if next < images.len() && *f == images[next] {
            shown[next] += 1;
            next += 1;
        } else if next > 0 && *f == images[next - 1] {
            shown[next - 1] += 1;
        } else if next == 0 && f.iter().all(|&p| p == border) {
        } else {
            let at = |img: &Vec<u16>| {
                f.iter()
                    .zip(img)
                    .position(|(a, b)| a != b)
                    .map_or(String::from("none"), |p| p.to_string())
            };
            return Err(format!(
                "frame {k} is not picture {} (first pixel differing {}){}: a wrong, torn or \
                 unfinished frame; {} pictures of {} shown before it",
                next.min(images.len() - 1),
                images.get(next).map_or(String::from("-"), at),
                if next > 0 {
                    format!(
                        ", nor picture {} (first pixel differing {})",
                        next - 1,
                        at(&images[next - 1])
                    )
                } else {
                    String::new()
                },
                next,
                images.len()
            ));
        }
    }
    if next != images.len() {
        return Err(format!(
            "{next} of {} pictures shown in {} frames",
            images.len(),
            frames.len()
        ));
    }
    Ok(shown)
}
