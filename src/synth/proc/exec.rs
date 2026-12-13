//! Symbolic execution of a process body.
//!
//! [`Exec`] walks the statements of one process and builds, for every net
//! the process assigns, a *symbolic value*: a tree of [`SNode`]s whose
//! leaves are expressions or [`SNode::Hold`] ("not assigned on this path,
//! keeps its previous value"), and whose inner nodes are the `if` / `case`
//! decisions the assignment sits under. Blocking assignments update the
//! value seen by later reads in the same process (SSA-style substitution
//! through [`Exec::subst`]); non-blocking ones only feed the final value.
//!
//! Constant conditions select a branch statically, loops with constant
//! bounds are unrolled, and memory reads combine the stored word with
//! the process's earlier blocking writes. The driver in the parent module
//! turns the finished trees into flip-flops, latches or assigns through
//! [`Exec::extract`], which splits a tree into an enable condition and a
//! data value.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::diag::{Diagnostic, Diagnostics};
use crate::ir::memfile::{self, FileProvider};
use crate::ir::{
    AssignKind, BinaryOp, Block, CaseKind, CaseQualifier, CellId, CellKind, Const, ExprId,
    ExprKind, Lvalue, MemFileOp, MemoryId, Module, NetId, Stmt, StmtKind, Type, UnaryOp,
    expr::operands,
};
use crate::source::Span;
use crate::synth::PassStats;
use crate::synth::eval::{Env, NoEnv, eval};
use crate::synth::opt::const_fold::simplify;
use crate::synth::opt::replace_operands;
use crate::synth::util::{
    add_cell, add_wire, coerce, const_bit, mk, mk_and, mk_binary, mk_bit, mk_blend, mk_concat,
    mk_const, mk_mux, mk_net, mk_not, mk_or, mk_or_tree, mk_resize, mk_slice, mk_unary, mk_undef,
    same_expr,
};

/// Index of a node in the symbolic-value arena.
pub(super) type SId = usize;

/// The id of the shared [`SNode::Hold`] node.
pub(super) const HOLD: SId = 0;

/// One node of a symbolic value.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum SNode {
    /// Not assigned on this path: the net keeps its previous value.
    Hold,
    /// An expression (already substituted).
    Expr(ExprId),
    /// The value of an `if`.
    Mux {
        /// Single-bit condition.
        cond: ExprId,
        /// Value when the condition holds.
        then_: SId,
        /// Value otherwise.
        else_: SId,
    },
    /// The value of a `case`.
    Case {
        /// One match expression per arm, in source order.
        matches: Vec<ExprId>,
        /// One value per arm.
        arms: Vec<SId>,
        /// The value when no arm matches.
        default: SId,
        /// True when the arms are provably mutually exclusive (a `pmux`
        /// is safe); false means priority order must be kept.
        parallel: bool,
    },
}

/// How the process is interpreted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    /// Combinational: reads of a net not yet assigned see the driven value.
    Comb,
    /// Clocked: non-blocking reads see the register's current value.
    Seq,
    /// `initial`: everything must fold to constants.
    Initial,
}

/// A memory write collected from the body, with its path condition folded
/// into `en`.
#[derive(Clone, Debug)]
pub(super) struct MemWrite {
    /// The memory.
    pub mem: MemoryId,
    /// Element address.
    pub addr: ExprId,
    /// Data written.
    pub data: ExprId,
    /// The enable: one bit, or one per bit of the element for a write
    /// of part of it ([`Lvalue::MemPart`]).
    pub en: ExprId,
    /// Where the write was.
    pub span: Span,
    /// The outermost condition the write is under, and how many conditions
    /// it is under: what tells a write in a process's asynchronous reset
    /// branch (`if (!rst_n) mem[0] <= 0;`) from one in its clocked body.
    pub head: Option<ExprId>,
    /// How many conditions the write is under, `head` the outermost.
    pub depth: usize,
}

/// Control flow out of a block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Flow {
    /// Fell off the end.
    Next,
    /// `break` reached.
    Break,
    /// `continue` reached.
    Continue,
}

/// The enable side of an extracted value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum En {
    /// Assigned on every path.
    Always,
    /// Assigned on no path.
    Never,
    /// Assigned when the expression is 1.
    Cond(ExprId),
}

/// Lowering failed; diagnostics were already reported.
#[derive(Debug)]
pub(super) struct Failed;

/// The symbolic executor for one process.
pub(super) struct Exec<'a> {
    /// The module being rewritten.
    pub m: &'a mut Module,
    /// Where problems go.
    pub diags: &'a mut Diagnostics,
    /// The interpretation mode.
    pub mode: Mode,
    /// Loop unrolling cap.
    pub max_unroll: u32,
    /// Where `$readmemh` / `$readmemb` files come from; `None` when the
    /// caller gave synthesis no files.
    pub files: Option<&'a dyn FileProvider>,
    /// Span of the process, for objects without a better one.
    pub span: Span,
    nodes: Vec<SNode>,
    node_ids: HashMap<SNode, SId>,
    /// Current value of every net assigned with `=`.
    pub blocking: BTreeMap<NetId, SId>,
    /// Next value of every net assigned with `<=`.
    pub nba: BTreeMap<NetId, SId>,
    /// Nets whose previous value was read on some path (only meaningful
    /// for blocking assignments in combinational processes).
    pub read_unassigned: BTreeSet<NetId>,
    /// Blocking writes in statement order while executing. The deferred
    /// writes follow them once the body is complete.
    pub mem_writes: Vec<MemWrite>,
    /// Non-blocking writes, invisible to reads inside the process.
    pub mem_nba: Vec<MemWrite>,
    /// Read-port cells created for `MemRead` expressions, by data net.
    pub rd_ports: BTreeMap<NetId, CellId>,
    /// Cells created while executing (for rollback on failure).
    pub created_cells: Vec<CellId>,
    /// Formal properties reached so far, when lowering is enabled.
    pub assertions: Option<&'a mut Vec<(ExprId, Span)>>,
    /// Simulation-only statements dropped, as `(span, what)`.
    pub dropped: Vec<(Span, &'static str)>,
    /// Counters.
    pub stats: PassStats,
    path: Vec<ExprId>,
    subst_memo: HashMap<ExprId, ExprId>,
    lowered: HashMap<(SId, NetId), ExprId>,
    extracted: HashMap<(SId, NetId), (En, Option<SId>)>,
    has_hold: HashMap<SId, bool>,
    /// Nets assigned by this process, with the span of the first
    /// assignment (for diagnostics).
    pub assigned_spans: BTreeMap<NetId, Span>,
}

/// Resolves nets through the executor's blocking values for constant
/// evaluation.
///
/// It resolves **one level only**. The expression [`Exec::try_const`] is
/// given is unsubstituted, so a net in it means the net's current blocking
/// value. But that value was substituted when it was assigned, so a net
/// *inside* it means the net as it was on entry to the process (or as it
/// was when the value was built) — never its current blocking value. That
/// is what [`SNode::Hold`] lowers to: `live[0] = x[0];` leaves `live` the
/// value `{live[1], x[0]}`, whose `live` is the vector before the
/// process, and `cnt = cnt + 1;` leaves `cnt + 1` reading the register.
/// Resolving those inner nets through the blocking map again read the
/// value inside itself, without end: synthesis recursed until the stack
/// overflowed on a counter tested after its increment
/// (`cnt = cnt + 1; if (cnt == 3) ...`), and on a vector written one bit
/// at a time and tested in an `if` before its last bit was written. Where
/// it did not recurse it could fold to the wrong constant: after
/// `a = b; b = 1'b1;`, `a` is the old `b`, not `1`. So the inner nets are
/// evaluated with nothing known, and the depth of the evaluation is the
/// depth of the expression, with no cycle possible.
struct BlockingEnv<'b> {
    m: &'b Module,
    nodes: &'b [SNode],
    blocking: &'b BTreeMap<NetId, SId>,
}

impl Env for BlockingEnv<'_> {
    fn net(&mut self, net: NetId) -> Option<Const> {
        let sid = *self.blocking.get(&net)?;
        match self.nodes[sid] {
            SNode::Expr(e) => eval(self.m, e, &mut NoEnv),
            _ => None,
        }
    }
}

impl<'a> Exec<'a> {
    /// Starts executing with empty state.
    pub(super) fn new(
        m: &'a mut Module,
        diags: &'a mut Diagnostics,
        mode: Mode,
        span: Span,
        max_unroll: u32,
        files: Option<&'a dyn FileProvider>,
    ) -> Self {
        let mut exec = Exec {
            m,
            diags,
            mode,
            max_unroll,
            files,
            span,
            nodes: Vec::new(),
            node_ids: HashMap::new(),
            blocking: BTreeMap::new(),
            nba: BTreeMap::new(),
            read_unassigned: BTreeSet::new(),
            mem_writes: Vec::new(),
            mem_nba: Vec::new(),
            rd_ports: BTreeMap::new(),
            created_cells: Vec::new(),
            assertions: None,
            dropped: Vec::new(),
            stats: PassStats::default(),
            path: Vec::new(),
            subst_memo: HashMap::new(),
            lowered: HashMap::new(),
            extracted: HashMap::new(),
            has_hold: HashMap::new(),
            assigned_spans: BTreeMap::new(),
        };
        let hold = exec.node(SNode::Hold);
        debug_assert_eq!(hold, HOLD);
        exec
    }

    // --- node arena -------------------------------------------------------

    /// Interns a node.
    pub(super) fn node(&mut self, node: SNode) -> SId {
        if let Some(id) = self.node_ids.get(&node) {
            return *id;
        }
        let id = self.nodes.len();
        self.nodes.push(node.clone());
        self.node_ids.insert(node, id);
        id
    }

    /// The node with the given id.
    pub(super) fn get(&self, id: SId) -> &SNode {
        &self.nodes[id]
    }

    fn expr_node(&mut self, e: ExprId) -> SId {
        self.node(SNode::Expr(e))
    }

    /// True when a `Hold` leaf is reachable from `id`.
    fn contains_hold(&mut self, id: SId) -> bool {
        if let Some(v) = self.has_hold.get(&id) {
            return *v;
        }
        let v = match self.nodes[id].clone() {
            SNode::Hold => true,
            SNode::Expr(_) => false,
            SNode::Mux { then_, else_, .. } => {
                self.contains_hold(then_) || self.contains_hold(else_)
            }
            SNode::Case { arms, default, .. } => {
                let mut any = self.contains_hold(default);
                for arm in arms {
                    any |= self.contains_hold(arm);
                }
                any
            }
        };
        self.has_hold.insert(id, v);
        v
    }

    // --- diagnostics -------------------------------------------------------

    fn error(&mut self, span: Span, message: impl Into<String>) -> Failed {
        self.diags.push(
            Diagnostic::error(message)
                .with_code("S0010")
                .with_label(span, "in this process")
                .with_note("this construct is not synthesisable; the process is left as is"),
        );
        Failed
    }

    fn net_name(&self, net: NetId) -> String {
        self.m.nets[net].name.to_string()
    }

    // --- values ------------------------------------------------------------

    /// The single-bit conjunction of the current path conditions.
    fn path_cond(&mut self) -> ExprId {
        let span = self.span;
        let mut acc = mk_bit(self.m, true, span);
        for c in self.path.clone() {
            acc = mk_and(self.m, acc, c, span);
        }
        acc
    }

    /// Reads the current value of `net` as seen by the next statement.
    fn read(&mut self, net: NetId, span: Span) -> ExprId {
        match self.blocking.get(&net).copied() {
            Some(sid) => {
                if self.contains_hold(sid) {
                    self.read_unassigned.insert(net);
                }
                self.lower(sid, net, span)
            }
            None => {
                if self.mode == Mode::Comb {
                    self.read_unassigned.insert(net);
                }
                mk_net(self.m, net, span)
            }
        }
    }

    /// Rewrites `e` with the current blocking values substituted for the
    /// nets they assign, memory reads turned into read ports, and closed
    /// subtrees folded to constants. Returns `e` itself when nothing under
    /// it changes.
    pub(super) fn subst(&mut self, e: ExprId) -> ExprId {
        if let Some(r) = self.subst_memo.get(&e) {
            return *r;
        }
        let expr = self.m.expr(e).clone();
        let result = match &expr.kind {
            ExprKind::Const(_) | ExprKind::String(_) => e,
            ExprKind::Net(net) => {
                if self.blocking.contains_key(net) {
                    self.read(*net, expr.span)
                } else {
                    if self.mode == Mode::Comb {
                        self.read_unassigned.insert(*net);
                    }
                    e
                }
            }
            ExprKind::MemRead { mem, addr } => {
                let addr = self.subst(*addr);
                self.read_memory(*mem, addr, expr.span)
            }
            _ => {
                let ops = operands(&expr.kind);
                let new_ops: Vec<ExprId> = ops.iter().map(|o| self.subst(*o)).collect();
                if new_ops == ops {
                    e
                } else {
                    let mut kind = expr.kind.clone();
                    let mut i = 0;
                    replace_operands(&mut kind, &mut |slot| {
                        *slot = new_ops[i];
                        i += 1;
                    });
                    if let ExprKind::Call { .. } = kind {
                        self.m
                            .add_expr(crate::ir::Expr::new(kind, expr.ty.clone(), expr.span))
                    } else {
                        let id = mk(self.m, kind, expr.span);
                        simplify(self.m, id)
                    }
                }
            }
        };
        self.subst_memo.insert(e, result);
        result
    }

    /// Evaluates `e` (before substitution) under the current blocking
    /// values, when it is constant.
    fn try_const(&self, e: ExprId) -> Option<Const> {
        let mut env = BlockingEnv {
            m: self.m,
            nodes: &self.nodes,
            blocking: &self.blocking,
        };
        eval(self.m, e, &mut env)
    }

    /// A blocking write changes the value of a later read of that word.
    /// Start with the last unconditional replacement, or the stored value
    /// if there was none. Apply subsequent writes in order, using the same
    /// path conditions and per-bit enables as their physical write ports.
    fn read_memory(&mut self, mem: MemoryId, addr: ExprId, span: Span) -> ExprId {
        if !self.mem_writes.iter().any(|w| w.mem == mem) {
            return self.read_port(mem, addr, span);
        }
        let elem = self.m.memories[mem].elem.clone();
        let size = self.m.memories[mem].size;
        let width = self.m.expr(addr).ty.width().unwrap_or(1);
        // A write past the end changes nothing, even at the read address.
        let valid = if let Some(a) = self.m.expr(addr).as_const().and_then(Const::to_u64) {
            mk_bit(self.m, a < size, span)
        } else if width < 64 && (1u64 << width) <= size {
            mk_bit(self.m, true, span)
        } else {
            let index = mk_resize(self.m, addr, width, false, span);
            let bound = mk_const(self.m, Const::from_u64(size, width), span);
            let test = mk_binary(self.m, BinaryOp::Lt, index, bound, span);
            simplify(self.m, test)
        };
        let full = self.mem_writes.iter().rposition(|w| {
            w.mem == mem
                && const_bit(self.m, valid) == Some(true)
                && const_bit(self.m, w.en) == Some(true)
                && same_expr(self.m, addr, w.addr, 32)
        });
        let (start, mut value) = match full {
            Some(i) => (i + 1, self.mem_writes[i].data),
            None => (0, self.read_port(mem, addr, span)),
        };
        for w in self.mem_writes[start..].iter().filter(|w| w.mem == mem) {
            let hit = if same_expr(self.m, addr, w.addr, 32) {
                valid
            } else {
                // Memory indices are unsigned bit patterns, even when an
                // unsized Verilog constant gave one a signed type.
                let common = width.max(self.m.expr(w.addr).ty.width().unwrap_or(1));
                let r = mk_resize(self.m, addr, common, false, span);
                let w = mk_resize(self.m, w.addr, common, false, span);
                let eq = mk_binary(self.m, BinaryOp::Eq, r, w, span);
                let eq = simplify(self.m, eq);
                mk_and(self.m, valid, eq, span)
            };
            if const_bit(self.m, hit) == Some(false) {
                continue;
            }
            let lanes = self.m.expr(w.en).ty.width().unwrap_or(1);
            value = if lanes == 1 {
                let en = mk_and(self.m, hit, w.en, span);
                mk_mux(self.m, en, w.data, value, span)
            } else {
                let mask = if const_bit(self.m, hit) == Some(true) {
                    w.en
                } else {
                    let hits = mk(
                        self.m,
                        ExprKind::Replicate {
                            expr: hit,
                            count: lanes,
                        },
                        span,
                    );
                    mk_binary(self.m, BinaryOp::And, hits, w.en, span)
                };
                mk_blend(self.m, mask, w.data, value, span)
            };
        }
        coerce(self.m, value, &elem, span)
    }

    /// Creates an unclocked read port for `mem[addr]` and returns its
    /// data net as an expression.
    fn read_port(&mut self, mem: MemoryId, addr: ExprId, span: Span) -> ExprId {
        let elem = self.m.memories[mem].elem.clone();
        let base = format!("{}$rd", self.m.memories[mem].name);
        let data = add_wire(self.m, &base, elem, span);
        let cell = add_cell(
            self.m,
            &base,
            CellKind::MemRdPort {
                mem,
                clocked: false,
            },
            vec![("addr", addr)],
            vec![("data", data)],
            span,
        );
        self.created_cells.push(cell);
        self.rd_ports.insert(data, cell);
        self.stats.bump("memory read ports", 1);
        mk_net(self.m, data, span)
    }

    /// Lowers a symbolic value to an expression, `Hold` reading `net`.
    pub(super) fn lower(&mut self, sid: SId, net: NetId, span: Span) -> ExprId {
        if let Some(e) = self.lowered.get(&(sid, net)) {
            return *e;
        }
        let result = match self.nodes[sid].clone() {
            SNode::Hold => mk_net(self.m, net, span),
            SNode::Expr(e) => e,
            SNode::Mux { cond, then_, else_ } => {
                let t = self.lower(then_, net, span);
                let f = self.lower(else_, net, span);
                mk_mux(self.m, cond, t, f, span)
            }
            SNode::Case {
                matches,
                arms,
                default,
                parallel,
            } => {
                let d = self.lower(default, net, span);
                let vals: Vec<ExprId> = arms.iter().map(|a| self.lower(*a, net, span)).collect();
                if parallel && !arms.is_empty() {
                    self.pmux(net, &matches, &vals, d, span)
                } else {
                    let mut acc = d;
                    for (m, v) in matches.iter().zip(vals).rev() {
                        acc = mk_mux(self.m, *m, v, acc, span);
                    }
                    acc
                }
            }
        };
        self.lowered.insert((sid, net), result);
        result
    }

    /// Emits a `pmux` cell: arm 0 is select bit 0 and the low slice of `b`.
    fn pmux(
        &mut self,
        net: NetId,
        matches: &[ExprId],
        vals: &[ExprId],
        default: ExprId,
        span: Span,
    ) -> ExprId {
        let ty = self.m.nets[net].ty.clone();
        let base = format!("{}$pmux", self.net_name(net));
        let y = add_wire(self.m, &base, ty.with_signed(false), span);
        let s = mk_concat(self.m, matches.iter().rev().copied().collect(), span);
        let b = mk_concat(self.m, vals.iter().rev().copied().collect(), span);
        let cell = add_cell(
            self.m,
            &base,
            CellKind::Pmux,
            vec![("a", default), ("b", b), ("s", s)],
            vec![("y", y)],
            span,
        );
        self.created_cells.push(cell);
        self.stats.bump("pmux cells", 1);
        // The cell's output is plain bits, and what it stands for is a value
        // of `net`: one read later in the same process must extend, compare,
        // shift and multiply by `net`'s sign, as a read of `net` would.
        let y = mk_net(self.m, y, span);
        coerce(self.m, y, &ty, span)
    }

    // --- assignments ---------------------------------------------------------

    fn map_mut(&mut self, kind: AssignKind) -> &mut BTreeMap<NetId, SId> {
        match kind {
            AssignKind::Blocking => &mut self.blocking,
            AssignKind::NonBlocking => &mut self.nba,
        }
    }

    /// The full current value of `net` in the map for `kind`, `Hold`
    /// reading the net.
    fn current(&mut self, net: NetId, kind: AssignKind, span: Span) -> ExprId {
        let sid = self.map_mut(kind).get(&net).copied().unwrap_or(HOLD);
        if kind == AssignKind::Blocking && self.contains_hold(sid) && self.mode == Mode::Comb {
            self.read_unassigned.insert(net);
        }
        self.lower(sid, net, span)
    }

    fn set(&mut self, net: NetId, kind: AssignKind, value: ExprId, span: Span) {
        let sid = self.expr_node(value);
        self.map_mut(kind).insert(net, sid);
        self.assigned_spans.entry(net).or_insert(span);
        self.subst_memo.clear();
    }

    /// Records an assignment of the substituted `value` to `target`.
    fn assign(
        &mut self,
        target: &Lvalue,
        value: ExprId,
        kind: AssignKind,
        span: Span,
    ) -> Result<(), Failed> {
        match target {
            Lvalue::Net(net) => {
                self.check_bits_net(*net, span)?;
                self.set(*net, kind, value, span);
            }
            Lvalue::Slice { net, hi, lo } => {
                let width = self.check_bits_net(*net, span)?;
                let cur = self.current(*net, kind, span);
                let mut parts = Vec::new();
                if *hi + 1 < width {
                    let s = mk_slice(self.m, cur, width - 1, hi + 1, span);
                    parts.push(simplify(self.m, s));
                }
                parts.push(value);
                if *lo > 0 {
                    let s = mk_slice(self.m, cur, lo - 1, 0, span);
                    parts.push(simplify(self.m, s));
                }
                let new = mk_concat(self.m, parts, span);
                let new = simplify(self.m, new);
                self.set(*net, kind, new, span);
            }
            Lvalue::Index { net, index } => {
                let width = self.check_bits_net(*net, span)?;
                let index = self.subst(*index);
                if let Some(i) = self.m.expr(index).as_const().and_then(Const::to_u64) {
                    if i >= u64::from(width) {
                        // Out-of-range constant index: the write is dropped.
                        return Ok(());
                    }
                    let i = u32::try_from(i).unwrap_or(u32::MAX);
                    let lv = Lvalue::Slice {
                        net: *net,
                        hi: i,
                        lo: i,
                    };
                    return self.assign(&lv, value, kind, span);
                }
                if !crate::synth::cellify::shifter_offset(self.m, index)
                    && self.assign_bits_by_value(*net, &[(index, value)], kind, span)?
                {
                    return Ok(());
                }
                let cur = self.current(*net, kind, span);
                let one = mk_const(self.m, Const::from_u64(1, width), span);
                let mask = mk_binary(self.m, BinaryOp::Shl, one, index, span);
                let nmask = mk_unary(self.m, UnaryOp::Not, mask, span);
                let kept = mk_binary(self.m, BinaryOp::And, cur, nmask, span);
                let v = mk(
                    self.m,
                    ExprKind::Resize {
                        expr: value,
                        width,
                        signed: false,
                    },
                    span,
                );
                let shifted = mk_binary(self.m, BinaryOp::Shl, v, index, span);
                let new = mk_binary(self.m, BinaryOp::Or, kept, shifted, span);
                self.set(*net, kind, new, span);
            }
            Lvalue::Concat(parts) => {
                if self.assign_aligned_part(parts, value, kind, span)? {
                    return Ok(());
                }
                if self.assign_part_by_value(parts, value, kind, span)? {
                    return Ok(());
                }
                let total = self.lvalue_width(target, span)?;
                let mut hi = total;
                for part in parts {
                    let w = self.lvalue_width(part, span)?;
                    if w == 0 {
                        continue;
                    }
                    let piece = mk_slice(self.m, value, hi - 1, hi - w, span);
                    let piece = simplify(self.m, piece);
                    self.assign(part, piece, kind, span)?;
                    hi -= w;
                }
            }
            Lvalue::MemElem { mem, addr } => {
                let addr = self.subst(*addr);
                let en = self.path_cond();
                self.mem_write(*mem, addr, value, en, kind, span);
            }
            Lvalue::MemPart {
                mem,
                addr,
                offset,
                width,
            } => {
                let addr = self.subst(*addr);
                let offset = self.subst(*offset);
                if let Some((data, en)) = self.mem_write_part(*mem, offset, value, *width, span) {
                    self.mem_write(*mem, addr, data, en, kind, span);
                }
            }
        }
        Ok(())
    }

    /// `mem[addr][offset +: width] <= value`: a write whose enable is as
    /// wide as the element, its path condition on the bits written and
    /// zero on the rest, the value placed at its offset (the bits not
    /// written are zero, and read by nothing). A constant offset gives an
    /// enable of constant zeros and copies of the condition, which is
    /// what a block RAM's byte write enables are read off; one known only
    /// at run time shifts both into place.
    fn mem_write_part(
        &mut self,
        mem: MemoryId,
        offset: ExprId,
        value: ExprId,
        width: u32,
        span: Span,
    ) -> Option<(ExprId, ExprId)> {
        let ew = self.m.memories[mem].elem.width().unwrap_or(0);
        if ew == 0 || width == 0 {
            return None;
        }
        let path = self.path_cond();
        let zeros = |m: &mut Module, n: u32| mk_const(m, Const::zero(n), span);
        let (data, en) = match self.m.const_offset(offset) {
            Some(lo) => {
                // Clipped to the element: what falls outside is dropped.
                let start = lo.max(0);
                let end = lo.saturating_add(i64::from(width)).min(i64::from(ew));
                if start >= end {
                    return None;
                }
                let (Ok(s), Ok(e), Ok(from)) = (
                    u32::try_from(start),
                    u32::try_from(end),
                    u32::try_from(start - lo),
                ) else {
                    return None;
                };
                let piece = mk_slice(self.m, value, from + (e - s) - 1, from, span);
                let piece = simplify(self.m, piece);
                let lanes = mk(
                    self.m,
                    ExprKind::Replicate {
                        expr: path,
                        count: e - s,
                    },
                    span,
                );
                let mut data = Vec::new();
                let mut en = Vec::new();
                if e < ew {
                    data.push(zeros(self.m, ew - e));
                    en.push(zeros(self.m, ew - e));
                }
                data.push(piece);
                en.push(lanes);
                if s > 0 {
                    data.push(zeros(self.m, s));
                    en.push(zeros(self.m, s));
                }
                (mk_concat(self.m, data, span), mk_concat(self.m, en, span))
            }
            None => {
                let signed = self.m.expr(offset).ty.is_signed();
                let v = mk(
                    self.m,
                    ExprKind::Resize {
                        expr: value,
                        width: ew,
                        signed: false,
                    },
                    span,
                );
                let ones = mk_const(self.m, Const::ones(width.min(ew)).resize(ew), span);
                let place = |m: &mut Module, x: ExprId| {
                    let up = mk_binary(m, BinaryOp::Shl, x, offset, span);
                    if !signed {
                        return up;
                    }
                    // Below zero, the select starts under bit 0: what is
                    // left of it moves down instead.
                    let ow = m.expr(offset).ty.width().unwrap_or(1).max(1);
                    let neg = mk_slice(m, offset, ow - 1, ow - 1, span);
                    let back = mk_unary(m, UnaryOp::Neg, offset, span);
                    let back = mk(
                        m,
                        ExprKind::Resize {
                            expr: back,
                            width: ow,
                            signed: false,
                        },
                        span,
                    );
                    let down = mk_binary(m, BinaryOp::Shr, x, back, span);
                    mk_mux(m, neg, down, up, span)
                };
                let data = place(self.m, v);
                let mask = place(self.m, ones);
                let cond = mk(
                    self.m,
                    ExprKind::Replicate {
                        expr: path,
                        count: ew,
                    },
                    span,
                );
                (data, mk_binary(self.m, BinaryOp::And, mask, cond, span))
            }
        };
        let data = simplify(self.m, data);
        let en = simplify(self.m, en);
        Some((data, en))
    }

    /// `r[x*S +: P] <= v`, which the Verilog frontend hands over as `P`
    /// one-bit writes at `x*S`, `x*S + 1`, …: when the stride `S` is a
    /// power of two no smaller than `P`, bit `t` of `r` is written exactly
    /// when `t % S < P` and `x == t / S`, from bit `t % S` of the value.
    /// That is one comparison per group of `S` bits and a choice per bit,
    /// which becomes a flip-flop's enable.
    ///
    /// Lowered one bit at a time instead, each write was two shifts the
    /// width of `r`: a byte written into a 1024-bit register file cost
    /// over twenty thousand LUTs. Returns false, having done nothing, for
    /// anything that is not exactly that shape.
    fn assign_aligned_part(
        &mut self,
        parts: &[Lvalue],
        value: ExprId,
        kind: AssignKind,
        span: Span,
    ) -> Result<bool, Failed> {
        let count = parts.len();
        if count < 2 {
            return Ok(false);
        }
        // Each part is `net[base + k]`, one net and one base for all.
        let mut target = None;
        let mut base = None;
        let mut offsets = Vec::with_capacity(count);
        for part in parts {
            let Lvalue::Index { net, index } = part else {
                return Ok(false);
            };
            let (b, k) = match &self.m.expr(*index).kind {
                ExprKind::Binary {
                    op: BinaryOp::Add,
                    lhs,
                    rhs,
                } => match self.m.expr(*rhs).as_const().and_then(Const::to_u64) {
                    Some(k) => (*lhs, k),
                    None => return Ok(false),
                },
                _ => (*index, 0),
            };
            if *target.get_or_insert(*net) != *net {
                return Ok(false);
            }
            // The elaborator shares one base node between the parts; a
            // netlist read back from text spells it once per part.
            let first = *base.get_or_insert(b);
            if first != b && !same_expr(self.m, first, b, 16) {
                return Ok(false);
            }
            offsets.push(k);
        }
        let (Some(net), Some(base)) = (target, base) else {
            return Ok(false);
        };
        // The parts cover `base .. base + P` exactly once each.
        let mut sorted = offsets.clone();
        sorted.sort_unstable();
        if sorted
            .iter()
            .enumerate()
            .any(|(i, k)| u64::try_from(i).ok() != Some(*k))
        {
            return Ok(false);
        }
        let Some(width) = self.m.nets[net].ty.width() else {
            return Ok(false);
        };
        let off = self.subst(base);
        let Some((group, shift)) = self.aligned_base(off, span) else {
            return Ok(false);
        };
        if shift >= 32 || count > (1usize << shift) {
            return Ok(false);
        }
        let stride = 1u32 << shift;
        let group_width = self.m.expr(group).ty.width().unwrap_or(0);
        let cur = self.current(net, kind, span);
        let count = u32::try_from(count).unwrap_or(u32::MAX);
        let mut bits = Vec::with_capacity(width as usize);
        for g in 0..width.div_ceil(stride) {
            // A group the index cannot name is never written.
            let reachable = group_width >= 64 || u64::from(g) < (1u64 << group_width);
            let eq = if reachable {
                let k = mk_const(self.m, Const::from_u64(u64::from(g), group_width), span);
                Some(mk_binary(self.m, BinaryOp::Eq, group, k, span))
            } else {
                None
            };
            for k in 0..stride {
                let t = g * stride + k;
                if t >= width {
                    break;
                }
                let old = mk_slice(self.m, cur, t, t, span);
                let bit = match eq {
                    Some(eq) if k < count => {
                        // The part written at offset `k`; the first part
                        // of a concatenation takes the value's top bit.
                        let i = offsets.iter().position(|o| *o == u64::from(k)).unwrap_or(0);
                        let v = count - 1 - u32::try_from(i).unwrap_or(0);
                        let new = mk_slice(self.m, value, v, v, span);
                        mk_mux(self.m, eq, new, old, span)
                    }
                    _ => old,
                };
                bits.push(bit);
            }
        }
        bits.reverse();
        let new = mk_concat(self.m, bits, span);
        self.set(net, kind, new, span);
        Ok(true)
    }

    /// `r[o +: P] = v` at an offset `assign_aligned_part` does not take, which
    /// the Verilog frontend hands over as `P` one-bit writes: each bit through
    /// [`Self::assign_bits_by_value`]. Returns false, having done nothing,
    /// when the parts are not all one-bit writes of one net at a computed
    /// place, or the places read too many bits.
    fn assign_part_by_value(
        &mut self,
        parts: &[Lvalue],
        value: ExprId,
        kind: AssignKind,
        span: Span,
    ) -> Result<bool, Failed> {
        let mut target = None;
        let mut writes = Vec::with_capacity(parts.len());
        let count = u32::try_from(parts.len()).unwrap_or(u32::MAX);
        for (i, part) in parts.iter().enumerate() {
            let Lvalue::Index { net, index } = part else {
                return Ok(false);
            };
            if *target.get_or_insert(*net) != *net {
                return Ok(false);
            }
            // The first part takes the value's top bit.
            let v = count - 1 - u32::try_from(i).unwrap_or(0);
            let bit = mk_slice(self.m, value, v, v, span);
            writes.push((*index, bit));
        }
        let Some(net) = target else {
            return Ok(false);
        };
        for write in &mut writes {
            write.0 = self.subst(write.0);
            if self.m.expr(write.0).as_const().is_some() {
                return Ok(false);
            }
        }
        // `r[i +: P]` at a plain `i`: each bit's two shifts are by `i + k`,
        // which the mapper decodes well enough, and the blocks built on that
        // (the USB cores among them) keep the netlist they had. Only a place
        // that is arithmetic on its indices is enumerated.
        let a_net = |m: &Module, e: ExprId| -> bool {
            let e = match m.expr(e).kind {
                ExprKind::Resize {
                    expr,
                    signed: false,
                    ..
                } => expr,
                _ => e,
            };
            matches!(m.expr(e).kind, ExprKind::Net(_))
        };
        let plain = |m: &Module, e: ExprId| -> bool {
            a_net(m, e)
                || matches!(
                    &m.expr(e).kind,
                    ExprKind::Binary { op: BinaryOp::Add, lhs, rhs }
                        if m.expr(*rhs).as_const().is_some() && a_net(m, *lhs)
                )
        };
        if writes.iter().any(|(place, _)| plain(self.m, *place)) {
            return Ok(false);
        }
        self.assign_bits_by_value(net, &writes, kind, span)
    }

    /// One-bit writes `net[index] = bit`, in order, at places computed from
    /// a few bits of other nets: every value those bits can take is worked
    /// out with [`eval`], and each bit of `net` becomes a choice between what
    /// it held and the bit written to it under the values that name it,
    /// which a flip-flop's enable or a few lookup tables hold.
    ///
    /// Each write lowered alone is two shifts the width of `net`, which the
    /// mapper cannot shrink when the place is a sum: `n[128 * r + 32 * w +:
    /// 32] = d` into 512 bits was 49,713 lookup tables, and is 512 this way.
    /// A place past the end writes nothing, as the shifts do. Returns false,
    /// having done nothing, when the places read more than
    /// [`crate::synth::cellify::VALUE_INDEX_BITS`] bits or something
    /// [`eval`] cannot be given.
    fn assign_bits_by_value(
        &mut self,
        net: NetId,
        writes: &[(ExprId, ExprId)],
        kind: AssignKind,
        span: Span,
    ) -> Result<bool, Failed> {
        use crate::synth::cellify::names_distinct_places;
        use crate::synth::eval::{LeafValues, leaves_of};
        let Some(width) = self.m.nets[net].ty.width() else {
            return Ok(false);
        };
        let places: Vec<ExprId> = writes.iter().map(|w| w.0).collect();
        let Some(leaves) = leaves_of(self.m, &places) else {
            return Ok(false);
        };
        let Ok(bits) = u32::try_from(leaves.len()) else {
            return Ok(false);
        };
        if bits == 0 || bits > crate::synth::cellify::VALUE_INDEX_BITS {
            return Ok(false);
        }
        // Per bit of `net`, the values naming it and the write that lands
        // there last.
        let mut lands: Vec<BTreeMap<u64, usize>> = vec![BTreeMap::new(); width as usize];
        let mut firsts = BTreeSet::new();
        for v in 0..1u64 << bits {
            for (w, (place, _)) in writes.iter().enumerate() {
                let mut env = LeafValues::new(self.m, &leaves, v);
                let Some(at) = eval(self.m, *place, &mut env).and_then(|c| c.to_u64()) else {
                    return Ok(false);
                };
                if w == 0 {
                    firsts.insert(at);
                }
                if at < u64::from(width) {
                    lands[usize::try_from(at).unwrap_or(usize::MAX)].insert(v, w);
                }
            }
        }
        if !names_distinct_places(firsts.len(), bits) {
            return Ok(false);
        }
        let parts: Vec<ExprId> = leaves
            .iter()
            .rev()
            .map(|(net, bit)| {
                let whole = mk_net(self.m, *net, span);
                mk_slice(self.m, whole, *bit, *bit, span)
            })
            .collect();
        let select = mk_concat(self.m, parts, span);
        let mut named: HashMap<u64, ExprId> = HashMap::new();
        let cur = self.current(net, kind, span);
        let mut out = Vec::with_capacity(width as usize);
        for (t, land) in lands.iter().enumerate() {
            let t = u32::try_from(t).unwrap_or(u32::MAX);
            let mut bit = mk_slice(self.m, cur, t, t, span);
            for (v, w) in land {
                let eq = *named.entry(*v).or_insert_with(|| {
                    let k = mk_const(self.m, Const::from_u64(*v, bits), span);
                    mk_binary(self.m, BinaryOp::Eq, select, k, span)
                });
                bit = mk_mux(self.m, eq, writes[*w].1, bit, span);
            }
            out.push(bit);
        }
        out.reverse();
        let new = mk_concat(self.m, out, span);
        let new = simplify(self.m, new);
        self.set(net, kind, new, span);
        Ok(true)
    }

    /// `(x, shift)` when `off` is `x * 2^shift` as an unsigned value: a
    /// product with a power of two, a shift by a constant, or `x` above
    /// `shift` zero bits — under any number of widening, zero-filling
    /// resizes. The `x` returned is cut to the bits that survive the
    /// product's own width.
    fn aligned_base(&mut self, off: ExprId, span: Span) -> Option<(ExprId, u32)> {
        let expr = self.m.expr(off).clone();
        if expr.ty.is_signed() {
            return None;
        }
        let width = expr.ty.width()?;
        let low = |m: &mut Module, x: ExprId, shift: u32| -> Option<(ExprId, u32)> {
            if width <= shift {
                return None;
            }
            let xw = m.expr(x).ty.width()?;
            let x = if xw > width - shift {
                mk_slice(m, x, width - shift - 1, 0, span)
            } else {
                x
            };
            Some((x, shift))
        };
        let power = |m: &Module, e: ExprId| -> Option<u32> {
            let v = m.expr(e).as_const()?.to_u64()?;
            (v.is_power_of_two() && v > 1).then(|| v.trailing_zeros())
        };
        match &expr.kind {
            ExprKind::Resize {
                expr: inner,
                signed: false,
                ..
            } => {
                let inner = *inner;
                let iw = self.m.expr(inner).ty.width()?;
                if iw > width {
                    return None;
                }
                self.aligned_base(inner, span)
            }
            ExprKind::Binary {
                op: BinaryOp::Mul,
                lhs,
                rhs,
            } => {
                let (lhs, rhs) = (*lhs, *rhs);
                if let Some(shift) = power(self.m, rhs) {
                    low(self.m, lhs, shift)
                } else if let Some(shift) = power(self.m, lhs) {
                    low(self.m, rhs, shift)
                } else {
                    None
                }
            }
            ExprKind::Binary {
                op: BinaryOp::Shl,
                lhs,
                rhs,
            } => {
                let lhs = *lhs;
                let shift = self.m.expr(*rhs).as_const()?.to_u64()?;
                low(self.m, lhs, u32::try_from(shift).ok().filter(|s| *s > 0)?)
            }
            ExprKind::Concat(parts) => match parts.as_slice() {
                [x, zeros] if self.m.expr(*zeros).as_const().is_some_and(Const::is_zero) => {
                    Some((*x, self.m.expr(*zeros).ty.width()?))
                }
                _ => None,
            },
            _ => None,
        }
    }

    /// The width of a net that must be a bit vector.
    fn check_bits_net(&mut self, net: NetId, span: Span) -> Result<u32, Failed> {
        match self.m.nets[net].ty.width() {
            Some(w) => Ok(w),
            None => {
                let name = self.net_name(net);
                Err(self.error(
                    span,
                    format!(
                        "assignment to `{name}` of type `{}` is not synthesisable",
                        self.m.nets[net].ty
                    ),
                ))
            }
        }
    }

    fn lvalue_width(&mut self, lv: &Lvalue, span: Span) -> Result<u32, Failed> {
        Ok(match lv {
            Lvalue::Net(net) => self.check_bits_net(*net, span)?,
            Lvalue::Slice { hi, lo, .. } => hi - lo + 1,
            Lvalue::Index { .. } => 1,
            Lvalue::Concat(parts) => {
                let mut total = 0;
                for p in parts {
                    total += self.lvalue_width(p, span)?;
                }
                total
            }
            Lvalue::MemElem { mem, .. } => self.m.memories[*mem].elem.width().unwrap_or(0),
            Lvalue::MemPart { width, .. } => *width,
        })
    }

    fn mem_write(
        &mut self,
        mem: MemoryId,
        addr: ExprId,
        data: ExprId,
        en: ExprId,
        kind: AssignKind,
        span: Span,
    ) {
        let write = MemWrite {
            mem,
            addr,
            data,
            en,
            span,
            head: self.path.first().copied(),
            depth: self.path.len(),
        };
        match kind {
            AssignKind::Blocking => {
                self.mem_writes.push(write);
                self.subst_memo.clear();
            }
            AssignKind::NonBlocking => self.mem_nba.push(write),
        }
    }

    // --- statements ------------------------------------------------------------

    /// Executes a block.
    pub(super) fn exec_block(&mut self, block: &Block) -> Result<Flow, Failed> {
        for stmt in block {
            let flow = self.exec_stmt(stmt)?;
            if flow != Flow::Next {
                return Ok(flow);
            }
        }
        Ok(Flow::Next)
    }

    fn exec_stmt(&mut self, stmt: &Stmt) -> Result<Flow, Failed> {
        let span = stmt.span;
        match &stmt.kind {
            StmtKind::Assign {
                target,
                value,
                kind,
                delay,
            } => {
                if delay.is_some() {
                    self.stats.bump("delays ignored", 1);
                }
                let v = self.subst(*value);
                self.assign(target, v, *kind, span)?;
                Ok(Flow::Next)
            }
            StmtKind::If { cond, then_, else_ } => self.exec_if(*cond, then_, else_, span),
            StmtKind::Case {
                subject,
                kind,
                qualifier,
                arms,
                default,
            } => self.exec_case(*subject, *kind, *qualifier, arms, default.as_ref(), span),
            StmtKind::For {
                init,
                cond,
                step,
                body,
            } => {
                if let Some((lv, e)) = init {
                    let v = self.subst(*e);
                    self.assign(lv, v, AssignKind::Blocking, span)?;
                }
                let mut count = 0u32;
                loop {
                    if let Some(c) = cond
                        && !self.loop_cond(*c, span)?
                    {
                        break;
                    }
                    self.unroll_tick(&mut count, span)?;
                    match self.exec_block(body)? {
                        Flow::Break => break,
                        Flow::Next | Flow::Continue => {}
                    }
                    if let Some((lv, e)) = step {
                        let v = self.subst(*e);
                        self.assign(lv, v, AssignKind::Blocking, span)?;
                    }
                }
                Ok(Flow::Next)
            }
            StmtKind::While { cond, body } => {
                let mut count = 0u32;
                while self.loop_cond(*cond, span)? {
                    self.unroll_tick(&mut count, span)?;
                    match self.exec_block(body)? {
                        Flow::Break => break,
                        Flow::Next | Flow::Continue => {}
                    }
                }
                Ok(Flow::Next)
            }
            StmtKind::Repeat { count, body } => {
                let Some(n) = self.try_const(*count).and_then(|c| c.to_u64()) else {
                    return Err(self.error(span, "`repeat` count is not constant"));
                };
                let mut done = 0u32;
                for _ in 0..n {
                    self.unroll_tick(&mut done, span)?;
                    match self.exec_block(body)? {
                        Flow::Break => break,
                        Flow::Next | Flow::Continue => {}
                    }
                }
                Ok(Flow::Next)
            }
            StmtKind::Forever { .. } => Err(self.error(span, "`forever` loop in a process")),
            StmtKind::Block { body, .. } => self.exec_block(body),
            StmtKind::Wait(_) => Err(self.error(span, "`wait` in a process")),
            StmtKind::Fork { .. } | StmtKind::WaitFork => {
                Err(self.error(span, "`fork` in a process"))
            }
            StmtKind::Disable(_) | StmtKind::DisableFork => {
                Err(self.error(span, "`disable` in a process"))
            }
            StmtKind::SysCall { .. } => {
                self.dropped.push((span, "system call"));
                Ok(Flow::Next)
            }
            StmtKind::MemFile {
                op,
                mem,
                file,
                start,
                end,
                base,
            } => {
                if self.mode == Mode::Initial && op.is_read() {
                    self.load_mem_file(*op, *mem, *file, (*start, *end), *base, span)?;
                } else {
                    self.dropped.push((span, "memory file task"));
                }
                Ok(Flow::Next)
            }
            StmtKind::Assert { cond, .. } => {
                if self.assertions.is_none() {
                    self.dropped.push((span, "assertion"));
                    return Ok(Flow::Next);
                }
                // Only the active path has to satisfy this assertion.
                // Substitute now, while the current blocking values and
                // the path that led to this statement are still in scope.
                let value = self.subst(*cond);
                let active = self.path_cond();
                let inactive = mk_not(self.m, active, span);
                let property = mk_or(self.m, inactive, value, span);
                if let Some(assertions) = &mut self.assertions {
                    assertions.push((property, span));
                }
                Ok(Flow::Next)
            }
            StmtKind::Finish => {
                self.dropped.push((span, "`$finish`"));
                Ok(Flow::Next)
            }
            StmtKind::Force { .. } | StmtKind::Release { .. } => {
                self.dropped.push((span, "`force` or `release`"));
                Ok(Flow::Next)
            }
            StmtKind::Stop => {
                self.dropped.push((span, "`$stop`"));
                Ok(Flow::Next)
            }
            StmtKind::MemWrite {
                mem,
                addr,
                value,
                enable,
            } => {
                let addr = self.subst(*addr);
                let data = self.subst(*value);
                let mut en = self.path_cond();
                if let Some(e) = enable {
                    let cond = self.subst(*e);
                    en = mk_and(self.m, en, cond, span);
                }
                self.mem_write(*mem, addr, data, en, AssignKind::NonBlocking, span);
                Ok(Flow::Next)
            }
            StmtKind::Break => Ok(Flow::Break),
            StmtKind::Continue => Ok(Flow::Continue),
        }
    }

    /// `$readmemh` / `$readmemb` in an `initial` block: the file's words
    /// become constant writes, which the caller turns into the memory's
    /// initial contents like any other constant write.
    ///
    /// A file that cannot be had is reported, naming it, and loads
    /// nothing: a warning (`S0018`) when synthesis was given no files at
    /// all, an error when the provider does not have this one or its text
    /// does not parse. The rest of the process still lowers.
    fn load_mem_file(
        &mut self,
        op: MemFileOp,
        mem: MemoryId,
        file: ExprId,
        (start, end): (Option<ExprId>, Option<ExprId>),
        base: i64,
        span: Span,
    ) -> Result<(), Failed> {
        let task = format!("${}", op.keyword());
        let name = match &self.m.exprs[file].kind {
            ExprKind::String(s) => Some(s.clone()),
            _ => self
                .try_const(file)
                .and_then(|c| memfile::name_from_bits(&c)),
        };
        let Some(path) = name else {
            return Err(self.error(span, format!("the file name of `{task}` is not constant")));
        };
        let mut bounds = [None, None];
        for (slot, e) in bounds.iter_mut().zip([start, end]) {
            if let Some(e) = e {
                let Some(a) = self.try_const(e).and_then(|c| c.to_u64()) else {
                    return Err(self.error(span, format!("an address of `{task}` is not constant")));
                };
                *slot = Some(a);
            }
        }
        let memory = &self.m.memories[mem];
        let mem_name = memory.name.clone();
        let width = memory.elem.width().unwrap_or(0);
        let size = memory.size;
        let Some(files) = self.files else {
            self.diags.push(
                Diagnostic::warning(format!(
                    "the contents of `{path}` could not be loaded into `{mem_name}`: synthesis was given no files"
                ))
                .with_code("S0018")
                .with_label(span, "this load is skipped")
                .with_note("the library reads files only through a provider (`SynthOptions::files`); without one the memory gets no initial contents from this file"),
            );
            return Ok(());
        };
        let loaded = match files.read_file(&path) {
            None => Err(format!("`{path}` was not found")),
            Some(text) => {
                memfile::load(&text, op.is_hex(), width, size, bounds[0], bounds[1], base)
                    .map_err(|e| format!("`{path}`: {e}"))
            }
        };
        let loaded = match loaded {
            Ok(l) => l,
            Err(e) => {
                self.diags.push(
                    Diagnostic::error(format!(
                        "the contents of `{path}` could not be loaded into `{mem_name}`: {e}"
                    ))
                    .with_code("S0018")
                    .with_span(span),
                );
                return Ok(());
            }
        };
        for w in loaded.warnings {
            self.diags.push(
                Diagnostic::warning(format!("`{path}` into `{mem_name}`: {w}"))
                    .with_code("S0018")
                    .with_span(span),
            );
        }
        let addr_width = (64 - size.saturating_sub(1).leading_zeros()).max(1);
        let en = self.path_cond();
        for (addr, word) in loaded.words {
            let a = mk_const(self.m, Const::from_u64(addr, addr_width), span);
            let d = mk_const(self.m, word, span);
            self.mem_write(mem, a, d, en, AssignKind::Blocking, span);
        }
        self.stats.bump("memory files loaded", 1);
        Ok(())
    }

    fn loop_cond(&mut self, cond: ExprId, span: Span) -> Result<bool, Failed> {
        match self.try_const(cond).map(|c| c.truth()) {
            Some(crate::logic::Bit::One) => Ok(true),
            Some(crate::logic::Bit::Zero) => Ok(false),
            _ => Err(self.error(span, "loop condition is not constant")),
        }
    }

    fn unroll_tick(&mut self, count: &mut u32, span: Span) -> Result<(), Failed> {
        *count += 1;
        if *count > self.max_unroll {
            return Err(self.error(
                span,
                format!(
                    "loop exceeds the unrolling limit of {} iterations",
                    self.max_unroll
                ),
            ));
        }
        Ok(())
    }

    fn exec_if(
        &mut self,
        cond: ExprId,
        then_: &Block,
        else_: &Block,
        span: Span,
    ) -> Result<Flow, Failed> {
        if let Some(c) = self.try_const(cond) {
            return if c.truth() == crate::logic::Bit::One {
                self.exec_block(then_)
            } else {
                self.exec_block(else_)
            };
        }
        let c = self.subst(cond);
        let pre_blocking = self.blocking.clone();
        let pre_nba = self.nba.clone();

        self.path.push(c);
        let flow_t = self.exec_block(then_)?;
        self.path.pop();
        let then_blocking = std::mem::replace(&mut self.blocking, pre_blocking);
        let then_nba = std::mem::replace(&mut self.nba, pre_nba);

        // A shared expression in the other arm must see its own
        // blocking values, even if the first arm just asserted on it.
        self.subst_memo.clear();
        let nc = mk_not(self.m, c, span);
        self.path.push(nc);
        let flow_e = self.exec_block(else_)?;
        self.path.pop();
        let else_blocking = std::mem::take(&mut self.blocking);
        let else_nba = std::mem::take(&mut self.nba);

        self.blocking = self.merge_if(c, then_blocking, else_blocking);
        self.nba = self.merge_if(c, then_nba, else_nba);
        self.subst_memo.clear();
        if flow_t != flow_e {
            return Err(self.error(span, "`break` or `continue` under a non-constant condition"));
        }
        Ok(flow_t)
    }

    fn merge_if(
        &mut self,
        cond: ExprId,
        then_: BTreeMap<NetId, SId>,
        else_: BTreeMap<NetId, SId>,
    ) -> BTreeMap<NetId, SId> {
        let keys: BTreeSet<NetId> = then_.keys().chain(else_.keys()).copied().collect();
        let mut out = BTreeMap::new();
        for net in keys {
            let t = then_.get(&net).copied().unwrap_or(HOLD);
            let f = else_.get(&net).copied().unwrap_or(HOLD);
            let v = if t == f {
                t
            } else {
                self.node(SNode::Mux {
                    cond,
                    then_: t,
                    else_: f,
                })
            };
            out.insert(net, v);
        }
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn exec_case(
        &mut self,
        subject: ExprId,
        kind: CaseKind,
        qualifier: CaseQualifier,
        arms: &[crate::ir::CaseArm],
        default: Option<&Block>,
        span: Span,
    ) -> Result<Flow, Failed> {
        // Static selection when everything is constant.
        if let Some(s) = self.try_const(subject) {
            let mut all_const = true;
            for arm in arms {
                let mut hit = false;
                for v in &arm.values {
                    match self.try_const(*v) {
                        Some(item) if item.width() == s.width() => {
                            hit |= match kind {
                                CaseKind::Plain => s.case_eq(&item).truth().to_bool() == Some(true),
                                CaseKind::Z => s.casez_match(&item),
                                CaseKind::X => s.casex_match(&item),
                            };
                        }
                        _ => {
                            all_const = false;
                        }
                    }
                }
                if hit && all_const {
                    return self.exec_block(&arm.body);
                }
                if !all_const {
                    break;
                }
            }
            if all_const {
                return match default {
                    Some(d) => self.exec_block(d),
                    None => Ok(Flow::Next),
                };
            }
        }

        let s = self.subst(subject);
        let width = self.m.expr(s).ty.width().unwrap_or(0);
        let mut matches = Vec::with_capacity(arms.len());
        let mut consts: Vec<Option<Const>> = Vec::new();
        for arm in arms {
            let mut m = None;
            for v in &arm.values {
                let item = self.subst(*v);
                let c = self.m.expr(item).as_const().cloned();
                consts.push(c.clone());
                let e = self.match_expr(s, item, kind, span);
                m = Some(match m {
                    None => e,
                    Some(prev) => mk_or(self.m, prev, e, span),
                });
            }
            matches.push(m.unwrap_or_else(|| mk_bit(self.m, false, span)));
        }
        let wildcard = kind != CaseKind::Plain;
        let all_const = consts.iter().all(Option::is_some);
        let disjoint = all_const && {
            let cs: Vec<&Const> = consts.iter().flatten().collect();
            let mut ok = true;
            for i in 0..cs.len() {
                for j in (i + 1)..cs.len() {
                    if patterns_overlap(cs[i], cs[j], wildcard) {
                        ok = false;
                    }
                }
            }
            ok
        };
        if qualifier == CaseQualifier::Unique && all_const && !disjoint {
            self.diags.push(
                Diagnostic::warning("`unique case` has overlapping items")
                    .with_code("S0011")
                    .with_span(span),
            );
        }
        let parallel = disjoint || qualifier == CaseQualifier::Unique;
        let full = kind == CaseKind::Plain && all_const && width <= 16 && {
            let distinct: HashSet<&Const> = consts
                .iter()
                .flatten()
                .filter(|c| c.is_fully_known())
                .collect();
            u64::try_from(distinct.len()).unwrap_or(u64::MAX) >= (1u64 << width)
        };

        let pre_blocking = self.blocking.clone();
        let pre_nba = self.nba.clone();
        let mut arm_blocking = Vec::with_capacity(arms.len());
        let mut arm_nba = Vec::with_capacity(arms.len());
        let mut flows = Vec::with_capacity(arms.len() + 1);
        let mut prior: Option<ExprId> = None;
        for (arm, m) in arms.iter().zip(&matches) {
            let cond = match (parallel, prior) {
                (true, _) | (false, None) => *m,
                (false, Some(p)) => {
                    let np = mk_not(self.m, p, span);
                    mk_and(self.m, *m, np, span)
                }
            };
            prior = Some(match prior {
                None => *m,
                Some(p) => mk_or(self.m, p, *m, span),
            });
            self.blocking = pre_blocking.clone();
            self.nba = pre_nba.clone();
            self.subst_memo.clear();
            self.path.push(cond);
            flows.push(self.exec_block(&arm.body)?);
            self.path.pop();
            arm_blocking.push(std::mem::take(&mut self.blocking));
            arm_nba.push(std::mem::take(&mut self.nba));
        }
        self.blocking = pre_blocking;
        self.nba = pre_nba;
        self.subst_memo.clear();
        let (default_blocking, default_nba) = match default {
            Some(d) if !full => {
                let cond = match prior {
                    Some(p) => mk_not(self.m, p, span),
                    None => mk_bit(self.m, true, span),
                };
                self.path.push(cond);
                flows.push(self.exec_block(d)?);
                self.path.pop();
                (
                    std::mem::take(&mut self.blocking),
                    std::mem::take(&mut self.nba),
                )
            }
            _ => (
                std::mem::take(&mut self.blocking),
                std::mem::take(&mut self.nba),
            ),
        };
        // A full case never reaches the default: `merge_case` turns a hold
        // there into a don't-care rather than a latch or an enable.
        self.blocking = self.merge_case(&matches, parallel, arm_blocking, default_blocking, full);
        self.nba = self.merge_case(&matches, parallel, arm_nba, default_nba, full);
        self.subst_memo.clear();

        if flows.windows(2).any(|w| w[0] != w[1]) {
            return Err(self.error(span, "`break` or `continue` under a non-constant condition"));
        }
        Ok(flows.first().copied().unwrap_or(Flow::Next))
    }

    /// The single-bit match of `subject` against `item`.
    fn match_expr(&mut self, subject: ExprId, item: ExprId, kind: CaseKind, span: Span) -> ExprId {
        let wildcard =
            kind != CaseKind::Plain && self.m.expr(item).as_const().is_none_or(|c| c.has_unknown());
        let op = if wildcard {
            BinaryOp::WildEq
        } else {
            BinaryOp::Eq
        };
        mk_binary(self.m, op, subject, item, span)
    }

    fn merge_case(
        &mut self,
        matches: &[ExprId],
        parallel: bool,
        arms: Vec<BTreeMap<NetId, SId>>,
        default: BTreeMap<NetId, SId>,
        full: bool,
    ) -> BTreeMap<NetId, SId> {
        let keys: BTreeSet<NetId> = arms
            .iter()
            .chain(std::iter::once(&default))
            .flat_map(|m| m.keys().copied())
            .collect();
        let mut out = BTreeMap::new();
        for net in keys {
            let vals: Vec<SId> = arms
                .iter()
                .map(|m| m.get(&net).copied().unwrap_or(HOLD))
                .collect();
            let mut d = default.get(&net).copied().unwrap_or(HOLD);
            if full && d == HOLD {
                let span = self.span;
                let ty = self.m.nets[net].ty.clone();
                let x = mk_undef(self.m, &ty, span);
                d = self.expr_node(x);
            }
            let v = if vals.iter().all(|v| *v == d) {
                d
            } else {
                self.node(SNode::Case {
                    matches: matches.to_vec(),
                    arms: vals,
                    default: d,
                    parallel,
                })
            };
            out.insert(net, v);
        }
        out
    }

    // --- extraction ---------------------------------------------------------------

    /// Splits a symbolic value into the condition under which the net is
    /// assigned and the value it receives then. `None` data means the net
    /// is never assigned.
    pub(super) fn extract(&mut self, sid: SId, net: NetId) -> (En, Option<SId>) {
        if let Some(r) = self.extracted.get(&(sid, net)) {
            return *r;
        }
        let span = self.span;
        let result = match self.nodes[sid].clone() {
            SNode::Hold => (En::Never, None),
            SNode::Expr(_) => (En::Always, Some(sid)),
            SNode::Mux { cond, then_, else_ } => {
                let (et, dt) = self.extract(then_, net);
                let (ef, df) = self.extract(else_, net);
                match (et, ef) {
                    (En::Never, En::Never) => (En::Never, None),
                    (En::Never, ef) => {
                        let nc = mk_not(self.m, cond, span);
                        let e = self.en_expr(ef);
                        (En::Cond(mk_and(self.m, nc, e, span)), df)
                    }
                    (et, En::Never) => {
                        let e = self.en_expr(et);
                        (En::Cond(mk_and(self.m, cond, e, span)), dt)
                    }
                    (et, ef) => {
                        let en = if et == En::Always && ef == En::Always {
                            En::Always
                        } else {
                            let a = self.en_expr(et);
                            let b = self.en_expr(ef);
                            En::Cond(mk_mux(self.m, cond, a, b, span))
                        };
                        let d = self.node(SNode::Mux {
                            cond,
                            then_: dt.unwrap_or(HOLD),
                            else_: df.unwrap_or(HOLD),
                        });
                        (en, Some(d))
                    }
                }
            }
            SNode::Case {
                matches,
                arms,
                default,
                parallel,
            } => {
                let ex: Vec<(En, Option<SId>)> =
                    arms.iter().map(|a| self.extract(*a, net)).collect();
                let (ed, dd) = self.extract(default, net);
                if ex.iter().all(|(e, _)| *e == En::Never) && ed == En::Never {
                    (En::Never, None)
                } else {
                    let en = if ex.iter().all(|(e, _)| *e == En::Always) && ed == En::Always {
                        En::Always
                    } else if parallel {
                        // **A parallel case's enable is an OR, not a
                        // chain.** At most one item matches, so the
                        // priority the chain below encodes is priority
                        // over nothing, and the chain's depth is the
                        // number of arms: `ip/compress/inflate`'s
                        // 29-arm `case (state_q)` gave every register it
                        // assigns a 29-deep clock enable, which mapped
                        // to 19 LUT4 levels and did not meet 60 MHz on
                        // an ECP5. `docs/fpga-trellis.md` has what that
                        // cost. The data path of the same case has been
                        // a flat `pmux` all along; this is the enable
                        // catching up with it.
                        let mut terms: Vec<ExprId> = Vec::with_capacity(matches.len() + 1);
                        for (m, (e, _)) in matches.iter().zip(&ex) {
                            match e {
                                En::Never => {}
                                En::Always => terms.push(*m),
                                En::Cond(c) => terms.push(mk_and(self.m, *m, *c, span)),
                            }
                        }
                        if ed != En::Never {
                            // The default arm fires when no item did.
                            let any = mk_or_tree(self.m, &matches, span);
                            let none = mk_not(self.m, any, span);
                            let e = self.en_expr(ed);
                            terms.push(mk_and(self.m, none, e, span));
                        }
                        En::Cond(mk_or_tree(self.m, &terms, span))
                    } else {
                        let mut acc = self.en_expr(ed);
                        for (m, (e, _)) in matches.iter().zip(&ex).rev() {
                            let v = self.en_expr(*e);
                            acc = mk_mux(self.m, *m, v, acc, span);
                        }
                        En::Cond(acc)
                    };
                    let mut new_matches = Vec::new();
                    let mut new_arms = Vec::new();
                    for (m, (e, d)) in matches.iter().zip(&ex) {
                        if *e != En::Never {
                            new_matches.push(*m);
                            new_arms.push(d.unwrap_or(HOLD));
                        }
                    }
                    let d = match dd {
                        Some(d) => d,
                        None => {
                            let ty = self.m.nets[net].ty.clone();
                            let x = mk_undef(self.m, &ty, span);
                            self.expr_node(x)
                        }
                    };
                    let node = if new_arms.is_empty() {
                        d
                    } else {
                        self.node(SNode::Case {
                            matches: new_matches,
                            arms: new_arms,
                            default: d,
                            parallel,
                        })
                    };
                    (en, Some(node))
                }
            }
        };
        self.extracted.insert((sid, net), result);
        result
    }

    /// An enable as a single-bit expression.
    pub(super) fn en_expr(&mut self, en: En) -> ExprId {
        let span = self.span;
        match en {
            En::Always => mk_bit(self.m, true, span),
            En::Never => mk_bit(self.m, false, span),
            En::Cond(e) => e,
        }
    }

    /// Undoes the cells created so far (for a failed lowering).
    pub(super) fn rollback(&mut self) {
        let doomed: HashSet<CellId> = self.created_cells.iter().copied().collect();
        self.m.cells.retain(|id, _| !doomed.contains(&id));
        self.created_cells.clear();
        self.rd_ports.clear();
    }

    /// The type of a net.
    pub(super) fn net_type(&self, net: NetId) -> Type {
        self.m.nets[net].ty.clone()
    }
}

/// True when some subject value matches both patterns. With `wildcard`,
/// `x`/`z` bits of a pattern match anything; without it, a pattern with
/// unknown bits never matches hardware and overlaps only itself.
pub(super) fn patterns_overlap(a: &Const, b: &Const, wildcard: bool) -> bool {
    if a.width() != b.width() {
        return false;
    }
    if !wildcard {
        return a == b && a.is_fully_known();
    }
    (0..a.width()).all(|i| {
        let (x, y) = (a.bit(i), b.bit(i));
        !x.is_known() || !y.is_known() || x == y
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlap_rules() {
        let a = Const::parse_verilog("4'b10zz").unwrap();
        let b = Const::parse_verilog("4'b1011").unwrap();
        let c = Const::parse_verilog("4'b0011").unwrap();
        assert!(patterns_overlap(&a, &b, true));
        assert!(!patterns_overlap(&a, &c, true));
        assert!(!patterns_overlap(&a, &b, false));
        assert!(patterns_overlap(&b, &b, false));
        assert!(!patterns_overlap(&a, &a, false));
        assert!(!patterns_overlap(&b, &Const::from_u64(1, 3), true));
    }
}
