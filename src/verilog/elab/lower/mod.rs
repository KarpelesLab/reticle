//! Lowering an elaborated module to [`crate::ir::Module`].
//!
//! This is where the AST becomes IR. One [`Lowerer`] builds one module
//! variant: it owns an [`crate::ir::builder::ModuleBuilder`] and a [`ScopeEnv`]
//! positioned in the module's scope, and walks the module body in three
//! passes.
//!
//! # Passes
//!
//! 1. **Subroutines and genvars.** Functions and tasks are recorded so a
//!    parameter declared later can call them.
//! 2. **Declarations, in source order.** Parameters (with the
//!    instantiation's overrides applied), typedefs, nets, variables,
//!    non-ANSI port declarations and `` `default_nettype `` directives. An
//!    unpacked variable becomes an [`crate::ir::Memory`], one of several
//!    dimensions with its elements in row order, a dynamic array or a queue
//!    with a size variable beside it (`dynamic`); every other declaration
//!    becomes an [`crate::ir::Net`] whose [`crate::ir::NetKind`] is `Wire`
//!    for nets and `Reg` for variables. Ports are bound to their
//!    nets at the end of this pass, in the order the header wrote them.
//! 3. **Behaviour.** `defparam`s first (they must reach instances that
//!    appear earlier in the file), then continuous assignments, `always` /
//!    `initial` blocks, gate primitives, instances and generate regions.
//!
//! # Process kinds
//!
//! The trigger of an `always` block decides its [`crate::ir::ProcessKind`]:
//!
//! | Source                                   | Kind                          |
//! |------------------------------------------|-------------------------------|
//! | `always_comb`, `always @*`, `always @(*)`| `Comb`                        |
//! | `always_latch`                           | `Comb` (the latch is inferred later) |
//! | `always_ff @(posedge clk)`, `always @(posedge clk or negedge rst)` | `Sequential { clocks, resets }` |
//! | `always @(a or b)` (no edges)            | `Sensitive`                   |
//! | `always` with no timing control          | `Free`                        |
//! | `initial`                                | `Initial`                     |
//!
//! An edge in the trigger list is a *reset* when the body tests its net in
//! the leading `if` / `else if` chain, which is the standard way an
//! asynchronous reset is written; every other edge is a clock. A block
//! whose body contains a delay, an event control or a `wait` is `Free`
//! whatever its header says, since it controls its own timing.
//!
//! # Uniquification
//!
//! A module instantiated with parameter overrides is elaborated once per
//! distinct override set and gets a name built from the base name and the
//! overrides: `fifo$WIDTH_8$DEPTH_4`. Values are sanitised to the
//! characters a bare IR name allows (`-1` becomes `m1`, other characters
//! become `_`); a collision appends `$2`, `$3` and so on. A module with no
//! overrides keeps its own name.

mod expr;
mod hier;
pub(crate) use hier::literal_index;
mod dynamic;
mod inst;
mod patterns;
mod proc;
mod stmt;
mod strings;
mod temporal;
mod udp;

use crate::diag::{Diagnostic, Diagnostics, Severity};
use crate::ir::builder::ModuleBuilder;
use crate::ir::{
    self, AttrValue, Attrs, Delay, Design, MemoryId, ModuleId, NetId, NetKind, PortDir,
    ProcessKind, Type,
};
use crate::source::Span;
use crate::verilog::ast::{self, Item, ItemKind};
use crate::verilog::token::Dialect;

use super::ElabOptions;
use super::codes;
use super::constant::{Evaluator, Value};
use super::decls::{self, Override, Overrides};
use super::env::{Context, ScopeEnv};
use super::hier::{ModuleDecl, Table};
use super::package;
use super::scope::Symbol;
use super::types::{self, Packed, Range, VType};
use super::width;

/// What an IR net was declared as, beside its type.
#[derive(Clone, Debug)]
struct NetInfo {
    /// The declared type.
    ty: VType,
    /// True for a variable (`reg`, `logic`, `int`), false for a net.
    is_var: bool,
    /// Where it was declared.
    span: Span,
}

/// A memory: a one-dimensional unpacked array.
#[derive(Clone, Debug)]
struct MemInfo {
    /// The element type.
    elem: VType,
    /// The declared dimension; the first of `dims`.
    range: Range,
    /// Every unpacked dimension, outermost first: one for `m [0:7]`, two
    /// for `m [0:3][0:1]`, which is kept as one memory of eight elements,
    /// the last dimension varying fastest (IEEE 1800-2017 §7.4.2).
    dims: Vec<Range>,
    /// For a dynamic array or a queue: the variable holding how many
    /// elements it has (`dynamic`).
    dynamic: Option<NetId>,
}

/// What drives a net, for the multiple-driver check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DriverKey {
    /// A continuous assignment or a gate.
    Continuous,
    /// The process with this index.
    Process(usize),
    /// An `initial` block or a declaration initialiser. These never
    /// conflict with anything: an initial value plus a driver is how every
    /// testbench clock is written.
    Initial,
    /// An instance output.
    Instance(usize),
}

/// One driver of a net.
#[derive(Clone, Copy, Debug)]
struct Driver {
    key: DriverKey,
    /// True when the driver assigns the whole net.
    whole: bool,
    span: Span,
}

/// A port of the module under construction, before it is bound to a net.
#[derive(Clone, Debug)]
struct PortSlot {
    /// The port name seen from outside.
    name: String,
    /// The name of the net inside: `name` itself but for an explicit port,
    /// `.a(a_pad)`, whose outside name `a` and net `a_pad` differ.
    internal: String,
    /// The direction.
    dir: PortDir,
    /// The net it exposes; `None` until the declaration is seen.
    net: Option<NetId>,
    /// Where it was declared.
    span: Span,
}

/// An interface port of a module, flattened into one IR port per signal.
#[derive(Clone, Debug)]
pub(crate) struct IfacePort {
    /// The port name as written (`bus`).
    pub name: String,
    /// The signals, as `(signal name, IR port name)` pairs in order.
    pub signals: Vec<(String, String)>,
}

/// Builds one IR module from one AST module.
pub(crate) struct Lowerer<'cx, 'ast> {
    env: ScopeEnv<'cx, 'ast>,
    b: ModuleBuilder,
    nets: Vec<NetInfo>,
    mems: Vec<MemInfo>,
    drivers: Vec<Vec<Driver>>,
    ports: Vec<PortSlot>,
    iface_ports: Vec<IfacePort>,
    /// `None` once `` `default_nettype none `` has been seen.
    default_nettype: Option<ast::NetType>,
    /// Counter for generated names (helper processes, inline frames).
    counter: u32,
    /// What the statements being lowered count as, for driver
    /// bookkeeping.
    driver: DriverKey,
    /// `defparam` overrides for instances of this module, by instance name.
    defparams: Vec<(Vec<String>, &'ast ast::Expr, Span)>,
    /// Subroutines currently being inlined, innermost last.
    inlining: Vec<String>,
    /// The subroutine of each of `inlining`, for a recursive call made
    /// where its name is its result.
    inlining_fns: Vec<crate::verilog::elab::scope::FnRef<'ast>>,
    /// The recursive frames inlined for the outermost call being inlined;
    /// see `expr::MAX_RECURSION_FRAMES`.
    recursion_frames: usize,
    /// Set for exactly one `build`: the node is a context-determined
    /// operand of an unsigned expression, so it is computed unsigned
    /// whatever its own operands are (IEEE 1364-2005 §5.5.1, §5.5.4).
    force_unsigned: bool,
    /// The `iff` of the `always` block being lowered, which guards its body.
    guard: Option<&'ast ast::Expr>,

    /// One entry per inlined subroutine: its result net and its "has
    /// returned" flag, when it needs one.
    inline_frames: Vec<(Option<NetId>, Option<NetId>)>,
    /// Beside each of `inline_frames`: the memory holding the result of a
    /// function that returns an unpacked array, with its type.
    array_frames: Vec<Option<(ir::MemoryId, VType)>>,
    /// The memory the last inlined call left its array result in.
    array_result: Option<(ir::MemoryId, VType)>,
    /// While the target of a `force` or `release` is lowered.
    forcing: bool,
    /// `wire x = expr;` initialisers waiting for the rest of their scope's
    /// declarations; see [`Lowerer::declarations`].
    net_inits: Vec<(NetId, &'ast ast::Expr, Option<Delay>, Span)>,
    /// The delays declared with nets, `wire #2 y;`, which every continuous
    /// assignment to the net takes on top of its own (IEEE 1364-2005
    /// §6.1.3).
    net_delays: Vec<(NetId, Delay)>,
    /// True while an instance array's connections are lowered: each keeps
    /// its own width, to be shared or cut per instance afterwards.
    natural_connections: bool,
    /// The module whose ports `connect` is connecting, for its interface
    /// ports' signals.
    connecting: Option<ModuleId>,
    /// The parameters the instance gives this module's interface ports'
    /// interfaces, as `(port, parameter, value)`.
    iface_params: Vec<(String, String, decls::Override)>,
}

/// Elaborates every root module of `files` and returns the design.
///
/// Diagnostics go to `diags`; `None` means an error was reported and no
/// usable design was produced. The returned design has passed
/// [`crate::ir::validate`]; a failure there is a bug in this frontend and is
/// reported as an internal error (`V0024`).
pub(crate) fn lower_all(
    files: &[(&ast::SourceFile, Dialect)],
    opts: &ElabOptions,
    diags: &mut Diagnostics,
) -> Option<Design> {
    let table = Table::collect(files, diags);
    let mut cx = Context::new(table, opts.clone());
    cx.diags.append(diags);
    package::elaborate_unit(&mut cx);

    // Which modules to elaborate as roots, and which is the top.
    let roots = cx.table.roots();
    let top_name = match &opts.top {
        Some(name) => {
            if !cx.table.modules.contains_key(name) {
                cx.diags.push(
                    Diagnostic::error(format!("no module named `{name}` to use as the top"))
                        .with_code(codes::TOP)
                        .with_note(if cx.table.order.is_empty() {
                            "the source declares no modules".to_owned()
                        } else {
                            format!("the source declares: {}", cx.table.order.join(", "))
                        }),
                );
                *diags = cx.diags;
                return None;
            }
            Some(name.clone())
        }
        None => roots.first().cloned(),
    };
    if top_name.is_none() && cx.table.modules.is_empty() {
        cx.diags.push(
            Diagnostic::warning("the source declares no modules")
                .with_code(codes::TOP)
                .with_note("elaboration produced an empty design"),
        );
    }

    // Without a top named, every root is elaborated with its default
    // parameters, so a file of independent modules yields a design holding
    // all of them. Naming the top keeps only its hierarchy, as Vivado and
    // Yosys' `hierarchy -top` do: a project's file list routinely carries
    // modules its configuration does not use — NewAE's Husky gateware has
    // one per SAD variant, and the ones its defines do not select drive
    // one register from two clock domains — and an error in a module
    // nothing instantiates says nothing about the design.
    let mut order: Vec<String> = Vec::new();
    if let Some(top) = &top_name {
        order.push(top.clone());
    }
    if opts.top.is_none() {
        for r in &roots {
            if !order.contains(r) {
                order.push(r.clone());
            }
        }
    }
    let mut top_id = None;
    for name in &order {
        let params = if Some(name) == top_name.as_ref() {
            top_overrides(&mut cx, name, opts)
        } else {
            Overrides::new()
        };
        let span = cx.table.modules[name].span();
        let id = elaborate_module(&mut cx, name, params, span);
        if Some(name) == top_name.as_ref() {
            top_id = id;
        }
    }
    cx.design.top = top_id;

    let mut design = cx.design;
    let mut out = cx.diags;
    if out.has_errors() {
        design.top = None;
        *diags = out;
        return None;
    }
    let mut problems = ir::validate::validate(&design);
    if !problems.is_empty() {
        for d in problems.iter() {
            out.push(
                Diagnostic::error(format!(
                    "internal error: lowered IR is invalid: {}",
                    d.message
                ))
                .with_code(codes::INTERNAL)
                .with_note("this is a bug in the Verilog frontend, not in the source"),
            );
        }
        problems = Diagnostics::new();
        drop(problems);
        *diags = out;
        return None;
    }
    *diags = out;
    Some(design)
}

/// Turns the caller's `--top` parameter overrides into [`Overrides`].
fn top_overrides(cx: &mut Context<'_>, module: &str, opts: &ElabOptions) -> Overrides {
    let mut over = Overrides::new();
    if opts.params.is_empty() {
        return over;
    }
    let span = cx.table.modules[module].span();
    for (name, text) in &opts.params {
        match crate::logic::Logic::parse_verilog(text) {
            Ok(l) => over.push(name.clone(), Override::Value(Value::Logic(l)), span),
            Err(_) => over.push(
                name.clone(),
                Override::Value(Value::Str(text.clone())),
                span,
            ),
        }
    }
    over
}

/// The name of the variant of `module` produced by `overrides`.
fn variant_name(cx: &Context<'_>, module: &str, applied: &[(String, Override)]) -> String {
    // The plain name, unless a top elaborated with overrides took it.
    if applied.is_empty() && !cx.module_names.contains(module) {
        return module.to_owned();
    }
    let mut name = String::from(module);
    for (param, value) in applied {
        name.push('$');
        name.push_str(&sanitise(param));
        name.push('_');
        name.push_str(&sanitise(&value.key_text()));
    }
    if !cx.module_names.contains(&name) {
        return name;
    }
    // Same spelling, different values: append a counter.
    for n in 2.. {
        let candidate = format!("{name}${n}");
        if !cx.module_names.contains(&candidate) {
            return candidate;
        }
    }
    name
}

/// Maps a parameter value's text to the characters a bare IR name allows.
fn sanitise(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for (i, c) in text.chars().enumerate() {
        match c {
            'A'..='Z' | 'a'..='z' | '0'..='9' | '_' => out.push(c),
            '-' if i == 0 => out.push('m'),
            _ => out.push('_'),
        }
    }
    out
}

/// The key identifying one parameter set of one module.
fn variant_key(module: &str, overrides: &Overrides) -> String {
    let mut applied: Vec<String> = overrides
        .entries()
        .map(|(n, v, ..)| format!("{n}={}", v.key_text()))
        .collect();
    applied.sort();
    format!("{module}#{}", applied.join(","))
}

/// Elaborates `module` with `overrides`, reusing an existing variant.
pub(crate) fn elaborate_module(
    cx: &mut Context<'_>,
    module: &str,
    mut overrides: Overrides,
    inst_span: Span,
) -> Option<ModuleId> {
    let key = variant_key(module, &overrides);
    if let Some(&id) = cx.cache.get(&key) {
        return Some(id);
    }
    let decl = cx.table.modules.get(module).copied()?;
    if cx.in_progress.contains(&key) {
        cx.diags.push(
            Diagnostic::error(format!("module `{module}` instantiates itself"))
                .with_code(codes::HIERARCHY)
                .with_label(inst_span, "recursive instantiation")
                .with_secondary(decl.span(), "module declared here"),
        );
        return None;
    }
    cx.in_progress.push(key.clone());

    // Positional overrides are matched to the parameters in declaration
    // order before anything is evaluated.
    name_positional(cx, &decl, &mut overrides);

    let scope = cx.scopes.push(Some(cx.unit), "");
    let dialect = decl.dialect;
    let mut low = {
        let mut env = ScopeEnv::new(cx, scope, dialect);
        env.own = Some((module.to_owned(), scope));
        // The module's own name resolves inside it, so `$dumpvars(0, tb)`
        // and hierarchical references to it work.
        env.declare(
            module,
            Symbol::Instance {
                module: module.to_owned(),
            },
            decl.span(),
        );
        let b = ModuleBuilder::new(module, decl.span());
        Lowerer {
            env,
            b,
            nets: Vec::new(),
            mems: Vec::new(),
            drivers: Vec::new(),
            ports: Vec::new(),
            iface_ports: Vec::new(),
            default_nettype: Some(ast::NetType::Wire),
            counter: 0,
            driver: DriverKey::Continuous,
            defparams: Vec::new(),
            inlining: Vec::new(),
            inlining_fns: Vec::new(),
            recursion_frames: 0,
            force_unsigned: false,

            guard: None,
            inline_frames: Vec::new(),
            array_frames: Vec::new(),
            array_result: None,
            forcing: false,
            net_inits: Vec::new(),
            net_delays: Vec::new(),
            natural_connections: false,
            connecting: None,
            iface_params: Vec::new(),
        }
    };
    low.b.span = decl.span();
    let mut timescale = decl
        .timescale
        .map(|(uv, uu, pv, pu)| (Delay::new(uv, uu), Delay::new(pv, pu)));
    // `timeunit` and `timeprecision` inside the module take precedence over
    // a `` `timescale `` (IEEE 1800-2017 §3.14.2.3). They used to be read
    // and ignored, so `#2` under `timeunit 10ns` waited 2 ns.
    for item in &decl.def.items {
        let (unit, precision) = match &item.kind {
            ItemKind::Timeunit { unit, precision } => (Some(unit), precision.as_ref()),
            ItemKind::Timeprecision(p) => (None, Some(p)),
            _ => continue,
        };
        let parse = |lit: &ast::Literal| -> Option<Delay> {
            let ast::Literal::Number { text, .. } = lit else {
                return None;
            };
            let (value, suffix) = super::constant::time_literal(text)?;
            let u = ir::TimeUnit::from_name(suffix)?;
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let v = value.round().max(1.0) as u64;
            Some(Delay::new(v, u))
        };
        let default = (
            Delay::new(1, ir::TimeUnit::Ns),
            Delay::new(1, ir::TimeUnit::Ps),
        );
        let (mut u, mut p) = timescale.unwrap_or(default);
        if let Some(d) = unit.and_then(parse) {
            u = d;
        }
        if let Some(d) = precision.and_then(parse) {
            p = d;
        }
        timescale = Some((u, p));
    }
    if let Some((unit, precision)) = timescale {
        low.b.module_mut().timescale = Some(ir::Timescale { unit, precision });
    }
    for attr in &decl.item.attrs {
        let value = low.attr_value(attr);
        low.b.attr(attr.name.name.clone(), value);
    }
    let params = low.run(decl.def, &mut overrides);
    decls::report_unused_overrides(&mut low.env, module, &overrides);
    let applied = overrides.applied();
    let iface_ports = low.iface_ports.clone();
    let mut ir_module = low.b.finish();
    // Every delay a Verilog continuous assignment, net or gate has is
    // inertial (IEEE 1364-2005 §6.1.3): `assign #3 y1 = a + b` with `a`
    // changing every 1 ns takes only the last value, as xsim does. It was a
    // transport delay, which printed each value in turn. The IR's delay
    // says which it is (`ir::Delay::inertial`).
    for a in &mut ir_module.assigns {
        a.delay = a.delay.map(|d| d.with_inertial(true));
    }

    let cx = low.env.cx;
    // The top keeps its own name whatever its parameters: it is what
    // `--top` names, and `--top tb --param P=2` used to find no module
    // `tb`, only `tb$P_2`. Nothing else is in progress when a top is.
    let top = cx.in_progress.len() == 1;
    let name = if top && !cx.module_names.contains(module) {
        module.to_owned()
    } else {
        variant_name(cx, module, &applied)
    };
    ir_module.name = ir::Name::new(name.clone());
    for (param, value) in params {
        ir_module.params.push(ir::Param {
            name: ir::Name::new(param),
            value: attr_of_value(&value),
            attrs: Attrs::new(),
            span: decl.span(),
        });
    }
    cx.module_names.insert(name);
    let id = cx.design.add_module(ir_module);
    cx.cache.insert(key.clone(), id);
    cx.iface_ports.insert(id, iface_ports);
    cx.in_progress.retain(|k| k != &key);
    Some(id)
}

/// Gives positional parameter overrides the names of the parameters they
/// override, in declaration order.
fn name_positional(cx: &mut Context<'_>, decl: &ModuleDecl<'_>, overrides: &mut Overrides) {
    let mut names: Vec<String> = Vec::new();
    if let Some(params) = &decl.def.params {
        for pd in params {
            if pd.kind == ast::ParamKind::Parameter {
                names.extend(pd.decls.iter().map(|d| d.name.name.clone()));
            }
        }
    }
    if names.is_empty() {
        for item in &decl.def.items {
            if let ItemKind::Param(pd) = &item.kind
                && pd.kind == ast::ParamKind::Parameter
            {
                names.extend(pd.decls.iter().map(|d| d.name.name.clone()));
            }
        }
    }
    let renamed = overrides.name_positional(&names);
    for (span, index) in renamed {
        cx.diags.push(
            Diagnostic::error(format!(
                "module `{}` has {} parameter(s); there is no parameter {} to override",
                decl.def.name.name,
                names.len(),
                index + 1
            ))
            .with_code(codes::PARAM_NOT_FOUND)
            .with_span(span),
        );
    }
}

/// The IR attribute value of an elaborated constant.
fn attr_of_value(v: &Value) -> AttrValue {
    match v {
        Value::Logic(l) => AttrValue::Const(l.clone()),
        Value::Str(s) => AttrValue::String(s.clone()),
        Value::Real(r) => AttrValue::String(format!("{r}")),
        Value::Array(_) => AttrValue::String(v.key_text()),
    }
}

impl<'cx, 'ast> Lowerer<'cx, 'ast> {
    /// Runs the three passes over a module body and returns the resolved
    /// parameters in declaration order.
    fn run(&mut self, m: &'ast ast::Module, overrides: &mut Overrides) -> Vec<(String, Value)> {
        let mut params: Vec<(String, Value)> = Vec::new();
        self.iface_params = overrides.take_interface_params();
        decls::import(&mut self.env, &m.imports);

        // Header parameter list.
        if let Some(list) = &m.params {
            for pd in list {
                params.extend(decls::param(&mut self.env, pd, overrides));
            }
        }

        // Pass 1: subroutines and genvars, so declarations may call them.
        self.declare_subroutines(&m.items);

        // Port list.
        match &m.ports {
            ast::Ports::None => {}
            ast::Ports::Ansi(ports) => self.ansi_ports(ports),
            ast::Ports::NonAnsi(ports) => self.non_ansi_ports(ports),
        }

        // Pass 2: declarations.
        let inits = self.declare(&m.items, overrides, &mut params);
        self.bind_ports();

        // Pass 3: behaviour. A net's initialiser waits for the hierarchical
        // names, which `wire w = U_dut.x;` reads.
        self.collect_defparams(&m.items);
        self.hier_aliases(&m.name.name, &m.items);
        self.lower_net_inits(inits);
        self.items(&m.items);
        params
    }

    // --- naming helpers ----------------------------------------------------

    /// A fresh name unique inside the module.
    fn fresh(&mut self, base: &str) -> String {
        self.counter += 1;
        format!("{base}${}", self.counter)
    }

    /// The IR name of `name` declared in the current scope.
    fn qualified(&self, name: &str) -> String {
        self.env.qualified(name)
    }

    // --- nets --------------------------------------------------------------

    /// A wire of `width` bits the lowering makes for itself (a tri-state's
    /// output, an instance's into an array element), with the bookkeeping
    /// every net has. Made with the builder alone, it left the net tables
    /// one short, and the next declaration's lookups read past their end:
    /// a panic, from an instance driving `y[g]` in a `generate` loop with
    /// a declaration after it.
    fn helper_net(&mut self, name: String, width: u32, span: Span) -> NetId {
        let net = self.b.add_net(name, ir::Type::bits(width));
        debug_assert_eq!(net.index(), self.nets.len());
        self.nets.push(NetInfo {
            ty: VType::Packed(Packed::bits(width)),
            is_var: false,
            span,
        });
        self.drivers.push(Vec::new());
        net
    }

    /// Creates an IR net of the given declared type.
    fn new_net(&mut self, name: String, ty: VType, is_var: bool, span: Span) -> Option<NetId> {
        let Some(irt) = ty.ir_type() else {
            self.env.error(
                codes::TYPE,
                span,
                format!("`{ty}` has no representation in the IR"),
            );
            return None;
        };
        if matches!(irt, Type::Array { .. }) {
            self.env.error(
                codes::TYPE,
                span,
                "an unpacked array must be declared as a memory",
            );
            return None;
        }
        self.b.span = span;
        let kind = if is_var { NetKind::Reg } else { NetKind::Wire };
        let net = self.b.add_net_kind(name, irt, kind);
        debug_assert_eq!(net.index(), self.nets.len());
        if let Some(v) = two_state_attr(&ty) {
            self.b.net_attr(net, ir::TWO_STATE_ATTR, v);
        }
        // The IR numbers a vector from zero. Vivado's XDC names a bit by the
        // index it was declared with, so a range that says otherwise is kept.
        if let VType::Packed(packed) = &ty
            && let [range] = packed.dims.as_slice()
            && range.left >= 0
            && (range.right != 0 || range.left == 0)
            && packed.fields.is_none()
            && packed.enumeration.is_none()
        {
            self.b.net_attr(
                net,
                "declared_range",
                format!("{}:{}", range.left, range.right),
            );
        }
        self.nets.push(NetInfo { ty, is_var, span });
        self.drivers.push(Vec::new());
        Some(net)
    }

    /// Creates an IR memory for a one-dimensional unpacked array.
    fn new_memory(&mut self, name: String, ty: &VType, span: Span) -> Option<MemoryId> {
        let VType::Unpacked { .. } = ty else {
            return None;
        };
        // A multi-dimensional array is one memory, its elements in row
        // order: `m[i][j]` of `m [0:3][0:1]` is element `2 * i + j`. It
        // used to be refused.
        let mut dims = Vec::new();
        let mut inner = ty;
        while let VType::Unpacked { elem, range } = inner {
            dims.push(*range);
            inner = elem;
        }
        let elem = inner;
        // `int q [$]`: a memory of the capacity, and its size.
        let mut dynamic = None;
        if dims.iter().any(Range::is_dynamic) {
            if dims.len() > 1 {
                self.env
                    .unsupported(span, "a dynamic array or queue of more than one dimension");
                return None;
            }
            dims[0] = Range::new(0, i64::try_from(dynamic::CAPACITY).unwrap_or(i64::MAX) - 1);
            let size = self.new_var(format!("{name}$size"), dynamic::size_type(), span)?;
            dynamic = Some(size);
        }
        let range = dims[0];
        let total = dims
            .iter()
            .try_fold(1u64, |acc, d| acc.checked_mul(d.len()));
        let Some(total) = total.filter(|t| *t <= (1 << 32)) else {
            self.env
                .unsupported(span, "an array of more than 2^32 elements");
            return None;
        };
        // The simulator keeps a memory's elements as vectors: an array of
        // reals used to fail the IR's validation on its first assignment, or
        // round what it held to an integer.
        // An array of reals keeps each element's IEEE double; it used to
        // fail validation, or round what it held, and then was refused.
        let Some(elem_ir) = elem.ir_type() else {
            self.env.error(
                codes::TYPE,
                span,
                format!("`{elem}` has no representation in the IR"),
            );
            return None;
        };
        self.b.span = span;
        let mem = self.b.memory(name, elem_ir, total);
        debug_assert_eq!(mem.index(), self.mems.len());
        if let Some(v) = two_state_attr(elem) {
            self.b.module_mut().memories[mem]
                .attrs
                .set(ir::TWO_STATE_ATTR, v);
        }
        self.mems.push(MemInfo {
            elem: elem.clone(),
            range,
            dims,
            dynamic,
        });
        Some(mem)
    }

    /// The type a memory is known by: `ty`, but a dynamic array's
    /// dimension as its memory's capacity.
    fn memory_type(&self, mem: ir::MemoryId, ty: VType) -> VType {
        if self.mems[mem.index()].dynamic.is_some() {
            Self::capacity_type(self.mems[mem.index()].elem.clone())
        } else {
            ty
        }
    }

    /// The declared type of a net.
    fn net_type(&self, net: NetId) -> &VType {
        &self.nets[net.index()].ty
    }

    /// The width of a net.
    fn net_width(&self, net: NetId) -> u32 {
        self.net_type(net).packed().map_or(1, Packed::width)
    }

    /// Records a driver of `net`, reporting a conflict.
    fn record_driver(&mut self, net: NetId, key: DriverKey, whole: bool, span: Span) {
        let Some(existing) = self.drivers.get(net.index()) else {
            return;
        };
        if key == DriverKey::Initial {
            self.drivers[net.index()].push(Driver { key, whole, span });
            return;
        }
        let conflict = existing
            .iter()
            .filter(|d| d.key != DriverKey::Initial)
            .find(|d| d.key != key && (d.whole || whole))
            .copied();
        if let Some(first) = conflict {
            let name = self.b.module().nets[net].name.clone();
            let d = Diagnostic::error(format!("`{name}` is driven from more than one place"))
                .with_code(codes::MULTIPLE_DRIVERS)
                .with_label(span, describe_driver(key))
                .with_secondary(first.span, describe_driver(first.key))
                .with_note("a signal must have exactly one driver");
            self.env.report(d);
        }
        self.drivers[net.index()].push(Driver { key, whole, span });
    }

    /// Checks that a procedural assignment targets a variable and a
    /// continuous one a net, per the dialect's rules.
    fn check_assignable(&mut self, net: NetId, procedural: bool, span: Span) {
        // A `force` or `release` may name a net or a variable alike.
        if self.forcing {
            return;
        }
        let info = &self.nets[net.index()];
        let is_var = info.is_var;
        let decl_span = info.span;
        let name = self.b.module().nets[net].name.clone();
        if procedural && !is_var {
            self.env.report(
                Diagnostic::error(format!(
                    "`{name}` is a net and cannot be assigned from a procedural block"
                ))
                .with_code(codes::PROC_ASSIGN_NET)
                .with_label(span, "procedural assignment")
                .with_secondary(decl_span, "declared as a net here")
                .with_note("declare it as `reg` or `logic` to assign it here"),
            );
        } else if !procedural && is_var {
            // SystemVerilog allows a continuous assignment to a variable;
            // Verilog-2005 does not.
            let sev = if self.env.dialect == Dialect::SystemVerilog {
                return;
            } else {
                Severity::Error
            };
            self.env.report_at(
                sev,
                codes::CONT_ASSIGN_VAR,
                span,
                format!("`{name}` is a variable and cannot be continuously assigned"),
            );
        }
    }

    // --- ports -------------------------------------------------------------

    /// Declares the ports of an ANSI header.
    fn ansi_ports(&mut self, ports: &'ast [ast::Port]) {
        let mut last_dir = ast::Direction::Input;
        let mut last_type: Option<&'ast ast::DataType> = None;
        let mut last_net: Option<ast::NetType> = None;
        let mut last_var = false;
        for p in ports {
            let dir = p.direction.unwrap_or(last_dir);
            last_dir = dir;
            let inherits = p.data_type.is_empty() && p.direction.is_none() && !p.var;
            let data_type = if inherits {
                last_type.unwrap_or(&p.data_type)
            } else {
                &p.data_type
            };
            if !inherits {
                last_type = Some(data_type);
                last_net = p.net_type;
                last_var = p.var;
            }
            let net_type = if inherits { last_net } else { p.net_type };
            let var = if inherits { last_var } else { p.var };
            self.declare_port(p, dir, data_type, net_type, var);
        }
    }

    /// Declares one ANSI port.
    fn declare_port(
        &mut self,
        p: &'ast ast::Port,
        dir: ast::Direction,
        data_type: &'ast ast::DataType,
        net_type: Option<ast::NetType>,
        var: bool,
    ) {
        let Some(ty) = types::resolve(&mut self.env, data_type, &p.dims, true) else {
            return;
        };
        if let VType::Interface { name, modport } = &ty {
            self.interface_port(&p.name, name, modport.as_deref(), dir_of(dir), p.span);
            return;
        }
        let ir_dir = dir_of(dir);
        let is_var = var
            || (net_type.is_none() && ir_dir != PortDir::In && self.is_variable_type(data_type));
        if let VType::Unpacked { .. } = ty {
            self.env.unsupported(p.span, "an unpacked array as a port");
            return;
        }
        let ir_name = self.qualified(&p.name.name);
        let Some(net) = self.new_net(ir_name, ty.clone(), is_var, p.name.span) else {
            return;
        };
        for attr in &p.attrs {
            let value = self.attr_value(attr);
            self.b.net_attr(net, attr.name.name.clone(), value);
        }
        self.env
            .declare(&p.name.name, Symbol::Net { net, ty }, p.name.span);
        self.ports.push(PortSlot {
            name: p.name.name.clone(),
            internal: p.name.name.clone(),
            dir: ir_dir,
            net: Some(net),
            span: p.name.span,
        });
        // `output reg q = 1'b0` gives the variable its time-zero value, as
        // the same initialiser does in the body. An input's `= value` is
        // instead a default for an unconnected port, which this is not.
        if let Some(init) = &p.default
            && is_var
            && ir_dir != PortDir::In
        {
            self.initial_value(net, init, p.span);
        }
    }

    /// Records the ports of a Verilog-1995 header; the declarations in the
    /// body supply the directions and types.
    fn non_ansi_ports(&mut self, ports: &'ast [ast::NonAnsiPort]) {
        for p in ports {
            let Some(expr) = &p.expr else {
                continue;
            };
            match &expr.kind {
                ast::ExprKind::Ident(id) => self.ports.push(PortSlot {
                    name: p.name.as_ref().map_or(id.name.clone(), |n| n.name.clone()),
                    internal: id.name.clone(),
                    dir: PortDir::In,
                    net: None,
                    span: id.span,
                }),
                _ => self.env.unsupported(
                    expr.span,
                    "a port expression that is not a simple name (use one port per signal)",
                ),
            }
        }
    }

    /// Binds every port to its net, reporting ports with no declaration.
    fn bind_ports(&mut self) {
        let slots = std::mem::take(&mut self.ports);
        for slot in &slots {
            let net = match slot.net {
                Some(net) => Some(net),
                None => match self.env.lookup(&slot.internal) {
                    Some((Symbol::Net { net, .. }, _, _)) => Some(*net),
                    _ => None,
                },
            };
            let Some(net) = net else {
                self.env.error(
                    codes::UNDEFINED,
                    slot.span,
                    format!(
                        "port `{}` has no declaration in the module body",
                        slot.internal
                    ),
                );
                continue;
            };
            self.b.span = slot.span;
            self.b.add_port(slot.name.clone(), slot.dir, net);
        }
        self.ports = slots;
    }

    /// The direction recorded for a non-ANSI port declaration.
    fn set_port_dir(&mut self, name: &str, dir: PortDir) {
        if let Some(slot) = self.ports.iter_mut().find(|s| s.internal == name) {
            slot.dir = dir;
        }
    }

    // --- declarations ------------------------------------------------------

    /// Records every function and task of the body.
    fn declare_subroutines(&mut self, items: &'ast [Item]) {
        for item in items {
            match &item.kind {
                ItemKind::Function(f) => decls::subroutine(&mut self.env, f, false),
                ItemKind::Task(t) => decls::subroutine(&mut self.env, t, true),
                ItemKind::Genvar(names) => {
                    for n in names {
                        self.env.declare(&n.name, Symbol::Genvar, n.span);
                    }
                }
                _ => {}
            }
        }
    }

    /// Pass 2: every declaration of the body, in source order, and then
    /// the nets' initialisers.
    fn declarations(
        &mut self,
        items: &'ast [Item],
        overrides: &mut Overrides,
        params: &mut Vec<(String, Value)>,
    ) {
        let inits = self.declare(items, overrides, params);
        self.lower_net_inits(inits);
    }

    /// The nets' initialisers [`Self::declare`] left, lowered as continuous
    /// assignments.
    fn lower_net_inits(&mut self, inits: Vec<(NetId, &'ast ast::Expr, Option<Delay>, Span)>) {
        for (net, init, delay, span) in inits {
            self.continuous_assign_to(net, init, delay, span);
        }
    }

    /// Every declaration of the body, in source order, returning the nets'
    /// initialisers for [`Self::lower_net_inits`].
    fn declare(
        &mut self,
        items: &'ast [Item],
        overrides: &mut Overrides,
        params: &mut Vec<(String, Value)>,
    ) -> Vec<(NetId, &'ast ast::Expr, Option<Delay>, Span)> {
        let outer = std::mem::take(&mut self.net_inits);
        for item in items {
            match &item.kind {
                ItemKind::Import(refs) => decls::import(&mut self.env, refs),
                ItemKind::Param(pd) => {
                    params.extend(decls::param(&mut self.env, pd, overrides));
                }
                ItemKind::Typedef(td) => decls::typedef(&mut self.env, td),
                ItemKind::Net(nd) => self.net_decl(nd, item),
                ItemKind::Var(vd) => self.var_decl(vd, item),
                ItemKind::Port(pd) => self.port_decl(pd, item),
                ItemKind::Directive(d) => self.directive(d),
                _ => {}
            }
        }
        // A net's initialiser is lowered once every name of the scope is
        // declared, because it is a continuous assignment, and a
        // continuous assignment may read a net declared further down —
        // `wire on = cfg[7];` above `reg [7:0] cfg;`. IEEE 1364 asks for
        // the declaration first; Vivado, Quartus and Verilator accept it
        // with a warning, and NewAE's ChipWhisperer-Husky gateware relies
        // on that in seven files.
        std::mem::replace(&mut self.net_inits, outer)
    }

    /// Applies a compiler directive that reached the parser.
    fn directive(&mut self, d: &ast::Directive) {
        if d.name == "default_nettype" {
            self.default_nettype = match d.args.trim() {
                "none" => None,
                "wire" | "" => Some(ast::NetType::Wire),
                "tri" => Some(ast::NetType::Tri),
                "wand" => Some(ast::NetType::Wand),
                "wor" => Some(ast::NetType::Wor),
                other => {
                    self.env.warning(
                        codes::IMPLICIT_NET,
                        d.span,
                        format!("unknown net type `{other}` in `default_nettype"),
                    );
                    Some(ast::NetType::Wire)
                }
            };
        }
    }

    /// A `wire` / `tri` / `supply0` declaration.
    fn net_decl(&mut self, nd: &'ast ast::NetDecl, item: &'ast Item) {
        if !matches!(
            nd.net_type,
            ast::NetType::Wire
                | ast::NetType::Tri
                | ast::NetType::Uwire
                | ast::NetType::Supply0
                | ast::NetType::Supply1
                | ast::NetType::Wand
                | ast::NetType::Wor
                | ast::NetType::Triand
                | ast::NetType::Trior
                | ast::NetType::Tri0
                | ast::NetType::Tri1
        ) {
            self.env
                .unsupported(item.span, &format!("net type `{}`", nd.net_type.as_str()));
        }
        for d in &nd.decls {
            let Some(ty) = types::resolve(&mut self.env, &nd.data_type, &d.dims, true) else {
                continue;
            };
            let Some(net) = self.declare_object(&d.name, ty, false, item) else {
                continue;
            };
            // A `wand`/`triand` resolves its drivers by AND, a `wor`/`trior`
            // by OR (IEEE 1364-2005 §4.6.3); a `tri0`/`tri1` reads 0 or 1
            // where nothing drives it, which is a weak driver of its own
            // (§4.6.4).
            match nd.net_type {
                ast::NetType::Wand | ast::NetType::Triand => {
                    self.b
                        .net_attr(net, ir::WIRED_ATTR, AttrValue::String("and".into()));
                }
                ast::NetType::Wor | ast::NetType::Trior => {
                    self.b
                        .net_attr(net, ir::WIRED_ATTR, AttrValue::String("or".into()));
                }
                ast::NetType::Tri0 | ast::NetType::Tri1 => {
                    let width = self.net_width(net);
                    let value = if nd.net_type == ast::NetType::Tri1 {
                        crate::logic::Logic::ones(width)
                    } else {
                        crate::logic::Logic::zero(width)
                    };
                    self.b.span = d.span;
                    let c = self.b.constant(value);
                    self.b.assign(net, c);
                    if let Some(a) = self.b.module_mut().assigns.last_mut() {
                        a.attrs.set(ir::WEAK_ATTR, AttrValue::Int(1));
                    }
                    self.record_driver(net, DriverKey::Continuous, true, d.span);
                }
                _ => {}
            }
            match nd.net_type {
                ast::NetType::Supply0 | ast::NetType::Supply1 => {
                    let width = self.net_width(net);
                    let bit = u64::from(nd.net_type == ast::NetType::Supply1);
                    let value = if bit == 0 {
                        crate::logic::Logic::zero(width)
                    } else {
                        crate::logic::Logic::ones(width)
                    };
                    self.b.span = d.span;
                    let c = self.b.constant(value);
                    self.b.assign(net, c);
                    self.record_driver(net, DriverKey::Continuous, true, d.span);
                }
                _ => {}
            }
            // `wire x = expr;` is a continuous assignment.
            if let Some(init) = &d.init {
                let delay = nd.delay.as_ref().and_then(|dl| self.delay_of(dl));
                self.net_inits.push((net, init, delay, d.span));
            } else if let Some(delay) = nd.delay.as_ref().and_then(|dl| self.delay_of(dl)) {
                // `wire #2 y;`: the delay of the assignments made to it
                // later. It used to be dropped.
                self.net_delays.push((net, delay));
            }
        }
    }

    /// A `reg` / `logic` / `int` declaration.
    fn var_decl(&mut self, vd: &'ast ast::VarDecl, item: &'ast Item) {
        for d in &vd.decls {
            let Some(ty) = types::resolve(&mut self.env, &vd.data_type, &d.dims, true) else {
                continue;
            };
            // A named event is a bit that `->` toggles, so that `@(e)`,
            // which waits for any change, wakes on each trigger. It starts
            // at 0 with no event, as a two-state variable does.
            let ty = if matches!(ty, VType::Event) {
                if !d.dims.is_empty() {
                    self.env.unsupported(d.span, "an array of events");
                    continue;
                }
                let mut bit = Packed::bits(1);
                bit.four_state = false;
                VType::Packed(bit)
            } else {
                ty
            };
            let unpacked = matches!(ty, VType::Unpacked { .. });
            let decl_ty = ty.clone();
            let Some(net) = self.declare_object(&d.name, ty, true, item) else {
                // An array's initialiser is its contents from the start
                // (`logic [7:0] m [2] = '{8'h11, 8'h22}`). It used to be
                // dropped without a word.
                if unpacked && let Some(init) = &d.init {
                    self.memory_init(&d.name, &decl_ty, init);
                }
                continue;
            };
            if let Some(init) = &d.init {
                // A variable initialiser is a time-zero assignment.
                self.initial_value(net, init, d.span);
            }
        }
    }

    /// Sets the contents of the memory `name` declares from its constant
    /// initialiser; anything else is refused.
    fn memory_init(&mut self, name: &ast::Ident, ty: &VType, init: &'ast ast::Expr) {
        let Some((Symbol::Memory { mem, .. }, _, _)) = self.env.lookup(&name.name) else {
            return;
        };
        let mem = *mem;
        let value = self
            .env
            .probe(|env| Evaluator::new(env).eval_as(init, ty).ok());
        let Some(value) = value else {
            self.env.unsupported(
                init.span,
                "an array initialiser that is not a constant assignment pattern",
            );
            return;
        };
        let mut words: Vec<ir::Const> = Vec::new();
        if !flatten_init(&value, ty, &mut words) {
            self.env
                .unsupported(init.span, "an initialiser for an array of this type");
            return;
        }
        self.b.module_mut().memories[mem].init = Some(words);
    }

    /// Declares a net, variable or memory, reusing the net of a port that
    /// was declared in a Verilog-1995 header.
    fn declare_object(
        &mut self,
        name: &ast::Ident,
        ty: VType,
        is_var: bool,
        item: &'ast Item,
    ) -> Option<NetId> {
        if let VType::Unpacked { .. } = ty {
            let ir_name = self.qualified(&name.name);
            let mem = self.new_memory(ir_name, &ty, name.span)?;
            let ty = self.memory_type(mem, ty);
            for attr in &item.attrs {
                let value = self.attr_value(attr);
                self.b.module_mut().memories[mem]
                    .attrs
                    .set(attr.name.name.clone(), value);
            }
            self.env
                .declare(&name.name, Symbol::Memory { mem, ty }, name.span);
            return None;
        }
        // A port declared in the header and given a type here keeps its net.
        if let Some((Symbol::Net { net, .. }, _, _)) = self.env.lookup(&name.name)
            && self.ports.iter().any(|p| p.internal == name.name)
        {
            let net = *net;
            self.nets[net.index()].is_var |= is_var;
            if is_var {
                self.b.module_mut().nets[net].kind = NetKind::Reg;
            }
            return Some(net);
        }
        let ir_name = self.qualified(&name.name);
        let net = self.new_net(ir_name, ty.clone(), is_var, name.span)?;
        for attr in &item.attrs {
            let value = self.attr_value(attr);
            self.b.net_attr(net, attr.name.name.clone(), value);
        }
        self.env
            .declare(&name.name, Symbol::Net { net, ty }, name.span);
        Some(net)
    }

    /// A non-ANSI `input` / `output` / `inout` declaration.
    fn port_decl(&mut self, pd: &'ast ast::PortDecl, item: &'ast Item) {
        let dir = dir_of(pd.direction);
        for d in &pd.decls {
            let Some(ty) = types::resolve(&mut self.env, &pd.data_type, &d.dims, true) else {
                continue;
            };
            let is_var = pd.var
                || (pd.net_type.is_none()
                    && dir != PortDir::In
                    && self.is_variable_type(&pd.data_type));
            if self.ports.iter().all(|p| p.internal != d.name.name) {
                self.env.error(
                    codes::UNDEFINED,
                    d.name.span,
                    format!("`{}` is not in the module's port list", d.name.name),
                );
                continue;
            }
            if let Some((Symbol::Net { net, .. }, _, _)) = self.env.lookup(&d.name.name) {
                // Already created by an earlier declaration of the same
                // name (`output q;` then `reg q;`).
                let net = *net;
                self.set_port_dir(&d.name.name, dir);
                if is_var {
                    self.nets[net.index()].is_var = true;
                    self.b.module_mut().nets[net].kind = NetKind::Reg;
                    if let Some(init) = &d.init {
                        self.initial_value(net, init, d.span);
                    }
                }
                continue;
            }
            let ir_name = self.qualified(&d.name.name);
            let Some(net) = self.new_net(ir_name, ty.clone(), is_var, d.name.span) else {
                continue;
            };
            for attr in &item.attrs {
                let value = self.attr_value(attr);
                self.b.net_attr(net, attr.name.name.clone(), value);
            }
            self.env
                .declare(&d.name.name, Symbol::Net { net, ty }, d.name.span);
            self.set_port_dir(&d.name.name, dir);
            if let Some(slot) = self.ports.iter_mut().find(|p| p.internal == d.name.name) {
                slot.net = Some(net);
            }
            if is_var && let Some(init) = &d.init {
                self.initial_value(net, init, d.span);
            }
        }
    }

    /// True for a data type that declares a variable rather than a net:
    /// an integer or real keyword, an enum, a struct, or a name that
    /// resolves to a type. An implicit type (`output [7:0] q`) is a net,
    /// as both languages prescribe.
    fn is_variable_type(&mut self, dt: &ast::DataType) -> bool {
        match &dt.kind {
            ast::DataTypeKind::Integer(_)
            | ast::DataTypeKind::Real(_)
            | ast::DataTypeKind::String
            | ast::DataTypeKind::Enum(_)
            | ast::DataTypeKind::Struct(_) => true,
            ast::DataTypeKind::Named { package, name, .. } => {
                let sym = match package {
                    Some(pkg) => {
                        let (pkg, name) = (pkg.clone(), name.clone());
                        self.env.probe(|env| env.resolve_scoped(&pkg, &name))
                    }
                    None => self.env.lookup(&name.name).map(|(s, _, _)| s.clone()),
                };
                matches!(sym, Some(Symbol::Type(_)))
            }
            _ => false,
        }
    }

    /// The IR value of a source attribute.
    fn attr_value(&mut self, attr: &ast::Attribute) -> AttrValue {
        let Some(value) = &attr.value else {
            return AttrValue::Int(1);
        };
        let v = self
            .env
            .probe(|env| Evaluator::new(env).eval_self(value).ok());
        match v {
            Some(Value::Logic(l)) => AttrValue::Const(l),
            Some(Value::Str(s)) => AttrValue::String(s),
            Some(other) => AttrValue::String(other.key_text()),
            None => AttrValue::Int(1),
        }
    }

    // --- behaviour ---------------------------------------------------------

    /// Collects every `defparam` of the body, including generate regions.
    fn collect_defparams(&mut self, items: &'ast [Item]) {
        for item in items {
            match &item.kind {
                ItemKind::Defparam(list) => {
                    for dp in list {
                        if let Some(path) = path_components(&dp.target) {
                            self.defparams.push((path, &dp.value, dp.span));
                        } else {
                            self.env.unsupported(dp.span, "this `defparam` target path");
                        }
                    }
                }
                ItemKind::Generate(items) => self.collect_defparams(items),
                _ => {}
            }
        }
    }

    /// Pass 3: the behavioural items of a module or generate block.
    fn items(&mut self, items: &'ast [Item]) {
        for item in items {
            self.b.span = item.span;
            match &item.kind {
                ItemKind::ContAssign(ca) => self.cont_assign(ca, item),
                ItemKind::Always(kind, stmt) => self.always(*kind, stmt, item),
                ItemKind::Initial(stmt) => self.initial(stmt, item),
                ItemKind::Final(stmt) => self.final_block(stmt, item),
                ItemKind::Instance(inst) => self.instantiation(inst, item),
                ItemKind::Gate(g) => self.gates(g, item),
                ItemKind::Generate(items) => self.items(items),
                ItemKind::GenIf(g) => self.gen_if(g, item.span),
                ItemKind::GenCase(g) => self.gen_case(g, item.span),
                ItemKind::GenFor(g) => self.gen_for(g, item.span),
                ItemKind::GenBlock(b) => self.gen_block(b, None),
                ItemKind::Assertion(a) if self.env.cx.opts.lower_assertions => {
                    self.clocked_assertion(a, item);
                }
                ItemKind::Assertion(a) => {
                    self.env
                        .unsupported(item.span, &format!("concurrent `{}`", a.kind.as_str()));
                }
                ItemKind::Modport(_) => {}
                ItemKind::Directive(d) => self.directive(d),
                ItemKind::Specify(_)
                | ItemKind::Defparam(_)
                | ItemKind::Genvar(_)
                | ItemKind::Import(_)
                | ItemKind::Export(_)
                | ItemKind::Param(_)
                | ItemKind::Typedef(_)
                | ItemKind::Net(_)
                | ItemKind::Var(_)
                | ItemKind::Port(_)
                | ItemKind::Function(_)
                | ItemKind::Task(_)
                | ItemKind::Timeunit { .. }
                | ItemKind::Timeprecision(_)
                | ItemKind::Empty => {}
                ItemKind::Module(m) => {
                    self.env
                        .unsupported(m.name.span, "a nested module declaration");
                }
                ItemKind::Package(p) => {
                    self.env
                        .unsupported(p.name.span, "a package inside a module");
                }
                ItemKind::Alias(_) => self.env.unsupported(item.span, "`alias`"),
                ItemKind::Bind(_) => self.env.unsupported(item.span, "`bind`"),
                ItemKind::Clocking(_) => self.env.unsupported(item.span, "a clocking block"),
                ItemKind::PropertyDecl(_) => self
                    .env
                    .unsupported(item.span, "a `property` or `sequence` declaration"),
                ItemKind::Table(rows) => self.udp_table(rows, item),
            }
        }
    }

    /// `assign lhs = rhs, ...;`
    fn cont_assign(&mut self, ca: &'ast ast::ContAssign, item: &'ast Item) {
        let delay = ca.delay.as_ref().and_then(|d| self.delay_of(d));
        // `#(rise, fall[, turnoff])`, the second and third in femtoseconds.
        let mut others: Vec<(&str, u64)> = Vec::new();
        if let Some(d) = &ca.delay {
            for (key, e) in [ir::FALL_DELAY_ATTR, ir::TURNOFF_DELAY_ATTR]
                .into_iter()
                .zip(d.values.iter().skip(1))
            {
                if let Some(v) = self.delay_from_expr(e) {
                    others.push((key, v.to_fs()));
                }
            }
        }
        for pair in &ca.assigns {
            self.b.span = pair.span;
            let Some(target) = self.lvalue(&pair.lhs, false) else {
                continue;
            };
            let net_fs = match &target {
                ir::Lvalue::Net(n) => self
                    .net_delays
                    .iter()
                    .find(|(m, _)| m == n)
                    .map(|(_, d)| *d),
                _ => None,
            };
            let delay = match (net_fs, delay) {
                (Some(net_delay), own) => {
                    let fs = net_delay.to_fs() + own.map_or(0, |d| d.to_fs());
                    Some(whole_delay(fs, net_delay.unit))
                }
                (None, own) => own,
            };
            let width = self.lvalue_width(&target);
            let real = self.target_is_real(&target);
            let info = self
                .env
                .probe(|env| width::info(&pair.rhs, env, &[]))
                .filter(|_| !real);
            let signed = target_signed(&target, &self.nets);
            let string = self.target_is_string(&target);
            let info = info.filter(|_| !string);
            let value = if real {
                self.real(&pair.rhs, &mut Sink::Cont)
            } else if string {
                self.string_value(&pair.rhs, &mut Sink::Cont)
            } else {
                self.expr_cont(&pair.rhs, Some(Ctx { width, signed }))
            };
            if let Some(info) = info {
                let name = self.lvalue_name(&target);
                width::check_assign(&mut self.env, &name, width, &info, pair.span);
            }
            self.b.span = pair.span;
            // `assign bus = en ? data : 8'bz;` is a tri-state driver and
            // not an assignment of an unknown value. The IR has a cell for
            // it, so it becomes one here, which is what lets an `inout`
            // port become a bidirectional pad: `fpga::primitives` looks for
            // exactly this cell on the port's net. `bufif1` reaches the
            // same cell through `inst.rs`, and VHDL's `x when en else 'Z'`
            // through `vhdl::elab::conc`.
            if delay.is_none()
                && matches!(
                    target,
                    ir::Lvalue::Net(_) | ir::Lvalue::Slice { .. } | ir::Lvalue::Index { .. }
                )
                && let Some((data, enable)) = self.tristate_tree(value)
            {
                self.b.span = pair.span;
                // A whole net is the cell's own output. One bit of a net —
                // `assign d[i] = ...` in a `generate` loop, which is how
                // NewAE's Husky drives each USERIO pin — gets a net of its
                // own, assigned into that bit, and `fpga::primitives`
                // follows the assignment back to the cell.
                let (out, into) = match &target {
                    ir::Lvalue::Net(net) => (*net, None),
                    _ => {
                        let name = self.fresh("tri_out");
                        let net = self.helper_net(name, width, pair.span);
                        (net, Some(target.clone()))
                    }
                };
                let name = self.fresh("tri");
                let cell = self.b.cell(
                    name,
                    ir::CellKind::Tristate,
                    vec![(ir::Name::new("a"), data), (ir::Name::new("en"), enable)],
                    vec![(ir::Name::new("y"), out)],
                );
                let attrs = self.attrs_of(&item.attrs);
                self.b.module_mut().cells[cell].attrs = attrs;
                // A tri-state driver is a continuous assignment, and a wire
                // resolves any number of them (`ir::validate`, I0011): two
                // `assign bus = en ? d : 'z` on one bus are a bus.
                self.record_driver(out, DriverKey::Continuous, true, pair.span);
                if let Some(into) = into {
                    let read = self.b.net(out);
                    self.b.assign_after(into.clone(), read, None);
                    self.note_assign_drivers(&into, DriverKey::Continuous, pair.span, false);
                }
                continue;
            }
            // The same assignment made again — `assign a = b;` inside a
            // generate loop that does not use the loop variable, as NewAE's
            // Husky gateware does six times over — is the same connection,
            // not a second driver: a wire driven twice with one value holds
            // that value. Only a copy of a net, a constant, or slices and
            // concatenations of those count as the same, so two different
            // computations of one value are still reported.
            let repeated = self.b.module().assigns.iter().any(|a| {
                a.target == target
                    && a.delay == delay
                    && same_wiring(self.b.module(), a.value, value)
            });
            if repeated {
                continue;
            }
            self.b.assign_after(target.clone(), value, delay);
            let mut attrs = self.attrs_of(&item.attrs);
            for (key, fs) in &others {
                let fs = fs + net_fs.map_or(0, |d| d.to_fs());
                attrs.set(*key, i64::try_from(fs).unwrap_or(i64::MAX));
            }
            if let Some(a) = self.b.module_mut().assigns.last_mut() {
                a.attrs = attrs;
            }
            self.note_assign_drivers(&target, DriverKey::Continuous, pair.span, false);
        }
    }

    /// A bus driver written as a conditional, as `(data, enable)`: the
    /// value driven, and when it is.
    ///
    /// The plain shapes are a choice between data and an all-`z` value,
    /// either way round — a ULPI data bus is usually the second, because the
    /// transceiver's `dir` says when the transceiver owns it:
    ///
    /// ```text
    /// assign bus = oe  ? data : 8'bz;   // drive while `oe`
    /// assign bus = dir ? 8'bz : data;   // release while `dir`
    /// ```
    ///
    /// and the `z` may sit anywhere in a tree of choices, which NewAE's
    /// Husky gateware writes for every pin it shares between functions:
    ///
    /// ```text
    /// assign io = highz ? 1'bz : sel ? (drive ? out : 1'bz) : route ? tx : 1'bz;
    /// ```
    ///
    /// The enable is the same tree with every `z` leaf a zero and every
    /// other leaf a one; the data is the tree with each `z` leaf replaced by
    /// the other side of its choice, which is never driven when the enable
    /// says so. Only an **all-`z`** leaf counts: `en ? a : 1'bx` is not a
    /// driver, and a value with a `z` among other bits is a partial
    /// tri-state, which has no IR form. A tree with no `z` leaf, and a value
    /// that is `z` throughout, are not drivers either. `8'bz` and
    /// `{8{1'bz}}` are both taken, because the operand is read after
    /// folding, which is where they become the same constant.
    fn tristate_tree(&mut self, value: ir::ExprId) -> Option<(ir::ExprId, ir::ExprId)> {
        match self.tristate_split(value) {
            Split::Driver(data, enable) => Some((data, enable)),
            Split::Released | Split::Value => None,
        }
    }

    fn tristate_split(&mut self, value: ir::ExprId) -> Split {
        let expr = self.b.module().expr(value).clone();
        if let (Some(c), Some(width)) = (expr.as_const(), expr.ty.width())
            && *c == crate::logic::Logic::z(width)
        {
            return Split::Released;
        }
        let ir::ExprKind::Ternary { cond, then_, else_ } = expr.kind else {
            return Split::Value;
        };
        let (t, f) = (self.tristate_split(then_), self.tristate_split(else_));
        // What each side drives and when, with a released side taking the
        // other's data: it is never seen while released.
        let side = |b: &mut Self, s: &Split, own: ir::ExprId, other: ir::ExprId| match s {
            Split::Driver(d, e) => (*d, Some(*e)),
            Split::Value => (own, None),
            Split::Released => (other, Some(b.b.const_bit(false))),
        };
        let other_data = |s: &Split, own: ir::ExprId| match s {
            Split::Driver(d, _) => *d,
            _ => own,
        };
        match (&t, &f) {
            (Split::Value, Split::Value) => Split::Value,
            (Split::Released, Split::Released) => Split::Released,
            _ => {
                let (td, te) = side(self, &t, then_, other_data(&f, else_));
                let (fd, fe) = side(self, &f, else_, other_data(&t, then_));
                let data = if td == fd {
                    td
                } else {
                    self.b.mux(cond, td, fd)
                };
                let enable = match (te, fe) {
                    (None, Some(e)) if self.is_false(e) => cond,
                    (Some(e), None) if self.is_false(e) => self.b.lnot(cond),
                    (te, fe) => {
                        let te = te.unwrap_or_else(|| self.b.const_bit(true));
                        let fe = fe.unwrap_or_else(|| self.b.const_bit(true));
                        self.b.mux(cond, te, fe)
                    }
                };
                Split::Driver(data, enable)
            }
        }
    }

    /// Whether `e` is the constant zero bit.
    fn is_false(&self, e: ir::ExprId) -> bool {
        self.b
            .module()
            .expr(e)
            .as_const()
            .is_some_and(|c| c.width() == 1 && c.is_zero())
    }

    /// A continuous assignment to one net, used by `wire x = e;`.
    fn continuous_assign_to(
        &mut self,
        net: NetId,
        rhs: &'ast ast::Expr,
        delay: Option<Delay>,
        span: Span,
    ) {
        let width = self.net_width(net);
        let signed = self.net_type(net).packed().is_some_and(|p| p.signed);
        let value = if matches!(self.net_type(net), VType::Real) {
            self.real(rhs, &mut Sink::Cont)
        } else if matches!(self.net_type(net), VType::String) {
            self.string_value(rhs, &mut Sink::Cont)
        } else {
            self.expr_cont(rhs, Some(Ctx { width, signed }))
        };
        self.b.span = span;
        self.b.assign_after(net, value, delay);
        self.record_driver(net, DriverKey::Continuous, true, span);
    }

    /// A variable initialiser: an `initial` process assigning at time zero.
    fn initial_value(&mut self, net: NetId, init: &'ast ast::Expr, span: Span) {
        let width = self.net_width(net);
        let signed = self.net_type(net).packed().is_some_and(|p| p.signed);
        let ty = self.net_type(net).clone();
        let value = if matches!(init.kind, ast::ExprKind::Pattern(_)) {
            self.value_as(init, &ty, &mut Sink::Cont)
        } else if matches!(ty, VType::Real) {
            self.real(init, &mut Sink::Cont)
        } else if matches!(ty, VType::String) {
            self.string_value(init, &mut Sink::Cont)
        } else {
            self.expr_cont(init, Some(Ctx { width, signed }))
        };
        self.b.span = span;
        let mut p = self.b.process(None, ProcessKind::Initial);
        p.span = span;
        // A SystemVerilog initialiser sets the variable before time zero,
        // with no event (IEEE 1800-2017 §6.8): `logic clk = 0` is no
        // falling edge. A Verilog-2005 one is an assignment at time zero,
        // and xsim makes it an event, as a `.v` file still has it here.
        if self.env.dialect == Dialect::SystemVerilog {
            p.attrs.set(ir::INITIALISER_ATTR, AttrValue::Int(1));
        }
        p.blocking(net, value);
        self.b.end_process(p);
        self.record_driver(net, DriverKey::Initial, true, span);
    }

    /// The attributes of an item as IR attributes.
    fn attrs_of(&mut self, attrs: &[ast::Attribute]) -> Attrs {
        let mut out = Attrs::new();
        for a in attrs {
            let v = self.attr_value(a);
            out.set(a.name.name.clone(), v);
        }
        out
    }

    /// A constant delay, when it is a simple one.
    fn delay_of(&mut self, d: &ast::Delay) -> Option<Delay> {
        let first = d.values.first()?;
        self.delay_from_expr(first)
    }

    /// The module's time unit, in femtoseconds and as the unit it is written
    /// in: one nanosecond when no `` `timescale `` gives one.
    pub(super) fn time_unit(&self) -> (u64, ir::TimeUnit) {
        self.b
            .module()
            .timescale
            .map_or((ir::TimeUnit::Ns.in_fs(), ir::TimeUnit::Ns), |t| {
                (t.unit.to_fs(), t.unit.unit)
            })
    }

    /// Converts a constant delay expression to an IR [`Delay`]: so many of
    /// the module's time unit, or of a time literal's own.
    ///
    /// A fractional delay is kept to the femtosecond, so that the simulator
    /// rounds it to the design's *precision* as IEEE 1364-2005 §19.8 has it:
    /// `#0.5` under `` `timescale 1ns / 1ps `` is 500 ps. It used to be
    /// rounded to a whole unit here, which made it 1 ns. The unit's own
    /// magnitude counts too: `#5` under `` `timescale 10ns / 1ns `` is 50 ns.
    fn delay_from_expr(&mut self, e: &ast::Expr) -> Option<Delay> {
        let (unit_fs, unit) = self.time_unit();
        #[allow(clippy::cast_precision_loss, reason = "a unit is a power of ten")]
        let (value, scale, unit) =
            if let ast::ExprKind::Literal(ast::Literal::Number { text, .. }) = &e.kind
                && let Some((value, suffix)) = super::constant::time_literal(text)
                && let Some(u) = ir::TimeUnit::from_name(suffix)
            {
                (value, u.in_fs() as f64, u)
            } else {
                let v = self
                    .env
                    .probe(|env| Evaluator::new(env).eval_self(e).ok())?;
                let value = match v {
                    Value::Real(r) => r,
                    other => {
                        let whole = other.as_i64()?;
                        let fs = u64::try_from(whole).unwrap_or(0).saturating_mul(unit_fs);
                        return Some(whole_delay(fs, unit));
                    }
                };
                (value, unit_fs as f64, unit)
            };
        // The rounding is deliberate: the IR holds whole femtoseconds.
        let fs = (value * scale).round().clamp(0.0, 9.007_199_254_740_992e15);
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "the value is whole, non-negative and below 2^53"
        )]
        Some(whole_delay(fs as u64, unit))
    }
}

/// `fs` femtoseconds as a [`Delay`] in `preferred` when that holds it
/// exactly, so that `#5` under a nanosecond unit still reads `5 ns`, and in
/// the coarsest unit that does otherwise.
fn whole_delay(fs: u64, preferred: ir::TimeUnit) -> Delay {
    use ir::TimeUnit::{Fs, Ms, Ns, Ps, S, Us};
    let unit = [preferred, S, Ms, Us, Ns, Ps]
        .into_iter()
        .find(|u| fs.is_multiple_of(u.in_fs()))
        .unwrap_or(Fs);
    Delay::new(fs / unit.in_fs(), unit)
}

/// How a driver is described in a multiple-driver diagnostic.
fn describe_driver(key: DriverKey) -> &'static str {
    match key {
        DriverKey::Continuous => "driven here by a continuous assignment",
        DriverKey::Process(_) => "driven here by a procedural block",
        DriverKey::Initial => "given an initial value here",
        DriverKey::Instance(_) => "driven here by an instance output",
    }
}

/// True for a two-state integral type (`bit`, `int`, `byte`, an enum or
/// struct made of them), which a simulator holds without `x` or `z`.
pub(super) fn is_two_state(ty: &VType) -> bool {
    ty.packed().is_some_and(|p| !p.four_state)
}

/// The two-state attribute of a net or memory of type `ty`: `1` when it is
/// two-state whole, the mask of its two-state bits when only some members
/// of an unpacked struct are, `None` otherwise.
pub(super) fn two_state_attr(ty: &VType) -> Option<AttrValue> {
    let p = ty.packed()?;
    if !p.four_state {
        return Some(AttrValue::Int(1));
    }
    p.two_state_bits
        .as_deref()
        .map(|m| AttrValue::Const(m.clone()))
}

/// The elements of a constant array value of type `ty` (each dimension's
/// elements lowest index first, as `Evaluator::eval_as` gives them),
/// appended to `out` in memory order, the last dimension varying fastest.
/// `false` for a value of another shape.
fn flatten_init(value: &Value, ty: &VType, out: &mut Vec<ir::Const>) -> bool {
    match (value, ty) {
        (Value::Array(items), VType::Unpacked { elem, .. }) => {
            items.iter().all(|v| flatten_init(v, elem, out))
        }
        (v, VType::Packed(p)) => match v.to_logic() {
            Some(l) => {
                out.push(l.resize(p.width()));
                true
            }
            None => false,
        },
        _ => false,
    }
}

/// The IR direction of an AST one.
fn dir_of(dir: ast::Direction) -> PortDir {
    match dir {
        ast::Direction::Input => PortDir::In,
        ast::Direction::Output => PortDir::Out,
        ast::Direction::Inout => PortDir::InOut,
        ast::Direction::Ref | ast::Direction::ConstRef => PortDir::InOut,
    }
}

/// The components of a dotted name path, if it is one.
fn path_components(e: &ast::Expr) -> Option<Vec<String>> {
    match &e.kind {
        ast::ExprKind::Ident(id) => Some(vec![id.name.clone()]),
        ast::ExprKind::Member { base, name } => {
            let mut path = path_components(base)?;
            path.push(name.name.clone());
            Some(path)
        }
        _ => None,
    }
}

/// True when the target of an assignment is signed.
fn target_signed(target: &ir::Lvalue, nets: &[NetInfo]) -> bool {
    match target {
        ir::Lvalue::Net(n) => nets
            .get(n.index())
            .and_then(|i| i.ty.packed().map(|p| p.signed))
            .unwrap_or(false),
        _ => false,
    }
}

/// The width and signedness an expression is lowered to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Ctx {
    /// The target width.
    pub width: u32,
    /// The target signedness.
    pub signed: bool,
}

pub(crate) use expr::Sink;

/// True when `a` and `b` are the same wiring: the same net, the same
/// constant, or slices and concatenations of those. Anything with an
/// operator in it is not compared and answers false.
fn same_wiring(m: &ir::Module, a: ir::ExprId, b: ir::ExprId) -> bool {
    if a == b {
        return true;
    }
    let (ea, eb) = (m.expr(a), m.expr(b));
    if ea.ty != eb.ty {
        return false;
    }
    match (&ea.kind, &eb.kind) {
        (ir::ExprKind::Net(x), ir::ExprKind::Net(y)) => x == y,
        (ir::ExprKind::Const(x), ir::ExprKind::Const(y)) => x == y,
        (
            ir::ExprKind::Slice {
                base: x,
                hi: xh,
                lo: xl,
            },
            ir::ExprKind::Slice {
                base: y,
                hi: yh,
                lo: yl,
            },
        ) => xh == yh && xl == yl && same_wiring(m, *x, *y),
        (ir::ExprKind::Concat(xs), ir::ExprKind::Concat(ys)) => {
            xs.len() == ys.len() && xs.iter().zip(ys).all(|(x, y)| same_wiring(m, *x, *y))
        }
        _ => false,
    }
}

/// What a tree of choices drives: a value always, nothing ever, or a value
/// under an enable. See `tristate_tree`.
enum Split {
    Value,
    Released,
    Driver(ir::ExprId, ir::ExprId),
}
