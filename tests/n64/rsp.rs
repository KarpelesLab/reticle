//! The RSP: the scalar core and the vector unit, one instruction a call.
//!
//! Where each behaviour came from, with the tags of `docs/n64.md`
//! section 0:
//!
//! * `[W]` is the n64brew wiki's *Reality Signal Processor/CPU Core* and
//!   */Interface*: what the scalar core lacks, the 12-bit program counter,
//!   unaligned access to DMEM, the element field and its broadcasts, the
//!   moves, the scalar and 128-bit loads and stores, the status register,
//!   single-stepping.
//! * `[T]` is n64-systemtest, whose `tests/rsp/` states what consoles
//!   return, one file an operation. Where a comment here says *measured*
//!   it means a test of that ROM asserts it and passes on this.
//! * `[R]` is recalled, not read: the wiki does not describe the vector
//!   unit's arithmetic at all — multiplies, the accumulator's clamps, the
//!   compares and clips, the reciprocals — and the ROM states results and
//!   not rules. Those rules are written here from what is generally known
//!   of the unit and are **held by the ROM's tests and by nothing else**:
//!   every one of them is exercised by a test that passes, and a rule no
//!   test reaches is only a recollection.
//!
//! No emulator's source was read. One file of the ROM,
//! `tests/rsp/op_vmov_vrcp.rs`, says of itself that its reciprocal tables
//! were ported from an emulator; that part of it was not read either, and
//! the tables here are computed by [`Rsp::new`] from a recalled formula
//! that the ROM's own exhaustive tests then check, all 65 536 inputs of
//! each.

/// What the RSP reaches outside itself: its two memories, and the SP and
/// DP registers that are its COP0.
pub trait Host {
    /// A word of IMEM; `pc` is 12 bits and a multiple of four.
    fn imem(&mut self, pc: u32) -> u32;
    /// A byte of DMEM; `addr` is taken modulo 4 KiB.
    fn dmem(&mut self, addr: u32) -> u8;
    /// Writes a byte of DMEM.
    fn set_dmem(&mut self, addr: u32, value: u8);
    /// MFC0: register 0 to 7 is an SP register, 8 to 15 a DP one.
    fn cop0(&mut self, reg: u32) -> u32;
    /// MTC0.
    fn set_cop0(&mut self, reg: u32, value: u32);
    /// BREAK was executed.
    fn broke(&mut self);
}

/// What one step did, for a trace: the instruction's address and the
/// scalar register it wrote, zero for none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Event {
    /// The 12-bit address of the instruction.
    pub pc: u32,
    /// The scalar register written, or zero.
    pub reg: u32,
    /// The value written.
    pub value: u32,
}

/// The processor's whole state.
pub struct Rsp {
    /// The scalar registers; number zero stays zero.
    pub gpr: [u32; 32],
    /// The vector registers: eight lanes each, lane 0 the highest.
    pub vpr: [[u16; 8]; 32],
    /// The accumulator: 48 bits a lane.
    pub acc: [u64; 8],
    /// VCO: carry in bits 7:0, not-equal in bits 15:8; bit `i` is lane `i`.
    pub vco: u16,
    /// VCC: the compare result in bits 7:0, the clip's other bound above.
    pub vcc: u16,
    /// VCE.
    pub vce: u8,
    /// The instruction to run next.
    pub pc: u32,
    /// And the one after it.
    pub npc: u32,
    div_in: u16,
    div_out: u16,
    div_dp: bool,
    rcp: Vec<u16>,
    rsq: Vec<u16>,
}

impl Default for Rsp {
    fn default() -> Rsp {
        Rsp::new()
    }
}

const ACC_MASK: u64 = 0xFFFF_FFFF_FFFF;

/// A lane as a signed number.
fn s(v: u16) -> i64 {
    i64::from(v as i16)
}

/// A lane as an unsigned number.
fn u(v: u16) -> i64 {
    i64::from(v)
}

/// The accumulator lane as a signed 48-bit number.
fn acc_s(a: u64) -> i64 {
    ((a << 16) as i64) >> 16
}

/// Signed clamp to 16 bits `[W: Clamping]`.
fn clamp_signed(v: i64) -> u16 {
    v.clamp(-32768, 32767) as u16
}

/// The middle of the accumulator, clamped as a signed number.
fn clamp_mid(a: u64) -> u16 {
    clamp_signed(acc_s(a) >> 16)
}

/// The low part of the accumulator, which saturates when the upper 32
/// bits are not the sign extension of a 16-bit middle `[R]`.
fn clamp_low(a: u64) -> u16 {
    let v = acc_s(a);
    if v < -(1 << 31) {
        0
    } else if v >= 1 << 31 {
        0xFFFF
    } else {
        a as u16
    }
}

/// The lanes of `vt` an element field selects `[W: Broadcast modifier]`.
fn broadcast(vt: [u16; 8], e: u32) -> [u16; 8] {
    let mut out = [0; 8];
    for (i, lane) in out.iter_mut().enumerate() {
        let from = match e {
            0 | 1 => i,
            2 | 3 => (i & 6) | (e as usize & 1),
            4..=7 => (i & 4) | (e as usize & 3),
            _ => e as usize & 7,
        };
        *lane = vt[from];
    }
    out
}

impl Rsp {
    /// An RSP at power-on, with its two reciprocal tables.
    pub fn new() -> Rsp {
        // [R], checked by the ROM over every input: the reciprocal of
        // 1.x to nine bits, and the reciprocal square root of 1.x and 2.x.
        let mut rcp = vec![0xFFFFu16; 512];
        for (i, entry) in rcp.iter_mut().enumerate().skip(1) {
            *entry = ((((1u64 << 34) / (i as u64 + 512)) + 1) >> 8) as u16;
        }
        let mut rsq = vec![0u16; 512];
        for (i, entry) in rsq.iter_mut().enumerate() {
            let a = (i as u64 + 512) >> (i & 1);
            let mut b = 1u64 << 17;
            while a * (b + 1) * (b + 1) < 1 << 44 {
                b += 1;
            }
            *entry = (b >> 1) as u16;
        }
        Rsp {
            gpr: [0; 32],
            vpr: [[0; 8]; 32],
            acc: [0; 8],
            vco: 0,
            vcc: 0,
            vce: 0,
            pc: 0,
            npc: 4,
            div_in: 0,
            div_out: 0,
            div_dp: false,
            rcp,
            rsq,
        }
    }

    /// The reciprocal table and the reciprocal square root table, 512
    /// entries each, for whoever has to hold the same ones.
    pub fn tables(&self) -> (&[u16], &[u16]) {
        (&self.rcp, &self.rsq)
    }

    /// A write to SP_PC: the address, and nothing of a branch pending
    /// `[W: Interface, SP_PC]`.
    pub fn set_pc(&mut self, pc: u32) {
        self.pc = pc & 0xFFC;
        self.npc = (self.pc + 4) & 0xFFC;
    }

    fn byte(&self, reg: usize, index: u32) -> u8 {
        let lane = self.vpr[reg][(index as usize & 15) >> 1];
        if index & 1 == 0 {
            (lane >> 8) as u8
        } else {
            lane as u8
        }
    }

    fn set_byte(&mut self, reg: usize, index: u32, value: u8) {
        let lane = &mut self.vpr[reg][(index as usize & 15) >> 1];
        *lane = if index & 1 == 0 {
            (*lane & 0x00FF) | u16::from(value) << 8
        } else {
            (*lane & 0xFF00) | u16::from(value)
        };
    }

    /// The reciprocal `[R]`, checked over all inputs by the ROM.
    fn reciprocal(&self, input: i32, square_root: bool) -> u32 {
        let mask = input >> 31;
        let mut data = input ^ mask;
        if input > -32768 {
            data -= mask;
        }
        if data == 0 {
            return 0x7FFF_FFFF;
        }
        if input == -32768 {
            return 0xFFFF_0000;
        }
        let shift = (data as u32).leading_zeros();
        let index = ((u64::from(data as u32) << shift & 0x7FC0_0000) >> 22) as usize;
        let result = if square_root {
            let index = (index & 0x1FE) | (shift as usize & 1);
            ((0x10000 | u32::from(self.rsq[index])) << 14) >> ((31 - shift) >> 1)
        } else {
            ((0x10000 | u32::from(self.rcp[index])) << 14) >> (31 - shift)
        };
        result ^ mask as u32
    }

    /// Runs one instruction.
    pub fn step<H: Host>(&mut self, host: &mut H) -> Event {
        let pc = self.pc;
        let w = host.imem(pc);
        let op = w >> 26;
        let rs = (w >> 21 & 31) as usize;
        let rt = (w >> 16 & 31) as usize;
        let rd = (w >> 11 & 31) as usize;
        let sa = w >> 6 & 31;
        let func = w & 63;
        let imm = w & 0xFFFF;
        let simm = w as u16 as i16 as i32 as u32;
        let a = self.gpr[rs];
        let b = self.gpr[rt];
        let mut dest = 0usize;
        let mut val = 0u32;
        let mut target = None;
        // A link is the address after the delay slot. `[chosen]` where
        // that differs from the instruction's address plus eight, which
        // is only for a link inside another branch's delay slot: the ROM
        // passes either way, and this is what the VR4300 was measured to
        // do.
        let link = (self.npc + 4) & 0xFFC;
        let rel = (self.npc.wrapping_add(simm << 2)) & 0xFFC;
        let addr = a.wrapping_add(simm);
        let mut branch = |taken: bool| {
            if taken {
                target = Some(rel);
            }
        };

        match op {
            0 => match func {
                0 => (dest, val) = (rd, b << sa),
                2 => (dest, val) = (rd, b >> sa),
                3 => (dest, val) = (rd, ((b as i32) >> sa) as u32),
                4 => (dest, val) = (rd, b << (a & 31)),
                6 => (dest, val) = (rd, b >> (a & 31)),
                7 => (dest, val) = (rd, ((b as i32) >> (a & 31)) as u32),
                8 => target = Some(a & 0xFFC),
                9 => {
                    target = Some(a & 0xFFC);
                    (dest, val) = (rd, link);
                }
                13 => host.broke(),
                // There is no overflow: ADD is ADDU `[W: Missing opcodes]`.
                32 | 33 => (dest, val) = (rd, a.wrapping_add(b)),
                34 | 35 => (dest, val) = (rd, a.wrapping_sub(b)),
                36 => (dest, val) = (rd, a & b),
                37 => (dest, val) = (rd, a | b),
                38 => (dest, val) = (rd, a ^ b),
                39 => (dest, val) = (rd, !(a | b)),
                42 => (dest, val) = (rd, u32::from((a as i32) < (b as i32))),
                43 => (dest, val) = (rd, u32::from(a < b)),
                _ => {}
            },
            1 => {
                match rt & 1 {
                    0 => branch((a as i32) < 0),
                    _ => branch((a as i32) >= 0),
                }
                if rt & 0x1E == 0x10 {
                    (dest, val) = (31, link);
                }
            }
            2 | 3 => {
                target = Some((w << 2) & 0xFFC);
                if op == 3 {
                    (dest, val) = (31, link);
                }
            }
            4 => branch(a == b),
            5 => branch(a != b),
            6 => branch((a as i32) <= 0),
            7 => branch((a as i32) > 0),
            8 | 9 => (dest, val) = (rt, a.wrapping_add(simm)),
            10 => (dest, val) = (rt, u32::from((a as i32) < (simm as i32))),
            11 => (dest, val) = (rt, u32::from(a < simm)),
            12 => (dest, val) = (rt, a & imm),
            13 => (dest, val) = (rt, a | imm),
            14 => (dest, val) = (rt, a ^ imm),
            15 => (dest, val) = (rt, imm << 16),
            16 => match rs {
                0 => (dest, val) = (rt, host.cop0(rd as u32 & 15)),
                4 => host.set_cop0(rd as u32 & 15, b),
                _ => {}
            },
            18 => {
                if rs & 0x10 != 0 {
                    self.vector(w);
                } else {
                    let e = w >> 7 & 15;
                    match rs {
                        // MFC2: two bytes from `e`, wrapping `[W: Moves]`.
                        0 => {
                            let v = u16::from(self.byte(rd, e)) << 8
                                | u16::from(self.byte(rd, (e + 1) & 15));
                            (dest, val) = (rt, v as i16 as i32 as u32);
                        }
                        // CFC2: VCO, VCC, and VCE twice `[T: op_cfc2_ctc2.rs]`.
                        2 => {
                            let v = match rd & 3 {
                                0 => self.vco as i16 as i32 as u32,
                                1 => self.vcc as i16 as i32 as u32,
                                _ => u32::from(self.vce),
                            };
                            (dest, val) = (rt, v);
                        }
                        // MTC2: no wrap at byte 15.
                        4 => {
                            self.set_byte(rd, e, (b >> 8) as u8);
                            if e != 15 {
                                self.set_byte(rd, e + 1, b as u8);
                            }
                        }
                        6 => match rd & 3 {
                            0 => self.vco = b as u16,
                            1 => self.vcc = b as u16,
                            _ => self.vce = b as u8,
                        },
                        _ => {}
                    }
                }
            }
            // Loads and stores reach any address, aligned or not, and wrap
            // at the end of DMEM `[W: Memory access]`.
            32 | 36 => {
                let v = u32::from(host.dmem(addr));
                (dest, val) = (
                    rt,
                    if op == 32 {
                        v as u8 as i8 as i32 as u32
                    } else {
                        v
                    },
                );
            }
            33 | 37 => {
                let v =
                    u32::from(host.dmem(addr)) << 8 | u32::from(host.dmem(addr.wrapping_add(1)));
                (dest, val) = (
                    rt,
                    if op == 33 {
                        v as u16 as i16 as i32 as u32
                    } else {
                        v
                    },
                );
            }
            // LWU exists and is LW `[T: op_lwu.rs]`.
            35 | 39 => {
                let mut v = 0;
                for i in 0..4 {
                    v = v << 8 | u32::from(host.dmem(addr.wrapping_add(i)));
                }
                (dest, val) = (rt, v);
            }
            40 => host.set_dmem(addr, b as u8),
            41 => {
                host.set_dmem(addr, (b >> 8) as u8);
                host.set_dmem(addr.wrapping_add(1), b as u8);
            }
            43 => {
                for i in 0..4 {
                    host.set_dmem(addr.wrapping_add(i), (b >> (24 - 8 * i)) as u8);
                }
            }
            50 => self.vector_load(host, w, a),
            58 => self.vector_store(host, w, a),
            _ => {}
        }

        if dest != 0 {
            self.gpr[dest] = val;
        } else {
            val = 0;
        }
        self.pc = self.npc;
        self.npc = target.unwrap_or((self.npc + 4) & 0xFFC);
        Event {
            pc,
            reg: dest as u32,
            value: val,
        }
    }

    // -- loads and stores -------------------------------------------------------

    fn vector_load<H: Host>(&mut self, host: &mut H, w: u32, base: u32) {
        let vt = (w >> 16 & 31) as usize;
        let kind = w >> 11 & 31;
        let e = w >> 7 & 15;
        let offset = ((w as i32) << 25 >> 25) as u32;
        // The offset is scaled by the access `[W: Loads and stores]`.
        let scale = match kind {
            0 => 0,
            1 => 1,
            2 => 2,
            3 | 6 | 7 => 3,
            _ => 4,
        };
        let addr = base.wrapping_add(offset << scale);
        match kind {
            // LBV, LSV, LLV, LDV: fewer bytes when they would pass the
            // register's end `[W: Scalar loads]`.
            0..=3 => {
                for i in 0..(1u32 << kind).min(16 - e) {
                    let v = host.dmem(addr.wrapping_add(i));
                    self.set_byte(vt, e + i, v);
                }
            }
            // LQV: up to the end of the 16 bytes the address is in.
            4 => {
                for i in 0..(16 - (addr & 15)).min(16 - e) {
                    let v = host.dmem(addr.wrapping_add(i));
                    self.set_byte(vt, e + i, v);
                }
            }
            // LRV: the bytes before the address, into the register's end.
            5 => {
                let len = addr & 15;
                let from = addr & !15;
                for (n, i) in (16 - len + e..16).enumerate() {
                    let v = host.dmem(from.wrapping_add(n as u32));
                    self.set_byte(vt, i, v);
                }
            }
            // LPV, LUV, LHV: a byte into each lane `[T: op_vector_loads.rs]`.
            6..=8 => {
                let index = (addr & 7).wrapping_sub(e);
                let from = addr & !7;
                for i in 0..8u32 {
                    let step = if kind == 8 { 2 * i } else { i };
                    let v = u16::from(host.dmem(from.wrapping_add(index.wrapping_add(step) & 15)));
                    self.vpr[vt][i as usize] = if kind == 6 { v << 8 } else { v << 7 };
                }
            }
            // LFV `[R]`, measured by `[T: op_vector_loads.rs]`.
            9 => {
                let index = (addr & 7).wrapping_sub(e);
                let from = addr & !7;
                let mut tmp = [0u16; 8];
                for i in 0..4u32 {
                    let at = |k: u32| from.wrapping_add(index.wrapping_add(4 * i + k) & 15);
                    tmp[i as usize] = u16::from(host.dmem(at(0))) << 7;
                    tmp[i as usize + 4] = u16::from(host.dmem(at(8))) << 7;
                }
                for i in e..(e + 8).min(16) {
                    let lane = tmp[(i >> 1) as usize];
                    let v = if i & 1 == 0 {
                        (lane >> 8) as u8
                    } else {
                        lane as u8
                    };
                    self.set_byte(vt, i, v);
                }
            }
            // LTV: a lane into each of eight registers.
            11 => {
                let begin = addr & !7;
                let mut at = begin + ((e + (addr & 8)) & 15);
                let first = vt & !7;
                let mut reg = (e >> 1) as usize;
                for i in 0..8u32 {
                    for half in 0..2 {
                        let v = host.dmem(at);
                        self.set_byte(first + reg, 2 * i + half, v);
                        at += 1;
                        if at == begin + 16 {
                            at = begin;
                        }
                    }
                    reg = (reg + 1) & 7;
                }
            }
            // LWV does not exist.
            _ => {}
        }
    }

    fn vector_store<H: Host>(&mut self, host: &mut H, w: u32, base: u32) {
        let vt = (w >> 16 & 31) as usize;
        let kind = w >> 11 & 31;
        let e = w >> 7 & 15;
        let offset = ((w as i32) << 25 >> 25) as u32;
        let scale = match kind {
            0 => 0,
            1 => 1,
            2 => 2,
            3 | 6 | 7 => 3,
            _ => 4,
        };
        let addr = base.wrapping_add(offset << scale);
        match kind {
            // SBV, SSV, SLV, SDV: always whole, wrapping in the register
            // `[W: Scalar stores]`.
            0..=3 => {
                for i in 0..1u32 << kind {
                    host.set_dmem(addr.wrapping_add(i), self.byte(vt, e + i));
                }
            }
            4 => {
                for i in 0..16 - (addr & 15) {
                    host.set_dmem(addr.wrapping_add(i), self.byte(vt, e + i));
                }
            }
            5 => {
                let len = addr & 15;
                let from = addr & !15;
                for i in 0..len {
                    host.set_dmem(from.wrapping_add(i), self.byte(vt, e + 16 - len + i));
                }
            }
            // SPV and SUV: a lane to a byte, by 8 bits or by 7, and the
            // other one past the register's end `[T: op_vector_stores.rs]`.
            6 | 7 => {
                for i in 0..8u32 {
                    let index = (e + i) & 15;
                    let lane = self.vpr[vt][index as usize & 7];
                    let by8 = (index < 8) == (kind == 6);
                    let v = if by8 { lane >> 8 } else { lane >> 7 };
                    host.set_dmem(addr.wrapping_add(i), v as u8);
                }
            }
            8 => {
                let index = addr & 7;
                let from = addr & !7;
                for i in 0..8u32 {
                    let at = e + 2 * i;
                    let v = self.byte(vt, at) << 1 | self.byte(vt, at + 1) >> 7;
                    host.set_dmem(from.wrapping_add((index + 2 * i) & 15), v);
                }
            }
            // SFV: which four lanes depends on the element, and for most
            // elements it is none `[T: op_vector_stores.rs]`.
            9 => {
                let lanes: Option<[usize; 4]> = match e {
                    0 | 15 => Some([0, 1, 2, 3]),
                    1 => Some([6, 7, 4, 5]),
                    4 => Some([1, 2, 3, 0]),
                    5 => Some([7, 4, 5, 6]),
                    8 => Some([4, 5, 6, 7]),
                    11 => Some([3, 0, 1, 2]),
                    12 => Some([5, 6, 7, 4]),
                    _ => None,
                };
                let index = addr & 7;
                let from = addr & !7;
                for i in 0..4u32 {
                    let v = lanes.map_or(0, |l| self.vpr[vt][l[i as usize]] >> 7);
                    host.set_dmem(from.wrapping_add((index + 4 * i) & 15), v as u8);
                }
            }
            // SWV: all sixteen bytes, rotated.
            10 => {
                let index = addr & 7;
                let from = addr & !7;
                for i in 0..16u32 {
                    host.set_dmem(from.wrapping_add((index + i) & 15), self.byte(vt, e + i));
                }
            }
            // STV: a lane from each of eight registers.
            11 => {
                let first = vt & !7;
                let mut element = 16 - (e & !1);
                let mut index = (addr & 7).wrapping_sub(e & !1);
                let from = addr & !7;
                for reg in first..first + 8 {
                    for _ in 0..2 {
                        host.set_dmem(from.wrapping_add(index & 15), self.byte(reg, element));
                        index = index.wrapping_add(1);
                        element += 1;
                    }
                }
            }
            _ => {}
        }
    }

    // -- the vector unit ----------------------------------------------------------

    fn set_acc_low(&mut self, lane: usize, value: u16) {
        self.acc[lane] = (self.acc[lane] & !0xFFFF) | u64::from(value);
    }

    #[allow(clippy::too_many_lines, reason = "one arm an operation")]
    fn vector(&mut self, w: u32) {
        let e = w >> 21 & 15;
        let vt_reg = (w >> 16 & 31) as usize;
        let vs_reg = (w >> 11 & 31) as usize;
        let vd = (w >> 6 & 31) as usize;
        let func = w & 63;
        let vs = self.vpr[vs_reg];
        let vt = broadcast(self.vpr[vt_reg], e);
        let mut out = self.vpr[vd];
        let (vco, vcc) = (self.vco, self.vcc);
        let carry = |i: usize| vco >> i & 1 != 0;
        let not_equal = |i: usize| vco >> (8 + i) & 1 != 0;

        match func {
            // The multiplies. All `[R]`; each has a file of `[T]`.
            0 | 1 | 4..=9 | 12..=15 => {
                for i in 0..8 {
                    let product: i64 = match func & 7 {
                        0 | 1 => s(vs[i]) * s(vt[i]) * 2,
                        4 => (u(vs[i]) * u(vt[i])) >> 16,
                        5 => s(vs[i]) * u(vt[i]),
                        6 => u(vs[i]) * s(vt[i]),
                        _ => (s(vs[i]) * s(vt[i])) << 16,
                    };
                    let sum = if func & 8 != 0 {
                        acc_s(self.acc[i]) + product
                    } else if func < 2 {
                        product + 0x8000
                    } else {
                        product
                    };
                    self.acc[i] = sum as u64 & ACC_MASK;
                    out[i] = match func & 7 {
                        // VMULU and VMACU clamp unsigned `[W: Clamping]`.
                        1 => {
                            let mid = acc_s(self.acc[i]) >> 16;
                            if mid < 0 {
                                0
                            } else if mid > 32767 {
                                0xFFFF
                            } else {
                                mid as u16
                            }
                        }
                        4 | 6 => clamp_low(self.acc[i]),
                        _ => clamp_mid(self.acc[i]),
                    };
                }
            }
            // VRNDP and VRNDN: which of them, and the low bit of the *number*
            // of the `vs` register, which shifts the operand.
            2 | 10 => {
                for i in 0..8 {
                    let mut product = s(vt[i]);
                    if vs_reg & 1 != 0 {
                        product <<= 16;
                    }
                    let acc = acc_s(self.acc[i]);
                    let add = if func == 2 { acc >= 0 } else { acc < 0 };
                    if add {
                        self.acc[i] = (acc + product) as u64 & ACC_MASK;
                    }
                    out[i] = clamp_mid(self.acc[i]);
                }
            }
            // VMULQ.
            3 => {
                for i in 0..8 {
                    let mut product = s(vs[i]) * s(vt[i]);
                    if product < 0 {
                        product += 31;
                    }
                    self.acc[i] = ((product as u64) << 16) & ACC_MASK;
                    out[i] = clamp_signed(product >> 1) & !15;
                }
            }
            // VMACQ: no multiply at all, a rounding step on the accumulator.
            11 => {
                for (i, o) in out.iter_mut().enumerate() {
                    let mut high = (acc_s(self.acc[i]) >> 16) as i32;
                    if high < -0x20 && high & 0x20 == 0 {
                        high += 0x20;
                    } else if high > 0x20 && high & 0x20 == 0 {
                        high -= 0x20;
                    }
                    self.acc[i] =
                        ((i64::from(high) as u64) << 16 | (self.acc[i] & 0xFFFF)) & ACC_MASK;
                    *o = clamp_signed(i64::from(high >> 1)) & !15;
                }
            }
            // VADD, VSUB: with the carry, clamped; the low accumulator is not.
            16 | 17 => {
                for i in 0..8 {
                    let c = i64::from(carry(i));
                    let r = if func == 16 {
                        s(vs[i]) + s(vt[i]) + c
                    } else {
                        s(vs[i]) - s(vt[i]) - c
                    };
                    self.set_acc_low(i, r as u16);
                    out[i] = clamp_signed(r);
                }
                self.vco = 0;
            }
            // VABS: `vt` with the sign of `vs`.
            19 => {
                for i in 0..8 {
                    let r = match s(vs[i]) {
                        v if v < 0 => {
                            self.set_acc_low(i, vt[i].wrapping_neg());
                            clamp_signed(-s(vt[i]))
                        }
                        0 => {
                            self.set_acc_low(i, 0);
                            0
                        }
                        _ => {
                            self.set_acc_low(i, vt[i]);
                            vt[i]
                        }
                    };
                    out[i] = r;
                }
            }
            // VADDC, VSUBC: unclamped, leaving carry and not-equal in VCO.
            20 | 21 => {
                self.vco = 0;
                for i in 0..8 {
                    let r = if func == 20 {
                        u(vs[i]) + u(vt[i])
                    } else {
                        u(vs[i]) - u(vt[i])
                    };
                    out[i] = r as u16;
                    self.set_acc_low(i, r as u16);
                    if func == 20 {
                        self.vco |= u16::from(r > 0xFFFF) << i;
                    } else {
                        self.vco |= u16::from(r < 0) << i | u16::from(r != 0) << (8 + i);
                    }
                }
            }
            // Numbers that are no instruction but are not nothing: the sum
            // goes to the accumulator and zero to the register
            // `[T: op_vector_arithmetic.rs]`.
            18 | 22..=28 | 30 | 31 | 46 | 47 | 56..=62 => {
                for i in 0..8 {
                    self.set_acc_low(i, vs[i].wrapping_add(vt[i]));
                    out[i] = 0;
                }
            }
            // VSAR: a third of the accumulator, by the element.
            29 => {
                for (i, o) in out.iter_mut().enumerate() {
                    *o = match e {
                        8 => (self.acc[i] >> 32) as u16,
                        9 => (self.acc[i] >> 16) as u16,
                        10 => self.acc[i] as u16,
                        _ => 0,
                    };
                }
            }
            // VLT, VEQ, VNE, VGE.
            32..=35 => {
                self.vcc = 0;
                for i in 0..8 {
                    let equal = vs[i] == vt[i];
                    let pick = match func {
                        32 => s(vs[i]) < s(vt[i]) || (equal && not_equal(i) && carry(i)),
                        33 => equal && !not_equal(i),
                        34 => !equal || not_equal(i),
                        _ => s(vs[i]) > s(vt[i]) || (equal && !(not_equal(i) && carry(i))),
                    };
                    self.vcc |= u16::from(pick) << i;
                    out[i] = if pick { vs[i] } else { vt[i] };
                    self.set_acc_low(i, out[i]);
                }
                self.vco = 0;
            }
            // VCL: the low half of a 32-bit clip, continuing from VCH's flags.
            36 => {
                for i in 0..8 {
                    let mut ge = vcc >> (8 + i) & 1 != 0;
                    let mut le = vcc >> i & 1 != 0;
                    if carry(i) {
                        if !not_equal(i) {
                            let sum = u(vs[i]) + u(vt[i]);
                            let zero = sum & 0xFFFF == 0;
                            let no_carry = sum <= 0xFFFF;
                            le = if self.vce >> i & 1 != 0 {
                                zero || no_carry
                            } else {
                                zero && no_carry
                            };
                        }
                        out[i] = if le { vt[i].wrapping_neg() } else { vs[i] };
                    } else {
                        if !not_equal(i) {
                            ge = vs[i] >= vt[i];
                        }
                        out[i] = if ge { vt[i] } else { vs[i] };
                    }
                    self.vcc =
                        (self.vcc & !(0x101 << i)) | u16::from(ge) << (8 + i) | u16::from(le) << i;
                    self.set_acc_low(i, out[i]);
                }
                self.vco = 0;
                self.vce = 0;
            }
            // VCH and VCR: clip `vs` to plus and minus `vt`.
            37 | 38 => {
                self.vcc = 0;
                self.vco = 0;
                self.vce = 0;
                for i in 0..8 {
                    let (x, y) = (s(vs[i]), s(vt[i]));
                    let (ge, le);
                    if (x ^ y) < 0 {
                        ge = y < 0;
                        if func == 37 {
                            le = x + y <= 0;
                            self.vce |= u8::from(x + y == -1) << i;
                            self.vco |= 1 << i;
                            self.vco |= u16::from(x + y != 0 && vs[i] != !vt[i]) << (8 + i);
                            out[i] = if le { vt[i].wrapping_neg() } else { vs[i] };
                        } else {
                            le = x + y < 0;
                            out[i] = if le { !vt[i] } else { vs[i] };
                        }
                    } else {
                        le = y < 0;
                        ge = x - y >= 0;
                        if func == 37 {
                            self.vco |= u16::from(x - y != 0 && vs[i] != !vt[i]) << (8 + i);
                        }
                        out[i] = if ge { vt[i] } else { vs[i] };
                    }
                    self.vcc |= u16::from(ge) << (8 + i) | u16::from(le) << i;
                    self.set_acc_low(i, out[i]);
                }
            }
            // VMRG.
            39 => {
                for i in 0..8 {
                    out[i] = if vcc >> i & 1 != 0 { vs[i] } else { vt[i] };
                    self.set_acc_low(i, out[i]);
                }
                self.vco = 0;
            }
            40..=45 => {
                for i in 0..8 {
                    let r = match func & 6 {
                        0 => vs[i] & vt[i],
                        2 => vs[i] | vt[i],
                        _ => vs[i] ^ vt[i],
                    };
                    out[i] = if func & 1 != 0 { !r } else { r };
                    self.set_acc_low(i, out[i]);
                }
            }
            // The single-lane instructions. For VMOV the source lane is the
            // broadcast's, at the destination's index, as `[W: Single-lane]`
            // has it. For the reciprocals it is not: the ROM's "register
            // and element combinations" tests want the lane the element's
            // low three bits name, whatever the destination — the wiki
            // describes all of the group by VMOV's rule, and for these it
            // is wrong (`[T: op_vmov_vrcp.rs]`, measured).
            48..=54 => {
                let de = vs_reg & 7;
                for (i, lane) in vt.iter().enumerate() {
                    self.set_acc_low(i, *lane);
                }
                let input = if func == 51 {
                    vt[de]
                } else {
                    self.vpr[vt_reg][e as usize & 7]
                };
                match func {
                    51 => out[de] = input,
                    // VRCPH, VRSQH: the high half out, the high input in.
                    50 | 54 => {
                        out[de] = self.div_out;
                        self.div_in = input;
                        self.div_dp = true;
                    }
                    _ => {
                        let long = func & 1 != 0 && self.div_dp;
                        let value = if long {
                            (u32::from(self.div_in) << 16 | u32::from(input)) as i32
                        } else {
                            i32::from(input as i16)
                        };
                        let r = self.reciprocal(value, func >= 52);
                        self.div_out = (r >> 16) as u16;
                        self.div_dp = false;
                        out[de] = r as u16;
                    }
                }
            }
            // VNOP, VNULL and the rest do nothing.
            _ => return,
        }
        self.vpr[vd] = out;
    }
}
