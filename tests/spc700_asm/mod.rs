//! A minimal SPC700 assembler, shared by the tests that run machine code
//! on the `spc700` core.
//!
//! The whole of it hangs off [`TABLE`], which is the documented opcode
//! matrix typed out: for each of the 256 encodings, the mnemonic and its
//! operands in the notation the part's documentation uses. Nothing here
//! is taken from the core's decoder or from `tools/spc700_model.py` — a
//! testbench that assembled its programs with the implementation it is
//! testing would agree with it however wrong both were.
//!
//! The syntax is Sony's, in lower case:
//!
//! ```text
//! mov  a, #$12        an immediate
//! mov  a, $F4         a direct-page byte
//! mov  a, !$1234      an absolute address: the `!` is not optional
//! mov  a, $10+x       indexed; also !$1234+x, !$1234+y, $10+y
//! mov  a, (x)         also (y), (x)+
//! mov  a, [$10+x]     also [$10]+y, and jmp [!$1234+x]
//! set1 $10.3          a bit of a direct-page byte; bbs $10.3, label
//! or1  c, /$1234.5    a bit of a thirteen-bit address
//! bne  label          a branch; tcall 5; pcall $20
//! ```
//!
//! An operand value is a number (`$` hexadecimal, or decimal) or a label.
//! Directives: `.org`, `.byte` and `.word`, each with comma-separated
//! values. `;` starts a comment. It is deliberately small: no
//! expressions, no macros.
//!
//! Two encodings put their operands in the other order from the one they
//! are written in, and the assembler knows: `op d, #i` stores the
//! immediate first, and `op dd, ds` the source first.

#![allow(dead_code)]

use std::collections::BTreeMap;

/// The opcode matrix: `(opcode, mnemonic, operands)`, the operands in the
/// documentation's notation — `d` a direct-page byte, `!a` an absolute
/// address, `#i` an immediate, `r` a branch target, `m.b` a bit of a
/// thirteen-bit address. The bit instructions of columns 2 and 3 and the
/// sixteen TCALLs are regular and are added by [`table`].
const TABLE: &[(u8, &str, &str)] = &[
    (0x00, "nop", ""),
    (0x10, "bpl", "r"),
    (0x20, "clrp", ""),
    (0x30, "bmi", "r"),
    (0x40, "setp", ""),
    (0x50, "bvc", "r"),
    (0x60, "clrc", ""),
    (0x70, "bvs", "r"),
    (0x80, "setc", ""),
    (0x90, "bcc", "r"),
    (0xA0, "ei", ""),
    (0xB0, "bcs", "r"),
    (0xC0, "di", ""),
    (0xD0, "bne", "r"),
    (0xE0, "clrv", ""),
    (0xF0, "beq", "r"),
    // MOV to and from A.
    (0xC4, "mov", "d,a"),
    (0xC5, "mov", "!a,a"),
    (0xC6, "mov", "(x),a"),
    (0xC7, "mov", "[d+x],a"),
    (0xD4, "mov", "d+x,a"),
    (0xD5, "mov", "!a+x,a"),
    (0xD6, "mov", "!a+y,a"),
    (0xD7, "mov", "[d]+y,a"),
    (0xE4, "mov", "a,d"),
    (0xE5, "mov", "a,!a"),
    (0xE6, "mov", "a,(x)"),
    (0xE7, "mov", "a,[d+x]"),
    (0xF4, "mov", "a,d+x"),
    (0xF5, "mov", "a,!a+x"),
    (0xF6, "mov", "a,!a+y"),
    (0xF7, "mov", "a,[d]+y"),
    (0xE8, "mov", "a,#i"),
    (0xAF, "mov", "(x)+,a"),
    (0xBF, "mov", "a,(x)+"),
    // MOV to and from X and Y, and between registers.
    (0xD8, "mov", "d,x"),
    (0xF8, "mov", "x,d"),
    (0xC9, "mov", "!a,x"),
    (0xD9, "mov", "d+y,x"),
    (0xE9, "mov", "x,!a"),
    (0xF9, "mov", "x,d+y"),
    (0xCD, "mov", "x,#i"),
    (0xCB, "mov", "d,y"),
    (0xDB, "mov", "d+x,y"),
    (0xEB, "mov", "y,d"),
    (0xFB, "mov", "y,d+x"),
    (0xCC, "mov", "!a,y"),
    (0xEC, "mov", "y,!a"),
    (0x8D, "mov", "y,#i"),
    (0x5D, "mov", "x,a"),
    (0x7D, "mov", "a,x"),
    (0x9D, "mov", "x,sp"),
    (0xBD, "mov", "sp,x"),
    (0xDD, "mov", "a,y"),
    (0xFD, "mov", "y,a"),
    (0x8F, "mov", "d,#i"),
    (0xFA, "mov", "d,d"),
    // Compares against X and Y.
    (0xC8, "cmp", "x,#i"),
    (0x1E, "cmp", "x,!a"),
    (0x3E, "cmp", "x,d"),
    (0xAD, "cmp", "y,#i"),
    (0x5E, "cmp", "y,!a"),
    (0x7E, "cmp", "y,d"),
    // Bits against the carry, and words.
    (0x0A, "or1", "c,m.b"),
    (0x2A, "or1", "c,/m.b"),
    (0x4A, "and1", "c,m.b"),
    (0x6A, "and1", "c,/m.b"),
    (0x8A, "eor1", "c,m.b"),
    (0xAA, "mov1", "c,m.b"),
    (0xCA, "mov1", "m.b,c"),
    (0xEA, "not1", "m.b"),
    (0x1A, "decw", "d"),
    (0x3A, "incw", "d"),
    (0x5A, "cmpw", "ya,d"),
    (0x7A, "addw", "ya,d"),
    (0x9A, "subw", "ya,d"),
    (0xBA, "movw", "ya,d"),
    (0xDA, "movw", "d,ya"),
    // Steps on the registers.
    (0xDC, "dec", "y"),
    (0xFC, "inc", "y"),
    (0x1D, "dec", "x"),
    (0x3D, "inc", "x"),
    // The stack.
    (0x0D, "push", "psw"),
    (0x2D, "push", "a"),
    (0x4D, "push", "x"),
    (0x6D, "push", "y"),
    (0x8E, "pop", "psw"),
    (0xAE, "pop", "a"),
    (0xCE, "pop", "x"),
    (0xEE, "pop", "y"),
    // The rest of columns D, E and F.
    (0xED, "notc", ""),
    (0x0E, "tset1", "!a"),
    (0x4E, "tclr1", "!a"),
    (0x2E, "cbne", "d,r"),
    (0xDE, "cbne", "d+x,r"),
    (0x6E, "dbnz", "d,r"),
    (0xFE, "dbnz", "y,r"),
    (0x9E, "div", "ya,x"),
    (0xBE, "das", "a"),
    (0xDF, "daa", "a"),
    (0xCF, "mul", "ya"),
    (0x0F, "brk", ""),
    (0x1F, "jmp", "[!a+x]"),
    (0x2F, "bra", "r"),
    (0x3F, "call", "!a"),
    (0x4F, "pcall", "u"),
    (0x5F, "jmp", "!a"),
    (0x6F, "ret", ""),
    (0x7F, "reti", ""),
    (0x9F, "xcn", "a"),
    (0xEF, "sleep", ""),
    (0xFF, "stop", ""),
];

/// The six two-operand operations, whose twelve forms each sit at the
/// same offsets from a base of `$00`, `$20`, ... `$A0`.
const GROUP: &[&str] = &["or", "and", "eor", "cmp", "adc", "sbc"];
const GROUP_FORMS: &[(u8, &str)] = &[
    (0x04, "a,d"),
    (0x05, "a,!a"),
    (0x06, "a,(x)"),
    (0x07, "a,[d+x]"),
    (0x08, "a,#i"),
    (0x09, "d,d"),
    (0x14, "a,d+x"),
    (0x15, "a,!a+x"),
    (0x16, "a,!a+y"),
    (0x17, "a,[d]+y"),
    (0x18, "d,#i"),
    (0x19, "(x),(y)"),
];

/// The six one-operand operations of columns B and C.
const STEPS: &[&str] = &["asl", "rol", "lsr", "ror", "dec", "inc"];
const STEP_FORMS: &[(u8, &str)] = &[(0x0B, "d"), (0x1B, "d+x"), (0x0C, "!a"), (0x1C, "a")];

/// One encoding: the opcode, and the operands' shape.
#[derive(Clone, Debug)]
pub(crate) struct Form {
    pub(crate) opcode: u8,
    pub(crate) mnemonic: String,
    pub(crate) operands: String,
}

/// All 256 encodings.
pub(crate) fn table() -> Vec<Form> {
    let mut out: Vec<Form> = TABLE
        .iter()
        .map(|(opcode, mnemonic, operands)| Form {
            opcode: *opcode,
            mnemonic: (*mnemonic).to_owned(),
            operands: (*operands).to_owned(),
        })
        .collect();
    let mut add = |opcode: u8, mnemonic: &str, operands: String| {
        out.push(Form {
            opcode,
            mnemonic: mnemonic.to_owned(),
            operands,
        });
    };
    for (row, name) in (0u8..).zip(GROUP) {
        for (offset, operands) in GROUP_FORMS {
            add(row * 0x20 + offset, name, (*operands).to_owned());
        }
    }
    for (row, name) in (0u8..).zip(STEPS) {
        for (offset, operands) in STEP_FORMS {
            add(row * 0x20 + offset, name, (*operands).to_owned());
        }
    }
    for n in 0..16u8 {
        add((n << 4) | 0x01, "tcall", format!("={n}"));
    }
    for b in 0..8u8 {
        add((b << 5) | 0x02, "set1", format!("d.={b}"));
        add((b << 5) | 0x12, "clr1", format!("d.={b}"));
        add((b << 5) | 0x03, "bbs", format!("d.={b},r"));
        add((b << 5) | 0x13, "bbc", format!("d.={b},r"));
    }
    out
}

/// An assembled program: its bytes by address, and its labels.
#[derive(Clone, Debug, Default)]
pub(crate) struct Image {
    pub(crate) bytes: BTreeMap<u16, u8>,
    pub(crate) labels: BTreeMap<String, u16>,
}

impl Image {
    /// The address of a label, which must exist.
    pub(crate) fn label(&self, name: &str) -> u16 {
        *self
            .labels
            .get(name)
            .unwrap_or_else(|| panic!("no label `{name}`"))
    }
}

/// What an operand's value becomes in the instruction.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Slot {
    /// One byte: an immediate, a direct-page offset, PCALL's byte.
    Byte,
    /// Two bytes, low first.
    Word,
    /// A displacement from the instruction's end.
    Rel,
    /// Thirteen bits of address under three of bit number.
    BitAddr(u8),
}

/// An operand as written, taken apart: its shape in the table's notation
/// and the values it contains.
struct Parsed {
    shape: String,
    values: Vec<(Slot, String)>,
}

fn is_value(text: &str) -> bool {
    !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}

/// Splits `value.bit`, where the bit is a single digit.
fn split_bit(text: &str) -> Option<(&str, u8)> {
    let (value, bit) = text.rsplit_once('.')?;
    let bit: u8 = bit.parse().ok()?;
    (bit < 8 && is_value(value)).then_some((value, bit))
}

/// One operand. `kind` says what a bare value means for this mnemonic.
fn parse_operand(mnemonic: &str, text: &str) -> Result<Parsed, String> {
    let one = |shape: &str, slot: Slot, value: &str| -> Result<Parsed, String> {
        if is_value(value) {
            Ok(Parsed {
                shape: shape.to_owned(),
                values: vec![(slot, value.to_owned())],
            })
        } else {
            Err(format!("`{value}` is not a number or a label"))
        }
    };
    let fixed = |shape: &str| {
        Ok(Parsed {
            shape: shape.to_owned(),
            values: Vec::new(),
        })
    };
    let bit13 = matches!(mnemonic, "or1" | "and1" | "eor1" | "mov1" | "not1");
    match text {
        "a" | "x" | "y" | "sp" | "psw" | "ya" | "c" | "(x)" | "(y)" | "(x)+" => {
            return fixed(text);
        }
        _ => {}
    }
    if let Some(value) = text.strip_prefix('#') {
        return one("#i", Slot::Byte, value);
    }
    if let Some(inner) = text.strip_prefix("[!").and_then(|t| t.strip_suffix("+x]")) {
        return one("[!a+x]", Slot::Word, inner);
    }
    if let Some(inner) = text.strip_prefix('[').and_then(|t| t.strip_suffix("+x]")) {
        return one("[d+x]", Slot::Byte, inner);
    }
    if let Some(inner) = text.strip_prefix('[').and_then(|t| t.strip_suffix("]+y")) {
        return one("[d]+y", Slot::Byte, inner);
    }
    if let Some(rest) = text.strip_prefix('!') {
        if let Some(value) = rest.strip_suffix("+x") {
            return one("!a+x", Slot::Word, value);
        }
        if let Some(value) = rest.strip_suffix("+y") {
            return one("!a+y", Slot::Word, value);
        }
        return one("!a", Slot::Word, rest);
    }
    if bit13 {
        let (shape, body) = match text.strip_prefix('/') {
            Some(body) => ("/m.b", body),
            None => ("m.b", text),
        };
        let (value, bit) = split_bit(body).ok_or(format!("`{text}` is not `address.bit`"))?;
        return one(shape, Slot::BitAddr(bit), value);
    }
    if let Some((value, bit)) = split_bit(text) {
        let mut parsed = one("d", Slot::Byte, value)?;
        parsed.shape = format!("d.={bit}");
        return Ok(parsed);
    }
    if let Some(value) = text.strip_suffix("+x") {
        return one("d+x", Slot::Byte, value);
    }
    if let Some(value) = text.strip_suffix("+y") {
        return one("d+y", Slot::Byte, value);
    }
    // A bare value: a direct-page byte, a branch target, or a small
    // number, which the table's entry decides. `?` stands for all three.
    one("?", Slot::Byte, text)
}

/// Whether a written shape fits a table shape, and with which slot a
/// bare value is to be read.
fn fits(written: &str, table: &str) -> Option<Option<Slot>> {
    if written == table {
        return Some(None);
    }
    if written != "?" {
        return None;
    }
    match table {
        "d" | "u" => Some(Some(Slot::Byte)),
        "r" => Some(Some(Slot::Rel)),
        _ => None,
    }
}

/// One statement, placed: where it is and what it needs resolved.
struct Placed {
    line: usize,
    at: u16,
    opcode: Option<u8>,
    values: Vec<(Slot, String)>,
    len: u16,
}

fn number(text: &str) -> Option<u32> {
    match text.strip_prefix('$') {
        Some(hex) => u32::from_str_radix(hex, 16).ok(),
        None => text.parse().ok(),
    }
}

/// Assembles a source text.
pub(crate) fn assemble(source: &str) -> Result<Image, String> {
    let forms = table();
    let mut image = Image::default();
    let mut placed = Vec::new();
    let mut at: u32 = 0;

    for (n, raw) in source.lines().enumerate() {
        let line = n + 1;
        let fail = move |why: String| format!("line {line}: {why}");
        let mut text = raw.split(';').next().unwrap_or("").trim().to_lowercase();
        if let Some((label, rest)) = text.split_once(':')
            && is_value(label.trim())
            && !label.contains('$')
        {
            let here = u16::try_from(at).map_err(|_| fail("past $FFFF".to_owned()))?;
            if image.labels.insert(label.trim().to_owned(), here).is_some() {
                return Err(fail(format!("`{}` is defined twice", label.trim())));
            }
            text = rest.trim().to_owned();
        }
        if text.is_empty() {
            continue;
        }
        let (mnemonic, rest) = text.split_once(char::is_whitespace).unwrap_or((&text, ""));
        let rest: String = rest.chars().filter(|c| !c.is_whitespace()).collect();
        let here = u16::try_from(at).map_err(|_| fail("past $FFFF".to_owned()))?;

        if mnemonic == ".org" {
            at = number(&rest).ok_or_else(|| fail(format!("`{rest}` is not an address")))?;
            continue;
        }
        if mnemonic == ".byte" || mnemonic == ".word" {
            let slot = if mnemonic == ".byte" {
                Slot::Byte
            } else {
                Slot::Word
            };
            let values: Vec<(Slot, String)> =
                rest.split(',').map(|v| (slot, v.to_owned())).collect();
            let each = if slot == Slot::Byte { 1 } else { 2 };
            let len = u16::try_from(values.len() * each).expect("short");
            placed.push(Placed {
                line,
                at: here,
                opcode: None,
                values,
                len,
            });
            at += u32::from(len);
            continue;
        }

        // An instruction: its operands, then the table entry they fit.
        let mut operands = Vec::new();
        if !rest.is_empty() {
            for part in rest.split(',') {
                operands.push(parse_operand(mnemonic, part).map_err(fail)?);
            }
        }
        let mut found = None;
        for form in forms.iter().filter(|f| f.mnemonic == mnemonic) {
            // TCALL's operand is part of the opcode.
            if mnemonic == "tcall" {
                if let [op] = operands.as_slice()
                    && let Some(n) = op.values.first().and_then(|(_, v)| number(v))
                    && form.operands == format!("={n}")
                {
                    found = Some((form, Vec::new()));
                }
                continue;
            }
            let shapes: Vec<&str> = if form.operands.is_empty() {
                Vec::new()
            } else {
                form.operands.split(',').collect()
            };
            if shapes.len() != operands.len() {
                continue;
            }
            let mut values = Vec::new();
            let mut ok = true;
            for (op, shape) in operands.iter().zip(&shapes) {
                match fits(&op.shape, shape) {
                    Some(bare) => {
                        for (slot, value) in &op.values {
                            values.push((bare.unwrap_or(*slot), value.clone()));
                        }
                    }
                    None => ok = false,
                }
            }
            if ok {
                // The two encodings that store their operands backwards.
                if form.operands == "d,#i" || form.operands == "d,d" {
                    values.reverse();
                }
                found = Some((form, values));
                break;
            }
        }
        let (form, values) =
            found.ok_or_else(|| fail(format!("`{text}` is not an SPC700 instruction")))?;
        let len = 1 + values
            .iter()
            .map(|(slot, _)| match slot {
                Slot::Byte | Slot::Rel => 1,
                Slot::Word | Slot::BitAddr(_) => 2,
            })
            .sum::<u16>();
        placed.push(Placed {
            line,
            at: here,
            opcode: Some(form.opcode),
            values,
            len,
        });
        at += u32::from(len);
    }

    for item in &placed {
        let fail = |why: String| format!("line {}: {why}", item.line);
        let mut out = Vec::new();
        if let Some(opcode) = item.opcode {
            out.push(opcode);
        }
        for (slot, text) in &item.values {
            let value = number(text)
                .or_else(|| image.labels.get(text).map(|a| u32::from(*a)))
                .ok_or_else(|| fail(format!("`{text}` is not a number or a known label")))?;
            match slot {
                Slot::Byte => out.push(
                    u8::try_from(value).map_err(|_| fail(format!("`{text}` is not a byte")))?,
                ),
                Slot::Word => {
                    let word = u16::try_from(value)
                        .map_err(|_| fail(format!("`{text}` is not sixteen bits")))?;
                    out.extend_from_slice(&word.to_le_bytes());
                }
                Slot::BitAddr(bit) => {
                    if value > 0x1FFF {
                        return Err(fail(format!("`{text}` is past thirteen bits")));
                    }
                    let word =
                        u16::try_from(value).expect("thirteen bits") | (u16::from(*bit) << 13);
                    out.extend_from_slice(&word.to_le_bytes());
                }
                Slot::Rel => {
                    // Relative to the end of the instruction, and a
                    // displacement is always its last byte.
                    let next = i64::from(item.at) + i64::from(item.len);
                    let delta = i8::try_from(i64::from(value) - next)
                        .map_err(|_| fail(format!("`{text}` is out of a branch's reach")))?;
                    out.push(delta.to_le_bytes()[0]);
                }
            }
        }
        for (i, byte) in out.iter().enumerate() {
            let addr = item
                .at
                .checked_add(u16::try_from(i).expect("short"))
                .ok_or_else(|| fail("past $FFFF".to_owned()))?;
            if image.bytes.insert(addr, *byte).is_some() {
                return Err(fail(format!("{addr:#06x} is assembled twice")));
            }
        }
    }
    Ok(image)
}
