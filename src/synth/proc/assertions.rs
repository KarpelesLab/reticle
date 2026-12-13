//! Check the event and statement forms before symbolic execution. The
//! executor captures the path and the condition together at each assertion,
//! before a branch merges or a loop updates its induction variable.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use crate::diag::{Diagnostic, Diagnostics};
use crate::ir::expr::operands;
use crate::ir::walk::{lvalue_exprs, stmt_exprs, stmt_nets, walk_block};
use crate::ir::{
    Assign, AssignKind, Attrs, CaseQualifier, CellKind, Edge, ExprId, ExprKind, Lvalue, Module,
    Polarity, PortDir, Process, ProcessKind, ReportSeverity, Stmt, StmtKind,
};
use crate::source::Span;
use crate::synth::PassStats;
use crate::synth::util::{FreshNames, add_wire_in};

/// On rejection retain the processes so a later formal check cannot
/// mistake a module missing its assertions for a successful proof.
/// Returns whether a dependency check is needed after process lowering.
pub(super) fn validate(m: &Module, diags: &mut Diagnostics) -> Result<bool, super::Failed> {
    let clocks = if super::AssertionScope::of(m).needs_check() {
        check_clocks(m, diags)
    } else {
        Ok(false)
    };
    let mut valid = true;
    for process in m.processes.values() {
        let mut statements = Vec::new();
        walk_block(&process.body, &mut |s| statements.push(s));
        let mut assertions = statements
            .iter()
            .filter(|s| matches!(s.kind, StmtKind::Assert { .. }));
        let Some(first) = assertions.next() else {
            continue;
        };
        let result = clocks.and_then(|_| match process.kind {
            ProcessKind::Sequential { .. } => check(m, true, &statements),
            // The executor checks explicit sensitivity against the
            // actual reads after substituting blocking temporaries.
            ProcessKind::Comb | ProcessKind::Sensitive(_) => check(m, false, &statements),
            _ => Err("expected a combinational process or a single clock edge"),
        });
        if let Err(reason) = result {
            let mut diagnostic =
                Diagnostic::error(format!("cannot lower immediate assertion: {reason}"))
                    .with_code("S0055")
                    .with_span(first.span);
            for other in assertions {
                diagnostic = diagnostic.with_secondary(other.span, "also in this process");
            }
            diags.push(diagnostic);
            valid = false;
        }
    }
    if !valid {
        return Err(super::Failed);
    }
    clocks.map_err(|_| super::Failed)
}

/// One frame has one simultaneous state update. Clock polarity and clock
/// signals themselves are not modelled. Refuse domains, races and events
/// that do not fit this interpretation before optimisation hides them.
fn check_clocks(m: &Module, diags: &mut Diagnostics) -> Result<bool, &'static str> {
    if !m.instances.is_empty() {
        return Err("flatten instances before checking the clock domain");
    }
    let mut edges = HashSet::new();
    let mut asynchronous = None;
    let mut blocking = BTreeMap::new();
    for (id, process) in m.processes.iter() {
        let ProcessKind::Sequential { clocks, resets } = &process.kind else {
            continue;
        };
        let [clk] = clocks.as_slice() else {
            return Err("each clocked process must have a single clock edge");
        };
        if !resets.is_empty() {
            check_reset(m, process, resets)?;
            asynchronous.get_or_insert(process.span);
        }
        if clk.polarity == Polarity::Any {
            return Err("a clock edge is required");
        }
        edges.insert(*clk);
        walk_block(&process.body, &mut |stmt| {
            if matches!(
                stmt.kind,
                StmtKind::Assign {
                    kind: AssignKind::Blocking,
                    ..
                } | StmtKind::For { .. }
            ) {
                stmt_nets(stmt, &mut |net| {
                    blocking.insert(net, id);
                });
            }
        });
    }
    let mut roots = Vec::new();
    for cell in m.cells.values() {
        let rising = match &cell.kind {
            CellKind::Dff { clk_pos, reset, .. } => {
                if reset.as_ref().is_some_and(|r| r.asynchronous) {
                    asynchronous.get_or_insert(cell.span);
                }
                Some(*clk_pos)
            }
            CellKind::MemRdPort { clocked: true, .. }
            | CellKind::MemWrPort { clocked: true, .. } => Some(true),
            _ => None,
        };
        if let Some(pos) = rising {
            let Some(net) = cell.input("clk").and_then(|e| m.expr(e).as_net()) else {
                return Err("a cell clock must be a direct input port");
            };
            edges.insert(if pos { Edge::pos(net) } else { Edge::neg(net) });
        }
        for (port, value) in &cell.inputs {
            if rising.is_none() || port.as_str() != "clk" {
                roots.push(*value);
            }
        }
    }
    let clock_nets: BTreeSet<_> = edges.iter().map(|e| e.net).collect();
    if !clock_nets
        .iter()
        .all(|n| m.ports.iter().any(|p| p.dir == PortDir::In && p.net == *n))
    {
        return Err("each clock must be a direct input port");
    }
    for (id, process) in m.processes.iter() {
        let reads = super::process_reads(m, process);
        if !reads.is_disjoint(&clock_nets) {
            return Err("the clock cannot also be read as data");
        }
        // Even a combinational process can forward a blocking write
        // to a second clocked process in the same simulation time slot.
        if reads
            .iter()
            .any(|n| blocking.get(n).is_some_and(|writer| *writer != id))
        {
            return Err("a clocked blocking write is read by another process");
        }
    }
    for assign in &m.assigns {
        roots.push(assign.value);
        lvalue_exprs(&assign.target, &mut |e| roots.push(e));
    }
    let mut seen = BTreeSet::new();
    while let Some(id) = roots.pop() {
        if seen.insert(id) {
            if let Some(net) = m.expr(id).as_net() {
                if clock_nets.contains(&net) {
                    return Err("the clock cannot also be read as data");
                }
                if blocking.contains_key(&net) {
                    return Err(
                        "a clocked blocking write is read by a continuous assignment or cell",
                    );
                }
            }
            roots.extend(operands(&m.expr(id).kind));
        }
    }
    if let Some(span) = asynchronous {
        diags.push(
            Diagnostic::warning("formal checking samples asynchronous reset only at active clock edges")
                .with_code("S0056")
                .with_span(span)
                .with_note("a sampled reset affects the next frame. Pulses entirely between edges are outside this model"),
        );
    }
    Ok(edges.len() > 1)
}

/// An immediate assertion on a reset event would require another
/// observation between formal frames. Require the reset arm to contain
/// only constant register updates, so every assertion runs on a clock.
fn check_reset(m: &Module, process: &Process, resets: &[Edge]) -> Result<(), &'static str> {
    let [reset] = resets else {
        return Err("only one asynchronous reset is supported");
    };
    if reset.polarity == Polarity::Any
        || !m
            .ports
            .iter()
            .any(|p| p.dir == PortDir::In && p.net == reset.net)
    {
        return Err("an asynchronous reset must be an edge of an input port");
    }
    let mut body = &process.body;
    while let [
        Stmt {
            kind: StmtKind::Block { body: nested, .. },
            ..
        },
    ] = body.as_slice()
    {
        body = nested;
    }
    let [
        Stmt {
            kind: StmtKind::If { cond, then_, .. },
            ..
        },
    ] = body.as_slice()
    else {
        return Err("an asynchronous reset must guard the whole process");
    };
    let (signal, high) = super::reset_polarity(m, *cond);
    if m.expr(signal).as_net() != Some(reset.net) || high != (reset.polarity == Polarity::Pos) {
        return Err("the first branch must test the active level of the asynchronous reset");
    }
    let mut valid = true;
    walk_block(then_, &mut |s| {
        valid &= match s.kind {
            StmtKind::Block { .. } => true,
            StmtKind::Assign {
                target: Lvalue::Net(_),
                value,
                delay: None,
                ..
            } => crate::synth::eval::eval_closed(m, value).is_some_and(|v| v.is_fully_known()),
            _ => false,
        };
    });
    if !valid {
        return Err(
            "the asynchronous reset branch may only assign known constants. Assertions must run on a clock edge",
        );
    }
    Ok(())
}

/// Reject unsupported statements even inside a dead branch. The executor
/// checks loop bounds, flow control and reads of unwritten locals.
fn check(m: &Module, clocked: bool, statements: &[&Stmt]) -> Result<(), &'static str> {
    let mut stack = Vec::new();
    for stmt in statements {
        match stmt.kind {
            StmtKind::Assert { cond, severity, .. } => {
                // Simulation helpers for recursion bounds and dynamic arrays
                // also use Assert, with failure severity.
                if severity != ReportSeverity::Error {
                    return Err("only error-severity assertions are supported");
                }
                if !m.expr(cond).ty.is_bit() {
                    return Err("the assertion condition must be one bit");
                }
                stack.push(cond);
                continue;
            }
            StmtKind::Assign {
                target: Lvalue::Net(_),
                kind,
                delay: None,
                ..
            } if clocked || kind == AssignKind::Blocking => {}
            StmtKind::Assign {
                kind: AssignKind::NonBlocking,
                ..
            } if !clocked => {
                return Err("non-blocking assignments need a single-clock process");
            }
            StmtKind::Assign { .. } => {
                return Err("only undelayed assignments to whole nets are supported");
            }
            StmtKind::Case {
                qualifier: CaseQualifier::Unique,
                ..
            } => {
                return Err("a unique case can select several arms in parallel");
            }
            StmtKind::For {
                ref init, ref step, ..
            } => {
                if init
                    .iter()
                    .chain(step)
                    .any(|(lv, _)| !matches!(lv, Lvalue::Net(_)))
                {
                    return Err("loop assignments must write whole nets");
                }
            }
            StmtKind::Block { .. }
            | StmtKind::If { .. }
            | StmtKind::Case { .. }
            | StmtKind::While { .. }
            | StmtKind::Repeat { .. }
            | StmtKind::Break
            | StmtKind::Continue => {}
            _ => return Err("the process contains timing controls or unsupported statements"),
        }
        stmt_exprs(stmt, &mut |e| stack.push(e));
    }
    let mut seen = BTreeSet::new();
    while let Some(id) = stack.pop() {
        if !seen.insert(id) {
            continue;
        }
        if !m.expr(id).ty.is_bits() {
            return Err("only bit-vector expressions are supported");
        }
        match &m.expr(id).kind {
            ExprKind::Const(c) if !c.is_fully_known() => {
                return Err("the process contains an x or z literal");
            }
            ExprKind::Call { .. } | ExprKind::MemRead { .. } => {
                return Err("calls and memory reads are unsupported");
            }
            kind => stack.extend(operands(kind)),
        }
    }
    Ok(())
}

/// One property per executed assertion, including each unrolled iteration.
/// Allocate names together after lowering so they cannot clash with any
/// process's generated wires.
pub(super) fn emit(
    m: &mut Module,
    properties: Vec<(ExprId, Span, Option<Edge>)>,
    stats: &mut PassStats,
) -> Vec<(crate::ir::NetId, Edge)> {
    let mut samples = Vec::new();
    if properties.is_empty() {
        return samples;
    }
    let mut names = FreshNames::nets(m);
    for (index, (value, span, edge)) in properties.into_iter().enumerate() {
        let ty = m.expr(value).ty.clone();
        let net = add_wire_in(m, &mut names, &format!("assert${}", index + 1), ty, span);
        if let Some(edge) = edge {
            samples.push((net, edge));
        }
        m.nets[net].attrs.set("formal_assert", 1);
        m.assigns.push(Assign {
            target: Lvalue::Net(net),
            value,
            delay: None,
            attrs: Attrs::new(),
            span,
        });
        stats.bump("assertions lowered", 1);
        stats.bump("assigns", 1);
    }
    samples
}
