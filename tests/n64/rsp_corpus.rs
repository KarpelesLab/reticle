//! The RSP corpus: programs for the RSP, and what the executor says each
//! does. `ip/cpu/n64_rsp` is held to it by `tests/ip_n64_rsp.rs`.
//!
//! There is no second model of the RSP: the executor's (`rsp.rs`) is the
//! specification, held to consoles by n64-systemtest, and this module
//! writes the vectors out of it. A case is an image of IMEM and of DMEM;
//! it is run from address zero until BREAK, being started again each
//! time it halts itself, and what is recorded is every step's event
//! folded into a hash, and the whole state as the run ends.
//!
//! The programs are random, in four flavours — vector arithmetic, vector
//! loads and stores, the scalar core with its branches, and the SP
//! registers with halts and single steps — and every one of them takes
//! its operands from DMEM, which is half noise and half the values that
//! matter to a 16-bit fixed-point unit.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use super::cpu::Bus;
use super::machine::Machine;
use super::rsp;

/// One case: the memories before the run, and the run's result.
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct Case {
    /// The case's name.
    pub name: String,
    /// IMEM by word index, where it is not zero.
    pub imem: BTreeMap<u32, u32>,
    /// DMEM by word index, where it is not zero.
    pub dmem: BTreeMap<u32, u32>,
    /// RDRAM by word index (the byte address over four), where it is not
    /// zero. Only the cases that do SP DMA have any.
    pub rdram: BTreeMap<u32, u32>,
    /// What the processor writes to the SP's registers before it starts
    /// the RSP, in order: (the register's number, the value). On the RTL
    /// a transfer these start is still running when the next is written,
    /// and the processor asks SP_STATUS and SP_DMA_FULL meanwhile.
    pub cpu: Vec<(u32, u32)>,
    /// What the run did.
    pub end: Outcome,
}

/// What a run did and left.
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct Outcome {
    /// Instructions run.
    pub steps: u64,
    /// Times it halted without BREAK and was started again.
    pub restarts: u64,
    /// FNV-1a over every step's address, register and value.
    pub hash: u64,
    /// The scalar registers.
    pub gpr: [u32; 32],
    /// The vector registers.
    pub vpr: [[u16; 8]; 32],
    /// The accumulator.
    pub acc: [u64; 8],
    /// VCO, VCC, VCE.
    pub flags: (u16, u16, u8),
    /// SP_PC.
    pub pc: u32,
    /// SP_STATUS.
    pub status: u32,
    /// The SP's interrupt, as MI sees it.
    pub irq: bool,
    /// Every word of DMEM that is not what it was, by word index.
    pub out: BTreeMap<u32, u32>,
    /// And of IMEM, which only a DMA can change.
    pub iout: BTreeMap<u32, u32>,
    /// And of RDRAM, inside [`RDRAM_WINDOWS`].
    pub rout: BTreeMap<u32, u32>,
}

/// xorshift64*, so the corpus is the same on every machine.
pub struct Rng(u64);

impl Rng {
    /// A generator for this seed.
    pub fn new(seed: u64) -> Rng {
        Rng(seed
            .wrapping_mul(0x9E37_79B9_7F4A_7C15)
            .wrapping_add(0x0123_4567)
            | 1)
    }

    /// The next 32 bits.
    pub fn next(&mut self) -> u32 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 32) as u32
    }

    /// A number below `n`.
    pub fn below(&mut self, n: u32) -> u32 {
        self.next() % n
    }

    fn pick<T: Copy>(&mut self, from: &[T]) -> T {
        from[self.below(from.len() as u32) as usize]
    }
}

// Encodings.
fn i_type(op: u32, rs: u32, rt: u32, imm: u32) -> u32 {
    op << 26 | rs << 21 | rt << 16 | (imm & 0xFFFF)
}
fn r_type(func: u32, rd: u32, rs: u32, rt: u32, sa: u32) -> u32 {
    rs << 21 | rt << 16 | rd << 11 | sa << 6 | func
}
fn vec(func: u32, vd: u32, vs: u32, vt: u32, e: u32) -> u32 {
    18 << 26 | 1 << 25 | e << 21 | vt << 16 | vs << 11 | vd << 6 | func
}
fn vmem(store: bool, kind: u32, vt: u32, e: u32, base: u32, offset: u32) -> u32 {
    (if store { 58 } else { 50 }) << 26
        | base << 21
        | vt << 16
        | kind << 11
        | e << 7
        | (offset & 0x7F)
}
fn cop(z: u32, sub: u32, rt: u32, rd: u32, e: u32) -> u32 {
    (16 + z) << 26 | sub << 21 | rt << 16 | rd << 11 | e << 7
}
const BREAK: u32 = 13;

/// A lane's worth of something a fixed-point unit cares about.
fn lane(rng: &mut Rng) -> u32 {
    match rng.below(8) {
        0 => rng.pick(&[
            0, 1, 2, 0xFFFF, 0xFFFE, 0x7FFF, 0x8000, 0x8001, 0x4000, 0xC000,
        ]),
        // A random number of significant bits, either sign.
        1 | 2 => {
            let v = rng.next() & 0xFFFF & ((1 << (1 + rng.below(16))) - 1);
            if rng.below(2) == 0 {
                v
            } else {
                v.wrapping_neg() & 0xFFFF
            }
        }
        _ => rng.next() & 0xFFFF,
    }
}

struct Builder {
    rng: Rng,
    words: Vec<u32>,
    rdram: BTreeMap<u32, u32>,
}

impl Builder {
    fn data_reg(&mut self) -> u32 {
        1 + self.rng.below(15)
    }

    fn pointer(&mut self) -> u32 {
        16 + self.rng.below(8)
    }

    fn vreg(&mut self) -> u32 {
        self.rng.below(32)
    }

    /// An instruction that is safe anywhere, a delay slot included.
    fn plain(&mut self, flavour: u32) -> u32 {
        let pick = self.rng.below(100);
        let weights: [u32; 4] = match flavour {
            0 => [70, 80, 90, 100], // vector arithmetic
            1 => [10, 75, 85, 100], // vector loads and stores
            2 => [5, 10, 15, 100],  // the scalar core
            _ => [20, 30, 40, 80],  // a bit of everything, and COP0
        };
        if pick < weights[0] {
            self.vector_op()
        } else if pick < weights[1] {
            self.vector_mem()
        } else if pick < weights[2] {
            self.vector_move()
        } else if pick < weights[3] {
            self.scalar()
        } else {
            self.cop0()
        }
    }

    fn vector_op(&mut self) -> u32 {
        // Every function number there is, the ones that exist more often.
        let func = if self.rng.below(8) == 0 {
            self.rng.below(64)
        } else {
            self.rng.pick(&[
                0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 19, 20, 21, 29, 32,
                33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43, 44, 45, 48, 49, 50, 51, 52, 53, 54, 36,
                37, 37, 36, 48, 49, 50, 52, 53, 54, 0, 8, 12, 13, 14, 15,
            ])
        };
        let (vd, vs, vt) = (self.vreg(), self.vreg(), self.vreg());
        vec(func, vd, vs, vt, self.rng.below(16))
    }

    fn vector_mem(&mut self) -> u32 {
        let store = self.rng.below(2) == 0;
        let kind = if self.rng.below(12) == 0 {
            self.rng.below(32)
        } else {
            self.rng.below(12)
        };
        let (vt, e, base) = (self.vreg(), self.rng.below(16), self.pointer());
        let offset = match self.rng.below(4) {
            0 => 0,
            1 => self.rng.below(128),
            _ => self.rng.below(4),
        };
        vmem(
            store,
            kind,
            vt,
            e,
            if self.rng.below(6) == 0 { 0 } else { base },
            offset,
        )
    }

    fn vector_move(&mut self) -> u32 {
        let (rt, vs, e) = (self.data_reg(), self.vreg(), self.rng.below(16));
        match self.rng.below(6) {
            0 | 1 => cop(2, 0, rt, vs, e),
            2 | 3 => cop(2, 4, rt, vs, e),
            4 => cop(2, 2, rt, vs & 3, e),
            _ => cop(2, 6, rt, vs & 3, e),
        }
    }

    fn scalar(&mut self) -> u32 {
        let (rd, rs, rt) = (self.data_reg(), self.rng.below(24), self.rng.below(24));
        let imm = match self.rng.below(3) {
            0 => self.rng.pick(&[0, 1, 0xFFFF, 0x8000, 0x7FFF, 4, 0xFFC]),
            _ => self.rng.next() & 0xFFFF,
        };
        match self.rng.below(16) {
            0..=4 => {
                let func = self
                    .rng
                    .pick(&[0, 2, 3, 4, 6, 7, 32, 33, 34, 35, 36, 37, 38, 39, 42, 43]);
                r_type(func, rd, rs, rt, self.rng.below(32))
            }
            5..=8 => i_type(self.rng.pick(&[8, 9, 10, 11, 12, 13, 14, 15]), rs, rd, imm),
            // Loads and stores, through a pointer and at any alignment.
            9..=11 => {
                let op = self.rng.pick(&[32, 33, 35, 36, 37, 39]);
                i_type(op, self.pointer(), rd, self.rng.below(64).wrapping_sub(16))
            }
            12..=14 => {
                let op = self.rng.pick(&[40, 41, 43]);
                i_type(op, self.pointer(), rt, self.rng.below(64).wrapping_sub(16))
            }
            // Something that is no instruction of the RSP's, and so nothing:
            // the multiplies, the 64-bit ones, the unaligned ones, the traps.
            _ => {
                if self.rng.below(2) == 0 {
                    let func = self
                        .rng
                        .pick(&[1, 5, 12, 16, 18, 24, 25, 26, 27, 44, 45, 48, 52, 56]);
                    r_type(func, rd, rs, rt, 0)
                } else {
                    i_type(
                        self.rng.pick(&[20, 24, 25, 26, 27, 34, 38, 42, 46, 55, 63]),
                        rs,
                        rd,
                        imm,
                    )
                }
            }
        }
    }

    /// The SP registers as the RSP reaches them. Never a DMA length, which
    /// would start one, and never a DP register, which is another block's.
    fn cop0(&mut self) -> u32 {
        let rt = self.data_reg();
        match self.rng.below(8) {
            0..=2 => cop(0, 0, rt, self.rng.pick(&[0, 1, 4, 4, 5, 6, 7]), 0),
            3 => cop(0, 4, rt, self.rng.pick(&[0, 1, 7]), 0),
            // Status, from the register this builder keeps a mask in.
            _ => cop(0, 4, 24 + self.rng.below(4), 4, 0),
        }
    }

    /// One instruction, or a branch with its slot and what it jumps over.
    fn emit(&mut self, flavour: u32) {
        let branchy = match flavour {
            2 => 22,
            3 => 12,
            _ => 4,
        };
        if self.rng.below(100) >= branchy {
            let w = self.plain(flavour);
            self.words.push(w);
            return;
        }
        // Forward only, so that every program ends.
        let skip = 1 + self.rng.below(3);
        let (rs, rt) = (self.rng.below(24), self.rng.below(24));
        let at = self.words.len() as u32;
        let word = match self.rng.below(12) {
            0 => i_type(4, rs, rs, skip),
            1 => i_type(4, rs, rt, skip),
            2 => i_type(5, rs, rt, skip),
            3 => i_type(6, rs, 0, skip),
            4 => i_type(7, rs, 0, skip),
            5 => i_type(1, rs, self.rng.pick(&[0, 1, 16, 17]), skip),
            6 => i_type(1, rs, self.rng.pick(&[0, 1, 16, 17, 2, 3, 18, 19]), skip),
            7 => 2 << 26 | (at + 2 + skip),
            8 => 3 << 26 | (at + 2 + skip),
            // A likely branch does not exist.
            9 => i_type(20 + self.rng.below(4), rs, rt, skip),
            // A jump through a register, loaded with where to go.
            _ => {
                let link = self.rng.below(2) == 0;
                // High bits and low bits that the 12-bit counter drops.
                let noise = (self.rng.below(16) << 12) | self.rng.below(4);
                self.words
                    .push(i_type(13, 0, 23, (4 * (at + 3 + skip)) | noise));
                r_type(if link { 9 } else { 8 }, self.data_reg(), 23, 0, 0)
            }
        };
        self.words.push(word);
        // The slot: now and then a branch of its own.
        if self.rng.below(12) == 0 {
            let s = self.rng.below(24);
            let w = i_type(self.rng.pick(&[4, 5]), s, s, 1 + self.rng.below(3));
            self.words.push(w);
        } else {
            let w = self.plain(flavour);
            self.words.push(w);
        }
        for _ in 0..skip + 3 {
            let w = self.plain(flavour);
            self.words.push(w);
        }
    }
}

/// DMEM for a case: lanes that matter, and noise.
fn data(rng: &mut Rng) -> BTreeMap<u32, u32> {
    let mut dmem = BTreeMap::new();
    for word in 0..1024 {
        let v = lane(rng) << 16 | lane(rng);
        if v != 0 {
            dmem.insert(word, v);
        }
    }
    dmem
}

impl Builder {
    /// What every program starts with: the scalar registers — data, then
    /// pointers into DMEM at every alignment and on both sides of its end,
    /// then status masks; r23 is left for jumps — all 32 vector registers
    /// out of DMEM, and the three flag registers.
    fn prologue(&mut self, flavour: u32) {
        for r in 1..16 {
            let v = self.rng.next();
            self.words.push(i_type(15, 0, r, v >> 16));
            self.words.push(i_type(13, r, r, v));
        }
        for r in 16..23 {
            let v = match self.rng.below(4) {
                0 => 16 * self.rng.below(250),
                1 => 0xFF0 + self.rng.below(32),
                _ => self.rng.below(0x1000),
            };
            self.words.push(i_type(13, 0, r, v));
        }
        for r in 24..28 {
            // Signals, the interrupt, interrupt on break and BROKE: every
            // pair of set and clear, sometimes both at once.
            let mut v = self.rng.next() & 0x01FF_FF9C;
            if flavour == 3 {
                // And now and then single step, or a halt.
                v |= match self.rng.below(6) {
                    0 => 0x40,
                    1 => 0x20,
                    2 => 0x02,
                    3 => 0x60,
                    _ => 0,
                };
            }
            self.words.push(i_type(15, 0, r, v >> 16));
            self.words.push(i_type(13, r, r, v));
        }
        for v in 0..32 {
            let offset = self.rng.below(128);
            self.words.push(vmem(false, 4, v, 0, 0, offset));
        }
        for which in 0..3 {
            let r = self.data_reg();
            self.words.push(cop(2, 6, r, which, 0));
        }
    }

    fn finish(mut self, name: String, dmem: BTreeMap<u32, u32>) -> Case {
        self.words.push(BREAK);
        assert!(self.words.len() < 1000, "{name} does not fit IMEM");
        let imem = self
            .words
            .iter()
            .enumerate()
            .filter(|&(_, &w)| w != 0)
            .map(|(i, &w)| (i as u32, w))
            .collect();
        let mut case = Case {
            name,
            imem,
            dmem,
            rdram: std::mem::take(&mut self.rdram),
            cpu: Vec::new(),
            end: Outcome::default(),
        };
        case.end = run_on_executor(&case);
        case
    }
}

/// A case of SP DMA **started by the processor**: a dozen transfers, each
/// three writes of the registers, one after another without waiting for
/// more than DMA_FULL — which on the part and on the RTL means each is
/// asked for while the one before runs — and then a short program that
/// reads the registers and loads some of what arrived.
///
/// On the executor a transfer is done as it is asked for, so this file
/// only says where everything ends up. That the processor is *answered*
/// while a transfer runs, with DMA_BUSY and DMA_FULL set, is what
/// `tests/ip_n64_rsp.rs` asks of the RTL as it plays these writes.
pub fn cpu_dma_case(index: u32, seed: u64) -> Case {
    let mut rng = Rng::new(seed ^ 0xC9D);
    let dmem = data(&mut rng);
    let mut rdram = BTreeMap::new();
    for (from, to) in RDRAM_WINDOWS {
        for i in from..to {
            rdram.insert(i, rng.next());
        }
    }
    let mut b = Builder {
        rng,
        words: Vec::new(),
        rdram,
    };
    let mut cpu = Vec::new();
    for n in 0..12 {
        let out = b.rng.below(3) == 0;
        let len = b.rng.below(96) | b.rng.below(3) << 12 | b.rng.below(4) << 23;
        // Into IMEM only above the program.
        let mem = match b.rng.below(4) {
            0 => 0x0FC0 + b.rng.below(0x40),
            1 if out => 0x1000 + b.rng.below(0x1000),
            1 => 0x1800 + b.rng.below(0x600),
            _ => b.rng.below(0x1000),
        };
        // Now and then an address is left where the last transfer ended,
        // which is where the next then goes on from — but never the SP's
        // when that could carry a transfer into the program.
        if n == 0 || !out || b.rng.below(4) != 0 {
            cpu.push((0, mem));
        }
        if n == 0 || b.rng.below(4) != 0 {
            let ram = b.ram_address();
            cpu.push((1, ram));
        }
        cpu.push((if out { 3 } else { 2 }, len));
    }
    for reg in [0, 1, 2, 3, 4, 5, 6] {
        b.words.push(cop(0, 0, 4 + reg, reg, 0));
    }
    for i in 0..12 {
        let at = b.rng.below(0x3FF) * 4;
        b.words.push(i_type(35, 0, 12 + i, at));
    }
    b.words.push(BREAK);
    let imem = b
        .words
        .iter()
        .enumerate()
        .map(|(i, &w)| (i as u32, w))
        .collect();
    let mut case = Case {
        name: format!("cpu_dma_{index:03}"),
        imem,
        dmem,
        rdram: std::mem::take(&mut b.rdram),
        cpu,
        end: Outcome::default(),
    };
    case.end = run_on_executor(&case);
    case
}

/// A random case of the given flavour: 0 vector arithmetic, 1 vector loads
/// and stores, 2 the scalar core, 3 the SP registers, halts and steps.
pub fn random_case(index: u32, flavour: u32, seed: u64, length: u32) -> Case {
    let names = ["vec", "mem", "cpu", "ctl"];
    let mut rng = Rng::new(seed);
    let dmem = data(&mut rng);
    let mut b = Builder {
        rng,
        words: Vec::new(),
        rdram: BTreeMap::new(),
    };
    b.prologue(flavour);
    while (b.words.len() as u32) < length {
        b.emit(flavour);
    }
    b.finish(format!("{}_{index:03}", names[flavour as usize]), dmem)
}

/// A case that goes through every combination of something, which random
/// programs of this length do not: sweep 0 is every kind of vector load
/// at every element, each stored straight back out; 1 every kind of
/// vector store at every element, each to a place of its own; 2 to 5 a
/// quarter each of the 64 vector function numbers at all 16 elements,
/// each followed by a move of one lane of its result to a scalar
/// register, so that it is in the trace, with the flags read and rewritten
/// as it goes.
pub fn sweep_case(sweep: u32, seed: u64) -> Case {
    let mut rng = Rng::new(seed ^ 0x5EE9 ^ u64::from(sweep) << 32);
    let dmem = data(&mut rng);
    let mut b = Builder {
        rng,
        words: Vec::new(),
        rdram: BTreeMap::new(),
    };
    b.prologue(0);
    // r16 is where loads read and r17 where results go, 16 bytes each.
    let source = 0x800 + b.rng.below(16);
    let results = if sweep == 1 { b.rng.below(8) } else { 0 };
    b.words.push(i_type(13, 0, 16, source));
    b.words.push(i_type(13, 0, 17, results));
    match sweep {
        0 => {
            for kind in 0..12 {
                for e in 0..16 {
                    let vt = b.vreg();
                    let offset = b.rng.below(3);
                    b.words.push(vmem(false, kind, vt, e, 16, offset));
                    b.words.push(vmem(true, 4, vt, 0, 17, 0));
                    b.words.push(i_type(9, 17, 17, 16));
                }
            }
        }
        1 => {
            for kind in 0..12 {
                for e in 0..16 {
                    let vt = b.vreg();
                    b.words.push(vmem(true, kind, vt, e, 17, 0));
                    b.words.push(i_type(9, 17, 17, 16));
                }
            }
        }
        _ => {
            for func in 16 * (sweep - 2)..16 * (sweep - 1) {
                for e in 0..16 {
                    let (vd, vs, vt) = (b.vreg(), b.vreg(), b.vreg());
                    // Random lanes are almost never equal, and almost never
                    // each other's complement, and those are the cases the
                    // compares and the clips turn on: make them so.
                    match e & 7 {
                        2 | 6 => b.words.push(vec(43, vt, vs, vs, 0)),
                        4 => b.words.push(vec(42, vt, vs, vs, 0)),
                        _ => {}
                    }
                    // VCL is the second half of a clip that VCH begins.
                    if func == 36 && e & 1 != 0 {
                        let scratch = b.vreg();
                        b.words.push(vec(37, scratch, vs, vt, e));
                    }
                    b.words.push(vec(func, vd, vs, vt, e));
                    let rt = b.data_reg();
                    let lane = if func >= 48 { vs & 7 } else { b.rng.below(8) };
                    b.words.push(cop(2, 0, rt, vd, 2 * lane));
                    match e & 3 {
                        // The flags, read; and now and then set to
                        // something else, so that every state of them
                        // meets every function.
                        1 => b.words.push(cop(2, 2, rt, b.rng.below(3), 0)),
                        // After complementary operands, the two registers
                        // such operands are the only way into.
                        2 => b
                            .words
                            .push(cop(2, 2, rt, if e & 4 == 0 { 2 } else { 0 }, 0)),
                        3 => {
                            let from = b.data_reg();
                            let which = b.rng.below(3);
                            b.words.push(cop(2, 6, from, which, 0));
                        }
                        _ => {}
                    }
                }
                // A third of the accumulator, where it can be seen.
                let vd = b.vreg();
                b.words.push(vec(29, vd, 0, 0, 8 + func % 3));
                let rt = b.data_reg();
                b.words.push(cop(2, 0, rt, vd, 2 * (func & 7)));
            }
        }
    }
    let names = ["loads", "stores", "ops_00", "ops_16", "ops_32", "ops_48"];
    b.finish(format!("sweep_{}", names[sweep as usize]), dmem)
}

impl Builder {
    fn li(&mut self, r: u32, v: u32) {
        self.words.push(i_type(15, 0, r, v >> 16));
        self.words.push(i_type(13, r, r, v));
    }

    /// One SP DMA, started by the RSP itself, and then the registers read
    /// back and a word of what it moved loaded, so that it is in the
    /// trace. `out` is towards RDRAM.
    fn dma(&mut self, out: bool, mem: u32, ram: u32, len: u32) {
        self.li(1, mem);
        self.words.push(cop(0, 4, 1, 0, 0));
        self.li(2, ram);
        self.words.push(cop(0, 4, 2, 1, 0));
        self.li(3, len);
        self.words.push(cop(0, 4, 3, if out { 3 } else { 2 }, 0));
        for reg in [0, 1, 2, 3, 4, 6] {
            self.words.push(cop(0, 0, 4 + reg, reg, 0));
        }
        self.words.push(i_type(35, 0, 12, mem & 0xFF8));
    }

    fn ram_address(&mut self) -> u32 {
        let noise = self.rng.below(8) | self.rng.below(2) << 24 | self.rng.below(4) << 28;
        noise
            | match self.rng.below(8) {
                // Across the end of the 8 MiB that are there.
                0 => 0x7F_FFE0 + 8 * self.rng.below(4),
                // Past it, where there is nothing: zeros in, nothing out.
                1 => 0x80_0000 + 8 * self.rng.below(0x1000),
                // Across the end of the 24 bits, round to the bottom.
                2 => 0xFF_FFE0 + 8 * self.rng.below(4),
                3 => 0x7F_F000 + 8 * self.rng.below(0x1F0),
                _ => 8 * self.rng.below(0x3E0),
            }
    }
}

/// A case of SP DMA: transfers both ways, into and out of both memories,
/// of every length up to a few rows, with rows counted and skipped, at
/// addresses that wrap inside DMEM and inside IMEM, cross the end of
/// RDRAM and lie beyond it. Between them, ordinary instructions, which
/// load what arrived.
///
/// A transfer *into* IMEM only goes above the program or wraps onto its
/// first words, which have run by then and are never run again.
pub fn dma_case(index: u32, seed: u64) -> Case {
    let mut rng = Rng::new(seed ^ 0xD3A);
    let dmem = data(&mut rng);
    let mut rdram = BTreeMap::new();
    for (from, to) in RDRAM_WINDOWS {
        for i in from..to {
            rdram.insert(i, rng.next());
        }
    }
    let mut b = Builder {
        rng,
        words: Vec::new(),
        rdram,
    };
    b.prologue(2);
    for n in 0..24 {
        let out = b.rng.below(2) == 0;
        let rows = b.rng.below(4);
        let len = match n {
            // The longest there is in one row: all of a memory, and more.
            0 => 0xFFF,
            _ => b.rng.below(48) | rows << 12 | (b.rng.below(4) << 23) | (b.rng.below(8) << 20),
        };
        let mem = match (n, b.rng.below(6)) {
            (0, _) => 0x0010,
            // The end of DMEM, to wrap inside it.
            (_, 0) => 0x0FC0 + b.rng.below(0x40),
            // The end of IMEM, likewise.
            (_, 1) => 0x1FC0 + b.rng.below(0x40),
            (_, 2) if out => 0x1000 + b.rng.below(0x1000),
            (_, 2) => 0x1C00 + b.rng.below(0x300),
            _ => b.rng.below(0x1000),
        };
        // The first is out of DMEM, so that nothing of IMEM is replaced.
        let ram = if n == 0 { 0x200 } else { b.ram_address() };
        b.dma(out || n == 0, mem, ram, len);
        for _ in 0..b.rng.below(4) {
            let w = b.plain(2);
            b.words.push(w);
        }
    }
    b.finish(format!("dma_{index:03}"), dmem)
}

/// A corpus's cases: the six sweeps, `per_flavour` random ones of each of
/// the four kinds, two of SP DMA by the RSP and two by the processor.
pub fn cases(per_flavour: u32, seed: u64, length: u32) -> Vec<Case> {
    let mut out: Vec<Case> = (0..6).map(|sweep| sweep_case(sweep, seed)).collect();
    out.extend((0..2).map(|i| dma_case(i, seed * 10 + u64::from(i))));
    out.extend((0..2).map(|i| cpu_dma_case(i, seed * 10 + u64::from(i))));
    for flavour in 0..4 {
        for i in 0..per_flavour {
            let s = seed * 1000 + u64::from(flavour) * 100 + u64::from(i);
            out.push(random_case(i, flavour, s, length));
        }
    }
    out
}

/// The parts of RDRAM a case may have data in and a run is looked at
/// afterwards, as ranges of word indices: the bottom, which a DMA
/// address wrapping past 16 MiB reaches, and the top, at the end of the
/// 8 MiB fitted.
pub const RDRAM_WINDOWS: [(u32, u32); 2] = [(0, 0x800), (0x1F_FC00, 0x20_0000)];

const DMEM: u32 = 0x0400_0000;
const IMEM: u32 = 0x0400_1000;
const SP_REGS: u32 = 0x0404_0000;
const SP_STATUS: u32 = 0x0404_0010;
const SP_PC: u32 = 0x0408_0000;
/// No case runs longer than this; one that would is a generator's fault.
pub const STEP_LIMIT: u64 = 20_000;

/// FNV-1a over the eight bytes of each value, low byte first.
pub fn fnv(mut h: u64, values: &[u64]) -> u64 {
    for v in values {
        for byte in v.to_le_bytes() {
            h = (h ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01B3);
        }
    }
    h
}

/// Where a run's hash starts.
pub const FNV_START: u64 = 0xCBF2_9CE4_8422_2325;

/// Runs a case on the executor, through the same registers the processor
/// would use: the memories written, the program counter set, HALT cleared,
/// and cleared again each time the RSP halts without having met BREAK.
pub fn run_on_executor(case: &Case) -> Outcome {
    let mut m = Machine::new(&[]);
    for (&i, &w) in &case.imem {
        m.bus.write(IMEM + 4 * i, w, 0xF);
    }
    for (&i, &w) in &case.dmem {
        m.bus.write(DMEM + 4 * i, w, 0xF);
    }
    for (&i, &w) in &case.rdram {
        m.bus.write(4 * i, w, 0xF);
    }
    m.bus.write(SP_PC, 0, 0xF);
    for &(reg, value) in &case.cpu {
        m.bus.write(SP_REGS + 4 * reg, value, 0xF);
    }
    let mut end = Outcome {
        hash: FNV_START,
        ..Outcome::default()
    };
    loop {
        m.bus.write(SP_STATUS, 1, 0xF);
        while let Some(rsp::Event { pc, reg, value }) = m.step_rsp() {
            end.hash = fnv(end.hash, &[u64::from(pc), u64::from(reg), u64::from(value)]);
            end.steps += 1;
            assert!(end.steps < STEP_LIMIT, "{} does not end", case.name);
        }
        if m.bus.read(SP_STATUS) & 2 != 0 {
            break;
        }
        end.restarts += 1;
    }
    let r = m.bus.rsp();
    end.gpr = r.gpr;
    end.vpr = r.vpr;
    end.acc = r.acc;
    end.flags = (r.vco, r.vcc, r.vce);
    end.pc = m.bus.read(SP_PC);
    end.status = m.bus.read(SP_STATUS);
    end.irq = m.bus.read(0x0430_0008) & 1 != 0;
    for i in 0..1024 {
        let now = m.bus.read(DMEM + 4 * i);
        if now != case.dmem.get(&i).copied().unwrap_or(0) {
            end.out.insert(i, now);
        }
        let now = m.bus.read(IMEM + 4 * i);
        if now != case.imem.get(&i).copied().unwrap_or(0) {
            end.iout.insert(i, now);
        }
    }
    for (from, to) in RDRAM_WINDOWS {
        for i in from..to {
            let now = m.bus.read(4 * i);
            if now != case.rdram.get(&i).copied().unwrap_or(0) {
                end.rout.insert(i, now);
            }
        }
    }
    end
}

fn words(out: &mut String, key: &str, map: &BTreeMap<u32, u32>) {
    let mut run: Vec<(u32, u32)> = Vec::new();
    let flush = |out: &mut String, run: &mut Vec<(u32, u32)>| {
        if let Some(&(first, _)) = run.first() {
            let _ = write!(out, "{key} {first:x}");
            for (_, w) in run.iter() {
                let _ = write!(out, " {w:x}");
            }
            out.push('\n');
            run.clear();
        }
    };
    for (&i, &w) in map {
        if run.last().is_some_and(|&(last, _)| last + 1 != i) || run.len() == 8 {
            flush(out, &mut run);
        }
        run.push((i, w));
    }
    flush(out, &mut run);
}

/// The corpus as text, line ends LF.
pub fn render(cases: &[Case]) -> String {
    let mut out = String::from(
        "# The n64_rsp corpus: what the executor's RSP (tests/n64/rsp.rs) says\n\
         # each of these programs does. Generated; `UPDATE_EXPECT=1 cargo test\n\
         # --test ip_n64_rsp the_committed_corpus` rewrites it, and that test\n\
         # holds it to the executor as the others hold the RTL to it.\n\
         #\n\
         #   case NAME            a test, until `end`\n\
         #   imem INDEX WORD...   words of IMEM before the run, by word index\n\
         #   dmem INDEX WORD...   and of DMEM\n\
         #   steps N RESTARTS     instructions run, and times it was started\n\
         #                        again after halting without BREAK\n\
         #   hash H               FNV-1a over every step's address, scalar\n\
         #                        register written and value\n\
         #   gpr R VALUE          a scalar register that is not zero at the end\n\
         #   vpr R LANE...        a vector register, lane 0 first\n\
         #   acc LANE...          the accumulator, 48 bits a lane\n\
         #   flags VCO VCC VCE\n\
         #   sp PC STATUS IRQ     SP_PC, SP_STATUS and the interrupt\n\
         #   out INDEX WORD...    every word of DMEM the run changed\n\
         #\n\
         # and, in the cases that do SP DMA:\n\
         #\n\
         #   rdram INDEX WORD...  words of RDRAM before the run, by word index\n\
         #   iout INDEX WORD...   every word of IMEM the run changed\n\
         #   rout INDEX WORD...   and of RDRAM, in the windows the cases use\n\
         #   cpu REG VALUE        a write of an SP register by the processor,\n\
         #                        made in this order before the RSP is started\n\n",
    );
    for c in cases {
        let _ = writeln!(out, "case {}", c.name);
        words(&mut out, "imem", &c.imem);
        words(&mut out, "dmem", &c.dmem);
        words(&mut out, "rdram", &c.rdram);
        for (reg, value) in &c.cpu {
            let _ = writeln!(out, "cpu {reg} {value:x}");
        }
        let e = &c.end;
        let _ = writeln!(out, "steps {} {}", e.steps, e.restarts);
        let _ = writeln!(out, "hash {:016x}", e.hash);
        for (r, v) in e.gpr.iter().enumerate().filter(|&(_, &v)| v != 0) {
            let _ = writeln!(out, "gpr {r} {v:x}");
        }
        for (r, v) in e
            .vpr
            .iter()
            .enumerate()
            .filter(|&(_, v)| v.iter().any(|&l| l != 0))
        {
            let _ = write!(out, "vpr {r}");
            for l in v {
                let _ = write!(out, " {l:x}");
            }
            out.push('\n');
        }
        out.push_str("acc");
        for a in e.acc {
            let _ = write!(out, " {a:x}");
        }
        out.push('\n');
        let _ = writeln!(out, "flags {:x} {:x} {:x}", e.flags.0, e.flags.1, e.flags.2);
        let _ = writeln!(out, "sp {:x} {:x} {}", e.pc, e.status, u8::from(e.irq));
        words(&mut out, "out", &e.out);
        words(&mut out, "iout", &e.iout);
        words(&mut out, "rout", &e.rout);
        out.push_str("end\n\n");
    }
    out
}

fn hex(word: &str) -> u64 {
    u64::from_str_radix(word, 16).unwrap_or_else(|e| panic!("`{word}` is not hex: {e}"))
}

/// Reads a corpus back.
pub fn parse(text: &str) -> Vec<Case> {
    let mut cases = Vec::new();
    let mut cur: Option<Case> = None;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let w: Vec<&str> = line.split_whitespace().collect();
        if w[0] == "case" {
            cur = Some(Case {
                name: w[1].to_owned(),
                ..Case::default()
            });
            continue;
        }
        let c = cur.as_mut().expect("a line outside a case");
        match w[0] {
            "imem" | "dmem" | "rdram" | "out" | "iout" | "rout" => {
                let base = hex(w[1]) as u32;
                let map = match w[0] {
                    "imem" => &mut c.imem,
                    "dmem" => &mut c.dmem,
                    "rdram" => &mut c.rdram,
                    "iout" => &mut c.end.iout,
                    "rout" => &mut c.end.rout,
                    _ => &mut c.end.out,
                };
                for (i, word) in w[2..].iter().enumerate() {
                    map.insert(base + i as u32, hex(word) as u32);
                }
            }
            "steps" => {
                c.end.steps = w[1].parse().expect("a count");
                c.end.restarts = w[2].parse().expect("a count");
            }
            "cpu" => c
                .cpu
                .push((w[1].parse().expect("a register"), hex(w[2]) as u32)),
            "hash" => c.end.hash = hex(w[1]),
            "gpr" => c.end.gpr[w[1].parse::<usize>().expect("a register")] = hex(w[2]) as u32,
            "vpr" => {
                let r: usize = w[1].parse().expect("a register");
                for (i, l) in w[2..].iter().enumerate() {
                    c.end.vpr[r][i] = hex(l) as u16;
                }
            }
            "acc" => {
                for (i, a) in w[1..].iter().enumerate() {
                    c.end.acc[i] = hex(a);
                }
            }
            "flags" => c.end.flags = (hex(w[1]) as u16, hex(w[2]) as u16, hex(w[3]) as u8),
            "sp" => {
                c.end.pc = hex(w[1]) as u32;
                c.end.status = hex(w[2]) as u32;
                c.end.irq = w[3] == "1";
            }
            "end" => cases.push(cur.take().expect("a case to end")),
            other => panic!("the corpus has a `{other}` line"),
        }
    }
    assert!(cur.is_none(), "the corpus ends inside a case");
    cases
}

/// The two reciprocal tables as the Verilog the RTL keeps them in: 512
/// entries of the reciprocal, then 512 of the reciprocal square root.
pub fn tables_verilog() -> String {
    let r = rsp::Rsp::new();
    let (rcp, rsq) = r.tables();
    let mut out = String::from(
        "// n64_rsp_rom — the RSP's two reciprocal tables.\n\
         //\n\
         // What it does\n\
         //   A registered read of 1 024 sixteen-bit words: the reciprocal of 1.x\n\
         //   to nine bits at addresses 0 to 511, and the reciprocal square root\n\
         //   of 1.x and 2.x at 512 to 1 023. The leading one of every entry is\n\
         //   implied and is not stored.\n\
         //\n\
         //   GENERATED. The words are the executor's (tests/n64/rsp.rs, which\n\
         //   says where its tables come from and what checks them), written out\n\
         //   by tests/n64/rsp_corpus.rs; tests/ip_n64_rsp.rs fails if this file\n\
         //   is not what that writes, and `UPDATE_EXPECT=1` rewrites it.\n\
         //\n\
         // What it does not do\n\
         //   Compute anything: the normalising and the shifts are n64_rsp's.\n\
         module n64_rsp_rom (\n    input  wire        clk,\n    input  wire [9:0]  addr,\n    \
         output reg  [15:0] q\n);\n    // A memory with its contents, so that it is a block RAM and not 2 600\n    \
         // lookup tables, which is what the same words cost as a `case`.\n    \
         reg [15:0] rom [0:1023];\n    initial begin\n",
    );
    for (i, v) in rcp.iter().chain(rsq.iter()).enumerate() {
        let _ = writeln!(out, "        rom[{i}] = 16'h{v:04X};");
    }
    out.push_str("    end\n    always @(posedge clk) q <= rom[addr];\nendmodule\n");
    out
}
