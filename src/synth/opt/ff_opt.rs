//! Flip-flop optimisation.
//!
//! [`FfOpt`] rewrites `dff` cells one at a time until nothing applies:
//!
//! - A constant `en` of 1 is dropped; a constant `en` of 0 makes `d` the
//!   feedback `q`.
//! - A constant `rst` that is never active is dropped; one that is always
//!   active turns a synchronous reset into a constant `d`, and an
//!   asynchronous reset into a constant net.
//! - **Sync-reset extraction**: with no reset and no enable, `d =
//!   mux(c, K, rest)` (or `mux(c, rest, K)`) with constant `K` becomes a
//!   synchronous reset on `c`. It runs before enable extraction because
//!   `rst` has priority over `en` in the cell.
//! - **Enable extraction**: `d = mux(c, v, q)` becomes `en = c, d = v`
//!   (`mux(c, q, v)` becomes `en = not(c)`); an existing enable is
//!   ANDed in.
//!   The register's own value one multiplexer or more further down,
//!   `mux(c, v, mux(c2, v2, q))`, is an enable too: `en = c | c2`, `d =
//!   mux(c, v, v2)`; `hold_split` has the cases.
//! - **Sync-reset extraction by slice**: once nothing above applies, `d =
//!   mux(c, K, rest)` where only some bits of `K` are constant — `{0,
//!   inc}`, a counter that restarts at its increment — splits off those
//!   bits as a register with a synchronous reset, under any enable the
//!   register has; `split_by_reset` has why.
//! - **Enable extraction by slice**: a register whose `d` is a
//!   concatenation of `mux(c, v, q[slice])` parts, which a part-select
//!   write leaves, is split into one register per run of bits sharing a
//!   condition, each with its own enable; `split_by_slice` has why.
//! - **Enable extraction by slice, through multiplexers**: a register
//!   whose `d` still holds some of its own bits down a tree of
//!   multiplexers, concatenations and `case` `pmux`es — written in part
//!   under several conditions, or inside a `case` — is cut where the shape
//!   of `d` changes and each run given the enable and value
//!   [`hold_split`] would give a whole register; `split_by_hold` has why.
//! - A register whose `d` is its own `q` never changes: it is replaced by
//!   its initial value, its reset value when both agree, or `x`
//!   (don't-care) when it has neither.
//! - A register whose `d` is a constant `K` is replaced by `K` when its
//!   reset value (if any) is `K` and every known initial bit agrees with
//!   `K`. Unknown initial bits are don't-cares before the first clock.
//! - A register whose `q` nothing reads is removed.
//! - Two registers with the same kind, inputs, attributes and initial
//!   value are merged; the second's `q` becomes an alias assign.
//!
//! The last three are the destructive ones, and a register that
//! [`crate::synth::keep`] calls kept — by its own attribute or by one on
//! the net its `q` drives, which is where a `(* keep *)` on a Verilog `reg`
//! lands — is exempt from all three. It is still canonicalised by the rules
//! above it, since those leave the same flip-flop on the same net.

use std::collections::{HashMap, HashSet};

use crate::diag::Diagnostics;
use crate::ir::{
    Assign, AttrValue, Attrs, BinaryOp, Cell, CellId, CellKind, Const, ExprId, ExprKind, Lvalue,
    Module, Name, Net, NetId, NetKind, Reset, Type, UnaryOp,
};
use crate::logic::Bit;
use crate::source::Span;
use crate::synth::keep::cell_is_kept;
use crate::synth::opt::{expr_net_refs, root_net_refs};
use crate::synth::util::{
    coerce, is_port, mk, mk_and, mk_concat, mk_const, mk_net, mk_not, mk_or, mk_or_tree, mk_slice,
    mk_unary, same_expr,
};
use crate::synth::{Pass, PassStats};

/// The flip-flop optimisation pass; see the module docs.
#[derive(Debug, Default, Clone, Copy)]
pub struct FfOpt;

impl Pass for FfOpt {
    fn name(&self) -> &'static str {
        "ff_opt"
    }

    fn run(&self, m: &mut Module, _diags: &mut Diagnostics) -> PassStats {
        let mut stats = PassStats::default();
        let ids: Vec<CellId> = m
            .cells
            .iter()
            .filter(|(_, c)| matches!(c.kind, CellKind::Dff { .. }))
            .map(|(id, _)| id)
            .collect();
        let pmuxes: HashMap<NetId, CellId> = m
            .cells
            .iter()
            .filter(|(_, c)| c.kind == CellKind::Pmux)
            .filter_map(|(id, c)| Some((c.output("y")?, id)))
            .collect();
        let mut names: Option<Names> = None;
        let mut constants: Vec<(CellId, Const)> = Vec::new();
        let mut work = ids;
        while let Some(id) = work.pop() {
            // A kept register is still canonicalised: a constant enable is
            // dropped and an enable or synchronous reset is lifted out of
            // its `d` mux, which leaves the same flip-flop driving the same
            // net. What it never does is stop being a flip-flop, so the one
            // outcome it refuses is becoming a constant — or several.
            let kept = cell_is_kept(m, &m.cells[id]);
            loop {
                match step(m, id, &mut stats) {
                    Step::Again => {}
                    Step::Done => {
                        if !kept {
                            let names = names.get_or_insert_with(|| Names::of(m));
                            let split = split_by_reset(m, id, names, &mut stats);
                            if split.is_empty() {
                                let sliced = split_by_slice(m, id, &pmuxes, names, &mut stats);
                                if sliced.is_empty() {
                                    work.extend(split_by_hold(m, id, &pmuxes, names, &mut stats));
                                } else {
                                    work.extend(sliced);
                                }
                            } else {
                                work.extend(split);
                            }
                        }
                        break;
                    }
                    Step::Constant(v) => {
                        if !kept {
                            constants.push((id, v));
                        }
                        break;
                    }
                }
            }
        }
        let mut doomed = Vec::new();
        for (id, value) in constants {
            let cell = &m.cells[id];
            let Some(q) = cell.output("q") else {
                continue;
            };
            let span = cell.span;
            let signed = m.nets[q].ty.is_signed();
            let e = mk_const(m, value.with_signed(signed), span);
            m.assigns.push(Assign {
                target: Lvalue::Net(q),
                value: e,
                delay: None,
                attrs: Attrs::new(),
                span,
            });
            doomed.push(id);
            stats.bump("constant registers", 1);
        }
        m.cells.retain(|id, _| !doomed.contains(&id));
        stats.bump("unused registers removed", remove_unused(m));
        stats.bump("registers merged", merge_duplicates(m));
        stats
    }
}

/// **What a register loads, as Vivado's synthesis reads it**: two rules
/// [`FfOpt`] does not have, which see through the nets between a register
/// and the logic that feeds it. Not part of [`FfOpt`], so a flow that does not
/// ask for them builds what it did; the FPGA flow asks for them for the 7
/// series under `--synthesis vivado` ([`super::super::SynthOptions::register_loads`]).
///
/// - **A hold behind a net is an enable.** `d` a net that is `c ? v : q`, a
///   multiplexer cell or a whole-net assignment, with `q` the register's own
///   output, is the enable `c` and `d = v`. [`FfOpt`] lifts a hold only when it
///   is written into `d` itself, and a hold read by other logic too stays a
///   net: `wptr_next = do_write ? wptr_inc : wptr`, which the analyser FIFO's
///   flags read as well as its pointer, was a table on each of the pointer's
///   fifteen bits where Vivado has the clock enable alone.
/// - **What a register loads where its enable is low is a don't-care.** A
///   register with an enable `en` loads `d` only on a cycle `en` is high, so a
///   multiplexer in `d` whose select `en` high decides is that arm alone:
///   `en = c & e2` with `d = c ? v : w` loads `v` whenever it loads at all.
///   Process lowering leaves exactly this behind a `for` loop over part
///   selects inside an `if`: the arm for the `if` failing is the register's
///   own bits rearranged by the loop's partial updates, which is not the
///   register's `q` and so not the hold [`FfOpt`] lifts, though the enable it
///   lifted from the `if` around it already says the arm is never loaded. On
///   the Husky's `sad` that arm was a lookup table on each of 256 bits of its
///   reference samples, and kept the shift register from being one: every
///   multiplexer of `d` — through concatenations, slices and other
///   multiplexers — whose one-bit select a conjunct of `en` implies, or whose
///   select's complement one does, becomes the arm that conjunct chooses.
///
/// Neither changes what the register holds on any cycle: its next value
/// `en ? d : q` is the same function of every input and of `q` before and
/// after, which is how the post-synthesis proof (`synth::verify`) reads a
/// register with an enable, so that proof covers both.
#[derive(Debug, Default, Clone, Copy)]
pub struct RegisterLoads;

impl Pass for RegisterLoads {
    fn name(&self) -> &'static str {
        "register_loads"
    }

    fn run(&self, m: &mut Module, _diags: &mut Diagnostics) -> PassStats {
        let mut stats = PassStats::default();
        let ids: Vec<CellId> = m
            .cells
            .iter()
            .filter(|(_, c)| matches!(c.kind, CellKind::Dff { .. }) && !cell_is_kept(m, c))
            .map(|(id, _)| id)
            .collect();
        if ids.is_empty() {
            return stats;
        }
        let gates = Gates::of(m);
        for id in ids {
            let CellKind::Dff {
                clk_pos,
                has_enable,
                reset,
            } = m.cells[id].kind.clone()
            else {
                continue;
            };
            let (Some(q), Some(d)) = (m.cells[id].output("q"), m.cells[id].input("d")) else {
                continue;
            };
            let span = m.cells[id].span;
            // A hold behind a net.
            if let ExprKind::Net(n) = m.expr(d).kind
                && n != q
                && let Some(&(c, t, f)) = gates.mux.get(&n)
                && m.expr(c).ty.is_bit()
            {
                let own = |e: ExprId| m.expr(e).kind == ExprKind::Net(q);
                let pick = if own(f) && !own(t) {
                    Some((c, t))
                } else if own(t) && !own(f) {
                    Some((mk_not(m, c, span), f))
                } else {
                    None
                };
                if let Some((c, v)) = pick
                    && m.expr(v).ty == m.nets[q].ty
                {
                    let en = match (has_enable, m.cells[id].input("en")) {
                        (true, Some(e)) => mk_and(m, e, c, span),
                        _ => c,
                    };
                    set_input(m, id, "d", Some(v));
                    set_input(m, id, "en", Some(en));
                    m.cells[id].kind = CellKind::Dff {
                        clk_pos,
                        has_enable: true,
                        reset,
                    };
                    stats.bump("enables lifted through a net", 1);
                    // The don't-cares wait for the next round, with the
                    // enable this made.
                    continue;
                }
            }
            if !has_enable {
                continue;
            }
            let (Some(d), Some(en)) = (m.cells[id].input("d"), m.cells[id].input("en")) else {
                continue;
            };
            let mut facts = Vec::new();
            gates.conjuncts(m, en, DONT_CARE_DEPTH, &mut facts);
            let mut memo = HashMap::new();
            let pruned = gates.prune(m, d, &facts, PRUNE_DEPTH, &mut memo);
            if pruned != d && m.expr(pruned).ty == m.expr(d).ty {
                set_input(m, id, "d", Some(pruned));
                stats.bump("loads simplified under the enable", 1);
            }
        }
        stats
    }
}

/// How far [`RegisterLoads`] looks into an enable and a select.
const DONT_CARE_DEPTH: u32 = 16;

/// How far [`RegisterLoads`] follows `d` down: a `for` loop over part
/// selects nests a multiplexer, a concatenation and a slice per iteration,
/// and `sad`'s reference samples are 32 iterations of 8 bits. Each node is
/// rewritten once whatever the depth.
const PRUNE_DEPTH: u32 = 512;

/// How deep [`Gates::same`] compares two conditions.
const SAME_DEPTH: u32 = 6;

/// The logic cells of a module seen as the expressions they compute, so that
/// [`RegisterLoads`] reads `and`, `or`, `not` and `mux` cells as it reads
/// the same operators in an expression tree: process lowering makes both.
struct Gates {
    /// A one-bit `and`/`or` cell's output: whether it is an `or`, and its two
    /// operands.
    binary: HashMap<NetId, (bool, ExprId, ExprId)>,
    /// A one-bit `not` cell's output and its operand.
    not: HashMap<NetId, ExprId>,
    /// A multiplexer cell's output: its select, the arm the select high
    /// picks and the other. Only one whose arms are the net's own width,
    /// since anything else would change a parent's type.
    mux: HashMap<NetId, (ExprId, ExprId, ExprId)>,
}

impl Gates {
    fn of(m: &Module) -> Gates {
        let mut gates = Gates {
            binary: HashMap::new(),
            not: HashMap::new(),
            mux: HashMap::new(),
        };
        for (_, c) in m.cells.iter() {
            let Some(y) = c.output("y") else {
                continue;
            };
            let width = m.nets[y].ty.width();
            let bit = |e: ExprId| m.expr(e).ty.is_bit();
            match c.kind {
                CellKind::And | CellKind::Or if width == Some(1) => {
                    if let (Some(a), Some(b)) = (c.input("a"), c.input("b"))
                        && bit(a)
                        && bit(b)
                    {
                        gates.binary.insert(y, (c.kind == CellKind::Or, a, b));
                    }
                }
                CellKind::Not if width == Some(1) => {
                    if let Some(a) = c.input("a")
                        && bit(a)
                    {
                        gates.not.insert(y, a);
                    }
                }
                CellKind::Mux => {
                    if let (Some(s), Some(a), Some(b)) = (c.input("s"), c.input("a"), c.input("b"))
                        && m.expr(a).ty.width() == width
                        && m.expr(b).ty.width() == width
                    {
                        gates.mux.insert(y, (s, b, a));
                    }
                }
                _ => {}
            }
        }
        // A net one whole-net assignment drives is the expression assigned.
        let mut assigned: HashMap<NetId, Option<ExprId>> = HashMap::new();
        for a in &m.assigns {
            for n in a.target.nets() {
                let value = match a.target {
                    Lvalue::Net(t) if t == n && a.delay.is_none() => Some(a.value),
                    _ => None,
                };
                assigned.entry(n).and_modify(|v| *v = None).or_insert(value);
            }
        }
        for (n, value) in assigned {
            let Some(v) = value else {
                continue;
            };
            if gates.binary.contains_key(&n)
                || gates.not.contains_key(&n)
                || gates.mux.contains_key(&n)
            {
                continue;
            }
            let width = m.nets[n].ty.width();
            if m.expr(v).ty.width() != width {
                continue;
            }
            let bit = |e: ExprId| m.expr(e).ty.is_bit();
            match m.expr(v).kind {
                ExprKind::Ternary { cond, then_, else_ }
                    if m.expr(then_).ty.width() == width && m.expr(else_).ty.width() == width =>
                {
                    gates.mux.insert(n, (cond, then_, else_));
                }
                ExprKind::Binary { op, lhs, rhs } if width == Some(1) && bit(lhs) && bit(rhs) => {
                    match op {
                        BinaryOp::And | BinaryOp::LogicAnd => {
                            gates.binary.insert(n, (false, lhs, rhs));
                        }
                        BinaryOp::Or | BinaryOp::LogicOr => {
                            gates.binary.insert(n, (true, lhs, rhs));
                        }
                        _ => {}
                    }
                }
                ExprKind::Unary {
                    op: UnaryOp::Not | UnaryOp::LogicNot,
                    expr,
                } if width == Some(1) && bit(expr) => {
                    gates.not.insert(n, expr);
                }
                _ => {}
            }
        }
        gates
    }

    /// The operands of `e` when it is a one-bit `and` (`or` when `want_or`),
    /// as an operator or as a cell.
    fn binary(&self, m: &Module, e: ExprId, want_or: bool) -> Option<(ExprId, ExprId)> {
        match m.expr(e).kind {
            ExprKind::Binary { op, lhs, rhs }
                if m.expr(lhs).ty.is_bit() && m.expr(rhs).ty.is_bit() =>
            {
                let is_or = matches!(op, BinaryOp::Or | BinaryOp::LogicOr);
                let is_and = matches!(op, BinaryOp::And | BinaryOp::LogicAnd);
                ((want_or && is_or) || (!want_or && is_and)).then_some((lhs, rhs))
            }
            ExprKind::Net(n) => match self.binary.get(&n) {
                Some(&(is_or, a, b)) if is_or == want_or => Some((a, b)),
                _ => None,
            },
            _ => None,
        }
    }

    /// The operand of `e` when it is a one-bit complement.
    fn negated(&self, m: &Module, e: ExprId) -> Option<ExprId> {
        match m.expr(e).kind {
            ExprKind::Unary {
                op: UnaryOp::Not | UnaryOp::LogicNot,
                expr,
            } if m.expr(expr).ty.is_bit() => Some(expr),
            ExprKind::Net(n) => self.not.get(&n).copied(),
            _ => None,
        }
    }

    /// True when the one-bit `a` and `b` are one condition: one expression or
    /// net, or the same `and`, `or` or `not` — as an operator or a cell, the
    /// logical and bitwise forms alike — over operands that are, `depth`
    /// levels down. The enable and a select it decides may be two copies of
    /// one condition, one a cell and one an expression, until
    /// [`super::Merge`] next runs. Commuted operands are not looked for.
    fn same(&self, m: &Module, a: ExprId, b: ExprId, depth: u32) -> bool {
        if a == b {
            return true;
        }
        if let (ExprKind::Net(p), ExprKind::Net(q)) = (&m.expr(a).kind, &m.expr(b).kind)
            && p == q
        {
            return true;
        }
        if depth == 0 {
            return false;
        }
        for want_or in [false, true] {
            match (self.binary(m, a, want_or), self.binary(m, b, want_or)) {
                (Some((l1, r1)), Some((l2, r2))) => {
                    return self.same(m, l1, l2, depth - 1) && self.same(m, r1, r2, depth - 1);
                }
                (None, None) => {}
                _ => return false,
            }
        }
        match (self.negated(m, a), self.negated(m, b)) {
            (Some(x), Some(y)) => self.same(m, x, y, depth - 1),
            _ => false,
        }
    }

    /// The one-bit terms whose conjunction `e` is.
    fn conjuncts(&self, m: &Module, e: ExprId, depth: u32, out: &mut Vec<ExprId>) {
        if depth > 0
            && let Some((a, b)) = self.binary(m, e, false)
        {
            self.conjuncts(m, a, depth - 1, out);
            self.conjuncts(m, b, depth - 1, out);
            return;
        }
        if m.expr(e).ty.is_bit() {
            out.push(e);
        }
    }

    /// True when `a` high makes `b` high, seen structurally: `b` is `a`, or
    /// an `or` with a term `a` implies.
    fn implies(&self, m: &Module, a: ExprId, b: ExprId, depth: u32) -> bool {
        if self.same(m, a, b, SAME_DEPTH) {
            return true;
        }
        match self.binary(m, b, true) {
            Some((l, r)) if depth > 0 => {
                self.implies(m, a, l, depth - 1) || self.implies(m, a, r, depth - 1)
            }
            _ => false,
        }
    }

    /// What the terms `facts`, all high, say of the one-bit `c`: high, low,
    /// or nothing.
    fn decided(&self, m: &Module, c: ExprId, facts: &[ExprId]) -> Option<bool> {
        if facts
            .iter()
            .any(|&f| self.implies(m, f, c, DONT_CARE_DEPTH))
        {
            return Some(true);
        }
        if let Some(inner) = self.negated(m, c)
            && facts
                .iter()
                .any(|&f| self.implies(m, f, inner, DONT_CARE_DEPTH))
        {
            return Some(false);
        }
        if facts.iter().any(|&f| {
            self.negated(m, f)
                .is_some_and(|x| self.same(m, x, c, SAME_DEPTH))
        }) {
            return Some(false);
        }
        None
    }

    /// `e` with each multiplexer `facts` decide replaced by its chosen arm,
    /// through concatenations, slices and the multiplexers they do not
    /// decide; `e` itself when none is. See [`RegisterLoads`].
    fn prune(
        &self,
        m: &mut Module,
        e: ExprId,
        facts: &[ExprId],
        depth: u32,
        memo: &mut HashMap<ExprId, ExprId>,
    ) -> ExprId {
        if depth == 0 {
            return e;
        }
        if let Some(&done) = memo.get(&e) {
            return done;
        }
        let span = m.expr(e).span;
        let shape = match m.expr(e).kind.clone() {
            ExprKind::Net(n) => match self.mux.get(&n) {
                Some(&(cond, then_, else_)) => ExprKind::Ternary { cond, then_, else_ },
                None => ExprKind::Net(n),
            },
            kind => kind,
        };
        let out = match shape {
            ExprKind::Ternary { cond, then_, else_ } => {
                let choice = if m.expr(cond).ty.is_bit() {
                    self.decided(m, cond, facts)
                } else {
                    None
                };
                match choice {
                    Some(true) => self.prune(m, then_, facts, depth - 1, memo),
                    Some(false) => self.prune(m, else_, facts, depth - 1, memo),
                    None => {
                        let t = self.prune(m, then_, facts, depth - 1, memo);
                        let f = self.prune(m, else_, facts, depth - 1, memo);
                        if t == then_ && f == else_ {
                            e
                        } else {
                            mk(
                                m,
                                ExprKind::Ternary {
                                    cond,
                                    then_: t,
                                    else_: f,
                                },
                                span,
                            )
                        }
                    }
                }
            }
            ExprKind::Concat(parts) => {
                let new: Vec<ExprId> = parts
                    .iter()
                    .map(|&p| self.prune(m, p, facts, depth - 1, memo))
                    .collect();
                if new == parts {
                    e
                } else {
                    mk(m, ExprKind::Concat(new), span)
                }
            }
            ExprKind::Slice { base, hi, lo } => {
                let b = self.prune(m, base, facts, depth - 1, memo);
                if b == base {
                    e
                } else {
                    mk(m, ExprKind::Slice { base: b, hi, lo }, span)
                }
            }
            _ => e,
        };
        // A rewritten node of another type than the one it replaces would
        // change its parent's: keep the original then.
        let out = if m.expr(out).ty == m.expr(e).ty {
            out
        } else {
            e
        };
        memo.insert(e, out);
        out
    }
}

enum Step {
    Again,
    Done,
    Constant(Const),
}

fn const_of(m: &Module, id: ExprId) -> Option<&Const> {
    m.expr(id).as_const()
}

fn const_bit(m: &Module, id: ExprId) -> Option<bool> {
    let c = const_of(m, id)?;
    (c.width() == 1).then(|| c.bit(0).to_bool()).flatten()
}

fn init_of(m: &Module, q: NetId) -> Option<Const> {
    match m.nets[q].attrs.get("init")? {
        AttrValue::Const(c) => Some(c.clone()),
        _ => None,
    }
}

fn set_input(m: &mut Module, id: CellId, port: &str, value: Option<ExprId>) {
    let cell = &mut m.cells[id];
    cell.inputs.retain(|(n, _)| n.as_str() != port);
    if let Some(v) = value {
        cell.inputs.push((Name::new(port), v));
    }
    // Keep the canonical port order.
    const ORDER: [&str; 4] = ["clk", "d", "en", "rst"];
    cell.inputs.sort_by_key(|(n, _)| {
        ORDER
            .iter()
            .position(|p| *p == n.as_str())
            .unwrap_or(usize::MAX)
    });
}

fn step(m: &mut Module, id: CellId, stats: &mut PassStats) -> Step {
    let cell = m.cells[id].clone();
    let CellKind::Dff {
        clk_pos,
        has_enable,
        reset,
    } = cell.kind.clone()
    else {
        return Step::Done;
    };
    let (Some(q), Some(d)) = (cell.output("q"), cell.input("d")) else {
        return Step::Done;
    };
    let span = cell.span;
    let width = m.nets[q].ty.width().unwrap_or(0);
    let init = init_of(m, q);

    // Constant enable.
    if has_enable && let Some(en) = cell.input("en") {
        match const_bit(m, en) {
            Some(true) => {
                set_input(m, id, "en", None);
                m.cells[id].kind = CellKind::Dff {
                    clk_pos,
                    has_enable: false,
                    reset,
                };
                stats.bump("constant enables removed", 1);
                return Step::Again;
            }
            Some(false) => {
                let fb = mk_net(m, q, span);
                set_input(m, id, "d", Some(fb));
                set_input(m, id, "en", None);
                m.cells[id].kind = CellKind::Dff {
                    clk_pos,
                    has_enable: false,
                    reset,
                };
                stats.bump("constant enables removed", 1);
                return Step::Again;
            }
            None => {}
        }
    }

    // Constant reset.
    if let Some(r) = &reset
        && let Some(rst) = cell.input("rst")
        && let Some(level) = const_bit(m, rst)
    {
        let active = level == r.active_high;
        if !active {
            set_input(m, id, "rst", None);
            m.cells[id].kind = CellKind::Dff {
                clk_pos,
                has_enable,
                reset: None,
            };
            stats.bump("constant resets removed", 1);
            return Step::Again;
        }
        if r.asynchronous {
            return Step::Constant(r.value.clone());
        }
        let k = mk_const(m, r.value.clone(), span);
        set_input(m, id, "d", Some(k));
        set_input(m, id, "rst", None);
        set_input(m, id, "en", None);
        m.cells[id].kind = CellKind::Dff {
            clk_pos,
            has_enable: false,
            reset: None,
        };
        stats.bump("constant resets removed", 1);
        return Step::Again;
    }

    // Sync-reset extraction.
    if reset.is_none()
        && !has_enable
        && let ExprKind::Ternary { cond, then_, else_ } = m.expr(d).kind
    {
        let pick = if const_of(m, then_).is_some_and(|c| c.width() == width && c.is_fully_known()) {
            Some((then_, else_, true))
        } else if const_of(m, else_).is_some_and(|c| c.width() == width && c.is_fully_known()) {
            Some((else_, then_, false))
        } else {
            None
        };
        if let Some((k, rest, active_high)) = pick {
            let value = const_of(m, k).cloned().expect("constant branch");
            let (rst, active_high) = match m.expr(cond).kind {
                ExprKind::Unary {
                    op: UnaryOp::Not | UnaryOp::LogicNot,
                    expr,
                } if m.expr(expr).ty.is_bit() => (expr, !active_high),
                _ => (cond, active_high),
            };
            set_input(m, id, "d", Some(rest));
            set_input(m, id, "rst", Some(rst));
            m.cells[id].kind = CellKind::Dff {
                clk_pos,
                has_enable: false,
                reset: Some(Reset {
                    asynchronous: false,
                    active_high,
                    value,
                }),
            };
            stats.bump("sync resets extracted", 1);
            return Step::Again;
        }
    }

    // Enable extraction.
    if let ExprKind::Ternary { cond, then_, else_ } = m.expr(d).kind {
        let feedback = |e: ExprId| m.expr(e).kind == ExprKind::Net(q);
        let pick = if feedback(else_) {
            Some((cond, then_))
        } else if feedback(then_) {
            Some((mk_not(m, cond, span), else_))
        } else {
            None
        };
        if let Some((c, v)) = pick {
            let en = match (has_enable, cell.input("en")) {
                (true, Some(e)) => mk_and(m, e, c, span),
                _ => c,
            };
            set_input(m, id, "d", Some(v));
            set_input(m, id, "en", Some(en));
            m.cells[id].kind = CellKind::Dff {
                clk_pos,
                has_enable: true,
                reset,
            };
            stats.bump("enables extracted", 1);
            return Step::Again;
        }
        // The hold further down: `c ? v : (c2 ? v2 : q)`, which is what
        // `if (a) q <= x; else if (b) q <= y;` becomes once process
        // lowering has turned the chain round, enables on `c | c2` and
        // loads `c ? v : v2`.
        if let Feedback::Cond(c, v) = hold_split(m, d, q, HOLD_DEPTH) {
            let en = match (has_enable, cell.input("en")) {
                (true, Some(e)) => mk_and(m, e, c, span),
                _ => c,
            };
            set_input(m, id, "d", Some(v));
            set_input(m, id, "en", Some(en));
            m.cells[id].kind = CellKind::Dff {
                clk_pos,
                has_enable: true,
                reset,
            };
            stats.bump("enables extracted", 1);
            return Step::Again;
        }
    }

    // Feedback only: the register never changes.
    if m.expr(d).kind == ExprKind::Net(q) {
        let reset_value = reset.as_ref().map(|r| r.value.clone());
        return match (init, reset_value) {
            (Some(i), Some(r)) if i == r => Step::Constant(i),
            (Some(_), Some(_)) => Step::Done,
            (Some(i), None) => Step::Constant(i),
            (None, Some(r)) => Step::Constant(r),
            (None, None) => Step::Constant(Const::x(width)),
        };
    }

    // Constant data.
    if let Some(k) = const_of(m, d).cloned() {
        let reset_ok = reset.as_ref().is_none_or(|r| r.value == k);
        let init_ok = init
            .as_ref()
            .is_none_or(|i| i.width() == k.width() && k.wildcard_eq(i).bit(0) == Bit::One);
        if reset_ok && init_ok {
            return Step::Constant(k);
        }
    }
    Step::Done
}

/// The net and cell names a module already uses, collected once: asking
/// [`crate::synth::util::fresh_net_name`] per new register would rebuild
/// the set every time, and a register bank splits into thousands.
struct Names {
    nets: HashSet<String>,
    cells: HashSet<String>,
}

impl Names {
    fn of(m: &Module) -> Self {
        Self {
            nets: m
                .nets
                .values()
                .map(|n| n.name.as_str().to_owned())
                .collect(),
            cells: m
                .cells
                .values()
                .map(|c| c.name.as_str().to_owned())
                .collect(),
        }
    }

    fn fresh(taken: &mut HashSet<String>, base: &str) -> Name {
        let mut name = base.to_owned();
        let mut i = 2u32;
        while taken.contains(&name) {
            name = format!("{base}_{i}");
            i += 1;
        }
        taken.insert(name.clone());
        Name::new(name)
    }
}

/// What a run of a register's `d` does with the register's own bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    /// `cond ? value : q` (or, `inverted`, `cond ? q : value`).
    Load { cond: ExprId, inverted: bool },
    /// The register's own bits: these never change.
    Hold,
    /// Anything else, kept as it is.
    Other,
}

/// Contiguous bits of a register that share a [`Role`]; `parts` are the
/// values loaded (for [`Role::Load`]) or the `d` parts themselves, most
/// significant first.
struct Run {
    role: Role,
    lo: u32,
    width: u32,
    parts: Vec<ExprId>,
}

/// `d` seen through a one-arm `pmux` whose default is all `x`: the
/// default is a don't-care, so the cell is its arm, as `const_fold` takes
/// the other branch of a `mux` with an all-`x` one.
fn through_pmux(m: &Module, d: ExprId, pmuxes: &HashMap<NetId, CellId>) -> ExprId {
    let ExprKind::Net(n) = m.expr(d).kind else {
        return d;
    };
    let Some(&pm) = pmuxes.get(&n) else {
        return d;
    };
    let cell = &m.cells[pm];
    let (Some(a), Some(b), Some(s)) = (cell.input("a"), cell.input("b"), cell.input("s")) else {
        return d;
    };
    let undefined = const_of(m, a).is_some_and(|c| c.bits().iter().all(|b| *b == Bit::X));
    if undefined && m.expr(s).ty.width() == Some(1) {
        b
    } else {
        d
    }
}

fn flatten(m: &Module, e: ExprId, out: &mut Vec<ExprId>) {
    if let ExprKind::Concat(parts) = &m.expr(e).kind {
        for p in parts.clone() {
            flatten(m, p, out);
        }
    } else {
        out.push(e);
    }
}

/// True when `e` is bits `lo .. lo + width` of `q`, where they sit.
fn is_own_bits(m: &Module, e: ExprId, q: NetId, lo: u32, width: u32, total: u32) -> bool {
    match m.expr(e).kind {
        ExprKind::Net(n) => n == q && lo == 0 && width == total,
        ExprKind::Slice { base, hi, lo: l } => {
            m.expr(base).kind == ExprKind::Net(q) && l == lo && hi + 1 == lo + width
        }
        _ => false,
    }
}

/// **Enable extraction by slice.** A register whose `d` is a
/// concatenation of `cond ? value : q[slice]` parts — which is what a
/// part-select write, `r[i*8 +: 8] <= x`, lowers to — is split into one
/// register per run of bits that share a condition, each loading its
/// `value` under its own enable. Left whole, every bit's hold multiplexer
/// is a lookup table of its own; split, `d` is the value and the condition
/// is one enable for the run. A register written a byte at a time from a
/// bus is what every memory-mapped register bank is, and NewAE's Husky
/// gateware spent several thousand lookup tables on those multiplexers.
///
/// Returns the registers to look at again: the original, changed in
/// place, and any it was split into.
fn split_by_slice(
    m: &mut Module,
    id: CellId,
    pmuxes: &HashMap<NetId, CellId>,
    names: &mut Names,
    stats: &mut PassStats,
) -> Vec<CellId> {
    let cell = m.cells[id].clone();
    let CellKind::Dff {
        clk_pos,
        has_enable,
        reset,
    } = cell.kind.clone()
    else {
        return Vec::new();
    };
    let (Some(q), Some(d)) = (cell.output("q"), cell.input("d")) else {
        return Vec::new();
    };
    let Some(total) = m.nets[q].ty.width() else {
        return Vec::new();
    };
    let mut parts = Vec::new();
    flatten(m, through_pmux(m, d, pmuxes), &mut parts);
    // Most significant first; `lo` counts down from the top.
    let mut runs: Vec<Run> = Vec::new();
    let mut top = total;
    for p in parts {
        let Some(width) = m.expr(p).ty.width().filter(|w| *w > 0 && *w <= top) else {
            return Vec::new();
        };
        let lo = top - width;
        top = lo;
        let own = |e| is_own_bits(m, e, q, lo, width, total);
        let (role, value) = match m.expr(p).kind {
            ExprKind::Ternary { cond, then_, else_ } if own(else_) => (
                Role::Load {
                    cond,
                    inverted: false,
                },
                then_,
            ),
            ExprKind::Ternary { cond, then_, else_ } if own(then_) => (
                Role::Load {
                    cond,
                    inverted: true,
                },
                else_,
            ),
            _ if own(p) => (Role::Hold, p),
            _ => (Role::Other, p),
        };
        match runs.last_mut() {
            Some(r) if r.role == role => {
                r.lo = lo;
                r.width += width;
                r.parts.push(value);
            }
            _ => runs.push(Run {
                role,
                lo,
                width,
                parts: vec![value],
            }),
        }
    }
    if top != 0 || !runs.iter().any(|r| matches!(r.role, Role::Load { .. })) {
        return Vec::new();
    }
    let span = cell.span;
    let en = cell.input("en").filter(|_| has_enable);
    let rst = cell.input("rst");
    let pieces: Vec<Piece> = runs
        .iter()
        .map(|run| {
            let (d, en) = match run.role {
                Role::Load { cond, inverted } => {
                    let c = if inverted {
                        mk_not(m, cond, span)
                    } else {
                        cond
                    };
                    let en = match en {
                        Some(e) => mk_and(m, e, c, span),
                        None => c,
                    };
                    (Some(mk_concat(m, run.parts.clone(), span)), Some(en))
                }
                Role::Hold => (None, en),
                Role::Other => (Some(mk_concat(m, run.parts.clone(), span)), en),
            };
            let hi = run.lo + run.width - 1;
            Piece {
                lo: run.lo,
                width: run.width,
                d,
                en,
                reset: reset
                    .as_ref()
                    .map(|r| (slice_reset(r, hi, run.lo, total), rst)),
            }
        })
        .collect();
    let again = rebuild(m, id, &cell, clk_pos, pieces, names);
    if again.len() == 1 {
        stats.bump("enables extracted", 1);
    } else {
        stats.bump("registers split by enable", 1);
        stats.bump("enables extracted", again.len() as u64);
    }
    again
}

/// `r` for bits `hi..=lo` of a register `total` wide.
fn slice_reset(r: &Reset, hi: u32, lo: u32, total: u32) -> Reset {
    Reset {
        value: if lo == 0 && hi + 1 == total {
            r.value.clone()
        } else {
            r.value.slice(hi, lo)
        },
        ..r.clone()
    }
}

/// One register of the several [`rebuild`] makes of one.
struct Piece {
    lo: u32,
    width: u32,
    /// `d`; `None` holds the piece's own value.
    d: Option<ExprId>,
    en: Option<ExprId>,
    /// The reset and the expression driving it.
    reset: Option<(Reset, Option<ExprId>)>,
}

/// Replaces register `id` with `pieces`, which cover its bits from the
/// most significant down. One piece covering them all changes the
/// register in place and keeps its output net; several get a net each,
/// with the `init` value split between them, and the old output becomes
/// their concatenation. Returns the registers made.
fn rebuild(
    m: &mut Module,
    id: CellId,
    cell: &Cell,
    clk_pos: bool,
    pieces: Vec<Piece>,
    names: &mut Names,
) -> Vec<CellId> {
    let (Some(q), Some(clk)) = (cell.output("q"), cell.input("clk")) else {
        return Vec::new();
    };
    let span = cell.span;
    let whole = pieces.len() == 1;
    let init = init_of(m, q);
    let qname = m.nets[q].name.as_str().to_owned();
    let mut outs: Vec<ExprId> = Vec::with_capacity(pieces.len());
    let mut again = Vec::with_capacity(pieces.len());
    for (i, piece) in pieces.into_iter().enumerate() {
        let hi = piece.lo + piece.width - 1;
        let out = if whole {
            q
        } else {
            let net = add_wire_named(
                m,
                Names::fresh(&mut names.nets, &format!("{qname}${}", piece.lo)),
                Type::bits(piece.width),
                span,
            );
            if let Some(c) = &init {
                m.nets[net]
                    .attrs
                    .set("init", AttrValue::Const(c.slice(hi, piece.lo)));
            }
            net
        };
        outs.push(mk_net(m, out, span));
        let d = piece.d.unwrap_or_else(|| mk_net(m, out, span));
        let mut inputs = vec![(Name::new("clk"), clk), (Name::new("d"), d)];
        if let Some(e) = piece.en {
            inputs.push((Name::new("en"), e));
        }
        let reset = piece.reset.map(|(r, rst)| {
            if let Some(rst) = rst {
                inputs.push((Name::new("rst"), rst));
            }
            r
        });
        let kind = CellKind::Dff {
            clk_pos,
            has_enable: piece.en.is_some(),
            reset,
        };
        let outputs = vec![(Name::new("q"), out)];
        if i == 0 {
            let c = &mut m.cells[id];
            c.kind = kind;
            c.inputs = inputs;
            c.outputs = outputs;
            again.push(id);
        } else {
            let name = Names::fresh(
                &mut names.cells,
                &format!("{}${}", cell.name.as_str(), piece.lo),
            );
            again.push(m.cells.push(Cell {
                name,
                kind,
                inputs,
                outputs,
                params: cell.params.clone(),
                attrs: cell.attrs.clone(),
                span,
            }));
        }
    }
    if !whole {
        m.nets[q].attrs.remove("init");
        let ty = m.nets[q].ty.clone();
        let joined = mk_concat(m, outs, span);
        let value = coerce(m, joined, &ty, span);
        m.assigns.push(Assign {
            target: Lvalue::Net(q),
            value,
            delay: None,
            attrs: Attrs::new(),
            span,
        });
    }
    again
}

/// How far [`known_bits`] looks into an expression.
const KNOWN_DEPTH: u32 = 6;

/// The value of each bit of `e` that does not depend on any net, least
/// significant first, looking `depth` operators down: through constants,
/// concatenations, slices, resizes, `not`, and a multiplexer whose arms
/// agree. `(c ? 0 : 1)` at eight bits is seven known zeros and an unknown,
/// which is what a counter that restarts at its increment has as `K`.
fn known_bits(m: &Module, e: ExprId, depth: u32) -> Vec<Option<bool>> {
    let expr = m.expr(e);
    let width = expr.ty.width().unwrap_or(0) as usize;
    let unknown = || vec![None; width];
    if depth == 0 {
        return unknown();
    }
    match &expr.kind {
        ExprKind::Const(c) => (0..c.width()).map(|i| c.bit(i).to_bool()).collect(),
        ExprKind::Concat(parts) => {
            let mut bits = Vec::with_capacity(width);
            for p in parts.iter().rev() {
                bits.extend(known_bits(m, *p, depth - 1));
            }
            if bits.len() == width { bits } else { unknown() }
        }
        ExprKind::Slice { base, hi, lo } => {
            let inner = known_bits(m, *base, depth - 1);
            match inner.get(*lo as usize..=*hi as usize) {
                Some(bits) if bits.len() == width => bits.to_vec(),
                _ => unknown(),
            }
        }
        ExprKind::Resize {
            expr: inner,
            width: w,
            signed,
        } => {
            let mut bits = known_bits(m, *inner, depth - 1);
            let fill = if *signed && m.expr(*inner).ty.is_signed() {
                bits.last().copied().flatten()
            } else {
                Some(false)
            };
            if bits.is_empty() {
                return unknown();
            }
            bits.resize(*w as usize, fill);
            bits
        }
        ExprKind::Unary {
            op: UnaryOp::Not,
            expr: inner,
        } => known_bits(m, *inner, depth - 1)
            .into_iter()
            .map(|b| b.map(|v| !v))
            .collect(),
        ExprKind::Ternary { then_, else_, .. } => {
            let (t, f) = (
                known_bits(m, *then_, depth - 1),
                known_bits(m, *else_, depth - 1),
            );
            if t.len() != width || f.len() != width {
                return unknown();
            }
            t.into_iter()
                .zip(f)
                .map(|(a, b)| if a == b { a } else { None })
                .collect()
        }
        _ => unknown(),
    }
}

/// True when `a` high makes `b` high, seen structurally: `b` is `a`, or
/// an `or` with a term `a` implies. An enable [`hold_split`] made is
/// `c | rest` for the arm on `c`, so a reset on `c` needs no `and` with it.
fn implies(m: &Module, a: ExprId, b: ExprId, depth: u32) -> bool {
    if a == b {
        return true;
    }
    match m.expr(b).kind {
        ExprKind::Binary {
            op: BinaryOp::Or | BinaryOp::LogicOr,
            lhs,
            rhs,
        } if depth > 0 => implies(m, a, lhs, depth - 1) || implies(m, a, rhs, depth - 1),
        _ => false,
    }
}

/// **Sync-reset extraction by slice, and under an enable.** The rule in
/// [`step`] takes `d = mux(c, K, rest)` as a reset only when all of `K` is
/// a constant and the register has no enable. A saturating counter that
/// restarts at `{0, inc}` has neither: `resetter ? {7'b0, inc} : count +
/// inc` under the enable `~&count` is eight multiplexers, one per bit, in
/// each of the Husky's 256 `esad` counters. Here the bits whose `K` is a
/// constant become a register of their own with that constant as a
/// synchronous reset, `d = rest`, and the rest keep the multiplexer.
///
/// An enable is kept, and the reset made `en & c`: the cell's reset has
/// priority over its enable, so a reset on `c` alone would fire on a
/// cycle the enable holds.
fn split_by_reset(
    m: &mut Module,
    id: CellId,
    names: &mut Names,
    stats: &mut PassStats,
) -> Vec<CellId> {
    let cell = m.cells[id].clone();
    let CellKind::Dff {
        clk_pos,
        has_enable,
        reset: None,
    } = cell.kind
    else {
        return Vec::new();
    };
    let (Some(q), Some(d)) = (cell.output("q"), cell.input("d")) else {
        return Vec::new();
    };
    let Some(total) = m.nets[q].ty.width() else {
        return Vec::new();
    };
    let ExprKind::Ternary { cond, then_, else_ } = m.expr(d).kind else {
        return Vec::new();
    };
    let known_in = |arm: ExprId| {
        let bits = known_bits(m, arm, KNOWN_DEPTH);
        (bits.len() == total as usize && bits.iter().any(Option::is_some)).then_some(bits)
    };
    let (bits, arm, rest, fires_high) = if let Some(b) = known_in(then_) {
        (b, then_, else_, true)
    } else if let Some(b) = known_in(else_) {
        (b, else_, then_, false)
    } else {
        return Vec::new();
    };
    let en = cell.input("en").filter(|_| has_enable);
    if en.is_none() && bits.iter().all(Option::is_some) {
        // The whole-register rule in `step`; it has already looked.
        return Vec::new();
    }
    let span = cell.span;
    // Runs of known and of other bits, most significant first: `(known,
    // lo, width)`.
    let mut runs: Vec<(bool, u32, u32)> = Vec::new();
    for bit in (0..total).rev() {
        let k = bits[bit as usize].is_some();
        match runs.last_mut() {
            Some(r) if r.0 == k => {
                r.1 = bit;
                r.2 += 1;
            }
            _ => runs.push((k, bit, 1)),
        }
    }
    let fire = if fires_high {
        cond
    } else {
        mk_not(m, cond, span)
    };
    let rst = match en {
        Some(e) if implies(m, fire, e, KNOWN_DEPTH) => fire,
        Some(e) => mk_and(m, e, fire, span),
        None => fire,
    };
    let whole = runs.len() == 1;
    let pieces: Vec<Piece> = runs
        .into_iter()
        .map(|(constant, lo, width)| {
            let hi = lo + width - 1;
            let cut = |m: &mut Module, e: ExprId| {
                if whole {
                    e
                } else {
                    mk_slice(m, e, hi, lo, span)
                }
            };
            let rest = cut(m, rest);
            if constant {
                let value = Const::from_bits(
                    &bits[lo as usize..=hi as usize]
                        .iter()
                        .map(|b| Bit::from(b.expect("a known run")))
                        .collect::<Vec<_>>(),
                );
                Piece {
                    lo,
                    width,
                    d: Some(rest),
                    en,
                    reset: Some((
                        Reset {
                            asynchronous: false,
                            active_high: true,
                            value,
                        },
                        Some(rst),
                    )),
                }
            } else {
                let k = cut(m, arm);
                let (t, e) = if fires_high { (k, rest) } else { (rest, k) };
                Piece {
                    lo,
                    width,
                    d: Some(mk(
                        m,
                        ExprKind::Ternary {
                            cond,
                            then_: t,
                            else_: e,
                        },
                        span,
                    )),
                    en,
                    reset: None,
                }
            }
        })
        .collect();
    let again = rebuild(m, id, &cell, clk_pos, pieces, names);
    stats.bump("sync resets extracted", 1);
    if again.len() > 1 {
        stats.bump("registers split by reset", 1);
    }
    again
}

fn add_wire_named(m: &mut Module, name: Name, ty: Type, span: Span) -> NetId {
    m.nets.push(Net {
        name,
        ty,
        kind: NetKind::Wire,
        attrs: Attrs::new(),
        span,
    })
}

/// How many multiplexers down [`hold_split`] looks for the register's
/// own value.
const HOLD_DEPTH: u32 = 4;

/// What a register's `d` does, seen as a tree of multiplexers.
enum Feedback {
    /// It is the register's own value: it holds.
    Hold,
    /// It never holds; the expression is unchanged.
    Load,
    /// It loads `value` when `en` is high and holds otherwise.
    Cond(ExprId, ExprId),
}

/// Splits `e`, the `d` of the register driving `q`, into an enable and
/// the value loaded under it, when the register's own value is one of the
/// leaves of a multiplexer tree at most `depth` deep. The hold leaves
/// become don't-cares of the value, since the enable is low wherever they
/// would have been chosen.
fn hold_split(m: &mut Module, e: ExprId, q: NetId, depth: u32) -> Feedback {
    if m.expr(e).kind == ExprKind::Net(q) {
        return Feedback::Hold;
    }
    let ExprKind::Ternary { cond, then_, else_ } = m.expr(e).kind else {
        return Feedback::Load;
    };
    if depth == 0 {
        return Feedback::Load;
    }
    let span = m.expr(e).span;
    let t = hold_split(m, then_, q, depth - 1);
    let f = hold_split(m, else_, q, depth - 1);
    let mux = |m: &mut Module, a, b| {
        mk(
            m,
            ExprKind::Ternary {
                cond,
                then_: a,
                else_: b,
            },
            span,
        )
    };
    match (t, f) {
        (Feedback::Hold, Feedback::Hold) => Feedback::Hold,
        (Feedback::Load, Feedback::Load) => Feedback::Load,
        (Feedback::Load, Feedback::Hold) => Feedback::Cond(cond, then_),
        (Feedback::Hold, Feedback::Load) => Feedback::Cond(mk_not(m, cond, span), else_),
        (Feedback::Cond(en, v), Feedback::Hold) => Feedback::Cond(mk_and(m, cond, en, span), v),
        (Feedback::Hold, Feedback::Cond(en, v)) => {
            let off = mk_not(m, cond, span);
            Feedback::Cond(mk_and(m, off, en, span), v)
        }
        (Feedback::Load, Feedback::Cond(en, v)) => {
            let value = mux(m, then_, v);
            Feedback::Cond(mk_or(m, cond, en, span), value)
        }
        (Feedback::Cond(en, v), Feedback::Load) => {
            let value = mux(m, v, else_);
            let off = mk_not(m, cond, span);
            Feedback::Cond(mk_or(m, off, en, span), value)
        }
        (Feedback::Cond(e1, v1), Feedback::Cond(e2, v2)) => {
            let en = mux(m, e1, e2);
            let value = mux(m, v1, v2);
            Feedback::Cond(en, value)
        }
    }
}

/// What bits `s .. s + w` of a register's `d` do with the register's own
/// bits, as [`hold_split`] sees a whole one.
#[derive(Clone, Copy, Debug)]
enum View {
    /// They are the register's own bits, where they sit.
    Hold,
    /// They are `x`: whatever the register does there is allowed.
    DontCare,
    /// They never hold; the value, `w` bits.
    Load(ExprId),
    /// They load the value (`w` bits) when the enable is high and hold
    /// otherwise.
    Cond(ExprId, ExprId),
}

/// The register [`split_by_hold`] looks at, and what bounds the work.
struct HoldCtx<'a> {
    q: NetId,
    pmuxes: &'a HashMap<NetId, CellId>,
    /// Nodes visited, counted down; at zero the register is left alone.
    budget: usize,
    memo: HashMap<(ExprId, i64, u32, u32), View>,
    names: &'a mut Names,
    /// What [`hold_cuts`] has walked, and the boundaries it found.
    seen: HashSet<(ExprId, i64, i64, i64)>,
    cuts: Vec<i64>,
}

/// How many expression nodes [`split_by_hold`] visits for one register
/// before it gives up and leaves it as it is.
const HOLD_BUDGET: usize = 200_000;

/// How many bits of an expression, in register positions, a node covers.
fn width_of(m: &Module, e: ExprId) -> Option<u32> {
    m.expr(e).ty.width()
}

/// Where the parts of `e` (its bit 0 at register bit `off`) begin and end
/// inside `lo .. hi`: the boundaries of every concatenation and slice down
/// the multiplexer trees of `d`, which are where its bits stop sharing one
/// shape. `None` past the budget.
fn hold_cuts(
    m: &Module,
    ctx: &mut HoldCtx<'_>,
    e: ExprId,
    off: i64,
    lo: i64,
    hi: i64,
) -> Option<()> {
    let ew = width_of(m, e)?;
    let w = i64::from(ew);
    let (lo, hi) = (lo.max(off), hi.min(off + w));
    if lo >= hi || !ctx.seen.insert((e, off, lo, hi)) {
        return Some(());
    }
    ctx.budget = ctx.budget.checked_sub(1)?;
    match &m.expr(e).kind {
        ExprKind::Concat(parts) => {
            let mut at = off + w;
            for p in parts.clone() {
                let pw = i64::from(width_of(m, p)?);
                at -= pw;
                for c in [at, at + pw] {
                    if c > lo && c < hi {
                        ctx.cuts.push(c);
                    }
                }
                hold_cuts(m, ctx, p, at, lo, hi)?;
            }
        }
        ExprKind::Slice { base, lo: l, .. } => {
            hold_cuts(m, ctx, *base, off - i64::from(*l), lo, hi)?;
        }
        ExprKind::Ternary { then_, else_, .. } => {
            let (t, f) = (*then_, *else_);
            hold_cuts(m, ctx, t, off, lo, hi)?;
            hold_cuts(m, ctx, f, off, lo, hi)?;
        }
        ExprKind::Resize { expr, .. } if width_of(m, *expr) == Some(ew) => {
            hold_cuts(m, ctx, *expr, off, lo, hi)?;
        }
        ExprKind::Net(n) if *n != ctx.q => {
            let Some(&pm) = ctx.pmuxes.get(n) else {
                return Some(());
            };
            let cell = &m.cells[pm];
            let (Some(a), Some(b), Some(s)) = (cell.input("a"), cell.input("b"), cell.input("s"))
            else {
                return Some(());
            };
            let arms = i64::from(width_of(m, s)?);
            hold_cuts(m, ctx, a, off, lo, hi)?;
            for i in 0..arms {
                hold_cuts(m, ctx, b, off - i * w, lo, hi)?;
            }
        }
        _ => {}
    }
    Some(())
}

/// Bits `s .. s + w` of `e`, whose bit 0 is at register bit `off`, seen as
/// a [`View`]. `None` past the budget.
fn hold_view(
    m: &mut Module,
    ctx: &mut HoldCtx<'_>,
    e: ExprId,
    off: i64,
    s: u32,
    w: u32,
) -> Option<View> {
    if let Some(v) = ctx.memo.get(&(e, off, s, w)) {
        return Some(*v);
    }
    ctx.budget = ctx.budget.checked_sub(1)?;
    let ew = width_of(m, e)?;
    let at = i64::from(s) - off;
    let Ok(at) = u32::try_from(at) else {
        return None;
    };
    if at + w > ew {
        return None;
    }
    let span = m.expr(e).span;
    let whole = |m: &mut Module| -> ExprId {
        if at == 0 && w == ew {
            e
        } else {
            mk_slice(m, e, at + w - 1, at, span)
        }
    };
    let view = match m.expr(e).kind.clone() {
        ExprKind::Net(n) if n == ctx.q && off == 0 => View::Hold,
        ExprKind::Const(c) => {
            if (at..at + w).all(|b| c.bit(b) == Bit::X) {
                View::DontCare
            } else {
                View::Load(whole(m))
            }
        }
        ExprKind::Slice { base, lo, .. } => hold_view(m, ctx, base, off - i64::from(lo), s, w)?,
        ExprKind::Resize { expr, .. } if width_of(m, expr) == Some(ew) => {
            hold_view(m, ctx, expr, off, s, w)?
        }
        ExprKind::Concat(parts) => {
            let mut top = ew;
            let mut found = None;
            for p in parts {
                let pw = width_of(m, p)?;
                top -= pw;
                if at >= top && at + w <= top + pw {
                    found = Some((p, top));
                    break;
                }
            }
            match found {
                Some((p, plo)) => hold_view(m, ctx, p, off + i64::from(plo), s, w)?,
                None => View::Load(whole(m)),
            }
        }
        ExprKind::Ternary { cond, then_, else_ } => {
            let t = hold_view(m, ctx, then_, off, s, w)?;
            let f = hold_view(m, ctx, else_, off, s, w)?;
            combine(m, cond, t, f, span)
        }
        ExprKind::Net(n) if n != ctx.q && ctx.pmuxes.contains_key(&n) => {
            hold_pmux(m, ctx, e, ctx.pmuxes[&n], off, s, w)?
        }
        _ => View::Load(whole(m)),
    };
    ctx.memo.insert((e, off, s, w), view);
    Some(view)
}

/// `cond ? t : f` of two views.
fn combine(m: &mut Module, cond: ExprId, t: View, f: View, span: Span) -> View {
    // A choice between one value twice is that value: the arms of a write
    // in part are often the same bits of the same source.
    let mux = |m: &mut Module, a: ExprId, b: ExprId| {
        if a == b || same_expr(m, a, b, 8) {
            return a;
        }
        mk(
            m,
            ExprKind::Ternary {
                cond,
                then_: a,
                else_: b,
            },
            span,
        )
    };
    match (t, f) {
        (View::DontCare, x) | (x, View::DontCare) => x,
        (View::Hold, View::Hold) => View::Hold,
        (View::Load(a), View::Load(b)) => View::Load(mux(m, a, b)),
        (View::Load(v), View::Hold) => View::Cond(cond, v),
        (View::Hold, View::Load(v)) => View::Cond(mk_not(m, cond, span), v),
        (View::Cond(en, v), View::Hold) => View::Cond(mk_and(m, cond, en, span), v),
        (View::Hold, View::Cond(en, v)) => {
            let off = mk_not(m, cond, span);
            View::Cond(mk_and(m, off, en, span), v)
        }
        (View::Load(a), View::Cond(en, v)) => {
            let value = mux(m, a, v);
            View::Cond(mk_or(m, cond, en, span), value)
        }
        (View::Cond(en, v), View::Load(b)) => {
            let value = mux(m, v, b);
            let off = mk_not(m, cond, span);
            View::Cond(mk_or(m, off, en, span), value)
        }
        (View::Cond(e1, v1), View::Cond(e2, v2)) => {
            let en = mux(m, e1, e2);
            let value = mux(m, v1, v2);
            View::Cond(en, value)
        }
    }
}

/// Bits `s .. s + w` of a `pmux`'s output `e` (bit 0 at register bit
/// `off`), the `pmux` of a parallel `case`. When an arm holds, the bits
/// load under the OR of the other arms' selects (each with its own
/// enable, where it has one) and the value is a `pmux` of those bits of
/// the arms that load, a holding arm's bits a don't-care: what was a
/// choice per bit between the register and its new value becomes an
/// enable for the bits and their value. A `case` whose arms never hold is
/// left as the one `pmux` it was.
fn hold_pmux(
    m: &mut Module,
    ctx: &mut HoldCtx<'_>,
    e: ExprId,
    pm: CellId,
    off: i64,
    s: u32,
    w: u32,
) -> Option<View> {
    let cell = &m.cells[pm];
    let (a, b, sel) = (cell.input("a")?, cell.input("b")?, cell.input("s")?);
    let span = cell.span;
    let yw = i64::from(width_of(m, e)?);
    let arms = width_of(m, sel)?;
    let default = hold_view(m, ctx, a, off, s, w)?;
    let mut views = Vec::with_capacity(arms as usize);
    for i in 0..arms {
        views.push(hold_view(m, ctx, b, off - i64::from(i) * yw, s, w)?);
    }
    let holds = |v: &View| matches!(v, View::Hold | View::Cond(..));
    if !holds(&default) && !views.iter().any(holds) {
        let at = u32::try_from(i64::from(s) - off).ok()?;
        return Some(View::Load(mk_slice(m, e, at + w - 1, at, span)));
    }
    // The enable: an arm's select and its own enable, the default's when
    // no select is set — or, where fewer arms hold than load, the
    // complement of the arms that hold. A `case` of twenty arms of which
    // one keeps a bit (an 8-bit register whose shift right keeps its sign)
    // holds on one select, where loading is the OR of nineteen: the first
    // is the enable the register then gets, the second was a cone as large
    // as the `case` for a bit. The selects are one-hot or the `pmux` is
    // `x`, so the two agree wherever the result is not a don't-care.
    let loads = views
        .iter()
        .chain(std::iter::once(&default))
        .filter(|v| matches!(v, View::Load(_) | View::Cond(..)))
        .count();
    let holding = views
        .iter()
        .chain(std::iter::once(&default))
        .filter(|v| matches!(v, View::Hold | View::Cond(..)))
        .count();
    let complement = holding < loads;
    // The arms that load (or hold, for the complement) whatever the bits
    // are (`plain`) apart from those under an enable of their own
    // (`gated`, grouped by that enable): the runs of one register share
    // the first, and built apart it is one tree for all of them, which
    // structural hashing then merges. Arms under one enable — a write
    // after the `case`, which every arm that does not write the register
    // leaves in place — are the OR of their selects under it, not an AND
    // an arm.
    let mut plain = Vec::new();
    let mut gated: Vec<(ExprId, Vec<ExprId>)> = Vec::new();
    let mut gate = |en: ExprId, pick: ExprId| match gated.iter_mut().find(|(e, _)| *e == en) {
        Some((_, picks)) => picks.push(pick),
        None => gated.push((en, vec![pick])),
    };
    for (i, v) in (0u32..).zip(views.iter()) {
        let pick = mk_slice(m, sel, i, i, span);
        match (v, complement) {
            (View::Load(_), false) | (View::Hold, true) => plain.push(pick),
            (View::Cond(en, _), _) => gate(*en, pick),
            _ => {}
        }
    }
    let default_counts = match default {
        View::Load(_) => !complement,
        View::Hold => complement,
        View::Cond(..) => true,
        View::DontCare => false,
    };
    if default_counts {
        let any = mk_unary(m, UnaryOp::ReduceOr, sel, span);
        let none = mk_not(m, any, span);
        match default {
            View::Cond(en, _) => gate(en, none),
            _ => plain.push(none),
        }
    }
    let mut terms = Vec::with_capacity(1 + gated.len());
    if !plain.is_empty() {
        terms.push(mk_or_tree(m, &plain, span));
    }
    for (en, picks) in gated {
        let any = mk_or_tree(m, &picks, span);
        let en = if complement { mk_not(m, en, span) } else { en };
        terms.push(mk_and(m, any, en, span));
    }
    let en = mk_or_tree(m, &terms, span);
    let en = if complement { mk_not(m, en, span) } else { en };
    // Every arm that loads loading one value — `rec_w[31:24]` in ten
    // states, or one state's word beside don't-cares — is that value, and
    // no `pmux` at all.
    let loads: Vec<ExprId> = views
        .iter()
        .chain(std::iter::once(&default))
        .filter_map(|v| match v {
            View::Load(x) | View::Cond(_, x) => Some(*x),
            View::Hold | View::DontCare => None,
        })
        .collect();
    if let Some(&first) = loads.first()
        && loads[1..]
            .iter()
            .all(|x| *x == first || same_expr(m, *x, first, 8))
    {
        return Some(View::Cond(en, first));
    }
    let value = |m: &mut Module, v: &View| match v {
        View::Load(x) | View::Cond(_, x) => *x,
        View::Hold | View::DontCare => mk_const(m, Const::x(w), span),
    };
    let a_value = value(m, &default);
    let arm_values: Vec<ExprId> = views.iter().rev().map(|v| value(m, v)).collect();
    let b_value = mk_concat(m, arm_values, span);
    let base = format!("{}$hold", m.nets[ctx.q].name);
    let y = add_wire_named(
        m,
        Names::fresh(&mut ctx.names.nets, &base),
        Type::bits(w),
        span,
    );
    let name = Names::fresh(&mut ctx.names.cells, &base);
    m.cells.push(Cell {
        name,
        kind: CellKind::Pmux,
        inputs: vec![
            (Name::new("a"), a_value),
            (Name::new("b"), b_value),
            (Name::new("s"), sel),
        ],
        outputs: vec![(Name::new("y"), y)],
        params: Attrs::new(),
        attrs: Attrs::new(),
        span,
    });
    Some(View::Cond(en, mk_net(m, y, span)))
}

/// **Enable extraction by slice, through multiplexers.** A register written
/// in part under one condition and in another part under another — `if
/// (a) r[7:0] <= x; if (b) r[15:8] <= y;`, or a `case` whose arms write
/// different fields — reaches here as one `d` that is a tree of
/// multiplexers over concatenations, some of whose bits are the
/// register's own: [`step`] took one enable for the whole register (the
/// OR of every write's condition) and left a choice per bit between the
/// bit and its new value. That is a lookup table a bit that holds
/// nothing; the H.264 decoder's intra stage spent some 800 of its 3 400
/// on them, and splitting its registers by hand in the RTL took them back
/// (`ip/video/h264_dec/README.md`, *The fifth round*).
///
/// Here the register is cut where the shape of `d` changes — at every
/// boundary of a concatenation or a slice down its multiplexer trees — and
/// each run of bits is seen as [`hold_split`] sees a whole register: an
/// enable and the value loaded under it, the holds don't-cares. Runs whose
/// enables are the same expression are one register again. A run whose
/// bits never hold keeps its value under the register's enable; one that
/// only holds keeps its bits. Nothing happens unless some run's hold was
/// taken out of its `d`.
///
/// Returns the registers to look at again, as [`split_by_slice`] does.
fn split_by_hold(
    m: &mut Module,
    id: CellId,
    pmuxes: &HashMap<NetId, CellId>,
    names: &mut Names,
    stats: &mut PassStats,
) -> Vec<CellId> {
    let cell = m.cells[id].clone();
    let CellKind::Dff {
        clk_pos,
        has_enable,
        reset,
    } = cell.kind.clone()
    else {
        return Vec::new();
    };
    let (Some(q), Some(d)) = (cell.output("q"), cell.input("d")) else {
        return Vec::new();
    };
    let Some(total) = m.nets[q].ty.width().filter(|w| *w > 0) else {
        return Vec::new();
    };
    let mut ctx = HoldCtx {
        q,
        pmuxes,
        budget: HOLD_BUDGET,
        memo: HashMap::new(),
        names,
        seen: HashSet::new(),
        cuts: vec![0, i64::from(total)],
    };
    if hold_cuts(m, &mut ctx, d, 0, 0, i64::from(total)).is_none() {
        return Vec::new();
    }
    let mut cuts = std::mem::take(&mut ctx.cuts);
    cuts.sort_unstable();
    cuts.dedup();
    // The views, most significant run first.
    let mut runs: Vec<(u32, u32, View)> = Vec::new();
    for pair in cuts.windows(2).rev() {
        let (Ok(lo), Ok(hi)) = (u32::try_from(pair[0]), u32::try_from(pair[1])) else {
            return Vec::new();
        };
        let Some(view) = hold_view(m, &mut ctx, d, 0, lo, hi - lo) else {
            return Vec::new();
        };
        runs.push((lo, hi - lo, view));
    }
    if !runs.iter().any(|(_, _, v)| matches!(v, View::Cond(..))) {
        return Vec::new();
    }
    let span = cell.span;
    let en = cell.input("en").filter(|_| has_enable);
    let rst = cell.input("rst");
    // Runs side by side with one enable are one register.
    let mut pieces: Vec<(u32, u32, Option<ExprId>, Vec<ExprId>)> = Vec::new();
    for (lo, width, view) in runs {
        let (load, value) = match view {
            View::Hold | View::DontCare => (None, None),
            View::Load(v) => (Some(None), Some(v)),
            View::Cond(c, v) => (Some(Some(c)), Some(v)),
        };
        if let Some((plo, pwidth, pen, values)) = pieces.last_mut() {
            let same = match (load, *pen, values.is_empty()) {
                (None, _, true) => true,
                (Some(None), None, false) => true,
                (Some(Some(c)), Some(p), false) => same_expr(m, c, p, 16),
                _ => false,
            };
            if same {
                *plo = lo;
                *pwidth += width;
                values.extend(value);
                continue;
            }
        }
        pieces.push((lo, width, load.flatten(), value.into_iter().collect()));
    }
    let pieces: Vec<Piece> = pieces
        .into_iter()
        .map(|(lo, width, c, values)| {
            let (d, en) = if values.is_empty() {
                (None, en)
            } else {
                let en = match (en, c) {
                    (Some(e), Some(c)) => Some(mk_and(m, e, c, span)),
                    (e, None) => e,
                    (None, c) => c,
                };
                (Some(mk_concat(m, values, span)), en)
            };
            let hi = lo + width - 1;
            Piece {
                lo,
                width,
                d,
                en,
                reset: reset.as_ref().map(|r| (slice_reset(r, hi, lo, total), rst)),
            }
        })
        .collect();
    let again = rebuild(m, id, &cell, clk_pos, pieces, names);
    stats.bump("registers split by hold", 1);
    stats.bump("enables extracted", again.len() as u64);
    again
}

/// Removes registers whose output nothing reads.
pub(crate) fn remove_unused(m: &mut Module) -> u64 {
    let expr_refs = expr_net_refs(m);
    let root_refs = root_net_refs(m);
    let mut doomed = Vec::new();
    for (id, cell) in m.cells.iter() {
        if !matches!(cell.kind, CellKind::Dff { .. }) || cell_is_kept(m, cell) {
            continue;
        }
        let Some(q) = cell.output("q") else {
            continue;
        };
        if is_port(m, q) {
            continue;
        }
        // The only root reference is this cell's own output.
        if expr_refs[q.index()] == 0 && root_refs[q.index()] == 1 {
            doomed.push(id);
        }
    }
    m.cells.retain(|id, _| !doomed.contains(&id));
    u64::try_from(doomed.len()).unwrap_or(u64::MAX)
}

/// Merges registers with identical kind, inputs, attributes and init.
fn merge_duplicates(m: &mut Module) -> u64 {
    type Key = (
        String,
        Vec<(Name, ExprId)>,
        Vec<(Name, AttrValue)>,
        Option<Const>,
    );
    let mut table: HashMap<Key, CellId> = HashMap::new();
    let mut doomed = Vec::new();
    let mut aliases = Vec::new();
    for (id, cell) in m.cells.iter() {
        if !matches!(cell.kind, CellKind::Dff { .. }) || cell_is_kept(m, cell) {
            continue;
        }
        let Some(q) = cell.output("q") else {
            continue;
        };
        let attrs: Vec<(Name, AttrValue)> = cell
            .attrs
            .iter()
            .chain(cell.params.iter())
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let key = (
            crate::synth::opt::merge::cell_kind_key(&cell.kind),
            cell.inputs.clone(),
            attrs,
            init_of(m, q),
        );
        match table.get(&key) {
            Some(rep) => {
                let keep = m.cells[*rep].output("q").expect("dff output");
                if m.nets[keep].ty == m.nets[q].ty {
                    aliases.push((q, keep, cell.span));
                    doomed.push(id);
                }
            }
            None => {
                table.insert(key, id);
            }
        }
    }
    for (dup, keep, span) in aliases {
        let value = mk_net(m, keep, span);
        m.assigns.push(Assign {
            target: Lvalue::Net(dup),
            value,
            delay: None,
            attrs: Attrs::new(),
            span,
        });
    }
    m.cells.retain(|id, _| !doomed.contains(&id));
    u64::try_from(doomed.len()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::Type;
    use crate::ir::builder::ModuleBuilder;
    use crate::synth::opt::testutil::{run, span};

    fn dff(
        b: &mut ModuleBuilder,
        name: &str,
        clk: ExprId,
        d: ExprId,
        q: NetId,
        en: Option<ExprId>,
        reset: Option<(Reset, ExprId)>,
    ) -> CellId {
        let mut inputs = vec![(Name::new("clk"), clk), (Name::new("d"), d)];
        if let Some(e) = en {
            inputs.push((Name::new("en"), e));
        }
        let reset = reset.map(|(r, rst)| {
            inputs.push((Name::new("rst"), rst));
            r
        });
        b.cell(
            name,
            CellKind::Dff {
                clk_pos: true,
                has_enable: en.is_some(),
                reset,
            },
            inputs,
            vec![(Name::new("q"), q)],
        )
    }

    #[test]
    fn extracts_reset_and_enable() {
        let mut b = ModuleBuilder::new("m", span());
        let clk = b.input("clk", Type::bit());
        let rst = b.input("rst", Type::bit());
        let en = b.input("en", Type::bit());
        let d = b.input("d", Type::bits(4));
        let q = b.output("q", Type::bits(4));
        let (clkn, rstn, enn, dn, qn) = (b.net(clk), b.net(rst), b.net(en), b.net(d), b.net(q));
        let zero = b.const_u64(4, 0);
        let inner = b.mux(enn, dn, qn);
        let nrst = b.lnot(rstn);
        let outer = b.mux(nrst, inner, zero);
        dff(&mut b, "ff", clkn, outer, q, None, None);
        let mut m = b.finish();
        let stats = run(&FfOpt, &mut m);
        assert_eq!(stats.get("sync resets extracted"), 1);
        assert_eq!(stats.get("enables extracted"), 1);
        assert!(
            m.to_text().contains(
                "cell ff dff pos en srst pos 4'd0 (clk=%clk, d=%d, en=%en, rst=%rst) -> (q=%q)"
            ),
            "{}",
            m.to_text()
        );
    }

    #[test]
    fn constant_registers_become_assigns() {
        let mut b = ModuleBuilder::new("m", span());
        let clk = b.input("clk", Type::bit());
        let rst = b.input("rst", Type::bit());
        let q1 = b.output("q1", Type::bits(4));
        let q2 = b.output("q2", Type::bits(4));
        let q3 = b.output("q3", Type::bits(4));
        let q4 = b.output("q4", Type::bits(4));
        let (clkn, rstn) = (b.net(clk), b.net(rst));
        let five = b.const_u64(4, 5);
        let r = Reset {
            asynchronous: false,
            active_high: true,
            value: Const::from_u64(5, 4),
        };
        dff(&mut b, "f1", clkn, five, q1, None, Some((r.clone(), rstn)));
        let q2n = b.net(q2);
        dff(&mut b, "f2", clkn, q2n, q2, None, Some((r, rstn)));
        let q3n = b.net(q3);
        b.net_attr(q3, "init", Const::from_u64(9, 4));
        dff(&mut b, "f3", clkn, q3n, q3, None, None);
        let one = b.const_bit(true);
        let ra = Reset {
            asynchronous: true,
            active_high: true,
            value: Const::from_u64(3, 4),
        };
        let q4n = b.net(q4);
        dff(&mut b, "f4", clkn, q4n, q4, None, Some((ra, one)));
        let mut m = b.finish();
        let stats = run(&FfOpt, &mut m);
        assert_eq!(stats.get("constant registers"), 4);
        let t = m.to_text();
        assert!(t.contains("assign %q1 = 4'd5"), "{t}");
        assert!(t.contains("assign %q2 = 4'd5"), "{t}");
        assert!(t.contains("assign %q3 = 4'd9"), "{t}");
        assert!(t.contains("assign %q4 = 4'd3"), "{t}");
        assert!(m.cells.is_empty());
    }

    #[test]
    fn constant_data_must_preserve_each_known_initial_bit() {
        for (data, folds) in [
            ("2'b00", false),
            ("2'bxx", false),
            ("2'b10", true),
            ("2'b11", true),
        ] {
            let mut b = ModuleBuilder::new("m", span());
            let clk = b.input("clk", Type::bit());
            let q = b.output("q", Type::bits(2));
            b.net_attr(q, "init", Const::parse_verilog("2'b1x").unwrap());
            let clk = b.net(clk);
            let d = b.constant(Const::parse_verilog(data).unwrap());
            dff(&mut b, "ff", clk, d, q, None, None);
            let mut m = b.finish();
            run(&FfOpt, &mut m);
            assert_eq!(m.cells.is_empty(), folds, "d = {data}\n{}", m.to_text());
        }
    }

    #[test]
    fn constant_controls_unused_and_duplicates() {
        let mut b = ModuleBuilder::new("m", span());
        let clk = b.input("clk", Type::bit());
        let d = b.input("d", Type::bits(4));
        let q1 = b.output("q1", Type::bits(4));
        let q2 = b.output("q2", Type::bits(4));
        let dead = b.add_net("dead", Type::bits(4));
        let (clkn, dn) = (b.net(clk), b.net(d));
        let one = b.const_bit(true);
        let zero = b.const_bit(false);
        let r = Reset {
            asynchronous: false,
            active_high: true,
            value: Const::from_u64(0, 4),
        };
        dff(
            &mut b,
            "f1",
            clkn,
            dn,
            q1,
            Some(one),
            Some((r.clone(), zero)),
        );
        dff(&mut b, "f2", clkn, dn, q2, None, None);
        dff(&mut b, "f3", clkn, dn, dead, Some(zero), None);
        let mut m = b.finish();
        let stats = run(&FfOpt, &mut m);
        assert_eq!(stats.get("constant enables removed"), 2);
        assert_eq!(stats.get("constant resets removed"), 1);
        assert_eq!(stats.get("registers merged"), 1);
        assert_eq!(stats.get("constant registers"), 1);
        let t = m.to_text();
        assert!(
            t.contains("cell f1 dff pos (clk=%clk, d=%d) -> (q=%q1)"),
            "{t}"
        );
        assert!(t.contains("assign %q2 = %q1"), "{t}");
        assert!(t.contains("assign %dead = 4'bxxxx"), "{t}");
    }

    #[test]
    fn removes_unused_registers() {
        let mut b = ModuleBuilder::new("m", span());
        let clk = b.input("clk", Type::bit());
        let d = b.input("d", Type::bits(4));
        let dead = b.add_net("dead", Type::bits(4));
        let (clkn, dn) = (b.net(clk), b.net(d));
        dff(&mut b, "f", clkn, dn, dead, None, None);
        let mut m = b.finish();
        let stats = run(&FfOpt, &mut m);
        assert_eq!(stats.get("unused registers removed"), 1);
        assert!(m.cells.is_empty());
    }

    /// The defect this pass was caught by: a `keep` written on a Verilog
    /// `reg` lands on the **net**, and reading only the cell's attributes
    /// deleted the flip-flop anyway. None of the three destructive rules may
    /// touch a register kept either way round, whichever vendor spelling
    /// asked for it.
    #[test]
    fn a_kept_register_is_never_folded_removed_or_merged() {
        for spelling in ["keep", "DONT_TOUCH", "mark_debug", "preserve"] {
            for on_the_cell in [false, true] {
                let mut b = ModuleBuilder::new("m", span());
                let clk = b.input("clk", Type::bit());
                let probe = b.output("probe", Type::bit());
                let twin_a = b.output("twin_a", Type::bit());
                let twin_b = b.output("twin_b", Type::bit());
                let dead = b.add_net("dead", Type::bit());
                let clkn = b.net(clk);
                let zero = b.const_bit(false);
                let cells = [
                    dff(&mut b, "probe", clkn, zero, probe, None, None),
                    dff(&mut b, "twin_a", clkn, zero, twin_a, None, None),
                    dff(&mut b, "twin_b", clkn, zero, twin_b, None, None),
                    dff(&mut b, "dead", clkn, zero, dead, None, None),
                ];
                for (i, net) in [probe, twin_a, twin_b, dead].into_iter().enumerate() {
                    if on_the_cell {
                        b.module_mut().cells[cells[i]].attrs.set(spelling, 1);
                    } else {
                        b.net_attr(net, spelling, 1);
                    }
                }
                let mut m = b.finish();
                let stats = run(&FfOpt, &mut m);
                let what = format!("{spelling}, on the cell: {on_the_cell}");
                assert_eq!(stats.get("constant registers"), 0, "{what}");
                assert_eq!(stats.get("unused registers removed"), 0, "{what}");
                assert_eq!(stats.get("registers merged"), 0, "{what}");
                assert_eq!(m.cells.len(), 4, "{what}\n{}", m.to_text());
            }
        }
    }

    /// A `keep` that is switched off keeps nothing, and neither does one
    /// spelled as a textual falsehood.
    #[test]
    fn a_keep_that_is_off_folds_as_usual() {
        for value in [AttrValue::Int(0), AttrValue::String("false".into())] {
            let mut b = ModuleBuilder::new("m", span());
            let clk = b.input("clk", Type::bit());
            let q = b.output("q", Type::bit());
            let clkn = b.net(clk);
            let zero = b.const_bit(false);
            dff(&mut b, "f", clkn, zero, q, None, None);
            b.net_attr(q, "keep", value.clone());
            let mut m = b.finish();
            let stats = run(&FfOpt, &mut m);
            assert_eq!(stats.get("constant registers"), 1, "{value}");
            assert!(m.cells.is_empty(), "{value}");
        }
    }

    /// Keeping a register does not stop it reaching a fabric's enable pin:
    /// lifting the mux out leaves the same flip-flop on the same net.
    #[test]
    fn a_kept_register_still_gives_up_its_enable_and_reset() {
        let mut b = ModuleBuilder::new("m", span());
        let clk = b.input("clk", Type::bit());
        let rst = b.input("rst", Type::bit());
        let en = b.input("en", Type::bit());
        let d = b.input("d", Type::bits(4));
        let q = b.output("q", Type::bits(4));
        let (clkn, rstn, enn, dn, qn) = (b.net(clk), b.net(rst), b.net(en), b.net(d), b.net(q));
        b.net_attr(q, "keep", 1);
        let zero = b.const_u64(4, 0);
        let inner = b.mux(enn, dn, qn);
        let nrst = b.lnot(rstn);
        let outer = b.mux(nrst, inner, zero);
        dff(&mut b, "ff", clkn, outer, q, None, None);
        let mut m = b.finish();
        let stats = run(&FfOpt, &mut m);
        assert_eq!(stats.get("sync resets extracted"), 1);
        assert_eq!(stats.get("enables extracted"), 1);
        assert!(
            m.to_text().contains(
                "cell ff dff pos en srst pos 4'd0 (clk=%clk, d=%d, en=%en, rst=%rst) -> (q=%q)"
            ),
            "{}",
            m.to_text()
        );
    }

    /// A register written a byte at a time is split by byte, each byte
    /// loading under its own condition: the shape a part-select write
    /// leaves, seen through the one-arm `pmux` process lowering puts round
    /// it. The second byte holds on its condition rather than loading on
    /// it, and the reset value and `init` are split with the bits.
    ///
    /// Without the split this register stays whole with every bit's hold
    /// multiplexer in `d`; with the polarity of the inverted arm wrong its
    /// enable would read `and(%we, %c0)`; with the reset or `init` taken
    /// from the wrong end, the byte values below would swap.
    #[test]
    fn a_register_written_a_byte_at_a_time_takes_an_enable_per_byte() {
        let mut b = ModuleBuilder::new("m", span());
        let clk = b.input("clk", Type::bit());
        let rst = b.input("rst", Type::bit());
        let we = b.input("we", Type::bit());
        let c1 = b.input("c1", Type::bit());
        let c0 = b.input("c0", Type::bit());
        let hi = b.input("hi", Type::bits(8));
        let lo = b.input("lo", Type::bits(8));
        let q = b.output("q", Type::bits(16));
        let arm = b.add_net("arm", Type::bits(16));
        let (clkn, rstn, wen, c1n, c0n) = (b.net(clk), b.net(rst), b.net(we), b.net(c1), b.net(c0));
        let (hin, lon, qn) = (b.net(hi), b.net(lo), b.net(q));
        b.net_attr(q, "init", Const::from_u64(0x1234, 16));
        let q_hi = b.slice(qn, 15, 8);
        let q_lo = b.slice(qn, 7, 0);
        let load_hi = b.mux(c1n, hin, q_hi);
        let load_lo = b.mux(c0n, q_lo, lon);
        let parts = b.concat(vec![load_hi, load_lo]);
        let undefined = b.expr(ExprKind::Const(Const::x(16)));
        b.cell(
            "pm",
            CellKind::Pmux,
            vec![
                (Name::new("a"), undefined),
                (Name::new("b"), parts),
                (Name::new("s"), wen),
            ],
            vec![(Name::new("y"), arm)],
        );
        let armn = b.net(arm);
        let r = Reset {
            asynchronous: false,
            active_high: true,
            value: Const::from_u64(0xabcd, 16),
        };
        dff(&mut b, "ff", clkn, armn, q, Some(wen), Some((r, rstn)));
        let mut m = b.finish();
        let stats = run(&FfOpt, &mut m);
        assert_eq!(stats.get("registers split by enable"), 1);
        let t = m.to_text();
        for line in [
            "cell ff dff pos en srst pos 8'd171 (clk=%clk, d=%hi, en=and(%we, %c1), rst=%rst) -> (q=%q$8)",
            "cell ff$0 dff pos en srst pos 8'd205 (clk=%clk, d=%lo, en=and(%we, not(%c0)), rst=%rst) -> (q=%q$0)",
            "assign %q = {%q$8, %q$0}",
            "attr init = 8'd18\n  net %q$8 u8 wire",
            "attr init = 8'd52\n  net %q$0 u8 wire",
        ] {
            assert!(t.contains(line), "missing `{line}`:\n{t}");
        }
    }

    /// A hold arm only counts as one when its bits are the register's own
    /// bits **in the same place**: `c ? x : q[7:0]` in the top byte is a
    /// rotation, and splitting it into an enable would make the top byte
    /// hold its own value instead of taking the bottom byte's.
    #[test]
    fn a_hold_arm_from_other_bits_is_not_an_enable() {
        let mut b = ModuleBuilder::new("m", span());
        let clk = b.input("clk", Type::bit());
        let c = b.input("c", Type::bit());
        let x = b.input("x", Type::bits(8));
        let q = b.output("q", Type::bits(16));
        let (clkn, cn, xn, qn) = (b.net(clk), b.net(c), b.net(x), b.net(q));
        let q_lo = b.slice(qn, 7, 0);
        let q_lo2 = b.slice(qn, 7, 0);
        let top = b.mux(cn, xn, q_lo);
        let bottom = b.mux(cn, xn, q_lo2);
        let d = b.concat(vec![top, bottom]);
        dff(&mut b, "ff", clkn, d, q, None, None);
        let mut m = b.finish();
        let stats = run(&FfOpt, &mut m);
        assert_eq!(stats.get("registers split by enable"), 1);
        let t = m.to_text();
        assert!(t.contains("d=%x, en=%c) -> (q=%q$0)"), "{t}");
        assert!(!t.contains("d=%x, en=%c) -> (q=%q$8)"), "{t}");
    }

    /// The bits of `d = c ? {0, x} : y` whose restart value is a constant
    /// become a register with a synchronous reset, under the enable the
    /// register already has. The reset takes priority over the enable in
    /// the cell, so it has to be `en & c` here, where `c` does not imply
    /// `en`: a reset on `c` alone would clear the register on a cycle the
    /// enable holds it.
    #[test]
    fn a_restart_under_an_enable_resets_only_when_enabled() {
        let mut b = ModuleBuilder::new("m", span());
        let clk = b.input("clk", Type::bit());
        let en = b.input("en", Type::bit());
        let c = b.input("c", Type::bit());
        let x = b.input("x", Type::bit());
        let y = b.input("y", Type::bits(4));
        let q = b.output("q", Type::bits(4));
        let (clkn, enn, cn, xn, yn) = (b.net(clk), b.net(en), b.net(c), b.net(x), b.net(y));
        let zeros = b.const_u64(3, 0);
        let restart = b.concat(vec![zeros, xn]);
        let d = b.mux(cn, restart, yn);
        dff(&mut b, "ff", clkn, d, q, Some(enn), None);
        let mut m = b.finish();
        let stats = run(&FfOpt, &mut m);
        assert_eq!(stats.get("registers split by reset"), 1);
        let t = m.to_text();
        assert!(
            t.contains("dff pos en srst pos 3'd0 (clk=%clk, d=%y[3:1], en=%en, rst=and(%en, %c))"),
            "{t}"
        );
        assert!(
            t.contains("d=mux(%c, {3'd0, %x}[0:0], %y[0:0]), en=%en) -> (q=%q$0)"),
            "{t}"
        );
    }

    /// A hold under the other arm: `c ? (c2 ? v : q) : w` loads unless
    /// `c` is high and `c2` low, so its enable is `not(c) | c2` and it
    /// loads `c ? v : w`. With the arms of the outer multiplexer swapped
    /// in the value, or the inner condition's polarity lost in the
    /// enable, this reads differently.
    #[test]
    fn a_hold_one_multiplexer_down_is_an_enable() {
        let mut b = ModuleBuilder::new("m", span());
        let clk = b.input("clk", Type::bit());
        let c = b.input("c", Type::bit());
        let c2 = b.input("c2", Type::bit());
        let v = b.input("v", Type::bits(4));
        let w = b.input("w", Type::bits(4));
        let q = b.output("q", Type::bits(4));
        let (clkn, cn, c2n, vn, wn, qn) = (
            b.net(clk),
            b.net(c),
            b.net(c2),
            b.net(v),
            b.net(w),
            b.net(q),
        );
        let inner = b.mux(c2n, vn, qn);
        let d = b.mux(cn, inner, wn);
        dff(&mut b, "ff", clkn, d, q, None, None);
        let mut m = b.finish();
        let stats = run(&FfOpt, &mut m);
        assert_eq!(stats.get("enables extracted"), 1);
        let t = m.to_text();
        assert!(
            t.contains(
                "cell ff dff pos en (clk=%clk, d=mux(%c, %v, %w), en=or(not(%c), %c2)) -> (q=%q)"
            ),
            "{t}"
        );
    }

    /// **A hold behind a net is an enable**, whether the net is a
    /// multiplexer cell or an assignment of one, and the net stays for what
    /// else reads it. `n = c ? v : q`, read by the register and by a port, is
    /// the analyser FIFO's `wptr_next`. Would catch the arms the wrong way
    /// round (the enable on `!c`, or `d = q`), a hold on the then arm not
    /// read as `!c`, or the net's other reader losing it; would not catch a
    /// hold two multiplexers down behind a net, which this does not look for.
    #[test]
    fn a_hold_behind_a_net_is_an_enable() {
        for (as_cell, hold_on_then) in [(false, false), (true, false), (false, true)] {
            let mut b = ModuleBuilder::new("m", span());
            let clk = b.input("clk", Type::bit());
            let c = b.input("c", Type::bit());
            let v = b.input("v", Type::bits(4));
            let q = b.output("q", Type::bits(4));
            let n = b.output("n", Type::bits(4));
            let (clkn, cn, vn, qn) = (b.net(clk), b.net(c), b.net(v), b.net(q));
            let (then_, else_) = if hold_on_then { (qn, vn) } else { (vn, qn) };
            if as_cell {
                b.cell(
                    "sel",
                    CellKind::Mux,
                    vec![
                        (Name::new("a"), else_),
                        (Name::new("b"), then_),
                        (Name::new("s"), cn),
                    ],
                    vec![(Name::new("y"), n)],
                );
            } else {
                let mux = b.mux(cn, then_, else_);
                b.assign(n, mux);
            }
            let d = b.net(n);
            dff(&mut b, "ff", clkn, d, q, None, None);
            let mut m = b.finish();
            let stats = run(&RegisterLoads, &mut m);
            let what = format!("a cell: {as_cell}, the hold on the then arm: {hold_on_then}");
            assert_eq!(stats.get("enables lifted through a net"), 1, "{what}");
            let t = m.to_text();
            let en = if hold_on_then { "not(%c)" } else { "%c" };
            assert!(
                t.contains(&format!(
                    "cell ff dff pos en (clk=%clk, d=%v, en={en}) -> (q=%q)"
                )),
                "{what}\n{t}"
            );
            // The net is still there for the port.
            assert!(t.contains("port n out %n"), "{what}\n{t}");
        }
    }

    /// **What a register loads where its enable is low is a don't-care**: a
    /// multiplexer whose select a conjunct of the enable decides is its arm,
    /// through a concatenation, and one it does not decide stays. `en = c &
    /// e`: `c ? v : w` is `v`; `en = !c & e`: it is `w`; `en = e`: nothing.
    /// Would catch the arms swapped, a select taken as decided by a term of
    /// the enable that is not a conjunct (the `or` it is in), or a part of a
    /// concatenation dropped; that the register then loads the same on every
    /// cycle is the post-synthesis proof's (`tests/synth_register_loads.rs`).
    #[test]
    fn a_load_the_enable_decides_is_its_arm() {
        for case in 0..4 {
            let mut b = ModuleBuilder::new("m", span());
            let clk = b.input("clk", Type::bit());
            let c = b.input("c", Type::bit());
            let e = b.input("e", Type::bit());
            let k = b.input("k", Type::bit());
            let v = b.input("v", Type::bits(4));
            let w = b.input("w", Type::bits(4));
            let x = b.input("x", Type::bits(4));
            let q = b.output("q", Type::bits(8));
            let (clkn, cn, en_, kn, vn, wn, xn) = (
                b.net(clk),
                b.net(c),
                b.net(e),
                b.net(k),
                b.net(v),
                b.net(w),
                b.net(x),
            );
            let en = match case {
                0 => b.and(cn, en_),
                1 => {
                    let nc = b.not(cn);
                    b.and(nc, en_)
                }
                2 => en_,
                // `c | k` high says nothing of `c`.
                _ => {
                    let either = b.or(cn, kn);
                    b.and(either, en_)
                }
            };
            let decided = b.mux(cn, vn, wn);
            let undecided = b.mux(kn, xn, wn);
            let d = b.concat(vec![undecided, decided]);
            dff(&mut b, "ff", clkn, d, q, Some(en), None);
            let mut m = b.finish();
            let stats = run(&RegisterLoads, &mut m);
            let t = m.to_text();
            let want = match case {
                0 => Some("d={mux(%k, %x, %w), %v}"),
                1 => Some("d={mux(%k, %x, %w), %w}"),
                _ => None,
            };
            match want {
                Some(want) => {
                    assert_eq!(stats.get("loads simplified under the enable"), 1, "{case}");
                    assert!(t.contains(want), "{case}: {want}\n{t}");
                }
                None => {
                    assert_eq!(stats.get("loads simplified under the enable"), 0, "{case}");
                    assert!(
                        t.contains("d={mux(%k, %x, %w), mux(%c, %v, %w)}"),
                        "{case}\n{t}"
                    );
                }
            }
        }
    }

    /// **A select that is an `or` is decided by a conjunct in it, and only by
    /// one in it**: `en = c & e` decides `(c | k) ? v : w` to `v`, `en = e`
    /// does not. Would catch an `or` taken as implied whatever its terms, which
    /// the test above, whose selects are single terms, does not reach.
    #[test]
    fn an_or_select_is_decided_only_by_a_term_of_it() {
        for decided in [true, false] {
            let mut b = ModuleBuilder::new("m", span());
            let clk = b.input("clk", Type::bit());
            let c = b.input("c", Type::bit());
            let e = b.input("e", Type::bit());
            let k = b.input("k", Type::bit());
            let v = b.input("v", Type::bits(4));
            let w = b.input("w", Type::bits(4));
            let q = b.output("q", Type::bits(4));
            let (clkn, cn, en_, kn, vn, wn) =
                (b.net(clk), b.net(c), b.net(e), b.net(k), b.net(v), b.net(w));
            let en = if decided { b.and(cn, en_) } else { en_ };
            let either = b.or(cn, kn);
            let d = b.mux(either, vn, wn);
            dff(&mut b, "ff", clkn, d, q, Some(en), None);
            let mut m = b.finish();
            let stats = run(&RegisterLoads, &mut m);
            let t = m.to_text();
            if decided {
                assert_eq!(stats.get("loads simplified under the enable"), 1, "{t}");
                assert!(t.contains("d=%v"), "{t}");
            } else {
                assert_eq!(stats.get("loads simplified under the enable"), 0, "{t}");
            }
        }
    }

    /// A kept register's loads are left as written: the pass is not one of
    /// the canonical rules a kept register still takes.
    #[test]
    fn a_kept_register_loads_as_written() {
        let mut b = ModuleBuilder::new("m", span());
        let clk = b.input("clk", Type::bit());
        let c = b.input("c", Type::bit());
        let v = b.input("v", Type::bits(4));
        let w = b.input("w", Type::bits(4));
        let q = b.output("q", Type::bits(4));
        let (clkn, cn, vn, wn) = (b.net(clk), b.net(c), b.net(v), b.net(w));
        let d = b.mux(cn, vn, wn);
        dff(&mut b, "ff", clkn, d, q, Some(cn), None);
        b.net_attr(q, "keep", 1);
        let mut m = b.finish();
        let before = m.to_text();
        let stats = run(&RegisterLoads, &mut m);
        assert_eq!(stats.get("loads simplified under the enable"), 0);
        assert_eq!(m.to_text(), before);
    }
}
