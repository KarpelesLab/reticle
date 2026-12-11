//! A small MIPS assembler for the programs the Nintendo 64 tests run:
//! the console's boot stub (`examples/n64/sw/boot.s`) and the test
//! programs written in `tests/n64_console.rs`.
//!
//! It is the subset those programs use and no more. A line is a label,
//! a directive or an instruction; `#` starts a comment.
//!
//! ```text
//!         .equ  PI_BASE, 0xA4600000     # a name for a number
//! start:  li    t1, PI_BASE             # always two words: lui, ori
//!         lw    t0, 0x10(t1)
//!         andi  t0, t0, 1
//!         bne   t0, zero, start
//!         nop
//!         .word 0x12345678, start
//!         .ascii "text, padded with zeros to a word"
//! ```
//!
//! Every instruction is one word except `li` and `la`, which are always
//! `lui` and `ori`, so a label's address does not depend on a value.
//! Expressions are numbers, names, `+ - * & | << >>` and parentheses,
//! in 64-bit arithmetic. Registers are `$0`..`$31` or their usual
//! names, with or without the `$`. A branch is followed by its delay
//! slot, which the source writes out: nothing is reordered or padded.
//!
//! [`assemble`] takes names to define before the source is read, and a
//! `.equ` of a name already defined that way is ignored. That is how a
//! test assembles the boot stub with a shorter copy than the megabyte
//! the committed image copies.
//!
//! The encodings are MIPS III's, from the instruction formats of the
//! VR4300 manual's chapter 16. `the_assembler_encodes_what_the_manual_says`
//! in `tests/n64_console.rs` holds a line of each form to a word worked
//! out by hand from those formats; beyond that, what holds the
//! assembler is that the programs it assembles do what they were
//! written to do on a core that is itself held to a model.

// Each test binary uses a different part of it.
#![allow(dead_code)]
#![allow(unreachable_pub)]

use std::collections::BTreeMap;

/// An assembled program.
#[derive(Debug, Clone)]
pub struct Image {
    /// The address of the first word.
    pub base: u32,
    /// The words, in order.
    pub words: Vec<u32>,
    /// Every label and `.equ`.
    pub symbols: BTreeMap<String, u64>,
}

impl Image {
    /// The value of a label or a `.equ`.
    pub fn symbol(&self, name: &str) -> u32 {
        let value = *self
            .symbols
            .get(name)
            .unwrap_or_else(|| panic!("no symbol `{name}`"));
        (value & 0xFFFF_FFFF) as u32
    }

    /// The image as bytes, big-endian.
    pub fn bytes(&self) -> Vec<u8> {
        self.words.iter().flat_map(|w| w.to_be_bytes()).collect()
    }

    /// The image as `$readmemh` reads it: one word to a line.
    pub fn hex(&self) -> String {
        let mut out = String::new();
        for word in &self.words {
            out.push_str(&format!("{word:08x}\n"));
        }
        out
    }
}

/// A small number narrowed to thirty-two bits: a shift amount or a
/// register number, already checked or harmless when it is not.
fn shift_amount(v: u64) -> u32 {
    u32::try_from(v).unwrap_or(u32::MAX)
}

/// A count of words.
fn words(n: usize) -> u32 {
    u32::try_from(n).expect("a program this assembler can hold")
}

const REGISTERS: [&str; 32] = [
    "zero", "at", "v0", "v1", "a0", "a1", "a2", "a3", "t0", "t1", "t2", "t3", "t4", "t5", "t6",
    "t7", "s0", "s1", "s2", "s3", "s4", "s5", "s6", "s7", "t8", "t9", "k0", "k1", "gp", "sp", "fp",
    "ra",
];

fn register(text: &str) -> Result<u32, String> {
    let name = text.trim().trim_start_matches('$');
    if let Ok(n) = name.parse::<u32>()
        && n < 32
    {
        return Ok(n);
    }
    if name == "s8" {
        return Ok(30);
    }
    REGISTERS
        .iter()
        .position(|r| *r == name)
        .map(words)
        .ok_or_else(|| format!("`{text}` is not a register"))
}

/// A floating-point register: `$f0`..`$f31`, `f0`..`f31`, or a bare
/// number (a control register, for `cfc1`/`ctc1`).
fn fp_register(text: &str) -> Result<u32, String> {
    let name = text.trim().trim_start_matches('$');
    let digits = name.strip_prefix('f').unwrap_or(name);
    digits
        .parse::<u32>()
        .ok()
        .filter(|n| *n < 32)
        .ok_or_else(|| format!("`{text}` is not a floating-point register"))
}

/// A vector register of the RSP: `$v0`..`$v31`, `v0`..`v31`, or a bare
/// number.
fn v_register(text: &str) -> Result<u32, String> {
    let name = text.trim().trim_start_matches('$');
    let digits = name.strip_prefix('v').unwrap_or(name);
    digits
        .parse::<u32>()
        .ok()
        .filter(|n| *n < 32)
        .ok_or_else(|| format!("`{text}` is not a vector register"))
}

/// A vector register with an optional element in brackets: `v3`, which is
/// element zero, or `v3[2]`, whose bracketed value is a four-bit element.
/// The element is the broadcast of a COP2 arithmetic instruction (bits
/// 24:21) and the lane window of a vector load or store (bits 10:7); both
/// select it from the same written-out syntax.
fn v_register_element(text: &str, symbols: &BTreeMap<String, u64>) -> Result<(u32, u32), String> {
    let text = text.trim();
    let Some(open) = text.find('[') else {
        return Ok((v_register(text)?, 0));
    };
    let close = text
        .rfind(']')
        .ok_or_else(|| format!("`{text}` is missing its `]`"))?;
    let reg = v_register(&text[..open])?;
    let e = eval(text[open + 1..close].trim(), symbols)?;
    if e > 15 {
        return Err(format!("element {e} does not fit four bits"));
    }
    Ok((reg, shift_amount(e)))
}

/// The format field of a CP1 arithmetic instruction: single, double,
/// word or long.
fn fp_format(name: &str) -> Option<u32> {
    Some(match name {
        "s" => 16,
        "d" => 17,
        "w" => 20,
        "l" => 21,
        _ => return None,
    })
}

/// A CP1 arithmetic, convert or compare instruction, whose mnemonic
/// carries its format after a dot: `add.s`, `cvt.d.w`, `c.lt.s`. `None`
/// if `mnemonic` is not one of those, so the caller can report its own
/// error. The field layout is the VR4300 manual's chapter 16:
/// op(6) fmt(5) ft(5) fs(5) fd(5) func(6), with `0x11` the COP1 opcode.
fn fp_arith(mnemonic: &str, args: &[String]) -> Result<Option<u32>, String> {
    let parts: Vec<&str> = mnemonic.split('.').collect();
    let need = |n: usize| -> Result<(), String> {
        if args.len() == n {
            Ok(())
        } else {
            Err(format!(
                "`{mnemonic}` takes {n} operand(s), not {}",
                args.len()
            ))
        }
    };
    let reg = |i: usize| fp_register(&args[i]);
    let cop1 = |fmt: u32, ft: u32, fs: u32, fd: u32, func: u32| {
        (0x11 << 26) | (fmt << 21) | (ft << 16) | (fs << 11) | (fd << 6) | func
    };
    // A compare: `c.cond.fmt fs, ft`, which sets the condition flag.
    if parts[0] == "c" && parts.len() == 3 {
        let Some(fmt) = fp_format(parts[2]) else {
            return Ok(None);
        };
        let cond = match parts[1] {
            "f" => 0,
            "un" => 1,
            "eq" => 2,
            "ueq" => 3,
            "olt" => 4,
            "ult" => 5,
            "ole" => 6,
            "ule" => 7,
            "sf" => 8,
            "ngle" => 9,
            "seq" => 10,
            "ngl" => 11,
            "lt" => 12,
            "nge" => 13,
            "le" => 14,
            "ngt" => 15,
            _ => return Ok(None),
        };
        need(2)?;
        return Ok(Some(cop1(fmt, reg(1)?, reg(0)?, 0, 0x30 | cond)));
    }
    // A round or truncate to a word or long: `op.to.from fd, fs`, where
    // `to` is `w` or `l` and `from` is the source format. The func codes
    // are the VR4300's: ROUND.L 8, TRUNC.L 9, CEIL.L 10, FLOOR.L 11, and
    // four more at +4 for the word forms.
    if matches!(parts[0], "round" | "trunc" | "ceil" | "floor") && parts.len() == 3 {
        let base = match parts[0] {
            "round" => 8,
            "trunc" => 9,
            "ceil" => 10,
            _ => 11,
        };
        let to = match parts[1] {
            "l" => 0,
            "w" => 4,
            _ => return Ok(None),
        };
        let Some(from) = fp_format(parts[2]) else {
            return Ok(None);
        };
        need(2)?;
        return Ok(Some(cop1(from, 0, reg(1)?, reg(0)?, base + to)));
    }
    // A conversion: `cvt.to.from fd, fs`. The format field is the source.
    if parts[0] == "cvt" && parts.len() == 3 {
        let (Some(to), Some(from)) = (fp_format(parts[1]), fp_format(parts[2])) else {
            return Ok(None);
        };
        let func = match to {
            16 => 32,
            17 => 33,
            20 => 36,
            _ => 37,
        };
        need(2)?;
        return Ok(Some(cop1(from, 0, reg(1)?, reg(0)?, func)));
    }
    // The ordinary arithmetic: `op.fmt`, two or three registers.
    if parts.len() != 2 {
        return Ok(None);
    }
    let Some(fmt) = fp_format(parts[1]) else {
        return Ok(None);
    };
    let (func, three) = match parts[0] {
        "add" => (0, true),
        "sub" => (1, true),
        "mul" => (2, true),
        "div" => (3, true),
        "sqrt" => (4, false),
        "abs" => (5, false),
        "mov" => (6, false),
        "neg" => (7, false),
        "round" => (12, false),
        "trunc" => (13, false),
        "ceil" => (14, false),
        "floor" => (15, false),
        _ => return Ok(None),
    };
    if three {
        need(3)?;
        Ok(Some(cop1(fmt, reg(2)?, reg(1)?, reg(0)?, func)))
    } else {
        need(2)?;
        Ok(Some(cop1(fmt, 0, reg(1)?, reg(0)?, func)))
    }
}

/// A recursive-descent evaluator over one expression.
struct Expr<'a> {
    text: &'a [u8],
    at: usize,
    symbols: &'a BTreeMap<String, u64>,
}

impl Expr<'_> {
    fn skip(&mut self) {
        while self.at < self.text.len() && self.text[self.at].is_ascii_whitespace() {
            self.at += 1;
        }
    }

    fn eat(&mut self, token: &str) -> bool {
        self.skip();
        if self.text[self.at..].starts_with(token.as_bytes()) {
            self.at += token.len();
            true
        } else {
            false
        }
    }

    fn primary(&mut self) -> Result<u64, String> {
        self.skip();
        if self.eat("(") {
            let v = self.or()?;
            if !self.eat(")") {
                return Err("a `)` is missing".into());
            }
            return Ok(v);
        }
        if self.eat("-") {
            return Ok(self.primary()?.wrapping_neg());
        }
        if self.eat("~") {
            return Ok(!self.primary()?);
        }
        let start = self.at;
        while self.at < self.text.len()
            && (self.text[self.at].is_ascii_alphanumeric()
                || self.text[self.at] == b'_'
                || self.text[self.at] == b'.')
        {
            self.at += 1;
        }
        let word = std::str::from_utf8(&self.text[start..self.at]).expect("ASCII");
        if word.is_empty() {
            return Err("a value is missing".into());
        }
        if let Some(hex) = word.strip_prefix("0x").or_else(|| word.strip_prefix("0X")) {
            return u64::from_str_radix(&hex.replace('_', ""), 16)
                .map_err(|_| format!("`{word}` is not a number"));
        }
        if word.as_bytes()[0].is_ascii_digit() {
            return word
                .replace('_', "")
                .parse::<u64>()
                .map_err(|_| format!("`{word}` is not a number"));
        }
        self.symbols
            .get(word)
            .copied()
            .ok_or_else(|| format!("`{word}` is not defined"))
    }

    fn product(&mut self) -> Result<u64, String> {
        let mut v = self.primary()?;
        while self.eat("*") {
            v = v.wrapping_mul(self.primary()?);
        }
        Ok(v)
    }

    fn sum(&mut self) -> Result<u64, String> {
        let mut v = self.product()?;
        loop {
            if self.eat("+") {
                v = v.wrapping_add(self.product()?);
            } else if self.eat("-") {
                v = v.wrapping_sub(self.product()?);
            } else {
                return Ok(v);
            }
        }
    }

    fn shift(&mut self) -> Result<u64, String> {
        let mut v = self.sum()?;
        loop {
            if self.eat("<<") {
                v = v.wrapping_shl(shift_amount(self.sum()?));
            } else if self.eat(">>") {
                v = v.wrapping_shr(shift_amount(self.sum()?));
            } else {
                return Ok(v);
            }
        }
    }

    fn and(&mut self) -> Result<u64, String> {
        let mut v = self.shift()?;
        while self.eat("&") {
            v &= self.shift()?;
        }
        Ok(v)
    }

    fn or(&mut self) -> Result<u64, String> {
        let mut v = self.and()?;
        while self.eat("|") {
            v |= self.and()?;
        }
        Ok(v)
    }
}

fn eval(text: &str, symbols: &BTreeMap<String, u64>) -> Result<u64, String> {
    let mut e = Expr {
        text: text.as_bytes(),
        at: 0,
        symbols,
    };
    let v = e.or()?;
    e.skip();
    if e.at != e.text.len() {
        return Err(format!("`{text}` has something after its value"));
    }
    Ok(v)
}

/// Splits operands at the commas that are outside quotes and brackets.
fn operands(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0;
    let mut quoted = false;
    let mut current = String::new();
    for c in text.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                current.push(c);
            }
            '(' if !quoted => {
                depth += 1;
                current.push(c);
            }
            ')' if !quoted => {
                depth -= 1;
                current.push(c);
            }
            ',' if !quoted && depth == 0 => {
                out.push(current.trim().to_owned());
                current.clear();
            }
            _ => current.push(c),
        }
    }
    if !current.trim().is_empty() {
        out.push(current.trim().to_owned());
    }
    out
}

/// The bytes of a quoted string, with `\n`, `\0`, `\\` and `\"`.
fn string(text: &str) -> Result<Vec<u8>, String> {
    let inner = text
        .trim()
        .strip_prefix('"')
        .and_then(|t| t.strip_suffix('"'))
        .ok_or_else(|| format!("`{text}` is not a quoted string"))?;
    let mut out = Vec::new();
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push(b'\n'),
                Some('0') => out.push(0),
                Some('\\') => out.push(b'\\'),
                Some('"') => out.push(b'"'),
                other => return Err(format!("unknown escape `\\{}`", other.unwrap_or(' '))),
            }
        } else if c.is_ascii() {
            out.push(c as u8);
        } else {
            return Err(format!("`{c}` is not ASCII"));
        }
    }
    Ok(out)
}

/// One line, stripped of its comment and its label.
struct Line {
    number: usize,
    mnemonic: String,
    args: Vec<String>,
    address: u32,
}

/// How many words a line assembles to.
fn size(mnemonic: &str, args: &[String]) -> Result<u32, String> {
    Ok(match mnemonic {
        ".equ" => 0,
        ".word" => words(args.len()),
        ".ascii" => {
            let bytes = string(args.first().map_or("", String::as_str))?;
            words(bytes.len().div_ceil(4))
        }
        "li" | "la" => 2,
        _ => 1,
    })
}

fn r_type(rs: u32, rt: u32, rd: u32, shamt: u32, funct: u32) -> u32 {
    (rs << 21) | (rt << 16) | (rd << 11) | (shamt << 6) | funct
}

fn i_type(op: u32, rs: u32, rt: u32, imm: u64) -> u32 {
    (op << 26) | (rs << 21) | (rt << 16) | (imm & 0xFFFF) as u32
}

/// A sixteen-bit immediate that must fit signed.
fn simm(v: u64) -> Result<u64, String> {
    let s = v as i64;
    if (-0x8000..=0x7FFF).contains(&s) {
        Ok(v & 0xFFFF)
    } else {
        Err(format!("{s} does not fit sixteen signed bits"))
    }
}

/// A sixteen-bit immediate that must fit unsigned.
fn uimm(v: u64) -> Result<u64, String> {
    if v <= 0xFFFF {
        Ok(v)
    } else {
        Err(format!("{v:#x} does not fit sixteen bits"))
    }
}

/// `offset(base)`.
fn memory(text: &str, symbols: &BTreeMap<String, u64>) -> Result<(u64, u32), String> {
    let open = text
        .rfind('(')
        .ok_or_else(|| format!("`{text}` is not offset(base)"))?;
    let base = text[open + 1..]
        .strip_suffix(')')
        .ok_or_else(|| format!("`{text}` is not offset(base)"))?;
    let offset = text[..open].trim();
    let offset = if offset.is_empty() {
        0
    } else {
        eval(offset, symbols)?
    };
    Ok((simm(offset)?, register(base)?))
}

fn encode(line: &Line, symbols: &BTreeMap<String, u64>) -> Result<Vec<u32>, String> {
    let a = &line.args;
    let need = |n: usize| -> Result<(), String> {
        if a.len() == n {
            Ok(())
        } else {
            Err(format!(
                "`{}` takes {n} operand(s), not {}",
                line.mnemonic,
                a.len()
            ))
        }
    };
    let reg = |i: usize| register(&a[i]);
    let fpreg = |i: usize| fp_register(&a[i]);
    let vreg = |i: usize| v_register(&a[i]);
    let val = |i: usize| eval(&a[i], symbols);
    let branch = |i: usize| -> Result<u64, String> {
        let target = eval(&a[i], symbols)? as i64;
        let delta = target - (i64::from(line.address) + 4);
        if delta % 4 != 0 {
            return Err("a branch target is not word aligned".into());
        }
        simm((delta >> 2).cast_unsigned())
    };
    let m = line.mnemonic.as_str();
    let word = match m {
        ".word" => {
            let mut words = Vec::new();
            for i in 0..a.len() {
                words.push((val(i)? & 0xFFFF_FFFF) as u32);
            }
            return Ok(words);
        }
        ".ascii" => {
            need(1)?;
            let mut bytes = string(&a[0])?;
            while bytes.len() % 4 != 0 {
                bytes.push(0);
            }
            return Ok(bytes
                .chunks(4)
                .map(|c| u32::from_be_bytes([c[0], c[1], c[2], c[3]]))
                .collect());
        }
        "li" | "la" => {
            need(2)?;
            let rt = reg(0)?;
            let v = val(1)?;
            let v32 = v & 0xFFFF_FFFF;
            // The value must be a 32-bit one, or a sign-extended one.
            if v != v32 && (v as i64) != i64::from(v32 as u32 as i32) {
                return Err(format!("{v:#x} is not a 32-bit value"));
            }
            return Ok(vec![
                i_type(0x0F, 0, rt, v32 >> 16),
                i_type(0x0D, rt, rt, v32 & 0xFFFF),
            ]);
        }
        "nop" => {
            need(0)?;
            0
        }
        "move" => {
            need(2)?;
            r_type(reg(1)?, 0, reg(0)?, 0, 0x25)
        }
        "addu" | "subu" | "and" | "or" | "xor" | "nor" | "slt" | "sltu" | "daddu" | "dsubu" => {
            need(3)?;
            let funct = match m {
                "addu" => 0x21,
                "subu" => 0x23,
                "and" => 0x24,
                "or" => 0x25,
                "xor" => 0x26,
                "nor" => 0x27,
                "slt" => 0x2A,
                "sltu" => 0x2B,
                "daddu" => 0x2D,
                _ => 0x2F,
            };
            r_type(reg(1)?, reg(2)?, reg(0)?, 0, funct)
        }
        "sll" | "srl" | "sra" => {
            need(3)?;
            let funct = match m {
                "sll" => 0x00,
                "srl" => 0x02,
                _ => 0x03,
            };
            let shamt = val(2)?;
            if shamt > 31 {
                return Err(format!("a shift of {shamt} does not fit five bits"));
            }
            r_type(0, reg(1)?, reg(0)?, shift_amount(shamt), funct)
        }
        "sllv" | "srlv" | "srav" => {
            need(3)?;
            let funct = match m {
                "sllv" => 0x04,
                "srlv" => 0x06,
                _ => 0x07,
            };
            r_type(reg(2)?, reg(1)?, reg(0)?, 0, funct)
        }
        "mult" | "multu" | "div" | "divu" => {
            need(2)?;
            let funct = match m {
                "mult" => 0x18,
                "multu" => 0x19,
                "div" => 0x1A,
                _ => 0x1B,
            };
            r_type(reg(0)?, reg(1)?, 0, 0, funct)
        }
        "mfhi" | "mflo" => {
            need(1)?;
            r_type(0, 0, reg(0)?, 0, if m == "mfhi" { 0x10 } else { 0x12 })
        }
        "addiu" | "slti" | "sltiu" | "daddiu" => {
            need(3)?;
            let op = match m {
                "addiu" => 0x09,
                "slti" => 0x0A,
                "sltiu" => 0x0B,
                _ => 0x19,
            };
            i_type(op, reg(1)?, reg(0)?, simm(val(2)?)?)
        }
        "andi" | "ori" | "xori" => {
            need(3)?;
            let op = match m {
                "andi" => 0x0C,
                "ori" => 0x0D,
                _ => 0x0E,
            };
            i_type(op, reg(1)?, reg(0)?, uimm(val(2)?)?)
        }
        "lui" => {
            need(2)?;
            i_type(0x0F, 0, reg(0)?, uimm(val(1)?)?)
        }
        "lb" | "lh" | "lw" | "lbu" | "lhu" | "lwu" | "ld" | "sb" | "sh" | "sw" | "sd" => {
            need(2)?;
            let op = match m {
                "lb" => 0x20,
                "lh" => 0x21,
                "lw" => 0x23,
                "lbu" => 0x24,
                "lhu" => 0x25,
                "lwu" => 0x27,
                "ld" => 0x37,
                "sb" => 0x28,
                "sh" => 0x29,
                "sw" => 0x2B,
                _ => 0x3F,
            };
            let (offset, base) = memory(&a[1], symbols)?;
            i_type(op, base, reg(0)?, offset)
        }
        "cache" => {
            // CACHE op, offset(base): the operation is where a load has
            // its register.
            need(2)?;
            let op = val(0)?;
            if op > 31 {
                return Err(format!("CACHE has no operation {op}"));
            }
            let (offset, base) = memory(&a[1], symbols)?;
            i_type(0x2F, base, shift_amount(op), offset)
        }
        "beq" | "bne" => {
            need(3)?;
            let op = if m == "beq" { 0x04 } else { 0x05 };
            i_type(op, reg(0)?, reg(1)?, branch(2)?)
        }
        "beqz" | "bnez" => {
            need(2)?;
            let op = if m == "beqz" { 0x04 } else { 0x05 };
            i_type(op, reg(0)?, 0, branch(1)?)
        }
        "b" => {
            need(1)?;
            i_type(0x04, 0, 0, branch(0)?)
        }
        "blez" | "bgtz" => {
            need(2)?;
            let op = if m == "blez" { 0x06 } else { 0x07 };
            i_type(op, reg(0)?, 0, branch(1)?)
        }
        "bltz" | "bgez" => {
            need(2)?;
            let rt = u32::from(m == "bgez");
            i_type(0x01, reg(0)?, rt, branch(1)?)
        }
        "j" | "jal" => {
            need(1)?;
            let target = val(0)?;
            if target & 3 != 0 {
                return Err("a jump target is not word aligned".into());
            }
            let here = u64::from(line.address) + 4;
            if (target ^ here) & 0xF000_0000 != 0 {
                return Err("a jump target is outside the 256 MiB region".into());
            }
            let op: u32 = if m == "j" { 0x02 } else { 0x03 };
            (op << 26) | ((target >> 2) & 0x03FF_FFFF) as u32
        }
        "jr" => {
            need(1)?;
            r_type(reg(0)?, 0, 0, 0, 0x08)
        }
        "jalr" => {
            need(1)?;
            r_type(reg(0)?, 0, 31, 0, 0x09)
        }
        "mfc0" | "mtc0" => {
            need(2)?;
            let rs = if m == "mfc0" { 0x00 } else { 0x04 };
            let rd = val(1).or_else(|_| register(&a[1]).map(u64::from))?;
            if rd > 31 {
                return Err(format!("CP0 has no register {rd}"));
            }
            (0x10 << 26) | (rs << 21) | (reg(0)? << 16) | (shift_amount(rd) << 11)
        }
        // Floating-point loads and stores: the FP register is where a
        // load has its general register (`[VR4300 manual, chapter 16]`).
        "lwc1" | "swc1" | "ldc1" | "sdc1" => {
            need(2)?;
            let op = match m {
                "lwc1" => 0x31,
                "ldc1" => 0x35,
                "swc1" => 0x39,
                _ => 0x3D,
            };
            let (offset, base) = memory(&a[1], symbols)?;
            i_type(op, base, fpreg(0)?, offset)
        }
        // The moves between a general register and CP1: the general
        // register first, then the FP (or control) register. `rs` selects
        // which move; the FP register sits in the `rd` field.
        "mfc1" | "dmfc1" | "cfc1" | "mtc1" | "dmtc1" | "ctc1" => {
            need(2)?;
            let rs = match m {
                "mfc1" => 0x00,
                "dmfc1" => 0x01,
                "cfc1" => 0x02,
                "mtc1" => 0x04,
                "dmtc1" => 0x05,
                _ => 0x06,
            };
            (0x11 << 26) | (rs << 21) | (reg(0)? << 16) | (fpreg(1)? << 11)
        }
        // BC1: the condition flag, true or false, with the likely forms.
        "bc1f" | "bc1t" | "bc1fl" | "bc1tl" => {
            need(1)?;
            let cc = match m {
                "bc1f" => 0,
                "bc1t" => 1,
                "bc1fl" => 2,
                _ => 3,
            };
            i_type(0x11, 0x08, cc, branch(0)?)
        }
        // The RSP's vector unit: COP2 arithmetic, `op vd, vs, vt` or
        // `op vd, vs, vt[e]`. COP2's opcode is 0x12; bit 25 of the
        // instruction marks the vector half, and the element field (bits
        // 24:21) sits in the low four bits of that same five-bit field, so
        // an element of zero is the constant `0x10` there and an element
        // `e` is `0x10 | e`. The func codes are the RSP vector unit's
        // (`ip/cpu/n64_rsp`).
        "vmulf" | "vmulu" | "vmudl" | "vmudm" | "vmudn" | "vmudh" | "vmacf" | "vmacu" | "vmadl"
        | "vmadm" | "vmadn" | "vmadh" | "vadd" | "vsub" | "vabs" | "vaddc" | "vsubc" | "vsar"
        | "vand" | "vnand" | "vor" | "vnor" | "vxor" | "vnxor" | "vlt" | "veq" | "vne" | "vge"
        | "vcl" | "vch" | "vcr" | "vmrg" => {
            need(3)?;
            let func = match m {
                "vmulf" => 0,
                "vmulu" => 1,
                "vmudl" => 4,
                "vmudm" => 5,
                "vmudn" => 6,
                "vmudh" => 7,
                "vmacf" => 8,
                "vmacu" => 9,
                "vmadl" => 12,
                "vmadm" => 13,
                "vmadn" => 14,
                "vmadh" => 15,
                "vadd" => 16,
                "vsub" => 17,
                "vabs" => 19,
                "vaddc" => 20,
                "vsubc" => 21,
                "vsar" => 29,
                "vlt" => 32,
                "veq" => 33,
                "vne" => 34,
                "vge" => 35,
                "vcl" => 36,
                "vch" => 37,
                "vcr" => 38,
                "vmrg" => 39,
                "vand" => 40,
                "vnand" => 41,
                "vor" => 42,
                "vnor" => 43,
                "vxor" => 44,
                _ => 45,
            };
            let (vt, e) = v_register_element(&a[2], symbols)?;
            (0x12 << 26)
                | ((0x10 | e) << 21)
                | (vt << 16)
                | (vreg(1)? << 11)
                | (vreg(0)? << 6)
                | func
        }
        // The single-lane vector ops: the reciprocals and `VMOV`,
        // `op vd[de], vt[e]`. COP2's opcode is 0x12 and bit 25 marks the
        // vector half; the source element `e` is bits 24:21, the source
        // vector `vt` bits 20:16, the destination element `de` the low
        // three bits of the `vs` field (bits 15:11), and `vd` bits 10:6.
        // The func codes are the RSP vector unit's (`ip/cpu/n64_rsp`,
        // "Single-lane"): VRCP 0x30, VRCPL 0x31, VRCPH 0x32, VMOV 0x33,
        // VRSQ 0x34, VRSQL 0x35, VRSQH 0x36.
        "vrcp" | "vrcpl" | "vrcph" | "vmov" | "vrsq" | "vrsql" | "vrsqh" => {
            need(2)?;
            let func = match m {
                "vrcp" => 48,
                "vrcpl" => 49,
                "vrcph" => 50,
                "vmov" => 51,
                "vrsq" => 52,
                "vrsql" => 53,
                _ => 54,
            };
            let (vd, de) = v_register_element(&a[0], symbols)?;
            let (vt, e) = v_register_element(&a[1], symbols)?;
            (0x12 << 26) | ((0x10 | e) << 21) | (vt << 16) | ((de & 7) << 11) | (vd << 6) | func
        }
        // The vector loads and stores, `op vt[e], offset(base)`. The
        // mnemonic's last two letters give the access kind (bits 15:11):
        // b/s/l/d a byte, halfword, word or doubleword; q a quadword lane
        // window; r the bytes before the address; p/u/h a byte into each
        // lane; f, w and t the packed and transposed forms. The element
        // (bits 10:7) is the lane the first byte lands at or comes from.
        // `offset` fits seven signed bits and the hardware scales it by the
        // access (`ip/cpu/n64_rsp`, "Loads and stores").
        "lbv" | "lsv" | "llv" | "ldv" | "lqv" | "lrv" | "lpv" | "luv" | "lhv" | "lfv" | "ltv"
        | "sbv" | "ssv" | "slv" | "sdv" | "sqv" | "srv" | "spv" | "suv" | "shv" | "sfv" | "swv"
        | "stv" => {
            need(2)?;
            let op: u32 = if m.starts_with('l') { 0x32 } else { 0x3A };
            let kind: u32 = match &m[1..] {
                "bv" => 0,
                "sv" => 1,
                "lv" => 2,
                "dv" => 3,
                "qv" => 4,
                "rv" => 5,
                "pv" => 6,
                "uv" => 7,
                "hv" => 8,
                "fv" => 9,
                "wv" => 10,
                _ => 11,
            };
            let (vt, e) = v_register_element(&a[0], symbols)?;
            let (offset, base) = memory(&a[1], symbols)?;
            // `memory` has already reduced the offset to sixteen
            // two's-complement bits; read its sign for the range check.
            let signed = offset as i64;
            let signed = if signed >= 0x8000 {
                signed - 0x10000
            } else {
                signed
            };
            if !(-64..=63).contains(&signed) {
                return Err(format!("{signed} does not fit the seven-bit vector offset"));
            }
            (op << 26)
                | (base << 21)
                | (vt << 16)
                | (kind << 11)
                | (e << 7)
                | (offset & 0x7F) as u32
        }
        // Moves between a general register and COP2 (element zero):
        // `mtc2`/`mfc2` name a vector register, `ctc2`/`cfc2` a control
        // register (0 VCO, 1 VCC, 2 VCE).
        "mfc2" | "cfc2" | "mtc2" | "ctc2" => {
            need(2)?;
            let rs: u32 = match m {
                "mfc2" => 0,
                "cfc2" => 2,
                "mtc2" => 4,
                _ => 6,
            };
            let other = match m {
                "mfc2" | "mtc2" => vreg(1)?,
                _ => {
                    let n = val(1)?;
                    if n > 31 {
                        return Err(format!("COP2 has no control register {n}"));
                    }
                    shift_amount(n)
                }
            };
            (0x12 << 26) | (rs << 21) | (reg(0)? << 16) | (other << 11)
        }
        "eret" => {
            need(0)?;
            0x4200_0018
        }
        "break" => {
            need(0)?;
            0x0000_000D
        }
        "syscall" => {
            need(0)?;
            0x0000_000C
        }
        other => {
            if let Some(word) = fp_arith(other, a)? {
                return Ok(vec![word]);
            }
            return Err(format!(
                "`{other}` is not an instruction this assembler has"
            ));
        }
    };
    Ok(vec![word])
}

/// Assembles `source` to start at `base`, with `defines` in place of any
/// `.equ` of the same name. An error names its line.
pub fn assemble(source: &str, base: u32, defines: &[(&str, u64)]) -> Result<Image, String> {
    let mut symbols: BTreeMap<String, u64> = BTreeMap::new();
    for (name, value) in defines {
        symbols.insert((*name).to_owned(), *value);
    }
    let fixed: Vec<&str> = defines.iter().map(|d| d.0).collect();

    // First pass: addresses and labels. `.equ` is evaluated here, so it
    // may use only what is defined above it.
    let mut lines = Vec::new();
    let mut address = base;
    for (index, raw) in source.lines().enumerate() {
        let number = index + 1;
        let fail = move |why: String| format!("line {number}: {why}");
        let mut text = raw;
        // A `#` inside a string is not a comment.
        let mut quoted = false;
        for (i, c) in raw.char_indices() {
            if c == '"' {
                quoted = !quoted;
            } else if c == '#' && !quoted {
                text = &raw[..i];
                break;
            }
        }
        let mut text = text.trim();
        if let Some(colon) = text.find(':')
            && !text[..colon].contains('"')
            && text[..colon]
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_')
            && !text[..colon].is_empty()
        {
            let label = &text[..colon];
            if symbols
                .insert(label.to_owned(), u64::from(address))
                .is_some()
            {
                return Err(fail(format!("`{label}` is defined twice")));
            }
            text = text[colon + 1..].trim();
        }
        if text.is_empty() {
            continue;
        }
        let (mnemonic, rest) = match text.find(char::is_whitespace) {
            Some(space) => (&text[..space], text[space..].trim()),
            None => (text, ""),
        };
        let args = operands(rest);
        if mnemonic == ".equ" {
            if args.len() != 2 {
                return Err(fail("`.equ` takes a name and a value".into()));
            }
            if !fixed.contains(&args[0].as_str()) {
                let value = eval(&args[1], &symbols).map_err(fail)?;
                if symbols.insert(args[0].clone(), value).is_some() {
                    return Err(fail(format!("`{}` is defined twice", args[0])));
                }
            }
            continue;
        }
        let words = size(mnemonic, &args).map_err(fail)?;
        lines.push(Line {
            number,
            mnemonic: mnemonic.to_owned(),
            args,
            address,
        });
        address += 4 * words;
    }

    let mut words = Vec::new();
    for line in &lines {
        let encoded =
            encode(line, &symbols).map_err(|why| format!("line {}: {why}", line.number))?;
        words.extend(encoded);
    }
    Ok(Image {
        base,
        words,
        symbols,
    })
}
