//! A flip-flop whose data is a constant, tied on its lane's bypass input.
//!
//! # What it was
//!
//! Until 2026-12-09 a slice flip-flop's constant `D` was given a driver by
//! `techcells::drive_constant_data`: the design's one constant lookup table,
//! `const0` or `const1`, routed to every such pin like any signal. That net is
//! the last of the design's that reach a slice from wherever the placer put
//! its table, and on the N64 RDP the same net, then also feeding distributed
//! RAM pins, took the only wire into another flip-flop's data and failed the
//! route (`docs/fpga-xray.md`, "A constant routed like a signal"). After the
//! RAM pins were tied, a flip-flop's `D` was the only pin class left on it:
//! three on the RDP, 79 on the N64 console.
//!
//! # What it is
//!
//! `xc7.dev` says `absorbs d` on every `FD*` line, so a constant reaches the
//! backend as a constant, and here it is a tie on the slice's bypass input
//! `<L>X`, which the flip-flop's data mux selects (`<L>FFMUX.<L>X`, or
//! `<L>5FFMUX.IN_B` for the five-input lane's): a zero is `GND_WIRE ->
//! GFAN<k> -> BYP_ALT<n>`, and `BYP<n>` and `<L>X` behind it have no switch; a
//! one is the input left undriven, which reads `VCC_WIRE`. That is exactly the
//! tie a `CARRY4` generate on the bypass input has (`carry::
//! tie_bypass_generates`), made with the same code (after routing until
//! 2026-12-12, before it since: `XrayFabric::plan_ties`) over the same held
//! wires (`XrayFabric::bypass_tie_wires`), plus the mux's own bits.
//!
//! # A zero is no longer this (2026-12-12)
//!
//! Only a one is tied here now. `xc7.dev` says `absorbs_one d`, and a zero
//! reaches the backend driven by a lookup table of the flip-flop's own that
//! holds zeros (`techcells::drive_constant_data`), which the placer puts in
//! the flip-flop's lane as it puts any table beside the flip-flop it feeds:
//! the data mux selects the table (`<L>FFMUX.O6`), the wire between them is
//! the slice's, and nothing is routed.
//!
//! A zero on the bypass input had one ground, a fan of its interconnect
//! tile, and that fan is also the only way a reset or an enable on the
//! global clock network reaches the slice's control pins. Whether the fan
//! was left for the tie was the router's doing and was found out after the
//! route, at the bitstream: a build of hours lost at its last step, on some
//! seeds. A ground from an empty slice's table (`bram::tie_zero_from_table`)
//! covered a small design and not a full one, where no empty slice was in
//! reach. A table of its own costs a lookup table a flip-flop and cannot
//! fail. The code below still ties a zero it is given, as a carry generate's
//! is tied; the 7 series gives it none.
//!
//! # Checked, and inferred
//!
//! - **The interconnect half is measured**: Vivado's own routes of a
//!   `CARRY4`'s zero generate are `GND_WIRE ->> GFAN<k>`, `GFAN<k> ->>
//!   BYP_ALT<n>`, `BYP_ALT<n> ->> BYP_L<n>`, `CLBLL_BYP<n> -> <L>X`, and of a
//!   one `VCC_WIRE ->> BYP_ALT<n>`, which has no bit
//!   (`docs/fpga-vivado-parity.md`, "A ground on the bypass input"). The wire
//!   is the same `<L>X` whichever cell of the slice reads it.
//! - **The slice half is this flow's own**: `<L>FFMUX.<L>X` and
//!   `<L>5FFMUX.IN_B` are the muxes every flip-flop fed from outside its
//!   slice already takes (`sites.rs`), and the five-input one was read off
//!   1,219 slices of NewAE's Husky bitstream.
//! - **Inferred, not measured**: that Vivado makes a flip-flop's constant data
//!   this way. No fixture here has a Vivado-routed flip-flop whose `D` is
//!   `<const0>` or `<const1>`; Vivado's synthesis removes one whose data
//!   equals its initial value, and the ones it keeps (a reset synchroniser's
//!   first stage, `D` a one) were never put in front of it.
//!
//! The placer is told as a carry generate's tie tells it: the pin is given a
//! signal of its own that nothing drives ([`tie_flip_flop_data`]), whose only
//! way into the flip-flop is the bypass input, since no table drives it; so
//! no other signal is put on that input beside it.

use crate::fpga::arch::{NodeId, PipId, RoutingGraph};
use crate::fpga::place::{Netlist, Signal};
use crate::logic::Bit;

/// Whether `pin` is a slice flip-flop's data held at a constant, and if so
/// which: an input of role `d` of an instance of kind `ff`, with no signal of
/// the design's and a constant of zero or one.
fn constant_data(netlist: &Netlist, pin: usize) -> Option<Bit> {
    let p = netlist.pins.get(pin)?;
    if p.output || p.role != "d" || netlist.instances[p.instance].kind != "ff" {
        return None;
    }
    p.constant.filter(|b| matches!(b, Bit::Zero | Bit::One))
}

/// Gives each slice flip-flop whose data is a constant a signal of its own
/// that nothing drives, and returns how many it gave one.
///
/// The pin keeps its constant, which is what the flow ties the bypass input
/// to after routing. The signal is what the placer reads, as for a `CARRY4`
/// generate on the bypass input (`carry::tie_bypass_generates`, which has
/// why). Called after the netlist's own check that every signal read is
/// driven, so that afterwards a flip-flop's data whose signal nothing drives
/// is one of these and nothing else ([`flip_flop_tie`]).
pub fn tie_flip_flop_data(netlist: &mut Netlist) -> usize {
    let mut given = 0;
    for pin in 0..netlist.pins.len() {
        if netlist.pins[pin].signal.is_some() || constant_data(netlist, pin).is_none() {
            continue;
        }
        let name = &netlist.instances[netlist.pins[pin].instance].name;
        let signal = netlist.signals.len();
        netlist.signals.push(Signal {
            name: format!("{name}.D on the bypass input"),
            driver: None,
            sinks: vec![pin],
        });
        netlist.pins[pin].signal = Some(signal);
        given += 1;
    }
    given
}

/// The constant a flip-flop's data pin is tied to on its lane's bypass input,
/// when it is one [`tie_flip_flop_data`] gave a signal nothing drives.
pub fn flip_flop_tie(netlist: &Netlist, pin: usize) -> Option<Bit> {
    let signal = netlist.pins.get(pin)?.signal?;
    if netlist.signals[signal].driver.is_some() {
        return None;
    }
    constant_data(netlist, pin)
}

/// The flip-flop data mux's pip from the slice's bypass input to the data pin
/// `d`, and that input's node: of the pips into `d`, the one from a wire the
/// interconnect reaches (`<L>X`, behind `BYP<n>` with no switch). The others
/// come from the slice's own cells (a table's `O6` or `O5`, the carry's sum or
/// carry out, a wide mux), which nothing outside the slice drives.
pub(super) fn bypass_of(graph: &RoutingGraph, d: NodeId) -> Option<(PipId, NodeId)> {
    graph
        .incoming(d)
        .iter()
        .copied()
        .filter(|pip| !graph.pip_bits(*pip).is_empty())
        .map(|pip| (pip, graph.pip(pip).from))
        .find(|(_, from)| !graph.incoming(*from).is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fpga::place::{Instance, NetPin};
    use crate::ir::{CellId, Id};

    fn netlist(kind: &str, role: &str, constant: Option<Bit>, signal: Option<usize>) -> Netlist {
        Netlist {
            instances: vec![Instance {
                cell: CellId::from_index(0),
                name: "r".to_owned(),
                primitive: "FDRE".to_owned(),
                kind: kind.to_owned(),
                pins: vec![0],
                pin: None,
            }],
            pins: vec![NetPin {
                instance: 0,
                port: role.to_uppercase(),
                bit: 0,
                role: role.to_owned(),
                output: false,
                signal,
                constant,
            }],
            signals: signal
                .map(|_| Signal {
                    name: "s".to_owned(),
                    driver: Some(0),
                    sinks: vec![0],
                })
                .into_iter()
                .collect(),
            off_fabric: Vec::new(),
            sterilises: Vec::new(),
            gate_inverted: Vec::new(),
        }
    }

    /// **A flip-flop's constant data, and only that, is given a signal of its
    /// own, and is then a tie.** Would catch the signal given to another pin
    /// of a flip-flop (its enable, which the slice's `CEUSEDMUX` absorbs), to
    /// another kind's `d` (a shift register's, whose `D` is a table input), to
    /// an `x`, or to a pin a signal already drives; and `flip_flop_tie`
    /// answering for a signal something drives. Would not catch the tie made
    /// on the wrong wire, which `tests/fpga_xray_slice_cells.rs` builds for.
    #[test]
    fn only_a_flip_flops_constant_data_is_tied() {
        for (kind, role, constant, signal, tied) in [
            ("ff", "d", Some(Bit::Zero), None, Some(Bit::Zero)),
            ("ff", "d", Some(Bit::One), None, Some(Bit::One)),
            ("ff", "d", Some(Bit::X), None, None),
            ("ff", "en", Some(Bit::One), None, None),
            ("srl16", "d", Some(Bit::Zero), None, None),
            ("ff", "d", None, Some(0), None),
        ] {
            let mut n = netlist(kind, role, constant, signal);
            let given = tie_flip_flop_data(&mut n);
            assert_eq!(
                given,
                usize::from(tied.is_some()),
                "{kind} {role} {constant:?}"
            );
            assert_eq!(flip_flop_tie(&n, 0), tied, "{kind} {role} {constant:?}");
            if tied.is_some() {
                assert_eq!(n.signals.len(), 1);
                assert!(n.signals[0].driver.is_none());
                assert_eq!(n.signals[0].sinks, [0]);
            }
        }
    }
}
