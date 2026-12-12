//! A deterministic detailed placement: greedy descent over every site near a
//! cell, in a fixed order, with no random number anywhere.
//!
//! The anneal ([`super::anneal`]) is a random walk, and what it ends on is
//! as much the seed's as the design's: on the 7 series one design's routed
//! critical path moved by a tenth between seeds. This pass asks the same
//! cost the anneal asks — the same [`Churn`], so the same boxes, the same
//! critical connections' pull and the same clock regions' charge — of every
//! site of the cell's kind inside a window around it, and of a window
//! around where its signals' boxes say it belongs ([`median_region`]), and
//! makes the best move if it is downhill. A cell moves to an empty site or
//! swaps with the one there, a macro moves as a whole to the tile it is
//! best at, and the cells are visited in instance order, pass after pass,
//! until a pass gains less than [`FLAT`] of the cost. Ties go to the first
//! site found, and sites are found in the order of [`KindSites`]' columns
//! and rows, so the answer is one placement whatever the seed.
//!
//! It is a local search, so it ends in the nearest minimum of the placement
//! it starts from. That is why it starts from [`super::global_place`]'s,
//! which a seed does not touch either, and why, given thresholds
//! ([`super::Refine::Wander`]), it first makes two passes at each that take
//! a cell's *first* move under the threshold, uphill or not, its sites taken
//! in turn from a start that a fixed mix of the pass and the cell picks
//! ([`mix`]). That is Dueck and Scheuer's threshold accepting (*Threshold
//! accepting: a general purpose optimization algorithm appearing superior to
//! simulated annealing*, J. Comp. Phys. 1990; quoted, not checked here), the
//! anneal's escape from a local minimum without its random acceptance test.
//!
//! **Neither is as good as the anneal on a design of any size.** The NES for
//! the Basys 3 descends to a wirelength of 49,003 where the anneal reaches
//! 38,840 on average, and routes 4.5 % later; the thresholds' passes did not
//! close that (they were worth nothing measurable at a window of 3 tiles). So
//! the 7-series flow anneals first, in a fixed order and with no seed
//! ([`super::Refine::Sweep`]), and descends after. See
//! `docs/fpga-placement.md`, "A placement the seed does not choose" and "A
//! placement no seed chooses".

use std::collections::BTreeMap;

use super::{
    Churn, ClockLoad, Macro, MoveScratch, Netlist, PlaceOptions, Placeable, Placement,
    PlacementReport, Pull, Rect, RoutingGraph, SiteRules, Weights, Windows, apply, displaced,
    evict_blockers, macro_sites, median_region, undo, window_of,
};
use crate::fpga::device::BelRole;

/// The share of the cost a pass must gain for another pass to run.
const FLAT: f64 = 0.002;

/// The most passes one descent makes.
const PASSES: u32 = 12;

/// Runs the descent on `placement`, with the same cost the anneal would weigh
/// with `weights`, and counts what it did in `report`'s moves. Returns the
/// passes it made.
#[allow(clippy::too_many_arguments, reason = "the annealer's whole state")]
pub(super) fn descend(
    netlist: &Netlist,
    graph: &RoutingGraph,
    info: &[Placeable],
    macros: &[Macro],
    sites_by_kind: &BTreeMap<String, Vec<usize>>,
    shared: &SiteRules,
    options: &PlaceOptions,
    weights: &Weights,
    reach: u32,
    thresholds: &[f64],
    placement: &mut Placement,
    report: &mut PlacementReport,
) -> u32 {
    let windows = Windows::build(netlist, graph, sites_by_kind);
    let mut churn = Churn::new(netlist, graph, placement);
    churn.spans.weigh(&weights.nets);
    churn.pull = Pull::new(netlist, &weights.pins);
    churn.pull.clock.clone_from(&weights.clock);
    churn.pull.launch.clone_from(&weights.launch);
    churn.clocks = ClockLoad::new(
        netlist,
        graph,
        placement,
        &options.clock_regions,
        options.clock_region_lines,
    );
    let mut scratch = MoveScratch::default();
    let mut cost = churn.total(placement);
    let mut passes = 0;
    // The thresholds' passes first, each taking the first move it finds under
    // the threshold, then the descent's.
    let schedule = thresholds
        .iter()
        .flat_map(|t| [Pick::Under(*t), Pick::Under(*t)])
        .chain(std::iter::repeat_n(Pick::Best, PASSES as usize));
    let warm = u32::try_from(thresholds.len() * 2).unwrap_or(u32::MAX);
    for pick in schedule {
        passes += 1;
        for instance in 0..netlist.instances.len() {
            let pick = match pick {
                Pick::Under(t) => Pick::From(t, mix(u64::from(passes), instance as u64)),
                other => other,
            };
            let place = &info[instance];
            if place.fixed.is_some() {
                continue;
            }
            let best = match place.macro_index {
                Some(index) if macros[index].anchor == instance => best_macro_move(
                    netlist,
                    graph,
                    info,
                    &macros[index],
                    sites_by_kind,
                    shared,
                    &mut churn,
                    placement,
                    reach,
                    pick,
                    options.displace,
                    &mut scratch,
                    report,
                ),
                Some(_) => None,
                None => best_cell_move(
                    netlist, graph, info, shared, &windows, &mut churn, placement, instance, reach,
                    pick, report,
                ),
            };
            if let Some(best) = best {
                apply(&mut churn, placement, &best);
                if placement.clash().is_some() {
                    return passes;
                }
                report.moves.1 += 1;
            }
        }
        let now = churn.total(placement);
        let gained = cost.saturating_sub(now);
        cost = now;
        if passes > warm && (gained as f64) <= FLAT * now as f64 {
            break;
        }
    }
    passes
}

/// How a cell's move is chosen from those it is offered.
#[derive(Clone, Copy, Debug)]
enum Pick {
    /// The most downhill.
    Best,
    /// A pass of `From`s, at this threshold.
    Under(f64),
    /// The first found under the threshold, the sites taken in turn from the
    /// one this number picks.
    From(f64, u64),
}

/// A fixed mix of two numbers (`splitmix64`'s finaliser over them), which
/// picks where a `Pick::From` starts: the same for every run, and owing
/// nothing to the seed.
fn mix(a: u64, b: u64) -> u64 {
    let mut z = a.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ b;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Whether a move of `delta` is taken over `best` under `pick`.
fn takes(pick: Pick, delta: f64, best: Option<f64>) -> bool {
    match pick {
        Pick::Best | Pick::Under(_) => delta < 0.0 && best.is_none_or(|b| delta < b),
        Pick::From(threshold, _) => delta < threshold && best.is_none(),
    }
}

/// The tiles a cell or macro at `(x, y)` is offered: the window around it
/// and, where its signals' boxes put it elsewhere, a window of the same size
/// around the middle of where they put it.
fn offered(
    graph: &RoutingGraph,
    region: Option<&Rect>,
    here: (u32, u32),
    toward: Option<Rect>,
    reach: u32,
) -> Vec<Rect> {
    let mut rects = Vec::with_capacity(2);
    if let Some(rect) = window_of(graph, region, here.0, here.1, reach) {
        rects.push(rect);
    }
    if let Some(t) = toward {
        let cx = t.x0 + (t.x1 - t.x0) / 2;
        let cy = t.y0 + (t.y1 - t.y0) / 2;
        if !rects.first().is_some_and(|r| r.holds(cx, cy))
            && let Some(rect) = window_of(graph, region, cx, cy, reach)
        {
            rects.push(rect);
        }
    }
    rects
}

/// The best downhill move of one cell, or `None`: tried by being made and
/// put back, each in the order its sites are found.
#[allow(clippy::too_many_arguments, reason = "the annealer's whole state")]
fn best_cell_move(
    netlist: &Netlist,
    graph: &RoutingGraph,
    info: &[Placeable],
    shared: &SiteRules,
    windows: &Windows,
    churn: &mut Churn,
    placement: &mut Placement,
    instance: usize,
    reach: u32,
    pick: Pick,
    report: &mut PlacementReport,
) -> Option<Vec<(usize, usize)>> {
    let here = placement.site_of(instance)?;
    let tile = shared.tiles[here];
    // A global buffer within its tile changes nothing the cost or the router
    // weighs; the anneal leaves it on the legaliser's site, and so does this.
    let buffer = netlist.instances[instance].kind == BelRole::GlobalBuffer.keyword();
    let region = info[instance].region.as_ref().map(|(rect, _)| rect);
    let toward = median_region(
        &churn.spans,
        &churn.carried,
        std::iter::once((instance, tile)),
        true,
    );
    let rects = offered(graph, region, tile, toward, reach);
    let kind = windows.of(instance)?;
    let mut targets: Vec<usize> = Vec::new();
    for rect in &rects {
        kind.each_in(*rect, |site| {
            if !targets.contains(&site) {
                targets.push(site);
            }
        });
    }
    if let Pick::From(_, start) = pick
        && !targets.is_empty()
    {
        let at = usize::try_from(start % targets.len() as u64).unwrap_or(0);
        targets.rotate_left(at);
    }
    let mut best: Option<(f64, Vec<(usize, usize)>)> = None;
    for target in targets {
        if matches!(pick, Pick::From(..)) && best.is_some() {
            break;
        }
        if target == here || !info[instance].may_take(target) {
            continue;
        }
        if buffer && shared.tiles[target] == tile {
            continue;
        }
        let mut candidate = vec![(instance, target)];
        if let Some(other) = placement.instance_at(target) {
            let allowed = info[other].fixed.is_none()
                && info[other].macro_index.is_none()
                && info[other]
                    .region
                    .as_ref()
                    .is_none_or(|(rect, _)| rect.holds(tile.0, tile.1))
                && info[other].may_take(here);
            if !allowed {
                continue;
            }
            candidate.push((other, here));
        }
        report.moves.0 += 1;
        let delta = apply(churn, placement, &candidate);
        if placement.clash().is_some() {
            undo(churn, placement);
            return None;
        }
        let better = |d: f64, best: &Option<(f64, Vec<(usize, usize)>)>| {
            takes(pick, d, best.as_ref().map(|(b, _)| *b))
        };
        if !better(delta, &best) {
            undo(churn, placement);
            continue;
        }
        let left: Vec<usize> = churn.previous.iter().filter_map(|(_, was)| *was).collect();
        if shared.allows_made(placement, &candidate, left.into_iter()) {
            undo(churn, placement);
            best = Some((delta, candidate));
            continue;
        }
        undo(churn, placement);
        let Some(evicted) = evict_blockers(graph, info, shared, placement, candidate) else {
            continue;
        };
        report.moves.0 += 1;
        let delta = apply(churn, placement, &evicted);
        undo(churn, placement);
        if better(delta, &best) {
            best = Some((delta, evicted));
        }
    }
    best.map(|(_, m)| m)
}

/// The best downhill move of a macro, whose anchor is offered every tile of
/// its windows, or `None`.
#[allow(clippy::too_many_arguments, reason = "the annealer's whole state")]
fn best_macro_move(
    netlist: &Netlist,
    graph: &RoutingGraph,
    info: &[Placeable],
    m: &Macro,
    sites_by_kind: &BTreeMap<String, Vec<usize>>,
    shared: &SiteRules,
    churn: &mut Churn,
    placement: &mut Placement,
    reach: u32,
    pick: Pick,
    displace: bool,
    scratch: &mut MoveScratch,
    report: &mut PlacementReport,
) -> Option<Vec<(usize, usize)>> {
    let index = info[m.anchor].macro_index;
    let anchor = shared.tiles[placement.site_of(m.anchor)?];
    let members: Vec<(usize, (u32, u32))> = m
        .members
        .iter()
        .filter_map(|(member, _, _)| {
            placement
                .site_of(*member)
                .map(|s| (*member, shared.tiles[s]))
        })
        .collect();
    let toward = median_region(&churn.spans, &churn.carried, members.iter().copied(), false);
    let rects = offered(graph, None, anchor, toward, reach);
    let mut tiles: Vec<(u32, u32)> = Vec::new();
    for rect in &rects {
        for y in rect.y0..=rect.y1 {
            for x in rect.x0..=rect.x1 {
                if (x, y) != anchor && !tiles.contains(&(x, y)) {
                    tiles.push((x, y));
                }
            }
        }
    }
    if let Pick::From(_, start) = pick
        && !tiles.is_empty()
    {
        let at = usize::try_from(start % tiles.len() as u64).unwrap_or(0);
        tiles.rotate_left(at);
    }
    let mut best: Option<(f64, Vec<(usize, usize)>)> = None;
    for (ax, ay) in tiles {
        if matches!(pick, Pick::From(..)) && best.is_some() {
            break;
        }
        let lifted: Vec<(usize, usize)> = m
            .members
            .iter()
            .filter_map(|(member, _, _)| placement.site_of(*member).map(|s| (*member, s)))
            .collect();
        for (member, _) in &lifted {
            placement.unplace(*member);
        }
        let found = macro_sites(
            netlist,
            graph,
            info,
            m,
            sites_by_kind,
            shared,
            placement,
            ax,
            ay,
            displace,
            scratch,
        );
        for (member, site) in &lifted {
            placement.place(*member, *site);
        }
        let Some(mut candidate) = found else {
            continue;
        };
        if displace
            && candidate.iter().any(|(_, site)| {
                placement
                    .instance_at(*site)
                    .is_some_and(|other| info[other].macro_index != index)
            })
        {
            let Some(whole) = displaced(netlist, graph, info, shared, placement, candidate) else {
                continue;
            };
            candidate = whole;
        }
        report.moves.0 += 1;
        let delta = apply(churn, placement, &candidate);
        undo(churn, placement);
        if takes(pick, delta, best.as_ref().map(|(b, _)| *b)) {
            best = Some((delta, candidate));
        }
    }
    best.map(|(_, m)| m)
}
