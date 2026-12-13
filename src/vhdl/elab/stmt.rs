//! Lowering sequential statements, and inlining subprograms.
//!
//! The IR's statement set is close enough to VHDL's that most of this is a
//! direct translation; the four places where it is not are worth naming.
//!
//! **Assignment kinds.** A signal assignment is a non-blocking assignment
//! and a variable assignment a blocking one, which is exactly the VHDL
//! rule: a signal takes its new value at the end of the current delta
//! cycle, a variable immediately.
//!
//! **`report` is an assertion that always fires.** `report m severity s`
//! is `assert false report m severity s`, so it lowers to
//! [`crate::ir::StmtKind::Assert`] with a constant-false condition. An
//! `assert` keeps its condition. The default severity is `error` for an
//! assertion and `note` for a report, as clause 10.3 and 10.4 prescribe.
//!
//! **Loops.** `for p in r loop` becomes [`crate::ir::StmtKind::For`] with a
//! variable net holding the parameter, so `exit` and `next` stay
//! expressible as `break` and `continue`; `while` and the bare `loop`
//! become `While` and `Forever`. The IR's `break` and `continue` leave the
//! innermost loop only; `exit`/`next` naming an outer loop goes through a
//! flag, and a loop whose parameter bounds a slice is unrolled (see
//! [`super::loops`]). Naming an outer loop used to be `V0701`.
//!
//! **Subprograms are inlined.** A call becomes: one variable net per
//! formal, an assignment of each `in` actual, the body's statements, and a
//! copy back of each `out` actual. A `signal`-class formal whose actual is
//! a plain signal is bound straight to that signal instead, so a procedure
//! that assigns to an `out signal` drives it directly. A function also
//! gets a result net, and `return e` assigns it and raises a "has
//! returned" flag that guards everything after the return. In a continuous
//! context the whole body goes into a generated combinational process, so
//! a function used in a concurrent assignment becomes a process and a net.
//! Recursion is `V0705`.

use crate::diag::Diagnostic;
use crate::ir::builder::BlockBuilder;
use crate::ir::{
    AssignKind, CaseArm, CaseKind, CaseQualifier, Delay, ExprId, Lvalue, NetId, ProcessKind,
    ReportSeverity, TimeUnit,
};
use crate::logic::Logic;
use crate::source::Span;
use crate::vhdl::ast::{self, Mode};
use crate::vhdl::sema::{DeclId, DeclKind, ObjectClass, SubprogramBody};

use super::codes;
use super::expr::Actual;
use super::lower::{Binding, DriverSite, Frame, Lowerer, Sink};
use super::types::{Layout, LayoutKind};

impl<'a> Lowerer<'a, '_> {
    // --- statement lists ----------------------------------------------------

    /// Lowers a list of sequential statements.
    pub(crate) fn stmts(&mut self, list: &'a [ast::SequentialStatement], out: &mut BlockBuilder) {
        let flag = self.frames.last().and_then(|f| f.flag);
        self.stmts_guarded(list, out, flag);
    }

    /// Lowers statements, guarding everything after a possible `return`
    /// with `if not returned`.
    fn stmts_guarded(
        &mut self,
        list: &'a [ast::SequentialStatement],
        out: &mut BlockBuilder,
        flag: Option<NetId>,
    ) {
        for (i, s) in list.iter().enumerate() {
            if let Some(flag) = flag
                && i > 0
                && list[..i].iter().any(may_return)
            {
                let mut inner = self.b.block();
                inner.span = s.span;
                self.stmts_guarded(&list[i..], &mut inner, Some(flag));
                self.b.span = s.span;
                let f = self.b.net(flag);
                let cond = self.b.lnot(f);
                out.span = s.span;
                out.if_(cond, inner.finish(), Vec::new());
                return;
            }
            self.stmt(s, out);
        }
    }

    fn stmt(&mut self, s: &'a ast::SequentialStatement, out: &mut BlockBuilder) {
        self.b.span = s.span;
        out.span = s.span;
        match &s.kind {
            ast::SequentialKind::Null => {}
            ast::SequentialKind::Wait {
                sensitivity,
                condition,
                timeout,
            } => self.wait_stmt(
                sensitivity.as_ref(),
                condition.as_ref(),
                timeout.as_ref(),
                s.span,
                out,
            ),
            ast::SequentialKind::Assertion(a) => self.assertion(a, out),
            ast::SequentialKind::Report { message, severity } => {
                let sev = self.severity_of(severity.as_ref(), ReportSeverity::Note);
                if self.cx.opts.lower_assertions {
                    // Simulation represents a report as a failing assertion.
                    // Keep even an error report out of the formal properties.
                    if self.diagnostic_message(message).is_some() {
                        self.report(
                            Diagnostic::note(
                                "standalone `report` omitted during assertion lowering",
                            )
                            .with_code(codes::REPORT_OMITTED)
                            .with_span(s.span),
                        );
                    }
                    return;
                }
                let msg = self.report_args(message, out);
                self.b.span = s.span;
                let cond = self.b.const_bit(false);
                out.span = s.span;
                out.assert(cond, sev, msg);
            }
            ast::SequentialKind::SignalAssignment(sa) => {
                self.signal_assignment(sa, AssignKind::NonBlocking, out);
            }
            ast::SequentialKind::VariableAssignment(va) => self.variable_assignment(va, out),
            ast::SequentialKind::ProcedureCall(call) => {
                self.procedure_call(call, out);
            }
            ast::SequentialKind::If(i) => self.if_stmt(i, out),
            ast::SequentialKind::Case(c) => self.case_stmt(c, out),
            ast::SequentialKind::Loop(l) => self.loop_stmt(s.label.as_ref(), l, out),
            ast::SequentialKind::Next { label, condition } => {
                self.jump(label.as_ref(), condition.as_ref(), false, s.span, out);
            }
            ast::SequentialKind::Exit { label, condition } => {
                self.jump(label.as_ref(), condition.as_ref(), true, s.span, out);
            }
            ast::SequentialKind::Return(e) => self.return_stmt(e.as_ref(), s.span, out),
        }
    }

    // --- individual statements ----------------------------------------------

    /// Sequential assertions and formal concurrent assertions share the
    /// same severity checks, source location and single-bit condition.
    pub(crate) fn assertion(&mut self, a: &'a ast::Assertion, out: &mut BlockBuilder) {
        let cond = self.cond(&a.condition, &mut Sink::Proc(out));
        let sev = self.severity_of(a.severity.as_ref(), ReportSeverity::Error);
        if self.cx.opts.lower_assertions && sev != ReportSeverity::Error {
            self.error(
                codes::UNSUPPORTED,
                a.span,
                "formal lowering supports only assertions with severity `error`",
            );
            return;
        }
        let msg = match &a.report {
            Some(m) if self.cx.opts.lower_assertions => {
                let Some(args) = self.diagnostic_message(m) else {
                    return;
                };
                args
            }
            Some(m) => self.report_args(m, out),
            None => {
                // xsim prints `Assertion violation` for an assertion with
                // no `report`, which clause 10.3 leaves to the
                // implementation; measured, not quoted.
                self.b.span = a.span;
                vec![self.b.string("Assertion violation")]
            }
        };
        out.span = a.span;
        out.assert(cond, sev, msg);
    }

    /// Message expressions disappear in formal lowering. A function
    /// inlined here could contain assignments or assertions of its own.
    /// Never discard them or splice them unconditionally into the process.
    fn diagnostic_message(&mut self, e: &'a ast::Expr) -> Option<Vec<ExprId>> {
        let mut block = self.b.block();
        block.span = e.span();
        let args = self.report_args(e, &mut block);
        if !block.finish().is_empty() {
            self.error(
                codes::UNSUPPORTED,
                e.span(),
                "formal lowering cannot discard statements evaluated in a report message",
            );
            return None;
        }
        Some(args)
    }

    /// The report arguments of an assertion: one expression, usually a
    /// string.
    fn report_args(&mut self, e: &'a ast::Expr, out: &mut BlockBuilder) -> Vec<ExprId> {
        match self.expr(e, &mut Sink::Proc(out)) {
            Some((id, _)) => self.message_args(id, e.span()),
            None => Vec::new(),
        }
    }

    /// The severity an expression names.
    pub(crate) fn severity_of(
        &mut self,
        e: Option<&'a ast::Expr>,
        default: ReportSeverity,
    ) -> ReportSeverity {
        let Some(e) = e else { return default };
        match self.eval(e).and_then(|v| v.as_enum()) {
            Some(0) => ReportSeverity::Note,
            Some(1) => ReportSeverity::Warning,
            Some(2) => ReportSeverity::Error,
            Some(3) => ReportSeverity::Failure,
            _ => {
                if self.cx.opts.lower_assertions {
                    self.error(
                        codes::UNSUPPORTED,
                        e.span(),
                        "formal lowering requires a static severity",
                    );
                }
                default
            }
        }
    }

    /// Lowers a signal assignment, in a process or concurrently.
    pub(crate) fn signal_assignment(
        &mut self,
        sa: &'a ast::SignalAssignment,
        kind: AssignKind,
        out: &mut BlockBuilder,
    ) {
        let Some((target, layout)) = self.lvalue(&sa.target, &mut Sink::Proc(out)) else {
            return;
        };
        let outer = self.transport;
        self.transport = is_transport(sa.delay.as_ref());
        self.signal_rhs(sa, &target, &layout, kind, out);
        self.transport = outer;
    }

    /// The right-hand side of a signal assignment.
    fn signal_rhs(
        &mut self,
        sa: &'a ast::SignalAssignment,
        target: &Lvalue,
        layout: &Layout,
        kind: AssignKind,
        out: &mut BlockBuilder,
    ) {
        let (target, layout) = (target.clone(), layout.clone());
        match &sa.rhs {
            ast::SignalAssignmentRhs::Simple(w) => {
                self.waveform(&target, &layout, w, kind, sa.span, out);
            }
            ast::SignalAssignmentRhs::Conditional(arms) => {
                self.conditional_waveform(&target, &layout, arms, kind, sa.span, out);
            }
            ast::SignalAssignmentRhs::Selected {
                selector,
                matching,
                arms,
            } => {
                self.selected_waveform(
                    &target, &layout, selector, *matching, arms, kind, sa.span, out,
                );
            }
            ast::SignalAssignmentRhs::Force { .. } => {
                self.unsupported(sa.span, "a `force` assignment");
            }
            ast::SignalAssignmentRhs::Release { .. } => {
                self.unsupported(sa.span, "a `release` assignment");
            }
        }
    }

    pub(crate) fn waveform(
        &mut self,
        target: &Lvalue,
        layout: &Layout,
        w: &'a ast::Waveform,
        kind: AssignKind,
        span: Span,
        out: &mut BlockBuilder,
    ) {
        let ast::Waveform::Elements(elems) = w else {
            // `unaffected` keeps the current value: nothing to emit.
            return;
        };
        for (i, el) in elems.iter().enumerate() {
            let value = self.expr_in(&el.value, layout, &mut Sink::Proc(out));
            // The first element of a waveform is inertial unless the
            // assignment says `transport`; the elements after it are
            // appended to what it scheduled (LRM 10.5.2.2).
            let inertial = i == 0 && !self.transport;
            let delay = el
                .after
                .as_ref()
                .and_then(|d| self.delay_of(d))
                .map(|d| d.with_inertial(inertial));
            out.span = span;
            match delay {
                Some(d) => out.assign_after(target.clone(), value, kind, d),
                None => out.assign(target.clone(), value, kind),
            }
        }
    }

    fn conditional_waveform(
        &mut self,
        target: &Lvalue,
        layout: &Layout,
        arms: &'a [ast::ConditionalWaveform],
        kind: AssignKind,
        span: Span,
        out: &mut BlockBuilder,
    ) {
        // `a when c else b when d else e` becomes nested `if`s.
        let Some((first, rest)) = arms.split_first() else {
            return;
        };
        let Some(cond) = &first.condition else {
            self.waveform(target, layout, &first.waveform, kind, span, out);
            return;
        };
        let c = self.cond(cond, &mut Sink::Proc(out));
        let mut then_ = self.b.block();
        then_.span = span;
        self.waveform(target, layout, &first.waveform, kind, span, &mut then_);
        let mut else_ = self.b.block();
        else_.span = span;
        if !rest.is_empty() {
            self.conditional_waveform(target, layout, rest, kind, span, &mut else_);
        }
        out.span = span;
        out.if_(c, then_.finish(), else_.finish());
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "one parameter per syntactic part"
    )]
    fn selected_waveform(
        &mut self,
        target: &Lvalue,
        layout: &Layout,
        selector: &'a ast::Expr,
        matching: bool,
        arms: &'a [ast::SelectedWaveform],
        kind: AssignKind,
        span: Span,
        out: &mut BlockBuilder,
    ) {
        let Some((subject, sub_layout)) = self.expr(selector, &mut Sink::Proc(out)) else {
            return;
        };
        let mut ir_arms = Vec::new();
        let mut default = None;
        for arm in arms {
            let mut body = self.b.block();
            body.span = arm.span;
            self.waveform(target, layout, &arm.waveform, kind, arm.span, &mut body);
            let body = body.finish();
            if arm
                .choices
                .iter()
                .any(|c| matches!(c, ast::Choice::Others(_)))
            {
                default = Some(body);
                continue;
            }
            let values = self.choice_values(&arm.choices, &sub_layout, matching);
            ir_arms.push(CaseArm { values, body });
        }
        out.span = span;
        out.case(
            subject,
            if matching {
                CaseKind::Z
            } else {
                CaseKind::Plain
            },
            CaseQualifier::None,
            ir_arms,
            default,
        );
    }

    fn variable_assignment(&mut self, va: &'a ast::VariableAssignment, out: &mut BlockBuilder) {
        let Some((target, layout)) = self.lvalue(&va.target, &mut Sink::Proc(out)) else {
            return;
        };
        match &va.rhs {
            ast::VariableAssignmentRhs::Simple(e) => {
                let value = self.expr_in(e, &layout, &mut Sink::Proc(out));
                out.span = va.span;
                out.assign(target, value, AssignKind::Blocking);
            }
            ast::VariableAssignmentRhs::Conditional(arms) => {
                self.conditional_expr(&target, &layout, arms, va.span, out);
            }
            ast::VariableAssignmentRhs::Selected {
                selector,
                matching,
                arms,
            } => {
                let Some((subject, sub_layout)) = self.expr(selector, &mut Sink::Proc(out)) else {
                    return;
                };
                let mut ir_arms = Vec::new();
                let mut default = None;
                for arm in arms {
                    let value = self.expr_in(&arm.value, &layout, &mut Sink::Proc(out));
                    let mut body = self.b.block();
                    body.span = arm.span;
                    body.assign(target.clone(), value, AssignKind::Blocking);
                    let body = body.finish();
                    if arm
                        .choices
                        .iter()
                        .any(|c| matches!(c, ast::Choice::Others(_)))
                    {
                        default = Some(body);
                        continue;
                    }
                    let values = self.choice_values(&arm.choices, &sub_layout, *matching);
                    ir_arms.push(CaseArm { values, body });
                }
                out.span = va.span;
                out.case(
                    subject,
                    if *matching {
                        CaseKind::Z
                    } else {
                        CaseKind::Plain
                    },
                    CaseQualifier::None,
                    ir_arms,
                    default,
                );
            }
        }
    }

    fn conditional_expr(
        &mut self,
        target: &Lvalue,
        layout: &Layout,
        arms: &'a [ast::ConditionalExpr],
        span: Span,
        out: &mut BlockBuilder,
    ) {
        let Some((first, rest)) = arms.split_first() else {
            return;
        };
        let value = self.expr_in(&first.value, layout, &mut Sink::Proc(out));
        let Some(cond) = &first.condition else {
            out.span = span;
            out.assign(target.clone(), value, AssignKind::Blocking);
            return;
        };
        let c = self.cond(cond, &mut Sink::Proc(out));
        let mut then_ = self.b.block();
        then_.span = span;
        then_.assign(target.clone(), value, AssignKind::Blocking);
        let mut else_ = self.b.block();
        else_.span = span;
        if !rest.is_empty() {
            self.conditional_expr(target, layout, rest, span, &mut else_);
        }
        out.span = span;
        out.if_(c, then_.finish(), else_.finish());
    }

    fn if_stmt(&mut self, i: &'a ast::IfStatement, out: &mut BlockBuilder) {
        self.if_arms(&i.arms, i.else_statements.as_deref(), i.span, out);
    }

    fn if_arms(
        &mut self,
        arms: &'a [ast::IfArm],
        else_: Option<&'a [ast::SequentialStatement]>,
        span: Span,
        out: &mut BlockBuilder,
    ) {
        let Some((first, rest)) = arms.split_first() else {
            if let Some(stmts) = else_ {
                self.stmts(stmts, out);
            }
            return;
        };
        let c = self.cond(&first.condition, &mut Sink::Proc(out));
        let mut then_ = self.b.block();
        then_.span = first.span;
        self.stmts(&first.statements, &mut then_);
        let mut otherwise = self.b.block();
        otherwise.span = span;
        if rest.is_empty() {
            if let Some(stmts) = else_ {
                self.stmts(stmts, &mut otherwise);
            }
        } else {
            self.if_arms(rest, else_, span, &mut otherwise);
        }
        out.span = span;
        out.if_(c, then_.finish(), otherwise.finish());
    }

    fn case_stmt(&mut self, c: &'a ast::CaseStatement, out: &mut BlockBuilder) {
        let Some((subject, layout)) = self.expr(&c.expr, &mut Sink::Proc(out)) else {
            return;
        };
        if self.has_wide_range(c) {
            self.case_as_ifs(c, subject, &layout, out);
            return;
        }
        let mut arms = Vec::new();
        let mut default = None;
        for arm in &c.arms {
            let mut body = self.b.block();
            body.span = arm.span;
            self.stmts(&arm.statements, &mut body);
            let body = body.finish();
            if arm
                .choices
                .iter()
                .any(|ch| matches!(ch, ast::Choice::Others(_)))
            {
                default = Some(body);
                continue;
            }
            let values = self.choice_values(&arm.choices, &layout, c.matching);
            arms.push(CaseArm { values, body });
        }
        out.span = c.span;
        out.case(
            subject,
            if c.matching {
                CaseKind::Z
            } else {
                CaseKind::Plain
            },
            CaseQualifier::None,
            arms,
            default,
        );
    }

    /// True when a choice of `c` is a range of more values than are worth
    /// listing one by one, `integer'low to -1`.
    fn has_wide_range(&mut self, c: &'a ast::CaseStatement) -> bool {
        c.arms
            .iter()
            .flat_map(|a| a.choices.iter())
            .any(|ch| match ch {
                ast::Choice::Range(r) => self
                    .static_range(r)
                    .is_some_and(|(l, rr)| (i128::from(l) - i128::from(rr)).abs() > 1024),
                _ => false,
            })
    }

    /// A `case` with a wide range choice, as a chain of `if`s: the choices
    /// of a `case` do not overlap, so testing them in order selects the
    /// same alternative. (Every value of the range was listed as a choice
    /// before, up to 1024 of them, and more was `V0712`.)
    fn case_as_ifs(
        &mut self,
        c: &'a ast::CaseStatement,
        subject: crate::ir::ExprId,
        layout: &Layout,
        out: &mut BlockBuilder,
    ) {
        let mut default: Option<crate::ir::Block> = None;
        let mut tests: Vec<(crate::ir::ExprId, crate::ir::Block)> = Vec::new();
        for arm in &c.arms {
            let mut body = self.b.block();
            body.span = arm.span;
            self.stmts(&arm.statements, &mut body);
            let body = body.finish();
            let mut cond: Option<crate::ir::ExprId> = None;
            for ch in &arm.choices {
                let test = match ch {
                    ast::Choice::Others(_) => {
                        default = Some(body.clone());
                        continue;
                    }
                    ast::Choice::Expr(e) => {
                        let v = self.expr_in(e, layout, &mut Sink::Proc(out));
                        self.b.span = e.span();
                        self.b.eq(subject, v)
                    }
                    ast::Choice::Range(r) => {
                        let Some((l, rr)) = self.static_range(r) else {
                            self.error(
                                codes::NOT_STATIC,
                                r.span(),
                                "a choice range must be static",
                            );
                            continue;
                        };
                        let (lo, hi) = if l <= rr { (l, rr) } else { (rr, l) };
                        let w = layout.width.max(1);
                        self.b.span = r.span();
                        let lo = self
                            .b
                            .constant(Logic::from_i64(lo, w).with_signed(layout.signed));
                        let hi = self
                            .b
                            .constant(Logic::from_i64(hi, w).with_signed(layout.signed));
                        let above = self.b.ge(subject, lo);
                        let below = self.b.le(subject, hi);
                        self.b.land(above, below)
                    }
                };
                cond = Some(match cond {
                    Some(prev) => self.b.lor(prev, test),
                    None => test,
                });
            }
            if let Some(cond) = cond {
                tests.push((cond, body));
            }
        }
        let mut chain = default.unwrap_or_default();
        for (cond, body) in tests.into_iter().rev() {
            let mut b = self.b.block();
            b.span = c.span;
            b.if_(cond, body, chain);
            chain = b.finish();
        }
        for s in chain {
            out.span = s.span;
            out.push(s.kind);
        }
    }

    /// The constants a choice list selects.
    ///
    /// In a matching `case?` or `select?` (`matching`), a `'-'` of a choice
    /// matches anything (IEEE 1076-2008 clause 10.9). The statement lowers
    /// to the IR's `casez`, whose wildcard is `z`, so those bits become
    /// `z`; before, `'-'` became `x` like every unknown and `"1--"`
    /// matched nothing (measured against xsim). The one difference left
    /// is that a `'Z'` in the *subject* is a wildcard to `casez` too.
    pub(crate) fn choice_values(
        &mut self,
        choices: &'a [ast::Choice],
        layout: &Layout,
        matching: bool,
    ) -> Vec<ExprId> {
        let mut out = Vec::new();
        for c in choices {
            match c {
                ast::Choice::Others(_) => {}
                ast::Choice::Expr(e) => {
                    let mut id = self.expr_in(e, layout, &mut Sink::Cont);
                    if matching
                        && let Some(mask) = self.dash_mask(e, layout.width.max(1))
                        && let Some(c) = self.b.module().expr(id).as_const().cloned()
                    {
                        let mut c = c;
                        for i in 0..mask.width().min(c.width()) {
                            if mask.bit(i) == crate::logic::Bit::One {
                                c.set_bit(i, crate::logic::Bit::Z);
                            }
                        }
                        self.b.span = e.span();
                        id = self.b.constant(c);
                    }
                    out.push(id);
                }
                ast::Choice::Range(r) => {
                    let Some((l, rr)) = self.static_range(r) else {
                        self.error(codes::NOT_STATIC, r.span(), "a choice range must be static");
                        continue;
                    };
                    let (lo, hi) = if l <= rr { (l, rr) } else { (rr, l) };
                    if hi - lo > 1024 {
                        self.error(
                            codes::LIMIT,
                            r.span(),
                            "this choice range covers more than 1024 values",
                        );
                        continue;
                    }
                    for v in lo..=hi {
                        let c = Logic::from_i64(v, layout.width.max(1)).with_signed(layout.signed);
                        out.push(self.b.constant(c));
                    }
                }
            }
        }
        out
    }

    fn return_stmt(&mut self, e: Option<&'a ast::Expr>, span: Span, out: &mut BlockBuilder) {
        let Some(mut frame) = self.frames.last().cloned() else {
            self.unsupported(span, "`return` outside a subprogram");
            return;
        };
        if frame.lazy_result
            && frame.result.is_none()
            && let Some(e) = e
            && let Some((id, layout)) = self.expr(e, &mut Sink::Proc(out))
        {
            let name = self.fresh("result");
            if let Some(net) = self.new_net(name, layout.clone(), false, span) {
                out.span = span;
                out.assign(Lvalue::Net(net), id, AssignKind::Blocking);
                if let Some(top) = self.frames.last_mut() {
                    top.result = Some(net);
                    top.result_layout = Some(layout.clone());
                }
                frame.result = Some(net);
                frame.result_layout = Some(layout);
                if let Some(flag) = frame.flag {
                    self.b.span = span;
                    let one = self.b.const_bit(true);
                    out.span = span;
                    out.assign(Lvalue::Net(flag), one, AssignKind::Blocking);
                }
                return;
            }
        }
        if let (Some(e), Some(net), Some(layout)) = (e, frame.result, frame.result_layout.clone()) {
            let value = self.expr_in(e, &layout, &mut Sink::Proc(out));
            out.span = span;
            out.assign(Lvalue::Net(net), value, AssignKind::Blocking);
        }
        if let Some(flag) = frame.flag {
            self.b.span = span;
            let one = self.b.const_bit(true);
            out.span = span;
            out.assign(Lvalue::Net(flag), one, AssignKind::Blocking);
        }
    }

    // --- time ---------------------------------------------------------------

    /// A static delay, in the largest unit that divides it evenly.
    pub(crate) fn delay_of(&mut self, e: &'a ast::Expr) -> Option<Delay> {
        let fs = self.eval_int(e)?;
        let fs = u64::try_from(fs).ok()?;
        Some(delay_from_fs(fs))
    }

    /// A time-valued expression, as a femtosecond count.
    pub(crate) fn time_expr(&mut self, e: &'a ast::Expr, out: &mut BlockBuilder) -> ExprId {
        if let Some(fs) = self.eval_int(e).and_then(|v| i64::try_from(v).ok()) {
            self.b.span = e.span();
            return self.b.constant(Logic::from_i64(fs, 64).with_signed(true));
        }
        let layout = Layout {
            kind: LayoutKind::Physical,
            width: 64,
            signed: true,
            ty: self.a().builtins.time,
        };
        self.expr_in(e, &layout, &mut Sink::Proc(out))
    }

    // --- subprogram calls ---------------------------------------------------

    /// The declaration of a subprogram that has a body.
    ///
    /// A subprogram alias copies the profile of the subprogram it names at
    /// the point the alias is written, which in a package declaration is
    /// before the body exists; the same profile declared elsewhere with a
    /// body is the one to inline.
    pub(crate) fn subprogram_with_body(&self, d: DeclId) -> DeclId {
        // An alias carries a copy of the profile, so follow it first.
        let d = self.cx.alias_target.get(&d).copied().unwrap_or(d);
        let DeclKind::Subprogram { sig, body } = &self.a().decl(d).kind else {
            return d;
        };
        if !matches!(body, SubprogramBody::None) {
            return d;
        }
        let name = self.a().decl(d).name;
        for &cand in &self.cx.all_decls {
            if cand == d || self.a().decl(cand).name != name {
                continue;
            }
            let DeclKind::Subprogram {
                sig: other,
                body: other_body,
            } = &self.a().decl(cand).kind
            else {
                continue;
            };
            if !matches!(other_body, SubprogramBody::Vhdl(_))
                || other.params.len() != sig.params.len()
                || !other
                    .params
                    .iter()
                    .zip(&sig.params)
                    .all(|(x, y)| self.a().same_base(x.ty, y.ty))
            {
                continue;
            }
            let ret_ok = match (other.ret, sig.ret) {
                (None, None) => true,
                (Some(x), Some(y)) => self.a().same_base(x, y),
                _ => false,
            };
            if ret_ok {
                return cand;
            }
        }
        d
    }

    /// A concurrent or sequential procedure call.
    pub(crate) fn procedure_call(&mut self, call: &'a ast::Name, out: &mut BlockBuilder) {
        let span = call.span();
        let Some(d) = self.a().decl_of(span) else {
            self.error(codes::UNSUPPORTED, span, "this call cannot be lowered");
            return;
        };
        let args: Vec<Actual<'a>> = match call {
            ast::Name::Call { args, .. } => args.iter().map(Actual::Assoc).collect(),
            _ => Vec::new(),
        };
        if self.native_procedure(d, span, out) {
            return;
        }
        if self.textio_procedure(d, &args, span, out).is_some() {
            return;
        }
        self.inline(d, &args, span, None, out);
    }

    /// Inlines a function call, returning its result.
    pub(crate) fn inline_function(
        &mut self,
        d: DeclId,
        args: &[Actual<'a>],
        span: Span,
        want: Option<&Layout>,
        sink: &mut Sink<'_>,
    ) -> Option<(ExprId, Layout)> {
        match sink {
            Sink::Proc(block) => {
                let mut b = std::mem::replace(*block, self.b.block());
                let r = self.inline(d, args, span, want, &mut b);
                **block = b;
                r
            }
            Sink::Cont => {
                let name = self.fresh("comb");
                let index = self.b.module().processes.len();
                let outer = self.driver;
                self.driver = super::lower::DriverKey::Process(index);
                let mut p = self.b.process(Some(&name), ProcessKind::Comb);
                p.span = span;
                let r = self.inline(d, args, span, want, &mut p);
                let pid = self.b.end_process(p);
                if let Some((id, _)) = &r
                    && let Some(net) = self.b.module().expr(*id).as_net()
                {
                    self.record_driver(net, DriverSite::Process(pid), true, span);
                }
                self.driver = outer;
                r
            }
        }
    }

    /// Inlines one subprogram call into an open block.
    #[allow(clippy::too_many_lines, reason = "one block per stage of inlining")]
    fn inline(
        &mut self,
        d: DeclId,
        args: &[Actual<'a>],
        span: Span,
        want: Option<&Layout>,
        out: &mut BlockBuilder,
    ) -> Option<(ExprId, Layout)> {
        let d = self.subprogram_with_body(super::lower::resolve_alias(self.a(), d));
        let spelling = self.a().decl(d).spelling.clone();
        if self.inlining.contains(&d) {
            self.report(
                Diagnostic::error(format!("`{spelling}` calls itself"))
                    .with_code(codes::RECURSION)
                    .with_label(span, "recursive call")
                    .with_secondary(self.a().decl(d).span, "declared here")
                    .with_note("a recursive subprogram cannot be inlined"),
            );
            return None;
        }
        let DeclKind::Subprogram { body, .. } = self.a().decl(d).kind.clone() else {
            return None;
        };
        let SubprogramBody::Vhdl(bspan) = body else {
            if self.report_not_bundled(d, span) {
                return None;
            }
            // A bundled package's subprograms are implemented natively.
            // The ones with a hardware meaning were lowered before this
            // point, so reaching here means the call has to be static.
            let note = match self.bundled_package_of(d) {
                Some(pkg) => format!(
                    "`{pkg}` is implemented natively; a call to `{spelling}` can only be \
                     evaluated where its arguments are known at elaboration"
                ),
                None => "a `foreign` or undefined subprogram cannot be lowered".to_owned(),
            };
            self.report(
                Diagnostic::error(format!("`{spelling}` has no body to inline"))
                    .with_code(codes::UNSUPPORTED)
                    .with_span(span)
                    .with_note(note),
            );
            return None;
        };
        let Some(def) = self.cx.ast.body(bspan) else {
            self.unsupported(span, "this subprogram body");
            return None;
        };

        let formals = super::lower::interface_objects(&def.spec.params);
        let frame_name = self.fresh(&sanitise_call(&spelling));
        // Actuals are evaluated in the caller's scope, before the frame.
        let mut bound: Vec<(DeclId, FormalBinding)> = Vec::new();
        let mut copies: Vec<(DeclId, Lvalue, Layout)> = Vec::new();
        for (i, (ident, obj)) in formals.iter().enumerate() {
            let Some(fd) = self.cx.object_decl_at(ident.span) else {
                continue;
            };
            let DeclKind::Object {
                ty, class, mode, ..
            } = self.a().decl(fd).kind
            else {
                continue;
            };
            let mode = mode.unwrap_or(Mode::In);
            let actual = pick_actual(self, args, i, ident);
            // An unconstrained formal (`a : bit_vector`) takes its width
            // and bounds from the actual, as clause 5.3.2.2 prescribes. An
            // `in` actual is lowered here to learn them — a literal, a
            // slice or a concatenation has no subtype of its own to read —
            // and that value is the one passed.
            let mut prebuilt: Option<(ExprId, Layout)> = None;
            let layout = match self.layout_of_type_quiet(ty, ident.span) {
                Some(l) => l,
                None => {
                    let mut from_actual = actual
                        .and_then(Actual::expr)
                        .and_then(|e| self.layout_at(e.span()));
                    if from_actual.is_none()
                        && matches!(mode, Mode::In)
                        && let Some(ae) = actual.and_then(Actual::expr)
                        && let Some((id, l)) = self.build(ae, None, &mut Sink::Proc(out))
                    {
                        from_actual = Some(l.clone());
                        prebuilt = Some((id, l));
                    }
                    match from_actual.or_else(|| want.cloned()) {
                        Some(l) => Layout { ty, ..l },
                        None => {
                            self.layout_of_type(ty, ident.span);
                            continue;
                        }
                    }
                }
            };
            let is_in = matches!(mode, Mode::In | Mode::Inout);
            let is_out = matches!(mode, Mode::Out | Mode::Inout | Mode::Buffer);
            // A `signal` formal bound to a plain signal is aliased, so an
            // assignment inside the body drives the caller's signal.
            if class == ObjectClass::Signal
                && let Some(ae) = actual.and_then(Actual::expr)
                && let ast::Expr::Name(n) = ae
                && let Some((Lvalue::Net(net), l)) = self.lvalue_name(n, &mut Sink::Proc(out))
            {
                bound.push((fd, FormalBinding::Alias(net, l)));
                continue;
            }
            let vname = format!("{frame_name}.{}", ident.name);
            let vname = self.unique(vname);
            let Some(net) = self.new_net(vname, layout.clone(), false, ident.span) else {
                continue;
            };
            if is_in {
                let value = match (actual.and_then(Actual::expr), prebuilt.take()) {
                    (Some(ae), Some((id, from))) => self.coerce(id, &from, &layout, ae.span()),
                    (Some(ae), None) => self.expr_in(ae, &layout, &mut Sink::Proc(out)),
                    (None, _) => match &obj.default {
                        Some(def) => self.expr_in(def, &layout, &mut Sink::Proc(out)),
                        None => self.zero_of(&layout),
                    },
                };
                out.span = span;
                out.assign(Lvalue::Net(net), value, AssignKind::Blocking);
            }
            if is_out
                && let Some(ae) = actual.and_then(Actual::expr)
                && let ast::Expr::Name(n) = ae
                && let Some((lv, l)) = self.lvalue_name(n, &mut Sink::Proc(out))
            {
                copies.push((fd, lv, l));
            }
            bound.push((fd, FormalBinding::Local(net, layout)));
        }

        self.push_scope();
        self.inlining.push(d);
        let mut nets: Vec<(DeclId, NetId)> = Vec::new();
        for (fd, b) in bound {
            match b {
                FormalBinding::Alias(net, layout) => {
                    nets.push((fd, net));
                    self.bind(fd, Binding::Net { net, layout });
                }
                FormalBinding::Local(net, layout) => {
                    nets.push((fd, net));
                    self.bind(fd, Binding::Net { net, layout });
                }
            }
        }

        // The result and the "has returned" flag.
        let mut result = None;
        let mut result_layout = None;
        let mut lazy_result = false;
        if let Some(ret) = ret_type(self, d) {
            let layout = self
                .layout_of_type_quiet(ret, span)
                .or_else(|| want.cloned());
            match layout {
                Some(layout) => {
                    let rname = self.unique(format!("{frame_name}.result"));
                    if let Some(net) = self.new_net(rname, layout.clone(), false, span) {
                        result = Some(net);
                        result_layout = Some(layout);
                    }
                }
                // `function reverse (v : std_logic_vector) return
                // std_logic_vector` compared with a literal: the width is
                // the returned value's, known at the first `return`.
                None => lazy_result = true,
            }
        }
        let needs_flag =
            def.statements.iter().any(may_return) && !ends_with_return(&def.statements);
        let flag = if needs_flag {
            let fname = self.unique(format!("{frame_name}.returned"));
            let layout = self.bit_layout();
            let net = self.new_net(fname, layout, false, span);
            if let Some(net) = net {
                self.b.span = span;
                let zero = self.b.const_bit(false);
                out.span = span;
                out.assign(Lvalue::Net(net), zero, AssignKind::Blocking);
            }
            net
        } else {
            None
        };

        // The body's own declarations live under the frame's name, so a
        // local variable never shadows a signal of the architecture.
        let saved_prefix = std::mem::replace(&mut self.prefix, format!("{frame_name}."));
        self.in_subprogram += 1;
        let saved_inits = std::mem::take(&mut self.pending_inits);
        self.declarations(&def.decls);
        for (target, value, ispan) in std::mem::take(&mut self.pending_inits) {
            out.span = ispan;
            out.assign(target, value, AssignKind::Blocking);
        }
        self.pending_inits = saved_inits;
        self.in_subprogram -= 1;
        self.frames.push(Frame {
            result,
            result_layout: result_layout.clone(),
            flag,
            lazy_result,
        });
        self.stmts_guarded(&def.statements, out, flag);
        let frame = self.frames.pop();
        if lazy_result {
            result = frame.as_ref().and_then(|f| f.result);
            result_layout = frame.and_then(|f| f.result_layout);
            if result.is_none()
                && let Some(ret) = ret_type(self, d)
            {
                self.layout_of_type(ret, span);
            }
        }
        self.prefix = saved_prefix;

        // Copy `out` and `inout` formals back.
        for (fd, lv, l) in copies {
            let Some(Binding::Net { net, layout }) = self.lookup(fd).cloned() else {
                continue;
            };
            self.b.span = span;
            let value = self.b.net(net);
            let value = self.coerce(value, &layout, &l, span);
            out.span = span;
            out.assign(lv.clone(), value, AssignKind::Blocking);
            self.note_target(&lv, DriverSite::Fixed, span);
        }
        self.inlining.pop();
        self.pop_scope();
        let _ = nets;

        match (result, result_layout) {
            (Some(net), Some(layout)) => {
                self.b.span = span;
                Some((self.b.net(net), layout))
            }
            _ => None,
        }
    }
}

/// How a formal parameter is represented while a call is inlined.
enum FormalBinding {
    /// Aliased to the caller's signal.
    Alias(NetId, Layout),
    /// A local variable net.
    Local(NetId, Layout),
}

/// True when a delay mechanism is lowered as transport: `transport`
/// itself, and `reject t inertial`, whose pulse limit the IR's inertial
/// delay cannot express. It rejects every pulse shorter than the whole
/// delay; a shorter limit lets through the pulses longer than it, which
/// transport does too, and the pulses shorter than it as well, which it
/// should not.
pub(crate) fn is_transport(m: Option<&ast::DelayMechanism>) -> bool {
    match m {
        Some(ast::DelayMechanism::Transport(_)) => true,
        Some(ast::DelayMechanism::Inertial { reject, .. }) => reject.is_some(),
        None => false,
    }
}

/// The return type of a subprogram declaration.
fn ret_type(low: &Lowerer<'_, '_>, d: DeclId) -> Option<crate::vhdl::sema::TypeId> {
    match &low.a().decl(d).kind {
        DeclKind::Subprogram { sig, .. } => sig.ret,
        _ => None,
    }
}

/// Matches an actual to the formal at `index`, by name or by position.
fn pick_actual<'a>(
    low: &Lowerer<'a, '_>,
    args: &[Actual<'a>],
    index: usize,
    ident: &ast::Ident,
) -> Option<Actual<'a>> {
    for a in args {
        if let Some(f) = a.formal()
            && let ast::Expr::Name(ast::Name::Simple(n)) = f
            && n.name.eq_ignore_ascii_case(&ident.name)
        {
            return Some(*a);
        }
    }
    let _ = low;
    let positional: Vec<&Actual<'a>> = args.iter().filter(|a| a.formal().is_none()).collect();
    positional.get(index).copied().copied()
}

/// A subprogram name reduced to what a bare IR name allows.
fn sanitise_call(name: &str) -> String {
    let trimmed = name.trim_matches('"');
    let s = super::sanitise(trimmed);
    if s.is_empty() { "call".to_owned() } else { s }
}

/// True when a statement can execute a `return`.
fn may_return(s: &ast::SequentialStatement) -> bool {
    match &s.kind {
        ast::SequentialKind::Return(_) => true,
        ast::SequentialKind::If(i) => {
            i.arms.iter().any(|a| a.statements.iter().any(may_return))
                || i.else_statements
                    .as_ref()
                    .is_some_and(|e| e.iter().any(may_return))
        }
        ast::SequentialKind::Case(c) => c.arms.iter().any(|a| a.statements.iter().any(may_return)),
        ast::SequentialKind::Loop(l) => l.statements.iter().any(may_return),
        _ => false,
    }
}

/// True when the last statement is an unconditional `return`.
fn ends_with_return(stmts: &[ast::SequentialStatement]) -> bool {
    stmts
        .last()
        .is_some_and(|s| matches!(s.kind, ast::SequentialKind::Return(_)))
        && stmts.len() == stmts.iter().filter(|s| !may_return(s)).count() + 1
}

/// The largest whole unit a femtosecond count fits.
pub(crate) fn delay_from_fs(fs: u64) -> Delay {
    for unit in TimeUnit::ALL.into_iter().rev() {
        let scale = unit.in_fs();
        if fs.is_multiple_of(scale) && fs / scale > 0 {
            return Delay::new(fs / scale, unit);
        }
    }
    Delay::new(fs, TimeUnit::Fs)
}
