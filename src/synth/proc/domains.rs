//! A formal frame advances all clocks together. It projects to a valid
//! single-clock trace for each property separately if the property's
//! entire transitive fan-in uses at most its own clock and no assumptions
//! constrain the other traces. This is a structural check, before any
//! optimiser can erase a register, merge two clocks or fold a property.
//!
//! Propagate clock labels forward, including across state transitions,
//! so feedback and long register chains need no recursive traversal. A
//! node changes at most twice: unlabelled, one edge, several edges.

use std::collections::{BTreeMap, HashMap};

use crate::diag::{Diagnostic, Diagnostics};
use crate::ir::expr::operands;
use crate::ir::walk::lvalue_exprs;
use crate::ir::{CellId, CellKind, Edge, ExprId, ExprKind, MemoryId, Module, NetId};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Node {
    Net(NetId),
    Expr(ExprId),
    Memory(MemoryId),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Domain {
    One(Edge),
    Mixed,
}

#[derive(Default)]
struct Dependencies {
    users: HashMap<Node, Vec<Node>>,
    labels: HashMap<Node, Domain>,
    pending: Vec<Node>,
}

impl Dependencies {
    fn connect(&mut self, from: Node, to: Node) {
        self.users.entry(from).or_default().push(to);
    }

    fn mark(&mut self, node: Node, domain: Domain) {
        let merged = match self.labels.get(&node) {
            None => domain,
            Some(old) if *old == domain || *old == Domain::Mixed => return,
            Some(_) => Domain::Mixed,
        };
        self.labels.insert(node, merged);
        self.pending.push(node);
    }

    fn propagate(&mut self) {
        while let Some(node) = self.pending.pop() {
            let domain = self.labels[&node];
            // Once mixed, no future change can reach this node. Keeping
            // the fan-out for a single label allows a later second edge.
            for user in self.users.get(&node).cloned().unwrap_or_default() {
                self.mark(user, domain);
            }
        }
    }
}

/// Check all properties, including existing attributes and unclocked
/// assertions. Only a clocked assertion supplies an expected edge.
pub(super) fn independent(
    m: &Module,
    samples: Vec<(NetId, Edge)>,
    inverted: &BTreeMap<NetId, (CellId, ExprId)>,
    diags: &mut Diagnostics,
) -> bool {
    use Node::{Expr, Memory, Net};
    let mut deps = Dependencies::default();
    for (net, clock) in samples {
        deps.mark(Net(net), Domain::One(clock));
    }
    for (id, expr) in m.exprs.iter() {
        match expr.kind {
            ExprKind::Net(n) => deps.connect(Net(n), Expr(id)),
            ExprKind::MemRead { mem, .. } => deps.connect(Memory(mem), Expr(id)),
            _ => {}
        }
        for child in operands(&expr.kind) {
            deps.connect(Expr(child), Expr(id));
        }
    }
    for assign in &m.assigns {
        for n in assign.target.nets() {
            deps.connect(Expr(assign.value), Net(n));
            lvalue_exprs(&assign.target, &mut |e| deps.connect(Expr(e), Net(n)));
        }
    }
    for cell in m.cells.values() {
        let mut outputs: Vec<Node> = cell.outputs.iter().map(|(_, n)| Net(*n)).collect();
        if let CellKind::MemWrPort { mem, .. } = cell.kind {
            outputs.push(Memory(mem));
        }
        let rising = match cell.kind {
            CellKind::Dff { clk_pos, .. } => Some(clk_pos),
            CellKind::MemRdPort { clocked: true, .. }
            | CellKind::MemWrPort { clocked: true, .. } => Some(true),
            _ => None,
        };
        for output in outputs {
            if let Some(pos) = rising {
                let Some(clock) = cell.input("clk").and_then(|e| m.expr(e).as_net()) else {
                    diags.push(
                        Diagnostic::error("cannot establish the clock of a state element")
                            .with_code("S0055")
                            .with_span(cell.span),
                    );
                    return false;
                };
                // A falling-edge memory port uses the shared clock
                // inversion introduced by process lowering.
                let edge = inverted
                    .iter()
                    .find(|(_, (_, inv))| m.expr(*inv).as_net() == Some(clock))
                    .map_or_else(
                        || {
                            if pos {
                                Edge::pos(clock)
                            } else {
                                Edge::neg(clock)
                            }
                        },
                        |(source, _)| Edge::neg(*source),
                    );
                deps.mark(output, Domain::One(edge));
            }
            if let CellKind::MemRdPort { mem, .. } = cell.kind {
                deps.connect(Memory(mem), output);
            }
            for (port, value) in &cell.inputs {
                if rising.is_none() || port.as_str() != "clk" {
                    deps.connect(Expr(*value), output);
                }
            }
        }
    }
    deps.propagate();
    let mut valid = true;
    for (net, value) in m.nets.iter() {
        if !value.attrs.has_formal_property() {
            continue;
        }
        let reason = if value.attrs.is_set("formal_assume") {
            "an assumption can couple separate clock domains"
        } else if deps.labels.get(&Net(net)) == Some(&Domain::Mixed) {
            "the property depends on more than one clock or edge"
        } else {
            continue;
        };
        diags.push(
            Diagnostic::error(format!("cannot check `{}`: {reason}", value.name))
                .with_code("S0055")
                .with_span(value.span),
        );
        valid = false;
    }
    if valid {
        diags.push(Diagnostic::warning("formal checking samples independent clock domains together")
            .with_code("S0057").with_span(m.span)
            .with_note("each frame is one edge per domain. Relative clock timing is outside this model"));
    }
    valid
}
