//! What the `rv32i_serial` corpus exercises, counted from its traces, and
//! the list of what it must.
//!
//! `tests/ip_rv32i_serial.rs` compares every record of the corpus with
//! the model, but a comparison only says something about what the
//! programs do. This module reads the model's traces back — the core's
//! are the same text, record for record, or that test fails — and names
//! each thing a record exercises: its instruction, the trap it took and
//! why, the CSR form it used, operands at the corners where an RV32I
//! datapath goes wrong (shift amounts 0 and 31, x0 as a destination, a
//! source that is the destination, the comparison operands where signed
//! and unsigned order disagree), and every load and store width at every
//! byte offset. [`required`] is the list the corpus must hit.
//!
//! The instruction decoder here is a fourth statement of the formats,
//! from the base ISA's opcode map, shared with neither the generator, the
//! model nor the core.
//!
//! Alongside the counting, [`Coverage::add`] checks three rules from the
//! manuals and the core's README that need no model: a load or store
//! traps exactly when its address is not a multiple of its size, with
//! `mcause` 4 or 6 and `mtval` the address; a CSR instruction traps
//! exactly when the CSR is not one the README lists, or when it writes
//! one whose address says it is read only, with `mcause` 2 and `mtval`
//! the instruction; and every trap's `mepc` is its own pc. **What this
//! would catch** that the model comparison would not: a misreading of
//! those rules shared by the model and the core (the same author wrote
//! both). **What it would not**: anything about values — a record's
//! results are the model's, and only the comparison holds the core to
//! them.

#![allow(dead_code)]
#![allow(unreachable_pub)]

use std::collections::{BTreeMap, BTreeSet};

/// The CSRs `rv32i_serial` has (its README's table), each with whether a
/// write is legal by its address.
pub const CSRS: [u32; 15] = [
    0x300, 0x301, 0x304, 0x305, 0x310, 0x340, 0x341, 0x342, 0x343, 0x344, 0xF11, 0xF12, 0xF13,
    0xF14, 0xF15,
];

/// CSRs neither hart has, each of which the corpus must both read and
/// write (and see trap both times): those `GenRV32I` lists as absent,
/// and the ends of the ranges the implemented ones sit in. No counter is
/// here: the model's hart has them and the core does not, so they are
/// held to the README by `every_csr_address_traps_as_the_readme_says`
/// instead, without the model.
pub const ABSENT: [u32; 30] = [
    0x302, 0x303, 0x306, 0x180, 0x3A0, 0x3B0, 0x7A0, 0x7B0, 0x100, 0x105, 0x141, 0x000, 0xFFF,
    0xF10, 0xF16, 0xF17, 0x30F, 0x311, 0x345, 0x346, 0x30A, 0x34A, 0x34B, 0x747, 0x7C0, 0x800,
    0x3A1, 0x30C, 0x001, 0x003,
];

/// Whether an access to a CSR is an illegal instruction in this hart.
pub fn csr_illegal(addr: u32, writes: bool) -> bool {
    !CSRS.contains(&addr) || (writes && addr >> 10 == 3)
}

/// The instruction a word is, by the base ISA's opcode map and the
/// listings of RV32I, Zicsr, Zifencei and the machine-mode instructions;
/// `None` for every other word.
pub fn mnemonic(insn: u32) -> Option<&'static str> {
    let f3 = (insn >> 12) & 7;
    let f7 = insn >> 25;
    if insn & 3 != 3 {
        return None;
    }
    let pick = |table: [Option<&'static str>; 8]| table[f3 as usize];
    match (insn >> 2) & 0x1F {
        0x0D => Some("lui"),
        0x05 => Some("auipc"),
        0x1B => Some("jal"),
        0x19 => (f3 == 0).then_some("jalr"),
        0x18 => pick([
            Some("beq"),
            Some("bne"),
            None,
            None,
            Some("blt"),
            Some("bge"),
            Some("bltu"),
            Some("bgeu"),
        ]),
        0x00 => pick([
            Some("lb"),
            Some("lh"),
            Some("lw"),
            None,
            Some("lbu"),
            Some("lhu"),
            None,
            None,
        ]),
        0x08 => pick([
            Some("sb"),
            Some("sh"),
            Some("sw"),
            None,
            None,
            None,
            None,
            None,
        ]),
        0x04 => match f3 {
            1 => (f7 == 0).then_some("slli"),
            5 if f7 == 0 => Some("srli"),
            5 if f7 == 0x20 => Some("srai"),
            5 => None,
            _ => pick([
                Some("addi"),
                None,
                Some("slti"),
                Some("sltiu"),
                Some("xori"),
                None,
                Some("ori"),
                Some("andi"),
            ]),
        },
        0x0C => match (f7, f3) {
            (0, _) => pick([
                Some("add"),
                Some("sll"),
                Some("slt"),
                Some("sltu"),
                Some("xor"),
                Some("srl"),
                Some("or"),
                Some("and"),
            ]),
            (0x20, 0) => Some("sub"),
            (0x20, 5) => Some("sra"),
            _ => None,
        },
        0x03 => pick([
            Some("fence"),
            Some("fence.i"),
            None,
            None,
            None,
            None,
            None,
            None,
        ]),
        0x1C => match f3 {
            0 => match insn {
                0x0000_0073 => Some("ecall"),
                0x0010_0073 => Some("ebreak"),
                0x3020_0073 => Some("mret"),
                0x1050_0073 => Some("wfi"),
                _ => None,
            },
            4 => None,
            _ => pick([
                None,
                Some("csrrw"),
                Some("csrrs"),
                Some("csrrc"),
                None,
                Some("csrrwi"),
                Some("csrrsi"),
                Some("csrrci"),
            ]),
        },
        _ => None,
    }
}

/// Every instruction [`mnemonic`] knows.
pub const MNEMONICS: [&str; 49] = [
    "lui", "auipc", "jal", "jalr", "beq", "bne", "blt", "bge", "bltu", "bgeu", "lb", "lh", "lw",
    "lbu", "lhu", "sb", "sh", "sw", "addi", "slti", "sltiu", "xori", "ori", "andi", "slli", "srli",
    "srai", "add", "sub", "sll", "slt", "sltu", "xor", "srl", "sra", "or", "and", "fence",
    "fence.i", "ecall", "ebreak", "mret", "wfi", "csrrw", "csrrs", "csrrc", "csrrwi", "csrrsi",
    "csrrci",
];

/// One record of a trace in the text form `TraceText` writes.
#[derive(Clone, Debug, Default)]
pub struct Line {
    pub pc: u32,
    pub insn: u32,
    pub npc: u32,
    pub trap: bool,
    pub intr: bool,
    pub rs1v: Option<u32>,
    pub rs2v: Option<u32>,
    pub rd: u32,
    pub rdata: Option<u32>,
    /// `mstatus`, `mepc`, `mcause`, `mtval` after the record: carried
    /// from the last line that showed them.
    pub csrs: [u32; 4],
}

fn hex(text: &str) -> u32 {
    u32::from_str_radix(text, 16).unwrap_or_else(|_| panic!("not hexadecimal: {text}"))
}

/// Reads a trace's lines.
pub fn parse(trace: &str) -> Vec<Line> {
    let mut csrs = [0x1800, 0, 0, 0];
    let mut out = Vec::new();
    for text in trace.lines() {
        let mut fields = text.split(' ');
        let mut line = Line {
            pc: hex(fields.next().expect("a pc")),
            insn: hex(fields.next().expect("an instruction")),
            npc: hex(fields.next().expect("a next pc")),
            ..Line::default()
        };
        let flags = fields.next().expect("flags");
        line.trap = flags.contains('T');
        line.intr = flags.contains('I');
        for field in fields {
            let (tag, rest) = field.split_at(1);
            let value = |rest: &str| hex(rest.split_once('=').expect("a value").1);
            match tag {
                "a" => line.rs1v = Some(value(rest)),
                "b" => line.rs2v = Some(value(rest)),
                "d" => {
                    line.rd = rest
                        .split_once('=')
                        .expect("a value")
                        .0
                        .parse()
                        .expect("rd")
                }
                "r" => line.rdata = Some(value(rest)),
                "w" => {}
                "c" => {
                    for (slot, v) in csrs.iter_mut().zip(rest.split(',')) {
                        *slot = hex(v);
                    }
                }
                _ => panic!("a field {field} in {text}"),
            }
        }
        line.csrs = csrs;
        out.push(line);
    }
    out
}

/// What a corpus exercised: each item with the number of records that
/// hit it.
#[derive(Default)]
pub struct Coverage {
    pub hits: BTreeMap<String, u64>,
    /// Records that broke one of the rules [`Coverage::add`] checks.
    pub broken: Vec<String>,
}

fn sx12(v: u32) -> u32 {
    (((v & 0xFFF) << 20) as i32 >> 20) as u32
}

/// The comparison operands the corners are made of, by name.
pub const PAIRS: [(&str, u32, u32); 4] = [
    ("min,max", 0x8000_0000, 0x7FFF_FFFF),
    ("max,min", 0x7FFF_FFFF, 0x8000_0000),
    ("-1,0", 0xFFFF_FFFF, 0),
    ("0,-1", 0, 0xFFFF_FFFF),
];
pub const EDGES: [u32; 4] = [0x8000_0000, 0x7FFF_FFFF, 0xFFFF_FFFF, 0];

fn class(m: &str) -> &'static str {
    match m {
        "add" | "sub" | "sll" | "slt" | "sltu" | "xor" | "srl" | "sra" | "or" | "and" => "op",
        "addi" | "slti" | "sltiu" | "xori" | "ori" | "andi" | "slli" | "srli" | "srai" => "opi",
        "lui" => "lui",
        "auipc" => "auipc",
        "jal" => "jal",
        "jalr" => "jalr",
        "lb" | "lh" | "lw" | "lbu" | "lhu" => "load",
        "sb" | "sh" | "sw" => "store",
        "beq" | "bne" | "blt" | "bge" | "bltu" | "bgeu" => "branch",
        "csrrw" | "csrrs" | "csrrc" | "csrrwi" | "csrrsi" | "csrrci" => "csr",
        _ => "other",
    }
}

impl Coverage {
    fn hit(&mut self, item: String) {
        *self.hits.entry(item).or_insert(0) += 1;
    }

    /// Counts a program's records. `name` is for the reports of a broken
    /// rule.
    pub fn add(&mut self, name: &str, lines: &[Line]) {
        for (i, line) in lines.iter().enumerate() {
            let at = format!("{name} record {i} (pc {:x}, {:08x})", line.pc, line.insn);
            let insn = line.insn;
            let (rd, rs1, rs2) = ((insn >> 7) & 31, (insn >> 15) & 31, (insn >> 20) & 31);
            let m = mnemonic(insn);
            let mcause = line.csrs[2];
            // The first record of a handler that followed a record that
            // did not trap is an interrupt's.
            if line.intr && !lines[..i].last().is_some_and(|l| l.trap) {
                self.hit(format!("interrupt {mcause:#x}"));
                if mcause >> 31 != 1 {
                    self.broken
                        .push(format!("{at}: an interrupt with mcause {mcause:#x}"));
                }
            }
            if line.trap {
                self.hit(format!("trap {mcause}"));
                if line.csrs[1] != line.pc {
                    self.broken
                        .push(format!("{at}: mepc {:x} is not the pc", line.csrs[1]));
                }
                let why = match (mcause, m) {
                    (0, Some(m)) => m.to_owned(),
                    (2, Some(m)) if class(m) == "csr" => {
                        let addr = insn >> 20;
                        if CSRS.contains(&addr) {
                            "a read-only CSR written".to_owned()
                        } else {
                            "an absent CSR".to_owned()
                        }
                    }
                    (2, None) => match (insn >> 2) & 0x1F {
                        _ if insn & 3 != 3 => "a 16-bit encoding".to_owned(),
                        0x1C => "a reserved SYSTEM encoding".to_owned(),
                        0x0C if insn >> 25 == 1 => "an M-extension instruction".to_owned(),
                        0x00 | 0x08 | 0x04 | 0x0C | 0x18 | 0x19 | 0x03 => {
                            "a reserved encoding of an RV32I opcode".to_owned()
                        }
                        _ => "an opcode RV32I does not have".to_owned(),
                    },
                    _ => String::new(),
                };
                if !why.is_empty() {
                    self.hit(format!("trap {mcause} by {why}"));
                }
            } else if let Some(m) = m {
                self.hit(format!("retired {m}"));
            } else {
                self.broken
                    .push(format!("{at}: retired, but not an instruction"));
            }
            let Some(m) = m else { continue };
            let cls = class(m);
            let retired = !line.trap;
            let a = line.rs1v.unwrap_or(0);
            let b = line.rs2v.unwrap_or(0);

            // x0 as the destination, a source that is the destination,
            // and two sources that are one register.
            if retired
                && rd == 0
                && ["op", "opi", "lui", "auipc", "jal", "jalr", "load", "csr"].contains(&cls)
            {
                self.hit(format!("rd = x0, {cls}"));
            }
            // The immediate forms of the CSR instructions have no rs1.
            let rs1_is_reg = !(cls == "csr" && m.ends_with('i'));
            if retired
                && rd != 0
                && rd == rs1
                && rs1_is_reg
                && ["op", "opi", "load", "jalr", "csr"].contains(&cls)
            {
                self.hit(format!("rs1 = rd, {cls}"));
            }
            if retired && rs1 != 0 && rs1 == rs2 && ["op", "branch", "store"].contains(&cls) {
                self.hit(format!("rs1 = rs2, {cls}"));
            }

            // Shift amounts.
            match m {
                "slli" | "srli" | "srai" if retired => {
                    if rs2 == 0 || rs2 == 31 {
                        self.hit(format!("{m} by {rs2}"));
                    }
                }
                "sll" | "srl" | "sra" if retired => {
                    if b & 31 == 0 || b & 31 == 31 {
                        self.hit(format!("{m} by {}", b & 31));
                    }
                    if b > 31 {
                        self.hit(format!("{m} by an amount with bits above 4"));
                    }
                }
                _ => {}
            }

            // Comparisons.
            if ["slt", "sltu", "blt", "bge", "bltu", "bgeu"].contains(&m) && retired {
                for (pair, x, y) in PAIRS {
                    if (a, b) == (x, y) {
                        self.hit(format!("{m} ({pair})"));
                    }
                }
                if rs1 == rs2 || a == b {
                    self.hit(format!("{m} (equal)"));
                }
            }
            if cls == "branch" && retired {
                let taken = line.npc != line.pc.wrapping_add(4);
                self.hit(format!("{m} {}", if taken { "taken" } else { "not taken" }));
            }
            if (m == "slti" || m == "sltiu") && retired {
                if EDGES.contains(&a) {
                    self.hit(format!("{m} ({a:#x}, imm)"));
                }
                if sx12(insn >> 20) == 0xFFFF_FFFF {
                    self.hit(format!("{m} (x, -1)"));
                }
            }

            // Loads and stores at every offset, and the rule that they
            // trap when misaligned and only then.
            if cls == "load" || cls == "store" {
                let imm = if cls == "load" {
                    sx12(insn >> 20)
                } else {
                    sx12(((insn >> 25) << 5) | ((insn >> 7) & 31))
                };
                let addr = a.wrapping_add(imm);
                let size = match m {
                    "lb" | "lbu" | "sb" => 1,
                    "lh" | "lhu" | "sh" => 2,
                    _ => 4,
                };
                let off = addr & 3;
                self.hit(format!("{m} at offset {off}"));
                let misaligned = addr % size != 0;
                let cause = if cls == "load" { 4 } else { 6 };
                if misaligned != line.trap
                    || (misaligned && (mcause != cause || line.csrs[3] != addr))
                {
                    self.broken.push(format!(
                        "{at}: {m} at {addr:#x}: trap {} with mcause {mcause} mtval {:#x}",
                        line.trap, line.csrs[3]
                    ));
                }
                if retired && size < 4 && cls == "load" {
                    let word = line.rdata.unwrap_or(0);
                    let top = (word >> (8 * off + 8 * size - 1)) & 1;
                    let sign = if top == 1 { "negative" } else { "positive" };
                    self.hit(format!("{m} at offset {off}, {sign}"));
                }
            }

            // CSRs: every form on every register, and the rule that says
            // which accesses trap.
            if cls == "csr" {
                let addr = insn >> 20;
                let writes = m == "csrrw" || m == "csrrwi" || rs1 != 0;
                let illegal = csr_illegal(addr, writes);
                if illegal != line.trap || (illegal && (mcause != 2 || line.csrs[3] != insn)) {
                    self.broken.push(format!(
                        "{at}: {m} of {addr:#x}: trap {} with mcause {mcause}",
                        line.trap
                    ));
                }
                if CSRS.contains(&addr) {
                    let rd0 = if rd == 0 { "rd = x0" } else { "rd != x0" };
                    let src0 = match (m.ends_with('i'), rs1 == 0) {
                        (true, true) => "imm = 0",
                        (true, false) => "imm != 0",
                        (false, true) => "rs1 = x0",
                        (false, false) => "rs1 != x0",
                    };
                    self.hit(format!("{m} {addr:#x}, {rd0}, {src0}"));
                } else {
                    let how = if writes { "written" } else { "read" };
                    self.hit(format!("absent CSR {addr:#x} {how}"));
                }
            }
        }
    }

    /// The items of [`required`] no record hit.
    pub fn missing(&self) -> Vec<String> {
        required()
            .into_iter()
            .filter(|item| !self.hits.contains_key(item))
            .collect()
    }
}

/// The list the corpus must hit, every item at least once.
pub fn required() -> Vec<String> {
    let mut out = BTreeSet::new();
    for m in MNEMONICS {
        if m != "ecall" && m != "ebreak" {
            out.insert(format!("retired {m}"));
        }
    }
    // Every cause the core can produce, each exception by each of its
    // sources.
    for cause in [0, 2, 3, 4, 6, 11] {
        out.insert(format!("trap {cause}"));
    }
    for m in ["jal", "jalr", "beq", "bne", "blt", "bge", "bltu", "bgeu"] {
        out.insert(format!("trap 0 by {m}"));
    }
    for why in [
        "a read-only CSR written",
        "an absent CSR",
        "a reserved SYSTEM encoding",
        "an M-extension instruction",
        "a reserved encoding of an RV32I opcode",
        "an opcode RV32I does not have",
    ] {
        out.insert(format!("trap 2 by {why}"));
    }
    for code in [3u32, 7, 11] {
        out.insert(format!("interrupt {:#x}", 0x8000_0000 | code));
    }
    for cls in ["op", "opi", "lui", "auipc", "jal", "jalr", "load", "csr"] {
        out.insert(format!("rd = x0, {cls}"));
    }
    for cls in ["op", "opi", "load", "jalr", "csr"] {
        out.insert(format!("rs1 = rd, {cls}"));
    }
    for cls in ["op", "branch", "store"] {
        out.insert(format!("rs1 = rs2, {cls}"));
    }
    for m in ["slli", "srli", "srai", "sll", "srl", "sra"] {
        out.insert(format!("{m} by 0"));
        out.insert(format!("{m} by 31"));
    }
    for m in ["sll", "srl", "sra"] {
        out.insert(format!("{m} by an amount with bits above 4"));
    }
    for m in ["slt", "sltu", "blt", "bge", "bltu", "bgeu"] {
        for (pair, _, _) in PAIRS {
            out.insert(format!("{m} ({pair})"));
        }
        out.insert(format!("{m} (equal)"));
    }
    for m in ["beq", "bne", "blt", "bge", "bltu", "bgeu"] {
        out.insert(format!("{m} taken"));
        out.insert(format!("{m} not taken"));
    }
    for m in ["slti", "sltiu"] {
        for edge in EDGES {
            out.insert(format!("{m} ({edge:#x}, imm)"));
        }
        out.insert(format!("{m} (x, -1)"));
    }
    for m in ["lb", "lbu", "lh", "lhu", "lw", "sb", "sh", "sw"] {
        for off in 0..4 {
            out.insert(format!("{m} at offset {off}"));
        }
    }
    for (m, offsets) in [
        ("lb", [0, 1, 2, 3].as_slice()),
        ("lbu", &[0, 1, 2, 3]),
        ("lh", &[0, 2]),
        ("lhu", &[0, 2]),
    ] {
        for off in offsets {
            out.insert(format!("{m} at offset {off}, negative"));
            out.insert(format!("{m} at offset {off}, positive"));
        }
    }
    for addr in CSRS {
        for m in ["csrrw", "csrrs", "csrrc", "csrrwi", "csrrsi", "csrrci"] {
            for rd0 in ["rd = x0", "rd != x0"] {
                let srcs = if m.ends_with('i') {
                    ["imm = 0", "imm != 0"]
                } else {
                    ["rs1 = x0", "rs1 != x0"]
                };
                for src0 in srcs {
                    out.insert(format!("{m} {addr:#x}, {rd0}, {src0}"));
                }
            }
        }
    }
    for addr in ABSENT {
        out.insert(format!("absent CSR {addr:#x} read"));
        out.insert(format!("absent CSR {addr:#x} written"));
    }
    out.into_iter().collect()
}
