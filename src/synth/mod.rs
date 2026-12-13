//! This module is the technology-independent front half of phase 5 of
//! `ROADMAP.md`. It takes a validated [`Design`] whose modules hold
//! processes and continuous assignments, and rewrites every module into
//! cells (`dff`, `dlatch`, `pmux`, memory ports) plus continuous
//! assignments whose expression trees hold the combinational logic. The
//! result is still the same IR, so it can be simulated, checked and emitted
//! like any other design; the later half of the phase (arithmetic lowering,
//! the AIG optimiser and LUT / cell mapping) will consume it.
//!
//! # Pipeline
//!
//! [`run`] executes the default pipeline:
//!
//! 1. [`proc::ProcLower`]: symbolic execution of every synthesisable
//!    process into mux trees, flip-flop / latch / memory-port inference,
//!    `initial` blocks turned into init values.
//! 2. An optimisation loop iterated to a fixpoint (capped by
//!    [`SynthOptions::max_iterations`]): [`opt::ConstFold`],
//!    [`opt::MemScalarize`], [`opt::Dce`], [`fsm::Fsm`] (when enabled), [`opt::Merge`], [`opt::ConstFold`],
//!    [`opt::WReduce`], [`opt::FfOpt`], [`opt::Dce`].
//! 3. [`cellify::Cellify`] (unless [`SynthOptions::cellify`] is off),
//!    followed by [`opt::Merge`] and [`opt::Dce`]: the expression trees
//!    that survived in cell inputs and continuous assignments become
//!    discrete cells, so the design can be written as a netlist. It runs
//!    after the loop because the optimiser is most effective on the
//!    expression form.
//! 4. [`loops::check_design`] reports every combinational loop left in
//!    the result, bit by bit, as warning `S0047`.
//! 5. With [`SynthOptions::verify_equivalence`] and the `formal` feature,
//!    [`verify::check_synthesis`] proves every module equivalent to a
//!    minimally lowered copy of the input.
//!
//! Every pass implements [`Pass`] and reports [`PassStats`]; a
//! [`PassManager`] runs a custom sequence when the default is not wanted.
//! After each pass the design is validated in debug builds (or always,
//! with [`SynthOptions::validate`]) so an invariant broken by a pass shows
//! up at the pass, not three stages later.
//!
//! # Output conventions
//!
//! - Combinational logic is built as expression trees on `assign`
//!   statements and cell inputs: `if` becomes a `mux(...)` ternary, a
//!   priority `case` a chain of them, a parallel `case` a `pmux` cell.
//!   [`cellify::Cellify`] then turns each operator into a cell of the
//!   matching kind, leaving only netlist connections (constants, nets,
//!   slices, concatenations, resizes) on the ports. Nothing is broken
//!   down to gate level; that is technology mapping's job.
//! - `dff` cells: `rst` (synchronous or asynchronous) has priority over
//!   `en`, matching the `if (rst) ... else if (en) ...` shape they are
//!   inferred from.
//! - `pmux` cells: select bit `i` of `s` picks bits `[(i+1)·w-1 : i·w]` of
//!   `b`; the first arm in source order is bit 0 (the least significant
//!   slice); `a` is the default when no bit is set.
//! - Memory ports: a clocked read port samples the contents *before* the
//!   writes of the same clock edge (read-before-write), which is what a
//!   non-blocking `q <= mem[a]` next to `mem[b] <= d` means in the process
//!   form. Several write ports produced from one process are emitted in
//!   statement order; the IR has no port priority, so a simultaneous write
//!   of one address by two ports is undefined.
//! - `x` is a don't-care: `mux(c, v, 'x)` folds to `v`. The self-check in
//!   the test suite therefore treats `x` bits of the reference as
//!   matching anything.
//! - Simulation-only statements (`$display`, assertions by default, `$finish`) are
//!   dropped with a note; `initial` blocks that do more than assign
//!   constants, and processes with waits, are reported as unsynthesisable
//!   and left in place.
//!
//! [`report`] summarises the result (cell counts, inferred storage with
//! source spans) as text.
//!
//! # Diagnostics
//!
//! | Code    | Meaning                                                      |
//! |---------|--------------------------------------------------------------|
//! | `S0001` | The design is not valid; synthesis did not run               |
//! | `S0045` | A net has more than one driver (a wire's resolved ones included); synthesis did not run |
//! | `S0010` .. `S0020` | Process lowering and FSM extraction (see [`proc`], [`fsm`]); `S0018` is a `$readmemh` file that could not be loaded |
//! | `S0030` | A construct [`cellify`] cannot turn into cells               |
//! | `S0031` | The post-synthesis equivalence check found a difference      |
//! | `S0032` | The post-synthesis equivalence check is inconclusive         |
//! | `S0033` | `verify_equivalence` without the `formal` feature            |
//! | `S0034` | A `keep` attribute that cannot be honoured where it was written, or a spelling that reads like one and is not honoured (see [`keep`]) |
//! | `S0047` | A combinational loop: a net bit that reads itself through logic alone, with no flip-flop, latch or memory on the way (see [`loops`]) |
//! | `S0055` | An assertion cannot be checked in the current process or clock domain |
//! | `S0056` | Formal checking samples an asynchronous reset at clock edges |
//! | `S0057` | Independent clock domains advance together in each formal frame |

use std::fmt;
use std::rc::Rc;

use crate::diag::{Diagnostic, Diagnostics};
use crate::ir::memfile::FileProvider;
use crate::ir::{Design, Module, ModuleId};

pub mod arith;
pub mod cellify;
pub mod eval;
pub mod fsm;
pub mod keep;
pub mod loops;
pub(crate) mod membits;
pub mod opt;
pub mod proc;
pub mod report;

// And-Inverter Graph: structural hashing, rewriting, balancing, FRAIGing.
// (A plain comment, not a doc comment: an outer doc on a module whose file
// carries its own `//!` docs makes rustdoc resolve that file's intra-doc
// links in this scope instead of the module's, breaking every one.)
pub mod aig;

// Gate libraries for standard-cell mapping.
pub mod cells;

// Technology mapping: k-LUT covering and standard-cell mapping.
pub mod techmap;

#[cfg(feature = "formal")]
pub mod verify;

pub(crate) mod util;

#[cfg(test)]
mod selfcheck;

pub use report::{Report, SynthStats};

/// How finite state machines are re-encoded by [`fsm::Fsm`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum FsmEncoding {
    /// Re-encode only registers carrying an `fsm_encoding` attribute
    /// (`"one-hot"`, `"binary"`, `"gray"`); leave the others alone.
    #[default]
    Auto,
    /// Never touch state registers.
    None,
    /// One flip-flop per state.
    OneHot,
    /// Dense binary codes numbered in state order.
    Binary,
    /// Gray codes (adjacent numbers differ in one bit).
    Gray,
}

impl FsmEncoding {
    /// The encoding named by an `fsm_encoding` attribute value.
    pub fn from_attr(value: &str) -> Option<FsmEncoding> {
        match value {
            "auto" => Some(FsmEncoding::Auto),
            "none" => Some(FsmEncoding::None),
            "one-hot" | "onehot" | "one_hot" => Some(FsmEncoding::OneHot),
            "binary" => Some(FsmEncoding::Binary),
            "gray" => Some(FsmEncoding::Gray),
            _ => None,
        }
    }
}

/// Knobs for [`run`].
#[derive(Clone)]
pub struct SynthOptions {
    /// Replace the expression trees left in cell inputs and continuous
    /// assignments with discrete cells ([`cellify::Cellify`]), so the
    /// result can be written as a netlist. On by default.
    pub cellify: bool,
    /// How state registers are re-encoded.
    pub fsm_encoding: FsmEncoding,
    /// Reserved for general flattening. Ordinary synthesis preserves
    /// boundaries. Checking clocked assertions or possible multi-clock
    /// dependencies requires inlining regardless of this flag and rejects
    /// explicit `keep_hierarchy` boundaries.
    pub keep_hierarchy: bool,
    /// Upper bound on optimisation-loop iterations.
    pub max_iterations: u32,
    /// Upper bound on the number of iterations a loop may be unrolled to
    /// before it is reported as unsynthesisable.
    pub max_unroll: u32,
    /// Validate the design after every pass and panic on a violation.
    /// Defaults to true in debug builds and false in release builds.
    pub validate: bool,
    /// During equivalence checking, use the same free initial value for
    /// corresponding X bits in matching flip-flops, directly reassembled
    /// register parts and matching retained memory words.
    /// On by default because the two designs come from the same source.
    /// Set this to false to check all independent initial choices.
    pub couple_initial_x: bool,
    /// Check every synthesised module against a minimally lowered copy of
    /// the input with [`verify::check_synthesis`]. Off by default: it runs
    /// a SAT-based equivalence proof per module, which is expensive. Needs
    /// the `formal` feature; without it, asking for the check is a warning
    /// (`S0033`).
    pub verify_equivalence: bool,
    /// Convert error-severity assertions in combinational and clocked
    /// processes into guarded `formal_assert` nets. Off by default.
    /// Enable `lower_assertions` on the frontend's `ElabOptions` too.
    /// SystemVerilog checks timing and actions at source, and VHDL
    /// distinguishes assertions from standalone reports there.
    /// See [`proc`] for the supported subset and diagnostics `S0055`–`S0057`.
    pub lower_assertions: bool,
    /// Where the files `$readmemh` / `$readmemb` name in an `initial`
    /// block are read from, so that their words become the memory's
    /// initial contents ([`crate::ir::Memory::init`]). The library does no
    /// I/O: without a provider every such load is skipped with warning
    /// `S0018`, which names the file. The simulator reads through the same
    /// trait ([`crate::ir::memfile`]). When verifying equivalence, each
    /// file is read once per synthesis run and shared with the reference.
    pub files: Option<Rc<dyn FileProvider>>,
    /// Lift a register's hold through the net it is behind, and read what a
    /// register with an enable loads on a cycle its enable is low as a
    /// don't-care ([`opt::RegisterLoads`]). Off by default; the FPGA flow turns
    /// it on for the 7 series under `--synthesis vivado`.
    pub register_loads: bool,
}

impl fmt::Debug for SynthOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SynthOptions")
            .field("cellify", &self.cellify)
            .field("fsm_encoding", &self.fsm_encoding)
            .field("keep_hierarchy", &self.keep_hierarchy)
            .field("max_iterations", &self.max_iterations)
            .field("max_unroll", &self.max_unroll)
            .field("validate", &self.validate)
            .field("couple_initial_x", &self.couple_initial_x)
            .field("verify_equivalence", &self.verify_equivalence)
            .field("lower_assertions", &self.lower_assertions)
            .field("files", &self.files.is_some())
            .field("register_loads", &self.register_loads)
            .finish()
    }
}

impl Default for SynthOptions {
    fn default() -> Self {
        SynthOptions {
            cellify: true,
            fsm_encoding: FsmEncoding::Auto,
            keep_hierarchy: true,
            max_iterations: 8,
            max_unroll: 1 << 16,
            validate: cfg!(debug_assertions),
            couple_initial_x: true,
            verify_equivalence: false,
            lower_assertions: false,
            files: None,
            register_loads: false,
        }
    }
}

/// What a pass did, for reports and for the fixpoint loop.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PassStats {
    /// True when the pass modified the module.
    pub changed: bool,
    /// Named counters in a fixed order (`"folded"`, `"removed cells"`, ...).
    pub counters: Vec<(&'static str, u64)>,
}

impl PassStats {
    /// Adds `n` to the counter `key`, creating it on first use, and marks
    /// the pass as having changed something when `n > 0`.
    pub fn bump(&mut self, key: &'static str, n: u64) {
        if n == 0 {
            return;
        }
        self.changed = true;
        match self.counters.iter_mut().find(|(k, _)| *k == key) {
            Some((_, v)) => *v += n,
            None => self.counters.push((key, n)),
        }
    }

    /// The value of counter `key` (0 when absent).
    pub fn get(&self, key: &str) -> u64 {
        self.counters
            .iter()
            .find(|(k, _)| *k == key)
            .map_or(0, |(_, v)| *v)
    }

    /// Merges another set of statistics into this one.
    pub fn merge(&mut self, other: &PassStats) {
        self.changed |= other.changed;
        for (k, v) in &other.counters {
            self.bump(k, *v);
        }
    }
}

/// A transformation of one module.
pub trait Pass {
    /// The pass name used in reports (`proc_lower`, `const_fold`, ...).
    fn name(&self) -> &'static str;

    /// Rewrites `module`, reporting problems to `diags`.
    fn run(&self, module: &mut Module, diags: &mut Diagnostics) -> PassStats;
}

/// Runs a sequence of passes over every module of a design.
pub struct PassManager {
    passes: Vec<Box<dyn Pass>>,
    options: SynthOptions,
}

impl PassManager {
    /// An empty manager with the given options.
    pub fn new(options: SynthOptions) -> Self {
        PassManager {
            passes: Vec::new(),
            options,
        }
    }

    /// Appends a pass.
    pub fn add(&mut self, pass: impl Pass + 'static) -> &mut Self {
        self.passes.push(Box::new(pass));
        self
    }

    /// The options in effect.
    pub fn options(&self) -> &SynthOptions {
        &self.options
    }

    /// Runs every pass in order over every module, returning per-pass
    /// statistics summed over the modules.
    pub fn run(&self, design: &mut Design, diags: &mut Diagnostics) -> Vec<(String, PassStats)> {
        let mut results = Vec::with_capacity(self.passes.len());
        for pass in &self.passes {
            let stats = run_pass(pass.as_ref(), design, &self.options, diags);
            results.push((pass.name().to_owned(), stats));
        }
        results
    }
}

/// Runs one pass over every module and validates afterwards when asked.
fn run_pass(
    pass: &dyn Pass,
    design: &mut Design,
    options: &SynthOptions,
    diags: &mut Diagnostics,
) -> PassStats {
    let mut total = PassStats::default();
    let ids: Vec<ModuleId> = design.modules.ids().collect();
    for id in ids {
        let module = &mut design.modules[id];
        if module.blackbox {
            continue;
        }
        let stats = pass.run(module, diags);
        total.merge(&stats);
    }
    if options.validate {
        let problems = crate::ir::validate::validate(design);
        assert!(
            !problems.has_errors(),
            "pass `{}` left the design invalid:\n{}",
            pass.name(),
            problems
                .iter()
                .map(|d| format!("  {}", d.message))
                .collect::<Vec<_>>()
                .join("\n")
        );
    }
    total
}

/// Check clock domains while the assertion statements and their edges
/// are still visible. Parent connections can make a monitor read a
/// different domain even if its own module only names one clock.
fn inline_clocked_assertions(design: &mut Design, diags: &mut Diagnostics) -> bool {
    if !design
        .modules
        .values()
        .any(|m| m.processes.values().any(proc::has_assertions))
    {
        return true;
    }
    let order = match design.topological_order() {
        Ok(ids) => ids,
        Err(id) => {
            diags.push(
                Diagnostic::error("cannot check clocked assertions in a recursive hierarchy")
                    .with_code("S0055")
                    .with_span(design.modules[id].span),
            );
            return false;
        }
    };
    // Count instances, not unique child modules. Two instances of one
    // register module can use entirely different parent clocks.
    let mut scopes = vec![proc::AssertionScope::default(); design.modules.len()];
    for id in order {
        let module = &design.modules[id];
        let mut scope = proc::AssertionScope::of(module);
        for inst in module.instances.values() {
            if let Some(child) = inst.module.id() {
                scope.include(scopes[child.index()]);
            }
        }
        scopes[id.index()] = scope;
        if module.instances.is_empty() || !scope.needs_check() {
            continue;
        }
        if let Err(mut errors) = design.flatten(id, &crate::ir::FlattenOptions::default()) {
            diags.append(&mut errors);
            return false;
        }
        if let Some(instance) = design.modules[id].instances.values().next() {
            diags.push(
                Diagnostic::error(format!(
                    "cannot check the clock domain across unflattened instance `{}`",
                    instance.name
                ))
                .with_code("S0055")
                .with_span(instance.span),
            );
            return false;
        }
    }
    true
}

/// Runs the default synthesis pipeline on `design`.
///
/// The design is validated first; an invalid design is left untouched and
/// its problems are copied into `diags`. Otherwise every module is lowered
/// and optimised in place, and the returned [`SynthStats`] holds per-pass
/// statistics and a [`Report`] of the result.
pub fn run(design: &mut Design, options: &SynthOptions, diags: &mut Diagnostics) -> SynthStats {
    let mut stats = SynthStats::default();
    let mut problems = crate::ir::validate::validate(design);
    if problems.has_errors() {
        diags.push(
            Diagnostic::error("synthesis needs a valid design")
                .with_code("S0001")
                .with_note("fix the IR validation errors reported above"),
        );
        diags.append(&mut problems);
        return stats;
    }
    // A wire with two continuous assignments, or two tri-state drivers, is
    // a design a simulator resolves and a circuit cannot have: one net,
    // one driver, as before the IR let a wire resolve them.
    let mut problems = crate::ir::validate::single_drivers(design);
    if problems.has_errors() {
        diags.push(
            Diagnostic::error("synthesis needs every net driven from one place")
                .with_code("S0045")
                .with_note("a simulator resolves a wire's drivers; a circuit has one"),
        );
        diags.append(&mut problems);
        return stats;
    }

    // A hierarchical reference is a testbench's window into the design it
    // tests; a circuit has no wire that is another instance's net.
    let mut refused = false;
    for (_, module) in design.modules.iter() {
        if let Some(href) = module.hier_refs.first() {
            diags.push(
                Diagnostic::error(format!(
                    "module `{}` reads `{}` by a hierarchical name, which only simulation has",
                    module.name, module.nets[href.local].name
                ))
                .with_code("S0044")
                .with_span(module.nets[href.local].span)
                .with_note("synthesise the design under test, not its testbench"),
            );
            refused = true;
        }
    }
    if refused || (options.lower_assertions && !inline_clocked_assertions(design, diags)) {
        return stats;
    }

    // Before lowering, while a `keep` on a process is still on a process:
    // an attribute that cannot be honoured where it was written is worth a
    // word, since the alternative is deleting what it asked to be kept in
    // silence.
    keep::audit(design, diags);

    let before = if options.verify_equivalence && cfg!(feature = "formal") {
        Some(design.clone())
    } else {
        None
    };

    #[cfg(feature = "formal")]
    let options = &verify::snapshot_files(options);
    let errors = diags.error_count();
    let lowered = run_pass(&proc::ProcLower::new(options), design, options, diags);
    stats.passes.push(("proc_lower".to_owned(), lowered));
    if options.lower_assertions && diags.error_count() > errors {
        // Rejected processes still hold their assertions. Do not try
        // to optimise them or report equivalence on a partial lowering.
        return stats;
    }

    let mut loop_passes: Vec<Box<dyn Pass>> = vec![
        Box::new(opt::ConstFold),
        Box::new(opt::MemScalarize),
        Box::new(opt::Dce),
    ];
    if options.fsm_encoding != FsmEncoding::None {
        loop_passes.push(Box::new(fsm::Fsm::new(options.fsm_encoding)));
    }
    loop_passes.push(Box::new(opt::Merge));
    loop_passes.push(Box::new(opt::ConstFold));
    loop_passes.push(Box::new(opt::WReduce));
    if options.register_loads {
        loop_passes.push(Box::new(opt::RegisterLoads));
    }
    loop_passes.push(Box::new(opt::FfOpt));
    loop_passes.push(Box::new(opt::Dce));

    for _ in 0..options.max_iterations {
        let mut changed = false;
        for pass in &loop_passes {
            let s = run_pass(pass.as_ref(), design, options, diags);
            changed |= s.changed;
            stats.passes.push((pass.name().to_owned(), s));
        }
        stats.iterations += 1;
        if !changed {
            break;
        }
    }

    // An array reset asynchronously that stayed a memory: its reset is
    // still a clocked write port, which is a synchronous reset, so it is
    // refused here rather than built as one (`proc::ASYNC_RESET_ATTR`).
    for (_, module) in design.modules.iter() {
        if !module.blackbox {
            opt::refuse_async_memory_resets(module, diags);
        }
    }

    if options.cellify {
        let s = run_pass(&cellify::Cellify, design, options, diags);
        stats.passes.push(("cellify".to_owned(), s));
        // Share the cells the rewrite duplicated, then collect the nets and
        // expression nodes it orphaned.
        for pass in [&opt::Merge as &dyn Pass, &opt::Dce] {
            let s = run_pass(pass, design, options, diags);
            stats.passes.push((pass.name().to_owned(), s));
        }
    }

    // What was built is what is checked: a loop the optimiser folded away
    // (`a = b & 0`) is not one, and the nets the netlist ends with are the
    // ones a loop in it runs through.
    loops::check_design(design, diags);

    verify_synthesis(design, &before, options, &mut stats, diags);

    stats.report = Report::of_design(design);
    stats
}

/// Runs the post-synthesis equivalence check when it was asked for.
#[cfg(feature = "formal")]
fn verify_synthesis(
    design: &Design,
    before: &Option<Design>,
    options: &SynthOptions,
    stats: &mut SynthStats,
    diags: &mut Diagnostics,
) {
    let Some(before) = before else { return };
    let vopts = verify::VerifyOptions::for_synthesis(options);
    for id in design.modules.ids() {
        let module = design.module(id);
        if module.blackbox {
            continue;
        }
        let report =
            verify::check_synthesis_with_files(before, design, id, &vopts, options.files.clone());
        if !report.passed() {
            let severity = if report.inconclusive() {
                Diagnostic::warning(format!(
                    "the post-synthesis equivalence check of `{}` is inconclusive",
                    report.module
                ))
                .with_code("S0032")
            } else {
                Diagnostic::error(format!(
                    "synthesis changed the behaviour of `{}`",
                    report.module
                ))
                .with_code("S0031")
            };
            diags.push(severity.with_span(module.span).with_note(report.render()));
        }
        stats.verification.push(report);
    }
}

/// Without the `formal` feature there is no engine to check with.
#[cfg(not(feature = "formal"))]
fn verify_synthesis(
    _design: &Design,
    _before: &Option<Design>,
    options: &SynthOptions,
    _stats: &mut SynthStats,
    diags: &mut Diagnostics,
) {
    if options.verify_equivalence {
        diags.push(
            Diagnostic::warning(
                "`verify_equivalence` needs the `formal` feature; no check was run",
            )
            .with_code("S0033"),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stats_counters() {
        let mut s = PassStats::default();
        s.bump("a", 0);
        assert!(!s.changed);
        s.bump("a", 2);
        s.bump("a", 3);
        s.bump("b", 1);
        assert!(s.changed);
        assert_eq!(s.get("a"), 5);
        assert_eq!(s.get("c"), 0);
        let mut t = PassStats::default();
        t.merge(&s);
        assert_eq!(t.counters, [("a", 5), ("b", 1)]);
    }

    #[test]
    fn encoding_names() {
        assert_eq!(FsmEncoding::from_attr("one-hot"), Some(FsmEncoding::OneHot));
        assert_eq!(FsmEncoding::from_attr("binary"), Some(FsmEncoding::Binary));
        assert_eq!(FsmEncoding::from_attr("gray"), Some(FsmEncoding::Gray));
        assert_eq!(FsmEncoding::from_attr("none"), Some(FsmEncoding::None));
        assert_eq!(FsmEncoding::from_attr("auto"), Some(FsmEncoding::Auto));
        assert_eq!(FsmEncoding::from_attr("?"), None);
        assert_eq!(SynthOptions::default().fsm_encoding, FsmEncoding::Auto);
    }

    #[test]
    fn rejects_invalid_design() {
        use crate::ir::Type;
        use crate::ir::builder::ModuleBuilder;
        use crate::source::{SourceMap, Span};
        let mut map = SourceMap::new();
        let file = map.add("t", "").unwrap();
        let span = Span::new(file, 0, 0);
        let mut b = ModuleBuilder::new("m", span);
        let a = b.input("a", Type::bits(4));
        let y = b.output("y", Type::bits(8));
        let an = b.net(a);
        b.assign(y, an);
        let mut d = Design::new();
        d.add_module(b.finish());
        let mut diags = Diagnostics::new();
        let stats = run(&mut d, &SynthOptions::default(), &mut diags);
        assert!(diags.has_errors());
        assert!(stats.passes.is_empty());
        assert_eq!(diags.iter().next().unwrap().code, Some("S0001"));
    }
}
