//! Combinational loops, found bit by bit.
//!
//! A value that depends on itself through logic alone has no settled
//! meaning: `assign a = b & c; assign b = a | d;` either holds whatever the
//! wires happened to power up with or oscillates, and which one depends on
//! delays the source does not state. Synthesis builds it anyway, so this
//! check runs on the synthesised module and reports every such loop as
//! warning `S0047`, naming the nets on it and pointing at a driver.
//!
//! # Why bit by bit
//!
//! A check over whole nets reports loops that are not there. `assign
//! v[1] = v[0] & x;` makes `v` read `v`, yet no bit reads itself; the same
//! goes for a carry chain written as `assign c = {c[2:0] + a, 1'b0}`, whose
//! bit `i + 1` reads only bits `0..=i`. So the graph here has one node per
//! net bit, and every operator is given the dependency it really has:
//!
//! | Operator | Bit `i` of the result reads |
//! |---|---|
//! | slice, concatenation, replication, resize, `not`, `buf` | the one bit it is wired to |
//! | `and` `or` `xor` `xnor` | bit `i` of each operand |
//! | `mux`, `?:`, `pmux`, `tristate` | bit `i` of each data operand, and every select bit |
//! | `add` `sub` `mul`, negation | bits `0..=i` of each operand |
//! | shift by a constant | the one bit it moves there |
//! | shift left by a variable | bits `0..=i` of the value, every bit of the amount |
//! | shift right by a variable | bits `i..` of the value, every bit of the amount |
//! | anything else (comparisons, reductions, division, variable selects, tables) | every bit of every operand |
//!
//! The last row is conservative: it may only ever add a path, so the
//! check can say "loop" where a finer reading would not, but never miss
//! one. Prefix and suffix dependencies go through a chain of helper nodes
//! rather than `i` edges each, so a 64-bit multiplier costs 64 nodes and
//! not 2,080 edges, and the whole check stays linear in the netlist.
//!
//! One refinement reads past structure: a `pmux` whose selects are
//! equalities of one subject with constants that between them cover every
//! value it can take never chooses its default, so the default is not
//! read (`Graph::selects_cover`). That is the `y = y;` before a `case`
//! covering every value, which only an `x` select could fall through.
//!
//! # What breaks a loop
//!
//! Flip-flops, latches and memories: a `dff`, `dlatch`, a clocked read port
//! and every write port contribute no edge, so feedback through state is
//! not a loop. An asynchronous read port's data reads its address, since
//! that path is combinational. A latch is transparent while enabled, so a
//! loop through one can still ring, but it is how the source asked for
//! storage, and reporting every inferred latch as a loop would bury the
//! loops nobody asked for. Sub-module instances and black boxes also
//! contribute no edge: what is inside them is checked as its own module,
//! and a loop that runs through a port and back is not seen (a false
//! negative, never a false loop).
//!
//! # Loops that are meant
//!
//! A ring oscillator is a loop on purpose (`ip/crypto/trng` has one per
//! entropy source). Vivado's way to say so is the net property
//! `ALLOW_COMBINATORIAL_LOOPS = "TRUE"`, and the same attribute on any net
//! of a loop, written in the source as `(* ALLOW_COMBINATORIAL_LOOPS =
//! "TRUE" *) wire ...`, silences this check for that loop
//! ([`allows_loops`]). The exemption applies before grouping, so a separate
//! loop on another bit of a shared vector remains visible.
//!
//! # What is reported
//!
//! One diagnostic per group of strongly connected components of the graph
//! that hold a cycle, sorted by the first net bit on it. Components that
//! share a net are one group: `assign s = s + a;` makes each bit of `s` a
//! loop of its own (bit 1 reads bit 0, bit 0 does not read bit 1), and
//! that is one mistake to read about, not one per bit. The nets are listed with the
//! source's names first; the nets synthesis made up (their names hold a
//! `$`) are counted but only named when no other net is on the loop.

use std::collections::BTreeMap;
use std::rc::Rc;

use crate::diag::{Diagnostic, Diagnostics};
use crate::ir::expr::operands;
use crate::ir::{
    BinaryOp, CellId, CellKind, Design, ExprId, ExprKind, Id, Lvalue, Module, NetId, Span, UnaryOp,
};

/// No source: a constant bit, or a bit nothing reads.
const NONE: u32 = u32::MAX;

/// One combinational loop of a module.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CombLoop {
    /// The nets on the loop, in net order, each with the bits of it that
    /// are on the loop, ascending.
    pub nets: Vec<(NetId, Vec<u32>)>,
}

/// Reports every combinational loop of every module of `design` as
/// warning `S0047`.
pub fn check_design(design: &Design, diags: &mut Diagnostics) {
    for (_, module) in design.modules.iter() {
        if module.blackbox {
            continue;
        }
        check_module(module, diags);
    }
}

/// Reports every combinational loop of `m` as warning `S0047`, but for
/// the loops a net of which [`allows_loops`].
pub fn check_module(m: &Module, diags: &mut Diagnostics) {
    let mut graph = Graph::new(m);
    graph.build();
    let mut components = graph.cyclic_components();
    components.retain(|c| !c.nets.iter().any(|(n, _)| allows_loops(m, *n)));
    for found in merge_by_net(components) {
        diags.push(graph.diagnostic(&found));
    }
}

/// True when net `n` carries Vivado's `ALLOW_COMBINATORIAL_LOOPS` (or the
/// `allow_combinational_loops` spelling), compared without case or
/// separators and set to a true value: the author's word that a loop
/// through it is meant, as in a ring oscillator.
pub fn allows_loops(m: &Module, n: NetId) -> bool {
    m.nets[n].attrs.iter().any(|(name, value)| {
        let name: String = name
            .as_str()
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .map(|c| c.to_ascii_lowercase())
            .collect();
        matches!(
            name.as_str(),
            "allowcombinatorialloops" | "allowcombinationalloops"
        ) && value.is_truthy()
    })
}

/// The combinational loops of `m`, including allowed loops, grouped by
/// shared nets and sorted by their first net bit.
pub fn find_loops(m: &Module) -> Vec<CombLoop> {
    let mut graph = Graph::new(m);
    graph.build();
    merge_by_net(graph.cyclic_components())
}

/// The dependency of a result bit on its operands' bits.
#[derive(Clone, Copy)]
enum Op {
    /// Bit `i` reads bit `i` of every operand.
    Bitwise,
    /// Bit `i` reads bits `0..=i` of every operand.
    Prefix,
    /// Bit `i` reads bits `i..` of every operand.
    Suffix,
    /// Every bit reads every bit.
    All,
}

struct Graph<'m> {
    m: &'m Module,
    /// The node of bit 0 of each net; a net's bits are consecutive.
    net_base: Vec<u32>,
    /// The number of nodes each net has: its width, or one for a value
    /// that is not a bit vector.
    net_width: Vec<u32>,
    /// The node count so far; net bits come first.
    nodes: u32,
    /// The number of nodes that are net bits.
    net_nodes: u32,
    /// `(from, to)`: `from` reads `to`.
    edges: Vec<(u32, u32)>,
    /// The bits of each expression evaluated so far.
    memo: Vec<Option<Rc<[u32]>>>,
    /// Drivers of slices and concatenations, which can differ per bit.
    partial_drivers: BTreeMap<NetId, Vec<(u32, u32, Span)>>,
    /// What drives each net whole, for [`Graph::selects_cover`].
    source: Vec<Option<Source>>,
}

/// What drives a whole net.
#[derive(Clone, Copy)]
enum Source {
    Cell(CellId),
    Assign(usize),
}

impl<'m> Graph<'m> {
    fn new(m: &'m Module) -> Self {
        let mut net_base = Vec::with_capacity(m.nets.len());
        let mut net_width = Vec::with_capacity(m.nets.len());
        let mut nodes: u32 = 0;
        for net in m.nets.values() {
            let w = net.ty.width().unwrap_or(1);
            net_base.push(nodes);
            net_width.push(w);
            nodes = nodes.saturating_add(w);
        }
        let mut source = vec![None; m.nets.len()];
        for (index, assign) in m.assigns.iter().enumerate() {
            if let Lvalue::Net(n) = assign.target {
                source[n.index()] = Some(Source::Assign(index));
            }
        }
        for (id, cell) in m.cells.iter() {
            for (_, n) in &cell.outputs {
                source[n.index()] = Some(Source::Cell(id));
            }
        }
        Graph {
            m,
            net_base,
            net_width,
            nodes,
            net_nodes: nodes,
            edges: Vec::new(),
            memo: vec![None; m.exprs.len()],
            partial_drivers: BTreeMap::new(),
            source,
        }
    }

    fn net_bits(&self, n: NetId) -> impl Iterator<Item = u32> + use<> {
        let base = self.net_base[n.index()];
        base..base + self.net_width[n.index()]
    }

    fn node(&mut self) -> u32 {
        let id = self.nodes;
        self.nodes += 1;
        id
    }

    fn edge(&mut self, from: u32, to: u32) {
        if from != NONE && to != NONE {
            self.edges.push((from, to));
        }
    }

    /// One node reading every source in `bits`, or [`NONE`] when none is
    /// a source.
    fn hub(&mut self, bits: &[&[u32]]) -> u32 {
        let mut sources = bits.iter().flat_map(|b| b.iter()).filter(|&&b| b != NONE);
        let Some(&first) = sources.next() else {
            return NONE;
        };
        if sources.next().is_none() {
            return first;
        }
        let hub = self.node();
        for b in bits.iter().flat_map(|b| b.iter()) {
            self.edge(hub, *b);
        }
        hub
    }

    /// The `width` bits of a result that reads `operands` as `op` says,
    /// and every bit of `extra` besides.
    fn apply(&mut self, op: Op, operands: &[&[u32]], extra: &[&[u32]], width: u32) -> Vec<u32> {
        let w = width as usize;
        match op {
            Op::All => {
                let mut all: Vec<&[u32]> = operands.to_vec();
                all.extend_from_slice(extra);
                vec![self.hub(&all); w]
            }
            Op::Bitwise => {
                if operands.iter().any(|o| o.len() != w) {
                    return self.apply(Op::All, operands, extra, width);
                }
                let shared = self.hub(extra);
                (0..w)
                    .map(|i| {
                        let mut bits: Vec<u32> = operands.iter().map(|o| o[i]).collect();
                        bits.push(shared);
                        self.hub(&[&bits])
                    })
                    .collect()
            }
            Op::Prefix => {
                let mut prev = self.hub(extra);
                (0..w)
                    .map(|i| {
                        let mut bits: Vec<u32> =
                            operands.iter().filter_map(|o| o.get(i).copied()).collect();
                        bits.push(prev);
                        prev = self.hub(&[&bits]);
                        prev
                    })
                    .collect()
            }
            Op::Suffix => {
                let longest = operands.iter().map(|o| o.len()).max().unwrap_or(0).max(w);
                let mut out = vec![NONE; w];
                let mut next = self.hub(extra);
                for i in (0..longest).rev() {
                    let mut bits: Vec<u32> =
                        operands.iter().filter_map(|o| o.get(i).copied()).collect();
                    bits.push(next);
                    next = self.hub(&[&bits]);
                    if i < w {
                        out[i] = next;
                    }
                }
                out
            }
        }
    }

    /// A shift of `value` by `amount`, a constant `by` when it is one.
    fn shift(
        &mut self,
        left: bool,
        arith: bool,
        value: &[u32],
        amount: &[u32],
        by: Option<u64>,
        width: u32,
    ) -> Vec<u32> {
        let w = width as usize;
        if value.len() != w {
            return self.apply(Op::All, &[value, amount], &[], width);
        }
        match by {
            Some(k) => {
                let k = usize::try_from(k).unwrap_or(usize::MAX);
                (0..w)
                    .map(|i| {
                        if left {
                            i.checked_sub(k).map_or(NONE, |j| value[j])
                        } else {
                            match i.checked_add(k) {
                                Some(j) if j < w => value[j],
                                _ if arith && w > 0 => value[w - 1],
                                _ => NONE,
                            }
                        }
                    })
                    .collect()
            }
            None if left => self.apply(Op::Prefix, &[value], &[amount], width),
            None => self.apply(Op::Suffix, &[value], &[amount], width),
        }
    }

    /// A constant's value, when `e` is a two-state constant.
    fn const_value(&self, e: ExprId) -> Option<u64> {
        match &self.m.exprs[e].kind {
            ExprKind::Const(c) => c.to_u64(),
            _ => None,
        }
    }

    /// The source of each bit of `e`, least significant first.
    fn bits(&mut self, e: ExprId) -> Rc<[u32]> {
        if let Some(b) = &self.memo[e.index()] {
            return b.clone();
        }
        // Post-order without recursion: an expression tree may be deep.
        let mut stack = vec![(e, false)];
        while let Some((id, ready)) = stack.pop() {
            if self.memo[id.index()].is_some() {
                continue;
            }
            if !ready {
                stack.push((id, true));
                for op in operands(&self.m.exprs[id].kind) {
                    if self.memo[op.index()].is_none() {
                        stack.push((op, false));
                    }
                }
                continue;
            }
            let bits: Rc<[u32]> = self.compute(id).into();
            self.memo[id.index()] = Some(bits);
        }
        self.memo[e.index()].clone().expect("evaluated")
    }

    /// The bits of `id`, whose operands are all evaluated.
    fn compute(&mut self, id: ExprId) -> Vec<u32> {
        let m = self.m;
        let expr = &m.exprs[id];
        let width = expr.ty.width().unwrap_or(1);
        let w = width as usize;
        let of = |g: &Self, e: ExprId| g.memo[e.index()].clone().expect("operand evaluated");
        match &expr.kind {
            ExprKind::Const(_) | ExprKind::String(_) => vec![NONE; w],
            ExprKind::Net(n) => self.net_bits(*n).collect(),
            ExprKind::Slice { base, hi, lo } => {
                let b = of(self, *base);
                let (hi, lo) = (*hi as usize, *lo as usize);
                if m.exprs[*base].ty.is_bits() && lo <= hi && hi < b.len() && hi - lo + 1 == w {
                    b[lo..=hi].to_vec()
                } else {
                    self.apply(Op::All, &[&b], &[], width)
                }
            }
            ExprKind::Concat(parts) => {
                let mut out = Vec::with_capacity(w);
                for p in parts.iter().rev() {
                    out.extend_from_slice(&of(self, *p));
                }
                if out.len() == w {
                    out
                } else {
                    self.apply(Op::All, &[&out], &[], width)
                }
            }
            ExprKind::Replicate { count, expr: inner } => {
                let b = of(self, *inner);
                let out: Vec<u32> = (0..*count).flat_map(|_| b.iter().copied()).collect();
                if out.len() == w {
                    out
                } else {
                    self.apply(Op::All, &[&out], &[], width)
                }
            }
            ExprKind::Resize {
                expr: inner,
                signed,
                ..
            } => {
                let b = of(self, *inner);
                let top = if *signed {
                    b.last().copied().unwrap_or(NONE)
                } else {
                    NONE
                };
                (0..w).map(|i| b.get(i).copied().unwrap_or(top)).collect()
            }
            ExprKind::Unary { op, expr: inner } => {
                let b = of(self, *inner);
                match op {
                    UnaryOp::Not if b.len() == w => b.to_vec(),
                    UnaryOp::Neg => self.apply(Op::Prefix, &[&b], &[], width),
                    _ => self.apply(Op::All, &[&b], &[], width),
                }
            }
            ExprKind::Binary { op, lhs, rhs } => {
                let a = of(self, *lhs);
                let b = of(self, *rhs);
                match op {
                    BinaryOp::And | BinaryOp::Or | BinaryOp::Xor | BinaryOp::Xnor => {
                        self.apply(Op::Bitwise, &[&a, &b], &[], width)
                    }
                    BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul => {
                        self.apply(Op::Prefix, &[&a, &b], &[], width)
                    }
                    BinaryOp::Shl | BinaryOp::Shr | BinaryOp::Sshr => {
                        let by = self.const_value(*rhs);
                        let left = *op == BinaryOp::Shl;
                        let arith = *op == BinaryOp::Sshr && m.exprs[*lhs].ty.is_signed();
                        self.shift(left, arith, &a, &b, by, width)
                    }
                    _ => self.apply(Op::All, &[&a, &b], &[], width),
                }
            }
            ExprKind::Ternary { cond, then_, else_ } => {
                let c = of(self, *cond);
                let t = of(self, *then_);
                let e = of(self, *else_);
                self.apply(Op::Bitwise, &[&t, &e], &[&c], width)
            }
            ExprKind::Index { .. }
            | ExprKind::IndexedSlice { .. }
            | ExprKind::MemRead { .. }
            | ExprKind::Call { .. } => {
                let ops: Vec<Rc<[u32]>> = operands(&expr.kind)
                    .into_iter()
                    .map(|o| of(self, o))
                    .collect();
                let refs: Vec<&[u32]> = ops.iter().map(|o| &o[..]).collect();
                self.apply(Op::All, &refs, &[], width)
            }
        }
    }

    /// Whether the select bits `s` of a `pmux` are, between them, true for
    /// every two-state value of one subject, so that its default is never
    /// chosen.
    ///
    /// This is the shape of a `case` that covers every value and still
    /// starts from the old one: `y = y; case (sel) 0: ...; 1: ...; 2, 3:
    /// ...; endcase`, or the VHDL `y_v := y;` before a `case` with `when
    /// others => null`. The default is `y`, so a check that reads it finds
    /// a loop which only an `x` on `sel` could ever close, and which
    /// technology mapping folds away. Each select bit must be an equality
    /// of the subject with a constant, or an OR of such, through cells or
    /// expressions; the subject is at most 16 bits wide. Anything else
    /// answers `false`, which keeps the default's edge.
    fn selects_cover(&mut self, s: ExprId) -> bool {
        let parts: Vec<ExprId> = match &self.m.exprs[s].kind {
            ExprKind::Concat(parts) => parts.clone(),
            _ => vec![s],
        };
        let mut found: Vec<(Rc<[u32]>, u64)> = Vec::new();
        let mut budget = 4096u32;
        for part in parts {
            if self.m.exprs[part].ty.width() != Some(1)
                || !self.compares(part, &mut found, &mut budget)
            {
                return false;
            }
        }
        let Some((subject, _)) = found.first() else {
            return false;
        };
        let subject = subject.clone();
        let width = subject.len();
        if width == 0 || width > 16 || found.iter().any(|(s, _)| *s != subject) {
            return false;
        }
        let mut seen = vec![false; 1 << width];
        for (_, v) in &found {
            if let Some(slot) = usize::try_from(*v).ok().and_then(|v| seen.get_mut(v)) {
                *slot = true;
            }
        }
        seen.iter().all(|&b| b)
    }

    /// Adds to `out` the `(subject, value)` pairs one select bit `e` is the
    /// OR of, or answers `false` when it is not of that shape.
    fn compares(&mut self, e: ExprId, out: &mut Vec<(Rc<[u32]>, u64)>, budget: &mut u32) -> bool {
        if *budget == 0 {
            return false;
        }
        *budget -= 1;
        let m = self.m;
        let equality = |g: &mut Self, a: ExprId, b: ExprId, out: &mut Vec<(Rc<[u32]>, u64)>| {
            let (subject, value) = match (g.const_value(a), g.const_value(b)) {
                (None, Some(v)) => (a, v),
                (Some(v), None) => (b, v),
                _ => return false,
            };
            let bits = g.bits(subject);
            out.push((bits, value));
            true
        };
        match &m.exprs[e].kind {
            ExprKind::Net(n) => match self.source[n.index()] {
                Some(Source::Assign(index)) => self.compares(m.assigns[index].value, out, budget),
                Some(Source::Cell(cid)) => {
                    let cell = &m.cells[cid];
                    let (Some(a), b) = (cell.input("a"), cell.input("b")) else {
                        return false;
                    };
                    match (&cell.kind, b) {
                        (CellKind::Eq, Some(b)) => equality(self, a, b, out),
                        (CellKind::Or, Some(b)) => {
                            self.compares(a, out, budget) && self.compares(b, out, budget)
                        }
                        (CellKind::Buf, _) => self.compares(a, out, budget),
                        _ => false,
                    }
                }
                None => false,
            },
            ExprKind::Binary { op, lhs, rhs } => match op {
                BinaryOp::Eq | BinaryOp::CaseEq => equality(self, *lhs, *rhs, out),
                BinaryOp::Or | BinaryOp::LogicOr => {
                    self.compares(*lhs, out, budget) && self.compares(*rhs, out, budget)
                }
                _ => false,
            },
            _ => false,
        }
    }

    /// The nodes of the bits `target` writes, least significant first, or
    /// `None` when which bits it writes is not known until run time (or
    /// it writes a memory, which breaks every loop).
    fn target_bits(&self, target: &Lvalue, out: &mut Vec<u32>) -> bool {
        match target {
            Lvalue::Net(n) => {
                out.extend(self.net_bits(*n));
                true
            }
            Lvalue::Slice { net, hi, lo } => {
                let base = self.net_base[net.index()];
                let w = self.net_width[net.index()];
                if lo > hi || *hi >= w {
                    return false;
                }
                out.extend(base + lo..=base + hi);
                true
            }
            Lvalue::Concat(parts) => parts.iter().rev().all(|p| self.target_bits(p, out)),
            Lvalue::Index { .. } | Lvalue::MemElem { .. } | Lvalue::MemPart { .. } => false,
        }
    }

    fn driver(&self, net: NetId, bit: u32) -> Option<Span> {
        if let Some(parts) = self.partial_drivers.get(&net)
            && let Some((_, _, span)) = parts.iter().find(|(lo, hi, _)| *lo <= bit && bit <= *hi)
        {
            return Some(*span);
        }
        match self.source[net.index()]? {
            Source::Assign(index) => Some(self.m.assigns[index].span),
            Source::Cell(id) => Some(self.m.cells[id].span),
        }
    }

    fn build(&mut self) {
        let m = self.m;
        for assign in &m.assigns {
            let value = self.bits(assign.value);
            let mut parts = Vec::new();
            if !matches!(assign.target, Lvalue::Net(_)) {
                lvalue_parts(&assign.target, &mut parts);
                for &(net, lo, hi) in &parts {
                    self.partial_drivers
                        .entry(net)
                        .or_default()
                        .push((lo, hi, assign.span));
                }
            }
            let mut target = Vec::new();
            if self.target_bits(&assign.target, &mut target) {
                for (t, v) in target.iter().zip(value.iter()) {
                    self.edge(*t, *v);
                }
            } else {
                // A target known only at run time: every bit of every net
                // it names may take any bit of the value or the index.
                let mut index = Vec::new();
                crate::ir::walk::lvalue_exprs(&assign.target, &mut |e| index.push(e));
                let index: Vec<Rc<[u32]>> = index.into_iter().map(|e| self.bits(e)).collect();
                let mut all: Vec<&[u32]> = index.iter().map(|b| &b[..]).collect();
                all.push(&value);
                let hub = self.hub(&all);
                for (n, _, _) in parts {
                    for bit in self.net_bits(n).collect::<Vec<_>>() {
                        self.edge(bit, hub);
                    }
                }
            }
        }
        for cell in m.cells.values() {
            let combinational = cell.kind.is_combinational()
                || matches!(cell.kind, CellKind::MemRdPort { clocked: false, .. });
            if !combinational {
                continue;
            }
            let input = |g: &mut Self, port: &str| -> Rc<[u32]> {
                match cell.input(port) {
                    Some(e) => g.bits(e),
                    None => Rc::from(Vec::new()),
                }
            };
            for (_, y) in &cell.outputs {
                let width = self.net_width[y.index()];
                let w = width as usize;
                let bits = match &cell.kind {
                    CellKind::Not | CellKind::Buf => {
                        let a = input(self, "a");
                        self.apply(Op::Bitwise, &[&a], &[], width)
                    }
                    CellKind::And | CellKind::Or | CellKind::Xor => {
                        let (a, b) = (input(self, "a"), input(self, "b"));
                        self.apply(Op::Bitwise, &[&a, &b], &[], width)
                    }
                    CellKind::Add | CellKind::Sub | CellKind::Mul => {
                        let (a, b) = (input(self, "a"), input(self, "b"));
                        self.apply(Op::Prefix, &[&a, &b], &[], width)
                    }
                    CellKind::Shl | CellKind::Shr | CellKind::Sshr => {
                        let (a, b) = (input(self, "a"), input(self, "b"));
                        let by = cell.input("b").and_then(|e| self.const_value(e));
                        let left = cell.kind == CellKind::Shl;
                        let arith = cell.kind == CellKind::Sshr;
                        self.shift(left, arith, &a, &b, by, width)
                    }
                    CellKind::Mux => {
                        let (a, b, s) = (input(self, "a"), input(self, "b"), input(self, "s"));
                        self.apply(Op::Bitwise, &[&a, &b], &[&s], width)
                    }
                    CellKind::Pmux => {
                        let (a, b, s) = (input(self, "a"), input(self, "b"), input(self, "s"));
                        // A default no value of the subject reaches is
                        // read by nothing.
                        let reached = !cell.input("s").is_some_and(|e| self.selects_cover(e));
                        if w > 0 && b.len() == s.len() * w {
                            let mut data: Vec<&[u32]> = Vec::new();
                            if reached {
                                data.push(&a);
                            }
                            data.extend(b.chunks(w));
                            self.apply(Op::Bitwise, &data, &[&s], width)
                        } else if reached {
                            self.apply(Op::All, &[&a, &b, &s], &[], width)
                        } else {
                            self.apply(Op::All, &[&b, &s], &[], width)
                        }
                    }
                    CellKind::Tristate => {
                        let (a, en) = (input(self, "a"), input(self, "en"));
                        self.apply(Op::Bitwise, &[&a], &[&en], width)
                    }
                    _ => {
                        let ins: Vec<Rc<[u32]>> =
                            cell.inputs.iter().map(|(_, e)| self.bits(*e)).collect();
                        let refs: Vec<&[u32]> = ins.iter().map(|o| &o[..]).collect();
                        self.apply(Op::All, &refs, &[], width)
                    }
                };
                for (t, v) in self.net_bits(*y).collect::<Vec<_>>().into_iter().zip(bits) {
                    self.edge(t, v);
                }
            }
        }
    }

    /// The net and bit of a node that is a net bit.
    fn net_of(&self, node: u32) -> Option<(NetId, u32)> {
        let i = self
            .net_base
            .partition_point(|&b| b <= node)
            .checked_sub(1)?;
        let bit = node - self.net_base[i];
        (bit < self.net_width[i]).then(|| (<NetId as Id>::from_index(i), bit))
    }

    /// Every strongly connected component that holds a cycle, by Tarjan's
    /// algorithm without recursion.
    fn cyclic_components(&self) -> Vec<CombLoop> {
        let n = self.nodes as usize;
        let mut start = vec![0u32; n + 1];
        for &(from, _) in &self.edges {
            start[from as usize + 1] += 1;
        }
        for i in 0..n {
            start[i + 1] += start[i];
        }
        let mut fill = start.clone();
        let mut adj = vec![0u32; self.edges.len()];
        for &(from, to) in &self.edges {
            adj[fill[from as usize] as usize] = to;
            fill[from as usize] += 1;
        }
        let succ = |v: u32| &adj[start[v as usize] as usize..start[v as usize + 1] as usize];

        const UNSEEN: u32 = u32::MAX;
        let mut index = vec![UNSEEN; n];
        let mut low = vec![0u32; n];
        let mut on_stack = vec![false; n];
        let mut stack: Vec<u32> = Vec::new();
        let mut calls: Vec<(u32, u32)> = Vec::new();
        let mut counter = 0u32;
        let mut found = Vec::new();
        // Only net bits can be on a cycle (every other node belongs to one
        // expression, and expressions do not loop), so they are the roots.
        for root in 0..self.net_nodes {
            if index[root as usize] != UNSEEN {
                continue;
            }
            index[root as usize] = counter;
            low[root as usize] = counter;
            counter += 1;
            stack.push(root);
            on_stack[root as usize] = true;
            calls.push((root, 0));
            while let Some(&mut (v, ref mut pos)) = calls.last_mut() {
                let next = succ(v).get(*pos as usize).copied();
                if let Some(w) = next {
                    *pos += 1;
                    if index[w as usize] == UNSEEN {
                        index[w as usize] = counter;
                        low[w as usize] = counter;
                        counter += 1;
                        stack.push(w);
                        on_stack[w as usize] = true;
                        calls.push((w, 0));
                    } else if on_stack[w as usize] {
                        low[v as usize] = low[v as usize].min(index[w as usize]);
                    }
                    continue;
                }
                calls.pop();
                if let Some(&(parent, _)) = calls.last() {
                    low[parent as usize] = low[parent as usize].min(low[v as usize]);
                }
                if low[v as usize] == index[v as usize] {
                    let mut members = Vec::new();
                    loop {
                        let x = stack.pop().expect("on the stack");
                        on_stack[x as usize] = false;
                        members.push(x);
                        if x == v {
                            break;
                        }
                    }
                    let cyclic = members.len() > 1 || succ(v).contains(&v);
                    if cyclic {
                        let mut nets: BTreeMap<NetId, Vec<u32>> = BTreeMap::new();
                        for x in members {
                            if let Some((net, bit)) = self.net_of(x) {
                                nets.entry(net).or_default().push(bit);
                            }
                        }
                        let nets: Vec<(NetId, Vec<u32>)> = nets
                            .into_iter()
                            .map(|(net, mut bits)| {
                                bits.sort_unstable();
                                (net, bits)
                            })
                            .collect();
                        if !nets.is_empty() {
                            found.push(CombLoop { nets });
                        }
                    }
                }
            }
        }
        found
    }

    /// The warning for one loop.
    fn diagnostic(&self, found: &CombLoop) -> Diagnostic {
        let m = self.m;
        let named = |n: NetId| !m.nets[n].name.as_str().contains('$');
        let mut shown: Vec<&(NetId, Vec<u32>)> =
            found.nets.iter().filter(|(n, _)| named(*n)).collect();
        let hidden = found.nets.len() - shown.len();
        let made_up = if shown.is_empty() {
            shown = found.nets.iter().collect();
            0
        } else {
            hidden
        };
        const LIST: usize = 8;
        let names: Vec<String> = shown
            .iter()
            .take(LIST)
            .map(|(n, bits)| format!("`{}`", self.describe(*n, bits)))
            .collect();
        let mut list = names.join(", ");
        if shown.len() > LIST {
            list.push_str(&format!(" and {} more", shown.len() - LIST));
        }
        let bits: usize = found.nets.iter().map(|(_, b)| b.len()).sum();
        let mut d =
            Diagnostic::warning(format!("combinational loop in `{}` through {list}", m.name))
                .with_code("S0047");
        let spans: Vec<Span> = shown
            .iter()
            .filter_map(|(n, bits)| self.driver(*n, bits[0]))
            .collect();
        let mut seen: Vec<Span> = Vec::new();
        for span in spans {
            if seen.contains(&span) {
                continue;
            }
            d = if seen.is_empty() {
                d.with_label(span, "drives a net that reads itself through logic")
            } else if seen.len() < 4 {
                d.with_secondary(span, "on the same loop")
            } else {
                break;
            };
            seen.push(span);
        }
        if seen.is_empty() {
            d = d.with_span(m.span);
        }
        let mut note = format!(
            "{bits} bit(s) of {} net(s) are on the loop",
            found.nets.len()
        );
        if made_up > 0 {
            note.push_str(&format!(", {made_up} of the nets made by synthesis"));
        }
        d.with_note(note).with_note(
            "a value that depends on itself through logic alone has no settled value; \
             break the loop with a register",
        )
    }

    /// `name`, or `name[3]`, `name[5:4]` for some of its bits.
    fn describe(&self, n: NetId, bits: &[u32]) -> String {
        let net = &self.m.nets[n];
        let width = self.net_width[n.index()];
        if net.ty.width().is_none() || width == 1 || bits.len() == width as usize {
            return net.name.as_str().to_owned();
        }
        let mut ranges: Vec<(u32, u32)> = Vec::new();
        for &b in bits {
            match ranges.last_mut() {
                Some((_, hi)) if *hi + 1 == b => *hi = b,
                _ => ranges.push((b, b)),
            }
        }
        let parts: Vec<String> = ranges
            .iter()
            .rev()
            .map(|&(lo, hi)| {
                if lo == hi {
                    format!("{lo}")
                } else {
                    format!("{hi}:{lo}")
                }
            })
            .collect();
        format!("{}[{}]", net.name, parts.join(","))
    }
}

/// `loops` with every two that share a net made one.
fn merge_by_net(loops: Vec<CombLoop>) -> Vec<CombLoop> {
    let mut parent: Vec<usize> = (0..loops.len()).collect();
    fn root(parent: &mut [usize], mut i: usize) -> usize {
        while parent[i] != i {
            parent[i] = parent[parent[i]];
            i = parent[i];
        }
        i
    }
    let mut owner: BTreeMap<NetId, usize> = BTreeMap::new();
    for (i, l) in loops.iter().enumerate() {
        for (net, _) in &l.nets {
            match owner.get(net) {
                Some(&j) => {
                    let (a, b) = (root(&mut parent, i), root(&mut parent, j));
                    parent[a] = b;
                }
                None => {
                    owner.insert(*net, i);
                }
            }
        }
    }
    let mut groups: BTreeMap<usize, BTreeMap<NetId, Vec<u32>>> = BTreeMap::new();
    for (i, l) in loops.into_iter().enumerate() {
        let group = groups.entry(root(&mut parent, i)).or_default();
        for (net, bits) in l.nets {
            group.entry(net).or_default().extend(bits);
        }
    }
    let mut found: Vec<CombLoop> = groups
        .into_values()
        .map(|nets| CombLoop {
            nets: nets
                .into_iter()
                .map(|(net, mut bits)| {
                    bits.sort_unstable();
                    bits.dedup();
                    (net, bits)
                })
                .collect(),
        })
        .collect();
    found.sort_by_key(|l| (l.nets[0].0, l.nets[0].1[0]));
    found
}

/// The nets and inclusive ranges an lvalue may write.
fn lvalue_parts(target: &Lvalue, out: &mut Vec<(NetId, u32, u32)>) {
    match target {
        Lvalue::Net(n) | Lvalue::Index { net: n, .. } => out.push((*n, 0, u32::MAX)),
        Lvalue::Slice { net, lo, hi } => out.push((*net, *lo, *hi)),
        Lvalue::Concat(parts) => parts.iter().for_each(|p| lvalue_parts(p, out)),
        Lvalue::MemElem { .. } | Lvalue::MemPart { .. } => {}
    }
}
