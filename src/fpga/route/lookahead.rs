//! A lookahead: what the rest of a search's way costs, read off the graph.
//!
//! The router's search is A\*, and the estimate it adds to each node's cost
//! was a flat charge per tile of Manhattan distance to the sink. A tile of
//! travel does not cost the same on every wire: a hex line crosses six rows
//! for one node of cost, a long line eighteen, a single one, and the last
//! two hops into a lookup table's input cost what they cost whatever the
//! distance. A flat charge low enough to stay under the long lines' cost is
//! far under the rest, and the search floods; one high enough to keep the
//! search narrow is far over the long lines', and the search takes the first
//! way that heads for the sink.
//!
//! This is VPR's map lookahead, built from the graph the router is given:
//! from a few sample sinks, a search runs *backwards* through the fabric and
//! files, for each wire's name and its offset in tiles from the sink, the
//! least cost of the rest of the way. A search then reads the estimate of a
//! node from its name and its offset to its own sink. Two costs are filed,
//! each the least on its own: the base cost of the nodes entered
//! ([`RouteOptions::node_base`](super::RouteOptions)) and their delay in cost
//! units, so that `slack * base + critical * delay` read off the table is
//! never more than the least of that sum over the way the table was built
//! from.
//!
//! The router takes the larger of this and its flat charge
//! ([`RouteOptions::lookahead`](super::RouteOptions)). Alone, the table was the
//! worse of the two far from the sink, where the flat charge is greedy and
//! the table is not: the searches it guided visited about as many nodes as
//! before, and more on the designs whose connections are long.
//!
//! # What it is not
//!
//! It is exact only for the samples it was built from, one tile for each kind
//! of sink the design has, a kind being the sink's wire name and its tile's
//! type. A sink elsewhere on the die sees the same offsets through other
//! columns: a hole in a name's cells, where the sample had a tile of another
//! type, is filled from the cells beside it ([`fill`]). A wire the samples
//! never reached within [`RADIUS`] tiles has no entry, and its nodes are
//! estimated by the flat charge alone. One wire is a piece of metal named
//! anew in every tile it crosses, and the pieces named after a column the
//! wire passes (`CLBLM_EE2BEG1`, `INT_INTERFACE_EE2BEG1`) are filed at the
//! offsets the samples' columns put them; so every piece of a wire reads the
//! table at the piece whose name the searches found most often, which for
//! the interconnect's wires is the interconnect tile's own ([`Lookahead::at`]). Beyond [`RADIUS`] the estimate is the
//! edge of the table plus the least cost per tile the table's own edge shows.
//!
//! An offset the table has no figure for, or none after filling, was not
//! taken to mean the sink cannot be reached from there, although for an
//! input of another table it is true: charged a penalty, the searches went
//! round the wires of a column the sample did not have, a break row's
//! pieces of a long line or a block RAM's of a hex, and one pass of the
//! Apple II visited 290 million nodes.
//!
//! # Determinism
//!
//! The samples are chosen by distance to the die's centre and then by node
//! id, the backward searches break ties by the order they gathered nodes in,
//! which is the graph's, and nothing here calls a function whose last bit
//! varies by platform: the table is sums and minima.

use std::cmp::Reverse;
use std::collections::BinaryHeap;

use super::{Geometry, score};
use crate::fpga::arch::{FastMap, NodeId, RoutingGraph};

/// How many tiles from its sample the table reaches, each way on each axis.
///
/// The router takes the larger of the table's figure and its flat charge a
/// tile, and far from the sink the flat charge is the larger, so the table
/// earns its keep near the sink. On eight designs of the timing corpus, with
/// the table weighed at one, a radius of 8 made 176 M visits against 184 M at
/// 12 and 184 M at 24, whose table took a second to build where 8's takes a
/// fifth; 4 and 6 made 173 M and 236 M, which is how much one route of a
/// design moves by (`docs/fpga-xray.md`, "A lookahead built from the graph").
pub(super) const RADIUS: i32 = 8;

/// The most sample tiles a table is built from.
const SAMPLES: usize = 16;

/// A row of [`Geometry::ahead`] for a node the table has nothing for.
pub(super) const NO_ROW: u32 = u32::MAX;

/// What the rest of a router's search costs, by wire name and offset to the
/// sink, read off the graph: see [`RouteOptions::lookahead`], which builds it,
/// and [`RouteOptions::lookahead_shared`], which keeps it between routes.
///
/// [`RouteOptions::lookahead`]: super::RouteOptions::lookahead
/// [`RouteOptions::lookahead_shared`]: super::RouteOptions::lookahead_shared
#[derive(Clone, Debug)]
pub struct Lookahead {
    /// The cells of every row, each the least base cost and the least delay,
    /// or infinity where the samples never reached: see [`Row`].
    table: Vec<[f32; 2]>,
    /// Where each row's cells are.
    boxes: Vec<Row>,
    /// Each node's row, or [`NO_ROW`]: its physical node's piece's, see
    /// [`Lookahead::at`].
    rows: Vec<u32>,
    /// The tile each node's row is read at: its physical node's piece's, the
    /// one whose name the backward searches found most often.
    at: Vec<(u32, u32)>,
    /// What a tile of offset beyond [`RADIUS`] adds, by cost.
    slope: [f32; 2],
}

/// One wire name's cells: the box of offsets the samples reached it at, east
/// then north, which for most names is a few tiles round the sink and for the
/// interconnect's the whole square of [`RADIUS`]. A square for every name was
/// 24 million cells on the XC7A100T at a radius of 24, ten thousand names, most
/// of them empty.
#[derive(Clone, Copy, Debug)]
struct Row {
    /// The offset of the first cell.
    x0: i32,
    y0: i32,
    /// How many offsets it spans each way.
    width: i32,
    height: i32,
    /// Its first cell in [`Lookahead::table`].
    start: usize,
}

impl Row {
    /// The index of the cell at an offset, or `None` outside the box.
    fn cell(&self, dx: i32, dy: i32) -> Option<usize> {
        let (x, y) = (dx - self.x0, dy - self.y0);
        if x < 0 || y < 0 || x >= self.width || y >= self.height {
            return None;
        }
        #[allow(clippy::cast_sign_loss, reason = "both are inside the box")]
        Some(self.start + (y * self.width + x) as usize)
    }
}

/// One cost the backward searches found: a name's, at an offset, by a channel.
struct Found {
    name: u32,
    dx: i32,
    dy: i32,
    channel: usize,
    cost: f32,
}

impl Lookahead {
    /// The table for `graph`, its nodes costing what `geometry` says, from
    /// samples among `sinks`: the sink nodes the router will search for.
    pub(super) fn build(
        graph: &RoutingGraph,
        geometry: &[Geometry],
        sinks: impl Iterator<Item = NodeId>,
    ) -> Lookahead {
        let nodes = graph.nodes.len();
        // Each node's name, as a number.
        let mut names: FastMap<&str, u32> = FastMap::default();
        let class: Vec<u32> = graph
            .nodes
            .iter()
            .map(|wire| {
                let next = u32::try_from(names.len()).unwrap_or(u32::MAX);
                *names.entry(wire.name.as_str()).or_insert(next)
            })
            .collect();
        // A sink's kind: its name and the type of the tile it is in. The name
        // alone is not enough: a block RAM's pins have the same names in a
        // `BRAM_L` and a `BRAM_R`, whose interconnect is on either side of
        // them, and a table built round one said the other's inputs could not
        // be reached from where they are.
        let mut tile_type: FastMap<(u32, u32), usize> = FastMap::default();
        for site in &graph.sites {
            tile_type.entry(site.tile).or_insert(site.tile_type);
        }
        let kind_of = |node: NodeId| {
            let at = geometry[node as usize].tile;
            (
                class[node as usize],
                tile_type.get(&at).copied().unwrap_or(usize::MAX),
            )
        };
        let mut sinks: Vec<NodeId> = sinks
            .filter(|sink| !geometry[*sink as usize].global)
            .collect();
        let mut kinds: Vec<(u32, usize)> = sinks.iter().map(|sink| kind_of(*sink)).collect();
        kinds.sort_unstable();
        kinds.dedup();
        let mut kind = vec![false; names.len()];
        for (name, _) in &kinds {
            kind[*name as usize] = true;
        }
        let centre = (graph.width / 2, graph.height / 2);
        let from_centre = |node: NodeId| {
            let (x, y) = geometry[node as usize].tile;
            x.abs_diff(centre.0) + y.abs_diff(centre.1)
        };
        sinks.sort_unstable_by_key(|sink| (from_centre(*sink), *sink));
        sinks.dedup();
        // Every node of a sink's kind, by tile, to start from.
        let mut starts: Vec<((u32, u32), NodeId)> = (0..nodes)
            .filter(|node| kind[class[*node] as usize] && !geometry[*node].global)
            .map(|node| NodeId::try_from(node).unwrap_or(0))
            .filter(|node| kinds.binary_search(&kind_of(*node)).is_ok())
            .map(|node| (geometry[node as usize].tile, node))
            .collect();
        starts.sort_unstable();
        // The sample tiles: the sink nearest the centre whose kind no tile
        // chosen yet holds, and every node of a sink's kind in its tile.
        let mut covered = vec![false; kinds.len()];
        let mut samples: Vec<((u32, u32), Vec<NodeId>)> = Vec::new();
        for sink in &sinks {
            if samples.len() == SAMPLES {
                break;
            }
            let Ok(which) = kinds.binary_search(&kind_of(*sink)) else {
                continue;
            };
            if covered[which] {
                continue;
            }
            let tile = geometry[*sink as usize].tile;
            let first = starts.partition_point(|(at, _)| *at < tile);
            let from: Vec<NodeId> = starts[first..]
                .iter()
                .take_while(|(at, _)| *at == tile)
                .map(|(_, node)| *node)
                .collect();
            for node in &from {
                if let Ok(which) = kinds.binary_search(&kind_of(*node)) {
                    covered[which] = true;
                }
            }
            samples.push((tile, from));
        }

        // Every cost found, and then each name's box round them.
        let mut found: Vec<Found> = Vec::new();
        let mut window = Window::new(nodes);
        for (tile, from) in &samples {
            window.gather(graph, geometry, *tile, from);
            for channel in 0..2 {
                window.search(channel, |node, cost| {
                    let at = geometry[node as usize].tile;
                    #[allow(clippy::cast_possible_wrap, reason = "a tile coordinate")]
                    #[allow(clippy::cast_possible_truncation, reason = "a cost of a few hundred")]
                    found.push(Found {
                        name: class[node as usize],
                        dx: tile.0 as i32 - at.0 as i32,
                        dy: tile.1 as i32 - at.1 as i32,
                        channel,
                        cost: cost as f32,
                    });
                });
            }
        }
        let mut row_of = vec![NO_ROW; names.len()];
        let mut boxes: Vec<Row> = Vec::new();
        let mut reach: Vec<(i32, i32, i32, i32)> = Vec::new();
        for at in &found {
            let row = &mut row_of[at.name as usize];
            if *row == NO_ROW {
                *row = u32::try_from(reach.len()).unwrap_or(NO_ROW);
                reach.push((at.dx, at.dy, at.dx, at.dy));
            }
            let r = &mut reach[*row as usize];
            *r = (
                r.0.min(at.dx),
                r.1.min(at.dy),
                r.2.max(at.dx),
                r.3.max(at.dy),
            );
        }
        let mut cells = 0;
        for (x0, y0, x1, y1) in reach {
            let (width, height) = (x1 - x0 + 1, y1 - y0 + 1);
            boxes.push(Row {
                x0,
                y0,
                width,
                height,
                start: cells,
            });
            #[allow(clippy::cast_sign_loss, reason = "a box is at least one cell")]
            let size = (width * height) as usize;
            cells += size;
        }
        let mut table = vec![[f32::INFINITY; 2]; cells];
        for at in &found {
            let row = boxes[row_of[at.name as usize] as usize];
            if let Some(index) = row.cell(at.dx, at.dy) {
                let slot = &mut table[index][at.channel];
                if at.cost < *slot {
                    *slot = at.cost;
                }
            }
        }
        // Which names the searches found, once a node and sample, for the
        // pieces each wire is read at below.
        let found_names: Vec<u32> = found
            .iter()
            .filter(|at| at.channel == 0)
            .map(|at| at.name)
            .collect();
        drop(found);
        fill(&mut table, &boxes);
        // What a tile beyond the table adds: the least a tile costs between
        // half way out and the edge, over every row and every cell of the
        // edge. From the origin it would count the cost of the last hops into
        // the sink once a tile, and overestimate.
        let mut slope = [0.0; 2];
        for (channel, slope) in slope.iter_mut().enumerate() {
            let mut least = f32::INFINITY;
            for row in &boxes {
                for y in row.y0..row.y0 + row.height {
                    for x in row.x0..row.x0 + row.width {
                        if x.abs() != RADIUS && y.abs() != RADIUS {
                            continue;
                        }
                        let (hx, hy) = (x / 2, y / 2);
                        let (Some(edge), Some(half)) = (row.cell(x, y), row.cell(hx, hy)) else {
                            continue;
                        };
                        let (edge, half) = (table[edge][channel], table[half][channel]);
                        let tiles = (x.abs() + y.abs()) - (hx.abs() + hy.abs());
                        if !edge.is_finite() || !half.is_finite() || tiles <= 0 {
                            continue;
                        }
                        #[allow(clippy::cast_precision_loss, reason = "a few dozen tiles")]
                        let per_tile = (edge - half).max(0.0) / tiles as f32;
                        if per_tile < least {
                            least = per_tile;
                        }
                    }
                }
            }
            *slope = if least.is_finite() { least } else { 0.0 };
        }
        // Each physical node's piece to read the table at: the one whose name
        // the searches found most often, the least node of those. The pieces
        // of one wire are joined by free pips both ways, so the rest of the
        // way costs the same from each; but a piece named after the column
        // it crosses (`CLBLM_EE2BEG1`, `INT_INTERFACE_EE2BEG1`) is filed at
        // the offsets the samples' own columns put it, and elsewhere on the
        // die it reads another column's figure: 1,174 ps for a hex whose
        // rest was 76, which kept the refinement's searches off it. The
        // interconnect's own piece is in every column.
        let mut seen = vec![0u32; names.len()];
        for name in &found_names {
            seen[*name as usize] += 1;
        }
        let mut best: Vec<NodeId> = (0..nodes)
            .map(|node| NodeId::try_from(node).unwrap_or(0))
            .collect();
        for (node, at) in geometry.iter().enumerate().take(nodes) {
            let root = at.root as usize;
            let held = best[root] as usize;
            let score = |n: usize| (seen[class[n] as usize], Reverse(n));
            if score(node) > score(held) {
                best[root] = NodeId::try_from(node).unwrap_or(0);
            }
        }
        let piece: Vec<NodeId> = (0..nodes)
            .map(|node| best[geometry[node].root as usize])
            .collect();
        Lookahead {
            table,
            boxes,
            rows: piece
                .iter()
                .map(|node| row_of[class[*node as usize] as usize])
                .collect(),
            at: piece
                .iter()
                .map(|node| geometry[*node as usize].tile)
                .collect(),
            slope,
        }
    }

    /// Each node's row, for [`Geometry::ahead`].
    pub(super) fn rows(&self) -> &[u32] {
        &self.rows
    }

    /// The tile each node's row ([`Lookahead::rows`]) is read at, for
    /// `Geometry::ahead_at`: the tile of the piece of its wire the table
    /// knows best, which for the interconnect's wires is the interconnect
    /// tile's piece.
    pub(super) fn at(&self) -> &[(u32, u32)] {
        &self.at
    }

    /// The least base cost and the least delay of the way from a node of
    /// `row` at `from` to a sink at `to`, or `None` where the table has
    /// nothing.
    pub(super) fn estimate(&self, row: u32, from: (u32, u32), to: (u32, u32)) -> Option<[f32; 2]> {
        let row = self.boxes.get(row as usize)?;
        let dx = i64::from(to.0) - i64::from(from.0);
        let dy = i64::from(to.1) - i64::from(from.1);
        let radius = i64::from(RADIUS);
        let (cx, cy) = (dx.clamp(-radius, radius), dy.clamp(-radius, radius));
        #[allow(clippy::cast_possible_truncation, reason = "inside the radius")]
        let at = self.table[row.cell(cx as i32, cy as i32)?];
        if !at[0].is_finite() || !at[1].is_finite() {
            return None;
        }
        let beyond = (dx.abs() - cx.abs()) + (dy.abs() - cy.abs());
        if beyond == 0 {
            return Some(at);
        }
        #[allow(clippy::cast_precision_loss, reason = "a few hundred tiles")]
        let beyond = beyond as f32;
        Some([
            at[0] + self.slope[0] * beyond,
            at[1] + self.slope[1] * beyond,
        ])
    }
}

/// How many times [`fill`] widens the cells it has into the holes.
const FILL: usize = 3;

/// Fills each row's holes from the cells beside them.
///
/// The die is not the same in every column: a 7-series row of tiles runs
/// interconnect, logic, block RAM and clock columns, and a clock row cuts
/// across every few dozen rows. An interconnect wire's name is in no tile of
/// a logic column, so the table built round a sample has a hole wherever the
/// sample's neighbourhood had another column, and a sink elsewhere, whose
/// neighbourhood has interconnect there, would read nothing. A hole takes the
/// least of the cells on either side of it, [`FILL`] times over, which is
/// about what a tile more or less of travel costs.
#[allow(clippy::cast_sign_loss, reason = "every index is inside its box")]
fn fill(table: &mut [[f32; 2]], boxes: &[Row]) {
    for row in boxes {
        for _ in 0..FILL {
            let before: Vec<[f32; 2]> =
                table[row.start..row.start + (row.width * row.height) as usize].to_vec();
            let at = |x: i32, y: i32| -> Option<[f32; 2]> {
                if x < 0 || y < 0 || x >= row.width || y >= row.height {
                    return None;
                }
                Some(before[(y * row.width + x) as usize])
            };
            let mut changed = false;
            for y in 0..row.height {
                for x in 0..row.width {
                    let index = row.start + (y * row.width + x) as usize;
                    for channel in 0..2 {
                        if table[index][channel].is_finite() {
                            continue;
                        }
                        let mut least = f32::INFINITY;
                        for (nx, ny) in [(x - 1, y), (x + 1, y), (x, y - 1), (x, y + 1)] {
                            if let Some(near) = at(nx, ny) {
                                least = least.min(near[channel]);
                            }
                        }
                        if least.is_finite() {
                            table[index][channel] = least;
                            changed = true;
                        }
                    }
                }
            }
            if !changed {
                break;
            }
        }
    }
}

/// The part of the graph round one sample that reaches it, gathered once
/// and searched twice, once a channel.
///
/// Searched in place, each of the two searches read every pip into every node
/// it took and the node at the other end, scattered over the whole graph's
/// tables: a second a build on the XC7A100T for four samples. Gathered, the
/// reads are made once and the searches walk a few small arrays.
struct Window {
    /// Per graph node, the last sample whose window holds it, counted from
    /// one, and its index there.
    stamp: Vec<u32>,
    index: Vec<u32>,
    sample: u32,
    /// The window's nodes, in the order the gathering reached them.
    global: Vec<NodeId>,
    /// What entering each costs, by channel.
    enter: Vec<[f32; 2]>,
    /// Where each node's predecessors start in `before`, and them.
    start: Vec<u32>,
    before: Vec<u32>,
    /// How many of the first nodes are where the searches start.
    sources: usize,
}

impl Window {
    fn new(nodes: usize) -> Self {
        Window {
            stamp: vec![0; nodes],
            index: vec![0; nodes],
            sample: 0,
            global: Vec::new(),
            enter: Vec::new(),
            start: Vec::new(),
            before: Vec::new(),
            sources: 0,
        }
    }

    /// Every node within [`RADIUS`] tiles of `tile` from which one of `from`
    /// can be reached through such nodes, and the pips between them. A node of
    /// the clock network or closed to every signal is not gone through.
    fn gather(
        &mut self,
        graph: &RoutingGraph,
        geometry: &[Geometry],
        tile: (u32, u32),
        from: &[NodeId],
    ) {
        self.sample += 1;
        let sample = self.sample;
        self.global.clear();
        self.enter.clear();
        self.start.clear();
        self.before.clear();
        let radius = RADIUS.unsigned_abs();
        let add = |this: &mut Window, node: NodeId| -> u32 {
            let n = node as usize;
            if this.stamp[n] == sample {
                return this.index[n];
            }
            let at = u32::try_from(this.global.len()).unwrap_or(u32::MAX);
            this.stamp[n] = sample;
            this.index[n] = at;
            this.global.push(node);
            this.enter.push([geometry[n].base, geometry[n].delay]);
            at
        };
        for node in from {
            add(self, *node);
        }
        self.sources = self.global.len();
        let mut next = 0;
        while next < self.global.len() {
            self.start
                .push(u32::try_from(self.before.len()).unwrap_or(u32::MAX));
            let node = self.global[next];
            for pip in graph.incoming(node) {
                let earlier = graph.pip(*pip).from;
                let at = &geometry[earlier as usize];
                if at.reserved
                    || at.closed
                    || at.global
                    || at.tile.0.abs_diff(tile.0) > radius
                    || at.tile.1.abs_diff(tile.1) > radius
                {
                    continue;
                }
                let index = add(self, earlier);
                self.before.push(index);
            }
            next += 1;
        }
        self.start
            .push(u32::try_from(self.before.len()).unwrap_or(u32::MAX));
    }

    /// The least cost by `channel` (0 for base cost, 1 for delay) of the way
    /// from each node of the window to one of its sources, given to `file`
    /// once a node: the cost of every node after it, the last included and
    /// itself not. Ties are broken by the order of gathering.
    fn search(&self, channel: usize, mut file: impl FnMut(NodeId, f64)) {
        let count = self.global.len();
        let mut cost = vec![f64::INFINITY; count];
        let mut done = vec![false; count];
        let mut heap: BinaryHeap<Reverse<(u64, u32)>> = BinaryHeap::new();
        for (source, at) in cost.iter_mut().enumerate().take(self.sources) {
            *at = 0.0;
            heap.push(Reverse((
                score(0.0),
                u32::try_from(source).unwrap_or(u32::MAX),
            )));
        }
        while let Some(Reverse((key, node))) = heap.pop() {
            let here = node as usize;
            if done[here] || key > score(cost[here]) {
                continue;
            }
            done[here] = true;
            file(self.global[here], cost[here]);
            let enter = cost[here] + f64::from(self.enter[here][channel]);
            for earlier in &self.before[self.start[here] as usize..self.start[here + 1] as usize] {
                let e = *earlier as usize;
                if !done[e] && enter < cost[e] {
                    cost[e] = enter;
                    heap.push(Reverse((score(enter), *earlier)));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::line;
    use super::*;

    fn node(graph: &RoutingGraph, name: &str, x: u32) -> NodeId {
        let index = graph
            .nodes
            .iter()
            .position(|w| w.name == name && w.tile == (x, 0))
            .expect("the node");
        NodeId::try_from(index).unwrap()
    }

    /// **The table holds the least cost of the rest of the way, and beyond
    /// its edge adds what a tile costs there.** On a line of one track, a
    /// sink at tile 30: from the track at tile 26, four more of it and the
    /// input; from a source at the sink's tile, the track and the input; from
    /// the track at tile 0, thirty tiles off and past [`RADIUS`], thirty and
    /// the input, as the table's edge at [`RADIUS`] tiles and one a tile beyond.
    ///
    /// Would catch the cost of the node itself counted, the sink's not, an
    /// offset taken the wrong way round, and a slope counting the last hop
    /// into the sink once a tile (33.75 at tile 0). Would not catch an
    /// estimate wrong for a sink unlike any the table was built from.
    #[test]
    fn the_lookahead_holds_the_least_cost_of_the_rest_of_the_way() {
        let (_, graph) = line(40, 1);
        let geometry = Geometry::of(&graph, &[], &[], &[], None);
        let sink = node(&graph, "in0", 30);
        let ahead = Lookahead::build(&graph, &geometry, [sink].into_iter());
        let at = |name: &str, x: u32| {
            let from = node(&graph, name, x);
            ahead.estimate(ahead.rows()[from as usize], (x, 0), (30, 0))
        };
        assert_eq!(at("track0", 26), Some([5.0, 0.0]));
        assert_eq!(at("out0", 30), Some([2.0, 0.0]));
        assert_eq!(at("in0", 30), Some([0.0, 0.0]));
        assert_eq!(at("track0", 0), Some([31.0, 0.0]));
        // An input reaches nothing: no other tile's is in the table.
        assert_eq!(at("in0", 29), None);
    }

    /// **Every piece of one wire reads the table at the piece it knows best.**
    /// On a line of two tracks, a sink at tile 30; the track at tile 29 and the
    /// other input `in1` at tile 5 are made one physical node, as the 7-series
    /// loader joins the pieces of a wire named anew in each tile. The track's
    /// name is in the table at every offset of the radius and `in1`'s at none,
    /// so both read the track's figure at the track's tile: the rest of the
    /// way is one more of the track and the input, from either piece, as it is
    /// on the metal.
    ///
    /// Would catch a piece read at its own name and tile (`in1` has no figure)
    /// and a piece read at the other's name but its own tile (26, the track 25
    /// tiles off). Would not catch a choice of piece
    /// that is worse on a fabric whose best-known name is not the
    /// interconnect's.
    #[test]
    fn every_piece_of_a_wire_reads_the_table_at_the_piece_it_knows_best() {
        let (_, graph) = line(40, 2);
        let mut geometry = Geometry::of(&graph, &[], &[], &[], None);
        let sink = node(&graph, "in0", 30);
        let (track, input) = (node(&graph, "track1", 29), node(&graph, "in1", 5));
        let root = track.min(input);
        geometry[track as usize].root = root;
        geometry[input as usize].root = root;
        let ahead = Lookahead::build(&graph, &geometry, [sink].into_iter());
        let read = |from: NodeId| {
            ahead.estimate(
                ahead.rows()[from as usize],
                ahead.at()[from as usize],
                (30, 0),
            )
        };
        assert_eq!(ahead.at()[input as usize], (29, 0));
        assert_eq!(read(track), Some([2.0, 0.0]));
        assert_eq!(read(input), Some([2.0, 0.0]));
        // A wire of one piece reads where it is, as before.
        let other = node(&graph, "track0", 26);
        assert_eq!(ahead.at()[other as usize], (26, 0));
        assert_eq!(read(other), Some([5.0, 0.0]));
    }
}
