//! The scheduler: event regions, the time wheel and signal propagation.
//!
//! One time slot is processed by [`Simulator::run_slot`], which loops over
//! the regions of IEEE 1364-2005 §11.4 until nothing is left:
//!
//! ```text
//! loop {
//!     if active is not empty   { pop one event, execute it; continue }
//!     if inactive is not empty { move all to active; continue }
//!     if nba is not empty      { apply every update in order; continue }
//!     break
//! }
//! run the monitor region ($strobe, $monitor)
//! ```
//!
//! Events in the active region are process activations, driver and cell
//! evaluations and delayed blocking updates. Executing one may change
//! signals; [`Simulator::write_signal`] compares old and new values and,
//! on a change, records the VCD sample, runs `on_change` callbacks, and
//! schedules the signal's fanout: drivers and combinational cells on any
//! change, sequential cells and processes on the matching edge (§9.7.1),
//! and processes blocked in a `wait` whose edge list mentions the signal.
//!
//! Each pass through active/inactive/NBA is one delta cycle in VHDL terms
//! (IEEE 1076-2008 §14.7.5): non-blocking updates become visible together,
//! processes sensitive to them resume in the next pass, and the slot is
//! over when a pass adds nothing. Future work lives in a `BTreeMap` from
//! time to events ([`Timed`]); [`Simulator::advance_to`] moves the clock
//! and unpacks that time's entries into their regions.
//!
//! A slot that processes more than `SimOptions::max_slot_events` events
//! is a zero-delay oscillation and ends the run with an error.

use crate::diag::Diagnostic;
use crate::ir::{CellKind, Lvalue, Polarity};
use crate::logic::{Bit, Logic};

use super::elab::{
    CellRef, Consumer, DriverId, DriverSource, InstId, MemId, ProcId, SigId, Target,
};
use super::eval::{bits_binary, index_value};
use super::process::ProcStatus;
use super::value::{Store, Value, merge_unknown, replace_bits};
use super::{Simulator, Status};

/// An entry of the active or inactive region.
#[derive(Clone, Debug)]
pub(crate) enum Event {
    /// Run or resume a process.
    Proc(ProcId),
    /// Re-evaluate a driver.
    Driver(DriverId),
    /// Apply a driver value that was delayed.
    DriverApply(DriverId, Logic, Vec<Store>),
    /// Trigger a sequential cell.
    Cell(CellRef),
}

/// An entry of the time wheel.
#[derive(Clone, Debug)]
pub(crate) enum Timed {
    /// Resume a delayed process, if it still sleeps from the suspension
    /// whose `wait_gen` this is.
    Wake(ProcId, u32),
    /// A non-blocking assignment whose delay elapsed.
    Nba(Vec<Store>, Logic),
    /// A driver update whose delay elapsed.
    Driver(DriverId, Logic, Vec<Store>),
}

/// The LSB of a value, `X` for an empty vector.
pub(crate) fn bit0(l: &Logic) -> Bit {
    l.get(0).unwrap_or(Bit::X)
}

/// True for a positive edge between two samples: `0→1`, `x/z→1`, `0→x/z`.
pub(crate) fn is_posedge(old: Bit, new: Bit) -> bool {
    (old != Bit::One && new == Bit::One) || (old == Bit::Zero && !new.is_known())
}

/// True for a negative edge: `1→0`, `x/z→0`, `1→x/z`.
pub(crate) fn is_negedge(old: Bit, new: Bit) -> bool {
    (old != Bit::Zero && new == Bit::Zero) || (old == Bit::One && !new.is_known())
}

/// Mask of the table entries whose index has address bit `j` set, within
/// one 64-bit word of a truth table. Only the six low address bits vary
/// inside a word; above that a whole word is in or out.
const ADDRESS_BIT: [u64; 6] = [
    0xAAAA_AAAA_AAAA_AAAA,
    0xCCCC_CCCC_CCCC_CCCC,
    0xF0F0_F0F0_F0F0_F0F0,
    0xFF00_FF00_FF00_FF00,
    0xFFFF_0000_FFFF_0000,
    0xFFFF_FFFF_0000_0000,
];

/// A lookup table's output for an address that may have unknown bits.
///
/// `init` bit `i` is the output for address `i`, and an address outside the
/// table reads as `x` — so a fully known address is one bit of `init` and
/// nothing here is needed. The interesting case is an address with `x` or
/// `z` bits, and the rule this implements is:
///
/// > the output is the value every input assignment consistent with the
/// > unknown bits produces, and `x` when two such assignments disagree.
///
/// A lookup table is not one of the gate-level primitives IEEE 1364-2005
/// §7 tabulates, so there is no table to copy; this is the generalisation
/// of the ones there. Applying it to `and` reproduces §7.2's table
/// (`0 & x` is `0`, `1 & x` is `x`), to `or` the same (`1 | x` is `1`), to
/// `xor` all-`x`, and to a two-to-one multiplexer the merge of §5.1.13's
/// conditional operator — a cell's output is unknown exactly when the
/// unknown inputs can change it, never merely because they exist. So the
/// rule is not an extension of the standard but what the standard already
/// does for every primitive it defines.
///
/// It is computed by restriction rather than by search: the known address
/// bits select a sub-cube of the table as a word mask, and the surviving
/// entries are known to agree when they are all ones or all zeros. That is
/// `k` word operations and no allocation, for any `k`.
///
/// Every bail-out below yields `x`, which is what an unknown address used
/// to yield unconditionally, so no path here is more optimistic than the
/// shape of the table allows.
pub(crate) fn lut_output(init: &Logic, a: &Logic) -> Logic {
    let entries = init.width();
    // 2^k entries is what `CellKind::Lut` promises; anything else is a
    // malformed cell whose sub-cubes are not word masks.
    if entries == 0 || !entries.is_power_of_two() {
        return Logic::x(1);
    }
    let k = entries.trailing_zeros();
    // An address bit above the table's own index width can only take the
    // read out of range, which reads as `x`; unknown there means it might.
    if (k..a.width()).any(|j| a.bit(j) != Bit::Zero) {
        return Logic::x(1);
    }
    // The six low address bits choose within a word: AND in one mask per
    // known bit and leave the unknown ones free.
    let mut low = u64::MAX;
    for j in 0..k.min(6) {
        match a.get(j).unwrap_or(Bit::Zero) {
            Bit::One => low &= ADDRESS_BIT[j as usize],
            Bit::Zero => low &= !ADDRESS_BIT[j as usize],
            _ => {}
        }
    }
    let (value, unknown) = (init.value_words(), init.unknown_words());
    let words = value.len();
    let mut ones = false;
    let mut zeros = false;
    for (w, (&v, &u)) in value.iter().zip(unknown).enumerate() {
        // A known address bit at or above six picks whole words.
        let selected = (6..k).all(|j| match a.get(j).unwrap_or(Bit::Zero) {
            Bit::One => (w >> (j - 6)) & 1 == 1,
            Bit::Zero => (w >> (j - 6)) & 1 == 0,
            _ => true,
        });
        if !selected {
            continue;
        }
        let mut m = low;
        if w + 1 == words && !entries.is_multiple_of(64) {
            m &= (1u64 << (entries % 64)) - 1;
        }
        if m == 0 {
            continue;
        }
        // An `x` in the table itself, at an entry that survives.
        if u & m != 0 {
            return Logic::x(1);
        }
        ones |= v & m != 0;
        zeros |= !v & m != 0;
        if ones && zeros {
            return Logic::x(1);
        }
    }
    match (ones, zeros) {
        (true, false) => Logic::from_bool(true),
        (false, true) => Logic::from_bool(false),
        // No entry survived, which a non-empty sub-cube cannot do.
        _ => Logic::x(1),
    }
}

/// Whether a change from `old` to `new` satisfies `polarity`.
pub(crate) fn edge_matches(polarity: Polarity, old: &Logic, new: &Logic) -> bool {
    match polarity {
        Polarity::Any => true,
        Polarity::Pos => is_posedge(bit0(old), bit0(new)),
        Polarity::Neg => is_negedge(bit0(old), bit0(new)),
    }
}

impl<'d> Simulator<'d> {
    /// True when the current time slot has unprocessed events.
    pub(crate) fn has_current_events(&self) -> bool {
        !self.active.is_empty() || !self.inactive.is_empty() || !self.nba.is_empty()
    }

    /// The time of the earliest pending timed event.
    pub(crate) fn next_time(&self) -> Option<u64> {
        self.timed.keys().next().copied()
    }

    /// Moves the clock to `t` and unpacks the events scheduled there.
    pub(crate) fn advance_to(&mut self, t: u64) {
        self.vhdl_end_delta();
        self.now = t;
        let Some(list) = self.timed.remove(&t) else {
            return;
        };
        for ev in list {
            match ev {
                Timed::Wake(pid, generation) => {
                    // A process `disable`d or ended while it slept has
                    // nothing to wake for.
                    let p = &mut self.procs[pid.idx()];
                    if p.status == ProcStatus::Delayed && p.wait_gen == generation {
                        p.status = ProcStatus::Queued;
                        self.active.push_back(Event::Proc(pid));
                    }
                }
                Timed::Nba(stores, value) => {
                    if !self.inertial_nba_cancelled(&stores, &value) {
                        self.nba.push((stores, value));
                    }
                }
                Timed::Driver(d, value, stores) if self.inertial_driver_cancelled(d, &value) => {
                    let _ = stores;
                }
                Timed::Driver(d, value, stores) => {
                    self.active.push_back(Event::DriverApply(d, value, stores));
                }
            }
        }
    }

    /// Schedules a timed event `ticks` from now.
    pub(crate) fn schedule_after(&mut self, ticks: u64, ev: Timed) {
        let t = self.now.saturating_add(ticks);
        self.timed.entry(t).or_default().push(ev);
    }

    /// Runs the current time slot to quiescence, then the concurrent
    /// assertions and the monitor region.
    pub(crate) fn run_slot(&mut self) {
        self.sample_assertions();
        let mut count = 0u64;
        loop {
            if self.status != Status::Running {
                return;
            }
            if let Some(ev) = self.active.pop_front() {
                count += 1;
                if count > self.options.max_slot_events {
                    self.messages.push(
                        Diagnostic::error(format!(
                            "time slot at {} did not settle after {} events; zero-delay loop?",
                            self.now, self.options.max_slot_events
                        ))
                        .with_note("a combinational feedback loop or a delta-cycle oscillation"),
                    );
                    self.status = Status::Finished;
                    return;
                }
                self.dispatch(ev);
                continue;
            }
            if !self.inactive.is_empty() {
                let moved: Vec<Event> = self.inactive.drain(..).collect();
                self.active.extend(moved);
                continue;
            }
            if !self.nba.is_empty() {
                self.vhdl_end_delta();
                let mut items = std::mem::take(&mut self.nba);
                for (stores, value) in items.drain(..) {
                    self.apply_stores(&stores, &value);
                    self.recycle_stores(stores);
                }
                // The queue keeps its capacity for the next delta cycle.
                if self.nba.is_empty() {
                    self.nba = items;
                }
                continue;
            }
            break;
        }
        self.run_assertions();
        self.monitor_region();
    }

    /// Executes one active-region event.
    fn dispatch(&mut self, ev: Event) {
        match ev {
            Event::Proc(pid) => self.run_process(pid),
            Event::Driver(d) => {
                self.drivers[d.idx()].scheduled = false;
                self.eval_driver(d);
            }
            Event::DriverApply(d, value, stores) => self.apply_driver(d, value, stores),
            Event::Cell(c) => {
                self.cells[c.idx()].scheduled = false;
                self.trigger_cell(c);
            }
        }
    }

    /// Queues a consumer in the active region unless it already is.
    pub(crate) fn schedule_consumer(&mut self, consumer: Consumer) {
        match consumer {
            Consumer::Driver(d) => {
                let dr = &mut self.drivers[d.idx()];
                if !dr.scheduled {
                    dr.scheduled = true;
                    self.active.push_back(Event::Driver(d));
                }
            }
            Consumer::Cell(c) => {
                let cell = &mut self.cells[c.idx()];
                if !cell.scheduled {
                    cell.scheduled = true;
                    self.active.push_back(Event::Cell(c));
                }
            }
            Consumer::Proc(p) => {
                let proc_ = &mut self.procs[p.idx()];
                if proc_.status == ProcStatus::Idle {
                    proc_.status = ProcStatus::Queued;
                    self.active.push_back(Event::Proc(p));
                }
            }
        }
    }

    /// Wakes a waiting process.
    pub(crate) fn wake(&mut self, pid: ProcId) {
        let p = &mut self.procs[pid.idx()];
        p.wait_gen = p.wait_gen.wrapping_add(1);
        p.status = ProcStatus::Queued;
        self.active.push_back(Event::Proc(pid));
    }

    /// Sets a signal's resolved value (a procedural write or a driver
    /// resolution result) and propagates the change.
    pub(crate) fn write_signal(&mut self, sig: SigId, value: Logic) {
        let s = &mut self.signals[sig.idx()];
        let width = s.value.width();
        let value = if value.width() == width || s.ty == crate::ir::Type::String {
            value
        } else {
            value.resize(width)
        };
        let value = value.with_signed(s.value.is_signed());
        let value = if s.two_state {
            value.two_state()
        } else if let Some(mask) = &s.two_state_bits {
            value.two_state_where(mask)
        } else {
            value
        };
        if s.value == value {
            return;
        }
        let old = std::mem::replace(&mut s.value, value.clone());
        if let Some(forced) = &s.forced {
            // The bits not forced follow what is written.
            let Some(mask) = &s.force_mask else {
                return;
            };
            let seen = super::value::merge_masked(&value, forced, mask);
            if seen == *forced {
                return;
            }
            let before = s.forced.replace(seen.clone());
            if let Some(before) = before {
                self.propagate(sig, &before, &seen);
            }
            return;
        }
        self.propagate(sig, &old, &value);
    }

    /// Notifies everything that depends on `sig` of a change.
    pub(crate) fn propagate(&mut self, sig: SigId, old: &Logic, new: &Logic) {
        if self.vhdl_has_shadows() {
            self.vhdl_note_change(sig, old);
        }
        if self.coverage.is_some() {
            self.cover_toggle(sig, old, new);
        }
        if !self.assert_clocks.is_empty() {
            self.note_assertion_edge(sig, old, new);
        }
        if !self.breaks.is_empty() {
            self.check_breakpoints(sig, new);
        }
        if let Some(vcd) = &mut self.vcd {
            vcd.change(
                self.now,
                sig,
                new,
                self.signals[sig.idx()].ty == crate::ir::Type::Real,
            );
        }
        let cbs = self.sig_callbacks[sig.idx()].clone();
        for i in cbs {
            (self.callbacks[i])(self.now, new);
        }
        for i in 0..self.sig_fanout[sig.idx()].len() {
            let f = self.sig_fanout[sig.idx()][i];
            if edge_matches(f.polarity, old, new) {
                self.schedule_consumer(f.consumer);
            }
        }
        if self.sig_waiters[sig.idx()].is_empty() {
            return;
        }
        let waiters = std::mem::take(&mut self.sig_waiters[sig.idx()]);
        let mut keep = Vec::new();
        let mut woken = Vec::new();
        for (pid, generation) in waiters {
            let p = &self.procs[pid.idx()];
            if p.wait_gen != generation || !p.status.is_waiting() {
                continue;
            }
            if p.wait_matches(sig, old, new) {
                woken.push(pid);
            } else {
                keep.push((pid, generation));
            }
        }
        // In the order the processes are written, not the order they began
        // to wait: xsim wakes `wait (flag)`, begun at 10 ns, before
        // `@(posedge flag)`, begun at 5 ns and written after it
        // (`v/v_event_b.v`). IEEE 1364-2005 §11.4.2 leaves the order to the
        // simulator.
        woken.sort_unstable();
        for pid in woken {
            self.wake(pid);
        }
        self.sig_waiters[sig.idx()].extend(keep);
    }

    /// Records the breakpoints a change on `sig` fires.
    fn check_breakpoints(&mut self, sig: SigId, new: &Logic) {
        for b in &self.breaks {
            if b.sig != sig {
                continue;
            }
            let hit = match &b.value {
                Some(want) => want.clone().as_unsigned() == new.clone().as_unsigned(),
                None => true,
            };
            if hit && !self.break_hits.contains(&b.id) {
                self.break_hits.push(b.id);
            }
        }
    }

    /// Writes one memory element and schedules the memory's readers.
    pub(crate) fn write_mem(&mut self, mem: MemId, addr: u64, value: &Logic) -> bool {
        let m = &mut self.memories[mem.idx()];
        let Ok(i) = usize::try_from(addr) else {
            return false;
        };
        if i >= m.data.len() {
            return false;
        }
        let value = if m.strings {
            value.clone()
        } else if m.two_state {
            value
                .resize(m.elem_width)
                .with_signed(m.data[i].is_signed())
                .two_state()
        } else if let Some(mask) = &m.two_state_bits {
            value
                .resize(m.elem_width)
                .with_signed(m.data[i].is_signed())
                .two_state_where(mask)
        } else {
            value
                .resize(m.elem_width)
                .with_signed(m.data[i].is_signed())
        };
        if m.data[i] == value {
            return true;
        }
        m.data[i] = value;
        let consumers = m.fanout.clone();
        for c in consumers {
            self.schedule_consumer(c);
        }
        true
    }

    /// Writes bits of memory element `addr`: bit `k` of `value` to bit
    /// `lo + k`, what falls outside the element nowhere, the other bits
    /// kept. Returns false when the address is out of range.
    pub(crate) fn write_mem_part(&mut self, mem: MemId, addr: u64, lo: i64, value: &Logic) -> bool {
        let m = &self.memories[mem.idx()];
        let Some(current) = usize::try_from(addr).ok().and_then(|i| m.data.get(i)) else {
            return false;
        };
        let mut word = current.clone();
        for k in 0..value.width() {
            let at = lo.saturating_add(i64::from(k));
            if let Ok(at) = u32::try_from(at)
                && at < word.width()
            {
                word.set_bit(at, value.bit(k));
            }
        }
        self.write_mem(mem, addr, &word)
    }

    /// The width of one store.
    fn store_width(&self, store: &Store) -> u32 {
        match store {
            Store::Sig { width, .. } | Store::Skip { width } => *width,
            Store::Mem { mem, .. } => self.memories[mem.idx()].elem_width,
            Store::MemPart { width, .. } => *width,
        }
    }

    /// The bits to store for `value` into `target`: a real written to a
    /// `real` net keeps its IEEE 754 encoding, everything else converts
    /// through [`Value::to_logic`].
    pub(crate) fn logic_for_target(&self, target: &Target, value: Value) -> Logic {
        if let (Value::Real(r), Target::Sig { sig, .. }) = (&value, target)
            && self.signals[sig.idx()].ty == crate::ir::Type::Real
        {
            return Logic::from_u64(r.to_bits(), 64);
        }
        // An element of an array of reals keeps the encoding too.
        if let Target::Mem { mem, .. } = target
            && self.memories[mem.idx()].real
        {
            return Logic::from_u64(value.to_real().to_bits(), 64);
        }
        value.into_logic()
    }

    /// Evaluates the dynamic parts of a target into concrete stores.
    pub(crate) fn resolve_target(&mut self, inst: InstId, target: &Target) -> Vec<Store> {
        let mut out = self.store_pool.pop().unwrap_or_default();
        self.resolve_into(inst, target, &mut out);
        out
    }

    /// Hands an assignment's store list back to be used again.
    pub(crate) fn recycle_stores(&mut self, mut stores: Vec<Store>) {
        // Enough for every assignment of a delta cycle of a large design;
        // past that, a list is simply freed.
        const KEEP: usize = 4096;
        if self.store_pool.len() < KEEP {
            stores.clear();
            self.store_pool.push(stores);
        }
    }

    fn resolve_into(&mut self, inst: InstId, target: &Target, out: &mut Vec<Store>) {
        match target {
            Target::Sig { sig, lo, width } => out.push(Store::Sig {
                sig: *sig,
                lo: *lo,
                width: *width,
            }),
            Target::Index {
                sig,
                index,
                elem,
                count,
            } => {
                let i = self.eval_logic(inst, *index);
                match index_value(&i) {
                    Some(i) if i >= 0 && u64::try_from(i).is_ok_and(|i| i < *count) => {
                        let lo = u32::try_from(i).unwrap_or(u32::MAX).saturating_mul(*elem);
                        out.push(Store::Sig {
                            sig: *sig,
                            lo,
                            width: *elem,
                        });
                    }
                    _ => out.push(Store::Skip { width: *elem }),
                }
            }
            Target::Mem { mem, addr } => {
                let a = self.eval_logic(inst, *addr);
                let size = self.memories[mem.idx()].data.len();
                match a.to_u64() {
                    Some(a) if usize::try_from(a).is_ok_and(|a| a < size) => {
                        out.push(Store::Mem { mem: *mem, addr: a });
                    }
                    _ => out.push(Store::Skip {
                        width: self.memories[mem.idx()].elem_width,
                    }),
                }
            }
            Target::MemPart {
                mem,
                addr,
                offset,
                width,
            } => {
                let a = self.eval_logic(inst, *addr);
                let lo = index_value(&self.eval_logic(inst, *offset));
                let size = self.memories[mem.idx()].data.len();
                match (a.to_u64(), lo) {
                    (Some(a), Some(lo)) if usize::try_from(a).is_ok_and(|a| a < size) => {
                        out.push(Store::MemPart {
                            mem: *mem,
                            addr: a,
                            lo,
                            width: *width,
                        });
                    }
                    _ => out.push(Store::Skip { width: *width }),
                }
            }
            Target::Concat(parts) => {
                for p in parts {
                    self.resolve_into(inst, p, out);
                }
            }
        }
    }

    /// Splits `value` over `stores` (most significant first), returning the
    /// part for each store.
    fn split_value(&self, stores: &[Store], value: &Logic) -> Vec<Logic> {
        let total: u32 = stores
            .iter()
            .fold(0u32, |acc, s| acc.saturating_add(self.store_width(s)));
        let value = if value.width() == total {
            value.clone()
        } else {
            value.resize(total)
        };
        let mut offset = total;
        let mut parts = Vec::with_capacity(stores.len());
        for s in stores {
            let w = self.store_width(s);
            offset -= w;
            parts.push(if w == 0 {
                Logic::zero(0)
            } else {
                value.slice(offset + w - 1, offset)
            });
        }
        parts
    }

    /// Writes `value` into `stores` with no event: what an initialiser
    /// does before time zero. A memory element is written as any write
    /// writes it, since nothing waits on one before time zero.
    pub(crate) fn store_silently(&mut self, stores: &[Store], value: &Logic) {
        if let [Store::Sig { sig, .. }] = stores
            && self.signals[sig.idx()].ty == crate::ir::Type::String
        {
            self.signals[sig.idx()].value = value.clone();
            return;
        }
        let parts = self.split_value(stores, value);
        for (store, part) in stores.iter().zip(parts) {
            match store {
                Store::Sig { sig, lo, width } => {
                    let s = &mut self.signals[sig.idx()];
                    let new = if *lo == 0 && *width == s.value.width() {
                        part.resize(s.value.width())
                    } else {
                        replace_bits(&s.value, *lo, &part)
                    };
                    let new = new.with_signed(s.value.is_signed());
                    s.value = if s.two_state {
                        new.two_state()
                    } else if let Some(mask) = &s.two_state_bits {
                        new.two_state_where(mask)
                    } else {
                        new
                    };
                }
                Store::Mem { mem, addr } => {
                    self.write_mem(*mem, *addr, &part);
                }
                Store::MemPart { mem, addr, lo, .. } => {
                    self.write_mem_part(*mem, *addr, *lo, &part);
                }
                Store::Skip { .. } => {}
            }
        }
    }

    /// Applies a procedural assignment: every store is written as if by a
    /// process (last write wins).
    pub(crate) fn apply_stores(&mut self, stores: &[Store], value: &Logic) {
        // A string variable holds as many characters as it was given: its
        // value is the whole of what is written, at whatever width.
        match stores {
            [Store::Sig { sig, .. }] if self.signals[sig.idx()].ty == crate::ir::Type::String => {
                self.write_signal(*sig, value.clone());
                return;
            }
            [Store::Mem { mem, addr }] if self.memories[mem.idx()].strings => {
                self.write_mem(*mem, *addr, value);
                return;
            }
            // The common case, a whole signal written with a value of its
            // width: nothing to split. Splitting it anyway (a copy, a
            // slice and a vector of one) was a tenth of the time of an
            // event-driven simulation of `gpu2d` with its decoders.
            [Store::Sig { sig, lo: 0, width }]
                if *width == value.width() && *width == self.signals[sig.idx()].value.width() =>
            {
                self.write_signal(*sig, value.clone());
                return;
            }
            _ => {}
        }
        let parts = self.split_value(stores, value);
        for (store, part) in stores.iter().zip(parts) {
            match store {
                Store::Sig { sig, lo, width } => {
                    let current = &self.signals[sig.idx()].value;
                    let new = if *lo == 0 && *width == current.width() {
                        part
                    } else {
                        replace_bits(current, *lo, &part)
                    };
                    self.write_signal(*sig, new);
                }
                Store::Mem { mem, addr } => {
                    self.write_mem(*mem, *addr, &part);
                }
                Store::MemPart { mem, addr, lo, .. } => {
                    self.write_mem_part(*mem, *addr, *lo, &part);
                }
                Store::Skip { .. } => {}
            }
        }
    }

    /// Evaluates a driver and applies (or schedules) its value.
    pub(crate) fn eval_driver(&mut self, d: DriverId) {
        let (inst, source, target, delay) = {
            let dr = &self.drivers[d.idx()];
            (dr.inst, dr.source, dr.target.clone(), dr.delay)
        };
        let value = match source {
            DriverSource::Force {
                value,
                sig,
                part,
                active,
            } => {
                if active {
                    let v = self.eval(inst, value).into_logic();
                    match part {
                        Some((hi, lo)) => self.force_bits(sig, hi, lo, v),
                        None => self.force(super::api::NetHandle(sig), v),
                    }
                }
                return;
            }
            DriverSource::Expr(e) => {
                let v = self.eval(inst, e);
                self.logic_for_target(&target, v)
            }
            DriverSource::Sig(s) => self.signals[s.idx()].effective().clone(),
            DriverSource::Others {
                sig,
                lo,
                width,
                except,
            } => self.others(sig, except).slice(lo + width - 1, lo),
            DriverSource::Cell(c) => match self.eval_comb_cell(c) {
                Some(v) => v,
                None => return,
            },
        };
        let stores = self.resolve_target(inst, &target);
        let delay = self.driver_delay(d, delay, &value);
        if delay > 0 {
            if self.inertial_driver(d) {
                self.inertial_driver_scheduled(d, &value, self.now + delay);
            }
            self.schedule_after(delay, Timed::Driver(d, value, stores));
        } else {
            self.apply_driver(d, value, stores);
        }
    }

    /// The delay of a driver's change to `value`: with a fall or turn-off
    /// delay, the one the least significant bit of `value` calls for, `0`
    /// falling, `z` turning off, `1` rising, and `x` the shortest
    /// (IEEE 1364-2005 §6.1.3, §7.14). Chosen by that one bit, xsim chose
    /// the fall delay for `assign #(1, 2) y = a & b` going from `0` to `2`
    /// (`v/v_contassign.v`), which choosing by the whole value would not.
    /// With two delays the turn-off delay is the shorter.
    fn driver_delay(&self, d: DriverId, rise: u64, value: &Logic) -> u64 {
        let dr = &self.drivers[d.idx()];
        let Some(fall) = dr.fall else {
            return rise;
        };
        let turnoff = dr.turnoff.unwrap_or(rise.min(fall));
        match bit0(value) {
            Bit::Zero => fall,
            Bit::One => rise,
            Bit::Z => turnoff,
            Bit::X => rise.min(fall).min(turnoff),
        }
    }

    /// What every driver of `sig` but `except` resolves to; for a
    /// register, which has no contributions, its value.
    fn others(&self, sig: SigId, except: DriverId) -> Logic {
        let s = &self.signals[sig.idx()];
        if s.kind != crate::ir::NetKind::Wire {
            return s.effective().clone();
        }
        let contribs = self.sig_drivers[sig.idx()]
            .iter()
            .filter(|dd| **dd != except)
            .filter_map(|dd| {
                let dr = &self.drivers[dd.idx()];
                dr.contrib
                    .iter()
                    .find(|(x, _)| *x == sig)
                    .map(|(_, v)| (v, dr.weak))
            });
        super::value::resolve_net(s.width(), s.resolution, contribs)
    }

    /// Applies a driver's value: wires receive a contribution and are
    /// re-resolved over all their drivers; registers and memories are
    /// written directly.
    pub(crate) fn apply_driver(&mut self, d: DriverId, value: Logic, stores: Vec<Store>) {
        let parts = self.split_value(&stores, &value);
        let mut wire_updates: Vec<(SigId, Logic)> = Vec::new();
        for (store, part) in stores.iter().zip(parts) {
            match store {
                Store::Sig { sig, lo, width } => {
                    let s = &self.signals[sig.idx()];
                    if s.kind == crate::ir::NetKind::Wire {
                        let entry = match wire_updates.iter().position(|(x, _)| x == sig) {
                            Some(i) => &mut wire_updates[i].1,
                            None => {
                                wire_updates.push((*sig, Logic::z(s.width())));
                                &mut wire_updates.last_mut().expect("just pushed").1
                            }
                        };
                        *entry = replace_bits(entry, *lo, &part);
                    } else {
                        let new = if *lo == 0 && *width == s.value.width() {
                            part
                        } else {
                            replace_bits(&s.value, *lo, &part)
                        };
                        self.write_signal(*sig, new);
                    }
                }
                Store::Mem { mem, addr } => {
                    self.write_mem(*mem, *addr, &part);
                }
                Store::MemPart { mem, addr, lo, .. } => {
                    self.write_mem_part(*mem, *addr, *lo, &part);
                }
                Store::Skip { .. } => {}
            }
        }
        for (sig, contrib) in wire_updates {
            let dr = &mut self.drivers[d.idx()];
            match dr.contrib.iter_mut().find(|(s, _)| *s == sig) {
                Some((_, old)) => {
                    if *old == contrib {
                        continue;
                    }
                    *old = contrib;
                }
                None => dr.contrib.push((sig, contrib)),
            }
            for i in 0..self.sig_others[sig.idx()].len() {
                let other = self.sig_others[sig.idx()][i];
                if other != d {
                    self.schedule_consumer(Consumer::Driver(other));
                }
            }
            let width = self.signals[sig.idx()].width();
            let resolved = {
                let contribs = self.sig_drivers[sig.idx()].iter().filter_map(|dd| {
                    let dr = &self.drivers[dd.idx()];
                    dr.contrib
                        .iter()
                        .find(|(s, _)| *s == sig)
                        .map(|(_, v)| (v, dr.weak))
                });
                super::value::resolve_net(width, self.signals[sig.idx()].resolution, contribs)
            };
            self.write_signal(sig, resolved);
        }
    }

    /// The input `port` of cell `c`, evaluated.
    fn cell_input(&mut self, c: CellRef, port: &str) -> Option<Logic> {
        let (inst, e) = {
            let cs = &self.cells[c.idx()];
            (cs.inst, cs.cell.input(port)?)
        };
        Some(self.eval_logic(inst, e))
    }

    /// The current value of output `port` of cell `c`.
    fn cell_output_value(&self, c: CellRef, port: &str) -> Option<Logic> {
        let cs = &self.cells[c.idx()];
        let net = cs.cell.output(port)?;
        let sig = self.instances[cs.inst.idx()].nets[net.index()];
        Some(self.signals[sig.idx()].effective().clone())
    }

    /// The function of a combinational cell; `None` keeps the previous
    /// output (a latch holding).
    pub(crate) fn eval_comb_cell(&mut self, c: CellRef) -> Option<Logic> {
        use crate::ir::BinaryOp as B;
        let kind = self.cells[c.idx()].cell.kind.clone();
        let binary = |sim: &mut Self, op: B| {
            let a = sim.cell_input(c, "a")?;
            let b = sim.cell_input(c, "b")?;
            Some(bits_binary(op, a, b))
        };
        match kind {
            CellKind::Not => Some(self.cell_input(c, "a")?.not()),
            CellKind::Buf => self.cell_input(c, "a"),
            CellKind::And => binary(self, B::And),
            CellKind::Or => binary(self, B::Or),
            CellKind::Xor => binary(self, B::Xor),
            CellKind::Add => binary(self, B::Add),
            CellKind::Sub => binary(self, B::Sub),
            CellKind::Mul => binary(self, B::Mul),
            CellKind::Div => binary(self, B::Div),
            CellKind::Mod => binary(self, B::Mod),
            CellKind::Shl => binary(self, B::Shl),
            CellKind::Shr => binary(self, B::Shr),
            CellKind::Sshr => binary(self, B::Sshr),
            CellKind::Eq => binary(self, B::Eq),
            CellKind::Ne => binary(self, B::Ne),
            CellKind::Lt => binary(self, B::Lt),
            CellKind::Le => binary(self, B::Le),
            CellKind::Gt => binary(self, B::Gt),
            CellKind::Ge => binary(self, B::Ge),
            CellKind::ReduceAnd => Some(self.cell_input(c, "a")?.reduce_and()),
            CellKind::ReduceOr => Some(self.cell_input(c, "a")?.reduce_or()),
            CellKind::ReduceXor => Some(self.cell_input(c, "a")?.reduce_xor()),
            CellKind::Mux => {
                let a = self.cell_input(c, "a")?;
                let b = self.cell_input(c, "b")?;
                let s = self.cell_input(c, "s")?;
                Some(match s.truth() {
                    Bit::One => b,
                    Bit::Zero => a,
                    _ => merge_unknown(&a, &b),
                })
            }
            CellKind::Pmux => {
                let a = self.cell_input(c, "a")?;
                let b = self.cell_input(c, "b")?;
                let s = self.cell_input(c, "s")?;
                let w = a.width();
                if s.has_unknown() {
                    return Some(Logic::x(w));
                }
                if s.is_zero() {
                    return Some(a);
                }
                let ones: Vec<u32> = (0..s.width()).filter(|i| s.bit(*i) == Bit::One).collect();
                match ones.as_slice() {
                    [i] if (i + 1).saturating_mul(w) <= b.width() && w > 0 => {
                        Some(b.slice((i + 1) * w - 1, i * w))
                    }
                    _ => Some(Logic::x(w)),
                }
            }
            CellKind::Lut { init, .. } => {
                let a = self.cell_input(c, "a")?;
                // The common case is a fully known address: one bit of the
                // table, no mask arithmetic. `lut_output` handles the rest.
                Some(match a.to_u64().and_then(|i| u32::try_from(i).ok()) {
                    Some(i) if i < init.width() => Logic::from_bit(init.bit(i)),
                    Some(_) => Logic::x(1),
                    None => lut_output(&init, &a),
                })
            }
            CellKind::Tristate => {
                let a = self.cell_input(c, "a")?;
                let en = self.cell_input(c, "en")?;
                Some(match en.truth() {
                    Bit::One => a,
                    Bit::Zero => Logic::z(a.width()),
                    // Unknown: `z` where `a` is `z` and `x` elsewhere, as an
                    // `nmos` is with its gate at `x` or `z` (IEEE 1364-2005
                    // §7.7, Table 7-6: data `z` gives `z` whatever the
                    // control), and as xsim prints it. This read as merging
                    // `a` with `z`, which made the `z` an `x` too.
                    _ => Logic::from_bits(
                        &a.bits()
                            .into_iter()
                            .map(|b| if b == Bit::Z { Bit::Z } else { Bit::X })
                            .collect::<Vec<_>>(),
                    ),
                })
            }
            CellKind::Dlatch => {
                let d = self.cell_input(c, "d")?;
                let en = self.cell_input(c, "en")?;
                match en.truth() {
                    Bit::One => Some(d),
                    Bit::Zero => None,
                    _ => {
                        let q = self.cell_output_value(c, "q")?;
                        Some(merge_unknown(&d, &q))
                    }
                }
            }
            CellKind::MemRdPort {
                mem,
                clocked: false,
            } => {
                let addr = self.cell_input(c, "addr")?;
                let inst = self.cells[c.idx()].inst;
                let mid = self.instances[inst.idx()].mems[mem.index()];
                let m = &self.memories[mid.idx()];
                Some(
                    addr.to_u64()
                        .and_then(|a| usize::try_from(a).ok())
                        .and_then(|a| m.data.get(a).cloned())
                        .unwrap_or_else(|| Logic::x(m.elem_width)),
                )
            }
            _ => None,
        }
    }

    /// Reacts to a change on a sequential cell's inputs.
    pub(crate) fn trigger_cell(&mut self, c: CellRef) {
        let kind = self.cells[c.idx()].cell.kind.clone();
        let inst = self.cells[c.idx()].inst;
        match kind {
            CellKind::Dff {
                clk_pos,
                has_enable,
                reset,
            } => {
                let clk = bit0(&self.cell_input(c, "clk").unwrap_or_else(|| Logic::x(1)));
                let last = std::mem::replace(&mut self.cells[c.idx()].last_clk, clk);
                let edge = if clk_pos {
                    is_posedge(last, clk)
                } else {
                    is_negedge(last, clk)
                };
                let Some(q) = self.cells[c.idx()].cell.output("q") else {
                    return;
                };
                let target = self.target_from_lvalue(inst, &Lvalue::Net(q));
                let stores = self.resolve_target(inst, &target);
                if let Some(rst) = reset {
                    let r = self
                        .cell_input(c, "rst")
                        .map(|l| bit0(&l))
                        .unwrap_or(Bit::X);
                    let active = if rst.active_high {
                        r == Bit::One
                    } else {
                        r == Bit::Zero
                    };
                    if active && (rst.asynchronous || edge) {
                        self.nba.push((stores, rst.value.clone()));
                        return;
                    }
                }
                if !edge {
                    return;
                }
                if has_enable && self.cell_input(c, "en").map(|l| l.truth()) != Some(Bit::One) {
                    return;
                }
                if let Some(d) = self.cell_input(c, "d") {
                    self.nba.push((stores, d));
                }
            }
            CellKind::MemRdPort { mem, clocked: true } => {
                let clk = bit0(&self.cell_input(c, "clk").unwrap_or_else(|| Logic::x(1)));
                let last = std::mem::replace(&mut self.cells[c.idx()].last_clk, clk);
                if !is_posedge(last, clk) {
                    return;
                }
                if self.cell_input(c, "en").map(|l| l.truth()) == Some(Bit::Zero) {
                    return;
                }
                let Some(addr) = self.cell_input(c, "addr") else {
                    return;
                };
                let Some(data) = self.cells[c.idx()].cell.output("data") else {
                    return;
                };
                let mid = self.instances[inst.idx()].mems[mem.index()];
                let m = &self.memories[mid.idx()];
                let value = addr
                    .to_u64()
                    .and_then(|a| usize::try_from(a).ok())
                    .and_then(|a| m.data.get(a).cloned())
                    .unwrap_or_else(|| Logic::x(m.elem_width));
                let target = self.target_from_lvalue(inst, &Lvalue::Net(data));
                let stores = self.resolve_target(inst, &target);
                self.nba.push((stores, value));
            }
            CellKind::MemWrPort { mem, clocked } => {
                if clocked {
                    let clk = bit0(&self.cell_input(c, "clk").unwrap_or_else(|| Logic::x(1)));
                    let last = std::mem::replace(&mut self.cells[c.idx()].last_clk, clk);
                    if !is_posedge(last, clk) {
                        return;
                    }
                }
                let Some(en) = self.cell_input(c, "en") else {
                    return;
                };
                if en.width() <= 1 && en.truth() != Bit::One {
                    return;
                }
                let (Some(addr), Some(data)) =
                    (self.cell_input(c, "addr"), self.cell_input(c, "data"))
                else {
                    return;
                };
                let Some(a) = addr.to_u64() else {
                    return;
                };
                let mid = self.instances[inst.idx()].mems[mem.index()];
                if en.width() <= 1 {
                    if clocked {
                        self.nba
                            .push((vec![Store::Mem { mem: mid, addr: a }], data));
                    } else {
                        self.write_mem(mid, a, &data);
                    }
                    return;
                }
                // An enable per bit: each run of bits it enables is a
                // store of its own, so that what it leaves alone keeps
                // whatever the time step writes there.
                let mut k = 0;
                while k < en.width() {
                    if en.bit(k) != Bit::One {
                        k += 1;
                        continue;
                    }
                    let start = k;
                    while k < en.width() && en.bit(k) == Bit::One {
                        k += 1;
                    }
                    let part = data.resize(en.width()).slice(k - 1, start);
                    let lo = i64::from(start);
                    if clocked {
                        let width = k - start;
                        self.nba.push((
                            vec![Store::MemPart {
                                mem: mid,
                                addr: a,
                                lo,
                                width,
                            }],
                            part,
                        ));
                    } else {
                        self.write_mem_part(mid, a, lo, &part);
                    }
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edges() {
        assert!(is_posedge(Bit::Zero, Bit::One));
        assert!(is_posedge(Bit::X, Bit::One));
        assert!(is_posedge(Bit::Zero, Bit::Z));
        assert!(!is_posedge(Bit::One, Bit::One));
        assert!(!is_posedge(Bit::X, Bit::Z));
        assert!(is_negedge(Bit::One, Bit::Zero));
        assert!(is_negedge(Bit::One, Bit::X));
        assert!(is_negedge(Bit::Z, Bit::Zero));
        assert!(!is_negedge(Bit::Zero, Bit::X));
        let zero = Logic::zero(1);
        let one = Logic::ones(1);
        assert!(edge_matches(Polarity::Any, &zero, &one));
        assert!(edge_matches(Polarity::Pos, &zero, &one));
        assert!(!edge_matches(Polarity::Neg, &zero, &one));
        assert_eq!(bit0(&Logic::zero(0)), Bit::X);
    }

    /// An address built from a pattern of `0`, `1`, `x` and `z`, LSB first.
    fn address(pattern: &str) -> Logic {
        let bits: Vec<Bit> = pattern
            .chars()
            .map(|c| Bit::from_char(c).expect("a bit character"))
            .collect();
        Logic::from_bits(&bits)
    }

    /// What the rule says, computed by enumerating every assignment of the
    /// unknown address bits — the definition rather than the implementation.
    fn by_enumeration(init: &Logic, a: &Logic) -> Bit {
        let free: Vec<u32> = (0..a.width()).filter(|&j| !a.bit(j).is_known()).collect();
        assert!(free.len() < 20, "too many assignments to enumerate");
        let mut answer: Option<Bit> = None;
        for fill in 0u32..(1u32 << free.len()) {
            let mut v = a.clone();
            for (n, &j) in free.iter().enumerate() {
                v.set_bit(j, Bit::from_bool((fill >> n) & 1 == 1));
            }
            let got = match v.to_u64().and_then(|i| u32::try_from(i).ok()) {
                Some(i) if i < init.width() => init.bit(i),
                _ => Bit::X,
            };
            match answer {
                None if got.is_known() => answer = Some(got),
                Some(prev) if prev == got => {}
                _ => return Bit::X,
            }
        }
        answer.unwrap_or(Bit::X)
    }

    #[test]
    fn a_lookup_table_is_known_when_its_unknown_inputs_cannot_change_it() {
        // Two-input AND, `init` bit 3 only.
        let and2 = Logic::from_u64(0b1000, 4);
        // `a[0]` unknown over a zero `a[1]`: both entries are 0, so the
        // output is 0 — IEEE 1364-2005 §7.2's `0 & x = 0`.
        assert_eq!(lut_output(&and2, &address("x0")).bit(0), Bit::Zero);
        assert_eq!(lut_output(&and2, &address("0x")).bit(0), Bit::Zero);
        // With the other input a one the unknown does reach the output.
        assert_eq!(lut_output(&and2, &address("x1")).bit(0), Bit::X);
        assert_eq!(lut_output(&and2, &address("1x")).bit(0), Bit::X);

        // Two-input OR: `1 | x = 1`.
        let or2 = Logic::from_u64(0b1110, 4);
        assert_eq!(lut_output(&or2, &address("x1")).bit(0), Bit::One);
        assert_eq!(lut_output(&or2, &address("x0")).bit(0), Bit::X);

        // A table that ignores `a[1]` entirely: y = a[0].
        let pass0 = Logic::from_u64(0b1010, 4);
        assert_eq!(lut_output(&pass0, &address("1x")).bit(0), Bit::One);
        assert_eq!(lut_output(&pass0, &address("0x")).bit(0), Bit::Zero);
        // And one that ignores both.
        assert_eq!(lut_output(&Logic::ones(4), &address("xx")).bit(0), Bit::One);
        assert_eq!(
            lut_output(&Logic::zero(4), &address("xx")).bit(0),
            Bit::Zero
        );

        // `z` is as free as `x`: a high-impedance address bit is an input
        // assignment nobody knows, not a third value the table has an
        // entry for.
        assert_eq!(lut_output(&and2, &address("z0")).bit(0), Bit::Zero);
        assert_eq!(lut_output(&and2, &address("z1")).bit(0), Bit::X);

        // Six inputs, one word, and only `a[5]` matters.
        let bit5 = Logic::from_u64(0xFFFF_FFFF_0000_0000, 64);
        assert_eq!(lut_output(&bit5, &address("xxxxx1")).bit(0), Bit::One);
        assert_eq!(lut_output(&bit5, &address("xxxxx0")).bit(0), Bit::Zero);
        assert_eq!(lut_output(&bit5, &address("xxxxxx")).bit(0), Bit::X);

        // Seven inputs is two words, so the selecting bit is above the
        // low six and picks a whole word.
        let bit6 = Logic::from_planes(128, false, vec![0, u64::MAX], vec![0, 0]);
        assert_eq!(lut_output(&bit6, &address("xxxxxx1")).bit(0), Bit::One);
        assert_eq!(lut_output(&bit6, &address("xxxxxx0")).bit(0), Bit::Zero);
        assert_eq!(lut_output(&bit6, &address("xxxxxxx")).bit(0), Bit::X);

        // An `x` in the table itself, at an entry the address can reach.
        let mut holey = Logic::ones(4);
        holey.set_bit(2, Bit::X);
        assert_eq!(lut_output(&holey, &address("x0")).bit(0), Bit::One);
        assert_eq!(lut_output(&holey, &address("0x")).bit(0), Bit::X);

        // An address bit above the table's index width can only take the
        // read out of range, which is `x` whether it is known or not.
        assert_eq!(lut_output(&and2, &address("x01")).bit(0), Bit::X);
        assert_eq!(lut_output(&and2, &address("x0x")).bit(0), Bit::X);
        assert_eq!(lut_output(&and2, &address("x00")).bit(0), Bit::Zero);

        // A malformed table is `x`, as it was before.
        assert_eq!(lut_output(&Logic::ones(3), &address("xx")).bit(0), Bit::X);
        assert_eq!(lut_output(&Logic::ones(0), &address("x")).bit(0), Bit::X);
    }

    #[test]
    fn every_three_input_table_and_address_agrees_with_the_rule() {
        // All 256 three-input functions against all 4^3 addresses over
        // {0, 1, x, z}: the restriction arithmetic is compared with the
        // enumeration it is an optimisation of, fully known addresses
        // included, so this also pins the fast path's answer.
        let alphabet = ['0', '1', 'x', 'z'];
        for table in 0u64..256 {
            let init = Logic::from_u64(table, 8);
            for i in 0..alphabet.len() {
                for j in 0..alphabet.len() {
                    for l in 0..alphabet.len() {
                        let p: String = [alphabet[i], alphabet[j], alphabet[l]].iter().collect();
                        let a = address(&p);
                        assert_eq!(
                            lut_output(&init, &a).bit(0),
                            by_enumeration(&init, &a),
                            "table {table:#04x} address {p}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn a_two_word_table_agrees_with_the_rule() {
        // Seven inputs crosses the word boundary, which is the only part
        // of the mask arithmetic the three-input sweep cannot reach. The
        // tables are a small LCG so the test is deterministic.
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let alphabet = ['0', '1', 'x', 'z'];
        for _ in 0..64 {
            let init = Logic::from_planes(128, false, vec![next(), next()], vec![0, 0]);
            for _ in 0..256 {
                let bits = next();
                let p: String = (0..7)
                    .map(|n| alphabet[((bits >> (2 * n)) & 3) as usize])
                    .collect();
                let a = address(&p);
                assert_eq!(
                    lut_output(&init, &a).bit(0),
                    by_enumeration(&init, &a),
                    "address {p}"
                );
            }
        }
    }
}
