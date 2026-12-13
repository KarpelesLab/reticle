//! Check the event and statement forms before symbolic execution. The
//! executor captures the path and the condition together at each assertion,
//! before a branch merges or a loop updates its induction variable.

use std::collections::BTreeSet;

use crate::diag::{Diagnostic, Diagnostics};
use crate::ir::expr::operands;
use crate::ir::walk::{stmt_exprs, walk_block};
use crate::ir::{
    Arena, Assign, AssignKind, Attrs, CaseQualifier, ExprId, ExprKind, Lvalue, Module, Process,
    ProcessId, ProcessKind, ReportSeverity, Stmt, StmtKind,
};
use crate::source::Span;
use crate::synth::PassStats;
use crate::synth::util::{FreshNames, add_wire_in};

/// On rejection retain the processes so a later formal check cannot
/// mistake a module missing its assertions for a successful proof.
pub(super) fn validate(
    m: &Module,
    processes: &Arena<ProcessId, Process>,
    diags: &mut Diagnostics,
) -> bool {
    let mut valid = true;
    for process in processes.values() {
        let mut statements = Vec::new();
        walk_block(&process.body, &mut |s| statements.push(s));
        let mut assertions = statements
            .iter()
            .filter(|s| matches!(s.kind, StmtKind::Assert { .. }));
        let Some(first) = assertions.next() else {
            continue;
        };
        if let Err(reason) = check(m, &process.kind, &statements) {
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
    valid
}

/// Reject unsupported statements even inside a dead branch. The executor
/// checks loop bounds, flow control and reads of unwritten locals.
fn check(m: &Module, kind: &ProcessKind, statements: &[&Stmt]) -> Result<(), &'static str> {
    if !matches!(kind, ProcessKind::Comb) {
        return Err("the process is not combinational with implicit sensitivity");
    }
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
                kind: AssignKind::Blocking,
                delay: None,
                ..
            } => {}
            StmtKind::Assign { .. } => {
                return Err("only undelayed blocking assignments to whole nets are supported");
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
pub(super) fn emit(m: &mut Module, properties: Vec<(ExprId, Span)>, stats: &mut PassStats) {
    if properties.is_empty() {
        return;
    }
    let mut names = FreshNames::nets(m);
    for (index, (value, span)) in properties.into_iter().enumerate() {
        let ty = m.expr(value).ty.clone();
        let net = add_wire_in(m, &mut names, &format!("assert${}", index + 1), ty, span);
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
}
