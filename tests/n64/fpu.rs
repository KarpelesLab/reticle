//! CP1, the floating-point unit: `tools/vr4300_model.py`'s, transcribed.
//!
//! It is held to the model by `testdata/ip/vr4300_cp1_corpus.txt` and by
//! vectors the model writes on the spot, and to consoles by
//! n64-systemtest's CP1 tests, every one of which in the ROM's default
//! build passes on it. **This file was written first and the model's
//! from it** — the ROM cannot print a line without an FPU, and only the
//! executor is fast enough to run the ROM — so the two share a reader,
//! and what the vectors catch is a slip between them, not a misreading.
//!
//! The arithmetic is exact: operands are unpacked to an integer
//! significand and an exponent, the operation is done in integers wide
//! enough to lose nothing but a sticky bit, and one function rounds and
//! packs in whichever of the four modes FCSR selects. No host floating
//! point is used, so the result does not depend on the machine running
//! the test, and the same steps can be written in Python and in Verilog.
//!
//! What is the VR4300's rather than IEEE 754's, from the opening comment
//! of n64-systemtest's `tests/cop1/mod.rs` (measured on consoles) and the
//! manual's chapter 7:
//!
//! * a NaN whose top fraction bit is clear, or a denormal, as an operand
//!   is the *unimplemented operation* exception;
//! * any other NaN as an operand raises Invalid, and the result when that
//!   is not enabled is `7FBFFFFF` / `7FF7FFFF_FFFFFFFF`;
//! * a result that would be denormal is unimplemented too, unless FCSR.FS
//!   is set and neither Underflow nor Inexact is enabled, when it is
//!   flushed to zero or to the smallest normal number by rounding mode;
//! * every operation but MOV clears the cause bits first.

/// The registers: 32 of 64 bits, and FCSR.
#[derive(Default)]
pub struct Fpu {
    /// FGR0 to FGR31.
    pub reg: [u64; 32],
    /// FCR31.
    pub fcsr: u32,
}

/// What a CP1 instruction asks of the integer side.
pub enum Done {
    /// Nothing: it wrote a floating-point register or FCSR.
    Nothing,
    /// A value for general register `rt`.
    Gpr(u64),
    /// A conditional branch.
    Branch {
        /// The condition held.
        taken: bool,
        /// It is a likely branch.
        likely: bool,
    },
}

/// Why a CP1 instruction did not complete.
pub enum Fault {
    /// A floating-point exception; FCSR's cause field says which.
    Fpe,
}

const INEXACT: u32 = 1;
const UNDERFLOW: u32 = 2;
const OVERFLOW: u32 = 4;
const DIV_ZERO: u32 = 8;
const INVALID: u32 = 16;
const UNIMPLEMENTED: u32 = 32;

/// Measured (n64-systemtest `CFC1 / CTC1 FCSR`).
const FCSR_MASK: u32 = 0x0183_FFFF;
/// Measured (n64-systemtest `CFC1 / CTC1 (index 0)`).
const FCR0: u64 = 0xA00;

/// A binary format: exponent and fraction widths.
#[derive(Clone, Copy)]
struct Format {
    e: u32,
    m: u32,
}

const SINGLE: Format = Format { e: 8, m: 23 };
const DOUBLE: Format = Format { e: 11, m: 52 };

impl Format {
    fn bias(self) -> i32 {
        (1 << (self.e - 1)) - 1
    }
    fn exp_all(self) -> u64 {
        (1 << self.e) - 1
    }
    fn sign_bit(self) -> u64 {
        1 << (self.e + self.m)
    }
    fn inf(self, sign: bool) -> u64 {
        self.exp_all() << self.m | if sign { self.sign_bit() } else { 0 }
    }
    fn zero(self, sign: bool) -> u64 {
        if sign { self.sign_bit() } else { 0 }
    }
    fn min_normal(self, sign: bool) -> u64 {
        1 << self.m | self.zero(sign)
    }
    /// The NaN the part produces: every fraction bit but the top one.
    fn nan(self) -> u64 {
        self.exp_all() << self.m | ((1 << (self.m - 1)) - 1)
    }
}

/// An operand, unpacked.
#[derive(Clone, Copy)]
enum Value {
    Zero(bool),
    Inf(bool),
    /// A NaN the part accepts (and calls Invalid).
    Nan,
    /// A NaN or a denormal it does not.
    Refused,
    /// `sig` × 2^`exp`, `sig` not zero.
    Num {
        sign: bool,
        exp: i32,
        sig: u128,
    },
}

fn unpack(f: Format, bits: u64) -> Value {
    let sign = bits & f.sign_bit() != 0;
    let e = bits >> f.m & f.exp_all();
    let frac = bits & ((1 << f.m) - 1);
    if e == f.exp_all() {
        return if frac == 0 {
            Value::Inf(sign)
        } else if frac >> (f.m - 1) != 0 {
            Value::Nan
        } else {
            Value::Refused
        };
    }
    if e == 0 {
        return if frac == 0 {
            Value::Zero(sign)
        } else {
            Value::Refused
        };
    }
    Value::Num {
        sign,
        exp: e as i32 - f.bias() - f.m as i32,
        sig: u128::from(frac | 1 << f.m),
    }
}

/// The result of an operation before FCSR has its say.
struct Outcome {
    bits: u64,
    flags: u32,
    /// The exact result was smaller than the smallest normal number.
    tiny: bool,
    sign: bool,
}

fn exact(bits: u64) -> Outcome {
    Outcome {
        bits,
        flags: 0,
        tiny: false,
        sign: false,
    }
}

fn invalid(f: Format) -> Outcome {
    Outcome {
        flags: INVALID,
        ..exact(f.nan())
    }
}

/// Whether to round away from zero.
fn round_up(rm: u32, sign: bool, odd: bool, half: bool, sticky: bool) -> bool {
    match rm {
        0 => half && (sticky || odd),
        1 => false,
        2 => !sign && (half || sticky),
        _ => sign && (half || sticky),
    }
}

/// Rounds `sig` × 2^`exp` (plus something below its last bit when
/// `sticky`) to the format. A caller that sets `sticky` must supply at
/// least `m + 3` significant bits.
///
/// `tiny` is judged before rounding. Partly measured: a result that
/// rounds up to the smallest normal number is still an underflow (two of
/// n64-systemtest's `COP1: DIV.S` cases say so). IEEE's "after rounding"
/// with an unbounded exponent differs from this only within a quarter of
/// a unit below that number, and the ROM does not tell them apart; the
/// model's comment has the account.
fn round_pack(f: Format, sign: bool, exp: i32, sig: u128, sticky: bool, rm: u32) -> Outcome {
    let m = f.m as i32;
    let emin = 1 - f.bias();
    let len = 128 - sig.leading_zeros() as i32;
    let top = exp + len - 1;
    let tiny = top < emin;
    let mut q = top.max(emin) - m;
    let shift = q - exp;
    let (mut mant, half, sticky) = if shift <= 0 {
        (sig << -shift, false, sticky)
    } else if shift > 127 {
        (0, false, true)
    } else {
        (
            sig >> shift,
            sig >> (shift - 1) & 1 != 0,
            sticky || sig & ((1 << (shift - 1)) - 1) != 0,
        )
    };
    let mut flags = if half || sticky { INEXACT } else { 0 };
    if round_up(rm, sign, mant & 1 != 0, half, sticky) {
        mant += 1;
        if mant >> (m + 1) != 0 {
            mant >>= 1;
            q += 1;
        }
    }
    let bits = if mant >> m == 0 {
        f.zero(sign) | mant as u64
    } else {
        let biased = q + m + f.bias();
        if biased >= f.exp_all() as i32 {
            flags |= OVERFLOW | INEXACT;
            let to_inf = match rm {
                0 => true,
                1 => false,
                2 => !sign,
                _ => sign,
            };
            if to_inf { f.inf(sign) } else { f.inf(sign) - 1 }
        } else {
            f.zero(sign) | (biased as u64) << f.m | (mant as u64 & ((1 << f.m) - 1))
        }
    };
    Outcome {
        bits,
        flags,
        tiny,
        sign,
    }
}

fn add(f: Format, a: Value, b: Value, negate_b: bool, rm: u32) -> Outcome {
    let flip = |v: Value| match v {
        Value::Zero(s) => Value::Zero(s ^ negate_b),
        Value::Inf(s) => Value::Inf(s ^ negate_b),
        Value::Num { sign, exp, sig } => Value::Num {
            sign: sign ^ negate_b,
            exp,
            sig,
        },
        other => other,
    };
    match (a, flip(b)) {
        (Value::Inf(x), Value::Inf(y)) => {
            if x == y {
                exact(f.inf(x))
            } else {
                invalid(f)
            }
        }
        (Value::Inf(x), _) | (_, Value::Inf(x)) => exact(f.inf(x)),
        (Value::Zero(x), Value::Zero(y)) => exact(f.zero(if x == y { x } else { rm == 3 })),
        (Value::Zero(_), Value::Num { sign, exp, sig })
        | (Value::Num { sign, exp, sig }, Value::Zero(_)) => {
            round_pack(f, sign, exp, sig, false, rm)
        }
        (
            Value::Num {
                sign: sx,
                exp: ex,
                sig: gx,
            },
            Value::Num {
                sign: sy,
                exp: ey,
                sig: gy,
            },
        ) => {
            // The larger exponent's operand first, 64 guard bits under it.
            let (s1, e1, g1, s2, e2, g2) = if ex >= ey {
                (sx, ex, gx, sy, ey, gy)
            } else {
                (sy, ey, gy, sx, ex, gx)
            };
            let big = g1 << 64;
            let diff = (e1 - e2) as u32;
            let (small, lost) = if diff >= 64 + 60 {
                (0, true)
            } else if diff > 64 {
                let down = diff - 64;
                (g2 >> down, g2 & ((1 << down) - 1) != 0)
            } else {
                (g2 << (64 - diff), false)
            };
            let exp = e1 - 64;
            if s1 == s2 {
                round_pack(f, s1, exp, big + small, lost, rm)
            } else {
                // What was shifted out of the smaller borrows one from the
                // difference and leaves a sticky bit.
                let small = small + u128::from(lost);
                if big == small {
                    exact(f.zero(rm == 3))
                } else if big > small {
                    round_pack(f, s1, exp, big - small, lost, rm)
                } else {
                    round_pack(f, s2, exp, small - big, lost, rm)
                }
            }
        }
        _ => unreachable!("NaNs and denormals are dealt with before this"),
    }
}

fn mul(f: Format, a: Value, b: Value, rm: u32) -> Outcome {
    match (a, b) {
        (Value::Inf(_), Value::Zero(_)) | (Value::Zero(_), Value::Inf(_)) => invalid(f),
        (Value::Inf(x), Value::Inf(y) | Value::Num { sign: y, .. })
        | (Value::Num { sign: x, .. }, Value::Inf(y)) => exact(f.inf(x ^ y)),
        (Value::Zero(x), Value::Zero(y) | Value::Num { sign: y, .. })
        | (Value::Num { sign: x, .. }, Value::Zero(y)) => exact(f.zero(x ^ y)),
        (
            Value::Num {
                sign: sx,
                exp: ex,
                sig: gx,
            },
            Value::Num {
                sign: sy,
                exp: ey,
                sig: gy,
            },
        ) => round_pack(f, sx ^ sy, ex + ey, gx * gy, false, rm),
        _ => unreachable!("NaNs and denormals are dealt with before this"),
    }
}

fn div(f: Format, a: Value, b: Value, rm: u32) -> Outcome {
    match (a, b) {
        (Value::Inf(_), Value::Inf(_)) | (Value::Zero(_), Value::Zero(_)) => invalid(f),
        (Value::Inf(x), Value::Zero(y) | Value::Num { sign: y, .. }) => exact(f.inf(x ^ y)),
        (Value::Zero(x) | Value::Num { sign: x, .. }, Value::Inf(y))
        | (Value::Zero(x), Value::Num { sign: y, .. }) => exact(f.zero(x ^ y)),
        (Value::Num { sign: x, .. }, Value::Zero(y)) => Outcome {
            flags: DIV_ZERO,
            ..exact(f.inf(x ^ y))
        },
        (
            Value::Num {
                sign: sx,
                exp: ex,
                sig: gx,
            },
            Value::Num {
                sign: sy,
                exp: ey,
                sig: gy,
            },
        ) => {
            let n = gx << 70;
            round_pack(f, sx ^ sy, ex - ey - 70, n / gy, n % gy != 0, rm)
        }
        _ => unreachable!("NaNs and denormals are dealt with before this"),
    }
}

fn sqrt(f: Format, a: Value, rm: u32) -> Outcome {
    match a {
        Value::Zero(s) => exact(f.zero(s)),
        Value::Inf(false) => exact(f.inf(false)),
        Value::Inf(true) | Value::Num { sign: true, .. } => invalid(f),
        Value::Num { exp, sig, .. } => {
            let (exp, sig) = if exp & 1 != 0 {
                (exp - 1, sig << 1)
            } else {
                (exp, sig)
            };
            let n = sig << 64;
            // The integer square root, a bit at a time from the top.
            let mut root: u128 = 0;
            let mut rem = n;
            let mut bit: u128 = 1 << 126;
            while bit > n {
                bit >>= 2;
            }
            while bit != 0 {
                if rem >= root + bit {
                    rem -= root + bit;
                    root = (root >> 1) + bit;
                } else {
                    root >>= 1;
                }
                bit >>= 2;
            }
            round_pack(f, false, (exp - 64) / 2, root, rem != 0, rm)
        }
        _ => unreachable!("NaNs and denormals are dealt with before this"),
    }
}

/// A float to an integer of `bits` bits. `None` is the unimplemented
/// operation: a NaN, an infinity, or a value out of the range the part
/// converts: 2^31 for a word, 2^53 for a long (measured: the ROM's
/// `COP1: CVT.L, ROUND.L, …` fails when the second is widened).
fn to_int(a: Value, bits: u32, rm: u32) -> Option<(u64, u32)> {
    let (sign, exp, sig) = match a {
        Value::Zero(_) => return Some((0, 0)),
        Value::Num { sign, exp, sig } => (sign, exp, sig),
        _ => return None,
    };
    let (mut mag, half, sticky) = if exp >= 0 {
        if exp > 64 {
            return None;
        }
        (sig << exp, false, false)
    } else if exp < -120 {
        (0, false, true)
    } else {
        let s = -exp;
        (
            sig >> s,
            sig >> (s - 1) & 1 != 0,
            sig & ((1 << (s - 1)) - 1) != 0,
        )
    };
    if round_up(rm, sign, mag & 1 != 0, half, sticky) {
        mag += 1;
    }
    let limit: u128 = if bits == 32 { 1 << 31 } else { 1 << 53 };
    if mag > limit || (mag == limit && !(sign && bits == 32)) {
        return None;
    }
    let v = if sign {
        (mag as u64).wrapping_neg()
    } else {
        mag as u64
    };
    Some((v, if half || sticky { INEXACT } else { 0 }))
}

impl Fpu {
    // The moves and the loads and stores. Measured (n64-systemtest,
    // cop1/full_vs_half_mode.rs): with Status.FR clear an odd register is
    // the upper half of the even one below it for MTC1, MFC1, LWC1 and
    // SWC1, and is that even register for the 64-bit forms.

    /// The 32 bits a single-precision or word operation reads.
    pub fn word(&self, i: usize, fr: bool) -> u32 {
        if fr || i & 1 == 0 {
            self.reg[i] as u32
        } else {
            (self.reg[i - 1] >> 32) as u32
        }
    }

    /// Writes those 32 bits and leaves the rest of the register.
    pub fn set_word(&mut self, i: usize, v: u32, fr: bool) {
        if fr || i & 1 == 0 {
            self.reg[i] = (self.reg[i] & !0xFFFF_FFFF) | u64::from(v);
        } else {
            self.reg[i - 1] = (self.reg[i - 1] & 0xFFFF_FFFF) | u64::from(v) << 32;
        }
    }

    /// The 64 bits a double-precision or long operation reads.
    pub fn long(&self, i: usize, fr: bool) -> u64 {
        self.reg[if fr { i } else { i & !1 }]
    }

    /// Writes those 64 bits.
    pub fn set_long(&mut self, i: usize, v: u64, fr: bool) {
        self.reg[if fr { i } else { i & !1 }] = v;
    }

    fn rm(&self) -> u32 {
        self.fcsr & 3
    }

    /// Records what an operation raised. An enabled exception, and the
    /// unimplemented operation always, is a fault and nothing is written.
    fn raise(&mut self, flags: u32) -> Result<(), Fault> {
        self.fcsr |= flags << 12;
        if flags & UNIMPLEMENTED != 0 || flags & (self.fcsr >> 7) & 0x1F != 0 {
            return Err(Fault::Fpe);
        }
        self.fcsr |= (flags & 0x1F) << 2;
        Ok(())
    }

    /// Applies FCSR to an operation's outcome and gives the bits to store.
    fn settle(&mut self, f: Format, o: Outcome) -> Result<u64, Fault> {
        if !o.tiny {
            self.raise(o.flags)?;
            return Ok(o.bits);
        }
        let flush = self.fcsr >> 24 & 1 != 0;
        let enabled = self.fcsr >> 7 & (UNDERFLOW | INEXACT) != 0;
        if !flush || enabled {
            self.raise(UNIMPLEMENTED)?;
        }
        self.raise(UNDERFLOW | INEXACT)?;
        Ok(match self.rm() {
            2 if !o.sign => f.min_normal(false),
            3 if o.sign => f.min_normal(true),
            _ => f.zero(o.sign),
        })
    }

    /// What an operation reads from a register it has already chosen: a
    /// single or a word is the low half.
    fn read(&self, f: Format, i: usize) -> u64 {
        if f.m == 23 {
            self.reg[i] & 0xFFFF_FFFF
        } else {
            self.reg[i]
        }
    }

    /// Operands as the part takes them: `Err` is already raised.
    fn operands(&mut self, f: Format, raw: &[u64]) -> Result<Option<Vec<Value>>, Fault> {
        let vals: Vec<Value> = raw.iter().map(|&x| unpack(f, x)).collect();
        if vals.iter().any(|v| matches!(v, Value::Refused)) {
            self.raise(UNIMPLEMENTED)?;
        }
        if vals.iter().any(|v| matches!(v, Value::Nan)) {
            self.raise(INVALID)?;
            return Ok(None);
        }
        Ok(Some(vals))
    }

    #[allow(clippy::too_many_lines, reason = "one arm an operation")]
    fn arithmetic(&mut self, fmt: u32, w: u32, fr: bool) -> Result<(), Fault> {
        // Measured (n64-systemtest, cop1/full_vs_half_mode.rs): with
        // Status.FR clear an operation ignores the low bit of `fs` — and
        // not of `ft` or `fd`, which are the registers they name. Whatever
        // the mode, a result is written to all 64 bits, a single or a word
        // with zeros above it, and MOV copies all 64.
        let ft = (w >> 16 & 31) as usize;
        let fs = (w >> 11 & if fr { 31 } else { 30 }) as usize;
        let fd = (w >> 6 & 31) as usize;
        let func = w & 63;
        let rm = self.rm();
        let float = fmt < 20;
        let f = if fmt == 16 { SINGLE } else { DOUBLE };
        if float && func == 6 {
            // MOV, the one operation that leaves the cause bits.
            self.reg[fd] = self.reg[fs];
            return Ok(());
        }
        self.fcsr &= !(0x3F << 12);
        if !float {
            // From a word or a long: only the two conversions exist.
            let v = if fmt == 20 {
                i64::from(self.reg[fs] as i32)
            } else {
                self.reg[fs] as i64
            };
            let to = match func {
                32 => SINGLE,
                33 => DOUBLE,
                _ => return self.raise(UNIMPLEMENTED),
            };
            // Measured (n64-systemtest `COP1: CVT.D.fmt`): a long outside 55
            // bits is not converted.
            if fmt == 21 && !(-(1i64 << 55)..(1i64 << 55)).contains(&v) {
                return self.raise(UNIMPLEMENTED);
            }
            let o = if v == 0 {
                exact(0)
            } else {
                round_pack(to, v < 0, 0, u128::from(v.unsigned_abs()), false, rm)
            };
            let bits = self.settle(to, o)?;
            self.reg[fd] = bits;
            return Ok(());
        }
        let a = self.read(f, fs);
        let b = self.read(f, ft);
        match func {
            0..=3 => {
                let Some(v) = self.operands(f, &[a, b])? else {
                    self.reg[fd] = f.nan();
                    return Ok(());
                };
                let o = match func {
                    0 => add(f, v[0], v[1], false, rm),
                    1 => add(f, v[0], v[1], true, rm),
                    2 => mul(f, v[0], v[1], rm),
                    _ => div(f, v[0], v[1], rm),
                };
                let bits = self.settle(f, o)?;
                self.reg[fd] = bits;
            }
            4 | 5 | 7 => {
                let Some(v) = self.operands(f, &[a])? else {
                    self.reg[fd] = f.nan();
                    return Ok(());
                };
                let o = match func {
                    4 => sqrt(f, v[0], rm),
                    5 => exact(a & !f.sign_bit()),
                    _ => exact(a ^ f.sign_bit()),
                };
                let bits = self.settle(f, o)?;
                self.reg[fd] = bits;
            }
            8..=15 | 36 | 37 => {
                let (bits, mode) = match func {
                    36 => (32, rm),
                    37 => (64, rm),
                    _ => (if func < 12 { 64 } else { 32 }, func & 3),
                };
                let v = unpack(f, a);
                if matches!(v, Value::Refused) {
                    return self.raise(UNIMPLEMENTED);
                }
                let Some((value, flags)) = to_int(v, bits, mode) else {
                    return self.raise(UNIMPLEMENTED);
                };
                self.raise(flags)?;
                self.reg[fd] = if bits == 32 {
                    value & 0xFFFF_FFFF
                } else {
                    value
                };
            }
            32 | 33 => {
                let to = if func == 32 { SINGLE } else { DOUBLE };
                if to.m == f.m {
                    return self.raise(UNIMPLEMENTED);
                }
                let Some(v) = self.operands(f, &[a])? else {
                    self.reg[fd] = to.nan();
                    return Ok(());
                };
                let o = match v[0] {
                    Value::Zero(s) => exact(to.zero(s)),
                    Value::Inf(s) => exact(to.inf(s)),
                    Value::Num { sign, exp, sig } => round_pack(to, sign, exp, sig, false, rm),
                    _ => unreachable!("dealt with above"),
                };
                let bits = self.settle(to, o)?;
                self.reg[fd] = bits;
            }
            48..=63 => {
                // A compare takes denormals as the numbers they are.
                let nan =
                    |x: u64| x >> f.m & f.exp_all() == f.exp_all() && x & ((1 << f.m) - 1) != 0;
                let unordered = nan(a) || nan(b);
                let (less, equal) = if unordered {
                    (false, false)
                } else {
                    let key = |bits: u64| {
                        // Sign and magnitude to something that orders.
                        let mag = (bits & !f.sign_bit()) as i128;
                        if bits & f.sign_bit() != 0 { -mag } else { mag }
                    };
                    (key(a) < key(b), key(a) == key(b))
                };
                // Measured (n64-systemtest, cop1/compares.rs): a NaN with
                // its top fraction bit set makes every compare Invalid,
                // the eight that are not meant to signal included.
                let loud = |x: u64| nan(x) && x >> (f.m - 1) & 1 != 0;
                if unordered && (func & 8 != 0 || loud(a) || loud(b)) {
                    self.raise(INVALID)?;
                }
                let c = (func & 1 != 0 && unordered)
                    || (func & 2 != 0 && equal)
                    || (func & 4 != 0 && less);
                self.fcsr = (self.fcsr & !(1 << 23)) | u32::from(c) << 23;
            }
            _ => return self.raise(UNIMPLEMENTED),
        }
        Ok(())
    }
}

/// Runs the COP1 instruction `w`. `gpr` is what general register `rt`
/// holds and `fr` is `Status.FR`.
pub fn execute(cp1: &mut Fpu, w: u32, gpr: u64, fr: bool) -> Result<Done, Fault> {
    let rs = w >> 21 & 31;
    let ft = w >> 16 & 31;
    let fs = (w >> 11 & 31) as usize;
    match rs {
        0 => Ok(Done::Gpr(cp1.word(fs, fr) as i32 as i64 as u64)),
        1 => Ok(Done::Gpr(cp1.long(fs, fr))),
        2 => Ok(Done::Gpr(match fs {
            0 => FCR0,
            31 => u64::from(cp1.fcsr),
            _ => 0,
        })),
        4 => {
            cp1.set_word(fs, gpr as u32, fr);
            Ok(Done::Nothing)
        }
        5 => {
            cp1.set_long(fs, gpr, fr);
            Ok(Done::Nothing)
        }
        6 => {
            if fs == 31 {
                cp1.fcsr = gpr as u32 & FCSR_MASK;
                // Measured: a cause bit written together with its enable
                // fires at once.
                let cause = cp1.fcsr >> 12 & 0x3F;
                if cause & (cp1.fcsr >> 7 & 0x1F | UNIMPLEMENTED) != 0 {
                    return Err(Fault::Fpe);
                }
            }
            Ok(Done::Nothing)
        }
        8 => Ok(Done::Branch {
            taken: (cp1.fcsr >> 23 & 1) == (ft & 1),
            likely: ft & 2 != 0,
        }),
        16 | 17 | 20 | 21 => cp1.arithmetic(rs, w, fr).map(|()| Done::Nothing),
        _ => {
            cp1.fcsr &= !(0x3F << 12);
            cp1.raise(UNIMPLEMENTED).map(|()| Done::Nothing)
        }
    }
}
