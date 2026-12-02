//! The VR4300 as a program: `tools/vr4300_model.py` transcribed.
//!
//! One instruction per [`Cpu::step`], no pipeline, no caches, no clock.
//! Everything the Python model says about where a behaviour came from —
//! manual, measured, chosen — applies here line for line, and is not
//! repeated: this file is held to that one by the committed corpus
//! (`the_executor_runs_the_corpus_as_the_model_does`), and is not a second
//! opinion on anything.
//!
//! With [`Cpu::fpu`] clear every CP1 instruction is Coprocessor
//! Unusable — the processor the integer corpus, and the RTL so far, is;
//! with it set they go to [`super::fpu`], as the model's do with its own
//! `fpu` set.

use std::cell::Cell;

use super::fpu::{self, Fpu};

/// What the processor reads and writes: the RTL's bus, without its
/// handshake. An address is physical.
pub trait Bus {
    /// A whole word: the one `pa` is in. The low two bits of `pa` are
    /// the RTL's `bus_lo` — where in the word a byte or a halfword load
    /// is, zero for everything else — and a memory ignores them; the
    /// cartridge bus does not.
    fn read(&mut self, pa: u32) -> u32;
    /// A write of the lanes `be` enables; bit 3 enables bits 31:24, the
    /// byte at the lowest address. `data` is the whole word the processor
    /// drives, which some devices take without looking at `be`. `pa` is a
    /// multiple of four.
    fn write(&mut self, pa: u32, data: u32, be: u8);
    /// The same for the second half of a doubleword store, which the RTL
    /// marks with `bus_size` 3 at an address with bit 2 set. To a memory
    /// it is a write like any other; a device may take only the first.
    fn write_second(&mut self, pa: u32, data: u32, be: u8) {
        self.write(pa, data, be);
    }
}

/// What one step did: the model's event, and what `dbg_*` shows on the
/// RTL.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Event {
    /// An exception, interrupt or NMI was taken at `pc`.
    pub trap: bool,
    /// The address of the instruction.
    pub pc: u64,
    /// The register it wrote, or zero.
    pub reg: u64,
    /// The value written.
    pub value: u64,
}

// Exception codes.
const INT: u32 = 0;
const MOD: u32 = 1;
const TLBL: u32 = 2;
const TLBS: u32 = 3;
const ADEL: u32 = 4;
const ADES: u32 = 5;
const SYS: u32 = 8;
const BP: u32 = 9;
const RI: u32 = 10;
const CPU: u32 = 11;
const OV: u32 = 12;
const TR: u32 = 13;
/// Floating-point exception.
pub const FPE: u32 = 15;

const ST_IE: u32 = 1;
const ST_EXL: u32 = 2;
const ST_ERL: u32 = 4;
const ST_UX: u32 = 0x20;
const ST_SX: u32 = 0x40;
const ST_KX: u32 = 0x80;
const ST_BEV: u32 = 1 << 22;
const ST_SR: u32 = 1 << 20;
/// `Status.FR`: the odd floating-point registers exist on their own.
pub const ST_FR: u32 = 1 << 26;
const ST_CU1: u32 = 1 << 29;

const INDEX_MASK: u32 = 0x8000_003F;
const ENTRYLO_MASK: u32 = 0x3FFF_FFFF;
const ENTRYLO_TLB_MASK: u64 = 0x03FF_FFFE;
const ENTRYHI_MASK: u64 = 0xC000_00FF_FFFF_E0FF;
const PAGEMASK_MASK: u32 = 0x01FF_E000;
const STATUS_MASK: u32 = 0xFFF7_FFFF;
const CONFIG_MASK: u32 = 0x0F00_800F;
const CONFIG_FIXED: u32 = 0x7006_6460;
const CONFIG_RESET: u32 = 0x7006_E463;
const PRID: u32 = 0x0000_0B22;
const CONTEXT_PTE: u64 = 0xFFFF_FFFF_FF80_0000;
const XCONTEXT_PTE: u64 = 0xFFFF_FFFE_0000_0000;
const VPN_MASK: u64 = 0xC000_00FF_FFFF_E000;

/// The instruction cache: 16 KiB in lines of eight words.
const IC_LINES: usize = 512;
/// The data cache: 8 KiB in lines of four words.
const DC_LINES: usize = 512;
const TAG_VALID: u32 = 1 << 31;
const TAG_DIRTY: u32 = 1 << 30;
const TAG_FRAME: u32 = 0xF_FFFF;

/// The reset vector.
pub const RESET_PC: u64 = 0xFFFF_FFFF_BFC0_0000;

/// An exception the instruction in flight raises.
#[derive(Clone, Copy, Debug)]
pub struct Exc {
    code: u32,
    badv: Option<u64>,
    ce: u32,
    refill: bool,
    xtlb: bool,
}

impl Exc {
    /// An exception with nothing but its code.
    pub fn new(code: u32) -> Exc {
        Exc {
            code,
            badv: None,
            ce: 0,
            refill: false,
            xtlb: false,
        }
    }
    fn addr(code: u32, va: u64) -> Exc {
        Exc {
            badv: Some(va),
            ..Exc::new(code)
        }
    }
    fn cop(code: u32, ce: u32) -> Exc {
        Exc {
            ce,
            ..Exc::new(code)
        }
    }
}

/// The low word of `v`, sign-extended.
fn sx32(v: u64) -> u64 {
    v as u32 as i32 as i64 as u64
}

#[derive(Clone, Copy, Default)]
struct TlbEntry {
    mask: u64,
    hi: u64,
    g: bool,
    lo: [u64; 2],
}

/// What an address is in the current mode.
enum Segment {
    Bad,
    Direct(u32),
    /// Through the TLB; the flag is "a refill uses the XTLB vector".
    Mapped(bool),
}

/// The processor's whole state.
pub struct Cpu {
    /// The general registers; number zero stays zero.
    pub gpr: [u64; 32],
    /// HI.
    pub hi: u64,
    /// LO.
    pub lo: u64,
    /// The address of the next instruction to run.
    pub pc: u64,
    /// And of the one after it.
    pub npc: u64,
    bd: bool,
    bpc: u64,
    llbit: bool,
    /// The five interrupt pins, `Cause.IP2` in bit 0. Level sensitive.
    pub irq: u8,
    /// Set to request an NMI; the next step takes it and clears this.
    pub nmi: bool,
    /// Whether CP1 exists. Clear, this is the Python model exactly.
    pub fpu: bool,
    /// CP1's registers.
    pub cp1: Fpu,
    /// Whether the two caches exist. Clear, every access goes to the bus,
    /// which is the Python model's corpus exactly.
    pub cache: bool,
    /// The address the last translation was of, and whether what it
    /// reached is cached: the caches are indexed by the one and used
    /// according to the other.
    xl: Cell<(u64, bool)>,
    ic_data: Vec<u32>,
    /// Bit 31 valid, bits 19:0 the frame.
    ic_tag: Vec<u32>,
    dc_data: Vec<u32>,
    /// Bit 31 valid, bit 30 dirty, bits 19:0 the frame.
    dc_tag: Vec<u32>,
    index: u32,
    random: u32,
    entrylo: [u32; 2],
    context: u64,
    pagemask: u32,
    wired: u32,
    wired_late: bool,
    badvaddr: u64,
    /// CP0 Count.
    pub count: u32,
    entryhi: u64,
    compare: u32,
    /// CP0 Status.
    pub status: u32,
    cause: u32,
    epc: u64,
    config: u32,
    lladdr: u32,
    watchlo: u32,
    watchhi: u32,
    xcontext: u64,
    perr: u32,
    taglo: u32,
    errorepc: u64,
    latch: u64,
    cp2: u64,
    tlb: [TlbEntry; 32],
    count_written: bool,
    compare_written: bool,
}

impl Default for Cpu {
    fn default() -> Cpu {
        Cpu::new()
    }
}

impl Cpu {
    /// A processor at cold reset.
    pub fn new() -> Cpu {
        Cpu {
            gpr: [0; 32],
            hi: 0,
            lo: 0,
            pc: RESET_PC,
            npc: RESET_PC + 4,
            bd: false,
            bpc: 0,
            llbit: false,
            irq: 0,
            nmi: false,
            fpu: false,
            cp1: Fpu::default(),
            cache: false,
            xl: Cell::new((0, false)),
            ic_data: vec![0; IC_LINES * 8],
            ic_tag: vec![0; IC_LINES],
            dc_data: vec![0; DC_LINES * 4],
            dc_tag: vec![0; DC_LINES],
            index: 0,
            random: 31,
            entrylo: [0; 2],
            context: 0,
            pagemask: 0,
            wired: 0,
            wired_late: false,
            badvaddr: 0,
            count: 0,
            entryhi: 0,
            compare: 0,
            status: ST_BEV | ST_ERL,
            cause: 0,
            epc: 0,
            config: CONFIG_RESET,
            lladdr: 0,
            watchlo: 0,
            watchhi: 0,
            xcontext: 0,
            perr: 0,
            taglo: 0,
            errorepc: 0,
            latch: 0,
            cp2: 0,
            tlb: [TlbEntry::default(); 32],
            count_written: false,
            compare_written: false,
        }
    }

    /// Puts the program counter at `pc`, outside any delay slot.
    pub fn jump(&mut self, pc: u64) {
        self.pc = pc;
        self.npc = pc.wrapping_add(4);
        self.bd = false;
    }

    // -- addresses ---------------------------------------------------------

    /// 0 kernel, 1 supervisor, 2 user.
    /// Reverse endian: what to XOR the low bits of an access's address
    /// with. `Status.RE` in user mode makes memory little-endian, which on
    /// a big-endian bus is the byte at address A being the one at `A ^ 7`,
    /// the halfword the one at `A ^ 6`, the word — an instruction too —
    /// the one at `A ^ 4`, and the doubleword where it was; the unaligned
    /// loads and stores are their big-endian selves at `A ^ 7` `[T:
    /// endian_re/mod.rs]`. An exception reports the address the program
    /// used, and a cache line holds memory as memory has it, which both
    /// follow from changing only the address after it is translated.
    fn rev(&self, size: u32) -> u32 {
        if (self.status >> 25) & 1 != 0 && self.mode() == 2 {
            8 - size
        } else {
            0
        }
    }

    /// Translates `va`, then applies `rev` to it and to what it became.
    fn xlate(&mut self, va: u64, write: bool, size: u32) -> Result<(u64, u32), Exc> {
        let pa = self.translate(va, write)?;
        let x = self.rev(size);
        Ok((va ^ u64::from(x), pa ^ x))
    }

    fn mode(&self) -> u32 {
        if self.status & (ST_EXL | ST_ERL) != 0 {
            return 0;
        }
        match self.status >> 3 & 3 {
            0 => 0,
            1 => 1,
            _ => 2,
        }
    }

    fn wide_ok(&self) -> bool {
        match self.mode() {
            0 => true,
            1 => self.status & ST_SX != 0,
            _ => self.status & ST_UX != 0,
        }
    }

    fn wide(&self) -> Result<(), Exc> {
        if self.wide_ok() {
            Ok(())
        } else {
            Err(Exc::new(RI))
        }
    }

    fn segment(&self, va: u64) -> Segment {
        let st = self.status;
        let m = self.mode();
        let top = va >> 62;
        let low40 = va & 0x3FFF_FF00_0000_0000 == 0;
        let ux = st & ST_UX != 0;
        let sxb = st & ST_SX != 0;
        let kx = st & ST_KX != 0;
        if m == 2 {
            let ok = if ux { top == 0 && low40 } else { va >> 31 == 0 };
            return if ok {
                Segment::Mapped(ux)
            } else {
                Segment::Bad
            };
        }
        if m == 1 {
            if sxb {
                if top <= 1 && low40 {
                    return Segment::Mapped(sxb);
                }
            } else if va >> 31 == 0 {
                return Segment::Mapped(sxb);
            }
            let csseg = (0xFFFF_FFFF_C000_0000..=0xFFFF_FFFF_DFFF_FFFF).contains(&va);
            return if csseg {
                Segment::Mapped(sxb)
            } else {
                Segment::Bad
            };
        }
        if kx {
            match top {
                0 => {
                    if !low40 {
                        return Segment::Bad;
                    }
                    if st & ST_ERL != 0 && va >> 31 == 0 {
                        return Segment::Direct(va as u32);
                    }
                    return Segment::Mapped(kx);
                }
                1 => {
                    return if low40 {
                        Segment::Mapped(kx)
                    } else {
                        Segment::Bad
                    };
                }
                2 => {
                    if va & 0x07FF_FFFF_0000_0000 != 0 {
                        return Segment::Bad;
                    }
                    return Segment::Direct(va as u32);
                }
                _ => {
                    if va <= 0xC000_00FF_7FFF_FFFF {
                        return Segment::Mapped(kx);
                    }
                    if va < 0xFFFF_FFFF_8000_0000 {
                        return Segment::Bad;
                    }
                }
            }
        } else if va != sx32(va) {
            return Segment::Bad;
        }
        let low = va as u32;
        if low < 0x8000_0000 {
            if st & ST_ERL != 0 {
                return Segment::Direct(low);
            }
            return Segment::Mapped(kx);
        }
        if low < 0xA000_0000 {
            return Segment::Direct(low - 0x8000_0000);
        }
        if low < 0xC000_0000 {
            return Segment::Direct(low - 0xA000_0000);
        }
        Segment::Mapped(kx)
    }

    fn tlb_match(&self, va: u64) -> Option<usize> {
        let asid = self.entryhi & 0xFF;
        self.tlb
            .iter()
            .position(|e| (va ^ e.hi) & VPN_MASK & !e.mask == 0 && (e.g || e.hi & 0xFF == asid))
    }

    fn translate(&self, va: u64, write: bool) -> Result<u32, Exc> {
        let xtlb = match self.segment(va) {
            Segment::Bad => return Err(Exc::addr(if write { ADES } else { ADEL }, va)),
            Segment::Direct(pa) => {
                // Of the unmapped segments kseg0 is cached, unless Config.K0
                // says not (manual, table 5-6); kseg1 and kuseg under ERL
                // never. The 64-bit one by bits 61:59 of the address is
                // `[R]`: recalled of the R4000, not found in this manual.
                let low = va as u32;
                let cached = if va != sx32(va) {
                    va >> 62 == 2 && va >> 59 & 7 != 2
                } else {
                    (0x8000_0000..0xA000_0000).contains(&low) && self.config & 7 != 2
                };
                self.xl.set((va, cached));
                return Ok(pa);
            }
            Segment::Mapped(x) => x,
        };
        let code = if write { TLBS } else { TLBL };
        let Some(i) = self.tlb_match(va) else {
            return Err(Exc {
                refill: true,
                xtlb,
                ..Exc::addr(code, va)
            });
        };
        let e = &self.tlb[i];
        let mut k = 0;
        while k < 6 && e.mask >> (13 + 2 * k) & 1 != 0 {
            k += 1;
        }
        let lo = e.lo[(va >> (12 + 2 * k) & 1) as usize];
        if lo & 2 == 0 {
            return Err(Exc::addr(code, va));
        }
        if write && lo & 4 == 0 {
            return Err(Exc::addr(MOD, va));
        }
        let off = (1u64 << (12 + 2 * k)) - 1;
        // A page's own cache attribute: 2 is uncached (manual, table 5-6).
        self.xl.set((va, lo >> 3 & 7 != 2));
        Ok((((lo >> 6 & 0xF_FFFF) << 12 & !off) | (va & off)) as u32)
    }

    // -- the caches -------------------------------------------------------
    //
    // From the manual, read for this (U10504EJ7V0UM00), and where a line
    // says *measured* from n64-systemtest's `cop0/*cache*.rs`, all nine of
    // which pass on this:
    //
    // * 16 KiB of instruction cache and 8 KiB of data cache, each direct
    //   mapped, indexed by the virtual address and tagged with the
    //   physical one (chapter 1, the internal blocks);
    // * lines of eight words and of four (11.2), found by VA(13:5) and
    //   VA(12:4) (11.2.3);
    // * a store goes into the cache and reaches memory only when its line
    //   is replaced or a CACHE instruction writes it back, and a store
    //   that misses loads the line first (11.3.1, 11.3.2) — measured;
    // * what each CACHE operation does (chapter 16, CACHE) — measured for
    //   all of them but as said below;
    // * TagLo's PState, 3 for a valid data line and 2 for a valid
    //   instruction line, and a data line stored with 3 being dirty and
    //   with 2 clean (figure 5-18 and its cautions) — the read values
    //   measured;
    // * kseg0 cached unless Config.K0 is 2, a page unless its EntryLo.C is
    //   (table 5-6).
    //
    // Each of nine rules here was broken in turn and the ROM run. It
    // caught six, three of them by not finishing at all. It did not
    // notice **Config.K0 being ignored, Create_Dirty_Exclusive leaving
    // the line clean, or Hit_Write_Back leaving it dirty**: those three
    // are the manual's word alone.
    //
    // One place departs from the manual's words: it says
    // Index_Write_Back_Invalidate writes a line back "if the state is not
    // Invalid". Here only a dirty line is written, as on every other
    // path, because a clean line that memory has since moved on from
    // would otherwise undo a DMA. `[chosen]`; the ROM passes either way.

    /// An instruction through the instruction cache.
    fn fetch<B: Bus>(&mut self, bus: &mut B, pa: u32) -> u32 {
        let (va, cached) = self.xl.get();
        if !(self.cache && cached) {
            return bus.read(pa);
        }
        let line = (va >> 5) as usize % IC_LINES;
        if self.ic_tag[line] != TAG_VALID | pa >> 12 {
            self.ic_fill(bus, line, pa);
        }
        self.ic_data[line * 8 + (pa as usize >> 2 & 7)]
    }

    fn ic_fill<B: Bus>(&mut self, bus: &mut B, line: usize, pa: u32) {
        for i in 0..8 {
            self.ic_data[line * 8 + i] = bus.read((pa & !31) + 4 * i as u32);
        }
        self.ic_tag[line] = TAG_VALID | pa >> 12;
    }

    /// Where a data line is in memory: its frame, and the line's own
    /// place in the page.
    fn dc_home(&self, line: usize) -> u32 {
        (self.dc_tag[line] & TAG_FRAME) << 12 | (line as u32 & 0xFF) << 4
    }

    fn dc_write_back<B: Bus>(&mut self, bus: &mut B, line: usize) {
        let home = self.dc_home(line);
        for i in 0..4 {
            bus.write(home + 4 * i as u32, self.dc_data[line * 4 + i], 0xF);
        }
        self.dc_tag[line] &= !TAG_DIRTY;
    }

    /// Makes the data line for `pa` the one in the cache: what was there,
    /// if it was written to, goes to memory first.
    fn dc_line<B: Bus>(&mut self, bus: &mut B, pa: u32) -> usize {
        let line = (self.xl.get().0 >> 4) as usize % DC_LINES;
        let tag = self.dc_tag[line];
        if tag & TAG_VALID == 0 || tag & TAG_FRAME != pa >> 12 {
            if tag & TAG_VALID != 0 && tag & TAG_DIRTY != 0 {
                self.dc_write_back(bus, line);
            }
            for i in 0..4 {
                self.dc_data[line * 4 + i] = bus.read((pa & !15) + 4 * i as u32);
            }
            self.dc_tag[line] = TAG_VALID | pa >> 12;
        }
        line
    }

    /// A word of data, through the data cache where the address is cached.
    fn rd<B: Bus>(&mut self, bus: &mut B, pa: u32) -> u32 {
        if !(self.cache && self.xl.get().1) {
            return bus.read(pa);
        }
        let line = self.dc_line(bus, pa);
        self.dc_data[line * 4 + (pa as usize >> 2 & 3)]
    }

    /// A store. Into the cache it only makes the line dirty: memory has it
    /// when the line is written back.
    fn wr<B: Bus>(&mut self, bus: &mut B, pa: u32, data: u32, be: u8) {
        if !(self.cache && self.xl.get().1) {
            return bus.write(pa, data, be);
        }
        let line = self.dc_line(bus, pa);
        let mut mask = 0u32;
        for lane in 0..4 {
            if be >> lane & 1 != 0 {
                mask |= 0xFF << (8 * lane);
            }
        }
        let word = &mut self.dc_data[line * 4 + (pa as usize >> 2 & 3)];
        *word = (*word & !mask) | (data & mask);
        self.dc_tag[line] |= TAG_DIRTY;
    }

    /// The second half of a doubleword store.
    fn wr2<B: Bus>(&mut self, bus: &mut B, pa: u32, data: u32, be: u8) {
        if self.cache && self.xl.get().1 {
            self.wr(bus, pa, data, be);
        } else {
            bus.write_second(pa, data, be);
        }
    }

    /// The CACHE instruction: bits 17:16 say which cache, 20:18 what to do
    /// (manual, chapter 16, CACHE).
    fn cache_op<B: Bus>(&mut self, bus: &mut B, what: u32, va: u64) -> Result<(), Exc> {
        let data = what & 3 == 1;
        if what & 2 != 0 {
            return Ok(()); // neither cache
        }
        let line = if data {
            (va >> 4) as usize % DC_LINES
        } else {
            (va >> 5) as usize % IC_LINES
        };
        let oper = what >> 2;
        // The operations that are about an address and not a line number
        // translate it, and can fault as a load would.
        let pa = if oper >= 3 {
            self.translate(va, false)?
        } else {
            0
        };
        if data {
            let tag = self.dc_tag[line];
            let valid = tag & TAG_VALID != 0;
            let hit = valid && tag & TAG_FRAME == pa >> 12;
            match oper {
                // Index Write Back Invalidate.
                0 => {
                    if valid && tag & TAG_DIRTY != 0 {
                        self.dc_write_back(bus, line);
                    }
                    self.dc_tag[line] &= TAG_FRAME;
                }
                // Index Load Tag: a valid data line's state reads 3.
                1 => self.taglo = (tag & TAG_FRAME) << 8 | if valid { 0xC0 } else { 0 },
                // Index Store Tag: a state of 2 is a clean line and of 3 a
                // dirty one (figure 5-18's cautions).
                2 => {
                    self.dc_tag[line] = (self.taglo >> 8 & TAG_FRAME)
                        | match self.taglo >> 6 & 3 {
                            2 => TAG_VALID,
                            3 => TAG_VALID | TAG_DIRTY,
                            _ => 0,
                        };
                }
                // Create Dirty Exclusive: the line is this address's and
                // is dirty, without being read from memory.
                3 => {
                    if !hit {
                        if valid && tag & TAG_DIRTY != 0 {
                            self.dc_write_back(bus, line);
                        }
                        self.dc_tag[line] = pa >> 12;
                    }
                    self.dc_tag[line] |= TAG_VALID | TAG_DIRTY;
                }
                // Hit Invalidate: what was written to it is lost.
                4 if hit => self.dc_tag[line] &= TAG_FRAME,
                // Hit Write Back Invalidate, Hit Write Back.
                5 | 6 if hit => {
                    if tag & TAG_DIRTY != 0 {
                        self.dc_write_back(bus, line);
                    }
                    if oper == 5 {
                        self.dc_tag[line] &= TAG_FRAME;
                    }
                }
                _ => {}
            }
        } else {
            let tag = self.ic_tag[line];
            let valid = tag & TAG_VALID != 0;
            let hit = valid && tag & TAG_FRAME == pa >> 12;
            match oper {
                0 => self.ic_tag[line] &= TAG_FRAME,
                // An instruction line's state reads 2.
                1 => self.taglo = (tag & TAG_FRAME) << 8 | if valid { 0x80 } else { 0 },
                2 => {
                    self.ic_tag[line] = (self.taglo >> 8 & TAG_FRAME)
                        | if self.taglo & 0x80 != 0 { TAG_VALID } else { 0 };
                }
                4 if hit => self.ic_tag[line] &= TAG_FRAME,
                5 => self.ic_fill(bus, line, pa),
                // Hit Write Back: an instruction line is never dirty, and
                // is written all the same.
                6 if hit => {
                    let home = (tag & TAG_FRAME) << 12 | (line as u32 & 0x7F) << 5;
                    for i in 0..8 {
                        bus.write(home + 4 * i as u32, self.ic_data[line * 8 + i], 0xF);
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    // -- CP0 ---------------------------------------------------------------

    fn cause_value(&self) -> u32 {
        self.cause | u32::from(self.irq & 0x1F) << 10
    }

    fn cp0_read(&self, r: u32, wide: bool) -> u64 {
        let w = |v: u64| if wide { v } else { sx32(v) };
        match r {
            4 => w(self.context),
            8 => w(self.badvaddr),
            10 => w(self.entryhi),
            14 => w(self.epc),
            20 => w(self.xcontext),
            30 => w(self.errorepc),
            2 | 3 => u64::from(self.entrylo[(r - 2) as usize]),
            7 | 21..=25 | 31 => w(self.latch),
            17 => w(u64::from(self.lladdr)),
            0 => sx32(u64::from(self.index)),
            1 => u64::from(self.random),
            5 => u64::from(self.pagemask),
            6 => u64::from(self.wired),
            9 => sx32(u64::from(self.count)),
            11 => sx32(u64::from(self.compare)),
            12 => sx32(u64::from(self.status)),
            13 => sx32(u64::from(self.cause_value())),
            15 => u64::from(PRID),
            16 => sx32(u64::from(self.config)),
            18 => sx32(u64::from(self.watchlo)),
            19 => u64::from(self.watchhi),
            26 => u64::from(self.perr),
            28 => sx32(u64::from(self.taglo)),
            _ => 0, // 27 CacheErr, 29 TagHi
        }
    }

    fn cp0_write(&mut self, r: u32, v64: u64) {
        let v = v64 as u32;
        self.latch = v64;
        match r {
            0 => self.index = v & INDEX_MASK,
            2 | 3 => self.entrylo[(r - 2) as usize] = v & ENTRYLO_MASK,
            4 => self.context = (v64 & CONTEXT_PTE) | (self.context & !CONTEXT_PTE),
            5 => self.pagemask = v & PAGEMASK_MASK,
            6 => {
                self.wired = v & 0x3F;
                self.wired_late = true;
            }
            9 => {
                self.count = v;
                self.count_written = true;
            }
            10 => self.entryhi = v64 & ENTRYHI_MASK,
            11 => {
                self.compare = v;
                self.compare_written = true;
            }
            12 => self.status = v & STATUS_MASK,
            13 => self.cause = (self.cause & !0x300) | (v & 0x300),
            14 => self.epc = v64,
            16 => self.config = (v & CONFIG_MASK) | CONFIG_FIXED,
            17 => self.lladdr = v,
            18 => self.watchlo = v & 0xFFFF_FFFB,
            19 => self.watchhi = v & 0xF,
            20 => self.xcontext = (v64 & XCONTEXT_PTE) | (self.xcontext & !XCONTEXT_PTE),
            26 => self.perr = v & 0xFF,
            28 => self.taglo = v & 0x0FFF_FFC0,
            30 => self.errorepc = v64,
            _ => {}
        }
    }

    fn tlb_write(&mut self, i: u32) {
        let mut mask = 0u64;
        for pair in 0..6 {
            if self.pagemask >> (14 + 2 * pair) & 1 != 0 {
                mask |= 3 << (13 + 2 * pair);
            }
        }
        let lo0 = u64::from(self.entrylo[0]);
        let lo1 = u64::from(self.entrylo[1]);
        self.tlb[(i & 31) as usize] = TlbEntry {
            mask,
            hi: self.entryhi & ENTRYHI_MASK & !mask,
            g: lo0 & lo1 & 1 != 0,
            lo: [lo0 & ENTRYLO_TLB_MASK, lo1 & ENTRYLO_TLB_MASK],
        };
    }

    fn raise(&mut self, e: Exc) {
        let st = self.status;
        if let Some(va) = e.badv {
            self.badvaddr = va;
            self.context = (self.context & CONTEXT_PTE) | (va >> 13 & 0x7_FFFF) << 4;
            self.xcontext =
                (self.xcontext & XCONTEXT_PTE) | (va >> 62) << 31 | (va >> 13 & 0x7FF_FFFF) << 4;
            self.entryhi = (va & VPN_MASK) | (self.entryhi & 0xFF);
        }
        self.cause = (self.cause & !0x3000_007C) | e.code << 2 | e.ce << 28;
        let off = if st & ST_EXL != 0 {
            0x180
        } else {
            self.epc = if self.bd { self.bpc } else { self.pc };
            self.cause = (self.cause & 0x7FFF_FFFF) | u32::from(self.bd) << 31;
            match (e.refill, e.xtlb) {
                (true, true) => 0x080,
                (true, false) => 0x000,
                _ => 0x180,
            }
        };
        self.status = st | ST_EXL;
        let base: u64 = if st & ST_BEV != 0 {
            0xFFFF_FFFF_BFC0_0200
        } else {
            0xFFFF_FFFF_8000_0000
        };
        self.jump(base + off);
    }

    // -- one instruction ---------------------------------------------------

    /// Runs one step and says what it did.
    pub fn step<B: Bus>(&mut self, bus: &mut B) -> Event {
        self.count_written = false;
        self.compare_written = false;
        let wired_late = self.wired_late;
        self.wired_late = false;
        let wired = self.wired;
        let pc = self.pc;
        let st = self.status;
        let trap = Event {
            trap: true,
            pc,
            reg: 0,
            value: 0,
        };
        let event = if self.nmi {
            self.nmi = false;
            self.errorepc = if self.bd { self.bpc } else { pc };
            self.status = st | ST_ERL | ST_SR | ST_BEV;
            self.jump(RESET_PC);
            trap
        } else if st & 7 == ST_IE && self.cause_value() & st & 0xFF00 != 0 {
            self.raise(Exc::new(INT));
            trap
        } else {
            match self.execute(bus) {
                Ok(event) => event,
                Err(e) => {
                    self.raise(e);
                    trap
                }
            }
        };
        if !self.count_written {
            self.count = self.count.wrapping_add(1);
            if self.count == self.compare && !self.compare_written {
                self.cause |= 0x8000;
            }
        }
        if self.compare_written {
            self.cause &= !0x8000;
        }
        if wired_late || self.random == wired {
            self.random = 31;
        } else {
            self.random = self.random.wrapping_sub(1) & 63;
        }
        event
    }

    fn need_cp0(&self) -> Result<(), Exc> {
        if self.mode() != 0 && self.status >> 28 & 1 == 0 {
            Err(Exc::cop(CPU, 0))
        } else {
            Ok(())
        }
    }

    /// Signed division as a sign-and-magnitude restoring divider does it.
    fn divide(x: i128, y: i128, bits: u32) -> (u64, u64) {
        let mask: i128 = (1 << bits) - 1;
        let (ax, ay) = (x.abs(), y.abs());
        let mut q = if ay == 0 { mask } else { (ax / ay) & mask };
        let mut r = if ay == 0 { ax } else { ax % ay };
        if (x < 0) != (y < 0) {
            q = -q;
        }
        if x < 0 {
            r = -r;
        }
        ((q & mask) as u64, (r & mask) as u64)
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one arm an instruction, as the model"
    )]
    fn execute<B: Bus>(&mut self, bus: &mut B) -> Result<Event, Exc> {
        let (pc, npc) = (self.pc, self.npc);
        if pc & 3 != 0 {
            return Err(Exc::addr(ADEL, pc));
        }
        let w = self.fetch(bus, (self.translate(pc, false)? & !3) ^ self.rev(4));
        let op = w >> 26;
        let rs = (w >> 21 & 31) as usize;
        let rt = (w >> 16 & 31) as usize;
        let rd = (w >> 11 & 31) as usize;
        let sa = w >> 6 & 31;
        let func = w & 63;
        let imm = u64::from(w & 0xFFFF);
        let simm = w as u16 as i16 as i64 as u64;
        let a = self.gpr[rs];
        let b = self.gpr[rt];
        let (sa64, sb64) = (a as i64, b as i64);
        let mut dest = 0usize;
        let mut val = 0u64;
        let mut target: Option<u64> = None;
        let mut branch = false;
        let mut nullify = false;
        let link = npc.wrapping_add(4);
        let rel = npc.wrapping_add(simm << 2);
        let va = a.wrapping_add(simm);

        // A conditional branch: (taken, likely).
        let mut cond: Option<(bool, bool)> = None;

        match op {
            0 => match func {
                0 | 4 => {
                    let n = if func == 0 { sa } else { a as u32 & 31 };
                    (dest, val) = (rd, sx32(b << n));
                }
                2 | 6 => {
                    let n = if func == 2 { sa } else { a as u32 & 31 };
                    (dest, val) = (rd, sx32(u64::from(b as u32 >> n)));
                }
                3 | 7 => {
                    let n = if func == 3 { sa } else { a as u32 & 31 };
                    (dest, val) = (rd, sx32((sb64 >> n) as u64));
                }
                8 | 9 => {
                    branch = true;
                    target = Some(a);
                    if func == 9 {
                        (dest, val) = (rd, link);
                    }
                }
                12 => return Err(Exc::new(SYS)),
                13 => return Err(Exc::new(BP)),
                15 => {}
                16 => (dest, val) = (rd, self.hi),
                17 => self.hi = a,
                18 => (dest, val) = (rd, self.lo),
                19 => self.lo = a,
                20 => {
                    self.wide()?;
                    (dest, val) = (rd, b << (a & 63));
                }
                22 => {
                    self.wide()?;
                    (dest, val) = (rd, b >> (a & 63));
                }
                23 => {
                    self.wide()?;
                    (dest, val) = (rd, (sb64 >> (a & 63)) as u64);
                }
                24 => {
                    let y = ((b << 29) as i64) >> 29;
                    let p = sa64.wrapping_mul(y) as u64;
                    self.lo = sx32(p);
                    self.hi = sx32(p >> 32);
                }
                25 => {
                    let p = u64::from(a as u32) * u64::from(b as u32);
                    self.lo = sx32(p);
                    self.hi = sx32(p >> 32);
                }
                26 => {
                    let y = ((b << 29) as i64) >> 29;
                    let (q, r) = Cpu::divide(i128::from(a as i32), i128::from(y), 32);
                    self.lo = sx32(q);
                    self.hi = sx32(r);
                }
                27 => {
                    let (x, y) = (a as u32, b as u32);
                    // By zero: all ones, and the dividend left in HI.
                    self.lo = x.checked_div(y).map_or(u64::MAX, |q| sx32(u64::from(q)));
                    self.hi = sx32(u64::from(x.checked_rem(y).unwrap_or(x)));
                }
                28 => {
                    self.wide()?;
                    let p = (i128::from(sa64) * i128::from(sb64)) as u128;
                    self.lo = p as u64;
                    self.hi = (p >> 64) as u64;
                }
                29 => {
                    self.wide()?;
                    let p = u128::from(a) * u128::from(b);
                    self.lo = p as u64;
                    self.hi = (p >> 64) as u64;
                }
                30 => {
                    self.wide()?;
                    (self.lo, self.hi) = Cpu::divide(i128::from(sa64), i128::from(sb64), 64);
                }
                31 => {
                    self.wide()?;
                    self.lo = a.checked_div(b).unwrap_or(u64::MAX);
                    self.hi = a.checked_rem(b).unwrap_or(a);
                }
                32 | 34 => {
                    let (x, y) = (i64::from(a as i32), i64::from(b as i32));
                    let r = if func == 34 { x - y } else { x + y };
                    if i32::try_from(r).is_err() {
                        return Err(Exc::new(OV));
                    }
                    (dest, val) = (rd, r as u64);
                }
                33 => (dest, val) = (rd, sx32(a.wrapping_add(b))),
                35 => (dest, val) = (rd, sx32(a.wrapping_sub(b))),
                36 => (dest, val) = (rd, a & b),
                37 => (dest, val) = (rd, a | b),
                38 => (dest, val) = (rd, a ^ b),
                39 => (dest, val) = (rd, !(a | b)),
                42 => (dest, val) = (rd, u64::from(sa64 < sb64)),
                43 => (dest, val) = (rd, u64::from(a < b)),
                44 | 46 => {
                    self.wide()?;
                    let r = if func == 46 {
                        sa64.checked_sub(sb64)
                    } else {
                        sa64.checked_add(sb64)
                    };
                    let Some(r) = r else {
                        return Err(Exc::new(OV));
                    };
                    (dest, val) = (rd, r as u64);
                }
                45 => {
                    self.wide()?;
                    (dest, val) = (rd, a.wrapping_add(b));
                }
                47 => {
                    self.wide()?;
                    (dest, val) = (rd, a.wrapping_sub(b));
                }
                48..=52 | 54 => {
                    let hit = match func {
                        48 => sa64 >= sb64,
                        49 => a >= b,
                        50 => sa64 < sb64,
                        51 => a < b,
                        52 => a == b,
                        _ => a != b,
                    };
                    if hit {
                        return Err(Exc::new(TR));
                    }
                }
                56 | 60 => {
                    self.wide()?;
                    let n = if func == 56 { sa } else { sa + 32 };
                    (dest, val) = (rd, b << n);
                }
                58 | 62 => {
                    self.wide()?;
                    let n = if func == 58 { sa } else { sa + 32 };
                    (dest, val) = (rd, b >> n);
                }
                59 | 63 => {
                    self.wide()?;
                    let n = if func == 59 { sa } else { sa + 32 };
                    (dest, val) = (rd, (sb64 >> n) as u64);
                }
                _ => return Err(Exc::new(RI)),
            },
            1 => match rt {
                0 | 2 | 16 | 18 => {
                    cond = Some((sa64 < 0, rt & 2 != 0));
                    if rt & 16 != 0 {
                        (dest, val) = (31, link);
                    }
                }
                1 | 3 | 17 | 19 => {
                    cond = Some((sa64 >= 0, rt & 2 != 0));
                    if rt & 16 != 0 {
                        (dest, val) = (31, link);
                    }
                }
                8..=12 | 14 => {
                    let y = simm as i64;
                    let hit = match rt {
                        8 => sa64 >= y,
                        9 => a >= simm,
                        10 => sa64 < y,
                        11 => a < simm,
                        12 => a == simm,
                        _ => a != simm,
                    };
                    if hit {
                        return Err(Exc::new(TR));
                    }
                }
                _ => return Err(Exc::new(RI)),
            },
            2 | 3 => {
                branch = true;
                target = Some((npc & !0x0FFF_FFFF) | u64::from(w & 0x03FF_FFFF) << 2);
                if op == 3 {
                    (dest, val) = (31, link);
                }
            }
            4 | 20 => cond = Some((a == b, op == 20)),
            5 | 21 => cond = Some((a != b, op == 21)),
            6 | 22 => cond = Some((sa64 <= 0, op == 22)),
            7 | 23 => cond = Some((sa64 > 0, op == 23)),
            8 => {
                let r = i64::from(a as i32) + simm as i64;
                if i32::try_from(r).is_err() {
                    return Err(Exc::new(OV));
                }
                (dest, val) = (rt, r as u64);
            }
            9 => (dest, val) = (rt, sx32(a.wrapping_add(simm))),
            10 => (dest, val) = (rt, u64::from(sa64 < simm as i64)),
            11 => (dest, val) = (rt, u64::from(a < simm)),
            12 => (dest, val) = (rt, a & imm),
            13 => (dest, val) = (rt, a | imm),
            14 => (dest, val) = (rt, a ^ imm),
            15 => (dest, val) = (rt, sx32(imm << 16)),
            16 => {
                self.need_cp0()?;
                match (rs, func) {
                    (0, _) => (dest, val) = (rt, self.cp0_read(rd as u32, false)),
                    (1, _) => {
                        self.wide()?;
                        (dest, val) = (rt, self.cp0_read(rd as u32, true));
                    }
                    (4, _) => self.cp0_write(rd as u32, sx32(b)),
                    (5, _) => {
                        self.wide()?;
                        self.cp0_write(rd as u32, b);
                    }
                    (16.., 1) => {
                        let e = self.tlb[(self.index & 31) as usize];
                        self.pagemask = e.mask as u32;
                        self.entryhi = e.hi;
                        let g = u32::from(e.g);
                        self.entrylo = [e.lo[0] as u32 | g, e.lo[1] as u32 | g];
                    }
                    (16.., 2) => self.tlb_write(self.index),
                    (16.., 6) => self.tlb_write(self.random),
                    (16.., 8) => {
                        self.index = 0x8000_0000;
                        let hi = self.entryhi;
                        if let Some(i) = self.tlb.iter().position(|e| {
                            (hi ^ e.hi) & VPN_MASK & !e.mask == 0
                                && (e.g || (e.hi ^ hi) & 0xFF == 0)
                        }) {
                            self.index = i as u32;
                        }
                    }
                    (16.., 24) => {
                        let to = if self.status & ST_ERL != 0 {
                            self.status &= !ST_ERL;
                            self.errorepc
                        } else {
                            self.status &= !ST_EXL;
                            self.epc
                        };
                        self.llbit = false;
                        self.jump(to);
                        return Ok(Event {
                            trap: false,
                            pc,
                            reg: 0,
                            value: 0,
                        });
                    }
                    // Any other function is nothing at all: n64-systemtest
                    // runs three of them before it has a handler.
                    (16.., _) => {}
                    _ => return Err(Exc::new(RI)),
                }
            }
            17 | 49 | 53 | 57 | 61 => {
                if !self.fpu || self.status & ST_CU1 == 0 {
                    return Err(Exc::cop(CPU, 1));
                }
                let fr = self.status & ST_FR != 0;
                match op {
                    17 => match fpu::execute(&mut self.cp1, w, b, fr) {
                        Ok(fpu::Done::Nothing) => {}
                        Ok(fpu::Done::Gpr(v)) => (dest, val) = (rt, v),
                        Ok(fpu::Done::Branch { taken, likely }) => cond = Some((taken, likely)),
                        Err(fpu::Fault::Fpe) => {
                            // Measured (n64-systemtest, cop1): Cause.CE is the
                            // coprocessor number of the *next* instruction
                            // when that is a COPz one, and zero when it is
                            // not — the pipeline showing through.
                            let next = match self.translate(npc, false) {
                                Ok(pa) if npc & 3 == 0 => {
                                    let x = self.rev(4);
                                    self.fetch(bus, (pa & !3) ^ x)
                                }
                                _ => 0,
                            };
                            let ce = if next >> 28 == 4 { next >> 26 & 3 } else { 0 };
                            return Err(Exc::cop(FPE, ce));
                        }
                    },
                    49 => {
                        if va & 3 != 0 {
                            return Err(Exc::addr(ADEL, va));
                        }
                        let (_, pa) = self.xlate(va, false, 4)?;
                        let v = self.rd(bus, pa);
                        self.cp1.set_word(rt, v, fr);
                    }
                    53 => {
                        if va & 7 != 0 {
                            return Err(Exc::addr(ADEL, va));
                        }
                        let pa = self.translate(va, false)?;
                        let v = u64::from(self.rd(bus, pa)) << 32 | u64::from(self.rd(bus, pa + 4));
                        self.cp1.set_long(rt, v, fr);
                    }
                    57 => {
                        if va & 3 != 0 {
                            return Err(Exc::addr(ADES, va));
                        }
                        let (_, pa) = self.xlate(va, true, 4)?;
                        self.wr(bus, pa, self.cp1.word(rt, fr), 0xF);
                    }
                    _ => {
                        if va & 7 != 0 {
                            return Err(Exc::addr(ADES, va));
                        }
                        let pa = self.translate(va, true)?;
                        let v = self.cp1.long(rt, fr);
                        self.wr(bus, pa, (v >> 32) as u32, 0xF);
                        self.wr2(bus, pa + 4, v as u32, 0xF);
                    }
                }
            }
            18 => {
                if self.status >> 30 & 1 == 0 {
                    return Err(Exc::cop(CPU, 2));
                }
                match rs {
                    0 | 2 => (dest, val) = (rt, sx32(self.cp2)),
                    1 => (dest, val) = (rt, self.cp2),
                    4..=6 => self.cp2 = b,
                    _ => return Err(Exc::cop(RI, 2)),
                }
            }
            24 => {
                self.wide()?;
                let Some(r) = sa64.checked_add(simm as i64) else {
                    return Err(Exc::new(OV));
                };
                (dest, val) = (rt, r as u64);
            }
            25 => {
                self.wide()?;
                (dest, val) = (rt, a.wrapping_add(simm));
            }
            26 => {
                self.wide()?;
                let (va, pa) = self.xlate(va, false, 1)?;
                let (n, pa) = (8 * (va & 7), pa & !7);
                let v = u64::from(self.rd(bus, pa)) << 32 | u64::from(self.rd(bus, pa + 4));
                (dest, val) = (rt, v << n | (b & ((1u64 << n) - 1)));
            }
            27 => {
                self.wide()?;
                let (va, pa) = self.xlate(va, false, 1)?;
                let (n, pa) = (8 * (7 - (va & 7)), pa & !7);
                let v = u64::from(self.rd(bus, pa)) << 32 | u64::from(self.rd(bus, pa + 4));
                (dest, val) = (rt, (b & !(u64::MAX >> n)) | v >> n);
            }
            32 | 33 | 35 | 36 | 37 | 39 | 48 => {
                let size: u64 = match op {
                    32 | 36 => 1,
                    33 | 37 => 2,
                    _ => 4,
                };
                if va & (size - 1) != 0 {
                    return Err(Exc::addr(ADEL, va));
                }
                let (va, pa) = self.xlate(va, false, size as u32)?;
                // A byte or a halfword goes out with its low address
                // bits, which the cartridge bus looks at.
                let word = u64::from(self.rd(bus, if size < 4 { pa } else { pa & !3 }));
                let mut v = word >> (8 * (4 - size - (va & 3))) & ((1u64 << (8 * size)) - 1);
                if matches!(op, 32 | 33 | 35 | 48) {
                    let s = 64 - 8 * size;
                    v = ((v << s) as i64 >> s) as u64;
                }
                if op == 48 {
                    self.llbit = true;
                    self.lladdr = pa >> 4;
                }
                (dest, val) = (rt, v);
            }
            52 | 55 => {
                self.wide()?;
                if va & 7 != 0 {
                    return Err(Exc::addr(ADEL, va));
                }
                let pa = self.translate(va, false)?;
                if op == 52 {
                    self.llbit = true;
                    self.lladdr = pa >> 4;
                }
                let v = u64::from(self.rd(bus, pa)) << 32 | u64::from(self.rd(bus, pa + 4));
                (dest, val) = (rt, v);
            }
            34 => {
                let (va, pa) = self.xlate(va, false, 1)?;
                let n = 8 * (va & 3);
                let v = u64::from(self.rd(bus, pa & !3));
                (dest, val) = (rt, sx32(v << n | (b & ((1u64 << n) - 1))));
            }
            38 => {
                let (va, pa) = self.xlate(va, false, 1)?;
                let n = 8 * (3 - (va & 3));
                let v = u64::from(self.rd(bus, pa & !3));
                dest = rt;
                val = if n == 0 {
                    sx32(v)
                } else {
                    (b & !(0xFFFF_FFFFu64 >> n)) | v >> n
                };
            }
            40 | 41 | 43 | 56 => {
                let size: u64 = match op {
                    40 => 1,
                    41 => 2,
                    _ => 4,
                };
                if va & (size - 1) != 0 {
                    return Err(Exc::addr(ADES, va));
                }
                let (va, pa) = self.xlate(va, true, size as u32)?;
                if op != 56 || self.llbit {
                    let shift = 8 * (4 - size - (va & 3));
                    let be = ((1u64 << size) - 1) << (shift / 8);
                    self.wr(bus, pa & !3, (b << shift) as u32, be as u8);
                }
                if op == 56 {
                    (dest, val) = (rt, u64::from(self.llbit));
                }
            }
            60 | 63 => {
                self.wide()?;
                if va & 7 != 0 {
                    return Err(Exc::addr(ADES, va));
                }
                let pa = self.translate(va, true)?;
                if op != 60 || self.llbit {
                    self.wr(bus, pa, (b >> 32) as u32, 0xF);
                    self.wr2(bus, pa + 4, b as u32, 0xF);
                }
                if op == 60 {
                    (dest, val) = (rt, u64::from(self.llbit));
                }
            }
            42 => {
                let (va, pa) = self.xlate(va, true, 1)?;
                let (n, pa) = (va & 3, pa & !3);
                self.wr(bus, pa, b as u32 >> (8 * n), 0xF >> n);
            }
            46 => {
                let (va, pa) = self.xlate(va, true, 1)?;
                let (n, pa) = (3 - (va & 3), pa & !3);
                self.wr(bus, pa, (b << (8 * n)) as u32, (0xF << n) & 0xF);
            }
            44 | 45 => {
                self.wide()?;
                let (va, pa) = self.xlate(va, true, 1)?;
                let pa = pa & !7;
                let (v, be) = if op == 44 {
                    let n = va & 7;
                    (b >> (8 * n), 0xFFu32 >> n)
                } else {
                    let n = 7 - (va & 7);
                    (b << (8 * n), (0xFFu32 << n) & 0xFF)
                };
                if be >> 4 != 0 {
                    self.wr(bus, pa, (v >> 32) as u32, (be >> 4) as u8);
                }
                if be & 0xF != 0 {
                    self.wr2(bus, pa + 4, v as u32, (be & 0xF) as u8);
                }
            }
            47 => {
                self.need_cp0()?;
                if self.cache {
                    self.cache_op(bus, rt as u32, va)?;
                }
            }
            50 | 54 | 58 | 62 => {
                if self.status >> 30 & 1 == 0 {
                    return Err(Exc::cop(CPU, 2));
                }
                return Err(Exc::cop(RI, 2));
            }
            _ => return Err(Exc::new(RI)),
        }

        if let Some((taken, likely)) = cond {
            branch = true;
            if taken {
                target = Some(rel);
            } else if likely {
                nullify = true;
            }
        }
        if dest != 0 {
            self.gpr[dest] = val;
        } else {
            val = 0;
        }
        if nullify {
            self.pc = npc.wrapping_add(4);
            self.npc = npc.wrapping_add(8);
            self.bd = false;
        } else {
            self.pc = npc;
            self.npc = target.unwrap_or(npc.wrapping_add(4));
            self.bd = branch;
            self.bpc = pc;
        }
        Ok(Event {
            trap: false,
            pc,
            reg: dest as u64,
            value: val,
        })
    }
}
