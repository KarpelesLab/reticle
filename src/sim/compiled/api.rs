//! The public surface of compiled fast mode: [`Plan`] and [`CompiledSim`].
//!
//! [`CompiledSim`] deliberately mirrors the parts of
//! [`Simulator`](crate::sim::Simulator) that have a cycle-based meaning,
//! with the same names and the same [`NetHandle`] type, so a testbench can
//! be pointed at either engine with almost no edits. The [module
//! docs](super) hold the table of what each method means next to the event
//! simulator's, and what compiled mode does not do at all.
//!
//! [`Plan`] is the step in between: a design that has been proved eligible
//! and lowered, but not yet run. Keeping it separate is what lets a caller
//! look at [`Plan::stats`] and [`Plan::clock`] before paying for a run,
//! and lets a test line the two engines up through [`Plan::state_nets`].

use crate::diag::{Diagnostic, Diagnostics};
use crate::ir::{Design, Polarity, ReportSeverity};
use crate::logic::Logic;
use crate::sim::elab::SigId;
use crate::sim::{MemHandle, NetHandle, Simulator, Status, Value};

use super::check::{CompileOptions, Ineligible, check};
use super::engine::{Effect, State};
use super::prog::{MsgArg, Program, ProgramStats, Slot};

/// A design that has been proved eligible and lowered to a straight-line
/// program.
///
/// Splitting this from [`CompiledSim`] lets a caller inspect what the
/// lowering produced ([`Plan::stats`]), and which net turned out to be the
/// clock ([`Plan::clock`]), before paying for a run.
pub struct Plan<'d> {
    pub(crate) sim: Simulator<'d>,
    pub(crate) prog: Program,
    /// Where each signal's settled value lives, by [`SigId`] index.
    pub(crate) sig_slot: Vec<Option<Slot>>,
    /// Whether a signal owns its slot, so writing it is meaningful.
    pub(crate) settable: Vec<bool>,
    pub(crate) state_sigs: Vec<SigId>,
    /// Every clock edge some process or cell runs on, sorted.
    pub(crate) clocks: Vec<(SigId, Polarity)>,
    pub(crate) stats: ProgramStats,
    pub(crate) output: String,
}

impl std::fmt::Debug for Plan<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Plan")
            .field("top", &self.sim.top_name())
            .field("stats", &self.stats)
            .finish_non_exhaustive()
    }
}

impl<'d> Plan<'d> {
    /// What the lowering produced.
    pub fn stats(&self) -> ProgramStats {
        self.stats
    }

    /// The design's clock, when it has exactly one clock edge: `None` for
    /// a design with no clocked storage at all, and for one with several
    /// clocks or both edges of one ([`Plan::clocks`] lists those).
    pub fn clock(&self) -> Option<NetHandle> {
        match self.clocks.as_slice() {
            [(s, _)] => Some(NetHandle(*s)),
            _ => None,
        }
    }

    /// True when the clock's active edge is the rising one; `None` when
    /// [`Plan::clock`] is.
    pub fn clock_rising(&self) -> Option<bool> {
        match self.clocks.as_slice() {
            [(_, p)] => Some(*p == Polarity::Pos),
            _ => None,
        }
    }

    /// Every clock edge some clocked process or cell runs on, as the net
    /// and the edge ([`Polarity::Any`] for a process that runs on every
    /// change of a one-bit net), sorted by net. A net appears twice when
    /// both of its edges are used.
    pub fn clocks(&self) -> Vec<(NetHandle, Polarity)> {
        self.clocks
            .iter()
            .map(|(s, p)| (NetHandle(*s), *p))
            .collect()
    }

    /// The name of the top instance.
    pub fn top_name(&self) -> &str {
        self.sim.top_name()
    }

    /// Every state element (register, registered memory read) with its
    /// hierarchical name.
    ///
    /// Useful for lining a compiled run up with an event-driven one: these
    /// are the nets whose value has to match after every cycle.
    pub fn state_nets(&self) -> Vec<(String, NetHandle)> {
        self.state_sigs
            .iter()
            .map(|s| (self.sim.signals[s.idx()].name.clone(), NetHandle(*s)))
            .collect()
    }

    /// Turns the plan into a runnable engine.
    pub fn compile(self) -> CompiledSim<'d> {
        let mut state = State::new(&self.prog);
        // A clock out of combinational logic has its time-zero value only
        // once the logic has run; the first edge is taken from that.
        if !self.prog.clocks.is_empty() {
            state.run(&self.prog, super::engine::List::Comb);
            state.note_clocks(&self.prog);
        }
        let output = self.output.clone();
        CompiledSim {
            plan: self,
            state,
            cycle: 0,
            dirty: true,
            output,
            messages: Diagnostics::new(),
            status: Status::Running,
        }
    }
}

/// A cycle-based, two-state simulation of one design.
///
/// See the [module docs](super) for the model, its limits and the table
/// of what each method means next to the event simulator's.
pub struct CompiledSim<'d> {
    plan: Plan<'d>,
    state: State,
    cycle: u64,
    /// True when an input changed since the last settle.
    dirty: bool,
    output: String,
    messages: Diagnostics,
    status: Status,
}

impl std::fmt::Debug for CompiledSim<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CompiledSim")
            .field("cycle", &self.cycle)
            .field("status", &self.status)
            .field("stats", &self.plan.stats)
            .finish_non_exhaustive()
    }
}

impl<'d> CompiledSim<'d> {
    /// Checks `design` and compiles it.
    ///
    /// # Errors
    ///
    /// Returns every reason the design does not qualify; see [`check`].
    pub fn new(
        design: &'d Design,
        options: CompileOptions,
    ) -> Result<CompiledSim<'d>, Vec<Ineligible>> {
        Ok(check(design, options)?.compile())
    }

    /// The design being simulated.
    pub fn design(&self) -> &'d Design {
        self.plan.sim.design()
    }

    /// What the lowering produced.
    pub fn stats(&self) -> ProgramStats {
        self.plan.stats
    }

    /// The design's clock when it has exactly one clock edge; see
    /// [`Plan::clock`].
    pub fn clock(&self) -> Option<NetHandle> {
        self.plan.clock()
    }

    /// Every clock edge the design runs on; see [`Plan::clocks`].
    pub fn clocks(&self) -> Vec<(NetHandle, Polarity)> {
        self.plan.clocks()
    }

    /// The name of the top instance, the first component of every
    /// hierarchical name.
    pub fn top_name(&self) -> &str {
        self.plan.sim.top_name()
    }

    /// Looks up a net by hierarchical name, `top.inst.net`.
    pub fn net(&self, path: &str) -> Option<NetHandle> {
        self.plan.sim.net(path)
    }

    /// Looks up a memory by hierarchical name.
    pub fn memory(&self, path: &str) -> Option<MemHandle> {
        self.plan.sim.memory(path)
    }

    /// Every net with its hierarchical name, in hierarchy order.
    pub fn nets(&self) -> Vec<(String, NetHandle)> {
        self.plan.sim.nets()
    }

    /// Every memory with its hierarchical name, in hierarchy order.
    pub fn memories(&self) -> Vec<(String, MemHandle)> {
        self.plan.sim.memories()
    }

    /// Every state element with its hierarchical name.
    pub fn state_nets(&self) -> Vec<(String, NetHandle)> {
        self.plan.state_nets()
    }

    /// The hierarchical name of a net.
    pub fn net_name(&self, net: NetHandle) -> &str {
        self.plan.sim.net_name(net)
    }

    /// The hierarchical path of every instance, top first.
    pub fn instance_paths(&self) -> Vec<String> {
        self.plan.sim.instance_paths()
    }

    /// The number of [`CompiledSim::step`]s and [`CompiledSim::advance`]s
    /// run so far: with one clock and `step`, clock cycles.
    ///
    /// This is the compiled engine's clock: there are no ticks, so a
    /// testbench that needs wall-clock times keeps them itself.
    pub fn time(&self) -> u64 {
        self.cycle
    }

    /// The run state; `Finished` after `$finish`, `Stopped` after `$stop`.
    pub fn status(&self) -> Status {
        self.status
    }

    /// True once `$finish` or a failing assertion ended the run.
    pub fn finished(&self) -> bool {
        self.status == Status::Finished
    }

    /// Settles the combinational region if an input has changed.
    ///
    /// [`CompiledSim::get`] and [`CompiledSim::step`] do this for you; it
    /// is public for a caller that wants the cost at a known place.
    ///
    /// When an asynchronous reset has become active, its registers are
    /// forced to their reset values and the region is settled again, as
    /// many times as forcing keeps changing something: a reset that comes
    /// out of logic or out of another reset register can only be seen
    /// once the logic before it has settled.
    pub fn settle(&mut self) {
        if !self.dirty {
            return;
        }
        self.dirty = false;
        let CompiledSim { plan, state, .. } = self;
        let prog = &plan.prog;
        // Without a cycle among the resets, each fires at most once a
        // settle, so the region settles at most once more than there are
        // resets. More than that is resets that keep re-triggering each
        // other, which the event simulator would loop on too.
        for _ in 0..=prog.resets {
            state.run(prog, super::engine::List::Comb);
            if prog.late.is_empty() || !state.run_resets(prog) {
                return;
            }
        }
        state.run(prog, super::engine::List::Comb);
        self.messages.push(Diagnostic::error(format!(
            "asynchronous resets kept forcing each other at cycle {}: the design oscillates \
             between edges",
            self.cycle
        )));
        self.status = Status::Finished;
    }

    /// Takes every clock's present value as the one the next
    /// [`CompiledSim::advance`] compares against, so that nothing set
    /// before this call makes an edge.
    ///
    /// For a testbench that loads a state rather than reaching it by
    /// edges: one copied from another simulator, as `tests/sim_compiled.rs`
    /// copies the event simulator's, where a clock out of a register may
    /// hold a value it had no edge to.
    pub fn accept_clocks(&mut self) {
        self.settle();
        self.state.note_clocks(&self.plan.prog);
    }

    /// The current value of a net, settling first if an input changed.
    pub fn get(&mut self, net: NetHandle) -> Logic {
        self.settle();
        match self.plan.sig_slot[net.0.idx()] {
            Some(slot) => self.state.value(slot),
            None => Logic::zero(0),
        }
    }

    /// Writes a net.
    ///
    /// Writing an input or a register takes effect at the next settle.
    /// Writing a combinationally driven net is allowed — the event
    /// simulator allows it too — but the next settle overwrites it.
    pub fn set(&mut self, net: NetHandle, value: Logic) {
        if let Some(slot) = self.plan.sig_slot[net.0.idx()] {
            self.state.set_value(slot, &value);
            self.dirty = true;
        }
    }

    /// True when the net owns storage, so [`CompiledSim::set`] sticks: an
    /// input, or a register between edges.
    pub fn is_settable(&self, net: NetHandle) -> bool {
        self.plan.settable[net.0.idx()]
    }

    /// One element of a memory, or `None` when out of range.
    pub fn get_mem(&self, mem: MemHandle, index: u64) -> Option<Logic> {
        let i = usize::try_from(index).ok()?;
        let layout = self.plan.prog.mems.get(mem.0.idx())?;
        self.state.mem_value(mem.0.idx(), layout, i)
    }

    /// Writes one element of a memory; false when out of range.
    pub fn set_mem(&mut self, mem: MemHandle, index: u64, value: Logic) -> bool {
        let Ok(i) = usize::try_from(index) else {
            return false;
        };
        let Some(layout) = self.plan.prog.mems.get(mem.0.idx()).cloned() else {
            return false;
        };
        self.state.set_mem_value(mem.0.idx(), &layout, i, &value)
    }

    /// The number of elements of a memory.
    pub fn mem_len(&self, mem: MemHandle) -> usize {
        self.plan.prog.mems.get(mem.0.idx()).map_or(0, |m| m.len)
    }

    /// How many groups of operations have been run and how many left out
    /// because nothing they read had changed, since the start: what the
    /// engine's activity skipping is worth on this design and stimulus.
    pub fn activity(&self) -> (u64, u64) {
        self.state.activity()
    }

    /// Turns the skipping of unchanged operations off, or on again. It is
    /// on by default and changes no value; off, every operation runs on
    /// every cycle, which is the reference a test compares it with.
    pub fn set_skipping(&mut self, on: bool) {
        self.state.set_skipping(on);
    }

    /// A hash of every value the engine holds — every net, temporary and
    /// register, and every memory's contents if `with_mems` — after
    /// settling. Two runs of one design are in the same state exactly
    /// when (but for a collision) their digests are equal.
    pub fn digest(&mut self, with_mems: bool) -> u64 {
        self.settle();
        self.state.digest(with_mems)
    }

    /// Runs one clock cycle: settle, compute the next state, commit.
    ///
    /// With one clock domain — one clock edge, or the processes that all
    /// run on the same set of edges — this takes an edge of it whatever
    /// value the clock net holds, so a testbench need not drive the clock
    /// at all. A design with several has no one edge to take, and `step`
    /// is [`CompiledSim::advance`]: the testbench drives the clocks.
    ///
    /// Returns false when the run is over (`$finish` or `$stop`).
    pub fn step(&mut self) -> bool {
        self.edge(self.plan.prog.domains.len() <= 1)
    }

    /// Runs one time slot in which the clocks may have changed: settles,
    /// takes every clock edge since the last `step` or `advance`, and
    /// commits.
    ///
    /// This is the multi-clock form of [`CompiledSim::step`]. The
    /// testbench drives every clock net with [`CompiledSim::set`] as it
    /// would on the event simulator, and each call compares bit 0 of
    /// every clock with its value at the last call: a rise fires the
    /// processes and cells on that rising edge, a fall those on the
    /// falling one. Clocks that changed together are simultaneous edges,
    /// as they are in one time slot of the event simulator: every domain
    /// they fire reads the state from before any of them commits, and all
    /// of them commit together, as non-blocking assignments do. A call
    /// in which no clock changed is a time slot of input changes only.
    ///
    /// A clock out of the design's own state — a divider, a gate on a
    /// registered enable, a ripple counter's stages — changes at a commit,
    /// and its edge is taken in the same call: the engine settles, looks
    /// at the clocks again and runs another round of edges from the state
    /// that commit left, until no clock changes. That is the event
    /// simulator's next delta of the same time slot.
    ///
    /// Only the last value before the call counts: a clock set high and
    /// low again between two calls has no edge.
    ///
    /// Returns false when the run is over (`$finish` or `$stop`).
    pub fn advance(&mut self) -> bool {
        self.edge(false)
    }

    /// One edge: of every domain if `all`, else of the ones the clocks'
    /// changes fire; then, in a design with a clock out of its own state,
    /// every further round of edges those commits make.
    fn edge(&mut self, all: bool) -> bool {
        if self.status == Status::Stopped {
            self.status = Status::Running;
        }
        if self.status != Status::Running {
            return false;
        }
        // What was set since the last settle changes in the time slot of
        // this edge, so a reset it asserts acts in that slot's first delta,
        // as the event simulator's reset process does: it reads the state
        // the edge reads, and its value lands with the edge's commit. A
        // reset the last edge raised was applied by the settle after it.
        let mut reset = false;
        if self.dirty {
            let CompiledSim { plan, state, .. } = self;
            state.run(&plan.prog, super::engine::List::Comb);
            if !plan.prog.late.is_empty() {
                reset = state.find_resets(&plan.prog);
            }
            self.dirty = false;
        }
        let fired = {
            let CompiledSim { plan, state, .. } = self;
            if all {
                state.fire_all(&plan.prog);
                true
            } else {
                state.take_edges(&plan.prog)
            }
        };
        self.round(true, fired, reset);
        self.cycle += 1;
        if !self.plan.prog.rounds {
            self.dirty = true;
            // A reset that becomes active after this edge's commit (one
            // the edge itself raised) acts in that slot, before anything
            // can be set for the next edge. Without resets, the settle can
            // wait for whoever looks next.
            if !self.plan.prog.late.is_empty() {
                self.settle();
            }
            return true;
        }
        // A clock out of the design's own state may have changed at that
        // commit, and the event simulator runs what it clocks in the next
        // delta of the same slot, from the state the commit left: settle,
        // take the edges again, and go on until no clock changes and no
        // reset fires. Each round is one delta: the resets it finds read
        // the state its edges read, and land with its commit.
        let limit = 2 * (self.plan.prog.domains.len() + self.plan.prog.resets) + 2;
        for _ in 0..limit {
            if self.status != Status::Running {
                return true;
            }
            let (fired, reset) = {
                let CompiledSim { plan, state, .. } = self;
                state.run(&plan.prog, super::engine::List::Comb);
                let reset = !plan.prog.late.is_empty() && state.find_resets(&plan.prog);
                (state.take_edges(&plan.prog), reset)
            };
            if !fired && !reset {
                return true;
            }
            self.round(false, fired, reset);
        }
        self.messages.push(Diagnostic::error(format!(
            "clocks kept changing within the time slot of cycle {}: the design oscillates",
            self.cycle
        )));
        self.status = Status::Finished;
        true
    }

    /// One round of a time slot: the edge list of the domains chosen to
    /// fire, the forces of the resets found, if any, and the commit of
    /// both. The side effects of combinational processes run in the
    /// `first` round only, once a call, as they always have.
    fn round(&mut self, first: bool, fired: bool, reset: bool) {
        if first || fired {
            let CompiledSim { plan, state, .. } = self;
            state.effects.clear();
            state.run_edges(&plan.prog, first);
        }
        self.drain_effects();
        let CompiledSim { plan, state, .. } = self;
        if reset {
            state.force_resets(&plan.prog);
        }
        state.commit(&plan.prog);
    }
    /// Runs `n` clock cycles, stopping early on `$finish` or `$stop`.
    ///
    /// Returns the number of cycles actually run.
    pub fn run_cycles(&mut self, n: u64) -> u64 {
        let mut done = 0;
        while done < n {
            if !self.step() {
                break;
            }
            done += 1;
            // The cycle that executed `$stop` still counts; the next call
            // resumes, as it does in the event simulator.
            if self.status != Status::Running {
                break;
            }
        }
        done
    }

    /// The text `$display` and friends produced, including anything the
    /// time-zero initialisers printed.
    pub fn output(&self) -> &str {
        &self.output
    }

    /// Takes the output text, leaving it empty.
    pub fn take_output(&mut self) -> String {
        std::mem::take(&mut self.output)
    }

    /// Runtime diagnostics: failing assertions, and the warnings
    /// elaboration produced.
    pub fn messages(&self) -> &Diagnostics {
        &self.messages
    }

    /// Takes the diagnostics, leaving none.
    pub fn take_messages(&mut self) -> Diagnostics {
        std::mem::take(&mut self.messages)
    }

    /// Formats one message template against the current register file.
    fn format(&self, msg: u32) -> String {
        let template = &self.plan.prog.messages[msg as usize];
        let vals: Vec<Value> = template
            .args
            .iter()
            .map(|a| match a {
                MsgArg::Str(s) => Value::Str(s.clone()),
                MsgArg::Val(slot) => Value::Bits(self.state.value(*slot)),
            })
            .collect();
        self.plan
            .sim
            .format_values(template.inst, &vals, template.radix)
    }

    fn drain_effects(&mut self) {
        if self.state.effects.is_empty() {
            return;
        }
        let effects = std::mem::take(&mut self.state.effects);
        for effect in &effects {
            match effect {
                Effect::Display(msg) => {
                    let text = self.format(*msg);
                    self.output.push_str(&text);
                    if self.plan.prog.messages[*msg as usize].newline {
                        self.output.push('\n');
                    }
                }
                Effect::Assert(msg, severity, span) => {
                    let text = self.format(*msg);
                    // The line the event simulator prints for it.
                    let label = self.plan.prog.messages[*msg as usize]
                        .label
                        .unwrap_or("Error");
                    self.output.push_str(label);
                    self.output.push_str(": ");
                    self.output.push_str(&text);
                    self.output.push('\n');
                    let text = if text.is_empty() {
                        "assertion failed".to_owned()
                    } else {
                        text
                    };
                    let diag = match severity {
                        ReportSeverity::Note | ReportSeverity::Warning => Diagnostic::warning(text),
                        _ => Diagnostic::error(text),
                    };
                    self.messages.push(diag.with_span(*span));
                    if *severity == ReportSeverity::Failure {
                        self.status = Status::Finished;
                    }
                }
                Effect::Finish => self.status = Status::Finished,
                Effect::Stop => {
                    if self.status == Status::Running {
                        self.status = Status::Stopped;
                    }
                }
            }
        }
        self.state.effects = effects;
        self.state.effects.clear();
    }
}
