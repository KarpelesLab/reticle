//! Convert simple immediate assertions before symbolic execution. A
//! blocking assignment at the assertion site sees precisely the values
//! visible there, including temporaries overwritten later in the block.

use std::collections::BTreeSet;

use crate::diag::{Diagnostic, Diagnostics};
use crate::ir::expr::operands;
use crate::ir::walk::{walk_block, walk_block_mut};
use crate::ir::{
    Arena, AssignKind, ExprKind, Lvalue, Module, Process, ProcessId, ProcessKind, ReportSeverity,
    Stmt, StmtKind,
};
use crate::synth::PassStats;
use crate::synth::util::{FreshNames, add_wire_in};

/// Check every assertion before rewriting any of them. A rejected module
/// retains its processes so a later check cannot mistake it for a proof.
pub(super) fn lower(
    m: &mut Module,
    processes: &mut Arena<ProcessId, Process>,
    stats: &mut PassStats,
    diags: &mut Diagnostics,
) -> bool {
    let mut valid = true;
    let mut found = false;
    for process in processes.values() {
        let mut statements = Vec::new();
        walk_block(&process.body, &mut |s| statements.push(s));
        let mut assertions = statements
            .iter()
            .filter(|s| matches!(s.kind, StmtKind::Assert { .. }));
        let Some(first) = assertions.next() else {
            continue;
        };
        found = true;
        if let Err(reason) = check(m, &process.kind, &statements) {
            let mut diagnostic =
                Diagnostic::error(format!("cannot lower immediate assertion: {reason}"))
                    .with_code("S0055")
                    .with_span(first.span)
                    .with_note(
                        "use an unconditional assertion in a straight-line combinational process",
                    );
            for other in assertions {
                diagnostic = diagnostic.with_secondary(other.span, "also in this process");
            }
            diags.push(diagnostic);
            valid = false;
        }
    }
    if !valid || !found {
        return valid;
    }
    let mut names = FreshNames::nets(m);
    let mut index = 0usize;
    for (_, process) in processes.iter_mut() {
        walk_block_mut(&mut process.body, &mut |stmt| {
            let StmtKind::Assert { cond, .. } = stmt.kind else {
                return;
            };
            index += 1;
            let ty = m.expr(cond).ty.clone();
            let net = add_wire_in(m, &mut names, &format!("assert${index}"), ty, stmt.span);
            m.nets[net].attrs.set("formal_assert", 1);
            stmt.kind = StmtKind::Assign {
                target: Lvalue::Net(net),
                value: cond,
                kind: AssignKind::Blocking,
                delay: None,
            };
            stats.bump("assertions lowered", 1);
        });
    }
    true
}

/// A read before the first write would refer to the previous activation
/// in simulation and the final driven value in a combinational netlist.
fn check(m: &Module, kind: &ProcessKind, statements: &[&Stmt]) -> Result<(), &'static str> {
    if !matches!(kind, ProcessKind::Comb) {
        return Err("the process is not combinational with implicit sensitivity");
    }
    let mut unwritten = BTreeSet::new();
    for stmt in statements {
        match stmt.kind {
            StmtKind::Assign {
                target: Lvalue::Net(net),
                kind: AssignKind::Blocking,
                delay: None,
                ..
            } => {
                unwritten.insert(net);
            }
            StmtKind::Assign { .. } => {
                return Err("only undelayed blocking assignments to whole nets are supported");
            }
            StmtKind::Assert { .. } | StmtKind::Block { .. } => {}
            _ => return Err("the process contains control flow or other unsupported statements"),
        }
    }
    let mut seen = BTreeSet::new();
    for stmt in statements {
        let (root, written) = match stmt.kind {
            StmtKind::Assign {
                target: Lvalue::Net(net),
                value,
                ..
            } => (value, Some(net)),
            StmtKind::Assert { cond, severity, .. } => {
                // Simulation helpers for recursion bounds and dynamic arrays
                // also use Assert, with failure severity.
                if severity != ReportSeverity::Error {
                    return Err("only error-severity assertions are supported");
                }
                if !m.expr(cond).ty.is_bit() {
                    return Err("the assertion condition must be one bit");
                }
                (cond, None)
            }
            _ => continue,
        };
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            if !seen.insert(id) {
                continue;
            }
            if !m.expr(id).ty.is_bits() {
                return Err("only bit-vector expressions are supported");
            }
            match &m.expr(id).kind {
                ExprKind::Net(net) if unwritten.contains(net) => {
                    return Err(
                        "a net assigned in the process is read before its first assignment",
                    );
                }
                ExprKind::Const(c) if !c.is_fully_known() => {
                    return Err("the process contains an x or z literal");
                }
                ExprKind::Call { .. } | ExprKind::MemRead { .. } => {
                    return Err("calls and memory reads are unsupported");
                }
                kind => stack.extend(operands(kind)),
            }
        }
        if let Some(net) = written {
            unwritten.remove(&net);
        }
    }
    Ok(())
}
