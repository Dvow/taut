//! Exact coverage of a shape whose outline overlaps itself: each pixel covered once by what
//! the outline encloses (by the nonzero rule), however often it winds round. Strokes are drawn
//! so, as browsers draw them. Summed instead (see `Canvas::fill_with`), a pixel where a stroke
//! overlaps itself (the inside of a tight bend, a reversal, a crossing, dashes that meet)
//! counts its covered part once per layer: up to a quarter too dark at those edges.
//!
//! The outline is cut into chains, each going steadily down or steadily up, and each pixel row
//! is worked out alone. In a row, chains whose spans across it overlap form a group. Going down
//! the row, a group's chains keep one order left to right but where they start, end or cross;
//! the winding changes by one at each. Only where a chain is an edge of the union (the winding
//! turns from zero to nonzero there, or back) is it summed, so each covered part counts once,
//! exactly. A chain summed so over many rows is summed in one go, as summed coverage sums an
//! edge. A group that would cost more than `SPARE` (a scribble crossing itself again and again,
//! a stroke much wider than its tightest bends) is worked out along `LINES` lines across the row
//! instead: exact wherever the union's outline is straight within the row.
use crate::canvas::{Summed, edge};
use crate::geom::{Point, pt};
use std::ops::Range;

/// How much working out a group may cost in a row, per segment it has there: segment pairs
/// compared, and events gone through.
const SPARE: usize = 16;
/// Lines across a row along which a group costing more than `SPARE` is worked out: each the
/// middle of a band of the row, the union's extent along it standing for the band's. Exact where
/// the union's outline is straight across a band; where it turns or ends inside one, off by up
/// to half the band there.
const LINES: usize = 16;
/// What happens at an event (its two top bits beside the chain): two chains cross or touch,
/// one starts, one ends.
const CROSSES: u32 = 0;
const STARTS: u32 = 1 << 30;
const ENDS: u32 = 2 << 30;
/// The chain of an event, without what happens.
const CHAIN: u32 = (1 << 30) - 1;
/// How near two chains are taken to touch, as a share of how far they lie from the first cell
/// (and a pixel): nearer, which is left cannot be told. (Chains running along each other, as
/// dashes' sides do where their caps overlap, part there.)
const TOUCHING: f32 = 1e-5;
/// How far below a height, at least, chains are put in order there (see `below`).
const APART: f32 = 1.0 / 256.0;
/// The place of a chain in the row that is in no place among its group's (yet, or any more).
const NOWHERE: u32 = u32::MAX;

/// A straight part of a chain: its top and bottom ends, and how far it goes across per pixel
/// down.
#[derive(Clone, Copy)]
struct Segment {
    top: Point,
    bottom: Point,
    slope: f32,
}

/// A stretch of an outline going steadily down, or steadily up: its segments, top end first,
/// among `UnionFill::segments` (first, and past the last); how crossing it left to right turns
/// the winding (1 where the outline goes down, -1 up; 0 for a level edge, which only joins
/// what meets it); and its top and bottom.
#[derive(Clone, Copy)]
struct Chain {
    segments: [u32; 2],
    turn: i32,
    top: f32,
    bottom: f32,
}

/// A chain crossing the current row: which chain; its first segment there and how many it has
/// there; its least and greatest x there; its place among its group's chains left to right, and
/// the winding left of it. And how it is summed, since height `since` (in segment
/// `since_segment`): as the union's left edge (1), its right edge (-1) or not (0).
#[derive(Clone, Copy)]
struct InRow {
    chain: u32,
    first: u32,
    count: u32,
    left: f32,
    right: f32,
    place: u32,
    winding: i32,
    edge: i32,
    since: f32,
    since_segment: u32,
}

/// Scratch space for filling a union, reused from shape to shape.
#[derive(Default)]
pub(crate) struct UnionFill {
    segments: Vec<Segment>,
    chains: Vec<Chain>,
    /// The chains by the row each starts in, and where each row's begin among them.
    by_row: Vec<u32>,
    row_starts: Vec<usize>,
    /// The chains crossing the current row, in order of their left ends.
    row: Vec<InRow>,
    /// Where a group's chains start, end and cross in the row: the height, and the chain (its
    /// place in `row`) with what happens.
    events: Vec<(f32, u32)>,
    /// A group's chains present at a height, left to right: where each was last placed, and its
    /// place in `row`.
    placed: Vec<(f32, u32)>,
    /// Whether a group of the current row was worked out along lines: its chains then sum
    /// nothing as edges.
    lined: bool,
}

/// Rows of cells a shape's coverage is summed into (see `Canvas::summed`): so many cells a row,
/// and rows.
struct Cells<'a> {
    cover: &'a mut [f32],
    stride: usize,
    rows: usize,
}

impl UnionFill {
    /// Sums into `cover` the coverage of the union of a shape's outlines, over `area` (see
    /// `Canvas::summed`): `edges` in window pixels, each outline's ending among them in `ends`.
    pub(crate) fn sum_into(&mut self, edges: &[[Point; 2]], ends: &[usize], area: &Summed, cover: &mut [f32]) {
        let (stride, rows) = area.size();
        let mut cells = Cells { cover, stride, rows };
        self.chain(edges, ends, area);
        self.order_by_row(rows);
        self.row.clear();
        let (mut y, mut starting) = (0, 0);
        while y < rows {
            self.enter(y, &mut cells);
            self.lined = false;
            let (mut winding, mut at) = (0, 0);
            while at < self.row.len() {
                let end = self.group_end(at);
                winding += self.sum_group(at..end, winding, y, &mut cells);
                at = end;
            }
            // (The next row any chain starts in.)
            starting = (starting.max(y + 1)..rows).find(|row| self.row_starts[row + 1] > self.row_starts[*row]).unwrap_or(rows);
            y += 1 + self.quiet(y, starting);
        }
        (0..self.row.len()).for_each(|at| self.mark(at, f32::INFINITY, 0, &mut cells));
    }

    /// How many rows after row `y` (before row `starting`, where chains start) come out as it
    /// did, and so need no working out: while every chain goes on along the segment it leaves
    /// row `y` by, no two of them cross, and each is marked as it lies there. (In most rows of
    /// most strokes, so.)
    fn quiet(&mut self, y: usize, starting: usize) -> usize {
        let (row, chains, segments, bottom) = (&self.row, &self.chains, &self.segments, y as f32 + 1.0);
        let along = |chain: &InRow| segments[(chain.first + chain.count - 1) as usize];
        let going_on = row.iter().all(|chain| chains[chain.chain as usize].turn != 0 && along(chain).bottom.y > bottom);
        if self.lined || !going_on {
            return 0;
        }
        // Where each leaves the row, left to right, and how far it goes across a row: two
        // neighbours meet where the left one goes right faster.
        self.placed.clear();
        self.placed.extend(row.iter().enumerate().map(|(at, chain)| (x_at(along(chain), bottom), at as u32)));
        sort_by_key(&mut self.placed, pair_key);
        // (Two chains crossing right at the row's end leave no event in it: marked in the order
        // they had before, they would be summed wrongly row after row.)
        if !self.marked_as_placed() {
            return 0;
        }
        let slope = |placed: &(f32, u32)| along(&row[placed.1 as usize]).slope;
        let meeting = self.placed.windows(2).map(|pair| (pair[1].0 - pair[0].0) / (slope(&pair[0]) - slope(&pair[1])).max(0.0));
        let ending = row.iter().map(|chain| along(chain).bottom.y as usize - y - 1);
        meeting.map(|rows| (rows.ceil() as usize).saturating_sub(1)).chain(ending).fold(starting - y - 1, usize::min)
    }

    /// Whether each chain of the row is marked an edge of the union as their order in `placed`
    /// (all of them, left to right) has it.
    fn marked_as_placed(&self) -> bool {
        let mut left = 0;
        for &(_, at) in &self.placed {
            let chain = self.row[at as usize];
            let turn = self.chains[chain.chain as usize].turn;
            if chain.edge != edge_between(left, left + turn) {
                return false;
            }
            left += turn;
        }
        true
    }

    /// Cuts the outlines into chains, in pixels from `area`'s first cell.
    fn chain(&mut self, edges: &[[Point; 2]], ends: &[usize], area: &Summed) {
        self.segments.clear();
        self.chains.clear();
        // (Room for all at once: a drawing's scratch space starts empty.)
        self.segments.reserve(edges.len());
        self.chains.reserve(edges.len());
        let mut from = 0;
        for &end in ends {
            self.chain_outline(&edges[from..end], area);
            from = end;
        }
    }

    /// Cuts one outline, its edges in order round it, into chains: each run of edges going the
    /// same way, down or up, and each level edge on its own. (It starts where the way changes,
    /// so no run is cut where the outline closes.)
    fn chain_outline(&mut self, edges: &[[Point; 2]], area: &Summed) {
        let count = edges.len();
        let near = |at: usize| edges[at % count].map(|end| area.near(end));
        let way = |[a, b]: [Point; 2]| (b.y > a.y) as i32 - (b.y < a.y) as i32;
        let Some(start) = (0..count).find(|at| way(near(*at)) != way(near(at + count - 1))) else { return };
        // (Where the last chain ends, while an edge going on from there may join it.)
        let (first, mut open) = (self.chains.len(), None);
        for [a, b] in (start..start + count).map(near).filter(|[a, b]| a != b) {
            let (turn, at) = (way([a, b]), self.segments.len() as u32);
            match self.chains.last_mut() {
                Some(last) if open == Some(a) && last.turn == turn => last.segments[1] += 1,
                _ => self.chains.push(Chain { segments: [at, at + 1], turn, top: 0.0, bottom: 0.0 }),
            }
            // (A level edge is a chain on its own, left end first.)
            open = (turn != 0).then_some(b);
            let (top, bottom) = if turn < 0 || (turn == 0 && b.x < a.x) { (b, a) } else { (a, b) };
            let slope = if turn == 0 { 0.0 } else { (bottom.x - top.x) / (bottom.y - top.y) };
            self.segments.push(Segment { top, bottom, slope });
        }
        // Chains going up were laid in going up: turned top first.
        for chain in &mut self.chains[first..] {
            let [from, end] = chain.segments.map(|at| at as usize);
            if chain.turn < 0 {
                self.segments[from..end].reverse();
            }
            (chain.top, chain.bottom) = (self.segments[from].top.y, self.segments[end - 1].bottom.y);
        }
    }

    /// Sorts the chains by the row each starts in, of `rows` (one starting above the first, in
    /// the first). Those wholly above or below are left out; so are level ones but inside a
    /// row, the only place where they join chains.
    fn order_by_row(&mut self, rows: usize) {
        let high = rows as f32;
        let row_of = |chain: &Chain| match chain.turn {
            0 => (chain.top > 0.0 && chain.top < high && chain.top.fract() != 0.0).then_some(chain.top as usize),
            _ => (chain.bottom > 0.0 && chain.top < high).then_some(chain.top.max(0.0) as usize),
        };
        self.row_starts.clear();
        self.row_starts.resize(rows + 1, 0);
        self.chains.iter().filter_map(row_of).for_each(|row| self.row_starts[row] += 1);
        (1..=rows).for_each(|y| self.row_starts[y] += self.row_starts[y - 1]);
        // (Each row's end now: laid in from the last chain back, each becomes its start.)
        self.by_row.clear();
        self.by_row.resize(self.row_starts[rows], 0);
        for (at, row) in self.chains.iter().enumerate().rev().filter_map(|(at, chain)| Some((at, row_of(chain)?))) {
            self.row_starts[row] -= 1;
            self.by_row[self.row_starts[row]] = at as u32;
        }
    }

    /// Brings the row list to row `y`: drops chains ended above it (summing what they were
    /// still to sum), adds those starting in it, finds each one's part in it, and keeps the list
    /// in order of where those begin.
    fn enter(&mut self, y: usize, cells: &mut Cells) {
        let top = y as f32;
        for at in 0..self.row.len() {
            if self.chains[self.row[at].chain as usize].bottom <= top {
                self.mark(at, top, 0, cells);
            }
        }
        let (chains, segments) = (&self.chains, &self.segments);
        self.row.retain(|chain| chains[chain.chain as usize].bottom > top);
        let starting = self.by_row[self.row_starts[y]..self.row_starts[y + 1]].iter().map(|&chain| (chain, chains[chain as usize].segments[0]));
        self.row.extend(starting.map(|(chain, first)| InRow { chain, first, count: 0, left: 0.0, right: 0.0, place: NOWHERE, winding: 0, edge: 0, since: 0.0, since_segment: first }));
        self.row.iter_mut().for_each(|chain| *chain = measured(*chain, chains[chain.chain as usize].segments[1], segments, [top, top + 1.0]));
        sort_by_key(&mut self.row, |chain| chain.left);
    }

    /// Where the group starting at `at` in the row list ends: chains whose spans across the row
    /// overlap, or touch, are one group.
    fn group_end(&self, at: usize) -> usize {
        let (mut right, mut end) = (self.row[at].right, at + 1);
        while end < self.row.len() && self.row[end].left <= right {
            (right, end) = (right.max(self.row[end].right), end + 1);
        }
        end
    }

    /// Sums one group's part of row `y` (`group` in the row list), the winding left of it
    /// being `winding`; says how much the group turns the winding.
    fn sum_group(&mut self, group: Range<usize>, winding: i32, y: usize, cells: &mut Cells) -> i32 {
        let row = [y as f32, y as f32 + 1.0];
        if let Some(turned) = self.sum_straight(group.clone(), winding, row[0], cells) {
            return turned;
        }
        let spare = SPARE * (self.row[group.clone()].iter().map(|chain| chain.count as usize).sum::<usize>() + 4);
        match self.gather(group.clone(), row, spare) {
            true => self.sweep(group, winding, row, cells),
            false => self.sum_along_lines(group, winding, row, cells),
        }
    }

    /// Marks a group whose chains cross the whole row from `top` and cannot cross each other in
    /// it, as most groups: one chain, or straight ones in the same order at the row's bottom as
    /// at its top. The winding left of it is `winding`; says how it turns the winding. Nothing
    /// for any other group.
    fn sum_straight(&mut self, group: Range<usize>, winding: i32, top: f32, cells: &mut Cells) -> Option<i32> {
        let (row, chains, segments, alone) = (&self.row, &self.chains, &self.segments, group.len() == 1);
        let across = |at: usize| matches!(chains[row[at].chain as usize], Chain { turn, top: start, bottom, .. } if turn != 0 && start <= top && bottom >= top + 1.0);
        if !group.clone().all(|at| across(at) && (alone || row[at].count == 1)) {
            return None;
        }
        self.placed.clear();
        self.placed.extend(group.map(|at| (x_at(segments[row[at].first as usize], top), at as u32)));
        sort_by_key(&mut self.placed, pair_key);
        let lower = |placed: &(f32, u32)| x_at(segments[row[placed.1 as usize].first as usize], top + 1.0);
        if self.placed.windows(2).any(|pair| pair[0].0 == pair[1].0 || lower(&pair[0]) >= lower(&pair[1])) {
            return None;
        }
        let mut left = winding;
        for place in 0..self.placed.len() {
            let at = self.placed[place].1 as usize;
            let turn = self.chains[self.row[at].chain as usize].turn;
            self.mark(at, top, edge_between(left, left + turn), cells);
            left += turn;
        }
        Some(left - winding)
    }

    /// Gathers in `events`, in order, where a group's chains start, end and cross inside the row
    /// from `top` to `bottom`. Says whether sweeping the row so costs `limit` at most.
    fn gather(&mut self, group: Range<usize>, [top, bottom]: [f32; 2], limit: usize) -> bool {
        self.events.clear();
        for at in group.clone() {
            let Chain { turn, top: start, bottom: end, .. } = self.chains[self.row[at].chain as usize];
            if turn != 0 && start > top {
                self.events.push((start, at as u32 | STARTS));
            }
            if turn != 0 && end < bottom {
                self.events.push((end, at as u32 | ENDS));
            }
        }
        // (Each start or end moves the places after it: as many as the group has.)
        let mut cost = self.events.len() * group.len();
        // Pairs that can cross: their spans overlap, and neither is level.
        let (row, chains) = (&self.row, &self.chains);
        let sloped = |at: &usize| chains[row[*at].chain as usize].turn != 0;
        let others = |one: usize| (one + 1..group.end).take_while(move |other| row[*other].left <= row[one].right).filter(sloped);
        for [one, other] in group.clone().filter(sloped).flat_map(|one| others(one).map(move |other| [one, other])) {
            let ends = |at: usize| [chains[row[at].chain as usize].top, chains[row[at].chain as usize].bottom];
            cost += cross(&self.segments, [(one, row[one], ends(one)), (other, row[other], ends(other))], [top, bottom], &mut self.events);
            if cost > limit {
                return false;
            }
        }
        sort_by_key(&mut self.events, pair_key);
        cost + 4 * self.events.len() <= limit
    }

    /// Sums a group's part of the row from `top` to `bottom`, its events gathered (see `gather`),
    /// the winding left of it being `winding`: going down, it keeps its chains in order left to
    /// right and works out which are the union's edges, from the row's top and again after
    /// each height where events happen. Says how much the group turns the winding.
    fn sweep(&mut self, group: Range<usize>, winding: i32, [top, bottom]: [f32; 2], cells: &mut Cells) -> i32 {
        group.clone().for_each(|at| self.row[at].place = NOWHERE);
        let (row, chains) = (&self.row, &self.chains);
        let present = |at: &usize| matches!(chains[row[*at].chain as usize], Chain { turn, top: start, .. } if turn != 0 && start <= top);
        self.placed.clear();
        self.placed.extend(group.filter(present).map(|at| (0.0, at as u32)));
        let (all, first) = (0..self.placed.len(), self.events.first().map_or(bottom, |event| event.0));
        self.reorder(all.clone(), below(top, first, bottom));
        self.settle(all, top, winding, cells);
        let mut at = 0;
        while at < self.events.len() {
            let height = self.events[at].0;
            let end = at + self.events[at..].iter().take_while(|event| event.0 == height).count();
            let next = self.events.get(end).map_or(bottom, |event| event.0);
            let changed = self.happen(at..end, below(height, next, bottom), cells);
            self.settle(changed, height, winding, cells);
            at = end;
        }
        // (However they lie, the chains present at the row's bottom turn it by their turns.)
        self.placed.iter().map(|(_, at)| self.chains[self.row[*at as usize].chain as usize].turn).sum()
    }

    /// Lets the events `events` (all at one height) happen: ending chains leave the places,
    /// starting ones take theirs, and those from the first to the last of these and of crossing
    /// ones are put back in order, all as they lie at height `next`. Says the places that
    /// changed.
    fn happen(&mut self, events: Range<usize>, next: f32, cells: &mut Cells) -> Range<usize> {
        // (All ending chains leave before any starting one is placed among the rest.)
        let mut from = usize::MAX;
        for at in events.clone() {
            let (height, event) = self.events[at];
            if event & !CHAIN == ENDS {
                from = from.min(self.leave((event & CHAIN) as usize, height, cells));
            }
        }
        for at in events.clone() {
            let event = self.events[at].1;
            if event & !CHAIN == STARTS {
                from = from.min(self.arrive((event & CHAIN) as usize, next));
            }
        }
        let moved = self.events[events].iter().filter(|event| event.1 & !CHAIN != ENDS).map(|(_, event)| self.row[(event & CHAIN) as usize].place);
        let (low, high) = moved.filter(|place| *place != NOWHERE).fold((usize::MAX, 0), |(low, high), place| (low.min(place as usize), high.max(place as usize + 1)));
        if low < high {
            self.reorder(low..high, next);
        }
        let from = from.min(low).min(self.placed.len());
        from..high.max(from + 1).min(self.placed.len())
    }

    /// Takes a chain (its place in `row`) from the places at height `y`, summing what it was
    /// still to sum: says where it was.
    fn leave(&mut self, chain: usize, y: f32, cells: &mut Cells) -> usize {
        let place = self.row[chain].place as usize;
        self.mark(chain, y, 0, cells);
        self.placed.remove(place);
        self.row[chain].place = NOWHERE;
        self.placed[place..].iter().for_each(|(_, at)| self.row[*at as usize].place -= 1);
        place
    }

    /// Puts a starting chain (its place in `row`) among the places, where it lies at height `y`
    /// among the others: says where.
    fn arrive(&mut self, chain: usize, y: f32) -> usize {
        let (row, segments, x) = (&self.row, &self.segments, x_of(self.row[chain], &self.segments, y));
        let place = self.placed.partition_point(|(_, other)| x_of(row[*other as usize], segments, y) < x);
        self.placed.insert(place, (x, chain as u32));
        self.placed[place + 1..].iter().for_each(|(_, at)| self.row[*at as usize].place += 1);
        // (Its winding is worked out anew: none is the same as it.)
        (self.row[chain].place, self.row[chain].winding) = (place as u32, i32::MIN);
        place
    }

    /// Puts the chains at `places` back in order, by where they lie at height `y`.
    fn reorder(&mut self, places: Range<usize>, y: f32) {
        let (row, segments) = (&self.row, &self.segments);
        self.placed[places.clone()].iter_mut().for_each(|(x, at)| *x = x_of(row[*at as usize], segments, y));
        sort_by_key(&mut self.placed[places.clone()], pair_key);
        places.for_each(|place| self.row[self.placed[place].1 as usize].place = place as u32);
    }

    /// Works out again, from height `y`, the winding left of each chain from the first of
    /// `places` on (the winding left of the group being `winding`), and so whether it is an edge
    /// of the union: through `places`, then as long as a winding comes out other than it was.
    fn settle(&mut self, places: Range<usize>, y: f32, winding: i32, cells: &mut Cells) {
        let turn = |union: &Self, place: usize| union.chains[union.row[union.placed[place].1 as usize].chain as usize].turn;
        let mut left = match places.start {
            0 => winding,
            place => self.row[self.placed[place - 1].1 as usize].winding + turn(self, place - 1),
        };
        for place in places.start..self.placed.len() {
            let at = self.placed[place].1 as usize;
            if place >= places.end && self.row[at].winding == left {
                return;
            }
            self.row[at].winding = left;
            self.mark(at, y, edge_between(left, left + turn(self, place)), cells);
            left += turn(self, place);
        }
    }

    /// Sums a group's part of the row along `LINES` lines across it, each a band of the row
    /// summed as cut straight down where the union begins and ends along the line; the winding
    /// left of the group being `winding`. Says how much the group turns the winding.
    fn sum_along_lines(&mut self, group: Range<usize>, winding: i32, [top, bottom]: [f32; 2], cells: &mut Cells) -> i32 {
        self.lined = true;
        group.clone().for_each(|at| self.mark(at, top, 0, cells));
        let (row, chains) = (&self.row, &self.chains);
        // (How much the group turns the winding is the same all down the row: the turns of its
        // chains, each by how much of the row it crosses.)
        let turned = group.clone().map(|at| chains[row[at].chain as usize]).map(|chain| chain.turn as f32 * (chain.bottom.min(bottom) - chain.top.max(top)).max(0.0)).sum::<f32>();
        self.placed.clear();
        self.placed.extend(group.filter(|at| chains[row[*at].chain as usize].turn != 0).map(|at| (0.0, at as u32)));
        for line in 0..LINES {
            let band = [line, line + 1].map(|at| top + (bottom - top) * at as f32 / LINES as f32);
            // (In order as along the line before: only those crossing between the two move.)
            let (row, segments) = (&self.row, &self.segments);
            self.placed.iter_mut().for_each(|(x, at)| *x = x_of(row[*at as usize], segments, (band[0] + band[1]) / 2.0));
            sort_by_key(&mut self.placed, pair_key);
            self.walk(winding, (band[0] + band[1]) / 2.0, |x, entering| cells.add(Segment { top: pt(x, band[0]), bottom: pt(x, band[1]), slope: 0.0 }, band, entering));
        }
        turned.round() as i32
    }

    /// Goes left to right along the chains placed (all of the group's, by where each is at height
    /// `y`) that are there at `y`, the winding left of them being `winding`, and calls `toggle` at
    /// each where it turns from zero to nonzero or back: with where the chain is, and whether what
    /// lies right of it is inside.
    fn walk(&self, mut winding: i32, y: f32, mut toggle: impl FnMut(f32, bool)) {
        for &(x, at) in &self.placed {
            let Chain { turn, top, bottom, .. } = self.chains[self.row[at as usize].chain as usize];
            let after = winding + if top <= y && bottom > y { turn } else { 0 };
            if (winding == 0) != (after == 0) {
                toggle(x, after != 0);
            }
            winding = after;
        }
    }

    /// Marks a chain (its place in `row`) an edge of the union from height `y` on as `edge`
    /// says (see `InRow::edge`). Where that changes, what it was summed as since it last
    /// changed is summed.
    fn mark(&mut self, at: usize, y: f32, edge: i32, cells: &mut Cells) {
        let chain = self.row[at];
        if chain.edge == edge {
            return;
        }
        let end = self.chains[chain.chain as usize].segments[1] as usize;
        if chain.edge != 0 {
            let summed = self.segments[chain.since_segment as usize..end].iter().take_while(|segment| segment.top.y < y);
            summed.for_each(|segment| cells.add(*segment, [chain.since, y], chain.edge > 0));
        }
        let since_segment = chain.first + self.segments[chain.first as usize..end].iter().take_while(|segment| segment.bottom.y <= y).count() as u32;
        self.row[at] = InRow { edge, since: y, since_segment: since_segment.min(end as u32 - 1), ..chain };
    }
}

impl Cells<'_> {
    /// Sums the part of a segment from height `lo` to `hi` as an edge: going down where
    /// `entering` (what lies right of it is inside), else up.
    fn add(&mut self, segment: Segment, [lo, hi]: [f32; 2], entering: bool) {
        let (from, to) = (segment.top.y.max(lo), segment.bottom.y.min(hi));
        if from >= to {
            return;
        }
        let (upper, lower) = (pt(x_at(segment, from), from), pt(x_at(segment, to), to));
        let (start, end) = if entering { (upper, lower) } else { (lower, upper) };
        edge(self.cover, self.stride, self.rows, start, end);
    }
}

/// Where, below height `y` (the next events at `next`, the row ending at `bottom`), chains are
/// put in order: halfway to the next events, but `APART` below at least. (Chains meeting at a
/// point lie too near each other just below it for their order to be told. Any crossing of
/// theirs before there is put right by its own events.)
fn below(y: f32, next: f32, bottom: f32) -> f32 {
    ((y + next) / 2.0).max(y + APART).min(bottom)
}

/// How a chain bounds the union, the winding being `left` left of it and `right` right of it:
/// as its left edge (1), its right edge (-1), or not (0).
fn edge_between(left: i32, right: i32) -> i32 {
    (right != 0) as i32 - (left != 0) as i32
}

/// A chain's part in the row from `top` to `bottom`: its first segment there (searched on from
/// the last row's, `end` being past its last), how many it has there, and its least and
/// greatest x there.
fn measured(chain: InRow, end: u32, segments: &[Segment], [top, bottom]: [f32; 2]) -> InRow {
    let mut first = chain.first;
    while first + 1 < end && segments[first as usize].bottom.y <= top {
        first += 1;
    }
    let within = segments[first as usize..end as usize].iter().take_while(|segment| segment.top.y < bottom);
    let (mut left, mut right, mut count) = (f32::MAX, f32::MIN, 0);
    for segment in within {
        let (upper, lower) = (x_at(*segment, top), x_at(*segment, bottom));
        (left, right, count) = (left.min(upper).min(lower), right.max(upper).max(lower), count + 1);
    }
    InRow { first, count, left, right, ..chain }
}

/// Where a chain is at height `y` in the current row.
fn x_of(chain: InRow, segments: &[Segment], y: f32) -> f32 {
    let within = &segments[chain.first as usize..(chain.first + chain.count) as usize];
    x_at(within[within.iter().position(|segment| segment.bottom.y > y).unwrap_or(within.len() - 1)], y)
}

/// Where a segment is at height `y`: at its end, beyond it. (Exactly its end's x there, so
/// chains meeting at a point meet.)
fn x_at(segment: Segment, y: f32) -> f32 {
    match y {
        _ if y <= segment.top.y => segment.top.x,
        _ if y >= segment.bottom.y => segment.bottom.x,
        _ => segment.top.x + (y - segment.top.y) * segment.slope,
    }
}

/// Adds to `events` where two chains (each with its place in the row list, and its top and
/// bottom) cross or touch inside the row from `top` to `bottom`: along each pair of their
/// segments over the same heights, where the one left of the other changes. (Not where one
/// starts or ends: its own events place it there.) Says how many pairs it compared.
fn cross(segments: &[Segment], [(one, a, a_ends), (other, b, b_ends)]: [(usize, InRow, [f32; 2]); 2], [top, bottom]: [f32; 2], events: &mut Vec<(f32, u32)>) -> usize {
    let span = |chain: InRow| &segments[chain.first as usize..(chain.first + chain.count) as usize];
    let (ones, others) = (span(a), span(b));
    let at_end = |y: f32| a_ends.contains(&y) || b_ends.contains(&y);
    let (mut i, mut j, mut compared) = (0, 0, 0);
    while i < ones.len() && j < others.len() {
        let (s, t) = (ones[i], others[j]);
        let (lo, hi) = (s.top.y.max(t.top.y).max(top), s.bottom.y.min(t.bottom.y).min(bottom));
        if lo < hi {
            let (near, far) = (x_at(s, lo) - x_at(t, lo), x_at(s, hi) - x_at(t, hi));
            let touch = |apart: f32, y: f32| apart.abs() <= TOUCHING * (1.0 + x_at(s, y).abs());
            let crossed = (near < 0.0) != (far < 0.0);
            let at = [touch(near, lo).then_some(lo), touch(far, hi).then_some(hi), crossed.then(|| lo + (hi - lo) * near / (near - far))];
            let inside = at.into_iter().flatten().filter(|y| *y > top && *y < bottom && !at_end(*y));
            events.extend(inside.flat_map(|y| [(y, one as u32 | CROSSES), (y, other as u32 | CROSSES)]));
            compared += 1;
        }
        if s.bottom.y <= t.bottom.y {
            i += 1;
        } else {
            j += 1;
        }
    }
    compared
}

/// Sorts a list by a key: by insertion, which is quick for a list nearly in order (as a row's
/// chains are, row after row); by heap where it is far from that, so no list costs more than
/// n log n.
fn sort_by_key<T: Copy>(list: &mut [T], key: impl Fn(&T) -> f32) {
    let mut moved = 0;
    for at in 1..list.len() {
        let item = list[at];
        let mut to = at;
        while to > 0 && key(&list[to - 1]) > key(&item) {
            list[to] = list[to - 1];
            to -= 1;
        }
        list[to] = item;
        moved += at - to;
        if moved > 8 * list.len() + 64 {
            return heap_sort(list, key);
        }
    }
}

/// What `placed` and `events` are sorted by: the first of each pair (an x, a height). (One
/// function for both: one copy of the sort.)
fn pair_key(pair: &(f32, u32)) -> f32 {
    pair.0
}

/// Sorts a list by a key, by heap.
fn heap_sort<T: Copy>(list: &mut [T], key: impl Fn(&T) -> f32) {
    let sift = |list: &mut [T], mut at: usize, end: usize| {
        while 2 * at + 1 < end {
            let child = 2 * at + 1;
            let child = if child + 1 < end && key(&list[child + 1]) > key(&list[child]) { child + 1 } else { child };
            if key(&list[child]) <= key(&list[at]) {
                return;
            }
            list.swap(at, child);
            at = child;
        }
    };
    (0..list.len() / 2).rev().for_each(|at| sift(list, at, list.len()));
    for end in (1..list.len()).rev() {
        list.swap(0, end);
        sift(list, 0, end);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::Canvas;
    use crate::color::Color;

    /// How near a pixel comes to its true coverage: within the rounding of laying a colour down.
    const CLOSE: f32 = 2.0 / 255.0;

    /// Rings (each a list of corners) filled white on a `side`-pixel square block whose top left
    /// is `origin` in the window: each pixel's coverage, of their union or summed.
    fn filled(rings: &[&[Point]], side: usize, origin: (i32, i32), union: bool) -> Vec<f32> {
        let (mut edges, mut ends) = (Vec::new(), Vec::new());
        for corners in rings {
            edges.extend((0..corners.len()).map(|at| [corners[at], corners[(at + 1) % corners.len()]]));
            ends.push(edges.len());
        }
        let mut pixels = vec![0; side * side];
        let mut canvas = Canvas::new(&mut pixels, side, side, origin, 1.0);
        match union {
            true => canvas.fill_union(&edges, &ends, &mut UnionFill::default(), |_, _| Color::WHITE),
            false => canvas.fill_with(&mut |each| edges.iter().for_each(|[a, b]| each(*a, *b)), false, |_, _| Color::WHITE),
        }
        pixels.iter().map(|pixel| (pixel >> 24) as f32 / 255.0).collect()
    }

    /// A box's corners, going round clockwise on screen or not.
    fn square([x0, y0, x1, y1]: [f32; 4], clockwise: bool) -> Vec<Point> {
        let corners = vec![pt(x0, y0), pt(x1, y0), pt(x1, y1), pt(x0, y1)];
        if clockwise { corners } else { corners.into_iter().rev().collect() }
    }

    /// The most two blocks of coverage differ by at any pixel.
    fn worst(one: &[f32], other: &[f32]) -> f32 {
        one.iter().zip(other).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max)
    }

    /// Each pixel's share of a union of boxes, exactly.
    fn boxes(side: usize, all: &[[f32; 4]]) -> Vec<f32> {
        // (Their edges lie on quarters of a pixel: counted at the middles of sixteenths.)
        let inside = |x: f32, y: f32| all.iter().any(|[x0, y0, x1, y1]| (*x0..*x1).contains(&x) && (*y0..*y1).contains(&y));
        let share = |at: usize| (0..16).filter(|k| inside((at % side) as f32 + (k % 4) as f32 / 4.0 + 0.125, (at / side) as f32 + (k / 4) as f32 / 4.0 + 0.125)).count();
        (0..side * side).map(|at| share(at) as f32 / 16.0).collect()
    }

    #[test]
    fn rings_overlapping_cover_each_pixel_once() {
        // Two boxes going the same way, overlapping: each pixel by its share of both together.
        // Summed, a pixel where their edges cross counts its doubled part twice.
        let (one, other) = ([2.25, 2.25, 8.5, 8.5], [5.5, 5.75, 11.75, 11.5]);
        let rings = [&square(one, true)[..], &square(other, true)[..]];
        let truth = boxes(14, &[one, other]);
        assert!(worst(&filled(&rings, 14, (0, 0), true), &truth) <= CLOSE);
        assert!(worst(&filled(&rings, 14, (0, 0), false), &truth) >= 0.2, "summed counted a crossing's doubled part twice");
        // The same box twice, and a third over both: one box.
        let thrice = [&square(one, true)[..], &square(one, true)[..], &square([2.25, 2.25, 8.5, 8.5], true)[..]];
        assert!(worst(&filled(&thrice, 14, (0, 0), true), &boxes(14, &[one])) <= CLOSE);
    }

    #[test]
    fn rings_going_opposite_ways_cancel_where_they_overlap() {
        // By the nonzero rule: a box inside another going the other way is a hole; two
        // overlapping going opposite ways leave out where they overlap.
        let (outer, hole) = ([1.25, 1.25, 12.75, 12.75], [4.5, 4.75, 9.25, 9.5]);
        let holed = filled(&[&square(outer, true), &square(hole, false)], 14, (0, 0), true);
        let truth: Vec<f32> = boxes(14, &[outer]).iter().zip(boxes(14, &[hole])).map(|(outer, hole)| outer - hole).collect();
        assert!(worst(&holed, &truth) <= CLOSE);
        let (one, other) = ([2.25, 2.25, 8.5, 8.5], [5.5, 5.75, 11.75, 11.5]);
        let crossed = filled(&[&square(one, true), &square(other, false)], 14, (0, 0), true);
        let both = boxes(14, &[[5.5, 5.75, 8.5, 8.5]]);
        let truth: Vec<f32> = boxes(14, &[one, other]).iter().zip(both).map(|(either, both)| either - both).collect();
        assert!(worst(&crossed, &truth) <= CLOSE);
    }

    #[test]
    fn a_star_crossing_itself_covers_as_its_outline_does() {
        // A five-pointed star drawn in one go, point to every second point: its middle is wound
        // round twice, and covered once, as by the star's outline of ten corners.
        let (middle, outer) = (pt(10.3, 10.6), 8.7);
        let inner = outer * (72.0f32.to_radians().cos() / 36.0f32.to_radians().cos());
        let at = |radius: f32, turn: f32| pt(middle.x + radius * turn.to_radians().sin(), middle.y - radius * turn.to_radians().cos());
        let star: Vec<Point> = (0..5).map(|n| at(outer, n as f32 * 144.0)).collect();
        let outline: Vec<Point> = (0..10).map(|n| at(if n % 2 == 0 { outer } else { inner }, n as f32 * 36.0)).collect();
        let truth = filled(&[&outline], 21, (0, 0), false);
        assert!(worst(&filled(&[&star], 21, (0, 0), true), &truth) <= CLOSE);
        assert!(worst(&filled(&[&star], 21, (0, 0), false), &truth) >= 0.25, "summed, a pixel at a corner of its middle counted that part twice");
    }

    #[test]
    fn a_scribble_too_costly_to_sweep_is_worked_out_along_lines() {
        // A star of 101 points, each to the 50th after: every edge crosses nearly every other,
        // inside three rows, far more often than sweeping it may cost. Worked out along lines, it
        // covers as its outline of 202 corners does, within two lines' share (a pixel holds
        // several of its crossings); a box right of it in the same rows comes out as alone.
        let at = |radius: f32, turn: f32| pt(4.0 + 2.5 * radius * turn.sin(), 5.0 + 0.9 * radius * turn.cos());
        let step = std::f32::consts::TAU / 101.0;
        let scribble: Vec<Point> = (0..101).map(|n| at(1.0, (n * 50 % 101) as f32 * step)).collect();
        let inner = (50.0 * step / 2.0).cos() / (49.0 * step / 2.0).cos();
        let outline: Vec<Point> = (0..202).map(|n| at(if n % 2 == 0 { 1.0 } else { inner }, n as f32 * step / 2.0)).collect();
        let right = square([9.25, 3.5, 12.75, 6.25], true);
        let started = std::time::Instant::now();
        let both = filled(&[&scribble, &right], 14, (0, 0), true);
        assert!(started.elapsed().as_secs_f32() < 1.0);
        let truth = filled(&[&outline, &right], 14, (0, 0), false);
        assert!(worst(&both, &truth) <= 2.0 / LINES as f32, "{}", worst(&both, &truth));
        let alone = filled(&[&right], 14, (0, 0), true);
        let rights = |pixels: &[f32]| (0..14 * 14).filter(|at| at % 14 >= 8).map(|at| pixels[at]).collect::<Vec<f32>>();
        assert!(rights(&both) == rights(&alone));
    }

    #[test]
    fn rings_starting_at_one_height_apart_are_each_worked_out() {
        // Two holes in a box starting halfway down the same row, a bar between them, all one group
        // there (a sliver above them reaches across): each hole is left out from where it starts,
        // the bar's winding unchanged by the first not keeping the second from being worked out.
        let (outer, bar, holes) = ([1.0, 1.0, 13.0, 13.0], [6.25, 0.5, 7.0, 13.5], [[2.5, 4.5, 5.5, 9.25], [8.5, 4.5, 11.5, 9.25]]);
        let sliver = [pt(2.0, 4.05), pt(12.0, 4.05), pt(12.0, 4.4)];
        let rings = [&square(outer, true)[..], &sliver, &square(holes[0], false)[..], &square(bar, true)[..], &square(holes[1], false)[..]];
        let truth: Vec<f32> = boxes(14, &[outer, bar]).iter().zip(boxes(14, &holes)).map(|(all, holes)| all - holes).collect();
        assert!(worst(&filled(&rings, 14, (0, 0), true), &truth) <= CLOSE);
    }

    #[test]
    fn what_lies_left_of_the_block_still_counts() {
        // Two overlapping boxes reaching left of a block that starts 6 pixels into the window:
        // its pixels as those of a block over the whole window.
        let rings = [&square([-3.25, 2.25, 8.5, 8.5], true)[..], &square([5.5, 5.75, 11.75, 11.5], true)[..]];
        let (whole, part) = (filled(&rings, 20, (-6, 0), true), filled(&rings, 14, (6, 0), true));
        assert!((0..14).all(|y| (6..14).all(|x| whole[y * 20 + x + 6] == part[y * 14 + x - 6])));
    }

    #[test]
    fn chains_crossing_just_below_where_a_row_starts_are_put_in_order() {
        // Two rings' left sides cross 0.004 below the top of row 5, 1,000 pixels into the shape
        // (a speck at its left): there, so near is taken as touching. A triangle starting in the
        // row beside them has the row's order worked out before they cross. Covered as their
        // union's outline is.
        let speck = [pt(1.0, 1.0), pt(1.5, 1.0), pt(1.5, 1.5)];
        let (one, other) = ([pt(998.5, 2.0), pt(1002.5, 10.0), pt(1012.0, 10.0), pt(1012.0, 2.0)], [pt(1001.504, 2.0), pt(997.504, 10.0), pt(1010.0, 10.0), pt(1010.0, 2.0)]);
        let triangle = [pt(1000.35, 5.001), pt(1000.4, 5.5), pt(1000.3, 5.5)];
        let outline = [pt(998.5, 2.0), pt(1000.002, 5.004), pt(997.504, 10.0), pt(1012.0, 10.0), pt(1012.0, 2.0)];
        let union = filled(&[&speck, &one, &other, &triangle], 1024, (0, 0), true);
        assert!(worst(&union, &filled(&[&speck, &outline], 1024, (0, 0), false)) <= CLOSE);
    }

    #[test]
    fn chains_crossing_just_before_a_row_ends_are_put_in_order_below_it() {
        // Two rings' left sides cross 0.00002 above the end of row 3, so near there as to be
        // taken as touching, and part: from there down, as their union's outline is.
        let (one, other) = ([pt(12.0, 1.0), pt(16.0, 9.0), pt(22.0, 9.0), pt(22.0, 1.0)], [pt(14.99998, 1.0), pt(10.99998, 9.0), pt(20.0, 9.0), pt(20.0, 1.0)]);
        let outline = [pt(12.0, 1.0), pt(13.49999, 3.99998), pt(10.99998, 9.0), pt(22.0, 9.0), pt(22.0, 1.0)];
        assert!(worst(&filled(&[&one, &other], 24, (0, 0), true), &filled(&[&outline], 24, (0, 0), false)) <= CLOSE);
    }

    #[test]
    fn rows_below_chains_crossing_right_at_a_row_end_are_worked_out_anew() {
        // Two nearly level left sides crossing where row 3 ends, to the last bit (corners found
        // by search): no event in the row puts them in order. The rows below are worked out, not
        // taken as that row's, and are covered as the union's outline is.
        let one = [pt(45.501514, 2.154192), pt(138.49966, 5.0101666), pt(180.7313, 5.0101666), pt(180.7313, 2.154192)];
        let other = [pt(165.71039, 2.154192), pt(72.71223, 5.0101666), pt(178.7313, 5.0101666), pt(178.7313, 2.154192)];
        let outline = [pt(45.501514, 2.154192), pt(105.60595, 4.0), pt(72.71223, 5.0101666), pt(180.7313, 5.0101666), pt(180.7313, 2.154192)];
        assert!(worst(&filled(&[&one, &other], 192, (0, 0), true), &filled(&[&outline], 192, (0, 0), false)) <= CLOSE);
    }
}
