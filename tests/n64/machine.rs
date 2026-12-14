//! The console around the processor: the physical memory map of
//! `docs/n64.md` section 1, as far as software that is not a game needs
//! it, and the two ways in.
//!
//! What is here is what a test ROM running on the processor alone
//! touches: RDRAM, the cartridge with PI DMA and the IS-Viewer debug
//! device, the SP's memories and DMA (libdragon's boot code clears RDRAM
//! with them), MI, SI and the PIF's RAM with its command byte, and
//! registers that hold what was written for VI, AI and RI. The RSP
//! (`rsp.rs`) runs an instruction for each one the processor runs, and
//! the RDP (`rdp.rs`) draws a command list inside the register write that
//! hands it over. Nothing is timed: a DMA completes inside the write
//! that starts it.
//!
//! Each fact's source is on the line that uses it, with the tags of
//! `docs/n64.md` section 0: `[W: page]` the n64brew wiki, `[T: file]`
//! n64-systemtest's source stating what hardware returns, `[L]`
//! libdragon's `boot/README.md`, `[chosen]` where nothing said.

use super::cpu::{Bus, Cpu, Event};
use super::rdp::{self, Rdp};
use super::rsp::{self, Rsp};

/// Bits of MI_INTERRUPT `[W: MIPS Interface]`.
const MI_SP: u32 = 1;
const MI_SI: u32 = 2;
const MI_VI: u32 = 8;
const MI_PI: u32 = 16;
const MI_DP: u32 = 32;

/// Steps between two VI half-line pairs. Nothing is timed, but software
/// that waits for vertical blank has to see the line counter move
/// `[chosen]`: Count's 46.875 MHz over 60 fields of 262 lines.
const STEPS_PER_LINE: u64 = 2982;

/// Steps a value written to cartridge space stays readable `[chosen]`;
/// the ROM measures "a short while" `[T: cart_memory/write.rs]`.
const LATCH_STEPS: u64 = 100;

/// Cartridge save SRAM: the common 32 KiB chip in cartridge domain 2, at
/// physical `0x0800_0000`, read and written byte-addressably by PI DMA
/// like the ROM `[W: Cartridge Bus, "SRAM"]`. It is fitted only when
/// [`Console::fit_save_sram`] asks; absent — the default — domain 2 is the
/// PI's open bus, exactly as before.
const SAVE_BASE: u32 = 0x0800_0000;
const SAVE_SIZE: u32 = 0x8000;

/// Cartridge save FlashRAM: the 128 KiB (1 Mbit) flash chip of cartridge
/// domain 2, reached through a command register at `0x0801_0000` and a
/// status word at `0x0800_0000`, its array read and its page buffer filled
/// by PI DMA `[W: Cartridge Bus, "FlashRAM"]`. Fitted only when
/// [`Console::fit_save_flash`] asks; absent — the default — domain 2 is the
/// PI's open bus, exactly as before. It and the SRAM are never both fitted.
const FLASH_BASE: u32 = 0x0800_0000;
const FLASH_SIZE: u32 = 0x2_0000;
/// Where a 32-bit command is written. Inside the data window, so a command
/// is a CPU store here while a read of the window returns status or array.
const FLASH_CMD: u32 = 0x0801_0000;
/// The 64-bit silicon identifier a status read returns, the documented
/// Macronix value. This is a **reading**, not measured here, which is why
/// the RTL takes it as a parameter and the test pins it as a literal.
const FLASH_SILICON_ID: u64 = 0x1111_8001_00C2_001D;

const FNV_START: u64 = 0xCBF2_9CE4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01B3;

/// What a FlashRAM command put the chip in: a status read, a flat array
/// read, filling the page buffer, or an armed erase `[W: Cartridge Bus,
/// "FlashRAM"]`. At power-up it is status mode.
#[derive(Clone, Copy, PartialEq, Eq)]
enum FlashMode {
    Status,
    Read,
    Page,
    Erase,
}

/// The cartridge save FlashRAM, when one is fitted. See [`FLASH_BASE`].
struct Flash {
    /// The 128 KiB array, zero-initialised to match the RTL device's
    /// block RAM (a blank part is all ones; the model's `0xFF` comes from
    /// an erase, which the test exercises).
    mem: Vec<u8>,
    /// The 128-byte page buffer a DMA fills before an execute commits it.
    buf: [u8; 128],
    mode: FlashMode,
    /// The 128-byte page the next execute writes, and the one it erases.
    write_page: u16,
    erase_page: u16,
}

impl Flash {
    /// Acts on a 32-bit command written to [`FLASH_CMD`]. The opcode is the
    /// top byte; an offset, when one is used, is the low bits.
    fn command(&mut self, v: u32) {
        match v >> 24 {
            0xE1 => self.mode = FlashMode::Status,
            0xF0 => self.mode = FlashMode::Read,
            0xB4 => self.mode = FlashMode::Page,
            0x78 => self.mode = FlashMode::Erase,
            0xA5 => self.write_page = (v & 0x3FF) as u16,
            0x4B => self.erase_page = (v & 0x3FF) as u16,
            0xD2 => self.execute(),
            _ => {}
        }
    }

    /// An execute: in page mode the buffer replaces the chosen page; in
    /// erase mode the chosen page becomes all ones. (The real part can only
    /// clear bits on a program and must erase first; this replaces, as the
    /// RTL device does, so the two lockstep.)
    fn execute(&mut self) {
        match self.mode {
            FlashMode::Page => {
                let base = self.write_page as usize * 128;
                if let Some(page) = self.mem.get_mut(base..base + 128) {
                    page.copy_from_slice(&self.buf);
                }
            }
            FlashMode::Erase => {
                let base = self.erase_page as usize * 128;
                if let Some(page) = self.mem.get_mut(base..base + 128) {
                    page.fill(0xFF);
                }
            }
            FlashMode::Status | FlashMode::Read => {}
        }
    }
}

/// Everything on the processor's bus.
pub struct Console {
    /// RDRAM as big-endian words.
    rdram: Vec<u32>,
    /// The cartridge image, padded to whole words.
    rom: Vec<u8>,
    /// DMEM then IMEM, 4 KiB each.
    spmem: Vec<u32>,
    pif_ram: [u8; 64],
    /// The IS-Viewer's 64 KiB, its registers included.
    isviewer: Vec<u32>,
    text: Vec<u8>,
    sp_mem_addr: u32,
    sp_dram_addr: u32,
    sp_rd_len: u32,
    sp_wr_len: u32,
    sp_status: u32,
    sp_semaphore: bool,
    /// The RSP itself. It is taken out of here while it runs a step, so
    /// that it can reach the rest of the console as its host.
    rsp: Option<Box<Rsp>>,
    /// What the RSP did on the console's last step, if it ran.
    pub rsp_event: Option<rsp::Event>,
    /// The RDP, with the DP registers in it.
    pub rdp: Rdp,
    mi_mode: u32,
    /// The repeat write just made, while the second half of the
    /// doubleword store it may have been is still to come: where it
    /// began.
    mi_repeated: Option<u32>,
    mi_intr: u32,
    mi_mask: u32,
    vi: [u32; 14],
    ai: [u32; 6],
    pi: [u32; 13],
    ri: [u32; 8],
    si_dram_addr: u32,
    pi_latch: Option<(u32, u64)>,
    steps: u64,
    next_line: u64,
    /// The first address something touched that nothing here decodes. The
    /// console would have frozen; this returns zero and remembers.
    pub unmapped: Option<u32>,
    /// The cartridge save SRAM of domain 2, 32 KiB, when one is fitted;
    /// `None` leaves domain 2 as the open bus. See [`SAVE_BASE`].
    sram: Option<Vec<u8>>,
    /// The cartridge save FlashRAM of domain 2, 128 KiB, when one is
    /// fitted; `None` leaves domain 2 as the open bus. Never fitted
    /// alongside [`Console::sram`]. See [`FLASH_BASE`].
    flash: Option<Flash>,
}

impl Console {
    fn new(rom: &[u8], rdram_bytes: usize) -> Console {
        let mut rom = rom.to_vec();
        while !rom.len().is_multiple_of(4) {
            rom.push(0);
        }
        Console {
            rdram: vec![0; rdram_bytes / 4],
            rom,
            spmem: vec![0; 0x2000 / 4],
            pif_ram: [0; 64],
            isviewer: vec![0; 0x1_0000 / 4],
            text: Vec::new(),
            sp_mem_addr: 0,
            sp_dram_addr: 0,
            sp_rd_len: 0,
            sp_wr_len: 0,
            sp_status: 1, // HALT [T: startup/mod.rs]
            sp_semaphore: false,
            rsp: Some(Box::new(Rsp::new())),
            rsp_event: None,
            rdp: Rdp::new(),
            mi_mode: 0,
            mi_repeated: None,
            mi_intr: 0,
            mi_mask: 0,
            vi: [0; 14],
            ai: [0; 6],
            pi: [0; 13],
            ri: [0; 8],
            si_dram_addr: 0,
            pi_latch: None,
            steps: 0,
            next_line: STEPS_PER_LINE,
            unmapped: None,
            sram: None,
            flash: None,
        }
    }

    /// Fits the 32 KiB cartridge save SRAM at domain 2 (`0x0800_0000`),
    /// cleared to zero. Absent by default, which keeps domain 2 as the
    /// PI's open bus and every other test byte-for-byte unchanged.
    pub fn fit_save_sram(&mut self) {
        self.sram = Some(vec![0; SAVE_SIZE as usize]);
    }

    /// A byte of the save SRAM by physical address, for a test to check;
    /// `None` when no SRAM is fitted or the address is outside it.
    pub fn save_byte(&self, addr: u32) -> Option<u8> {
        self.sram
            .as_ref()?
            .get(addr.wrapping_sub(SAVE_BASE) as usize)
            .copied()
    }

    /// Fits the 128 KiB cartridge save FlashRAM at domain 2
    /// (`0x0800_0000`), its array zeroed and status mode selected, as the
    /// RTL device comes up. Absent by default, which keeps domain 2 as the
    /// PI's open bus. Not fitted alongside the SRAM.
    pub fn fit_save_flash(&mut self) {
        self.flash = Some(Flash {
            mem: vec![0; FLASH_SIZE as usize],
            buf: [0; 128],
            mode: FlashMode::Status,
            write_page: 0,
            erase_page: 0,
        });
    }

    /// A byte of the flash array by physical address, for a test to check;
    /// `None` when no FlashRAM is fitted or the address is outside it.
    pub fn flash_byte(&self, addr: u32) -> Option<u8> {
        self.flash
            .as_ref()?
            .mem
            .get(addr.wrapping_sub(FLASH_BASE) as usize)
            .copied()
    }

    /// The 64-bit status/identifier word a status-mode read returns, for a
    /// test to pin; `None` when no FlashRAM is fitted.
    pub fn flash_status(&self) -> Option<u64> {
        self.flash.as_ref().map(|_| FLASH_SILICON_ID)
    }

    fn rom_word(&self, offset: u32) -> Option<u32> {
        let at = offset as usize;
        let b = self.rom.get(at..at + 4)?;
        Some(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// A byte of the cartridge bus, for DMA.
    fn cart_byte(&self, addr: u32) -> u8 {
        // Domain 2's save FlashRAM, when fitted: the array in read mode,
        // the status word in status mode, a byte at a time.
        if let Some(flash) = &self.flash
            && (FLASH_BASE..FLASH_BASE + FLASH_SIZE).contains(&addr)
        {
            return match flash.mode {
                FlashMode::Status => (FLASH_SILICON_ID >> (8 * (7 - (addr & 7)))) as u8,
                _ => flash.mem[(addr - FLASH_BASE) as usize],
            };
        }
        // Domain 2's save SRAM, when fitted: real memory a byte at a time.
        if let Some(sram) = &self.sram
            && let Some(&b) = sram.get(addr.wrapping_sub(SAVE_BASE) as usize)
        {
            return b;
        }
        if (0x1000_0000..0x1FC0_0000).contains(&addr)
            && let Some(&b) = self.rom.get((addr - 0x1000_0000) as usize)
        {
            return b;
        }
        // Nothing answers: the low half of the address `[W: Peripheral
        // Interface]`, a byte at a time.
        let word = addr & 0xFFFE;
        if addr & 1 == 0 {
            (word >> 8) as u8
        } else {
            word as u8
        }
    }

    /// A byte of RDRAM; zero beyond the memory fitted `[W: RDRAM
    /// Interface, "Accesses outside of mapped RDRAM chips"]`.
    pub fn rdram_byte(&self, addr: u32) -> u8 {
        match self.rdram.get((addr >> 2) as usize) {
            Some(w) => (w >> (24 - 8 * (addr & 3))) as u8,
            None => 0,
        }
    }

    fn set_rdram_byte(&mut self, addr: u32, v: u8) {
        if let Some(w) = self.rdram.get_mut((addr >> 2) as usize) {
            let sh = 24 - 8 * (addr & 3);
            *w = (*w & !(0xFF << sh)) | u32::from(v) << sh;
        }
    }

    /// A word of RDRAM by physical address.
    pub fn rdram_word(&self, addr: u32) -> u32 {
        self.rdram.get((addr >> 2) as usize).copied().unwrap_or(0)
    }

    /// Writes a word of RDRAM, as a loader would.
    pub fn set_rdram_word(&mut self, addr: u32, v: u32) {
        if let Some(w) = self.rdram.get_mut((addr >> 2) as usize) {
            *w = v;
        }
    }

    /// A word of DMEM (`0x000`–`0xFFF`) or IMEM (`0x1000`–`0x1FFF`).
    pub fn spmem_word(&self, addr: u32) -> u32 {
        self.spmem[(addr >> 2 & 0x7FF) as usize]
    }

    // -- SP ------------------------------------------------------------------

    /// An SP DMA `[W: Reality Signal Processor/Interface, "DMA transfers"]`,
    /// `[T: sp_memory/dma.rs]`: both addresses are rounded down to eight
    /// bytes; the length field is bytes minus one, rounded up to eight;
    /// there are `count + 1` rows with `skip` bytes of RDRAM between them;
    /// and the SP address wraps inside DMEM or IMEM, whichever bit 12
    /// chose.
    fn sp_dma(&mut self, len: u32, to_rdram: bool) {
        let length = ((len & 0xFFF) | 7) + 1;
        let count = (len >> 12 & 0xFF) + 1;
        let skip = len >> 20 & 0xFF8;
        let bank = self.sp_mem_addr & 0x1000;
        let mut mem = self.sp_mem_addr & 0xFF8;
        let mut ram = self.sp_dram_addr & 0x00FF_FFF8;
        for _ in 0..count {
            for _ in 0..length / 4 {
                let at = ((bank | mem) >> 2) as usize;
                if to_rdram {
                    let w = self.spmem[at];
                    self.set_rdram_word(ram, w);
                } else {
                    self.spmem[at] = self.rdram_word(ram);
                }
                mem = (mem + 4) & 0xFFC;
                ram = (ram + 4) & 0x00FF_FFFC;
            }
            ram = (ram + skip) & 0x00FF_FFFC;
        }
        self.sp_mem_addr = bank | mem;
        self.sp_dram_addr = ram;
        // What the length registers read afterwards `[W: …/Interface]`.
        self.sp_rd_len = 0xFF8;
        self.sp_wr_len = 0xFF8;
    }

    fn sp_read(&mut self, pa: u32) -> u32 {
        match pa & 0x1C {
            0x00 => self.sp_mem_addr,
            0x04 => self.sp_dram_addr,
            0x08 => self.sp_rd_len,
            0x0C => self.sp_wr_len,
            0x10 => self.sp_status,
            0x1C => {
                // Reading takes the semaphore `[W: …/Interface]`.
                let was = self.sp_semaphore;
                self.sp_semaphore = true;
                u32::from(was)
            }
            _ => 0, // DMA_FULL, DMA_BUSY: never, a DMA is instant here
        }
    }

    fn sp_write(&mut self, pa: u32, v: u32) {
        match pa & 0x1C {
            0x00 => self.sp_mem_addr = v & 0x1FF8,
            0x04 => self.sp_dram_addr = v & 0x00FF_FFF8,
            0x08 => self.sp_dma(v, false),
            0x0C => self.sp_dma(v, true),
            0x10 => {
                // Set and clear pairs `[W: …/Interface, SP_STATUS]`; both
                // of a pair at once change nothing `[T: rsp/registers.rs]`.
                let mut pair = |clear: u32, bit: u32| {
                    if v >> clear & 1 != 0 && v >> (clear + 1) & 1 == 0 {
                        self.sp_status &= !(1 << bit);
                    }
                    if v >> (clear + 1) & 1 != 0 && v >> clear & 1 == 0 {
                        self.sp_status |= 1 << bit;
                    }
                };
                pair(0, 0); // halt
                pair(5, 5); // single step
                pair(7, 6); // interrupt on break
                for signal in 0..8 {
                    pair(9 + 2 * signal, 7 + signal);
                }
                if v & 4 != 0 {
                    self.sp_status &= !2; // BROKE
                }
                if v & 8 != 0 && v & 16 == 0 {
                    self.mi_intr &= !MI_SP;
                }
                if v & 16 != 0 && v & 8 == 0 {
                    self.mi_intr |= MI_SP;
                }
            }
            0x1C => self.sp_semaphore = false,
            _ => {}
        }
    }

    // -- PI ------------------------------------------------------------------

    /// A PI DMA from the cartridge to RDRAM `[W: Peripheral Interface, "DMA
    /// transfers"]`, with its sizes as `[T: cart_memory/dma.rs]` measures
    /// them at 95 combinations of length, misalignment and position in an
    /// RDRAM page.
    ///
    /// It goes in blocks through a 128-byte buffer. A block ends at the
    /// buffer's end or at the end of the 2 KiB RDRAM page. The first block
    /// fills the buffer from the index that is the RDRAM address's low
    /// three bits, and then writes the buffer back *from index zero* for
    /// the block's length with those first bytes masked — so a misaligned
    /// block loses its last bytes, which leaves a hole in RDRAM when the
    /// transfer goes on. The cartridge is read in 16-bit words; an odd
    /// length is exact in the first block, unless the extra byte completes
    /// the block, and is one byte more everywhere else. After each block
    /// the RDRAM address is rounded up to eight.
    ///
    /// One rule here is fitted and not understood: when the first block
    /// was cut by a page end inside its first eight bytes, the *next*
    /// block is short by the misalignment too. That is what the ROM's
    /// "end of page" cases show and the wiki does not describe.
    fn pi_dma_to_rdram(&mut self, len: u32) {
        let mut left = (len & 0x00FF_FFFF) + 1;
        let (mut ram, mut cart) = (self.pi[0], self.pi[1]);
        let mut first = true;
        let mut short = 0;
        while left > 0 {
            let skew = if first { ram & 7 } else { 0 };
            let room = (128 - if first { skew } else { short }).min(0x800 - (ram & 0x7FF));
            let mut n = left.min(room);
            left -= n;
            let fetched = (n + 1) & !1;
            if n & 1 != 0 && (!first || n + 1 == room) {
                n += 1;
            }
            for i in 0..n.saturating_sub(skew) {
                let b = self.cart_byte(cart.wrapping_add(i));
                self.set_rdram_byte(ram + i, b);
            }
            short = if first && skew + n <= 8 { skew } else { 0 };
            ram = ((ram & !7) + ((n + 7) & !7)) & 0x00FF_FFFE;
            cart = cart.wrapping_add(fetched);
            first = false;
        }
        self.pi[0] = ram;
        self.pi[1] = cart;
        self.mi_intr |= MI_PI;
    }

    /// The other direction. The only thing here a write reaches is the
    /// IS-Viewer's buffer.
    fn pi_dma_from_rdram(&mut self, len: u32) {
        let size = (len & 0x00FF_FFFF) + 1;
        let (ram, cart) = (self.pi[0], self.pi[1]);
        for i in 0..size {
            let to = cart.wrapping_add(i);
            if (0x13FF_0000..0x1400_0000).contains(&to) {
                let b = u32::from(self.rdram_byte(ram.wrapping_add(i)));
                let w = &mut self.isviewer[(to >> 2 & 0x3FFF) as usize];
                let sh = 24 - 8 * (to & 3);
                *w = (*w & !(0xFF << sh)) | b << sh;
            } else if (FLASH_BASE..FLASH_BASE + 128).contains(&to)
                && self
                    .flash
                    .as_ref()
                    .is_some_and(|f| f.mode == FlashMode::Page)
            {
                // A DMA into domain 2's FlashRAM page buffer, in page mode.
                // Checked before the SRAM window, which overlaps this one;
                // the two chips are never both fitted.
                let b = self.rdram_byte(ram.wrapping_add(i));
                if let Some(flash) = &mut self.flash {
                    flash.buf[(to - FLASH_BASE) as usize] = b;
                }
            } else if (SAVE_BASE..SAVE_BASE + SAVE_SIZE).contains(&to) {
                // A save to domain 2's SRAM, when one is fitted.
                let b = self.rdram_byte(ram.wrapping_add(i));
                if let Some(sram) = &mut self.sram {
                    sram[(to - SAVE_BASE) as usize] = b;
                }
            }
        }
        self.pi[0] = ram.wrapping_add((size + 7) & !7) & 0x00FF_FFFE;
        self.pi[1] = cart.wrapping_add((size + 1) & !1);
        self.mi_intr |= MI_PI;
    }

    fn pi_read(&self, pa: u32) -> u32 {
        let r = (pa >> 2 & 0xF) as usize;
        match r {
            // Interrupt, and IO busy while a written value is latched
            // `[T: cart_memory/write.rs]`.
            4 => (self.mi_intr & MI_PI) >> 1 | u32::from(self.pi_latch.is_some()) << 1,
            0..=12 => self.pi[r],
            _ => 0,
        }
    }

    fn pi_write(&mut self, pa: u32, v: u32) {
        let r = (pa >> 2 & 0xF) as usize;
        match r {
            // The masks are measured `[T: cart_memory/dma.rs]`.
            0 => self.pi[0] = v & 0x00FF_FFFE,
            1 => self.pi[1] = v & 0xFFFF_FFFE,
            2 => self.pi_dma_from_rdram(v),
            3 => self.pi_dma_to_rdram(v),
            4 => {
                if v & 2 != 0 {
                    self.mi_intr &= !MI_PI;
                }
            }
            5..=12 => self.pi[r] = v & 0xFF,
            _ => {}
        }
    }

    fn cart_read(&mut self, pa: u32, odd: bool) -> u32 {
        // Domain 2's save FlashRAM, when fitted, answers before the
        // open-bus latch: the status/identifier word in status mode (the
        // high half at the base, the low half four bytes on), else the
        // array word as flat memory, big-endian.
        if let Some(flash) = &self.flash
            && (FLASH_BASE..FLASH_BASE + FLASH_SIZE).contains(&pa)
        {
            return match flash.mode {
                FlashMode::Status => {
                    if pa & 4 == 0 {
                        (FLASH_SILICON_ID >> 32) as u32
                    } else {
                        FLASH_SILICON_ID as u32
                    }
                }
                _ => {
                    let off = (pa - FLASH_BASE) as usize;
                    flash
                        .mem
                        .get(off..off + 4)
                        .map_or(0, |b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
                }
            };
        }
        // Domain 2's save SRAM, when fitted, is real memory and answers
        // before the open-bus latch: the word at the address as given,
        // down to bit 1, the same quirk the ROM has.
        if let Some(sram) = &self.sram {
            let off = pa
                .wrapping_add(if odd { 2 } else { 0 })
                .wrapping_sub(SAVE_BASE) as usize;
            if let Some(b) = sram.get(off..off + 4) {
                return u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
            }
        }
        // The value last written to cartridge space is what the next read
        // returns, wherever it reads `[T: cart_memory/write.rs]`.
        if let Some((v, _)) = self.pi_latch.take() {
            return v;
        }
        if (0x13FF_0000..0x1400_0000).contains(&pa) {
            return self.isviewer[(pa >> 2 & 0x3FFF) as usize];
        }
        // The cartridge is read from the address as the access gave it,
        // down to bit 1, so a halfword load at an address ending in 2
        // gets the 16 bits two bytes further on than it asked for, and a
        // byte load there likewise `[T: cart_memory/mod.rs, "cart:
        // Read16" and "cart: Read8"]`.
        if pa >= 0x1000_0000
            && let Some(w) = self.rom_word(pa + if odd { 2 } else { 0 } - 0x1000_0000)
        {
            return w;
        }
        // Nothing answers: the low 16 bits of the address in both halves
        // `[W: Peripheral Interface]`.
        (pa & 0xFFFF) * 0x1_0001
    }

    fn cart_write(&mut self, pa: u32, v: u32) {
        // Domain 2's save FlashRAM, when fitted: a store to the command
        // register drives the chip; any other store in its window is
        // consumed (the array is written only by DMA into the page buffer,
        // then an execute), and sets no open-bus latch.
        if let Some(flash) = &mut self.flash
            && (FLASH_BASE..FLASH_BASE + FLASH_SIZE).contains(&pa)
        {
            if pa == FLASH_CMD {
                flash.command(v);
            }
            return;
        }
        // Domain 2's save SRAM, when fitted: a word store lands in it as
        // real memory, big-endian, and sets no open-bus latch.
        if let Some(sram) = &mut self.sram {
            let off = pa.wrapping_sub(SAVE_BASE) as usize;
            if off + 4 <= sram.len() {
                sram[off..off + 4].copy_from_slice(&v.to_be_bytes());
                return;
            }
        }
        if (0x13FF_0000..0x1400_0000).contains(&pa) {
            // The IS-Viewer `[T: isviewer.rs]`: a buffer at +0x20, and a
            // length written at +0x14 prints that much of it.
            if pa & 0xFFFF == 0x14 {
                let n = (v as usize).min(0xFFE0);
                for i in 0..n {
                    let w = self.isviewer[(0x20 + i) >> 2];
                    self.text.push((w >> (24 - 8 * (i & 3))) as u8);
                }
            } else {
                self.isviewer[(pa >> 2 & 0x3FFF) as usize] = v;
            }
            return;
        }
        // Only the first of several writes is kept `[T: …/write.rs]`.
        if self.pi_latch.is_none() {
            self.pi_latch = Some((v, self.steps + LATCH_STEPS));
        }
    }

    // -- SI and the PIF ----------------------------------------------------------

    /// What the PIF does with its command byte `[W: PIF-NUS]`. Each bit is
    /// cleared when done. There is no CIC: the checksum is taken and never
    /// compared.
    fn pif_command(&mut self) {
        let c = self.pif_ram[0x3F];
        let mut left = c & !(0x08 | 0x10 | 0x40);
        if c & 0x20 != 0 {
            self.pif_ram[0x32..0x38].fill(0);
            left = (left & !0x20) | 0x80;
        }
        self.pif_ram[0x3F] = left;
    }

    /// The joybus frame `[W: PIF-NUS]`, with nothing plugged in anywhere:
    /// every channel that is asked answers "no device".
    fn pif_joybus(&mut self) {
        if self.pif_ram[0x3F] & 1 == 0 {
            return;
        }
        let (mut i, mut channel) = (0usize, 0);
        while i < 0x3E && channel < 5 {
            let tx = self.pif_ram[i];
            match tx {
                0xFE => break,
                0xFF => i += 1,
                0x00 | 0xFD => {
                    i += 1;
                    channel += 1;
                }
                _ => {
                    let rx = self.pif_ram[i + 1];
                    if tx & 0x80 == 0 {
                        self.pif_ram[i + 1] = rx | 0x80;
                    }
                    i += 2 + usize::from(tx & 0x3F) + usize::from(rx & 0x3F);
                    channel += 1;
                }
            }
        }
    }

    fn si_read(&self, pa: u32) -> u32 {
        match pa & 0x1C {
            0x00 => self.si_dram_addr,
            0x18 => (self.mi_intr & MI_SI) << 11, // bit 12 [W: Serial Interface]
            _ => 0,
        }
    }

    fn si_write(&mut self, pa: u32, v: u32) {
        match pa & 0x1C {
            0x00 => self.si_dram_addr = v & 0x00FF_FFFF,
            0x04 => {
                // PIF RAM to RDRAM, 64 bytes; the frame runs first.
                self.pif_joybus();
                for i in 0..64 {
                    let b = self.pif_ram[i as usize];
                    self.set_rdram_byte(self.si_dram_addr.wrapping_add(i), b);
                }
                self.mi_intr |= MI_SI;
            }
            0x10 => {
                for i in 0..64 {
                    self.pif_ram[i as usize] = self.rdram_byte(self.si_dram_addr.wrapping_add(i));
                }
                self.pif_command();
                self.mi_intr |= MI_SI;
            }
            0x18 => self.mi_intr &= !MI_SI,
            _ => {}
        }
    }

    // -- MI, VI, DP ----------------------------------------------------------------

    /// MI's repeat mode: armed, the next write to RDRAM — and only that
    /// one — is written over and over. The doubleword the write is in is
    /// taken as the start of `count + 1` bytes; of those, the ones from
    /// the write's own address on are written, each with the byte the bus
    /// carries for its place in a doubleword: the 32-bit word in both
    /// halves, or the two halves of a doubleword store. Byte enables are
    /// not looked at beyond that, so a byte store writes the register
    /// shifted as the processor shifts it, zeros and all. The address
    /// wraps inside 2 KiB `[T: mi/repeat.rs — "MI Repeat: SB", "SH",
    /// "SW", "SD" at every length and sixteen starts, and "Wrap2KiB"]`.
    /// The wiki describes the mechanism, RI's transfer count overridden
    /// and the carry out of the low three bits lost `[W: MIPS Interface,
    /// "Repeat Mode"]`; the rule here is the tests'.
    ///
    /// `low_only` is the second half of a doubleword store, whose first
    /// half has already written its word into both.
    fn mi_repeat(&mut self, start: u32, word: u32, low_only: bool) {
        let count = (self.mi_mode & 0x7F) + 1;
        let (block, base) = (start & !0x7FF, start & 0x7F8);
        for j in (start & 7)..count {
            let at = block | ((base + j) & 0x7FF);
            if low_only && at & 4 == 0 {
                continue;
            }
            self.set_rdram_byte(at, (word >> (24 - 8 * (at & 3))) as u8);
        }
    }

    fn mi_write(&mut self, pa: u32, v: u32) {
        match pa & 0xC {
            0x0 => {
                // `[W: MIPS Interface, MI_MODE]`. Bit 8 arms the repeat
                // ("init") mode, with a count of bytes less one in bits
                // 6:0; `mi_repeat` is what it then does.
                self.mi_mode = (self.mi_mode & !0x7F) | (v & 0x7F);
                for (clear, bit) in [(7, 7), (9, 8), (12, 9)] {
                    if v >> clear & 1 != 0 {
                        self.mi_mode &= !(1 << bit);
                    }
                    if v >> (clear + 1) & 1 != 0 {
                        self.mi_mode |= 1 << bit;
                    }
                }
                if v >> 11 & 1 != 0 {
                    self.mi_intr &= !MI_DP;
                }
            }
            0xC => {
                // Clear and set pairs, SP first `[T: mi.rs]`.
                for bit in 0..6 {
                    if v >> (2 * bit) & 1 != 0 {
                        self.mi_mask &= !(1 << bit);
                    }
                    if v >> (2 * bit + 1) & 1 != 0 {
                        self.mi_mask |= 1 << bit;
                    }
                }
            }
            _ => {}
        }
    }

    /// A write of a DP register, by the processor or by the RSP. The RDP
    /// reaches RDRAM and DMEM through this; a SYNC_FULL in what it then
    /// runs is the DP interrupt `[W: Reality Display Processor/Commands]`.
    fn dp_write(&mut self, pa: u32, v: u32) {
        let mut host = RdpHost {
            rdram: &mut self.rdram,
            dmem: &self.spmem[..0x400],
        };
        if self.rdp.write(pa >> 2 & 7, v, &mut host) {
            self.mi_intr |= MI_DP;
        }
    }

    /// The interrupt pins as the processor sees them: MI's one line is
    /// `Cause.IP2` `[W: MIPS Interface]`.
    pub fn irq(&self) -> u8 {
        u8::from(self.mi_intr & self.mi_mask != 0)
    }

    /// The RSP, to look at.
    pub fn rsp(&self) -> &Rsp {
        self.rsp
            .as_deref()
            .expect("the RSP is only away during its own step")
    }

    /// The RSP, to set up.
    pub fn rsp_mut(&mut self) -> &mut Rsp {
        self.rsp
            .as_deref_mut()
            .expect("the RSP is only away during its own step")
    }

    /// One instruction of the RSP, if it is not halted. With single step
    /// set it halts again after it `[W: …/Interface, SSTEP]`.
    fn rsp_step(&mut self) {
        self.rsp_event = None;
        if self.sp_status & 1 != 0 {
            return;
        }
        let Some(mut rsp) = self.rsp.take() else {
            return;
        };
        self.rsp_event = Some(rsp.step(self));
        self.rsp = Some(rsp);
        if self.sp_status & 0x20 != 0 {
            self.sp_status |= 1;
        }
    }

    /// One step of time: the processor has taken one, and the RSP takes
    /// one beside it. The two rates are not the console's; nothing is
    /// timed `[chosen]`.
    pub fn tick(&mut self) {
        self.steps += 1;
        self.rsp_step();
        if self.steps >= self.next_line {
            self.next_line += STEPS_PER_LINE;
            // V_CURRENT counts half-lines to V_SYNC, and the interrupt is
            // raised on the line V_INTR names `[W: Video Interface]`.
            let total = if self.vi[6] == 0 {
                525
            } else {
                self.vi[6] & 0x3FF
            };
            self.vi[4] = if self.vi[4] + 2 > total {
                0
            } else {
                self.vi[4] + 2
            };
            if self.vi[4] == self.vi[3] & 0x3FE {
                self.mi_intr |= MI_VI;
            }
        }
        if let Some((_, until)) = self.pi_latch
            && self.steps >= until
        {
            self.pi_latch = None;
        }
    }
}

/// RDRAM and DMEM as the RDP sees them, while the console's own borrow of
/// the RDP is out.
struct RdpHost<'a> {
    rdram: &'a mut Vec<u32>,
    dmem: &'a [u32],
}

impl rdp::Host for RdpHost<'_> {
    fn rdram(&self, addr: u32) -> u8 {
        match self.rdram.get((addr >> 2) as usize) {
            Some(w) => (w >> (24 - 8 * (addr & 3))) as u8,
            None => 0,
        }
    }

    fn set_rdram(&mut self, addr: u32, value: u8) {
        if let Some(w) = self.rdram.get_mut((addr >> 2) as usize) {
            let sh = 24 - 8 * (addr & 3);
            *w = (*w & !(0xFF << sh)) | u32::from(value) << sh;
        }
    }

    fn dmem_word(&self, addr: u32) -> u32 {
        self.dmem[(addr >> 2 & 0x3FF) as usize]
    }
}

impl rsp::Host for Console {
    fn imem(&mut self, pc: u32) -> u32 {
        self.spmem[0x400 + (pc >> 2 & 0x3FF) as usize]
    }

    fn dmem(&mut self, addr: u32) -> u8 {
        let w = self.spmem[(addr >> 2 & 0x3FF) as usize];
        (w >> (24 - 8 * (addr & 3))) as u8
    }

    fn set_dmem(&mut self, addr: u32, value: u8) {
        let w = &mut self.spmem[(addr >> 2 & 0x3FF) as usize];
        let sh = 24 - 8 * (addr & 3);
        *w = (*w & !(0xFF << sh)) | u32::from(value) << sh;
    }

    // The SP's registers and then the DP's, the very ones the processor
    // reaches at `0404_0000` and `0410_0000` `[W: …/Interface]`.
    fn cop0(&mut self, reg: u32) -> u32 {
        if reg < 8 {
            self.sp_read(4 * reg)
        } else {
            self.read(0x0410_0000 + 4 * (reg - 8))
        }
    }

    fn set_cop0(&mut self, reg: u32, value: u32) {
        if reg < 8 {
            self.sp_write(4 * reg, value);
        } else {
            self.dp_write(4 * (reg - 8), value);
        }
    }

    // BREAK halts, sets BROKE, and interrupts if asked to.
    fn broke(&mut self) {
        self.sp_status |= 3;
        if self.sp_status & 0x40 != 0 {
            self.mi_intr |= MI_SP;
        }
    }
}

impl Bus for Console {
    fn read(&mut self, given: u32) -> u32 {
        self.mi_repeated = None;
        let pa = given & !3;
        if let Some(&w) = self.rdram.get((pa >> 2) as usize) {
            return w;
        }
        match pa >> 20 {
            // RDRAM that is not fitted, and its own registers.
            0x000..=0x03F => 0,
            0x040 => match pa >> 16 & 0xF {
                // DMEM and IMEM repeat up to the registers `[T:
                // sp_memory/mod.rs]`.
                0..=3 => self.spmem[(pa >> 2 & 0x7FF) as usize],
                4 => self.sp_read(pa),
                8 => self.rsp().pc,
                _ => 0,
            },
            0x041 => self.rdp.read(pa >> 2 & 7),
            0x043 => match pa & 0xC {
                0x0 => self.mi_mode,
                0x4 => 0x0202_0102, // [W: MIPS Interface, MI_VERSION]
                0x8 => self.mi_intr,
                _ => self.mi_mask,
            },
            0x044 => self.vi.get((pa >> 2 & 0xF) as usize).copied().unwrap_or(0),
            0x045 => match pa & 0x1C {
                0x0C => 0, // AI_STATUS: nothing playing
                r => self.ai[(r >> 2) as usize % 6],
            },
            0x046 => self.pi_read(pa),
            0x047 => self.ri[(pa >> 2 & 7) as usize],
            0x048 => self.si_read(pa),
            0x050..=0x1FB => self.cart_read(pa, given & 2 != 0),
            0x1FC => {
                let off = pa & 0xF_FFFF;
                if (0x7C0..0x800).contains(&off) {
                    let i = (off - 0x7C0) as usize;
                    u32::from_be_bytes([
                        self.pif_ram[i],
                        self.pif_ram[i + 1],
                        self.pif_ram[i + 2],
                        self.pif_ram[i + 3],
                    ])
                } else {
                    // The PIF's ROM is not here, and after boot it is not
                    // on the console either `[W: PIF-NUS]`.
                    0
                }
            }
            _ => {
                self.unmapped.get_or_insert(pa);
                0
            }
        }
    }

    /// SP memory takes only the first half of a doubleword store `[T:
    /// sp_memory/mod.rs, "spmem: SD"]`. That is all that test measures;
    /// the other devices are left taking both halves, which nothing here
    /// measures either way.
    fn write_second(&mut self, pa: u32, data: u32, be: u8) {
        if pa >> 20 == 0x040 && pa >> 16 & 0xF < 4 {
            return;
        }
        // The low half of a doubleword whose high half was a repeat
        // write: the pattern is all 64 bits of it.
        if let Some(start) = self.mi_repeated.take() {
            self.mi_repeat(start, data, true);
            return;
        }
        self.write(pa, data, be);
    }

    fn write(&mut self, pa: u32, data: u32, be: u8) {
        self.mi_repeated = None;
        if self.mi_mode & 0x80 != 0 && self.rdram.get((pa >> 2) as usize).is_some() {
            // Where the store began: the first lane it enables.
            let first = (be << 4).leading_zeros().min(3);
            let start = (pa & !3) + first;
            self.mi_repeat(start, data, false);
            self.mi_mode &= !0x80;
            self.mi_repeated = Some(start);
            return;
        }
        if let Some(w) = self.rdram.get_mut((pa >> 2) as usize) {
            if be == 0xF {
                *w = data;
            } else {
                let mut mask = 0;
                for lane in 0..4 {
                    if be >> lane & 1 != 0 {
                        mask |= 0xFF << (8 * lane);
                    }
                }
                *w = (*w & !mask) | (data & mask);
            }
            return;
        }
        // Everything that is not RDRAM takes the whole word whatever was
        // enabled: a byte or halfword store writes the register shifted
        // into place with zeros below it `[T: sp_memory/mod.rs,
        // pif_memory/mod.rs]`, which is exactly what the bus carries.
        match pa >> 20 {
            0x000..=0x03F => {}
            0x040 => match pa >> 16 & 0xF {
                0..=3 => self.spmem[(pa >> 2 & 0x7FF) as usize] = data,
                4 => self.sp_write(pa, data),
                8 => self.rsp_mut().set_pc(data),
                _ => {}
            },
            0x041 => self.dp_write(pa, data),
            0x043 => self.mi_write(pa, data),
            0x044 => {
                let r = (pa >> 2 & 0xF) as usize;
                if r == 4 {
                    // A write to V_CURRENT acknowledges the interrupt
                    // `[W: Video Interface]`.
                    self.mi_intr &= !MI_VI;
                } else if r < 14 {
                    self.vi[r] = data;
                }
            }
            0x045 => {
                let r = (pa >> 2 & 7) as usize;
                if r < 6 && r != 3 {
                    self.ai[r] = data;
                }
            }
            0x046 => self.pi_write(pa, data),
            0x047 => self.ri[(pa >> 2 & 7) as usize] = data,
            0x048 => self.si_write(pa, data),
            0x050..=0x1FB => self.cart_write(pa, data),
            0x1FC => {
                let off = pa & 0xF_FFFF;
                if (0x7C0..0x800).contains(&off) {
                    let i = (off - 0x7C0) as usize;
                    self.pif_ram[i..i + 4].copy_from_slice(&data.to_be_bytes());
                    if i == 0x3C {
                        self.pif_command();
                    }
                }
            }
            _ => {
                self.unmapped.get_or_insert(pa);
            }
        }
    }
}

/// The processor and the console: what a test drives.
pub struct Machine {
    /// The processor.
    pub cpu: Cpu,
    /// Everything else.
    pub bus: Console,
}

impl Machine {
    /// A console with 8 MiB of RDRAM and `rom` in the cartridge slot, big
    /// endian (`.z64`). It is not booted: call [`Machine::boot_ipl3`] or
    /// [`Machine::boot_direct`].
    pub fn new(rom: &[u8]) -> Machine {
        Machine::with_rdram(rom, 8 << 20)
    }

    /// The same with a chosen amount of RDRAM, in bytes.
    pub fn with_rdram(rom: &[u8], rdram_bytes: usize) -> Machine {
        let mut cpu = Cpu::new();
        cpu.fpu = true;
        cpu.cache = true;
        Machine {
            cpu,
            bus: Console::new(rom, rdram_bytes),
        }
    }

    /// What the PIF ROM's two stages leave behind, without their code:
    /// the state in which the cartridge's own boot code — IPL3, the
    /// ROM's first 4 KiB — starts running from DMEM.
    ///
    /// * the ROM's first 4 KiB are in DMEM and the program counter is at
    ///   `A400_0040` `[W: Initial Program Load]`;
    /// * `Status` is `3400_0000` and `Config` reads `7006_E463`, and the
    ///   stack pointer is `A400_1FF0` `[W: Initial Program Load]`, the
    ///   first two also `[T: startup/mod.rs]`;
    /// * `s3` to `s7` — ROM type 0, TV type 1 (NTSC), reset type 0, the
    ///   CIC seed `3F` and version 0 — and the same seed in PIF RAM at
    ///   `0x24` are **recalled, not cited**: the wiki pages read say the
    ///   PIF writes boot information there and do not give its layout.
    ///   libdragon's boot code reports TV type 1 with them, which is all
    ///   that has been observed;
    /// * the RSP is halted, PI's interrupt is clear and `VI_V_INTR` is
    ///   `3FF` `[W: Initial Program Load]`;
    /// * `RI_SELECT` reads `14`, as on a console whose RDRAM is already
    ///   initialised, so that boot code which looks skips the
    ///   initialisation this model has no RDRAM registers for
    ///   `[T: README]`.
    pub fn boot_ipl3(&mut self) {
        self.boot_devices();
        self.cpu.status = 0x3400_0000;
        self.cpu.gpr[19] = 0;
        self.cpu.gpr[20] = 1;
        self.cpu.gpr[21] = 0;
        self.cpu.gpr[22] = 0x3F;
        self.cpu.gpr[23] = 0;
        self.cpu.gpr[29] = 0xFFFF_FFFF_A400_1FF0;
        self.cpu.jump(0xFFFF_FFFF_A400_0040);
    }

    /// The part of `boot_ipl3` that is not the processor's: the devices
    /// as the PIF ROM leaves them. For a processor that is somebody
    /// else's — the RTL — and gets its own registers some other way.
    pub fn boot_devices(&mut self) {
        for i in 0..0x400 {
            self.bus.spmem[i] = self.bus.rom_word(4 * i as u32).unwrap_or(0);
        }
        self.bus.pif_ram[0x26] = 0x3F;
        self.bus.pif_ram[0x27] = 0x3F;
        self.bus.vi[3] = 0x3FF;
        self.bus.ri[3] = 0x14;
    }

    /// The whole boot's effect for a ROM laid out the historical way, with
    /// none of anybody's boot code run: 1 MiB from offset `0x1000` copied
    /// to the address the header gives at offset 8, and a jump there
    /// `[W: ROM Header]`. The three low-memory words libdragon's
    /// compatibility boot code documents are written — TV type at
    /// `8000_0300`, reset type at `8000_030C`, memory size at `8000_0318`
    /// `[L]`. Programs deriving PI addresses from the cartridge base
    /// also need the uncached mapping at `8000_0308`. No checksum is looked at.
    pub fn boot_direct(&mut self) {
        self.boot_direct_with_seed(0x3F);
    }

    /// Direct boot with the same seed-dependent handoff as the RTL stub.
    pub fn boot_direct_with_seed(&mut self, seed: u8) {
        self.boot_ipl3();
        self.cpu.gpr[22] = u64::from(seed);
        let adjust = match seed {
            0x78 => {
                // Observed at entry after a 6103 boot in the executor.
                self.bus.spmem[0] = 0xFFFF_FFFF;
                self.bus.spmem[0x400] = 0x17D7;
                0x10_0000
            }
            0x85 => 0x20_0000,
            _ => 0,
        };
        let entry = self.bus.rom_word(8).unwrap_or(0).wrapping_sub(adjust);
        let base = entry & 0x1FFF_FFFF;
        for i in 0..(1 << 20) / 4 {
            let w = self.bus.rom_word(0x1000 + 4 * i).unwrap_or(0);
            self.bus.set_rdram_word(base + 4 * i, w);
        }
        let size = (self.bus.rdram.len() * 4) as u32;
        self.bus.set_rdram_word(0x300, 1);
        self.bus.set_rdram_word(0x308, 0xB000_0000);
        self.bus.set_rdram_word(0x30C, 0);
        self.bus.set_rdram_word(0x318, size);
        self.cpu.jump(u64::from(entry) | 0xFFFF_FFFF_0000_0000);
    }

    /// One instruction, an exception entry, or an interrupt: one event of
    /// the kind `vr4300`'s `dbg_*` ports show.
    pub fn step(&mut self) -> Event {
        self.cpu.irq = self.bus.irq();
        let event = self.cpu.step(&mut self.bus);
        self.bus.tick();
        event
    }

    /// One instruction of the RSP alone, the processor standing still;
    /// `None` when the RSP is halted. For holding an RSP to this one.
    pub fn step_rsp(&mut self) -> Option<rsp::Event> {
        self.bus.rsp_step();
        self.bus.rsp_event
    }

    /// Runs until `done` says so or `limit` steps have gone, and returns
    /// the steps taken; `limit` back means it did not finish.
    pub fn run(&mut self, limit: u64, mut done: impl FnMut(&Machine) -> bool) -> u64 {
        for n in 0..limit {
            if done(self) {
                return n;
            }
            self.step();
        }
        limit
    }

    /// Runs until the IS-Viewer text contains `needle`, looking each time
    /// something is printed.
    pub fn run_until_text(&mut self, needle: &str, limit: u64) -> bool {
        let mut seen = usize::MAX;
        let steps = self.run(limit, |m| {
            if m.text_len() == seen {
                return false;
            }
            seen = m.text_len();
            m.text().contains(needle)
        });
        steps < limit
    }

    /// Everything the ROM has printed through the IS-Viewer.
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.bus.text).into_owned()
    }

    /// How many bytes that is, which is cheap to ask every step.
    pub fn text_len(&self) -> usize {
        self.bus.text.len()
    }

    /// Steps taken since power-on.
    pub fn steps(&self) -> u64 {
        self.bus.steps
    }

    /// The frame the VI registers describe, as (width, height, bytes a
    /// pixel), or `None` while the VI is blanked: `VI_STATUS` bits 1:0
    /// give the pixel size, `VI_WIDTH` the line length in pixels, and the
    /// height is the visible half-lines scaled by `VI_Y_SCALE`, which is
    /// 2.10 `[W: Video Interface]`.
    pub fn frame_geometry(&self) -> Option<(u32, u32, u32)> {
        let vi = &self.bus.vi;
        let bytes = match vi[0] & 3 {
            2 => 2,
            3 => 4,
            _ => return None,
        };
        let width = vi[2] & 0xFFF;
        let (start, end) = (vi[10] >> 16 & 0x3FF, vi[10] & 0x3FF);
        let height = (end.saturating_sub(start) / 2 * (vi[13] & 0xFFF)) >> 10;
        (width != 0 && height != 0).then_some((width, height, bytes))
    }

    /// FNV-1a over the bytes of that frame in RDRAM, from `VI_ORIGIN`, in
    /// address order. `None` while the VI is blanked.
    pub fn frame_hash(&self) -> Option<u64> {
        let (width, height, bytes) = self.frame_geometry()?;
        let origin = self.bus.vi[1] & 0x00FF_FFFF;
        let mut h = FNV_START;
        for i in 0..width * height * bytes {
            h = (h ^ u64::from(self.bus.rdram_byte(origin + i))).wrapping_mul(FNV_PRIME);
        }
        Some(h)
    }
}
