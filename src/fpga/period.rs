//! Whether a routed design meets its clocks' periods, said as a diagnostic.
//!
//! A bitstream in which every bit decodes, every signal is routed and every
//! arc is the router's own can still compute nothing on the part, because a
//! path is longer than its clock's period. Nothing else in the flow sees
//! that: decoding, the routing's verification and the mapped netlist's
//! equivalence are all blind to time. So every backend that has a delay
//! model times its routed design against each clock that has a period (a
//! constraint's, or what a clock manager makes of one), whether or not it
//! was placed and routed for time, and [`period_check`] turns the result
//! into [`PERIOD_MISSED`] for each clock that misses.
//!
//! # Why a warning and not an error
//!
//! The figure is a model's estimate, not a measurement. The design that
//! motivated this check (a 112 MHz console on a 7-series part,
//! `docs/card-bench.md`) was estimated 9.08 ns against its 8.93 ns period
//! when built timing-driven, and it worked on the part; an error would have
//! refused the only build that did. A build known to be late is also a
//! legitimate thing to want: a design brought up at a lower clock on the
//! bench, a test of the flow itself, a placement experiment. So the miss is
//! said loudly, with the clock, the figures and the latest endpoint, and the
//! bitstream is still written. What it fixes is that a late design is no
//! longer silent.
//!
//! # Which backends time
//!
//! The 7-series (Project X-Ray) and the iCE40 (Project IceStorm, with the
//! timing file beside the chip database) have delay models in nanoseconds,
//! and both say this. The ECP5 (Project Trellis) and the Gowin (Apicula)
//! flows have no delay model at all, and say nothing; UltraScale+'s router
//! has a model in units of its own, with no period to compare against.
//! `docs/fpga.md`, "Timing after routing", has the table.

use crate::diag::{Diagnostic, Diagnostics};
use crate::source::Span;

/// Diagnostic code for a clock whose routed timing estimate is longer than
/// its period. A warning: see the module documentation.
pub const PERIOD_MISSED: &str = "F0410";

/// One clock's routed estimate, as a backend's timing analysis found it.
#[derive(Clone, Debug, PartialEq)]
pub struct ClockEstimate {
    /// The clock's name: a `create_clock` name, or the signal a clock
    /// manager or oscillator drives.
    pub clock: String,
    /// The period it is held to, in nanoseconds.
    pub period_ns: f64,
    /// The longest path the analysis found in it, in nanoseconds, its
    /// endpoint's setup included.
    pub estimate_ns: f64,
    /// How many endpoints the analysis puts late, when it counts them.
    pub late_endpoints: Option<usize>,
    /// The latest endpoint, as the backend names it (a cell and its pin, or
    /// a wire), and its arrival in nanoseconds.
    pub worst_endpoint: Option<(String, f64)>,
    /// Where the clock's period was written, when it was.
    pub span: Option<Span>,
}

impl ClockEstimate {
    /// Whether the estimate is past the period. A period of zero or less is
    /// no period, and nothing misses it.
    #[must_use]
    pub fn misses(&self) -> bool {
        // A picosecond of slack either way is rounding, not a miss.
        self.period_ns > 0.0 && self.estimate_ns > self.period_ns + 0.0005
    }
}

/// How the build that was timed was placed and routed, for the advice the
/// diagnostic gives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Driven {
    /// Placed and routed for wirelength and congestion alone; the backend
    /// has `--timing-driven`.
    No,
    /// Placed and routed for time already, with `--timing-driven`.
    Yes,
}

/// A [`PERIOD_MISSED`] warning for each clock of `estimates` that misses its
/// period, in the order given. `model` names the delay model, for the note
/// that says the figure is an estimate.
#[must_use]
pub fn period_check(estimates: &[ClockEstimate], driven: Driven, model: &str) -> Diagnostics {
    let mut diags = Diagnostics::new();
    for clock in estimates.iter().filter(|c| c.misses()) {
        let mut d = Diagnostic::warning(format!(
            "clock `{}` misses its period: the routed estimate is {:.2} ns against {:.2} ns, \
             {:.2} ns late",
            clock.clock,
            clock.estimate_ns,
            clock.period_ns,
            clock.estimate_ns - clock.period_ns
        ))
        .with_code(PERIOD_MISSED);
        if let Some(span) = clock.span {
            d = d.with_label(span, "the period is set here");
        }
        match (&clock.worst_endpoint, clock.late_endpoints) {
            (Some((name, at)), Some(n)) => {
                d = d.with_note(format!(
                    "{n} endpoint(s) late; the latest is {name}, at {at:.2} ns"
                ));
            }
            (Some((name, at)), None) => {
                d = d.with_note(format!("the latest endpoint is {name}, at {at:.2} ns"));
            }
            (None, Some(n)) => d = d.with_note(format!("{n} endpoint(s) late")),
            (None, None) => {}
        }
        d = d.with_note(match driven {
            Driven::No => {
                "this build was placed and routed without regard to time; `--timing-driven` \
                 places and routes for the period"
            }
            Driven::Yes => {
                "this build was placed and routed for time (`--timing-driven`) and is late \
                 still: a slower clock or fewer levels of logic on the path is what is left"
            }
        });
        d = d.with_note(format!(
            "the estimate is by {model}, not a measurement; a design late by it may fail on the \
             part while every other check of the flow passes, and the bitstream is written \
             anyway"
        ));
        diags.push(d);
    }
    diags
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clock(estimate_ns: f64, period_ns: f64) -> ClockEstimate {
        ClockEstimate {
            clock: "clk_pll".into(),
            period_ns,
            estimate_ns,
            late_endpoints: Some(2),
            worst_endpoint: Some(("`u.count[3]`.d".into(), estimate_ns)),
            span: None,
        }
    }

    #[test]
    fn a_clock_past_its_period_is_a_warning_naming_it() {
        let diags = period_check(&[clock(9.08, 1000.0 / 112.0)], Driven::Yes, "the model");
        assert_eq!(diags.len(), 1);
        let d = diags.iter().next().unwrap();
        assert!(!d.is_error());
        assert_eq!(d.code, Some(PERIOD_MISSED));
        assert!(d.message.contains("`clk_pll`"), "{}", d.message);
        assert!(
            d.message.contains("9.08 ns against 8.93 ns"),
            "{}",
            d.message
        );
        assert!(d.notes[0].contains("`u.count[3]`.d"), "{:?}", d.notes);
        assert!(d.notes[1].contains("--timing-driven"), "{:?}", d.notes);
    }

    #[test]
    fn a_clock_within_its_period_or_without_one_says_nothing() {
        let diags = period_check(
            &[clock(8.0, 8.93), clock(50.0, 0.0), clock(8.9304, 8.93)],
            Driven::No,
            "the model",
        );
        assert!(diags.is_empty());
    }
}
