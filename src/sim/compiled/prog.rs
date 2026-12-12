//! The compiled program: a flat list of operations over a register file.
//!
//! Lowering produces a [`Program`]. It has two op lists and no control
//! flow at all:
//!
//! * `comb` is the combinational region, in topological order. Running it
//!   from the current register values and the current inputs settles every
//!   combinational net exactly once — no event queue, no fixed-point loop,
//!   because the order was computed at compile time.
//! * `seq` is what happens at a clock edge: the next value of every
//!   register, every memory write and every surviving side effect
//!   (`$display`, an immediate assertion, `$finish`). It only *computes*;
//!   nothing it produces is visible until the commit. It is cut into
//!   [`Domain`]s, one per set of clock edges a process or cell runs on,
//!   and an edge runs only the domains it fires; the side effects of
//!   combinational processes come first and run at every edge.
//! * `late` is the asynchronous resets: run after `comb`, each one finds
//!   out whether its reset has become active since it last looked and, if
//!   so, forces its registers to their reset values. When that changes a
//!   register, `comb` runs again (see [`Op::ResetEdge`]).
//!
//! The register file is one `Vec<u64>`. Every value — a constant, a net, a
//! temporary, a register's current and next state — owns a fixed, disjoint
//! run of words in it, described by a [`Slot`]. Because the slots are
//! disjoint and each op writes its own, the program is in static single
//! assignment form, which is what makes constant folding and common
//! subexpression elimination during lowering sound.
//!
//! State is laid out so the commit is one `copy_within`: the current values
//! of every register occupy `[state_cur, state_cur + state_len)` and their
//! next values `[state_next, state_next + state_len)`, element for element.
//! The registers of one domain are contiguous in both blocks, so an edge
//! that fires only some domains commits one `copy_within` for each.

use std::ops::Range;

use crate::ir::{BinaryOp, Polarity, ReportSeverity, Span, UnaryOp};
use crate::sim::elab::InstId;

use super::words;

/// Where a value lives in the register file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Slot {
    /// Index of the first word.
    pub(crate) off: u32,
    /// Number of words.
    pub(crate) words: u32,
    /// Number of significant bits; the rest of the top word is zero.
    pub(crate) width: u32,
    /// Whether the value is signed, which decides extension and ordering.
    pub(crate) signed: bool,
}

impl Slot {
    /// The word range the slot occupies.
    pub(crate) fn range(self) -> std::ops::Range<usize> {
        let off = self.off as usize;
        off..off + self.words as usize
    }

    /// True for the common case of a value that fits one machine word.
    pub(crate) fn narrow(self) -> bool {
        self.words == 1
    }
}

/// One argument of a surviving `$display` or assertion message.
#[derive(Clone, Debug)]
pub(crate) enum MsgArg {
    /// A string literal from the source.
    Str(String),
    /// A value read out of the register file.
    Val(Slot),
}

/// A formatted side effect: `$display`, `$write` or an assertion message.
#[derive(Clone, Debug)]
pub(crate) struct Message {
    /// The instance the text is formatted in (`%m`, `$time` scaling).
    pub(crate) inst: InstId,
    /// The arguments, in call order.
    pub(crate) args: Vec<MsgArg>,
    /// The radix a bare value prints in (`'d'`, `'b'`, `'o'`, `'h'`).
    pub(crate) radix: char,
    /// True to append a newline (`$display` rather than `$write`).
    pub(crate) newline: bool,
    /// For a report, the word its line starts with (`Error`, `Info`);
    /// `None` for `$display` and `$write`.
    pub(crate) label: Option<&'static str>,
}

/// The bits of a memory element an [`Op::MemWrite`] reaches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MemBits {
    /// The whole element.
    Whole,
    /// Bit `k` of the data to bit `offset + k`, as
    /// [`Lvalue::MemPart`](crate::ir::Lvalue::MemPart) has it: the offset
    /// is read when the write is queued, signed when its slot is, and what
    /// falls outside the element is dropped.
    Part {
        /// The element bit the data's bit 0 goes to.
        offset: Slot,
        /// The number of bits written.
        width: u32,
    },
    /// The bits set in this slot, as wide as the element: a write port
    /// cell with an enable per bit.
    Mask(Slot),
}

/// One operation of the compiled program.
///
/// Every variant names its destination slot first; sources never overlap
/// it.
#[derive(Clone, Debug)]
pub(crate) enum Op {
    /// `dst = a`, truncated or extended to `dst`'s width.
    Resize {
        /// Destination.
        dst: Slot,
        /// Source.
        a: Slot,
    },
    /// `dst = op a`.
    Unary {
        /// The operator.
        op: UnaryOp,
        /// Destination.
        dst: Slot,
        /// Operand.
        a: Slot,
    },
    /// `dst = a op b`, with `a` and `b` already sized by the lowerer.
    Binary {
        /// The operator.
        op: BinaryOp,
        /// Destination.
        dst: Slot,
        /// Left operand.
        a: Slot,
        /// Right operand.
        b: Slot,
    },
    /// `dst = s ? b : a`, the IR's `Mux` cell and `Ternary` expression.
    Mux {
        /// Destination.
        dst: Slot,
        /// Select; non-zero picks `b`.
        s: Slot,
        /// Value for a zero select.
        a: Slot,
        /// Value for a non-zero select.
        b: Slot,
    },
    /// One-hot multiplexer: bit `i` of `s` selects slice `i` of `b`, a zero
    /// select picks `a`.
    Pmux {
        /// Destination.
        dst: Slot,
        /// One-hot select.
        s: Slot,
        /// Default.
        a: Slot,
        /// The concatenated candidates.
        b: Slot,
    },
    /// `dst` = bit `a` of a truth table.
    Lut {
        /// Destination, one bit.
        dst: Slot,
        /// The index.
        a: Slot,
        /// Index into [`Program::luts`].
        init: u32,
    },
    /// `dst` = the parts concatenated, the first most significant.
    Concat {
        /// Destination.
        dst: Slot,
        /// The parts.
        parts: Box<[Slot]>,
    },
    /// `dst` = `count` copies of `a`.
    Replicate {
        /// Destination.
        dst: Slot,
        /// The repeated value.
        a: Slot,
        /// Number of copies.
        count: u32,
    },
    /// `dst` = `dst.width` bits of `a` starting at bit `lo`.
    Extract {
        /// Destination.
        dst: Slot,
        /// Source.
        a: Slot,
        /// Starting bit, which may lie outside `a`.
        lo: i64,
    },
    /// `dst` = `dst.width` bits of `a` at a computed bit offset
    /// (`a[off +: w]` and `a[off -: w]`).
    DynExtract {
        /// Destination.
        dst: Slot,
        /// Source.
        a: Slot,
        /// The offset in bits.
        off: Slot,
        /// False when the slice extends downwards (`-:`).
        up: bool,
    },
    /// `dst` = element `index` of `a`; an index outside `count` reads
    /// zero.
    DynIndex {
        /// Destination.
        dst: Slot,
        /// Source.
        a: Slot,
        /// The element index.
        index: Slot,
        /// Bits per element.
        elem: u32,
        /// Number of elements.
        count: u64,
    },
    /// `dst` = `base` with bits `[lo, lo + part.width)` replaced.
    Insert {
        /// Destination.
        dst: Slot,
        /// The value written around.
        base: Slot,
        /// The replacement.
        part: Slot,
        /// Where the replacement starts.
        lo: i64,
    },
    /// `dst` = `base` with element `index` replaced.
    DynInsert {
        /// Destination.
        dst: Slot,
        /// The value written around.
        base: Slot,
        /// The replacement.
        part: Slot,
        /// The element index.
        index: Slot,
        /// Bits per element.
        elem: u32,
        /// Number of elements; an index at or past it writes nothing.
        count: u64,
    },
    /// `dst` = memory element `addr`; out of range reads zero.
    MemRead {
        /// Destination.
        dst: Slot,
        /// Index into [`super::engine::State::mems`].
        mem: u32,
        /// The element address.
        addr: Slot,
    },
    /// Queues a memory write for the commit.
    MemWrite {
        /// Index into [`super::engine::State::mems`].
        mem: u32,
        /// The element address.
        addr: Slot,
        /// The value.
        data: Slot,
        /// Write enable; `None` writes unconditionally.
        en: Option<Slot>,
        /// Which bits of the element the write reaches.
        bits: MemBits,
    },
    /// Appends formatted text to the output.
    Display {
        /// Guard; the op runs when it is non-zero or absent.
        guard: Option<Slot>,
        /// Index into [`Program::messages`].
        msg: u32,
    },
    /// Reports when `cond` is zero.
    Assert {
        /// Guard; the op runs when it is non-zero or absent.
        guard: Option<Slot>,
        /// The condition that must hold.
        cond: Slot,
        /// Index into [`Program::messages`].
        msg: u32,
        /// How serious a failure is.
        severity: ReportSeverity,
        /// Where the assertion is written.
        span: Span,
    },
    /// Ends the run (`$finish`).
    Finish {
        /// Guard; the op runs when it is non-zero or absent.
        guard: Option<Slot>,
    },
    /// Pauses the run (`$stop`).
    Stop {
        /// Guard; the op runs when it is non-zero or absent.
        guard: Option<Slot>,
    },
    /// The edge detector of one asynchronous reset: `fire` = `active` is
    /// non-zero and `prev` is zero, then `prev` = `active`.
    ///
    /// The event simulator runs a process like `always @(posedge clk or
    /// negedge rst_n)` when `rst_n` *falls*, not while it is low, so a
    /// reset forces its registers once, when it becomes active, and then
    /// leaves them alone until the next clock edge: `prev` is what the
    /// condition was at the last settle, and this is the only op besides
    /// [`Op::Force`] that writes a slot it also reads.
    ResetEdge {
        /// One bit: the reset became active since the last settle.
        fire: Slot,
        /// One bit: the reset is active now.
        active: Slot,
        /// One bit: the reset was active at the last settle.
        prev: Slot,
    },
    /// `dst = value` when `fire` is non-zero: a register forced to its
    /// reset value. `dst` is the register's current-state slot.
    Force {
        /// The register's current-state slot.
        dst: Slot,
        /// The [`Op::ResetEdge`] result that decides.
        fire: Slot,
        /// The reset value, sized to `dst`.
        value: Slot,
    },
}

/// A memory of the compiled design, elements packed word-aligned.
#[derive(Clone, Debug)]
pub(crate) struct MemLayout {
    /// Words per element.
    pub(crate) elem_words: usize,
    /// Bits per element.
    pub(crate) elem_width: u32,
    /// Whether elements are signed.
    pub(crate) signed: bool,
    /// Number of elements.
    pub(crate) len: usize,
    /// The initial contents, `len * elem_words` words.
    pub(crate) init: Vec<u64>,
}

/// One clock domain: the clocked processes and cells that run on the same
/// set of clock edges, their part of `seq` and their registers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Domain {
    /// Its operations, a range of [`Program::seq`].
    pub(crate) ops: Range<usize>,
    /// Its registers, as words counted from the start of either state
    /// block.
    pub(crate) state: Range<usize>,
    /// What fires it, any one being enough: a clock, as an index into
    /// [`Program::clocks`], and the edge of it.
    pub(crate) triggers: Vec<(usize, Polarity)>,
}

/// The straight-line program a compiled run executes.
#[derive(Clone, Debug)]
pub(crate) struct Program {
    /// The combinational region, in topological order.
    pub(crate) comb: Vec<Op>,
    /// The clock edges: next-state computation and side effects. The
    /// first [`Program::seq_common`] ops run at every edge; the rest
    /// belong to the [`Program::domains`].
    pub(crate) seq: Vec<Op>,
    /// How many ops at the head of `seq` run at every edge: the side
    /// effects of combinational processes.
    pub(crate) seq_common: usize,
    /// The clock domains, in the order their ops follow in `seq`.
    pub(crate) domains: Vec<Domain>,
    /// Where each clock net's settled value is; bit 0 is what an edge is
    /// taken on, as in the event simulator.
    pub(crate) clocks: Vec<Slot>,
    /// The asynchronous resets, run after `comb`; see [`Op::ResetEdge`].
    pub(crate) late: Vec<Op>,
    /// The number of [`Op::ResetEdge`]s in `late`, which bounds how many
    /// times one settle can usefully run `comb` again.
    pub(crate) resets: usize,
    /// How many ops at the head of `late` compute the reset conditions
    /// and their edges; the values and the forces follow.
    pub(crate) late_conds: usize,
    /// Where the forces begin in `late`: every value is computed before
    /// any force lands.
    pub(crate) late_forces: usize,
    /// True when some clock comes out of the design's own state, so that
    /// one edge's commit can make another clock's edge in the same time
    /// slot and an edge runs in rounds until no clock changes.
    pub(crate) rounds: bool,
    /// The register file at reset: constants and initial state.
    pub(crate) init: Vec<u64>,
    /// First word of the current-state block.
    pub(crate) state_cur: usize,
    /// First word of the next-state block.
    pub(crate) state_next: usize,
    /// Length of each state block in words.
    pub(crate) state_len: usize,
    /// Memories, in the order of the flattened design.
    pub(crate) mems: Vec<MemLayout>,
    /// Truth tables referenced by [`Op::Lut`].
    pub(crate) luts: Vec<Vec<u64>>,
    /// Message templates referenced by [`Op::Display`] and [`Op::Assert`].
    pub(crate) messages: Vec<Message>,
    /// The widest value in words, which sizes the engine's scratch buffers.
    pub(crate) widest: usize,
}

/// A count of what a compiled program contains, for reports and tests.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProgramStats {
    /// Operations in the combinational region.
    pub comb_ops: usize,
    /// Operations run at the clock edge.
    pub seq_ops: usize,
    /// Operations of the asynchronous resets, run after the
    /// combinational region.
    pub reset_ops: usize,
    /// State elements (registers and registered memory reads).
    pub registers: usize,
    /// Bits of state.
    pub state_bits: u32,
    /// Machine words in the register file.
    pub words: usize,
    /// Memories.
    pub memories: usize,
}

impl std::fmt::Display for ProgramStats {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} comb ops, {} edge ops, {} reset ops, {} registers ({} bits), {} memories, {} words",
            self.comb_ops,
            self.seq_ops,
            self.reset_ops,
            self.registers,
            self.state_bits,
            self.memories,
            self.words
        )
    }
}

/// Packs a [`crate::logic::Logic`] constant into two-state words, with
/// every unknown bit read as zero.
pub(crate) fn known_words(value: &crate::logic::Logic) -> Vec<u64> {
    let mut out: Vec<u64> = value
        .value_words()
        .iter()
        .zip(value.unknown_words())
        .map(|(v, u)| v & !u)
        .collect();
    words::mask_top(&mut out, value.width());
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::logic::Logic;

    #[test]
    fn slots_describe_word_ranges() {
        let s = Slot {
            off: 3,
            words: 2,
            width: 100,
            signed: true,
        };
        assert_eq!(s.range(), 3..5);
        assert!(!s.narrow());
        assert!(
            Slot {
                off: 0,
                words: 1,
                width: 8,
                signed: false
            }
            .narrow()
        );
    }

    #[test]
    fn constants_drop_unknown_bits() {
        assert_eq!(
            known_words(&Logic::parse_verilog("8'b1x1z0101").unwrap()),
            [0b1010_0101]
        );
        assert_eq!(known_words(&Logic::zero(0)), Vec::<u64>::new());
    }

    #[test]
    fn stats_render() {
        let s = ProgramStats {
            comb_ops: 4,
            seq_ops: 2,
            reset_ops: 3,
            registers: 1,
            state_bits: 8,
            words: 12,
            memories: 0,
        };
        assert_eq!(
            s.to_string(),
            "4 comb ops, 2 edge ops, 3 reset ops, 1 registers (8 bits), 0 memories, 12 words"
        );
    }
}
