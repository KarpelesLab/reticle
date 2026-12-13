//! Fixed-cycle `assert property` monitors for formal lowering.
//!
//! Each clock tick launches an independent attempt. For an implication
//! delayed by N ticks, bit N-1 of a shift register says whether this tick
//! owes a check. Its zero initial value means that no attempt predates
//! frame zero. Nonblocking updates preserve the sampled values seen by
//! the assertion and allow a new match every tick.
//!
//! A disabled tick abandons all active attempts and starts none. The
//! formal frame cannot see pulses between ticks or values after the
//! sampled edge, so require explicit sampling for internal signals.

use super::super::{codes, scope::Symbol};
use super::stmt::side_effect_free_value;
use super::{DriverKey, Evaluator, Lowerer, Sink, VType, Value};
use crate::ir::{AssignKind, AttrValue, Const, PortDir, ProcessKind, ReportSeverity};
use crate::verilog::ast::{
    AssertKind, Assertion, ClockedProperty, Edge, EventControlKind, Expr, ExprKind, Item, UnaryOp,
};

/// Bound the state one property can add before synthesis or bit blasting.
const MAX_DELAY: u32 = 1024;

impl<'cx, 'ast> Lowerer<'cx, 'ast> {
    /// A module-level assertion becomes a sampled process only in the
    /// opt-in formal frontend. Simulation continues to diagnose SVA.
    pub(super) fn clocked_assertion(&mut self, a: &'ast Assertion, item: &'ast Item) {
        let span = item.span;
        if a.kind != AssertKind::Assert {
            self.env
                .unsupported(span, &format!("concurrent `{}`", a.kind.as_str()));
            return;
        }
        let Some(prop) = a.clocked.as_deref() else {
            self.env.unsupported(
                span,
                "concurrent property (use one clock edge and an expression or fixed-delay implication, e.g. `@(posedge clk) a |-> ##2 b`)",
            );
            return;
        };
        if !matches!(&prop.clock.kind, EventControlKind::List(events)
            if matches!(events.as_slice(), [e] if e.iff.is_none()
                && matches!(e.edge, Some(Edge::Posedge | Edge::Negedge))
                && matches!(e.expr.kind, ExprKind::Ident(_))))
        {
            self.env.unsupported(
                prop.clock.span,
                "a property clock other than a single posedge or negedge of a signal",
            );
            return;
        }
        let Some(delay) = self.property_delay(prop) else {
            self.env.unsupported(span, &format!(
                "property delay (expected a constant total of 0 to {MAX_DELAY} clock ticks, including `|=>`)"
            ));
            return;
        };
        if !side_effect_free_value(&prop.consequent)
            || prop
                .antecedent
                .as_ref()
                .is_some_and(|e| !side_effect_free_value(e))
        {
            self.env.unsupported(
                span,
                "a property operand with a call, side effect or unsupported expression",
            );
            return;
        }
        let disable = match &prop.disable {
            None => None,
            Some(e) => {
                let Some(sampled) = self.property_disable(e) else {
                    self.env.unsupported(
                        e.span,
                        "`disable iff` needs a one-bit input, its inversion or `$sampled(expression)`",
                    );
                    return;
                };
                Some(sampled)
            }
        };
        let clocks = self.event_edges(&prop.clock);
        if clocks.len() != 1 {
            self.env
                .unsupported(prop.clock.span, "an unresolved property clock");
            return;
        }
        self.driver = DriverKey::Process(self.b.module().processes.len());
        self.b.span = span;
        let name = a.label.as_ref().map(|l| self.qualified(&l.name));
        let mut p = self.b.process(
            name.as_deref(),
            ProcessKind::Sequential {
                clocks,
                resets: Vec::new(),
            },
        );
        p.attrs = self.attrs_of(&item.attrs);
        let Some(message) = self.assertion_message(a, span, &mut p) else {
            return;
        };
        let start = match &prop.antecedent {
            Some(e) => self.expr_bit(e, &mut Sink::Proc(&mut p)),
            None => self.b.const_bit(true),
        };
        let check = self.expr_bit(&prop.consequent, &mut Sink::Proc(&mut p));
        let disable = disable.map(|e| self.expr_bit(e, &mut Sink::Proc(&mut p)));
        self.b.span = span;
        let due = if delay == 0 {
            start
        } else {
            let mut name = self.fresh("assert_pending");
            while self.b.module().net_by_name(&name).is_some() {
                name = self.fresh("assert_pending");
            }
            let Some(net) = self.new_net(name, VType::bits(delay), true, span) else {
                return;
            };
            self.b
                .net_attr(net, "init", AttrValue::Const(Const::zero(delay)));
            self.record_driver(net, self.driver, true, span);
            let old = self.b.net(net);
            let shifted = if delay == 1 {
                start
            } else {
                let recent = self.b.slice(old, delay - 2, 0);
                self.b.concat(vec![recent, start])
            };
            let next = match disable {
                Some(disable) => {
                    let zero = self.b.constant(Const::zero(delay));
                    self.b.mux(disable, zero, shifted)
                }
                None => shifted,
            };
            p.span = span;
            p.assign(net, next, AssignKind::NonBlocking);
            self.b.slice(old, delay - 1, delay - 1)
        };
        let vacuous = self.b.lnot(due);
        let skip = match disable {
            Some(disable) => self.b.lor(disable, vacuous),
            None => vacuous,
        };
        let cond = self.b.lor(skip, check);
        p.span = span;
        p.assert(cond, ReportSeverity::Error, message);
        self.b.end_process(p);
    }

    /// An internal net can change on the very edge that checks the
    /// property. An unsampled disable there would observe a different
    /// value from its pre-edge expression.
    fn property_disable(&mut self, e: &'ast Expr) -> Option<&'ast Expr> {
        if let ExprKind::Call { callee, args } = &e.kind
            && matches!(&callee.kind, ExprKind::SystemIdent(id) if id.name == "sampled")
            && let [a] = args.as_slice()
            && a.name.is_none()
        {
            return a.value.as_ref().filter(|v| side_effect_free_value(v));
        }
        let input = match &e.kind {
            ExprKind::Unary {
                op: UnaryOp::LogicNot | UnaryOp::BitNot,
                operand,
            } => operand,
            _ => e,
        };
        if matches!(input.kind, ExprKind::Ident(_))
            && let Some(Symbol::Net { net, .. }) = self.env.probe(|env| env.resolve_path(input))
            && self.net_width(net) == 1
            && self
                .b
                .module()
                .ports
                .iter()
                .any(|p| p.net == net && p.dir == PortDir::In)
        {
            self.env.warning(
                codes::SAMPLED_DISABLE,
                e.span,
                "sampling `disable iff` on the property clock ignores changes between ticks",
            );
            return Some(e);
        }
        None
    }

    /// `a |=> ##N b` checks b one tick later than `a |-> ##N b`.
    fn property_delay(&mut self, prop: &'ast ClockedProperty) -> Option<u32> {
        let delay = match &prop.delay {
            None => 0,
            Some(e) => {
                if !side_effect_free_value(e) {
                    return None;
                }
                let Value::Logic(v) = self
                    .env
                    .probe(|env| Evaluator::new(env).eval_self(e).ok())?
                else {
                    return None;
                };
                if v.is_negative() {
                    return None;
                }
                u32::try_from(v.to_u64()?).ok()?
            }
        };
        delay
            .checked_add(u32::from(prop.non_overlapping))
            .filter(|n| *n <= MAX_DELAY)
    }
}
