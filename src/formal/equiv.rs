//! Combinational and sequential equivalence checking.
//!
//! Two modules with the same interface are equivalent when, fed the same
//! inputs, they produce the same outputs. The classic construction is the
//! *miter*: both modules share their inputs, and an output-comparison
//! network flags any disagreement. [`Miter`] is that construction on
//! blasted frames, exposed as a [`Transition`] so the model-checking
//! engines can run on it unchanged:
//!
//! - **Combinational** (neither module has state): the miter has one
//!   frame; a satisfying assignment of "some output differs" is a
//!   distinguishing input vector. By default ([`EquivEngine::Sweep`]) the
//!   frame is given a short direct attempt and then decided by SAT
//!   sweeping ([`super::sweep`]): internal equivalences between the two
//!   modules are proved and merged bottom-up, so the output comparison is
//!   left with little or nothing to do. [`EquivEngine::Monolithic`] hands
//!   the whole frame to the solver instead, which is BMC at depth 0; it
//!   is there for comparison, and it is what runs without the `synth`
//!   feature, since the sweep works on [`crate::synth::aig`]'s graph.
//! - **Sequential** (either module has state): the miter's state is the
//!   union of both states, started from matched reset states, and the
//!   comparison must hold in every frame. BMC to
//!   [`EquivOptions::depth`] looks for a distinguishing input sequence;
//!   if none exists, k-induction (up to [`EquivOptions::max_k`]) tries
//!   to prove that none ever will.
//!
//! Sequential equivalence is only as strong as its induction: two
//! implementations with different state encodings often *are* equivalent
//! without "outputs agree" being inductive. When the two share register
//! names, [`EquivOptions::match_state_by_name`] adds the equality of every
//! same-named, same-width state element as an extra property; the
//! conjunction is usually 1-inductive, which turns an `Unknown` into a
//! proof. A register that synthesis split into parts is matched part by
//! part: `FfOpt` names each part after the whole and the bit it starts
//! at (`r` becomes `r$8` and `r$0`, and `r$8` split again `r$8$4`), so a
//! state element `r$8` of eight bits on one side is bits 15..8 of an `r`
//! on the other that has no counterpart of its own (`part_offset`). A
//! name that only looks like a part's adds a property that does not hold,
//! which shows as a difference on that state property, never as a false
//! proof. A trace that violates only such a state property is still
//! reported as [`EquivOutcome::Different`], since the checker cannot tell
//! whether the outputs would have diverged later; the failing property's
//! name says which register.
//!
//! Initial `x` bits normally get independent values, including on matched
//! registers. For two versions of one design, [`EquivOptions::couple_initial_x`]
//! checks them from the same unknown starting bits on corresponding
//! flip-flops and memory words. Each bit can still start at either value.
//! This relation applies only at the start of a reset-based check. The
//! induction step starts with free state, and every subsequent state
//! comparison remains a property to prove.
//!
//! For a split register, the assumption needs stronger evidence than the
//! name used for a state equality property. The original net must still
//! be driven by a single concatenation of flip-flop outputs, with the
//! name of every piece matching its position in that concatenation.
//!
//! The sequential case does not sweep yet: its bounded search and
//! induction solve the unrolled miter directly.
//!
//! Ports are matched by name; a port missing on one side, or one whose
//! width or direction differs, is an error (`F0017`). `assume` properties
//! of both modules constrain the shared inputs. Their own `assert`
//! properties are not checked here.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fmt::Write;

use super::blast::{
    BlastOptions, BlastedFrame, Blaster, PropertyLit, Signal, StateKind, StateSlot,
};
use super::bmc::{BmcOptions, BmcOutcome, bmc_system};
use super::cnf::CnfBuilder;
use super::induct::{InductOptions, InductOutcome, induct_system};
use super::sat::Lit;
#[cfg(feature = "synth")]
use super::sat::SolveResult;
use super::sweep::{SweepOptions, SweepStats};
use super::trace::Trace;
use super::unroll::{InitMode, Transition};
use crate::diag::{Diagnostic, Diagnostics};
use crate::ir::{Design, ModuleId, PortDir};
use crate::logic::Bit;

/// Options of [`check_equivalent`].
#[derive(Clone, Debug)]
pub struct EquivOptions {
    /// Frames of bounded search for a distinguishing sequence.
    pub depth: u32,
    /// Largest induction depth tried for a proof.
    pub max_k: u32,
    /// How the initial states are constrained. With [`InitMode::Reset`],
    /// every state element must have a reset value (`F0018`).
    pub init: InitMode,
    /// Also require same-named state elements to stay equal.
    pub match_state_by_name: bool,
    /// Share a free initial bit when both sides explicitly initialise it
    /// to `x` in same-named, same-width flip-flops or the same word of
    /// same-named memories with identical dimensions and element types.
    /// Use this only when those names identify the same storage in two
    /// versions of a design. Requires [`Self::match_state_by_name`] and
    /// [`InitMode::Reset`]. A split register qualifies when the original
    /// net reassembles its parts directly at the expected offsets.
    /// Clocked read ports, `z` bits and values loaded on a later reset or
    /// clock edge remain independent. Defaults to false.
    pub couple_initial_x: bool,
    /// Conflicts allowed per SAT call before giving up.
    pub conflict_limit: Option<u64>,
    /// Options of the bit-blaster.
    pub blast: BlastOptions,
    /// How a combinational miter is decided.
    pub engine: EquivEngine,
}

impl Default for EquivOptions {
    fn default() -> Self {
        EquivOptions {
            depth: 20,
            max_k: 10,
            init: InitMode::Reset,
            match_state_by_name: true,
            couple_initial_x: false,
            conflict_limit: None,
            blast: BlastOptions::default(),
            engine: EquivEngine::default(),
        }
    }
}

/// How [`check_equivalent`] decides a combinational miter. Both are
/// complete; they differ in how long a hard pair takes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EquivEngine {
    /// SAT sweeping ([`super::sweep`]): after a direct attempt of
    /// [`SweepOptions::quick_conflicts`] conflicts, the internal
    /// equivalences of the miter are proved and merged bottom-up and the
    /// outputs decided on what is left, under
    /// [`EquivOptions::conflict_limit`]. Without the `synth` feature,
    /// which provides the graph it sweeps, this is
    /// [`EquivEngine::Monolithic`].
    Sweep(SweepOptions),
    /// The whole miter in one SAT call, under
    /// [`EquivOptions::conflict_limit`]. Exponentially hard for
    /// structurally different implementations of one function (two
    /// multiplier architectures, say); kept for comparison.
    Monolithic,
}

impl Default for EquivEngine {
    fn default() -> Self {
        EquivEngine::Sweep(SweepOptions::default())
    }
}

/// How equivalence was established.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EquivProof {
    /// Both modules are combinational; the outputs agree for every input.
    Combinational,
    /// The comparison is `k`-inductive from the matched reset states.
    Induction {
        /// The induction depth.
        k: u32,
    },
}

/// The verdict of an equivalence check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EquivOutcome {
    /// The modules agree on every input (sequence).
    Equivalent(EquivProof),
    /// A distinguishing input (sequence) exists.
    Different {
        /// The frame in which an output (or matched state) differs.
        frame: u32,
        /// The names of the outputs or state elements that differ.
        properties: Vec<String>,
        /// The trace, with both modules' values.
        trace: Trace,
    },
    /// Not settled: no difference within the bound, no inductive proof,
    /// or a diagnostic prevented the check.
    Unknown {
        /// The bounded depth that found no difference, if the check ran.
        depth: Option<u32>,
    },
}

/// What [`check_equivalent`] returns.
#[derive(Clone, Debug)]
pub struct EquivReport {
    /// The verdict.
    pub outcome: EquivOutcome,
    /// Warnings, and errors when the check could not run.
    pub diags: Diagnostics,
    /// What the sweep did, when a combinational miter was decided by
    /// sweeping (and not by the direct attempt before it).
    pub sweep: Option<SweepStats>,
}

impl EquivReport {
    /// True when the modules were shown equivalent.
    pub fn equivalent(&self) -> bool {
        matches!(self.outcome, EquivOutcome::Equivalent(_))
    }

    /// Renders the verdict as text, with the distinguishing trace if any.
    /// Diagnostics are not included.
    pub fn render(&self, a: &str, b: &str) -> String {
        let mut out = String::new();
        let _ = write!(out, "equivalence {a} vs {b}: ");
        match &self.outcome {
            EquivOutcome::Equivalent(EquivProof::Combinational) => {
                let _ = writeln!(out, "EQUIVALENT (combinational)");
            }
            EquivOutcome::Equivalent(EquivProof::Induction { k }) => {
                let _ = writeln!(out, "EQUIVALENT ({k}-inductive from reset)");
            }
            EquivOutcome::Different {
                frame,
                properties,
                trace,
            } => {
                let list: Vec<String> = properties.iter().map(|p| format!("`{p}`")).collect();
                let _ = writeln!(out, "DIFFERENT at frame {frame} ({})", list.join(", "));
                out.push_str("  trace:\n");
                for line in trace.render().lines() {
                    let _ = writeln!(out, "    {line}");
                }
            }
            EquivOutcome::Unknown { depth: Some(d) } => {
                let _ = writeln!(
                    out,
                    "UNKNOWN (no difference to depth {d}, no inductive proof)"
                );
            }
            EquivOutcome::Unknown { depth: None } => {
                let _ = writeln!(out, "UNKNOWN");
            }
        }
        out
    }
}

/// The miter of two blasted modules: shared inputs, both states, and a
/// property per output pair (plus per matched state pair).
pub struct Miter<'a> {
    a: &'a Blaster<'a>,
    b: &'a Blaster<'a>,
    /// Shared input ports as `(name, index in a, index in b)`.
    shared: Vec<(String, usize, usize)>,
    /// Matched output ports as `(name, index in a, index in b)`.
    outputs: Vec<(String, usize, usize)>,
    /// Matched state slots, or parts of them: the name, the index in `a`
    /// and in `b`, and the bits of each compared (`lo` and how many).
    states: Vec<StatePair>,
    /// Whether corresponding state elements share explicit initial X bits.
    couple_initial_x: bool,
}

/// A state element of one side matched with one of the other, or with
/// some of its bits.
struct StatePair {
    name: String,
    a: usize,
    b: usize,
    /// The first bit compared in `a`'s slot and in `b`'s.
    lo_a: usize,
    lo_b: usize,
    width: usize,
}

/// Where `part` begins inside `whole`, when `part` is the name `FfOpt`
/// gives a part of a register it splits: `whole`, then `$` and the bit the
/// part begins at, as many times as it was split again (`r$8$4` is bit 12
/// of `r`). `None` for any other name.
fn part_offset(whole: &str, part: &str) -> Option<usize> {
    let rest = part.strip_prefix(whole)?.strip_prefix('$')?;
    let mut lo = 0usize;
    for step in rest.split('$') {
        if step.is_empty() || !step.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        lo = lo.checked_add(step.parse().ok()?)?;
    }
    Some(lo)
}

/// Offsets in each whole register, indexed by the other side's part
/// slot. Check a concatenation only once per whole, even for wide banks.
type SplitOffsets = BTreeMap<(Ordering, usize), BTreeMap<usize, usize>>;

/// Check the actual offsets of all the pieces. Require direct names
/// (`r$8`), so no part can be identified as belonging to two different
/// whole registers via nested suffixes.
fn verified_parts(whole: &StateSlot, split: &Blaster) -> BTreeMap<usize, usize> {
    let Some(parts) = split.register_parts(&whole.name, whole.width) else {
        return BTreeMap::new();
    };
    let mut offsets = BTreeMap::new();
    let mut lo = 0;
    for id in parts {
        let piece = &split.state_slots()[id];
        if piece.width == 0 || piece.name != format!("{}${lo}", whole.name) {
            return BTreeMap::new();
        }
        offsets.insert(id, lo);
        lo += piece.width as usize;
    }
    if lo != whole.width as usize {
        return BTreeMap::new();
    }
    offsets
}

impl<'a> Miter<'a> {
    /// Builds the miter of `a` and `b`, reporting interface mismatches.
    /// State matching happens only when `match_state` is set.
    pub fn new(
        a: &'a Blaster<'a>,
        b: &'a Blaster<'a>,
        match_state: bool,
    ) -> Result<Miter<'a>, Diagnostics> {
        let mut diags = Diagnostics::new();
        let (ma, mb) = (a.module(), b.module());
        let mut shared = Vec::new();
        let mut outputs = Vec::new();
        for (pa_i, pa) in ma.ports.iter().enumerate() {
            let _ = pa_i;
            let Some(pb) = mb.port(pa.name.as_str()) else {
                diags.push(
                    Diagnostic::error(format!(
                        "port `{}` of `{}` has no counterpart in `{}`",
                        pa.name, ma.name, mb.name
                    ))
                    .with_code("F0017")
                    .with_span(pa.span),
                );
                continue;
            };
            let (wa, wb) = (ma.nets[pa.net].ty.width(), mb.nets[pb.net].ty.width());
            if pa.dir != pb.dir || wa != wb {
                diags.push(
                    Diagnostic::error(format!(
                        "port `{}` is `{}` {} bits in `{}` but `{}` {} bits in `{}`",
                        pa.name,
                        pa.dir.keyword(),
                        wa.unwrap_or(0),
                        ma.name,
                        pb.dir.keyword(),
                        wb.unwrap_or(0),
                        mb.name
                    ))
                    .with_code("F0017")
                    .with_label(pa.span, "first")
                    .with_secondary(pb.span, "second"),
                );
                continue;
            }
            match pa.dir {
                PortDir::In => {
                    let ia = a
                        .input_slots()
                        .iter()
                        .position(|s| s.is_port && s.net == pa.net);
                    let ib = b
                        .input_slots()
                        .iter()
                        .position(|s| s.is_port && s.net == pb.net);
                    if let (Some(ia), Some(ib)) = (ia, ib) {
                        shared.push((pa.name.to_string(), ia, ib));
                    }
                }
                PortDir::Out => {
                    let oa = a.output_slots().iter().position(|s| s.net == pa.net);
                    let ob = b.output_slots().iter().position(|s| s.net == pb.net);
                    if let (Some(oa), Some(ob)) = (oa, ob) {
                        outputs.push((pa.name.to_string(), oa, ob));
                    }
                }
                PortDir::InOut => {}
            }
        }
        for pb in &mb.ports {
            if ma.port(pb.name.as_str()).is_none() {
                diags.push(
                    Diagnostic::error(format!(
                        "port `{}` of `{}` has no counterpart in `{}`",
                        pb.name, mb.name, ma.name
                    ))
                    .with_code("F0017")
                    .with_span(pb.span),
                );
            }
        }
        if diags.has_errors() {
            return Err(diags);
        }
        let mut states = Vec::new();
        if match_state {
            let (sa, sb) = (a.state_slots(), b.state_slots());
            let mut whole_a = vec![false; sa.len()];
            let mut whole_b = vec![false; sb.len()];
            for (ia, x) in sa.iter().enumerate() {
                if let Some(ib) = sb
                    .iter()
                    .position(|y| y.name == x.name && y.width == x.width)
                {
                    states.push(StatePair {
                        name: x.name.clone(),
                        a: ia,
                        b: ib,
                        lo_a: 0,
                        lo_b: 0,
                        width: x.width as usize,
                    });
                    whole_a[ia] = true;
                    whole_b[ib] = true;
                }
            }
            // A register split on one side and whole on the other, part by
            // part.
            let registers = |slots: &[StateSlot], matched: &[bool]| -> Vec<usize> {
                (0..slots.len())
                    .filter(|&i| !matched[i] && matches!(slots[i].kind, StateKind::Dff(_)))
                    .collect()
            };
            let (free_a, free_b) = (registers(sa, &whole_a), registers(sb, &whole_b));
            for &ia in &free_a {
                for &ib in &free_b {
                    let (x, y) = (&sa[ia], &sb[ib]);
                    if let Some(lo) = part_offset(&x.name, &y.name)
                        && y.width > 0
                        && lo
                            .checked_add(y.width as usize)
                            .is_some_and(|end| end <= x.width as usize)
                    {
                        states.push(StatePair {
                            name: format!("{}[{}:{lo}]", x.name, lo + y.width as usize - 1),
                            a: ia,
                            b: ib,
                            lo_a: lo,
                            lo_b: 0,
                            width: y.width as usize,
                        });
                    } else if let Some(lo) = part_offset(&y.name, &x.name)
                        && x.width > 0
                        && lo
                            .checked_add(x.width as usize)
                            .is_some_and(|end| end <= y.width as usize)
                    {
                        states.push(StatePair {
                            name: format!("{}[{}:{lo}]", y.name, lo + x.width as usize - 1),
                            a: ia,
                            b: ib,
                            lo_a: 0,
                            lo_b: lo,
                            width: x.width as usize,
                        });
                    }
                }
            }
        }
        Ok(Miter {
            a,
            b,
            shared,
            outputs,
            states,
            couple_initial_x: false,
        })
    }

    /// True when either side has state.
    pub fn is_sequential(&self) -> bool {
        self.a.has_state() || self.b.has_state()
    }

    /// The state elements of `a` and `b` without an initial value under
    /// [`InitMode::Reset`], as `(module, name)`.
    pub fn uninitialised(&self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for (bl, m) in [(self.a, self.a.module()), (self.b, self.b.module())] {
            for s in bl.state_slots() {
                if s.init.is_none() {
                    out.push((m.name.to_string(), s.name.clone()));
                }
            }
        }
        out
    }

    /// Matching trace labels alone cannot identify memory storage. A
    /// register could also be named `mem[0]`, and two memories could
    /// share a prefix of word names despite differing depths.
    fn corresponding_state(&self, pair: &StatePair, splits: &mut SplitOffsets) -> bool {
        let x = &self.a.state_slots()[pair.a];
        let y = &self.b.state_slots()[pair.b];
        match (&x.kind, &y.kind) {
            (StateKind::Dff(_), StateKind::Dff(_)) => match x.width.cmp(&y.width) {
                Ordering::Equal => x.name == y.name,
                Ordering::Greater => {
                    splits
                        .entry((Ordering::Greater, pair.a))
                        .or_insert_with(|| verified_parts(x, self.b))
                        .get(&pair.b)
                        == Some(&pair.lo_a)
                }
                Ordering::Less => {
                    splits
                        .entry((Ordering::Less, pair.b))
                        .or_insert_with(|| verified_parts(y, self.a))
                        .get(&pair.a)
                        == Some(&pair.lo_b)
                }
            },
            (StateKind::MemWord(ma, i), StateKind::MemWord(mb, j)) => {
                let a = &self.a.module().memories[*ma];
                let b = &self.b.module().memories[*mb];
                i == j && a.name == b.name && a.size == b.size && a.elem == b.elem
            }
            _ => false,
        }
    }

    fn prefixed(prefix: &str, mut s: Signal) -> Signal {
        s.name = format!("{prefix}.{}", s.name);
        s
    }
}

impl Transition for Miter<'_> {
    fn name(&self) -> String {
        format!("{} vs {}", self.a.module().name, self.b.module().name)
    }

    fn state_slots(&self) -> Vec<StateSlot> {
        let mut slots: Vec<StateSlot> = self
            .a
            .state_slots()
            .iter()
            .cloned()
            .map(|mut s| {
                s.name = format!("{}.{}", self.a.module().name, s.name);
                s
            })
            .collect();
        slots.extend(self.b.state_slots().iter().cloned().map(|mut s| {
            s.name = format!("{}.{}", self.b.module().name, s.name);
            s
        }));
        slots
    }

    fn initial_state(&self, cnf: &mut CnfBuilder, mode: InitMode) -> Vec<Vec<Lit>> {
        let mut a = self.a.initial_state(cnf, mode);
        let mut b = self.b.initial_state(cnf, mode);
        if self.couple_initial_x && mode == InitMode::Reset {
            let mut splits = SplitOffsets::new();
            for pair in &self.states {
                let x = &self.a.state_slots()[pair.a];
                let y = &self.b.state_slots()[pair.b];
                let (Some(left), Some(right)) = (&x.init, &y.init) else {
                    continue;
                };
                if left.is_fully_known()
                    || right.is_fully_known()
                    || !self.corresponding_state(pair, &mut splits)
                {
                    continue;
                }
                let index = |i: usize| u32::try_from(i).expect("bit within a state slot");
                for bit in 0..pair.width {
                    let ia = pair.lo_a + bit;
                    let ib = pair.lo_b + bit;
                    if left.bit(index(ia)) == Bit::X && right.bit(index(ib)) == Bit::X {
                        b[pair.b][ib] = a[pair.a][ia];
                    }
                }
            }
        }
        a.extend(b);
        a
    }

    fn blast_frame(&self, cnf: &mut CnfBuilder, state: Option<&[Vec<Lit>]>) -> BlastedFrame {
        let na = self.a.state_slots().len();
        let (sa, sb) = match state {
            Some(s) => (Some(&s[..na]), Some(&s[na..])),
            None => (None, None),
        };
        // Inputs: shared ports get one set of fresh variables; everything
        // else is free on its own side.
        let fresh = |cnf: &mut CnfBuilder, bl: &Blaster, i: usize| -> Vec<Lit> {
            let w = bl.module().nets[bl.input_slots()[i].net]
                .ty
                .width()
                .unwrap_or(0);
            cnf.new_vars(usize::try_from(w).expect("width fits usize"))
        };
        let ins_a: Vec<Vec<Lit>> = (0..self.a.input_slots().len())
            .map(|i| fresh(cnf, self.a, i))
            .collect();
        let mut ins_b: Vec<Vec<Lit>> = (0..self.b.input_slots().len())
            .map(|i| fresh(cnf, self.b, i))
            .collect();
        for &(_, ia, ib) in &self.shared {
            ins_b[ib] = ins_a[ia].clone();
        }
        let fa = self.a.blast_frame(cnf, sa, Some(&ins_a));
        let fb = self.b.blast_frame(cnf, sb, Some(&ins_b));
        let (pa, pb) = (self.a.module().name.as_str(), self.b.module().name.as_str());

        let mut frame = BlastedFrame::default();
        let shared_a: Vec<usize> = self.shared.iter().map(|s| s.1).collect();
        let shared_b: Vec<usize> = self.shared.iter().map(|s| s.2).collect();
        for (i, s) in fa.inputs.iter().enumerate() {
            if shared_a.contains(&i) {
                frame.inputs.push(s.clone());
            } else {
                frame.inputs.push(Self::prefixed(pa, s.clone()));
            }
        }
        for (i, s) in fb.inputs.iter().enumerate() {
            if !shared_b.contains(&i) {
                frame.inputs.push(Self::prefixed(pb, s.clone()));
            }
        }
        frame
            .state
            .extend(fa.state.iter().cloned().map(|s| Self::prefixed(pa, s)));
        frame
            .state
            .extend(fb.state.iter().cloned().map(|s| Self::prefixed(pb, s)));
        frame.next_state.extend(fa.next_state.iter().cloned());
        frame.next_state.extend(fb.next_state.iter().cloned());
        frame
            .outputs
            .extend(fa.outputs.iter().cloned().map(|s| Self::prefixed(pa, s)));
        frame
            .outputs
            .extend(fb.outputs.iter().cloned().map(|s| Self::prefixed(pb, s)));
        frame
            .internal
            .extend(fa.internal.iter().cloned().map(|s| Self::prefixed(pa, s)));
        frame
            .internal
            .extend(fb.internal.iter().cloned().map(|s| Self::prefixed(pb, s)));
        for (name, oa, ob) in &self.outputs {
            let (x, y) = (&fa.outputs[*oa], &fb.outputs[*ob]);
            let lit = cnf.eq_vec(&x.lits, &y.lits);
            frame.asserts.push(PropertyLit {
                name: name.clone(),
                span: x.span,
                lit,
            });
        }
        for p in &self.states {
            let (x, y) = (&fa.state[p.a], &fb.state[p.b]);
            let lit = cnf.eq_vec(
                &x.lits[p.lo_a..p.lo_a + p.width],
                &y.lits[p.lo_b..p.lo_b + p.width],
            );
            frame.asserts.push(PropertyLit {
                name: format!("state {}", p.name),
                span: x.span,
                lit,
            });
        }
        frame.assumes.extend(fa.assumes.iter().cloned());
        frame.assumes.extend(fb.assumes.iter().cloned());
        frame
    }
}

/// Checks whether modules `a` and `b` of `design` are equivalent.
pub fn check_equivalent(
    design: &Design,
    a: ModuleId,
    b: ModuleId,
    options: &EquivOptions,
) -> EquivReport {
    let mut diags = Diagnostics::new();
    let unknown = |diags: Diagnostics| EquivReport {
        outcome: EquivOutcome::Unknown { depth: None },
        diags,
        sweep: None,
    };
    let ba = match Blaster::new(design.module(a), &options.blast) {
        Ok(b) => b,
        Err(d) => return unknown(d),
    };
    let bb = match Blaster::new(design.module(b), &options.blast) {
        Ok(b) => b,
        Err(d) => return unknown(d),
    };
    diags.append(&mut ba.diagnostics().clone());
    diags.append(&mut bb.diagnostics().clone());
    let mut miter = match Miter::new(&ba, &bb, options.match_state_by_name) {
        Ok(m) => m,
        Err(mut d) => {
            diags.append(&mut d);
            return unknown(diags);
        }
    };
    miter.couple_initial_x = options.couple_initial_x;
    let (ma, mb) = (design.module(a), design.module(b));

    if !miter.is_sequential() {
        let (outcome, mut d, sweep) = combinational(&miter, options);
        diags.append(&mut d);
        return EquivReport {
            outcome,
            diags,
            sweep,
        };
    }

    if options.init == InitMode::Reset {
        let missing = miter.uninitialised();
        if !missing.is_empty() {
            let list: Vec<String> = missing.iter().map(|(m, s)| format!("`{m}.{s}`")).collect();
            diags.push(
                Diagnostic::error(format!(
                    "sequential equivalence needs a reset value for every state element; missing for {}",
                    list.join(", ")
                ))
                .with_code("F0018")
                .with_label(ma.span, "first module")
                .with_secondary(mb.span, "second module")
                .with_note("use `InitMode::Zero` or `InitMode::Free` to check from other initial states"),
            );
            return unknown(diags);
        }
    }

    let opts = BmcOptions {
        depth: options.depth,
        init: options.init,
        conflict_limit: options.conflict_limit,
        blast: options.blast.clone(),
    };
    let mut r = bmc_system(&miter, &opts);
    diags.append(&mut r.diags);
    match r.outcome {
        BmcOutcome::Failed {
            frame,
            properties,
            trace,
        } => {
            return EquivReport {
                outcome: EquivOutcome::Different {
                    frame,
                    properties,
                    trace,
                },
                diags,
                sweep: None,
            };
        }
        BmcOutcome::Unknown { .. } => return unknown(diags),
        BmcOutcome::Safe { .. } => {}
    }
    let opts = InductOptions {
        max_k: options.max_k,
        init: options.init,
        unique_states: true,
        conflict_limit: options.conflict_limit,
        blast: options.blast.clone(),
    };
    let mut r = induct_system(&miter, &opts);
    diags.append(&mut r.diags);
    let outcome = match r.outcome {
        InductOutcome::Proved { k } => EquivOutcome::Equivalent(EquivProof::Induction { k }),
        InductOutcome::Failed {
            frame,
            properties,
            trace,
        } => EquivOutcome::Different {
            frame,
            properties,
            trace,
        },
        InductOutcome::Unknown { .. } => EquivOutcome::Unknown {
            depth: Some(options.depth),
        },
    };
    EquivReport {
        outcome,
        diags,
        sweep: None,
    }
}

/// Decides a combinational miter with the engine `options` asks for.
fn combinational(
    miter: &Miter<'_>,
    options: &EquivOptions,
) -> (EquivOutcome, Diagnostics, Option<SweepStats>) {
    #[cfg(feature = "synth")]
    if let EquivEngine::Sweep(sweep) = &options.engine {
        let quick = options
            .conflict_limit
            .map_or(sweep.quick_conflicts, |l| l.min(sweep.quick_conflicts));
        if quick > 0 {
            // The solver is deterministic and a conflict limit only stops
            // it, so a miter decided here gets exactly the verdict and the
            // counter-example the monolithic engine would give it.
            let (outcome, diags) = monolithic(miter, options, Some(quick));
            if !matches!(outcome, EquivOutcome::Unknown { .. }) {
                return (outcome, diags, None);
            }
        }
        let (outcome, diags, stats) = swept(miter, options, sweep);
        return (outcome, diags, Some(stats));
    }
    let (outcome, diags) = monolithic(miter, options, options.conflict_limit);
    (outcome, diags, None)
}

/// The whole miter as one SAT call: BMC at depth 0.
fn monolithic(
    miter: &Miter<'_>,
    options: &EquivOptions,
    conflict_limit: Option<u64>,
) -> (EquivOutcome, Diagnostics) {
    let opts = BmcOptions {
        depth: 0,
        init: InitMode::Free,
        conflict_limit,
        blast: options.blast.clone(),
    };
    let r = bmc_system(miter, &opts);
    let outcome = match r.outcome {
        BmcOutcome::Safe { .. } => EquivOutcome::Equivalent(EquivProof::Combinational),
        BmcOutcome::Failed {
            frame,
            properties,
            trace,
        } => EquivOutcome::Different {
            frame,
            properties,
            trace,
        },
        BmcOutcome::Unknown { .. } => EquivOutcome::Unknown { depth: None },
    };
    (outcome, r.diags)
}

/// The miter decided by SAT sweeping. A distinguishing input the sweep
/// finds is replayed on the miter's own formula, and only a replay that
/// really shows an output differing is reported, with the trace read
/// from that replay.
#[cfg(feature = "synth")]
fn swept(
    miter: &Miter<'_>,
    options: &EquivOptions,
    sweep: &SweepOptions,
) -> (EquivOutcome, Diagnostics, SweepStats) {
    use super::sweep::{SweepOutcome, sweep_cnf};
    use super::unroll::Unrolling;

    let mut diags = Diagnostics::new();
    let mut unrolling = Unrolling::new(miter, InitMode::Free);
    let bad = unrolling.bad(0);
    let result = sweep_cnf(unrolling.cnf(), &[bad], sweep, options.conflict_limit);
    let outcome = match result.outcome {
        SweepOutcome::Unsat => {
            let has_assumes = !unrolling.frames()[0].assumes.is_empty();
            if has_assumes && unrolling.solve(&[]) == SolveResult::Unsat {
                diags.push(
                    Diagnostic::warning(format!(
                        "the assumptions of `{}` cannot all hold for 1 frames: every assert is vacuously true",
                        miter.name()
                    ))
                    .with_code("F0016"),
                );
            }
            EquivOutcome::Equivalent(EquivProof::Combinational)
        }
        SweepOutcome::Sat(assignment) => {
            let mut assumptions = vec![bad];
            assumptions.extend(assignment.iter().map(|&(v, value)| Lit::new(v, !value)));
            let replayed = unrolling.solve(&assumptions) == SolveResult::Sat;
            debug_assert!(replayed, "the sweep's counter-example does not replay");
            if replayed {
                let solver = unrolling.solver();
                let properties = unrolling.frames()[0]
                    .asserts
                    .iter()
                    .filter(|p| solver.value(p.lit.var()) == Some(p.lit.is_neg()))
                    .map(|p| p.name.clone())
                    .collect();
                EquivOutcome::Different {
                    frame: 0,
                    properties,
                    trace: unrolling.trace(1),
                }
            } else {
                // The sweep's model does not violate the miter: a bug in
                // the sweep, and never a reason to report a difference.
                let (outcome, mut d) = monolithic(miter, options, options.conflict_limit);
                diags.append(&mut d);
                outcome
            }
        }
        SweepOutcome::Unknown => {
            diags.push(
                Diagnostic::warning(format!(
                    "equivalence check of `{}` gave up: conflict limit reached after sweeping",
                    miter.name()
                ))
                .with_code("F0019"),
            );
            EquivOutcome::Unknown { depth: None }
        }
    };
    (outcome, diags, result.stats)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::builder::ModuleBuilder;
    use crate::ir::{CellKind, Module, Name, Reset, Type};
    use crate::logic::Logic;
    use crate::source::{SourceMap, Span};

    fn span() -> Span {
        let mut map = SourceMap::new();
        let id = map.add("t", "").unwrap();
        Span::new(id, 0, 0)
    }

    /// A 4-bit adder: `y = a + b`, either as one `add` or bit by bit.
    fn adder(name: &str, ripple: bool, bug: bool) -> Module {
        let mut b = ModuleBuilder::new(name, span());
        let a = b.input("a", Type::bits(4));
        let bn = b.input("b", Type::bits(4));
        let y = b.output("y", Type::bits(4));
        let (av, bv) = (b.net(a), b.net(bn));
        if !ripple {
            let s = b.add(av, bv);
            b.assign(y, s);
        } else {
            let mut carry = b.const_bit(false);
            let mut bits = Vec::new();
            for i in 0..4 {
                let ai = b.slice(av, i, i);
                let bi = b.slice(bv, i, i);
                let x = b.xor(ai, bi);
                let s = b.xor(x, carry);
                let c1 = b.and(ai, bi);
                let c2 = b.and(x, carry);
                let c = if bug && i == 2 { c1 } else { b.or(c1, c2) };
                bits.push(s);
                carry = c;
            }
            bits.reverse();
            let cat = b.concat(bits);
            b.assign(y, cat);
        }
        b.finish()
    }

    fn design(mods: Vec<Module>) -> (Design, Vec<ModuleId>) {
        let mut d = Design::new();
        let ids = mods.into_iter().map(|m| d.add_module(m)).collect();
        (d, ids)
    }

    #[test]
    fn combinational_equivalence() {
        let (d, ids) = design(vec![adder("a1", false, false), adder("a2", true, false)]);
        let r = check_equivalent(&d, ids[0], ids[1], &EquivOptions::default());
        assert_eq!(
            r.outcome,
            EquivOutcome::Equivalent(EquivProof::Combinational)
        );
        let (d, ids) = design(vec![adder("a1", false, false), adder("a3", true, true)]);
        let r = check_equivalent(&d, ids[0], ids[1], &EquivOptions::default());
        let EquivOutcome::Different {
            frame,
            properties,
            trace,
        } = r.outcome
        else {
            panic!("{:?}", r.outcome);
        };
        assert_eq!(frame, 0);
        assert_eq!(properties, ["y"]);
        let f = &trace.frames[0];
        let a = f.inputs[0].1.to_u64().unwrap();
        let b = f.inputs[1].1.to_u64().unwrap();
        assert_eq!(f.outputs[0].0, "a1.y");
        assert_eq!(f.outputs[0].1.to_u64(), Some((a + b) & 15));
        assert_ne!(f.outputs[1].1.to_u64(), Some((a + b) & 15));
    }

    #[test]
    fn port_mismatch_is_an_error() {
        let mut b = ModuleBuilder::new("other", span());
        let a = b.input("a", Type::bits(4));
        let y = b.output("y", Type::bits(5));
        let av = b.net(a);
        let e = b.zext(av, 5);
        b.assign(y, e);
        let (d, ids) = design(vec![adder("a1", false, false), b.finish()]);
        let r = check_equivalent(&d, ids[0], ids[1], &EquivOptions::default());
        assert_eq!(r.outcome, EquivOutcome::Unknown { depth: None });
        let codes: Vec<_> = r.diags.iter().filter_map(|d| d.code).collect();
        assert_eq!(codes, ["F0017", "F0017"]);
    }

    /// A counter with enable; `variant` picks the implementation and
    /// `reset` whether the flop has a reset value.
    fn counter(name: &str, variant: u8, reset: bool) -> Module {
        let mut b = ModuleBuilder::new(name, span());
        let clk = b.input("clk", Type::bit());
        let en = b.input("en", Type::bit());
        let q = b.output("q", Type::bits(4));
        let (qv, env, clkv) = (b.net(q), b.net(en), b.net(clk));
        let d = match variant {
            0 => {
                let one = b.const_u64(4, 1);
                let inc = b.add(qv, one);
                b.mux(env, inc, qv)
            }
            1 => {
                let e4 = b.zext(env, 4);
                b.add(qv, e4)
            }
            _ => {
                // Buggy: counts by two once q is 8 or more.
                let one = b.const_u64(4, 1);
                let two = b.const_u64(4, 2);
                let eight = b.const_u64(4, 8);
                let big = b.ge(qv, eight);
                let step = b.mux(big, two, one);
                let inc = b.add(qv, step);
                b.mux(env, inc, qv)
            }
        };
        let f = b.const_bit(false);
        let inputs = if reset {
            vec![
                (Name::new("clk"), clkv),
                (Name::new("d"), d),
                (Name::new("rst"), f),
            ]
        } else {
            vec![(Name::new("clk"), clkv), (Name::new("d"), d)]
        };
        b.cell(
            "ff",
            CellKind::Dff {
                clk_pos: true,
                has_enable: false,
                reset: reset.then(|| Reset {
                    asynchronous: false,
                    active_high: true,
                    value: Logic::zero(4),
                }),
            },
            inputs,
            vec![(Name::new("q"), q)],
        );
        b.finish()
    }

    #[test]
    fn sequential_equivalence() {
        let (d, ids) = design(vec![counter("c1", 0, true), counter("c2", 1, true)]);
        let r = check_equivalent(&d, ids[0], ids[1], &EquivOptions::default());
        // Equal states imply equal next states: 1-inductive.
        assert_eq!(
            r.outcome,
            EquivOutcome::Equivalent(EquivProof::Induction { k: 1 }),
            "{:?}",
            r.diags
        );
        // Without state matching the outputs alone are still inductive
        // here (q is the output).
        let opts = EquivOptions {
            match_state_by_name: false,
            ..EquivOptions::default()
        };
        let r = check_equivalent(&d, ids[0], ids[1], &opts);
        assert!(matches!(
            r.outcome,
            EquivOutcome::Equivalent(EquivProof::Induction { .. })
        ));

        let (d, ids) = design(vec![counter("c1", 0, true), counter("c3", 2, true)]);
        let r = check_equivalent(&d, ids[0], ids[1], &EquivOptions::default());
        let EquivOutcome::Different {
            frame,
            properties,
            trace,
        } = r.outcome
        else {
            panic!("{:?}", r.outcome);
        };
        // q reaches 8 after eight enabled frames; the next step differs.
        assert_eq!(frame, 9);
        assert!(properties.contains(&"q".to_string()));
        assert_eq!(trace.len(), 10);
        assert_eq!(trace.frames[9].outputs[0].1.to_u64(), Some(9));
        assert_eq!(trace.frames[9].outputs[1].1.to_u64(), Some(10));
    }

    /// One selected bit of a register with constant next state.
    fn partial(name: &str, net: &str, init: &str, data: &str, bit: u32) -> Module {
        let mut b = ModuleBuilder::new(name, span());
        let init = Logic::parse_verilog(init).unwrap();
        let clk = b.input("clk", Type::bit());
        let q = b.add_net(net, Type::bits(init.width()));
        b.net_attr(q, "init", init);
        let y = b.output("y", Type::bit());
        let qv = b.net(q);
        let out = b.slice(qv, bit, bit);
        b.assign(y, out);
        let clk = b.net(clk);
        let data = b.constant(Logic::parse_verilog(data).unwrap());
        b.cell(
            "ff",
            CellKind::Dff {
                clk_pos: true,
                has_enable: false,
                reset: None,
            },
            vec![("clk".into(), clk), ("d".into(), data)],
            vec![("q".into(), q)],
        );
        b.finish()
    }

    fn compare(a: Module, b: Module, opts: &EquivOptions) -> EquivOutcome {
        let (design, ids) = design(vec![a, b]);
        let report = check_equivalent(&design, ids[0], ids[1], opts);
        assert!(!report.diags.has_errors(), "{:?}", report.diags);
        report.outcome
    }

    #[test]
    fn a_shared_initial_x_is_optional_and_only_applies_at_reset() {
        // Both outputs expose the known high bit. The independent low
        // bits can still violate the extra state equality at frame 0.
        let check = |options: &EquivOptions| {
            compare(
                partial("a", "q", "2'b1x", "2'b00", 1),
                partial("b", "q", "2'b1x", "2'b00", 1),
                options,
            )
        };
        let mut opts = EquivOptions::default();
        assert!(
            matches!(check(&opts), EquivOutcome::Different { frame: 0, properties, .. } if properties == ["state q"])
        );
        opts.couple_initial_x = true;
        assert_eq!(
            check(&opts),
            EquivOutcome::Equivalent(EquivProof::Induction { k: 1 })
        );
        for init in [InitMode::Zero, InitMode::Free] {
            opts.init = init;
            assert!(matches!(
                check(&opts),
                EquivOutcome::Different { frame: 0, .. }
            ));
        }
    }

    #[test]
    fn sharing_does_not_hide_different_initial_bits_or_outputs() {
        let opts = EquivOptions {
            couple_initial_x: true,
            ..EquivOptions::default()
        };
        for (left, right, bit_a, bit_b) in [
            ("2'b1x", "2'b0x", 1, 1), // known mismatch
            ("2'b1x", "2'b11", 0, 0), // only one side is X
            ("2'b10", "2'b1x", 0, 0),
            ("2'b1z", "2'b1z", 0, 0), // high impedance
            ("2'bxx", "2'bxx", 0, 1), // different output wiring
        ] {
            let result = compare(
                partial("a", "q", left, "2'b00", bit_a),
                partial("b", "q", right, "2'b00", bit_b),
                &opts,
            );
            assert!(
                matches!(&result, EquivOutcome::Different { frame: 0, properties, .. } if properties.iter().any(|p| p == "y")),
                "{left}, {right}: {result:?}"
            );
        }
    }

    #[test]
    fn coupling_requires_exact_matched_registers() {
        let mut opts = EquivOptions {
            couple_initial_x: true,
            ..EquivOptions::default()
        };
        let check = |rhs: Module, opts: &EquivOptions| {
            compare(partial("a", "q", "2'b1x", "2'b00", 0), rhs, opts)
        };
        for rhs in [
            partial("b", "r", "2'b1x", "2'b00", 0),
            partial("b", "q", "1'bx", "1'b0", 0),
            partial("b", "q$0", "1'bx", "1'b0", 0),
        ] {
            assert!(matches!(
                check(rhs, &opts),
                EquivOutcome::Different { frame: 0, .. }
            ));
        }
        opts.match_state_by_name = false;
        assert!(matches!(
            check(partial("b", "q", "2'b1x", "2'b00", 0), &opts),
            EquivOutcome::Different { frame: 0, .. }
        ));
    }

    #[test]
    fn the_inductive_step_and_later_x_values_stay_free() {
        // With a depth-zero bounded check only induction can see the
        // first step. Sharing free state there could yield a k=0 proof.
        let opts = EquivOptions {
            couple_initial_x: true,
            depth: 0,
            ..EquivOptions::default()
        };
        for (left, right) in [("1'b0", "1'b1"), ("1'bx", "1'bx")] {
            let result = compare(
                partial("a", "q", "1'bx", left, 0),
                partial("b", "q", "1'bx", right, 0),
                &opts,
            );
            assert!(
                matches!(&result, EquivOutcome::Different { frame: 1, .. }),
                "{result:?}"
            );
        }
    }

    #[test]
    fn missing_reset_values_are_reported() {
        let (d, ids) = design(vec![counter("c1", 0, true), counter("c2", 1, false)]);
        let r = check_equivalent(&d, ids[0], ids[1], &EquivOptions::default());
        assert_eq!(r.outcome, EquivOutcome::Unknown { depth: None });
        assert!(r.diags.iter().any(|d| d.code == Some("F0018")));
        // From a zero initial state the check goes through.
        let opts = EquivOptions {
            init: InitMode::Zero,
            ..EquivOptions::default()
        };
        let r = check_equivalent(&d, ids[0], ids[1], &opts);
        assert!(
            matches!(r.outcome, EquivOutcome::Equivalent(_)),
            "{:?}",
            r.outcome
        );
        // From free initial states the counters can start apart.
        let opts = EquivOptions {
            init: InitMode::Free,
            ..EquivOptions::default()
        };
        let r = check_equivalent(&d, ids[0], ids[1], &opts);
        assert!(
            matches!(r.outcome, EquivOutcome::Different { frame: 0, .. }),
            "{:?}",
            r.outcome
        );
    }
}
